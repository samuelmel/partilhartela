#![allow(dead_code)]

//! Tela inicial nativa: marca, login do Discord, apelido, criar sala e entrar por código.
//!
//! Reaproveita o texto em pt-BR e as mensagens de validação de `Home.tsx`.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Margin, RichText, Sense, Stroke, TextEdit, Vec2,
};

use crate::config::APP_TITLE;
use crate::types::{is_valid_room_code, normalize_room_code, DiscordUser};

use super::theme::{
    avatar_widget, ACCENT, BG_0, BG_1, BG_3, LINE, NOTICE_ERROR_BG, NOTICE_ERROR_TEXT, TEXT_1,
    TEXT_2, TEXT_3, TEXT_OFF,
};

const CONTENT_WIDTH: f32 = 440.0;
const CONTROL_HEIGHT: f32 = 40.0;
const LARGE_HEIGHT: f32 = 44.0;

const MSG_NICKNAME_MISSING: &str = "Escolha um apelido para aparecer na sala.";
const MSG_CODE_INVALID: &str = "O código tem 6 letras ou números, como K7RM2Q.";

/// Ação disparada pela tela inicial para quem a hospeda executar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeAction {
    None,
    LoginDiscord,
    LogoutDiscord,
    EnterVoiceCall,
    CreateRoom { nickname: String },
    JoinRoom { code: String, nickname: String },
}

/// Estado local da tela inicial.
#[derive(Default)]
pub struct HomeState {
    /// Apelido digitado (usado quando não há login do Discord).
    pub nickname: String,
    /// Código da sala digitado.
    pub code: String,
    /// Há uma operação de rede em andamento (login, criar, entrar).
    pub busy: bool,
    /// Verdadeiro enquanto o login do Discord aguarda o navegador.
    pub awaiting_discord: bool,
    /// Mensagem de erro exibida no rodapé do formulário.
    pub error: String,
    /// O Discord ainda está carregando a sessão salva.
    pub discord_loading: bool,
    /// Usuário logado, quando houver.
    pub discord_user: Option<DiscordUser>,
    /// Textura do avatar do Discord (carregada por quem recebe `AppEvent::AvatarLoaded`).
    pub discord_avatar: Option<egui::TextureHandle>,
    /// Entrou por um link de convite: mostra o código em destaque e esconde "Criar sala".
    pub invited: bool,
}

impl HomeState {
    /// Cria o estado, marcando `invited` quando a tela abriu por um link `partilhartela://join/CODIGO`.
    pub fn new(invited: bool, initial_code: String) -> Self {
        let mut state = Self::default();
        state.invited = invited;
        state.code = if invited {
            normalize_room_code(&initial_code)
        } else {
            String::new()
        };
        state
    }

    /// Define o usuário do Discord e limpa erros pendentes.
    pub fn set_discord_user(&mut self, user: Option<DiscordUser>) {
        self.discord_user = user;
        if self.discord_user.is_some() {
            self.error.clear();
        }
    }

