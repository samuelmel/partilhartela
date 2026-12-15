#![allow(dead_code)]

//! Trilho lateral da sala (248px): código, transmissões, participantes, modo RPG e rodapé
//! com o estado da conexão. Reproduz `RoomSidebar.tsx` e `RpgControl.tsx`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Margin, Sense, Stroke, StrokeKind, Vec2,
};

use crate::types::{ConnectionStatus, Member};

use super::theme::{
    avatar_widget, status_badge, ACCENT_TEXT, BG_0, BG_1, BG_3, DANGER_TEXT, LINE, OK, TEXT_1,
    TEXT_2, TEXT_3, TEXT_OFF, WARN, WARN_TEXT,
};

/// Largura fixa do trilho, igual a `.room-shell` (`grid-template-columns: 248px ...`).
pub const SIDEBAR_WIDTH: f32 = 248.0;

/// Tempo que "Copiado" fica no botão antes de voltar a "Copiar convite".
const COPY_FEEDBACK: Duration = Duration::from_millis(2200);

/// Ação pedida pelo trilho lateral.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarAction {
    None,
    CopyInvite,
    Leave,
    UploadRpgNew,
    UseLastRpg,
    DisableRpg,
}

/// Estado exibido pelo trilho lateral.
pub struct SidebarState {
    /// Código da sala (6 caracteres).
    pub code: String,
    /// Participantes da sala.
    pub members: Vec<Member>,
    /// Estado da conexão LiveKit/P2P.
    pub connection: ConnectionStatus,
    /// Sala em conexão direta.
    pub is_p2p: bool,
    /// Limite de espectadores por transmissão em P2P.
    pub p2p_max_viewers: usize,
    /// Quem criou a sala vê o controle do modo RPG.
    pub is_host: bool,
    /// Modo RPG ligado.
    pub rpg_active: bool,
    /// Existe uma imagem anterior para reativar o modo RPG.
    pub rpg_has_last: bool,
    /// Erro temporário da última cópia.
    pub copy_error: Option<String>,
    /// Momento da última cópia bem-sucedida.
    pub copied_at: Option<Instant>,
    /// Balão "O que é o P2P" aberto.
    pub p2p_open: bool,
    /// Texturas de avatar por identity.
    pub avatar_textures: HashMap<String, egui::TextureHandle>,
    /// Prévia da imagem do modo RPG.
    pub rpg_thumb: Option<egui::TextureHandle>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            code: String::new(),
            members: Vec::new(),
            connection: ConnectionStatus::Connecting,
            is_p2p: false,
            p2p_max_viewers: 8,
            is_host: false,
            rpg_active: false,
            rpg_has_last: false,
            copy_error: None,
            copied_at: None,
            p2p_open: false,
            avatar_textures: HashMap::new(),
            rpg_thumb: None,
        }
    }
}

