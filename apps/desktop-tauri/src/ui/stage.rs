#![allow(dead_code)]

//! Palco nativo da sala: um vídeo em destaque no viewport, faixa com as outras transmissões,
//! modo RPG sem spoiler e controles de volume locais (por aparelho).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureOptions, Vec2,
};

use crate::config::AppPrefs;
use crate::types::{RgbaImageData, StreamInfo, VideoFrameStore};

use super::theme::{avatar_widget, status_badge, BG_0, BG_5, DANGER_TEXT, LINE, TEXT_1, TEXT_2, TEXT_3};

const OVERLAY_IDLE: Duration = Duration::from_millis(2800);
const STRIP_HEIGHT: f32 = 92.0;
const THUMB_WIDTH: f32 = 140.0;
const THUMB_HEIGHT: f32 = 68.0;

/// Estado local do palco.
pub struct StageState {
    /// Id da transmissão em destaque (vazia = primeira da lista).
    pub featured_id: Option<String>,
    /// Textura e número de sequência do último quadro por id de transmissão.
    pub textures: HashMap<String, (u64, egui::TextureHandle)>,
    /// Volume e mute escolhidos neste aparelho, por identity.
    pub levels: HashMap<String, (f32, bool)>,
    /// Volume usado para novas transmissões.
    pub default_volume: f32,
    /// Viewport ocupando a janela inteira.
    pub fullscreen: bool,
    /// Último movimento do ponteiro, para esconder os controles em tela cheia.
    pub last_activity: Instant,
    /// Versão e textura da imagem do modo RPG.
    pub rpg_texture: Option<(u64, egui::TextureHandle)>,
}

impl Default for StageState {
    fn default() -> Self {
        Self {
            featured_id: None,
            textures: HashMap::new(),
            levels: HashMap::new(),
            default_volume: AppPrefs::load().listener_volume,
            fullscreen: false,
            last_activity: Instant::now(),
            rpg_texture: None,
        }
    }
}

/// Ação pedida pelo palco para quem hospeda o app executar.
#[derive(Debug, Clone, PartialEq)]
pub enum StageAction {
    None,
    VolumeChanged {
        identity: String,
        volume: f32,
        muted: bool,
    },
    DefaultVolumeChanged(f32),
    ToggleFullscreen,
}

/// Dados da sala necessários para desenhar o palco.
pub struct StageView<'a> {
    pub streams: &'a [StreamInfo],
    pub audio_identities: &'a [String],
    pub rpg_active: bool,
    pub rpg_version: Option<u64>,
    pub rpg_image: Option<&'a RgbaImageData>,
    pub code: &'a str,
    pub is_p2p: bool,
    pub local_sharing: bool,
    pub names: &'a HashMap<String, String>,
    pub avatars: &'a HashMap<String, egui::TextureHandle>,
}

impl StageState {
    /// Volume/mudez efetivos de uma identity.
    pub fn level(&self, identity: &str) -> (f32, bool) {
        self.levels
            .get(identity)
            .copied()
            .unwrap_or((self.default_volume, false))
    }

    /// Ação para persistir o volume padrão depois de tratar um `VolumeChanged`.
    pub fn persist_default_volume(&self) -> StageAction {
        StageAction::DefaultVolumeChanged(self.default_volume)
    }

