import { useEffect, useRef, useState, type JSX } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { AlertIcon, ScreenIcon, StopIcon, VolumeIcon, VolumeOffIcon } from '../../../shared/ui/icons';
import { P2pRoom, type P2pIceServer, type P2pSender } from '../../../shared/ui/p2pRoom';
import { qualities, qualityKeys, isQualityKey, type QualityKey } from '../../../shared/ui/qualities';
import type { RoomLike } from '../../../shared/ui/roomState';
import { announceScreenRepublish } from '../../../shared/ui/shareSounds';
import { requestShareGrant } from './session';
import { SourcePicker, type CaptureSource } from './SourcePicker';

type AudioMode = 'none' | 'system' | 'application' | 'system-excluding';
type AudioProcess = { pid: number; name: string };
type ShareState = 'idle' | 'starting' | 'live';
type ShareEvent = { state: 'starting' | 'live' | 'stopped' | 'error'; message?: string };
type ViewerStateEvent = { peerId: string; state: 'connected' | 'failed' | 'closed' };

/** Transmissor P2P do app: o webview só repassa a negociação; o Rust mantém uma conexão por espectador. */
const tauriSender: P2pSender = {
  addViewer: (peerId: string, iceServers: P2pIceServer[]) => invoke<string>('p2p_add_viewer', { peerId, iceServers }),
  acceptAnswer: (peerId: string, sdp: string) => invoke<void>('p2p_accept_answer', { peerId, sdp }),
  removeViewer: (peerId: string) => invoke<void>('p2p_remove_viewer', { peerId }),
  stop: () => invoke<void>('stop_share')
};

function errorText(error: unknown): string {
  return typeof error === 'string' ? error : error instanceof Error ? error.message : 'Não foi possível transmitir a tela.';
}

/**
 * "Texto e código" manda menos quadros por segundo com o mesmo bitrate: cada quadro fica mais nítido
 * (leitura). "Movimento e jogos" mantém a taxa de quadros do preset.
 */
function presetFor(key: QualityKey, motion: boolean): { width: number; height: number; fps: number; bitrate: number } {
  const preset = qualities[key];
  return { width: preset.width, height: preset.height, fps: motion ? preset.fps : Math.min(preset.fps, 15), bitrate: preset.bitrate };
}

const modeHints = {
  motion: 'Movimento e jogos: mantém todos os quadros por segundo da qualidade escolhida. Bom para jogos, vídeos e cutscenes; texto pequeno pode ficar um pouco borrado quando a imagem muda muito.',
  detail: 'Texto e código: manda no máximo 15 quadros por segundo, mas cada quadro fica mais nítido. Bom para ler documentos, código e fichas; movimento rápido fica mais travado.'
} as const;

