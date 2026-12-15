#![allow(dead_code)]

//! Tema escuro nativo do app (`egui`), espelhando `shared/ui/base.css`.
//!
//! As cores coincidem com os tokens CSS usados pelo desktop e pela web, para que a
//! interface nativa tenha a mesma aparência do compartilhamento de tela.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Stroke, TextStyle,
    Vec2,
};

// --- Paleta (base.css) -------------------------------------------------------

pub const BG_0: Color32 = Color32::from_rgb(0x14, 0x15, 0x18);
pub const BG_1: Color32 = Color32::from_rgb(0x1b, 0x1c, 0x20);
pub const BG_2: Color32 = Color32::from_rgb(0x23, 0x24, 0x29);
pub const BG_3: Color32 = Color32::from_rgb(0x2d, 0x2f, 0x35);
pub const BG_4: Color32 = Color32::from_rgb(0x38, 0x3b, 0x42);
pub const BG_5: Color32 = Color32::from_rgb(0x43, 0x46, 0x4e);

pub const LINE: Color32 = Color32::from_rgb(0x33, 0x35, 0x3c);

pub const TEXT_1: Color32 = Color32::from_rgb(0xec, 0xee, 0xf2);
pub const TEXT_2: Color32 = Color32::from_rgb(0xb0, 0xb5, 0xbf);
pub const TEXT_3: Color32 = Color32::from_rgb(0x8a, 0x90, 0x9b);
pub const TEXT_OFF: Color32 = Color32::from_rgb(0x5f, 0x64, 0x6d);

pub const ACCENT: Color32 = Color32::from_rgb(0x5d, 0x61, 0xe8);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x6b, 0x6f, 0xf0);
pub const ACCENT_PRESS: Color32 = Color32::from_rgb(0x4f, 0x53, 0xd2);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(0xa5, 0xa8, 0xff);
pub const FOCUS: Color32 = Color32::from_rgb(0x9a, 0x9d, 0xff);

pub const DANGER: Color32 = Color32::from_rgb(0xd6, 0x3a, 0x45);
pub const DANGER_HOVER: Color32 = Color32::from_rgb(0xe0, 0x4b, 0x56);
pub const DANGER_PRESS: Color32 = Color32::from_rgb(0xbd, 0x2f, 0x3a);
pub const DANGER_TEXT: Color32 = Color32::from_rgb(0xf2, 0x95, 0x9c);

pub const OK: Color32 = Color32::from_rgb(0x3b, 0xa7, 0x76);
pub const OK_TEXT: Color32 = Color32::from_rgb(0x6f, 0xd3, 0xa3);

pub const WARN: Color32 = Color32::from_rgb(0xe3, 0xa3, 0x3b);
pub const WARN_TEXT: Color32 = Color32::from_rgb(0xf0, 0xc4, 0x7c);

/// Fundos de avisos (`.notice-error`, `.notice-warn`, `.notice-ok`).
pub const NOTICE_ERROR_BG: Color32 = Color32::from_rgb(0x3b, 0x1d, 0x22);
pub const NOTICE_ERROR_TEXT: Color32 = Color32::from_rgb(0xf6, 0xc4, 0xc8);
pub const NOTICE_WARN_BG: Color32 = Color32::from_rgb(0x37, 0x2c, 0x19);
pub const NOTICE_WARN_TEXT: Color32 = Color32::from_rgb(0xf4, 0xd7, 0xa5);
pub const NOTICE_OK_BG: Color32 = Color32::from_rgb(0x18, 0x31, 0x26);
pub const NOTICE_OK_TEXT: Color32 = Color32::from_rgb(0xb8, 0xec, 0xd2);

// Raios de canto (`--radius-*`).
pub const RADIUS_1: u8 = 4;
pub const RADIUS_2: u8 = 6;
pub const RADIUS_3: u8 = 10;

/// Cores determinísticas do avatar, na mesma ordem de `Avatar.tsx`.
const AVATAR_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x5d, 0x61, 0xe8),
    Color32::from_rgb(0x2f, 0x8f, 0x68),
    Color32::from_rgb(0xb8, 0x68, 0x2a),
    Color32::from_rgb(0xa8, 0x4a, 0x8f),
    Color32::from_rgb(0x2f, 0x7f, 0xb3),
    Color32::from_rgb(0x7b, 0x5c, 0xc9),
];