    /// Desenha o palco inteiro e devolve uma ação.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        frames: &VideoFrameStore,
        view: &StageView<'_>,
    ) -> StageAction {
        let mut action = StageAction::None;

        self.sync_textures(ctx, frames, view.streams);
        self.sync_rpg(ctx, view.rpg_version, view.rpg_image);

        let featured = self.featured_stream(view.streams);
        let rpg_screen = view.rpg_active
            && (featured.map(|s| s.own).unwrap_or(false) || view.streams.is_empty());

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG_0))
            .show(ctx, |ui| {
                let mut others: Vec<&StreamInfo> = view
                    .streams
                    .iter()
                    .filter(|s| featured.map(|f| f.id != s.id).unwrap_or(true))
                    .collect();
                let strip = !others.is_empty() && !self.fullscreen;
                let available = ui.available_size();
                let viewport_size = Vec2::new(
                    available.x,
                    (available.y - if strip { STRIP_HEIGHT } else { 0.0 }).max(0.0),
                );
                let (rect, response) = ui.allocate_exact_size(viewport_size, Sense::click());

                if let Some(stream) = featured {
                    self.paint_video(ui, rect, stream);
                } else if !rpg_screen {
                    paint_empty(ui, rect, view);
                }
                if rpg_screen {
                    self.paint_rpg(ui, rect);
                }

                let moved = ctx.input(|input| input.pointer.delta().length_sq() > 0.0);
                if moved || response.hovered() {
                    self.last_activity = Instant::now();
                }
                let overlay_visible =
                    !self.fullscreen || self.last_activity.elapsed() < OVERLAY_IDLE;
                if self.fullscreen {
                    ctx.request_repaint_after(OVERLAY_IDLE);
                }

                if overlay_visible {
                    paint_overlay_bars(ui, rect);
                    if rpg_screen {
                        self.rpg_overlay(ui, rect, view, &mut action);
                    } else if let Some(stream) = featured {
                        self.stream_overlay(ui, rect, stream, view, &mut action);
                    }
                }

                if response.double_clicked() && (featured.is_some() || rpg_screen) {
                    self.fullscreen = !self.fullscreen;
                    action = StageAction::ToggleFullscreen;
                }

                if strip {
                    ui.add_space(8.0);
                    ui.set_width(rect.width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                        for other in others.drain(..) {
                            if self.thumbnail(ui, other, view) {
                                self.featured_id = Some(other.id.clone());
                            }
                        }
                    });
                }
            });

        action
    }

    fn featured_stream<'a>(&self, streams: &'a [StreamInfo]) -> Option<&'a StreamInfo> {
        streams
            .iter()
            .find(|s| self.featured_id.as_deref() == Some(s.id.as_str()))
            .or_else(|| streams.first())
    }

    fn sync_textures(
        &mut self,
        ctx: &egui::Context,
        frames: &VideoFrameStore,
        streams: &[StreamInfo],
    ) {
        let guard = frames.frames.lock().unwrap();
        for stream in streams {
            let Some(slot) = guard.get(&stream.id) else {
                continue;
            };
            if self
                .textures
                .get(&stream.id)
                .map(|(seq, _)| *seq)
                == Some(slot.seq)
            {
                continue;
            }
            let Some(image) = slot.frame.as_ref() else {
                continue;
            };
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [image.width as usize, image.height as usize],
                &image.rgba,
            );
            if let Some((seq, handle)) = self.textures.get_mut(&stream.id) {
                *seq = slot.seq;
                handle.set(color, TextureOptions::LINEAR);
            } else {
                let handle = ctx.load_texture(
                    format!("partilhartela-stage-{}", stream.id),
                    color,
                    TextureOptions::LINEAR,
                );
                self.textures.insert(stream.id.clone(), (slot.seq, handle));
            }
        }
        drop(guard);
        self.textures
            .retain(|id, _| streams.iter().any(|s| &s.id == id));
    }

    fn sync_rpg(
        &mut self,
        ctx: &egui::Context,
        version: Option<u64>,
        image: Option<&RgbaImageData>,
    ) {
        let Some(version) = version else {
            self.rpg_texture = None;
            return;
        };
        if self.rpg_texture.as_ref().map(|(v, _)| *v) == Some(version) {
            return;
        }
        let Some(image) = image else {
            return;
        };
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [image.width as usize, image.height as usize],
            &image.rgba,
        );
        let loaded = if let Some((stored, handle)) = self.rpg_texture.as_mut() {
            *stored = version;
            handle.set(color, TextureOptions::LINEAR);
            None
        } else {
            Some(ctx.load_texture("partilhartela-rpg-stage", color, TextureOptions::LINEAR))
        };
        if let Some(handle) = loaded {
            self.rpg_texture = Some((version, handle));
        }
    }

    fn paint_video(&self, ui: &mut egui::Ui, rect: Rect, stream: &StreamInfo) {
        let painter = ui.painter();
        if let Some((_, handle)) = self.textures.get(&stream.id) {
            let [w, h] = handle.size();
            let fitted = aspect_fit(Vec2::new(w as f32, h as f32), rect);
            painter.image(
                handle.id(),
                fitted,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            centered_text(painter, rect, "Carregando transmissão…");
        }
    }

    fn paint_rpg(&self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter();
        let Some((_, handle)) = self.rpg_texture.as_ref() else {
            centered_text(painter, rect, "Carregando imagem do modo RPG");
            return;
        };

        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(handle.id(), rect, uv, Color32::from_white_alpha(90));
        painter.rect_filled(rect, CornerRadius::same(0), Color32::from_black_alpha(190));

        let [w, h] = handle.size();
        let inner = Rect::from_min_max(
            egui::pos2(rect.left() + rect.width() * 0.12, rect.top() + rect.height() * 0.14),
            egui::pos2(rect.right() - rect.width() * 0.12, rect.bottom() - rect.height() * 0.16),
        );
        let fitted = aspect_fit(Vec2::new(w as f32, h as f32), inner);
        painter.rect_filled(
            fitted.expand(6.0),
            CornerRadius::same(8),
            Color32::from_black_alpha(140),
        );
        painter.image(handle.id(), fitted, uv, Color32::WHITE);
        painter.rect_stroke(
            fitted,
            CornerRadius::same(8),
            Stroke::new(1.0_f32,Color32::from_white_alpha(60)),
            StrokeKind::Inside,
        );
    }

    fn rpg_overlay(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        view: &StageView<'_>,
        action: &mut StageAction,
    ) {
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(top_bar(rect)), |ui| {
            ui.horizontal(|ui| {
                status_badge(ui, "Modo RPG", super::theme::ACCENT_TEXT);
                ui.add_space(6.0);
                ui.label(RichText::new("Só o áudio, sem spoiler").size(13.0).color(TEXT_1));
            });
        });

        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(bottom_bar(rect)), |ui| {
            ui.horizontal_wrapped(|ui| {
                if view.audio_identities.is_empty() {
                    ui.label(
                        RichText::new("Nenhum som sendo transmitido agora")
                            .size(12.0)
                            .color(TEXT_2),
                    );
                } else {
                    let identities: Vec<String> = view.audio_identities.to_vec();
                    for identity in identities {
                        let name = view
                            .names
                            .get(&identity)
                            .cloned()
                            .unwrap_or_else(|| "Transmissão".to_owned());
                        if let Some(change) = self.level_ui(ui, &identity, &name) {
                            if change.muted {
                                *action = StageAction::VolumeChanged {
                                    identity: change.identity,
                                    volume: change.volume,
                                    muted: true,
                                };
                            } else {
                                self.default_volume = change.volume;
                                *action = StageAction::VolumeChanged {
                                    identity: change.identity,
                                    volume: change.volume,
                                    muted: false,
                                };
                            }
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if fullscreen_button(ui, self.fullscreen).clicked() {
                        self.fullscreen = !self.fullscreen;
                        *action = StageAction::ToggleFullscreen;
                    }
                });
            });
        });
    }

    fn stream_overlay(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        stream: &StreamInfo,
        view: &StageView<'_>,
        action: &mut StageAction,
    ) {
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(top_bar(rect)), |ui| {
            ui.horizontal(|ui| {
                status_badge(ui, "Ao vivo", DANGER_TEXT);
                ui.add_space(6.0);
                let avatar = view.avatars.get(&stream.identity);
                avatar_widget(ui, &stream.name, avatar, 20.0);
                ui.add_space(4.0);
                ui.label(RichText::new(&stream.name).size(13.0).color(TEXT_1));
            });
        });

        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(bottom_bar(rect)), |ui| {
            ui.horizontal(|ui| {
                let has_audio = view.audio_identities.iter().any(|id| id == &stream.identity);
                if stream.own {
                    ui.label(
                        RichText::new("Prévia da sua tela, sem som aqui para evitar eco")
                            .size(12.0)
                            .color(TEXT_2),
                    );
                } else if has_audio {
                    if let Some(change) = self.level_ui(ui, &stream.identity, &stream.name) {
                        if !change.muted {
                            self.default_volume = change.volume;
                        }
                        *action = StageAction::VolumeChanged {
                            identity: change.identity,
                            volume: change.volume,
                            muted: change.muted,
                        };
                    }
                } else {
                    ui.label(
                        RichText::new("Esta transmissão está sem som")
                            .size(12.0)
                            .color(TEXT_2),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if fullscreen_button(ui, self.fullscreen).clicked() {
                        self.fullscreen = !self.fullscreen;
                        *action = StageAction::ToggleFullscreen;
                    }
                });
            });
        });
    }

    fn level_ui(&mut self, ui: &mut egui::Ui, identity: &str, name: &str) -> Option<LevelChange> {
        let (mut volume, mut muted) = self.level(identity);
        ui.label(RichText::new(truncate(name, 18)).size(12.0).color(TEXT_2));
        let changed = volume_widget(ui, &mut volume, &mut muted);
        if !changed {
            return None;
        }
        self.levels.insert(identity.to_owned(), (volume, muted));
        Some(LevelChange {
            identity: identity.to_owned(),
            volume,
            muted,
        })
    }

    fn thumbnail(&self, ui: &mut egui::Ui, stream: &StreamInfo, view: &StageView<'_>) -> bool {
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(THUMB_WIDTH, THUMB_HEIGHT), Sense::click());
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(6), BG_0);
        if let Some((_, handle)) = self.textures.get(&stream.id) {
            let [w, h] = handle.size();
            let fitted = aspect_fit(Vec2::new(w as f32, h as f32), rect);
            painter.image(
                handle.id(),
                fitted,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let border = if response.hovered() { BG_5 } else { LINE };
        painter.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0_f32,border), StrokeKind::Inside);
        let label = Rect::from_min_max(
            egui::pos2(rect.left(), rect.bottom() - 22.0),
            rect.right_bottom(),
        );
        painter.rect_filled(label, CornerRadius::same(0), Color32::from_black_alpha(150));
        let text = if stream.own {
            "Sua tela".to_owned()
        } else {
            truncate(&stream.name, 20)
        };
        painter.text(
            egui::pos2(rect.left() + 6.0, rect.bottom() - 6.0),
            Align2::LEFT_BOTTOM,
            text,
            FontId::proportional(12.0),
            TEXT_1,
        );
        let _ = view;
        response.clicked()
    }
}

