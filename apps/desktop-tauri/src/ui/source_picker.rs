#![allow(dead_code)]

//! Modal nativo de escolha da fonte de captura (tela ou janela), com miniaturas 16:9.

use std::collections::HashMap;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Margin, Rect, RichText, Sense, Stroke, StrokeKind,
    Vec2,
};

use crate::types::{CaptureSourceItem, SourceKind};

use super::theme::{
    quiet_button, BG_0, BG_2, BG_3, LINE, NOTICE_ERROR_BG, NOTICE_ERROR_TEXT, TEXT_1, TEXT_2,
    TEXT_3, TEXT_OFF, WARN,
};

const THUMB_WIDTH: f32 = 176.0;
const THUMB_HEIGHT: f32 = 99.0;

/// Ação pedida pelo modal.
#[derive(Debug, Clone)]
pub enum SourcePickerAction {
    None,
    Refresh,
    Select(CaptureSourceItem),
    Close,
}

/// Estado do seletor de fontes.
pub struct SourcePickerState {
    /// Modal visível.
    pub open: bool,
    /// Aba selecionada.
    pub tab: SourceKind,
    /// Lista de fontes sendo carregada.
    pub loading: bool,
    /// Transmissão sendo iniciada.
    pub starting: bool,
    /// Erro exibido abaixo da grade.
    pub error: String,
    /// Fontes disponíveis (vindas de `AppEvent::SourcesLoaded`).
    pub sources: Vec<CaptureSourceItem>,
    /// Texturas das miniaturas por id de fonte.
    pub textures: HashMap<String, egui::TextureHandle>,
}

impl Default for SourcePickerState {
    fn default() -> Self {
        Self {
            open: false,
            tab: SourceKind::Screen,
            loading: false,
            starting: false,
            error: String::new(),
            sources: Vec::new(),
            textures: HashMap::new(),
        }
    }
}

impl SourcePickerState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Abre o modal na aba de telas.
    pub fn open(&mut self) {
        self.open = true;
        self.error.clear();
    }

    /// Fecha o modal.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Registra o resultado do carregamento de fontes.
    pub fn set_sources(&mut self, sources: Vec<CaptureSourceItem>) {
        self.sources = sources;
        self.loading = false;
        self.error.clear();
    }

    /// Renderiza o modal e devolve a ação pedida.
    pub fn show(&mut self, ctx: &egui::Context) -> SourcePickerAction {
        let mut action = SourcePickerAction::None;
        if !self.open {
            return action;
        }

        self.ensure_textures(ctx);

        let mut open = true;
        egui::Window::new("O que você quer transmitir?")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(600.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_2)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(16)),
            )
            .show(ctx, |ui| {
                ui.set_width(568.0);
                ui.label(
                    RichText::new("Clique numa tela ou janela para começar.")
                        .size(13.0)
                        .color(TEXT_2),
                );
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.tab == SourceKind::Screen, "Telas")
                        .clicked()
                    {
                        self.tab = SourceKind::Screen;
                    }
                    if ui
                        .selectable_label(self.tab == SourceKind::Window, "Janelas")
                        .clicked()
                    {
                        self.tab = SourceKind::Window;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let refresh = quiet_button(
                            RichText::new("Atualizar lista").size(13.0).color(TEXT_2),
                        );
                        if ui
                            .add_enabled(!self.loading && !self.starting, refresh)
                            .clicked()
                        {
                            action = SourcePickerAction::Refresh;
                        }
                    });
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
                ui.set_min_height(300.0);

                if self.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new("Procurando telas e janelas…")
                                .size(13.0)
                                .color(TEXT_2),
                        );
                    });
                } else {
                    let kind = self.tab;
                    let filtered: Vec<CaptureSourceItem> = self
                        .sources
                        .iter()
                        .filter(|source| source.kind == kind)
                        .cloned()
                        .collect();

                    if filtered.is_empty() {
                        let what = if kind == SourceKind::Screen {
                            "tela"
                        } else {
                            "janela"
                        };
                        ui.label(
                            RichText::new(format!(
                                "Nenhuma {what} encontrada. Abra o programa e clique em Atualizar lista."
                            ))
                            .size(13.0)
                            .color(TEXT_3),
                        );
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
                            for source in &filtered {
                                let clicked = source_tile(
                                    ui,
                                    source,
                                    self.textures.get(&source.id),
                                    self.starting,
                                );
                                if clicked {
                                    action = SourcePickerAction::Select(source.clone());
                                }
                            }
                        });
                    }
                }

                if !self.error.is_empty() {
                    ui.add_space(8.0);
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

                if self.starting {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new("Iniciando a transmissão…")
                                .size(13.0)
                                .color(TEXT_2),
                        );
                    });
                }
            });

        if !open {
            self.open = false;
            return SourcePickerAction::Close;
        }

        action
    }

    fn ensure_textures(&mut self, ctx: &egui::Context) {
        let mut pending: Vec<(String, crate::types::RgbaImageData)> = Vec::new();
        for source in &self.sources {
            if self.textures.contains_key(&source.id) {
                continue;
            }
            if let Some(thumb) = source.thumbnail.as_ref() {
                pending.push((source.id.clone(), thumb.clone()));
            }
        }
        for (id, image) in pending {
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [image.width as usize, image.height as usize],
                &image.rgba,
            );
            let handle = ctx.load_texture(
                format!("source-thumb-{id}"),
                color,
                egui::TextureOptions::LINEAR,
            );
            self.textures.insert(id, handle);
        }
    }
}

fn source_tile(
    ui: &mut egui::Ui,
    source: &CaptureSourceItem,
    texture: Option<&egui::TextureHandle>,
    disabled: bool,
) -> bool {
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(THUMB_WIDTH, THUMB_HEIGHT), sense);
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(8), BG_0);

    if let Some(tex) = texture {
        painter.image(
            tex.id(),
            rect,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "sem prévia",
            FontId::proportional(12.0),
            TEXT_OFF,
        );
    }

    let border = if response.hovered() && !disabled {
        BG_3
    } else {
        LINE
    };
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );

    // Nome sobre um degradê simples na base.
    let label_rect = Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - 26.0),
        rect.right_bottom(),
    );
    painter.rect_filled(label_rect, CornerRadius::same(0), Color32::from_black_alpha(140));
    painter.text(
        egui::pos2(rect.left() + 8.0, rect.bottom() - 8.0),
        Align2::LEFT_BOTTOM,
        truncate(&source.title, 26),
        FontId::proportional(12.0),
        TEXT_1,
    );

    if source.minimized {
        painter.text(
            egui::pos2(rect.right() - 8.0, rect.top() + 8.0),
            Align2::RIGHT_TOP,
            "minimizada",
            FontId::proportional(11.0),
            WARN,
        );
    }

    response.clicked() && !disabled
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}