impl SidebarState {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            ..Self::default()
        }
    }

    /// Marca a cópia como bem-sucedida, iniciando o feedback de 2,2s.
    pub fn mark_copied(&mut self) {
        self.copied_at = Some(Instant::now());
        self.copy_error = None;
    }

    /// Mostra uma mensagem de erro de cópia (ex.: sem acesso à área de transferência).
    pub fn set_copy_error(&mut self, message: impl Into<String>) {
        self.copy_error = Some(message.into());
        self.copied_at = None;
    }

    /// Guarda a textura de avatar de um participante.
    pub fn set_avatar(&mut self, identity: impl Into<String>, texture: egui::TextureHandle) {
        self.avatar_textures.insert(identity.into(), texture);
    }

    /// Atualiza o estado a partir de um snapshot da sala.
    pub fn update_from_snapshot(&mut self, members: Vec<Member>, connection: ConnectionStatus) {
        self.members = members;
        self.connection = connection;
    }

    fn showing_copied(&self) -> bool {
        self.copied_at
            .map(|at| at.elapsed() < COPY_FEEDBACK)
            .unwrap_or(false)
    }

    /// Renderiza o trilho inteiro e devolve a ação pedida.
    pub fn show(&mut self, ui: &mut egui::Ui) -> SidebarAction {
        let mut action = SidebarAction::None;

        ui.set_width(SIDEBAR_WIDTH);

        egui::TopBottomPanel::bottom(egui::Id::new("pt_sidebar_footer"))
            .frame(
                egui::Frame::new()
                    .fill(BG_0)
                    .inner_margin(Margin::same(10)),
            )
            .show_inside(ui, |ui| {
                ui.set_width(ui.available_width());
                self.footer(ui, &mut action);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG_1))
            .show_inside(ui, |ui| {
                ui.set_width(ui.available_width());
                self.header(ui, &mut action);
                let list_action = egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.list(ui))
                    .inner;
                if list_action != SidebarAction::None {
                    action = list_action;
                }
            });

        action
    }

    fn header(&mut self, ui: &mut egui::Ui, action: &mut SidebarAction) {
        egui::Frame::new()
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new("Código da sala")
                        .size(12.0)
                        .strong()
                        .color(TEXT_3),
                );
                ui.add_space(6.0);
                self.code_tiles(ui);
                ui.add_space(8.0);

                let copied = self.showing_copied();
                if copied {
                    ui.ctx().request_repaint_after(COPY_FEEDBACK);
                }
                let label = if copied { "Copiado" } else { "Copiar convite" };
                let button = egui::Button::new(
                    egui::RichText::new(label).size(13.0).strong().color(TEXT_1),
                )
                .fill(BG_3)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(6));
                if ui
                    .add_sized([ui.available_width(), 36.0], button)
                    .clicked()
                {
                    *action = SidebarAction::CopyInvite;
                }

                if let Some(error) = self.copy_error.as_ref() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(error).size(12.0).color(DANGER_TEXT));
                }
            });
    }

    fn code_tiles(&mut self, ui: &mut egui::Ui) {
        let gap = 4.0;
        let width = ui.available_width();
        let tile_width = ((width - gap * 5.0) / 6.0).max(18.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let chars: Vec<char> = self.code.chars().collect();
            for index in 0..6 {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(tile_width, 42.0), Sense::hover());
                let painter = ui.painter();
                painter.rect_filled(rect, CornerRadius::same(6), BG_0);
                painter.line_segment(
                    [
                        egui::pos2(rect.left() + 2.0, rect.bottom()),
                        egui::pos2(rect.right() - 2.0, rect.bottom()),
                    ],
                    Stroke::new(2.0, LINE),
                );
                if let Some(ch) = chars.get(index) {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        ch.to_uppercase().to_string(),
                        FontId::monospace(20.0),
                        TEXT_1,
                    );
                }
            }
        });
    }

    fn list(&mut self, ui: &mut egui::Ui) -> SidebarAction {
        let mut action = SidebarAction::None;
        ui.add_space(8.0);

        let sharing_count = self.members.iter().filter(|m| m.sharing).count();
        let watching_count = self.members.len() - sharing_count;

        self.group_heading(ui, "Transmitindo", sharing_count);
        if sharing_count == 0 {
            ui.label(
                egui::RichText::new("Ninguém está transmitindo.")
                    .size(13.0)
                    .color(TEXT_3),
            );
        } else {
            for member in self.members.iter().filter(|m| m.sharing) {
                let texture = self.avatar_textures.get(&member.identity);
                member_row(ui, member, texture);
            }
        }

        ui.add_space(6.0);
        self.group_heading(ui, "Na sala", watching_count);
        for member in self.members.iter().filter(|m| !m.sharing) {
            let texture = self.avatar_textures.get(&member.identity);
            member_row(ui, member, texture);
        }

        if self.is_host {
            ui.add_space(6.0);
            action = self.rpg_control(ui);
        }
        ui.add_space(8.0);
        action
    }

    fn group_heading(&self, ui: &mut egui::Ui, label: &str, count: usize) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(label)
                    .size(12.0)
                    .strong()
                    .color(TEXT_3),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(count.to_string())
                        .size(12.0)
                        .color(TEXT_3),
                );
            });
        });
    }

    fn rpg_control(&mut self, ui: &mut egui::Ui) -> SidebarAction {
        let mut action = SidebarAction::None;

        ui.separator();
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Modo RPG")
                    .size(12.0)
                    .strong()
                    .color(TEXT_3),
            );
            if self.rpg_active {
                status_badge(ui, "Ligado", ACCENT_TEXT);
            }
        });
        ui.add_space(2.0);
        let description = if self.rpg_active {
            "Quem assiste só ouve a transmissão e vê a imagem abaixo, sem spoiler."
        } else {
            "Esconde a tela de quem assiste: fica só o áudio e uma imagem que você escolher."
        };
        ui.label(egui::RichText::new(description).size(12.0).color(TEXT_3));

        if self.rpg_active {
            if let Some(tex) = self.rpg_thumb.as_ref() {
                ui.add_space(6.0);
                let width = ui.available_width();
                let height = (width * 9.0 / 16.0).min(150.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
                ui.painter().image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0, LINE),
                    StrokeKind::Inside,
                );
            }
        }

        ui.add_space(6.0);
        if self.rpg_active {
            if self.full_button(ui, "Trocar imagem", false).clicked() {
                action = SidebarAction::UploadRpgNew;
            }
            ui.add_space(4.0);
            if self.full_button(ui, "Desativar modo RPG", false).clicked() {
                action = SidebarAction::DisableRpg;
            }
        } else if self.rpg_has_last {
            if self.full_button(ui, "Usar última imagem", true).clicked() {
                action = SidebarAction::UseLastRpg;
            }
            ui.add_space(4.0);
            if self.full_button(ui, "Escolher outra imagem", false).clicked() {
                action = SidebarAction::UploadRpgNew;
            }
        } else if self.full_button(ui, "Ativar modo RPG", true).clicked() {
            action = SidebarAction::UploadRpgNew;
        }

        action
    }

    fn full_button(&self, ui: &mut egui::Ui, label: &str, primary: bool) -> egui::Response {
        let text = egui::RichText::new(label).size(13.0).color(if primary {
            Color32::WHITE
        } else {
            TEXT_1
        });
        let button = egui::Button::new(text)
            .fill(if primary { super::theme::ACCENT } else { BG_3 })
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6));
        ui.add_sized([ui.available_width(), 34.0], button)
    }

    fn footer(&mut self, ui: &mut egui::Ui, action: &mut SidebarAction) {
        let (label, color) = match self.connection {
            ConnectionStatus::Connected => ("Conectado", OK),
            ConnectionStatus::Connecting => ("Conectando…", WARN),
            ConnectionStatus::Reconnecting => ("Reconectando…", WARN),
            ConnectionStatus::Disconnected => ("Desconectado", TEXT_OFF),
        };

        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 5.0, color);
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(label).size(13.0).strong().color(color));
                ui.label(
                    egui::RichText::new(format!("Sala {}", self.code))
                        .size(12.0)
                        .color(TEXT_3),
                );
            });
        });

        if self.is_p2p {
            ui.add_space(6.0);
            let chip = egui::Button::new(
                egui::RichText::new("Você está usando P2P")
                    .size(12.0)
                    .color(WARN_TEXT),
            )
            .fill(Color32::from_rgba_unmultiplied(
                WARN.r(),
                WARN.g(),
                WARN.b(),
                36,
            ))
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(12));
            if ui
                .add_sized([ui.available_width(), 24.0], chip)
                .clicked()
            {
                self.p2p_open = !self.p2p_open;
            }

            if self.p2p_open {
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(BG_3)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            egui::RichText::new("O que é o P2P")
                                .size(13.0)
                                .strong()
                                .color(TEXT_1),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(
                                "O servidor de vídeo chegou no limite, então a tela vai direto de quem transmite para cada pessoa, sem servidor no meio.",
                            )
                            .size(12.0)
                            .color(TEXT_2),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "Qualidade menor e no máximo {} pessoas por transmissão.",
                                self.p2p_max_viewers
                            ))
                            .size(12.0)
                            .color(TEXT_2),
                        );
                    });
            }
        }

        ui.add_space(6.0);
        let leave = egui::Button::new(
            egui::RichText::new("Sair da sala").size(13.0).color(TEXT_2),
        )
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(6));
        if ui
            .add_sized([ui.available_width(), 36.0], leave)
            .clicked()
        {
            *action = SidebarAction::Leave;
        }
    }
}

fn member_row(
    ui: &mut egui::Ui,
    member: &Member,
    texture: Option<&egui::TextureHandle>,
) {
    ui.horizontal(|ui| {
        avatar_widget(ui, &member.name, texture, 28.0);
        ui.add_space(2.0);
        ui.label(egui::RichText::new(&member.name).size(13.0).color(TEXT_1));
        if member.is_local {
            ui.label(egui::RichText::new("(você)").size(13.0).color(TEXT_3));
        }
        if member.sharing {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                status_badge(ui, "Ao vivo", DANGER_TEXT);
            });
        }
    });
}
