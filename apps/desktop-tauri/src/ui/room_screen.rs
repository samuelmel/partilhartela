#![allow(dead_code)]

//! Tela da sala: cabeçalho, avisos, trilho lateral, palco, barra de transmissão e
//! confirmação de saída. Compõe os módulos nativos já existentes sem lógica de rede.

use std::collections::HashMap;

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Margin, RichText, Stroke, Vec2};

use crate::config::APP_TITLE;
use crate::types::{ConnectionStatus, RgbaImageData, RoomSnapshot, VideoFrameStore};

use super::share_dock::{ShareDockAction, ShareDockState};
use super::sidebar::{SidebarAction, SidebarState, SIDEBAR_WIDTH};
use super::source_picker::{SourcePickerAction, SourcePickerState};
use super::stage::{StageAction, StageState, StageView};
use super::theme::{
    danger_button, quiet_button, ACCENT, BG_1, BG_2, LINE, NOTICE_WARN_BG, NOTICE_WARN_TEXT,
    TEXT_1, TEXT_2,
};

const NARROW_WIDTH: f32 = 760.0;

/// Estado completo da tela de sala.
#[derive(Default)]
pub struct RoomScreenState {
    pub code: String,
    /// Aviso único recebido ao entrar na sala.
    pub notice: Option<String>,
    /// Último aviso dispensado pelo usuário.
    pub dismissed_notice: Option<String>,
    pub snapshot: RoomSnapshot,
    /// Nome de cada participante por identity (rótulo dos controles de volume).
    pub names: HashMap<String, String>,
    pub rpg_active: bool,
    pub rpg_version: Option<u64>,
    pub rpg_image: Option<RgbaImageData>,
    /// Limite de bitrate em P2P (do `RoomGrant`).
    pub p2p_max_bitrate: u64,
    pub sidebar: SidebarState,
    pub stage: StageState,
    pub dock: ShareDockState,
    pub picker: SourcePickerState,
    pub leave_confirm_open: bool,
    /// Trilho aberto como gaveta em janelas estreitas.
    pub panel_open: bool,
}

/// Ação pedida pela tela de sala.
#[derive(Debug, Clone)]
pub enum RoomScreenAction {
    None,
    Leave,
    Sidebar(SidebarAction),
    Stage(StageAction),
    Dock(ShareDockAction),
    Picker(SourcePickerAction),
}

impl RoomScreenState {
    pub fn new(code: impl Into<String>, notice: Option<String>) -> Self {
        let code = code.into();
        Self {
            sidebar: SidebarState::new(code.clone()),
            code,
            notice,
            p2p_max_bitrate: 2_500_000,
            ..Self::default()
        }
    }

    /// Atualiza os dados vindos do snapshot da sala.
    pub fn update_snapshot(&mut self, snapshot: RoomSnapshot) {
        self.names = snapshot
            .members
            .iter()
            .map(|member| (member.identity.clone(), member.name.clone()))
            .collect();
        self.sidebar.update_from_snapshot(snapshot.members.clone(), snapshot.connection);
        self.sidebar.is_p2p = snapshot.is_p2p;
        self.sidebar.p2p_max_viewers = snapshot.p2p_max_viewers;
        self.snapshot = snapshot;
    }

    /// Define a imagem e a versão do modo RPG recebidas pela rede.
    pub fn set_rpg_image(&mut self, version: u64, image: Option<RgbaImageData>) {
        self.rpg_version = Some(version);
        self.rpg_image = image;
    }

    /// Desenha a tela inteira e devolve uma ação.
    pub fn show(&mut self, ctx: &egui::Context, frames: &VideoFrameStore) -> RoomScreenAction {
        let mut action = RoomScreenAction::None;

        if self.stage.fullscreen {
            let view = stage_view(
                &self.snapshot,
                &self.names,
                &self.sidebar.avatar_textures,
                &self.code,
                self.rpg_active,
                self.rpg_version,
                self.rpg_image.as_ref(),
            );
            let stage_action = self.stage.show(ctx, frames, &view);
            if !matches!(stage_action, StageAction::None) {
                action = RoomScreenAction::Stage(stage_action);
            }
            self.leave_modal(ctx, &mut action);
            return action;
        }

        let narrow = ctx.screen_rect().width() <= NARROW_WIDTH;
        let show_sidebar = !narrow || self.panel_open;

        egui::TopBottomPanel::top(egui::Id::new("pt_room_header"))
            .frame(egui::Frame::new().fill(BG_2).inner_margin(Margin::symmetric(14, 8)))
            .show(ctx, |ui| {
                self.header(ui, narrow, &mut action);
                self.banners(ui);
            });

        if show_sidebar {
            let sidebar_action = egui::SidePanel::left(egui::Id::new("pt_room_sidebar"))
                .resizable(false)
                .min_width(SIDEBAR_WIDTH)
                .max_width(SIDEBAR_WIDTH)
                .frame(egui::Frame::new().fill(BG_1))
                .show(ctx, |ui| self.sidebar.show(ui))
                .inner;
            match sidebar_action {
                SidebarAction::None => {}
                SidebarAction::Leave => self.leave_confirm_open = true,
                other => action = RoomScreenAction::Sidebar(other),
            }
        }

        egui::TopBottomPanel::bottom(egui::Id::new("pt_room_dock"))
            .frame(egui::Frame::new().fill(BG_2).inner_margin(Margin::symmetric(14, 8)))
            .show(ctx, |ui| {
                let dock_action = self.dock.show(
                    ui,
                    self.snapshot.is_p2p,
                    self.p2p_max_bitrate,
                    self.snapshot.p2p_max_viewers,
                );
                if !matches!(dock_action, ShareDockAction::None) {
                    action = RoomScreenAction::Dock(dock_action);
                }
            });

        let view = stage_view(
            &self.snapshot,
            &self.names,
            &self.sidebar.avatar_textures,
            &self.code,
            self.rpg_active,
            self.rpg_version,
            self.rpg_image.as_ref(),
        );
        let stage_action = self.stage.show(ctx, frames, &view);
        if !matches!(stage_action, StageAction::None) {
            action = RoomScreenAction::Stage(stage_action);
        }

        let picker_action = self.picker.show(ctx);
        if !matches!(picker_action, SourcePickerAction::None) {
            action = RoomScreenAction::Picker(picker_action);
        }

        self.leave_modal(ctx, &mut action);
        action
    }