/** Controles da transmissão feita pelo Rust (captura + LiveKit nativos, ou conexão direta P2P). */
export function ShareDock({ room, code, rpgActive }: { room: RoomLike; code: string; rpgActive: boolean }): JSX.Element {
  const p2pRoom = room instanceof P2pRoom ? room : undefined;
  const lkRoom = room instanceof P2pRoom ? undefined : room;
  const [quality, setQuality] = useState<QualityKey>('1080p30');
  const [motion, setMotion] = useState(true);
  const [applying, setApplying] = useState(false);
  const lastSourceRef = useRef<CaptureSource>();
  const [audioMode, setAudioMode] = useState<AudioMode>('system');
  const [processes, setProcesses] = useState<AudioProcess[]>([]);
  const [audioPid, setAudioPid] = useState<number | null>(null);
  const [state, setState] = useState<ShareState>('idle');
  const [muted, setMuted] = useState(false);
  const [hasAudio, setHasAudio] = useState(false);
  const [notice, setNotice] = useState('');
  const busyRef = useRef(false);
  const applyingRef = useRef(false);
  // Retomada ao migrar do LiveKit para o P2P: o que este dock precisa lembrar para republicar sem a pessoa fazer nada.
  const intentRef = useRef(false); // há transmissão desejada (só a pessoa, ao parar, ou uma falha de início, desliga)
  const staleAtRef = useRef(0); // quando o Rust parou sozinho (a queda do LiveKit derruba a transmissão nativa)
  const stateRef = useRef<ShareState>('idle');
  const mutedRef = useRef(false);
  // Mute escolhido pela pessoa: sobrevive à queda do Rust (que zera `muted`) para a retomada reaplicar.
  const intentMutedRef = useRef(false);
  const prevRoomRef = useRef<RoomLike>(room);
  stateRef.current = state;
  mutedRef.current = muted;
  const [picker, setPicker] = useState<{ sources: CaptureSource[]; loading: boolean; error: string } | null>(null);

  useEffect(() => {
    const unlisten = listen<ShareEvent>('share:state', ({ payload }) => {
      if (payload.state === 'starting') setState('starting');
      else if (payload.state === 'live') {
        staleAtRef.current = 0;
        setState('live');
      } else {
        if (!busyRef.current && !applyingRef.current) staleAtRef.current = Date.now();
        setState('idle');
        setMuted(false);
        if (payload.state === 'error' && payload.message) setNotice(payload.message);
        // Em P2P o Rust parou sozinho (erro de captura ou janela fechada): avisa a sala, a menos que seja uma troca.
        if (p2pRoom && !busyRef.current && !applyingRef.current) void p2pRoom.endShare();
      }
    });
    return () => {
      void unlisten.then((off) => off());
    };
  }, [p2pRoom]);

  // Espectador P2P que caiu ou fechou: o Rust já liberou a conexão; a sala esquece o peer.
  useEffect(() => {
    if (!p2pRoom) return;
    const unlisten = listen<ViewerStateEvent>('p2p-viewer-state', ({ payload }) => {
      if (payload.state === 'failed' || payload.state === 'closed') p2pRoom.dropViewer(payload.peerId);
    });
    return () => {
      void unlisten.then((off) => off());
    };
  }, [p2pRoom]);

  // Em P2P não há metadata do LiveKit: o Rust só sabe do Modo RPG por este comando (vídeo parado enquanto ativo).
  useEffect(() => {
    if (!p2pRoom || state !== 'live') return;
    void invoke('p2p_set_rpg', { active: rpgActive }).catch((error: unknown) => setNotice(errorText(error)));
  }, [p2pRoom, state, rpgActive]);

  async function loadProcesses(): Promise<void> {
    try {
      const list = await invoke<AudioProcess[]>('list_audio_processes');
      setProcesses(list);
      setAudioPid((current) => (current !== null && list.some((item) => item.pid === current) ? current : null));
    } catch (error) {
      setNotice(errorText(error));
    }
  }

  function changeAudioMode(mode: AudioMode): void {
    setAudioMode(mode);
    if (mode === 'application' || mode === 'system-excluding') void loadProcesses();
  }

  async function openPicker(): Promise<void> {
    setNotice('');
    if (audioMode === 'application' || audioMode === 'system-excluding') void loadProcesses();
    setPicker({ sources: [], loading: true, error: '' });
    try {
      const sources = await invoke<CaptureSource[]>('list_sources');
      setPicker({ sources, loading: false, error: '' });
    } catch (error) {
      setPicker({ sources: [], loading: false, error: errorText(error) });
    }
  }

  async function start(source: CaptureSource, overrides?: { quality: QualityKey; motion: boolean }): Promise<boolean> {
    if (busyRef.current) return false;
    // Som de um aplicativo: sem escolha própria, sugere o dono da janela transmitida.
    const pid = audioPid ?? (audioMode === 'application' ? source.pid ?? null : null);
    if ((audioMode === 'application' || audioMode === 'system-excluding') && pid === null) {
      setPicker((current) => (current ? { ...current, error: 'Escolha o aplicativo do som antes de transmitir.' } : current));
      return false;
    }
    busyRef.current = true;
    setNotice('');
    try {
      const preset = presetFor(overrides?.quality ?? quality, overrides?.motion ?? motion);
      if (p2pRoom) {
        // Conexão direta: sem token de transmissão. O Rust captura e codifica; o webview negocia com cada espectador.
        const maxBitrate = Math.min(preset.bitrate, p2pRoom.limits.maxBitrate);
        await invoke('p2p_start_share', {
          quality: { ...preset, bitrate: maxBitrate },
          audio: audioMode,
          audioPid: pid,
          source: source.id,
          maxBitrate
        });
        p2pRoom.beginShare(tauriSender, { hasAudio: audioMode !== 'none' });
      } else if (lkRoom) {
        const grant = await requestShareGrant(code, lkRoom.localParticipant.name || 'Visitante', lkRoom.localParticipant.identity);
        await invoke('start_share', {
          url: grant.url,
          token: grant.token,
          quality: preset,
          audio: audioMode,
          audioPid: pid,
          source: source.id
        });
      }
      lastSourceRef.current = source;
      intentRef.current = true;
      intentMutedRef.current = false;
      setPicker(null);
      setHasAudio(audioMode !== 'none');
      setMuted(false);
      return true;
    } catch (error) {
      intentRef.current = false;
      setState('idle');
      if (picker) setPicker((current) => (current ? { ...current, error: errorText(error) } : current));
      else setNotice(errorText(error));
      return false;
    } finally {
      busyRef.current = false;
    }
  }

  /** Sala migrou do LiveKit para o P2P: para a captura do LiveKit e republica a mesma fonte, qualidade, modo e som. */
  async function resumeOnP2p(source: CaptureSource): Promise<void> {
    if (!p2pRoom || busyRef.current || applyingRef.current) return;
    const wasMuted = intentMutedRef.current;
    setApplying(true);
    applyingRef.current = true;
    setNotice('');
    try {
      await invoke('stop_share').catch(() => undefined);
      if (await start(source)) {
        if (wasMuted) {
          await invoke('set_share_audio_muted', { muted: true });
          p2pRoom.setAudioMuted(true);
          intentMutedRef.current = true;
          setMuted(true);
        }
      } else {
        setNotice((current) => `Não foi possível retomar a transmissão na conexão direta. ${current}`.trim());
      }
    } catch (error) {
      setNotice(errorText(error));
    } finally {
      applyingRef.current = false;
      setApplying(false);
    }
  }

  useEffect(() => {
    const previous = prevRoomRef.current;
    prevRoomRef.current = room;
    if (previous === room || !p2pRoom || previous instanceof P2pRoom) return;
    const source = lastSourceRef.current;
    const recent = stateRef.current === 'live' || Date.now() - staleAtRef.current < 30_000;
    if (intentRef.current && source && recent) void resumeOnP2p(source);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [room]);

  /** Troca qualidade ou modo com a transmissão no ar: republica a mesma fonte e o mesmo som com os novos valores. */
  async function changeLive(nextQuality: QualityKey, nextMotion: boolean): Promise<void> {
    setQuality(nextQuality);
    setMotion(nextMotion);
    const source = lastSourceRef.current;
    if (state !== 'live' || !source || applying || busyRef.current) return;
    setApplying(true);
    applyingRef.current = true;
    setNotice('');
    try {
      if (p2pRoom) {
        await p2pRoom.endShare();
      } else if (lkRoom) {
        await announceScreenRepublish(lkRoom);
      }
      await invoke('stop_share');
      await start(source, { quality: nextQuality, motion: nextMotion });
    } catch (error) {
      setNotice(errorText(error));
    } finally {
      applyingRef.current = false;
      setApplying(false);
    }
  }

  async function stop(): Promise<void> {
    intentRef.current = false;
    intentMutedRef.current = false;
    try {
      if (p2pRoom) await p2pRoom.endShare();
      await invoke('stop_share');
    } catch (error) {
      setNotice(errorText(error));
    }
  }

  async function toggleMuted(): Promise<void> {
    try {
      await invoke('set_share_audio_muted', { muted: !muted });
      p2pRoom?.setAudioMuted(!muted);
      intentMutedRef.current = !muted;
      setMuted(!muted);
    } catch (error) {
      setNotice(errorText(error));
    }
  }

  const starting = state === 'starting';

  return (
    <footer className="dock" aria-label="Sua transmissão">
      {notice && (
        <p className="notice notice-error" role="alert">
          <AlertIcon size={18} />
          <span>{notice}</span>
          <button type="button" className="btn btn-quiet" onClick={() => setNotice('')}>Ok</button>
        </p>
      )}

      {state === 'live' || applying ? (
        <>
          <div className="dock-state" role="status">
            <span className="dock-live" aria-hidden="true" />
            <span>
              <strong>{applying ? 'Aplicando a mudança…' : 'Você está transmitindo'}</strong>
              {!applying && (hasAudio ? (muted ? ', som mutado para todos' : ', com som') : ', sem som')}
            </span>
          </div>
          <div className="dock-settings">
            <label className="sr-only" htmlFor="tauri-live-quality">Qualidade</label>
            <select
              id="tauri-live-quality"
              className="select select-sm"
              value={quality}
              onChange={(event) => isQualityKey(event.target.value) && void changeLive(event.target.value, motion)}
              disabled={applying}
            >
              {qualityKeys.map((key) => <option key={key} value={key}>{qualities[key].label}</option>)}
            </select>
            <label className="sr-only" htmlFor="tauri-live-mode">Modo</label>
            <select
              id="tauri-live-mode"
              className="select select-sm"
              value={motion ? 'motion' : 'detail'}
              onChange={(event) => void changeLive(quality, event.target.value === 'motion')}
              disabled={applying}
            >
              <option value="motion">Movimento e jogos</option>
              <option value="detail">Texto e código</option>
            </select>
          </div>
          <div className="dock-actions">
            {hasAudio && (
              <button type="button" className={`btn ${muted ? 'btn-toggle' : ''}`} aria-pressed={muted} onClick={() => void toggleMuted()} disabled={applying}>
                {muted ? <VolumeOffIcon size={18} /> : <VolumeIcon size={18} />}
                {muted ? 'Ativar som' : 'Mutar som'}
              </button>
            )}
            <button type="button" className="btn btn-danger" onClick={() => void stop()} disabled={applying}>
              <StopIcon size={18} />Parar transmissão
            </button>
          </div>
        </>
      ) : (
        <>
          <div className="dock-state">
            <label className="sr-only" htmlFor="tauri-audio">Som</label>
            <select
              id="tauri-audio"
              className="select select-sm"
              value={audioMode}
              onChange={(event) => changeAudioMode(event.target.value as AudioMode)}
              disabled={starting}
            >
              <option value="none">Sem som</option>
              <option value="system">Som do sistema</option>
              <option value="application">Som de um aplicativo</option>
              <option value="system-excluding">Sistema, menos um aplicativo</option>
            </select>
            {(audioMode === 'application' || audioMode === 'system-excluding') && (
              <>
                <label className="sr-only" htmlFor="tauri-audio-app">Aplicativo</label>
                <select
                  id="tauri-audio-app"
                  className="select select-sm"
                  value={audioPid ?? ''}
                  onChange={(event) => setAudioPid(event.target.value ? Number(event.target.value) : null)}
                  disabled={starting}
                >
                  <option value="">{audioMode === 'application' ? 'Dono da janela escolhida' : 'Escolha o aplicativo'}</option>
                  {processes.map((item) => <option key={item.pid} value={item.pid}>{item.name}</option>)}
                </select>
              </>
            )}
          </div>
          <div className="dock-settings">
            <label className="sr-only" htmlFor="tauri-quality">Qualidade</label>
            <select
              id="tauri-quality"
              className="select select-sm"
              value={quality}
              onChange={(event) => isQualityKey(event.target.value) && setQuality(event.target.value)}
              disabled={starting}
            >
              {qualityKeys.map((key) => <option key={key} value={key}>{qualities[key].label}</option>)}
            </select>
            <label className="sr-only" htmlFor="tauri-mode">Modo</label>
            <select
              id="tauri-mode"
              className="select select-sm"
              value={motion ? 'motion' : 'detail'}
              onChange={(event) => setMotion(event.target.value === 'motion')}
              disabled={starting}
            >
              <option value="motion">Movimento e jogos</option>
              <option value="detail">Texto e código</option>
            </select>
          </div>
          <div className="dock-actions">
            <button type="button" className="btn btn-primary" onClick={() => void openPicker()} disabled={starting} aria-busy={starting}>
              {starting ? <span className="spinner" aria-hidden="true" /> : <ScreenIcon size={18} />}
              {starting ? 'Iniciando…' : 'Compartilhar tela'}
            </button>
          </div>
        </>
      )}
      <p className="dock-hint">{modeHints[motion ? 'motion' : 'detail']}</p>
      {p2pRoom && (
        <p className="dock-hint">
          Conexão direta (P2P): a imagem é limitada a {(Math.min(qualities[quality].bitrate, p2pRoom.limits.maxBitrate) / 1_000_000).toLocaleString('pt-BR', { maximumFractionDigits: 1 })} Mbps por espectador, para até {p2pRoom.limits.maxViewers} espectadores.
        </p>
      )}
      {picker && (
        <SourcePicker
          sources={picker.sources}
          loading={picker.loading}
          starting={starting}
          error={picker.error}
          onClose={() => !starting && setPicker(null)}
          onRefresh={() => void openPicker()}
          onSelect={(source) => void start(source)}
        />
      )}
    </footer>
  );
}