    /// Renderiza a tela inteira dentro de `ui`.
    pub fn show(&mut self, ui: &mut egui::Ui) -> HomeAction {
        let mut action = HomeAction::None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(48.0);
                let available = ui.available_width();
                let width = available.min(CONTENT_WIDTH);
                let pad = ((available - width) * 0.5).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.allocate_ui_with_layout(
                        Vec2::new(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            self.contents(ui, &mut action);
                        },
                    );
                });
                ui.add_space(48.0);
            });

        action
    }

    fn contents(&mut self, ui: &mut egui::Ui, action: &mut HomeAction) {
        self.brand(ui);
        ui.add_space(28.0);

        let title = if self.invited {
            "Você foi convidado para uma sala"
        } else {
            "Assista à tela de quem te chamou"
        };
        ui.label(
            RichText::new(title)
                .size(28.0)
                .strong()
                .color(TEXT_1),
        );
        ui.add_space(6.0);
        let lead = if self.invited {
            "Escolha como aparecer e entre. Lá dentro você assiste e, se quiser, também transmite a sua tela."
        } else {
            "Crie uma sala e mande o código, ou entre com o código de 6 caracteres de quem te chamou."
        };
        ui.label(RichText::new(lead).size(15.0).color(TEXT_2));
        ui.add_space(20.0);

        self.discord_block(ui, action);
        ui.add_space(16.0);

        if self.discord_user.is_none() {
            self.nickname_field(ui);
            ui.add_space(12.0);
        }

        if !self.invited {
            let create = egui::Button::new(
                RichText::new("Criar sala").size(15.0).strong().color(Color32::WHITE),
            )
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6));
            if ui
                .add_sized([ui.available_width(), LARGE_HEIGHT], create)
                .clicked()
            {
                *action = self.submit_create();
            }
            ui.add_space(16.0);
        }

        self.join_block(ui, action);
        ui.add_space(12.0);

        if !self.error.is_empty() {
            egui::Frame::new()
                .fill(NOTICE_ERROR_BG)
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(self.error.as_str())
                            .size(13.0)
                            .color(NOTICE_ERROR_TEXT),
                    );
                });
        }
    }

    fn brand(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(7), ACCENT);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "P",
                FontId::proportional(17.0),
                Color32::WHITE,
            );
            ui.add_space(8.0);
            ui.label(RichText::new(APP_TITLE).size(17.0).strong().color(TEXT_1));
        });
    }

    fn discord_block(&mut self, ui: &mut egui::Ui, action: &mut HomeAction) {
        let width = ui.available_width();

        if let Some(user) = self.discord_user.as_ref() {
            let user_name = user.name.clone();
            let user_id = user.id.clone();

            egui::Frame::new()
                .fill(BG_1)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        avatar_widget(ui, &user_name, self.discord_avatar.as_ref(), 40.0);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&user_name).strong().color(TEXT_1));
                            ui.label(
                                RichText::new("Conectado com o Discord")
                                    .size(12.0)
                                    .color(TEXT_3),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let out = egui::Button::new(RichText::new("Sair").color(TEXT_2))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(6));
                            if ui.add(out).clicked() && !self.busy {
                                *action = HomeAction::LogoutDiscord;
                            }
                        });
                    });
                });
            let _ = user_id;

            ui.add_space(8.0);
            let voice = egui::Button::new(
                RichText::new("Entrar na call atual")
                    .size(15.0)
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6));
            if ui.add_sized([width, LARGE_HEIGHT], voice).clicked() && !self.busy {
                *action = HomeAction::EnterVoiceCall;
            }
        } else {
            let label = if self.awaiting_discord {
                "Aguardando o Discord no navegador…"
            } else {
                "Entrar com Discord"
            };
            let button = egui::Button::new(RichText::new(label).size(15.0).strong().color(TEXT_1))
                .fill(BG_3)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(6));
            if ui
                .add_enabled(
                    !self.busy && !self.discord_loading,
                    button,
                )
                .clicked()
            {
                *action = HomeAction::LoginDiscord;
            }
        }
    }

    fn nickname_field(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Seu apelido")
                .size(13.0)
                .strong()
                .color(TEXT_2),
        );
        ui.add_space(4.0);
        let edit = TextEdit::singleline(&mut self.nickname)
            .hint_text(RichText::new("Como você quer aparecer").color(TEXT_OFF))
            .char_limit(32)
            .margin(Margin::symmetric(12, 9));
        ui.add_sized([ui.available_width(), CONTROL_HEIGHT], edit);
    }

    fn join_block(&mut self, ui: &mut egui::Ui, action: &mut HomeAction) {
        if self.invited {
            ui.add_space(4.0);
            self.code_tiles(ui);
            ui.add_space(10.0);
            let enter = egui::Button::new(
                RichText::new("Entrar na sala")
                    .size(15.0)
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6));
            if ui
                .add_sized([ui.available_width(), LARGE_HEIGHT], enter)
                .clicked()
            {
                *action = self.submit_join();
            }
            return;
        }

        ui.separator();
        ui.add_space(4.0);
        ui.label(
            RichText::new("Código da sala")
                .size(15.0)
                .strong()
                .color(TEXT_1),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let button_width = 110.0;
            let input_width = (ui.available_width() - button_width - 8.0).max(60.0);
            let edit = TextEdit::singleline(&mut self.code)
                .hint_text(RichText::new("CÓDIGO").color(TEXT_OFF))
                .char_limit(6)
                .margin(Margin::symmetric(12, 9))
                .font(FontId::monospace(18.0));
            let response = ui.add_sized([input_width, CONTROL_HEIGHT], edit);
            if response.changed() {
                self.code = normalize_room_code(&self.code);
            }
            let enter = egui::Button::new(
                RichText::new("Entrar").strong().color(Color32::WHITE),
            )
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6));
            if ui
                .add_sized([button_width, CONTROL_HEIGHT], enter)
                .clicked()
            {
                *action = self.submit_join();
            }
        });
    }

    fn code_tiles(&mut self, ui: &mut egui::Ui) {
        let gap = 4.0;
        let width = ui.available_width();
        let tile_width = ((width - gap * 5.0) / 6.0).max(20.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let chars: Vec<char> = self.code.chars().collect();
            for index in 0..6 {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(tile_width, 46.0), Sense::hover());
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

    fn submit_create(&mut self) -> HomeAction {
        let name = self.nickname.trim().to_owned();
        if self.discord_user.is_none() && name.is_empty() {
            self.error = MSG_NICKNAME_MISSING.to_owned();
            return HomeAction::None;
        }
        self.error.clear();
        HomeAction::CreateRoom { nickname: name }
    }

    fn submit_join(&mut self) -> HomeAction {
        let name = self.nickname.trim().to_owned();
        if self.discord_user.is_none() && name.is_empty() {
            self.error = MSG_NICKNAME_MISSING.to_owned();
            return HomeAction::None;
        }
        if !is_valid_room_code(&self.code) {
            self.error = MSG_CODE_INVALID.to_owned();
            return HomeAction::None;
        }
        self.error.clear();
        HomeAction::JoinRoom {
            code: self.code.clone(),
            nickname: name,
        }
    }
}
