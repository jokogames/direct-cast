//! The look: a dark slate theme with an accent color the user picks, the icon font, and the few
//! widgets the panels share.

use std::sync::atomic::{AtomicU8, Ordering};

use eframe::egui;
use egui::{
    Align2, Color32, CornerRadius, FontId, Margin, Rect, RichText, Stroke, StrokeKind, Vec2,
};
use serde::{Deserialize, Serialize};

use crate::lang::t;

/// The colors offered for what is selected and for the main button. Cream text reads well on all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Accent {
    #[default]
    Blue,
    Teal,
    Green,
    Orange,
    Violet,
    Raspberry,
}

impl Accent {
    pub const ALL: [Accent; 6] = [
        Accent::Blue,
        Accent::Teal,
        Accent::Green,
        Accent::Orange,
        Accent::Violet,
        Accent::Raspberry,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Accent::Blue => t("Blue", "Bleu"),
            Accent::Teal => t("Teal", "Turquoise"),
            Accent::Green => t("Green", "Vert"),
            Accent::Orange => "Orange",
            Accent::Violet => t("Violet", "Violet"),
            Accent::Raspberry => t("Raspberry", "Framboise"),
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Accent::Blue => Color32::from_rgb(37, 99, 205),
            Accent::Teal => Color32::from_rgb(15, 118, 125),
            Accent::Green => Color32::from_rgb(28, 122, 66),
            Accent::Orange => Color32::from_rgb(186, 74, 14),
            Accent::Violet => Color32::from_rgb(112, 72, 200),
            Accent::Raspberry => LOGO,
        }
    }
}

static ACCENT: AtomicU8 = AtomicU8::new(0);

/// The accent in use.
pub fn accent() -> Color32 {
    let i = usize::from(ACCENT.load(Ordering::Relaxed));
    Accent::ALL[i.min(Accent::ALL.len() - 1)].color()
}

/// The accent, lighter: outlines, and icons on the dark panels.
pub fn accent_light() -> Color32 {
    accent().lerp_to_gamma(Color32::WHITE, 0.4)
}

pub fn set_accent(ctx: &egui::Context, accent: Accent) {
    let i = Accent::ALL.iter().position(|a| *a == accent).unwrap_or(0);
    ACCENT.store(i as u8, Ordering::Relaxed);
    ctx.all_styles_mut(style);
}

/// Raspberry, the logo's background.
const LOGO: Color32 = Color32::from_rgb(177, 58, 108);
pub const TEXT: Color32 = Color32::from_rgb(236, 239, 244);
pub const MUTED: Color32 = Color32::from_rgb(154, 163, 176);
pub const LIVE: Color32 = Color32::from_rgb(208, 48, 40);
pub const WARN: Color32 = Color32::from_rgb(244, 162, 89);

/// Behind the preview.
pub const STAGE: Color32 = Color32::from_rgb(12, 15, 20);
/// Bars and side panels.
pub const PANEL: Color32 = Color32::from_rgb(24, 29, 37);
/// Cards on the panels.
pub const CARD: Color32 = Color32::from_rgb(33, 39, 49);
/// Text fields and lists, sunk in the cards.
pub const FIELD: Color32 = Color32::from_rgb(16, 20, 26);
/// Every other row of a list.
const STRIPE: Color32 = Color32::from_rgb(22, 27, 35);
const CONTROL: Color32 = Color32::from_rgb(49, 58, 72);
const CONTROL_HOVER: Color32 = Color32::from_rgb(63, 74, 91);
const LINE: Color32 = Color32::from_rgb(58, 68, 84);

/// Barely rounded corners, the same everywhere.
pub const RADIUS: CornerRadius = CornerRadius::same(2);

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

    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.override_text_color = None;
    v.weak_text_color = Some(MUTED);
    v.panel_fill = PANEL;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = RADIUS;
    v.menu_corner_radius = RADIUS;
    v.extreme_bg_color = FIELD;
    v.faint_bg_color = CARD;
    v.hyperlink_color = accent_light();
    v.warn_fg_color = WARN;
    v.error_fg_color = LIVE;
    v.selection.bg_fill = accent();
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.slider_trailing_fill = true;

    let w = &mut v.widgets;
    for (state, fill, line) in [
        (&mut w.noninteractive, CARD, LINE),
        (&mut w.inactive, CONTROL, LINE),
        (&mut w.hovered, CONTROL_HOVER, accent_light()),
        (&mut w.active, accent(), accent_light()),
        (&mut w.open, CONTROL_HOVER, accent_light()),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, line);
        state.fg_stroke = Stroke::new(1.0, TEXT);
        state.corner_radius = RADIUS;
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
        .corner_radius(RADIUS)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).size(16.0).color(accent_light()));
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
        .corner_radius(RADIUS)
        .min_size(Vec2::new(230.0, 42.0))
}

/// A list: sunk in its card, framed, its rows touching each other. `add` draws them with `row`.
pub fn list<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(FIELD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(RADIUS)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .inner
}