struct LevelChange {
    identity: String,
    volume: f32,
    muted: bool,
}

fn paint_empty(ui: &mut egui::Ui, rect: Rect, view: &StageView<'_>) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(0), BG_0);
    let center = rect.center();
    painter.text(
        egui::pos2(center.x, center.y - 44.0),
        Align2::CENTER_CENTER,
        "Ninguém está transmitindo",
        FontId::proportional(22.0),
        TEXT_1,
    );
    let description = if view.is_p2p && view.local_sharing {
        format!(
            "Você está transmitindo. Sua tela não é mostrada aqui na conexão direta; quem está na sala {} já vê.",
            view.code
        )
    } else {
        format!(
            "Quando alguém começar a transmitir na sala {}, a tela aparece aqui.",
            view.code
        )
    };
    let font = FontId::proportional(14.0);
    let width = (rect.width() - 48.0).max(120.0);
    let lines = wrap_text(&description, font.size, width, painter);
    for (index, line) in lines.iter().enumerate() {
        painter.text(
            egui::pos2(center.x, center.y - 8.0 + index as f32 * 21.0),
            Align2::CENTER_CENTER,
            line,
            font.clone(),
            TEXT_3,
        );
    }
}

fn wrap_text(text: &str, font_size: f32, max_width: f32, painter: &egui::Painter) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };
        let width = painter
            .layout_no_wrap(candidate.clone(), FontId::proportional(font_size), TEXT_1)
            .size()
            .x;
        if width > max_width && !current.is_empty() {
            lines.push(current);
            current = word.to_owned();
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn centered_text(painter: &egui::Painter, rect: Rect, text: &str) {
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(14.0),
        TEXT_3,
    );
}

