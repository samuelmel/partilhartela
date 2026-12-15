#![allow(dead_code)]

//! Barra inferior de transmissão: escolha de som, qualidade e modo, e controle da transmissão
//! nativa (captura e codificação feitas pelo Rust).

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};

use crate::types::{
    AudioMode, AudioProcess, CaptureSourceItem, QualityKey, ShareStateKind, QUALITIES,
};

use super::theme::{
    danger_button, primary_button, quiet_button, BG_3, NOTICE_ERROR_BG, NOTICE_ERROR_TEXT, OK,
    TEXT_1, TEXT_3, WARN_TEXT,
};

const MOTION_HINT: &str = "Movimento e jogos: mantém todos os quadros por segundo da qualidade escolhida. Bom para jogos, vídeos e cutscenes; texto pequeno pode ficar um pouco borrado quando a imagem muda muito.";
const DETAIL_HINT: &str = "Texto e código: manda no máximo 15 quadros por segundo, mas cada quadro fica mais nítido. Bom para ler documentos, código e fichas; movimento rápido fica mais travado.";

/// Estado local da barra de transmissão.
pub struct ShareDockState {
    pub quality: QualityKey,
    pub motion: bool,
    pub audio_mode: AudioMode,
    pub audio_pid: Option<u32>,
    pub audio_processes: Vec<AudioProcess>,
    pub share_state: ShareStateKind,
    pub muted: bool,
    pub applying: bool,
    pub error: String,
    pub last_source: Option<CaptureSourceItem>,
    pub had_audio: bool,
}

impl Default for ShareDockState {
    fn default() -> Self {
        Self {
            quality: QualityKey::P1080Fps30,
            motion: true,
            audio_mode: AudioMode::System,
            audio_pid: None,
            audio_processes: Vec::new(),
            share_state: ShareStateKind::Idle,
            muted: false,
            applying: false,
            error: String::new(),
            last_source: None,
            had_audio: false,
        }
    }
}

/// Ação pedida pela barra para quem hospeda o app executar.
#[derive(Debug, Clone)]
pub enum ShareDockAction {
    None,
    OpenPicker,
    RefreshAudioProcesses,
    StopShare,
    ToggleMute(bool),
    ChangeLiveQuality {
        source: CaptureSourceItem,
        quality: QualityKey,
        motion: bool,
        audio_mode: AudioMode,
        audio_pid: Option<u32>,
    },
}

impl ShareDockState {
    /// Registra os processos de áudio carregados pelo comando nativo.
    pub fn set_audio_processes(&mut self, processes: Vec<AudioProcess>) {
        if let Some(pid) = self.audio_pid {
            if !processes.iter().any(|item| item.pid == pid) {
                self.audio_pid = None;
            }
        }
        self.audio_processes = processes;
    }