/// What a list holds when it is empty.
pub fn empty_list(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.vertical_centered(|ui| ui.label(RichText::new(text).color(MUTED)));
    ui.add_space(8.0);
}

/// A row of a list.
pub struct Row<'a> {
    pub index: usize,
    pub selected: bool,
    pub icon: &'a str,
    pub name: &'a str,
    /// Shown dimmed: hidden, or off.
    pub dim: bool,
    /// Small buttons at the right end: icon, what a click does.
    pub actions: &'a [(&'a str, &'a str)],
    /// How loud it is, for a sound: 1 is the loudest.
    pub level: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowClick {
    Row,
    Action(usize),
}

const ROW_HEIGHT: f32 = 30.0;

pub fn row(ui: &mut egui::Ui, row: Row<'_>) -> Option<RowClick> {
    let size = Vec2::new(ui.available_width(), ROW_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, row.selected, row.name)
    });
    let p = ui.painter();
    let fill = if row.selected {
        FIELD.lerp_to_gamma(accent(), 0.55)
    } else if response.hovered() {
        CONTROL
    } else if row.index % 2 == 1 {
        STRIPE
    } else {
        FIELD
    };
    p.rect_filled(rect, 0.0, fill);
    if row.index > 0 {
        p.hline(rect.x_range(), rect.top(), Stroke::new(1.0, LINE));
    }
    if row.selected {
        let mark = Rect::from_min_size(rect.min, Vec2::new(4.0, rect.height()));
        p.rect_filled(mark, 0.0, accent_light());
    }
    if response.has_focus() {
        p.rect_stroke(rect, 0.0, Stroke::new(1.0, TEXT), StrokeKind::Inside);
    }
    let ink = if row.dim { MUTED } else { TEXT };
    let middle = |x: f32| egui::pos2(x, rect.center().y);
    let at = middle(rect.left() + 13.0);
    p.text(
        at,
        Align2::LEFT_CENTER,
        row.icon,
        FontId::proportional(15.0),
        ink,
    );

    let mut clicked = response.clicked().then_some(RowClick::Row);
    let mut right = rect.right() - 4.0;
    for (i, (symbol, hint)) in row.actions.iter().enumerate().rev() {
        let spot = Rect::from_center_size(middle(right - 12.0), Vec2::splat(24.0));
        right = spot.left() - 2.0;
        let r = ui
            .interact(spot, response.id.with(i), egui::Sense::click())
            .on_hover_text(*hint);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *hint));
        if r.hovered() {
            ui.painter().rect_filled(spot, RADIUS, CONTROL_HOVER);
        }
        let font = FontId::proportional(15.0);
        ui.painter()
            .text(spot.center(), Align2::CENTER_CENTER, *symbol, font, ink);
        if r.clicked() {
            clicked = Some(RowClick::Action(i));
        }
    }

    let name = Rect::from_x_y_ranges(rect.left() + 36.0..=right, rect.y_range());
    let mut job = egui::text::LayoutJob::simple_singleline(
        row.name.to_owned(),
        FontId::proportional(14.0),
        ink,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(name.width().max(0.0));
    let galley = ui.painter().layout_job(job);
    let at = egui::pos2(name.left(), name.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, ink);
    if let Some(level) = row.level {
        let line = Rect::from_x_y_ranges(
            name.left()..=(right - 6.0).max(name.left()),
            rect.bottom() - 6.0..=rect.bottom() - 3.0,
        );
        paint_level(ui.painter(), line, level);
    }
    clicked
}

/// A meter as wide as the panel.
pub fn meter(ui: &mut egui::Ui, level: f32) {
    let size = Vec2::new(ui.available_width(), 8.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, t("Level", "Niveau"))
    });
    paint_level(ui.painter(), rect, level);
}

fn paint_level(p: &egui::Painter, rect: Rect, level: f32) {
    let filled = meter_fill(level);
    let color = match filled {
        f if f > 0.95 => LIVE,
        f if f > 0.8 => WARN,
        _ => accent_light(),
    };
    p.rect_filled(rect, 0.0, STAGE);
    let width = rect.width() * filled;
    let bar = Rect::from_min_size(rect.min, Vec2::new(width, rect.height()));
    p.rect_filled(bar, 0.0, color);
}

/// How much of a meter a level fills: ears hear ratios, so it goes from -60 dB to 0 dB.
fn meter_fill(level: f32) -> f32 {
    (1.0 + 20.0 * level.max(1e-6).log10() / 60.0).clamp(0.0, 1.0)
}

/// The logo's disc and waves.
pub fn logo(ui: &mut egui::Ui, side: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
    let p = ui.painter();
    let unit = side / 512.0;
    p.rect_filled(rect, side * 0.22, LOGO);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meters_go_by_decibels() {
        assert_eq!((meter_fill(0.0), meter_fill(1.0)), (0.0, 1.0));
        assert!((meter_fill(0.0316) - 0.5).abs() < 0.01);
    }
}
