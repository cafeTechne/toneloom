//! Studio dark theme configuration for toneloom's `egui` interface.

use egui::{Color32, CornerRadius, Margin, Stroke, Style, Visuals};

pub const BG_CANVAS: Color32 = Color32::from_rgb(15, 18, 24);
pub const BG_PANEL: Color32 = Color32::from_rgb(22, 26, 34);
pub const BG_CARD: Color32 = Color32::from_rgb(30, 35, 46);
pub const BG_INPUT: Color32 = Color32::from_rgb(19, 23, 30);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(44, 52, 68);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(232, 237, 245);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(138, 150, 170);

pub const ACCENT_TEAL: Color32 = Color32::from_rgb(34, 211, 238);
pub const ACCENT_TEAL_DIM: Color32 = Color32::from_rgb(18, 116, 134);
pub const STATUS_PASS: Color32 = Color32::from_rgb(16, 185, 129);
pub const STATUS_WARN: Color32 = Color32::from_rgb(245, 158, 11);
pub const STATUS_FAIL: Color32 = Color32::from_rgb(244, 63, 94);

pub fn apply_studio_theme(ctx: &egui::Context) {
    let mut style = Style::default();
    let mut visuals = Visuals::dark();

    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_PANEL;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_CARD;
    visuals.code_bg_color = BG_INPUT;

    visuals.selection.bg_fill = ACCENT_TEAL_DIM;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_TEAL);
    visuals.hyperlink_color = ACCENT_TEAL;

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.weak_bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(40, 48, 62);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_TEAL);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = ACCENT_TEAL_DIM;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, ACCENT_TEAL);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.window_margin = Margin::same(12);

    ctx.set_style(style);
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
}