fn top_bar(rect: Rect) -> Rect {
    Rect::from_min_max(
        egui::pos2(rect.left() + 12.0, rect.top() + 10.0),
        egui::pos2(rect.right() - 12.0, rect.top() + 46.0),
    )
}

fn bottom_bar(rect: Rect) -> Rect {
    Rect::from_min_max(
        egui::pos2(rect.left() + 12.0, rect.bottom() - 62.0),
        egui::pos2(rect.right() - 12.0, rect.bottom() - 10.0),
    )
}

fn paint_overlay_bars(ui: &mut egui::Ui, rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(
        Rect::from_min_max(rect.min, egui::pos2(rect.max.x, rect.top() + 58.0)),
        CornerRadius::same(0),
        Color32::from_black_alpha(120),
    );
    painter.rect_filled(
        Rect::from_min_max(
            egui::pos2(rect.min.x, rect.bottom() - 74.0),
            rect.max,
        ),
        CornerRadius::same(0),
        Color32::from_black_alpha(150),
    );
}

fn fullscreen_button(ui: &mut egui::Ui, fullscreen: bool) -> egui::Response {
    let label = if fullscreen {
        "Sair da tela cheia (Esc)"
    } else {
        "Tela cheia (F)"
    };
    let button = egui::Button::new(RichText::new(label).size(12.0).color(TEXT_1))
        .fill(Color32::from_black_alpha(130))
        .stroke(Stroke::new(1.0_f32,Color32::from_white_alpha(60)))
        .corner_radius(CornerRadius::same(4));
    ui.add(button)
}

fn volume_widget(ui: &mut egui::Ui, volume: &mut f32, muted: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let label = if *muted { "Ativar som" } else { "Silenciar" };
        let button = egui::Button::new(RichText::new(label).size(12.0).color(TEXT_1))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(4));
        if ui.add(button).clicked() {
            *muted = !*muted;
            changed = true;
        }
        let mut percent = (*volume * 100.0).round() as i32;
        let slider = egui::Slider::new(&mut percent, 0..=100).show_value(false);
        if ui.add_sized(Vec2::new(120.0, 20.0), slider).changed() {
            *volume = (percent as f32 / 100.0).clamp(0.0, 1.0);
            *muted = false;
            changed = true;
        }
        ui.label(
            RichText::new(if *muted {
                "Mudo".to_owned()
            } else {
                format!("{}%", percent)
            })
            .size(12.0)
            .color(if *muted { TEXT_3 } else { TEXT_2 }),
        );
    });
    changed
}

fn aspect_fit(size: Vec2, available: Rect) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return available;
    }
    let scale = (available.width() / size.x).min(available.height() / size.y);
    Rect::from_center_size(available.center(), Vec2::new(size.x * scale, size.y * scale))
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}
