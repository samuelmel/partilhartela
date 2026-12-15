use std::ffi::OsStr;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread;

use windows::core::{BOOL, PCWSTR, PWSTR, w};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, GlobalFree, ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, HANDLE, HGLOBAL, HWND,
    LPARAM, MAX_PATH,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL,
};

const PIPE_NAME: PCWSTR = w!(r"\\.\pipe\partilhartela-ipc");
const MUTEX_NAME: PCWSTR = w!(r"Local\PartilharTelaSingleInstance");
const CF_UNICODETEXT: u32 = 13;

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_null_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub fn ensure_single_instance(on_deep_link: impl Fn(String) + Send + Sync + 'static) -> bool {
    unsafe {
        let mutex = CreateMutexW(None, true, MUTEX_NAME);
        let already_exists = match mutex {
            Ok(handle) => {
                let exists = GetLastError() == ERROR_ALREADY_EXISTS;
                // Mantém o mutex vivo durante toda a execução do processo.
                std::mem::forget(handle);
                exists
            }
            Err(err) => {
                eprintln!("[PartilharTela] Falha ao criar mutex de instância única: {err}");
                false
            }
        };

        if already_exists {
            let arg = std::env::args()
                .find(|a| a.starts_with("partilhartela://"))
                .unwrap_or_else(|| "FOCUS".to_owned());
            let _ = send_to_primary(&arg);
            return false;
        }

        let on_deep_link = std::sync::Arc::new(on_deep_link);
        thread::spawn(move || loop {
            let pipe = CreateNamedPipeW(
                PIPE_NAME,
                windows::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                1024,
                1024,
                0,
                None,
            );

            if pipe.is_invalid() {
                eprintln!("[PartilharTela] Falha ao criar pipe de instância única.");
                thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }

            let connected = ConnectNamedPipe(pipe, None).is_ok() || GetLastError() == ERROR_PIPE_CONNECTED;
            if connected {
                let mut buf = [0u8; 2048];
                let mut read = 0u32;
                if ReadFile(pipe, Some(&mut buf), Some(&mut read), None).is_ok() && read > 0 {
                    let msg = String::from_utf8_lossy(&buf[..read as usize]).trim().to_owned();
                    if msg.starts_with("partilhartela://") {
                        on_deep_link(msg);
                    } else {
                        focus_current_process_window();
                    }
                }
            }
            let _ = DisconnectNamedPipe(pipe);
            let _ = CloseHandle(pipe);
        });

        true
    }
}

unsafe fn send_to_primary(msg: &str) -> Result<(), String> {
    // Aguarda o pipe ficar disponível.
    let _ = windows::Win32::System::Pipes::WaitNamedPipeW(PIPE_NAME, 1500);

    let handle = CreateFileW(
        PIPE_NAME,
        FILE_GENERIC_WRITE.0,
        windows::Win32::Storage::FileSystem::FILE_SHARE_MODE(0),
        None,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        None,
    )
    .map_err(|e| format!("Não foi possível conectar à instância aberta: {e}"))?;

    let bytes = msg.as_bytes();
    let mut written = 0u32;
    let result = WriteFile(handle, Some(bytes), Some(&mut written), None)
        .map_err(|e| format!("Não foi possível enviar comando para a instância aberta: {e}"));
    let _ = CloseHandle(handle);
    result
}

pub fn focus_current_process_window() {
    unsafe {
        let own_pid = std::process::id();
        let mut data = (own_pid, HWND::default());
        let _ = EnumWindows(Some(enum_focus_proc), LPARAM(&mut data as *mut (u32, HWND) as isize));
        // A callback foca diretamente cada janela encontrada; nada mais a fazer aqui.
        let _ = data;
    }
}

unsafe extern "system" fn enum_focus_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let (own_pid, _) = &mut *(lparam.0 as *mut (u32, HWND));
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != *own_pid {
        return BOOL(1);
    }
    // Tenta trazer a janela principal do processo para frente.
    if IsIconic(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    }
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    BOOL(1)
}