    fn header(&mut self, ui: &mut egui::Ui, narrow: bool, action: &mut RoomScreenAction) {
        ui.horizontal(|ui| {
            let (mark, _) = ui.allocate_exact_size(Vec2::splat(24.0), egui::Sense::hover());
            ui.painter().rect_filled(mark, CornerRadius::same(6), ACCENT);
            ui.painter().text(
                mark.center(),
                Align2::CENTER_CENTER,
                "P",
                FontId::proportional(14.0),
                Color32::WHITE,
            );
            if ui
                .add(quiet_button(
                    RichText::new(APP_TITLE).size(15.0).strong().color(TEXT_1),
                ))
                .clicked()
            {
                self.leave_confirm_open = true;
            }

            if narrow {
                let label = if self.panel_open {
                    "Fechar painel"
                } else {
                    "Participantes"
                };
                if ui.add(quiet_button(RichText::new(label).color(TEXT_2))).clicked() {
                    self.panel_open = !self.panel_open;
                }
            }

            let count = self.snapshot.members.len();
            let people = if count == 1 { "pessoa" } else { "pessoas" };
            ui.label(
                RichText::new(format!(
                    "Sala {}  {} {}",
                    self.code, count, people
                ))
                .size(15.0)
                .strong()
                .color(TEXT_1),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(quiet_button(
                        RichText::new("Sair da sala").color(TEXT_2),
                    ))
                    .clicked()
                {
                    self.leave_confirm_open = true;
                }
            });
        });
        let _ = action;
    }

    fn banners(&mut self, ui: &mut egui::Ui) {
        let notice = self
            .notice
            .clone()
            .filter(|text| self.dismissed_notice.as_deref() != Some(text.as_str()));
        if let Some(text) = notice {
            self.banner(ui, &text, false);
            if ui
                .add(quiet_button(RichText::new("Ok").color(TEXT_2)))
                .clicked()
            {
                self.dismissed_notice = self.notice.clone();
            }
        }

        if self.snapshot.connection == ConnectionStatus::Reconnecting {
            self.banner(ui, "Conexão instável. Reconectando à sala…", true);
        }

        for issue in &self.snapshot.issues {
            self.banner(ui, issue, true);
        }
    }

    fn banner(&self, ui: &mut egui::Ui, text: &str, warn: bool) {
        egui::Frame::new()
            .fill(if warn { NOTICE_WARN_BG } else { BG_1 })
            .stroke(Stroke::new(1.0_f32, LINE))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(text)
                        .size(13.0)
                        .color(if warn { NOTICE_WARN_TEXT } else { TEXT_2 }),
                );
            });
    }

    fn leave_modal(&mut self, ctx: &egui::Context, action: &mut RoomScreenAction) {
        if !self.leave_confirm_open {
            return;
        }
        let code = self.code.clone();
        let modal = egui::Modal::new(egui::Id::new("pt_leave_confirm"))
            .frame(
                egui::Frame::new()
                    .fill(BG_2)
                    .stroke(Stroke::new(1.0_f32, LINE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(18)),
            )
            .show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(RichText::new("Sair da sala?").size(18.0).strong().color(TEXT_1));
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("Você vai sair da sala {code}."))
                        .size(14.0)
                        .color(TEXT_2),
                );
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    let confirm = danger_button(
                        RichText::new("Sair da sala").color(Color32::WHITE),
                    );
                    let confirmed = ui.add(confirm).clicked();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cancel = ui.add(quiet_button(
                            RichText::new("Cancelar").color(TEXT_2),
                        ));
                        (cancel.clicked(), confirmed)
                    })
                    .inner
                })
                .inner
            });

        let result = modal.inner;
        if modal.should_close() || result.0 {
            self.leave_confirm_open = false;
        }
        if result.1 {
            self.leave_confirm_open = false;
            *action = RoomScreenAction::Leave;
        }
    }
}

fn stage_view<'a>(
    snapshot: &'a RoomSnapshot,
    names: &'a HashMap<String, String>,
    avatars: &'a HashMap<String, egui::TextureHandle>,
    code: &'a str,
    rpg_active: bool,
    rpg_version: Option<u64>,
    rpg_image: Option<&'a RgbaImageData>,
) -> StageView<'a> {
    let local_sharing = snapshot
        .members
        .iter()
        .any(|member| member.is_local && member.sharing);
    StageView {
        streams: &snapshot.streams,
        audio_identities: &snapshot.active_audio_identities,
        rpg_active,
        rpg_version,
        rpg_image,
        code,
        is_p2p: snapshot.is_p2p,
        local_sharing,
        names,
        avatars,
    }
}