/// Aplica a paleta e a métrica do CSS ao contexto do `egui`.
pub fn apply_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_2;
    visuals.window_fill = BG_2;
    visuals.faint_bg_color = BG_1;
    visuals.extreme_bg_color = BG_0;
    visuals.code_bg_color = BG_0;
    visuals.window_stroke = Stroke::new(1.0, LINE);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_3);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_2);
    visuals.window_highlight_topmost = true;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, TEXT_1);
    visuals.hyperlink_color = ACCENT_TEXT;
    visuals.warn_fg_color = WARN;
    visuals.error_fg_color = DANGER_TEXT;
    visuals.override_text_color = Some(TEXT_1);

    let widgets = &mut visuals.widgets;

    widgets.noninteractive.bg_fill = BG_2;
    widgets.noninteractive.weak_bg_fill = BG_2;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_2);
    widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_2);

    widgets.inactive.bg_fill = BG_3;
    widgets.inactive.weak_bg_fill = BG_3;
    widgets.inactive.bg_stroke = Stroke::NONE;
    widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_1);
    widgets.inactive.corner_radius = CornerRadius::same(RADIUS_2);

    widgets.hovered.bg_fill = BG_4;
    widgets.hovered.weak_bg_fill = BG_4;
    widgets.hovered.bg_stroke = Stroke::NONE;
    widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_1);
    widgets.hovered.corner_radius = CornerRadius::same(RADIUS_2);

    widgets.active.bg_fill = BG_5;
    widgets.active.weak_bg_fill = BG_5;
    widgets.active.bg_stroke = Stroke::NONE;
    widgets.active.fg_stroke = Stroke::new(1.0, TEXT_1);
    widgets.active.corner_radius = CornerRadius::same(RADIUS_2);

    widgets.open.bg_fill = BG_5;
    widgets.open.weak_bg_fill = BG_5;
    widgets.open.bg_stroke = Stroke::new(1.0, LINE);
    widgets.open.fg_stroke = Stroke::new(1.0, TEXT_1);
    widgets.open.corner_radius = CornerRadius::same(RADIUS_2);

    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(14.0, 8.0);
    style.spacing.interact_size = Vec2::new(40.0, 36.0);

    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(20.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::new(14.0, FontFamily::Proportional));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::new(12.0, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(14.0, FontFamily::Monospace),
    );

    ctx.set_style(style);
}

// --- Botões ------------------------------------------------------------------

/// Botão de ação principal (`.btn-primary`).
pub fn primary_button(text: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text)
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(RADIUS_2))
}

/// Botão destrutivo (`.btn-danger`).
pub fn danger_button(text: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text)
        .fill(DANGER)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(RADIUS_2))
}

/// Botão sem fundo (`.btn-quiet`).
pub fn quiet_button(text: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text)
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(RADIUS_2))
}

// --- Selo de status ----------------------------------------------------------

/// Selo compacto com fundo translúcido, como `.rpg-on`, `.member-live` etc.
pub fn status_badge(ui: &mut egui::Ui, label: &str, color: Color32) -> egui::Response {
    let tint = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 40);
    egui::Frame::new()
        .fill(tint)
        .corner_radius(CornerRadius::same(RADIUS_1))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(12.0).strong().color(color));
        })
        .response
}

// --- Avatar ------------------------------------------------------------------

/// Cor determinística do avatar, igual a `avatarColor()` em `Avatar.tsx`.
pub fn avatar_color(identity: &str) -> Color32 {
    // O JS usa charCodeAt (UTF-16) e aritmética de 32 bits com sinal.
    let mut hash: i32 = 0;
    for unit in identity.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(unit as i32);
    }
    AVATAR_COLORS[hash.unsigned_abs() as usize % AVATAR_COLORS.len()]
}

/// Avatar circular: foto quando houver textura, senão inicial sobre a cor determinística.
pub fn avatar_widget(
    ui: &mut egui::Ui,
    name: &str,
    tex_opt: Option<&egui::TextureHandle>,
    size: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return response;
    }

    if let Some(tex) = tex_opt {
        egui::Image::new((tex.id(), rect.size()))
            .corner_radius(CornerRadius::same((size * 0.5).round().max(1.0) as u8))
            .paint_at(ui, rect);
    } else {
        let painter = ui.painter();
        painter.circle_filled(rect.center(), size * 0.5, avatar_color(name));
        let initial = name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        if !initial.is_empty() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                initial,
                FontId::proportional(size * 0.42),
                Color32::WHITE,
            );
        }
    }

    response
}