    /// Desenha a barra e devolve uma ação.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        is_p2p: bool,
        p2p_max_bitrate: u64,
        p2p_max_viewers: usize,
    ) -> ShareDockAction {
        let mut action = ShareDockAction::None;
        self.error_alert(ui);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
            if self.share_state == ShareStateKind::Live || self.applying {
                self.live_state(ui, &mut action);
            } else {
                self.idle_controls(ui, &mut action);
            }
        });

        ui.add_space(2.0);
        ui.label(
            RichText::new(if self.motion { MOTION_HINT } else { DETAIL_HINT })
                .size(12.0)
                .color(TEXT_3),
        );

        if is_p2p {
            let preset = self.quality.preset();
            let mbps = (preset.bitrate.min(p2p_max_bitrate.max(1)) as f64) / 1_000_000.0;
            ui.label(
                RichText::new(format!(
                    "Conexão direta (P2P): a imagem é limitada a {} Mbps por espectador, para até {} espectadores.",
                    pt_br_decimal(mbps),
                    p2p_max_viewers
                ))
                .size(12.0)
                .color(WARN_TEXT),
            );
        }

        action
    }

    fn error_alert(&mut self, ui: &mut egui::Ui) {
        if self.error.is_empty() {
            return;
        }
        let mut dismiss = false;
        egui::Frame::new()
            .fill(NOTICE_ERROR_BG)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.error.as_str())
                            .size(13.0)
                            .color(NOTICE_ERROR_TEXT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(quiet_button(
                                RichText::new("Ok").color(NOTICE_ERROR_TEXT),
                            ))
                            .clicked()
                        {
                            dismiss = true;
                        }
                    });
                });
            });
        if dismiss {
            self.error.clear();
        }
    }

    fn live_state(&mut self, ui: &mut egui::Ui, action: &mut ShareDockAction) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.0, OK);
            if self.applying {
                ui.label(RichText::new("Aplicando a mudança…").strong().color(TEXT_1));
            } else {
                let suffix = if self.had_audio {
                    if self.muted {
                        ", som mutado para todos"
                    } else {
                        ", com som"
                    }
                } else {
                    ", sem som"
                };
                ui.label(
                    RichText::new(format!("Você está transmitindo{suffix}"))
                        .strong()
                        .color(TEXT_1),
                );
            }
        });

        let quality_changed = self.quality_combo(ui);
        let mode_changed = self.mode_combo(ui);
        if (quality_changed || mode_changed) && !self.applying {
            if let Some(source) = self.last_source.clone() {
                *action = ShareDockAction::ChangeLiveQuality {
                    source,
                    quality: self.quality,
                    motion: self.motion,
                    audio_mode: self.audio_mode,
                    audio_pid: self.audio_pid,
                };
            }
        }

        if self.had_audio {
            let label = if self.muted { "Ativar som" } else { "Mutar som" };
            let button = egui::Button::new(RichText::new(label).color(TEXT_1))
                .fill(BG_3)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(6));
            if ui.add_enabled(!self.applying, button).clicked() {
                self.muted = !self.muted;
                *action = ShareDockAction::ToggleMute(self.muted);
            }
        }

        let stop = danger_button(RichText::new("Parar transmissão").color(Color32::WHITE));
        if ui.add_enabled(!self.applying, stop).clicked() {
            *action = ShareDockAction::StopShare;
        }
    }

    fn idle_controls(&mut self, ui: &mut egui::Ui, action: &mut ShareDockAction) {
        let starting = self.share_state == ShareStateKind::Starting;

        let mut next_mode = self.audio_mode;
        egui::ComboBox::from_label("Som")
            .selected_text(self.audio_mode.label())
            .show_ui(ui, |ui| {
                for mode in [
                    AudioMode::None,
                    AudioMode::System,
                    AudioMode::Application,
                    AudioMode::SystemExcluding,
                ] {
                    if ui
                        .selectable_label(self.audio_mode == mode, mode.label())
                        .clicked()
                    {
                        next_mode = mode;
                    }
                }
            });
        if next_mode != self.audio_mode {
            self.audio_mode = next_mode;
            if matches!(next_mode, AudioMode::Application | AudioMode::SystemExcluding) {
                *action = ShareDockAction::RefreshAudioProcesses;
            }
        }

        if matches!(self.audio_mode, AudioMode::Application | AudioMode::SystemExcluding) {
            let empty_label = if self.audio_mode == AudioMode::Application {
                "Dono da janela escolhida"
            } else {
                "Escolha o aplicativo"
            };
            let selected = self
                .audio_pid
                .and_then(|pid| self.audio_processes.iter().find(|p| p.pid == pid))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| empty_label.to_owned());
            let mut next_pid = self.audio_pid;
            egui::ComboBox::from_label("Aplicativo")
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(self.audio_pid.is_none(), empty_label).clicked() {
                        next_pid = None;
                    }
                    for process in &self.audio_processes {
                        if ui
                            .selectable_label(self.audio_pid == Some(process.pid), &process.name)
                            .clicked()
                        {
                            next_pid = Some(process.pid);
                        }
                    }
                });
            self.audio_pid = next_pid;
        }

        self.quality_combo(ui);
        self.mode_combo(ui);

        let label = if starting { "Iniciando…" } else { "Compartilhar tela" };
        let button = primary_button(RichText::new(label).color(Color32::WHITE));
        if ui.add_enabled(!starting, button).clicked() {
            *action = ShareDockAction::OpenPicker;
        }
    }

    fn quality_combo(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let selected = self.quality;
        egui::ComboBox::from_label("Qualidade")
            .selected_text(selected.preset().label)
            .show_ui(ui, |ui| {
                for preset in QUALITIES {
                    if ui
                        .selectable_label(selected == preset.key, preset.label)
                        .clicked()
                        && selected != preset.key
                    {
                        self.quality = preset.key;
                        changed = true;
                    }
                }
            });
        changed
    }

    fn mode_combo(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let selected = self.motion;
        egui::ComboBox::from_label("Modo")
            .selected_text(if selected {
                "Movimento e jogos"
            } else {
                "Texto e código"
            })
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(selected, "Movimento e jogos")
                    .clicked()
                    && !selected
                {
                    self.motion = true;
                    changed = true;
                }
                if ui
                    .selectable_label(!selected, "Texto e código")
                    .clicked()
                    && selected
                {
                    self.motion = false;
                    changed = true;
                }
            });
        changed
    }
}

fn pt_br_decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < f64::EPSILON {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{:.1}", rounded).replace('.', ",")
    }
}
