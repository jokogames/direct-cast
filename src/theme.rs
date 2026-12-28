//! The look: a dark theme in the colors of the logo (raspberry, cream, near-black), the icon
//! font, and the few widgets the panels share.

use eframe::egui;
use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Vec2};

/// Raspberry, the logo's background.
pub const ACCENT: Color32 = Color32::from_rgb(177, 58, 108);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(200, 74, 126);
/// The accent, light enough to be read as text on the dark panels.
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(240, 138, 180);
/// Cream, the logo's waves.
pub const TEXT: Color32 = Color32::from_rgb(244, 241, 234);
pub const MUTED: Color32 = Color32::from_rgb(166, 162, 155);
pub const LIVE: Color32 = Color32::from_rgb(235, 64, 52);
pub const WARN: Color32 = Color32::from_rgb(244, 162, 89);

/// Behind the preview.
pub const STAGE: Color32 = Color32::from_rgb(14, 14, 17);
/// Bars and side panels.
pub const PANEL: Color32 = Color32::from_rgb(23, 24, 27);
/// Cards on the panels.
pub const CARD: Color32 = Color32::from_rgb(32, 33, 38);
const FIELD: Color32 = Color32::from_rgb(17, 18, 21);
const CONTROL: Color32 = Color32::from_rgb(46, 47, 54);
const CONTROL_HOVER: Color32 = Color32::from_rgb(60, 61, 70);
const LINE: Color32 = Color32::from_rgb(50, 51, 58);

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
    // Same look whatever the system's theme.
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(style);
}

fn style(style: &mut egui::Style) {
    use egui::{FontFamily::Proportional, FontId, TextStyle};
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::new(18.0, Proportional));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(14.0, Proportional));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::new(14.0, Proportional));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::new(12.0, Proportional));

    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(8.0, 7.0);
    s.button_padding = Vec2::new(10.0, 5.0);
    s.interact_size.y = 26.0;
    s.menu_margin = Margin::same(8);
    s.window_margin = Margin::same(16);

    let radius = CornerRadius::same(6);
    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.override_text_color = None;
    v.weak_text_color = Some(MUTED);
    v.panel_fill = PANEL;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = FIELD;
    v.faint_bg_color = CARD;
    v.hyperlink_color = ACCENT_TEXT;
    v.warn_fg_color = WARN;
    v.error_fg_color = LIVE;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.slider_trailing_fill = true;

    let w = &mut v.widgets;
    for (state, fill, line) in [
        (&mut w.noninteractive, CARD, LINE),
        (&mut w.inactive, CONTROL, Color32::TRANSPARENT),
        (&mut w.hovered, CONTROL_HOVER, ACCENT),
        (&mut w.active, ACCENT, ACCENT_HOVER),
        (&mut w.open, CONTROL_HOVER, ACCENT),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, line);
        state.fg_stroke = Stroke::new(1.0, TEXT);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
}

/// The frame of a side panel or a bar.
pub fn bar(fill: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .inner_margin(Margin::symmetric(12, 10))
}

/// A titled block on a side panel.
pub fn card<R>(
    ui: &mut egui::Ui,
    icon: &str,
    title: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let out = egui::Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).size(16.0).color(ACCENT_TEXT));
                ui.label(RichText::new(title).strong().color(TEXT));
            });
            ui.add_space(2.0);
            add(ui)
        });
    ui.add_space(4.0);
    out.inner
}

/// A small button showing only an icon, explained on hover.
pub fn icon_button(ui: &mut egui::Ui, enabled: bool, icon: &str, hint: &str) -> bool {
    let button = egui::Button::new(RichText::new(icon).size(16.0)).min_size(Vec2::splat(28.0));
    let r = ui.add_enabled(enabled, button).on_hover_text(hint);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, hint));
    r.clicked()
}

/// The one button that matters on screen.
pub fn main_button(text: String, fill: Color32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).size(16.0).strong().color(TEXT))
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .min_size(Vec2::new(230.0, 42.0))
}

/// The logo's disc and waves.
pub fn logo(ui: &mut egui::Ui, side: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
    let p = ui.painter();
    let unit = side / 512.0;
    p.rect_filled(rect, side * 0.22, ACCENT);
    p.circle_filled(rect.center(), 52.0 * unit, TEXT);
    for (radius, color) in [(112.0, TEXT), (180.0, PANEL)] {
        for middle in [0.0_f32, std::f32::consts::PI] {
            let arc = (0..=12)
                .map(|i| {
                    let a = middle + (i as f32 / 12.0 - 0.5) * 1.676;
                    rect.center() + Vec2::angled(a) * radius * unit
                })
                .collect();
            p.add(egui::Shape::line(arc, Stroke::new(36.0 * unit, color)));
        }
    }
}