pub fn register_url_protocol() {
    unsafe {
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(err) => {
                eprintln!("[PartilharTela] Falha ao obter caminho do executável para registrar protocolo: {err}");
                return;
            }
        };
        let exe_str = exe.to_string_lossy();
        let command = format!("\"{}\" \"%1\"", exe_str);

        if let Err(err) = set_reg_sz(
            HKEY_CURRENT_USER,
            r"Software\Classes\partilhartela",
            None,
            "URL:PartilharTela Protocol",
        ) {
            eprintln!("[PartilharTela] Falha ao registrar protocolo partilhartela://: {err}");
            return;
        }

        // Valor vazio para "URL Protocol" (presença da chave/valor ativa o protocolo).
        if let Err(err) = set_reg_sz(
            HKEY_CURRENT_USER,
            r"Software\Classes\partilhartela",
            Some("URL Protocol"),
            "",
        ) {
            eprintln!("[PartilharTela] Falha ao marcar URL Protocol: {err}");
            return;
        }

        if let Err(err) = set_reg_sz(
            HKEY_CURRENT_USER,
            r"Software\Classes\partilhartela\shell\open\command",
            None,
            &command,
        ) {
            eprintln!("[PartilharTela] Falha ao registrar comando do protocolo: {err}");
        }
    }
}

unsafe fn set_reg_sz(root: HKEY, subkey: &str, value_name: Option<&str>, value: &str) -> Result<(), String> {
    let subkey_w = wide_null(subkey);
    let mut key: HKEY = HKEY::default();
    let status = RegCreateKeyExW(
        root,
        PCWSTR(subkey_w.as_ptr()),
        Some(0),
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE,
        None,
        &mut key,
        None,
    );
    if status.is_err() {
        return Err(format!("RegCreateKeyExW falhou: {status:?}"));
    }

    let value_name_w = value_name.map(wide_null);
    let value_name_ptr = value_name_w
        .as_ref()
        .map(|v| PCWSTR(v.as_ptr()))
        .unwrap_or(PCWSTR::null());
    let data = wide_null(value);
    let data_bytes: &[u8] = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
    let status = RegSetValueExW(key, value_name_ptr, Some(0), REG_SZ, Some(data_bytes));
    let _ = RegCloseKey(key);
    if status.is_err() {
        return Err(format!("RegSetValueExW falhou: {status:?}"));
    }
    Ok(())
}

pub fn open_url(url: &str) -> Result<(), String> {
    unsafe {
        let op = wide_null("open");
        let url_w = wide_null(url);
        let result = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(url_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        // ShellExecuteW retorna um valor > 32 em caso de sucesso.
        let code = result.0 as isize;
        if code <= 32 {
            return Err(format!("Não foi possível abrir o navegador (código {code})."));
        }
        Ok(())
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    unsafe {
        OpenClipboard(Some(HWND::default())).map_err(|e| format!("Não foi possível abrir a área de transferência: {e}"))?;

        let result = (|| {
            EmptyClipboard().map_err(|e| format!("Não foi possível limpar a área de transferência: {e}"))?;

            let wide = wide_null(text);
            let size_bytes = wide.len() * 2;
            let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, size_bytes)
                .map_err(|e| format!("Não foi possível alocar memória para a área de transferência: {e}"))?;

            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err("Não foi possível bloquear a memória da área de transferência.".to_owned());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);

            let handle = HANDLE(hmem.0);
            let set = SetClipboardData(CF_UNICODETEXT, Some(handle))
                .map_err(|e| format!("Não foi possível definir o conteúdo da área de transferência: {e}"));
            // Em caso de sucesso, o sistema passa a ser dono da memória; não liberar.
            if set.is_ok() {
                std::mem::forget(hmem);
            } else {
                let _ = GlobalFree(Some(hmem));
            }
            set.map(|_| ())
        })();

        let _ = CloseClipboard();
        result
    }
}

pub fn pick_image_file() -> Option<PathBuf> {
    unsafe {
        let filter: Vec<u16> = "Imagens (*.png;*.jpg;*.jpeg;*.webp;*.gif)\0*.png;*.jpg;*.jpeg;*.webp;*.gif\0Todos os arquivos (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title = wide_null("Escolher imagem de fundo");
        let mut file_buf = vec![0u16; MAX_PATH as usize];

        let mut ofn: OPENFILENAMEW = zeroed();
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.lpstrFilter = PCWSTR(filter.as_ptr());
        ofn.lpstrFile = PWSTR(file_buf.as_mut_ptr());
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = PCWSTR(title.as_ptr());
        ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;

        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return None;
        }

        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        if len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&file_buf[..len]);
        Some(PathBuf::from(path))
    }
}

pub fn launch_installer_and_exit(path: &Path) -> Result<(), String> {
    unsafe {
        let op = wide_null("open");
        let path_w = wide_null_os(path.as_os_str());
        let result = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        let code = result.0 as isize;
        if code <= 32 {
            return Err(format!("Não foi possível iniciar o instalador (código {code})."));
        }
    }
    std::process::exit(0);
}
