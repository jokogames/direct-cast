//! The preview, where sources are arranged with the mouse, and the keys that go with it.

use eframe::egui;
use egui::{Align2, Color32, CursorIcon, FontId, Key, KeyboardShortcut, Modifiers, Pos2, Stroke};
use egui_phosphor::regular as icon;

use super::shape::{Drag, Grip, Guides, Keys, Magnets, Outline};
use super::{DirectCastApp, NOTHING, fit_canvas};
use crate::lang::t;
use crate::media::Media;
use crate::scene::{Renderer, SceneCollection, Source, SourceKind, place};
use crate::sync::write;
use crate::theme;

/// How near something the pointer has to be to grab it or be pulled, in points.
const NEAR: f32 = 9.0;
/// How far the turning grip is from the source.
const TURN_AWAY: f32 = 26.0;
/// Copies are moved a little, to be seen.
const BESIDE: f32 = 24.0;

/// Red, green and blue apart from everything the app shows elsewhere.
const GUIDE: Color32 = Color32::from_rgb(255, 80, 200);

fn outline(src: &Source, renderer: &Renderer, media: &Media) -> Option<Outline> {
    if matches!(src.kind, SourceKind::Audio { .. }) {
        return None;
    }
    let rect = match renderer.pixels(src, media) {
        Some(f) => place(src, f.width, f.height).to,
        // Nothing to show yet: its box.
        None => [
            src.x - src.width / 2.0,
            src.y - src.height / 2.0,
            src.width,
            src.height,
        ],
    };
    Some(Outline {
        rect,
        angle: src.look.rotation.to_radians(),
    })
}

/// What can be done to the selected source, by a key or the menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Copy,
    Cut,
    Duplicate,
    Delete,
    Center,
    FullFrame,
    Reset,
    Show,
    Lock,
    Forward,
    Backward,
    Front,
    Back,
}

impl Edit {
    /// In the order of the menu, by groups.
    const GROUPS: [&'static [Edit]; 4] = [
        &[Edit::Cut, Edit::Copy, Edit::Duplicate, Edit::Delete],
        &[Edit::Center, Edit::FullFrame, Edit::Reset],
        &[Edit::Show, Edit::Lock],
        &[Edit::Front, Edit::Forward, Edit::Backward, Edit::Back],
    ];

    fn all() -> impl Iterator<Item = Edit> {
        Self::GROUPS.into_iter().flatten().copied()
    }

    fn label(self) -> &'static str {
        match self {
            Self::Copy => t("Copy", "Copier"),
            Self::Cut => t("Cut", "Couper"),
            Self::Duplicate => t("Duplicate", "Dupliquer"),
            Self::Delete => t("Delete", "Supprimer"),
            Self::Center => t("Center", "Centrer"),
            Self::FullFrame => t("Full frame", "Plein cadre"),
            Self::Reset => t("Undo rotation and crop", "Enlever rotation et recadrage"),
            Self::Show => t("Show or hide", "Afficher ou masquer"),
            Self::Lock => t("Lock or unlock", "Verrouiller ou déverrouiller"),
            Self::Forward => t("Bring forward", "Vers l'avant"),
            Self::Backward => t("Send backward", "Vers l'arrière"),
            Self::Front => t("Bring to front", "Au premier plan"),
            Self::Back => t("Send to back", "À l'arrière-plan"),
        }
    }

    /// Copy and cut have theirs from the system, as events.
    fn shortcut(self) -> KeyboardShortcut {
        let ctrl = |key| KeyboardShortcut::new(Modifiers::COMMAND, key);
        match self {
            Self::Copy => ctrl(Key::C),
            Self::Cut => ctrl(Key::X),
            Self::Duplicate => ctrl(Key::D),
            Self::Delete => KeyboardShortcut::new(Modifiers::NONE, Key::Delete),
            Self::Center => ctrl(Key::E),
            Self::FullFrame => ctrl(Key::F),
            Self::Reset => ctrl(Key::R),
            Self::Show => ctrl(Key::H),
            Self::Lock => ctrl(Key::L),
            Self::Forward => ctrl(Key::ArrowUp),
            Self::Backward => ctrl(Key::ArrowDown),
            Self::Front => ctrl(Key::Home),
            Self::Back => ctrl(Key::End),
        }
    }
}

/// How a shortcut is written on the keys of the person's keyboard.
fn written(s: KeyboardShortcut) -> String {
    let key = match s.logical_key {
        Key::Delete => t("Del", "Suppr"),
        Key::Home => t("Home", "Début"),
        Key::End => t("End", "Fin"),
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        key => key.name(),
    };
    if s.modifiers.command {
        format!("Ctrl+{key}")
    } else {
        key.to_owned()
    }
}

/// Everything the shortcuts window shows, by groups: title, then what to do and what it does.
fn help() -> [(&'static str, Vec<(String, &'static str)>); 3] {
    let shift = t("Shift", "Maj");
    let edits = Edit::all().map(|e| (written(e.shortcut()), e.label()));
    let line = |keys: &str, what| (keys.to_owned(), what);
    let mouse = vec![
        line(t("Drag", "Glisser"), t("Move", "Déplacer")),
        line(
            shift,
            t(
                "Move along one axis; free proportions when resizing; turn by 15°",
                "Déplacer sur un seul axe ; redimensionner sans garder les proportions ; tourner par 15°",
            ),
        ),
        line("Ctrl", t("No snapping", "Sans aimantation")),
        line(
            "Alt",
            t(
                "Move a copy; crop when pulling a side or a corner",
                "Déplacer une copie ; recadrer en tirant un côté ou un coin",
            ),
        ),
        line(
            t("Alt+click", "Alt+clic"),
            t("Select what is underneath", "Choisir ce qui est dessous"),
        ),
        line(
            t("Right click", "Clic droit"),
            t("Menu of the source", "Menu de la source"),
        ),
        line(
            t("Esc", "Échap"),
            t(
                "Cancel the drag, or select nothing",
                "Annuler le déplacement, ou ne rien choisir",
            ),
        ),
    ];
    let mut source = vec![
        line("← ↑ → ↓", t("Move by one pixel", "Déplacer d'un pixel")),
        line(
            &format!("{shift}+← ↑ → ↓"),
            t("Move by ten pixels", "Déplacer de dix pixels"),
        ),
        line(
            "Ctrl+V",
            t(
                "Paste a source, or a text",
                "Coller une source, ou un texte",
            ),
        ),
    ];
    source.extend(edits);
    let app = vec![
        line("Ctrl+Z", t("Undo", "Annuler")),
        line(&format!("Ctrl+Y, Ctrl+{shift}+Z"), t("Redo", "Rétablir")),
        line("Ctrl+1 … 9", t("Go to that scene", "Aller à cette scène")),
        line("F1", t("This list", "Cette liste")),
        line(
            t("Global", "Globaux"),
            t(
                "Keys that work during a game: Settings, Global shortcuts",
                "Touches qui marchent pendant un jeu : Réglages, Raccourcis globaux",
            ),
        ),
    ];
    [
        (t("Mouse", "Souris"), mouse),
        (t("Selected source", "Source choisie"), source),
        ("Direct Cast", app),
    ]
}

/// Does an edit to the source `selected`; gives what to put on the clipboard, if anything.
fn edit(sc: &mut SceneCollection, selected: &mut usize, what: Edit) -> Option<String> {
    let (w, h) = (sc.canvas.width as f32, sc.canvas.height as f32);
    let sources = &mut sc.active_scene_mut().sources;
    let (i, last) = (*selected, sources.len().saturating_sub(1));
    let src = sources.get_mut(i)?;
    let mut copied = None;
    match what {
        Edit::Copy => return serde_json::to_string(src).ok(),
        Edit::Cut => {
            copied = serde_json::to_string(src).ok();
            sources.remove(i);
            *selected = i.saturating_sub(1);
        }
        Edit::Delete => {
            sources.remove(i);
            *selected = i.saturating_sub(1);
        }
        Edit::Duplicate => {
            let copy = beside(src.clone());
            sources.insert(i + 1, copy);
            *selected = i + 1;
        }
        Edit::Center => (src.x, src.y) = (w / 2.0, h / 2.0),
        Edit::FullFrame if src.kind.is_raster() => {
            (src.x, src.y, src.width, src.height) = (w / 2.0, h / 2.0, w, h);
        }
        Edit::FullFrame => return None,
        Edit::Reset => (src.look.rotation, src.look.crop) = (0.0, [0.0; 4]),
        Edit::Show => src.visible = !src.visible,
        Edit::Lock => src.locked = !src.locked,
        Edit::Forward | Edit::Backward | Edit::Front | Edit::Back => {
            let to = match what {
                Edit::Forward => (i + 1).min(last),
                Edit::Backward => i.saturating_sub(1),
                Edit::Front => last,
                _ => 0,
            };
            if to == i {
                return None;
            }
            let src = sources.remove(i);
            sources.insert(to, src);
            *selected = to;
        }
    }
    sc.revision += 1;
    copied
}

fn beside(mut src: Source) -> Source {
    src.x += BESIDE;
    src.y += BESIDE;
    src
}

/// Adds what the clipboard holds: a source copied here, or any text as a new text.
fn paste(sc: &mut SceneCollection, selected: &mut usize, held: &str) {
    if held.trim().is_empty() {
        return;
    }
    let canvas = sc.canvas;
    let scene = sc.active_scene_mut();
    let src = match serde_json::from_str::<Source>(held) {
        Ok(src) => {
            let taken = |s: &Source| (s.x, s.y) == (src.x, src.y);
            if scene.sources.iter().any(taken) {
                beside(src)
            } else {
                src
            }
        }
        Err(_) => {
            // A whole page would not be a title.
            let text: String = held.trim().chars().take(500).collect();
            let mut src = Source::text(&text, canvas);
            src.name = t("Text", "Texte").into();
            if let SourceKind::Text { size, .. } = &mut src.kind {
                *size = canvas.height as f32 * 0.08;
            }
            src
        }
    };
    scene.sources.push(src);
    *selected = scene.sources.len() - 1;
    sc.revision += 1;
}

/// The pointer over a side or a corner, `angle` being that of the source.
fn resize_cursor(x: f32, y: f32, angle: f32) -> CursorIcon {
    let eighths = (y.atan2(x) + angle) / std::f32::consts::FRAC_PI_4;
    match (eighths.round() as i32).rem_euclid(4) {
        0 => CursorIcon::ResizeHorizontal,
        1 => CursorIcon::ResizeNwSe,
        2 => CursorIcon::ResizeVertical,
        _ => CursorIcon::ResizeNeSw,
    }
}

/// The frame around the selected source as shown on screen.
struct Handles {
    corners: [Pos2; 4],
    /// Sides and corners, with where they are.
    edges: Vec<(Grip, Pos2)>,
    turn: Pos2,
    angle: f32,
}

impl Handles {
    /// `area` is what can be seen: a frame that goes past it follows its edges instead, so all
    /// of it shows and can be grabbed.
    fn new(o: &Outline, raster: bool, area: egui::Rect, to_screen: impl Fn(Pos2) -> Pos2) -> Self {
        let inside = area.shrink(3.0);
        let show = |x: f32, y: f32| {
            let p = to_screen(o.at(x, y));
            // Turned, following the edges would show another shape.
            if o.angle == 0.0 { inside.clamp(p) } else { p }
        };
        let [a, b, c, d] = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        let corners = [a, b, c, d].map(|(x, y)| show(x, y));
        let middle = |i: usize| corners[i].lerp(corners[(i + 1) % 4], 0.5);
        let mut edges: Vec<_> = [a, b, c, d]
            .into_iter()
            .zip(corners)
            .map(|((x, y), p)| (Grip::Edge(x, y), p))
            .collect();
        if raster {
            let sides = [(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)];
            let sides = sides.into_iter().enumerate();
            edges.extend(sides.map(|(i, (x, y))| (Grip::Edge(x, y), middle(i))));
        }
        let up = egui::emath::Rot2::from_angle(o.angle) * egui::vec2(0.0, -TURN_AWAY);
        let top = middle(0);
        // Under the top side when there is no room above.
        let turn = if area.shrink(6.0).contains(top + up) {
            top + up
        } else {
            top - up
        };
        Self {
            corners,
            edges,
            turn,
            angle: o.angle,
        }
    }

    fn grip_at(&self, p: Pos2) -> Option<Grip> {
        let near = |q: Pos2| q.distance(p) <= NEAR;
        if near(self.turn) {
            return Some(Grip::Turn);
        }
        self.edges.iter().find(|(_, q)| near(*q)).map(|(g, _)| *g)
    }

    fn paint(&self, painter: &egui::Painter, locked: bool) {
        // Dark under light: seen on any picture.
        for (width, color) in [
            (4.0, Color32::from_black_alpha(150)),
            (2.0, theme::accent_light()),
        ] {
            let line = Stroke::new(width, color);
            painter.add(egui::Shape::closed_line(self.corners.to_vec(), line));
        }
        if locked {
            return;
        }
        let rim = Stroke::new(1.5, theme::accent());
        let top = self.corners[0].lerp(self.corners[1], 0.5);
        painter.line_segment([top, self.turn], Stroke::new(1.5, theme::accent_light()));
        painter.circle(self.turn, 5.0, Color32::WHITE, rim);
        for (_, p) in &self.edges {
            let square = egui::Rect::from_center_size(*p, egui::Vec2::splat(8.0));
            painter.rect(square, 0.0, Color32::WHITE, rim, egui::StrokeKind::Middle);
        }
    }
}

impl DirectCastApp {
    pub(super) fn preview(&mut self, ui: &mut egui::Ui) {
        let (Some(tex), Some(renderer)) = (&self.preview_tex, &self.renderer) else {
            return;
        };
        let scenes = self.scenes.clone();
        let mut sc = write(&scenes);
        let canvas = sc.canvas;
        let space = ui.available_rect_before_wrap();
        let rect = egui::Rect::from_center_size(space.center(), fit_canvas(space.size(), canvas));
        // Up to the edge of the panel: frames and their grips go around the picture.
        let area = rect.expand(14.0);
        #[cfg(test)]
        {
            self.stage = rect;
        }
        let response = ui.interact(
            area,
            ui.scope_id().with("stage"),
            egui::Sense::click_and_drag(),
        );
        ui.advance_cursor_after_rect(rect);
        let label = t("Preview of the scene", "Aperçu de la scène");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, label));
        let painter = ui.painter().with_clip_rect(area);
        painter.image(
            tex.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        if self.stream.is_some() {
            // On air: the whole picture is outlined in red.
            let red = Stroke::new(3.0, theme::LIVE);
            painter.rect_stroke(rect, 0.0, red, egui::StrokeKind::Outside);
        }
        let scale = rect.width() / canvas.width as f32;
        if scale <= 0.0 {
            return;
        }
        let to_canvas = |p: Pos2| ((p - rect.min) / scale).to_pos2();
        let to_screen = |p: Pos2| rect.min + p.to_vec2() * scale;
        let media = self.media.clone();
        let shape = |s: &Source| outline(s, renderer, &media);
        let handles = |sc: &SceneCollection, selected: usize| {
            let src = sc.active_scene().sources.get(selected)?;
            let shown = Handles::new(&shape(src)?, src.kind.is_raster(), area, to_screen);
            Some((shown, src.locked))
        };
        let modifiers = ui.input(|i| i.modifiers);
        let keys = Keys {
            shift: modifiers.shift,
            ctrl: modifiers.command,
            alt: modifiers.alt,
        };

        // What is under a point, the front one first.
        let under = |sc: &SceneCollection, p: Pos2| -> Vec<usize> {
            let sources = sc.active_scene().sources.iter().enumerate().rev();
            sources
                .filter(|(_, s)| s.visible && shape(s).is_some_and(|o| o.contains(p)))
                .map(|(i, _)| i)
                .collect()
        };
        let pressed = ui.input(|i| i.pointer.press_origin());
        let pointer = response.interact_pointer_pos();

        if response.clicked()
            && let Some(p) = pointer
        {
            let all = under(&sc, to_canvas(p));
            let at = all.iter().position(|i| *i == self.selected_source);
            let next = match at {
                Some(at) if keys.alt => all.get((at + 1) % all.len()),
                _ => all.first(),
            };
            self.selected_source = next.copied().unwrap_or(NOTHING);
        }
        if response.secondary_clicked()
            && let Some(p) = pointer
        {
            let all = under(&sc, to_canvas(p));
            if !all.contains(&self.selected_source) {
                self.selected_source = all.first().copied().unwrap_or(NOTHING);
            }
        }

        if response.drag_started_by(egui::PointerButton::Primary)
            && let Some(p) = pressed.or(pointer)
        {
            let grip = handles(&sc, self.selected_source)
                .filter(|(_, locked)| !locked)
                .and_then(|(h, _)| h.grip_at(p));
            if grip.is_none() {
                // The selected one goes first, even behind another.
                let all = under(&sc, to_canvas(p));
                if !all.contains(&self.selected_source) {
                    self.selected_source = all.first().copied().unwrap_or(NOTHING);
                }
            }
            let sources = &mut sc.active_scene_mut().sources;
            let i = self.selected_source;
            if let Some(src) = sources.get(i).filter(|s| !s.locked).cloned()
                && let Some(outline) = shape(&src)
            {
                let grip = grip.unwrap_or(Grip::Body);
                self.before_drag = Some(sources.clone());
                if grip == Grip::Body && keys.alt {
                    sources.insert(i + 1, src.clone());
                    self.selected_source = i + 1;
                }
                self.drag = Some(Drag {
                    grip,
                    from: to_canvas(p),
                    source: src,
                    outline,
                });
            }
        }

        let mut guides: Guides = [None, None];
        if self.drag.is_some() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.drag = None;
            if let Some(sources) = self.before_drag.take() {
                sc.active_scene_mut().sources = sources;
                sc.revision += 1;
            }
        }
        if let Some(drag) = &self.drag
            && let Some(p) = response.hover_pos().or(pointer)
        {
            let selected = self.selected_source;
            let sources = sc.active_scene().sources.iter().enumerate();
            let others = sources
                .filter(|(i, s)| *i != selected && s.visible)
                .filter_map(|(_, s)| shape(s));
            let magnets = Magnets::new(canvas, others, NEAR / scale);
            let (src, held) = drag.apply(to_canvas(p), keys, &magnets);
            guides = held;
            if let Some(now) = sc.active_scene_mut().sources.get_mut(selected)
                && *now != src
            {
                *now = src;
                sc.revision += 1;
            }
        }

        let guide = Stroke::new(1.0, GUIDE);
        if let Some(x) = guides[0] {
            painter.vline(to_screen(egui::pos2(x, 0.0)).x, area.y_range(), guide);
        }
        if let Some(y) = guides[1] {
            painter.hline(area.x_range(), to_screen(egui::pos2(0.0, y)).y, guide);
        }
        let shown = handles(&sc, self.selected_source);
        if let Some((handles, locked)) = &shown {
            handles.paint(&painter, *locked);
        }

        if let Some(drag) = &self.drag {
            let tip = match drag.grip {
                Grip::Body => t(
                    "Shift: one axis  ·  Ctrl: no snapping  ·  Alt at the start: a copy",
                    "Maj : un seul axe  ·  Ctrl : sans aimantation  ·  Alt au départ : une copie",
                ),
                Grip::Edge(..) => t(
                    "Shift: free proportions  ·  Ctrl: no snapping  ·  Alt: crop",
                    "Maj : proportions libres  ·  Ctrl : sans aimantation  ·  Alt : recadrer",
                ),
                Grip::Turn => t(
                    "Shift: by 15°  ·  Ctrl: no snapping",
                    "Maj : par 15°  ·  Ctrl : sans aimantation",
                ),
            };
            let at = rect.center_bottom() - egui::vec2(0.0, 10.0);
            tag(&painter, at, Align2::CENTER_BOTTOM, tip);
            if let Some(p) = response.hover_pos().or(pointer)
                && let Some(src) = sc.active_scene().sources.get(self.selected_source)
                && let Some(o) = shape(src)
            {
                let [x, y, w, h] = o.rect.map(f32::round);
                let text = match drag.grip {
                    Grip::Body => format!("{x}, {y}"),
                    Grip::Edge(..) => format!("{w} × {h}"),
                    Grip::Turn => format!("{}°", src.look.rotation),
                };
                tag(
                    &painter,
                    p + egui::vec2(16.0, 16.0),
                    Align2::LEFT_TOP,
                    &text,
                );
            }
        }

        let grip = match (&self.drag, &shown, response.hover_pos()) {
            (Some(drag), ..) => Some(drag.grip),
            (None, Some((handles, false)), Some(p)) => handles.grip_at(p),
            _ => None,
        };
        let angle = shown.as_ref().map_or(0.0, |(h, _)| h.angle);
        let cursor = match grip {
            Some(Grip::Turn) => Some(CursorIcon::Alias),
            Some(Grip::Edge(x, y)) => Some(resize_cursor(x, y, angle)),
            Some(Grip::Body) => Some(CursorIcon::Grabbing),
            None => response
                .hover_pos()
                .filter(|p| !under(&sc, to_canvas(*p)).is_empty())
                .map(|_| CursorIcon::Grab),
        };
        if let Some(cursor) = cursor {
            ui.ctx().set_cursor_icon(cursor);
        }
        if response.drag_stopped() || !ui.input(|i| i.pointer.any_down()) {
            self.drag = None;
            self.before_drag = None;
        }

        let selected = &mut self.selected_source;
        response.context_menu(|ui| {
            if sc.active_scene().sources.get(*selected).is_none() {
                ui.weak(t("No source here", "Aucune source ici"));
                return;
            }
            for (i, group) in Edit::GROUPS.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                for what in *group {
                    let keys = written(what.shortcut());
                    let button = egui::Button::new(what.label()).shortcut_text(keys);
                    if ui.add(button).clicked() {
                        if let Some(text) = edit(&mut sc, selected, *what) {
                            ui.ctx().copy_text(text);
                        }
                        ui.close();
                    }
                }
            }
        });
    }

    /// The keys that work anywhere in the window, unless one is being typed in a field.
    pub(super) fn keyboard(&mut self, ctx: &egui::Context) {
        // The next keys are to be a shortcut, not to act.
        if self.capturing.is_some() {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
            self.show_shortcuts = !self.show_shortcuts;
        }
        let scenes = self.scenes.clone();
        let mut sc = write(&scenes);
        let busy = self.drag.is_some() || ctx.input(|i| i.pointer.any_down());
        self.history.follow(&sc, busy);
        // A field being typed in has its own undo, copy and arrows.
        if busy || ctx.memory(|m| m.focused().is_some()) {
            return;
        }

        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        // The one with Shift first: the other would take it too.
        let redo = pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || pressed(Modifiers::COMMAND, Key::Y);
        if redo {
            self.history.redo(&mut sc);
        } else if pressed(Modifiers::COMMAND, Key::Z) {
            self.history.undo(&mut sc);
        }

        let selected = &mut self.selected_source;
        let events = ctx.input(|i| i.events.clone());
        for event in &events {
            let copied = match event {
                egui::Event::Copy => edit(&mut sc, selected, Edit::Copy),
                egui::Event::Cut => edit(&mut sc, selected, Edit::Cut),
                egui::Event::Paste(held) => {
                    paste(&mut sc, selected, held);
                    None
                }
                _ => None,
            };
            if let Some(text) = copied {
                ctx.copy_text(text);
            }
        }
        for what in Edit::all().filter(|e| !matches!(e, Edit::Copy | Edit::Cut)) {
            let s = what.shortcut();
            let delete = what == Edit::Delete && pressed(Modifiers::NONE, Key::Backspace);
            if delete || pressed(s.modifiers, s.logical_key) {
                edit(&mut sc, selected, what);
            }
        }

        let mut d = egui::Vec2::ZERO;
        for (key, way) in [
            (Key::ArrowLeft, egui::vec2(-1.0, 0.0)),
            (Key::ArrowRight, egui::vec2(1.0, 0.0)),
            (Key::ArrowUp, egui::vec2(0.0, -1.0)),
            (Key::ArrowDown, egui::vec2(0.0, 1.0)),
        ] {
            for (modifiers, far) in [(Modifiers::SHIFT, 10.0), (Modifiers::NONE, 1.0)] {
                let times = ctx.input_mut(|i| i.count_and_consume_key(modifiers, key));
                d += way * far * times as f32;
            }
        }
        if d != egui::Vec2::ZERO
            && let Some(src) = sc.active_scene_mut().sources.get_mut(*selected)
            && !src.locked
            && !matches!(src.kind, SourceKind::Audio { .. })
        {
            src.x += d.x;
            src.y += d.y;
            sc.revision += 1;
        }

        let digits = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (i, key) in digits.into_iter().enumerate() {
            if pressed(Modifiers::COMMAND, key) && sc.go_to(i) {
                *selected = 0;
            }
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            *selected = NOTHING;
        }
    }

    /// Undo, redo, and the list of shortcuts, as buttons.
    pub(super) fn history_buttons(&mut self, ui: &mut egui::Ui) {
        let shortcuts = t("Keyboard and mouse (F1)", "Clavier et souris (F1)");
        if theme::icon_button(ui, true, icon::KEYBOARD, shortcuts) {
            self.show_shortcuts = !self.show_shortcuts;
        }
        let scenes = self.scenes.clone();
        let redo = t("Redo (Ctrl+Y)", "Rétablir (Ctrl+Y)");
        let can = self.history.can_redo();
        if theme::icon_button(ui, can, icon::ARROW_U_UP_RIGHT, redo) {
            self.history.redo(&mut write(&scenes));
        }
        let undo = t("Undo (Ctrl+Z)", "Annuler (Ctrl+Z)");
        let can = self.history.can_undo();
        if theme::icon_button(ui, can, icon::ARROW_U_UP_LEFT, undo) {
            self.history.undo(&mut write(&scenes));
        }
    }

    pub(super) fn shortcuts_window(&mut self, ctx: &egui::Context) {
        egui::Window::new(t("Keyboard and mouse", "Clavier et souris"))
            .open(&mut self.show_shortcuts)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                let height = ctx.content_rect().height() - 120.0;
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        for (title, lines) in help() {
                            ui.add_space(4.0);
                            ui.strong(title);
                            egui::Grid::new(title)
                                .num_columns(2)
                                .striped(true)
                                .min_col_width(130.0)
                                .show(ui, |ui| {
                                    for (keys, what) in lines {
                                        ui.monospace(keys);
                                        ui.label(what);
                                        ui.end_row();
                                    }
                                });
                        }
                    });
            });
    }
}

/// A few words over the picture.
fn tag(painter: &egui::Painter, at: Pos2, align: Align2, text: &str) {
    let font = FontId::proportional(13.0);
    let galley = painter.layout_no_wrap(text.to_owned(), font, theme::TEXT);
    let rect = align.anchor_size(at, galley.size() + egui::vec2(12.0, 6.0));
    painter.rect_filled(rect, theme::RADIUS, Color32::from_black_alpha(200));
    painter.galley(rect.min + egui::vec2(6.0, 3.0), galley, theme::TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::scene::Canvas;
    use crate::sync::read;
    use std::sync::Arc;

    fn scenes(names: &[&str]) -> SceneCollection {
        let mut sc = SceneCollection::with_test_scene();
        let source = |name: &&str| {
            let kind = SourceKind::Image {
                path: String::new(),
            };
            let mut src = Source::new(*name, kind, Canvas::HD);
            (src.width, src.height) = (200.0, 100.0);
            src
        };
        sc.scenes[0].sources = names.iter().map(source).collect();
        sc
    }

    fn names(sc: &SceneCollection) -> Vec<&str> {
        sc.scenes[0].sources.iter().map(|s| &*s.name).collect()
    }

    #[test]
    fn the_order_changes_and_the_selection_follows() {
        let mut sc = scenes(&["a", "b", "c"]);
        let mut selected = 0;
        for (what, expected, at) in [
            (Edit::Front, ["b", "c", "a"], 2),
            (Edit::Forward, ["b", "c", "a"], 2),
            (Edit::Backward, ["b", "a", "c"], 1),
            (Edit::Back, ["a", "b", "c"], 0),
        ] {
            edit(&mut sc, &mut selected, what);
            assert_eq!((names(&sc), selected), (expected.to_vec(), at), "{what:?}");
        }
    }

    #[test]
    fn copies_are_pasted_beside() {
        let mut sc = scenes(&["a"]);
        let mut selected = 0;
        let held = edit(&mut sc, &mut selected, Edit::Copy).unwrap();
        paste(&mut sc, &mut selected, &held);
        paste(&mut sc, &mut selected, "Bonjour");
        assert_eq!((names(&sc).len(), selected), (3, 2));
        let sources = &sc.scenes[0].sources;
        assert_eq!(sources[1].x, sources[0].x + BESIDE);
        assert!(matches!(&sources[2].kind, SourceKind::Text { text, .. } if text == "Bonjour"));
    }

    #[test]
    fn nothing_selected_changes_nothing() {
        let mut sc = scenes(&["a"]);
        let before = sc.clone();
        for what in Edit::all() {
            assert_eq!(edit(&mut sc, &mut NOTHING.clone(), what), None);
        }
        assert_eq!(sc, before);
    }

    #[test]
    fn every_edit_has_its_own_keys() {
        let mut all: Vec<_> = Edit::all().map(|e| written(e.shortcut())).collect();
        all.sort();
        let count = all.len();
        all.dedup();
        assert_eq!(all.len(), count);
    }

    #[test]
    fn a_frame_past_the_picture_is_shown_whole() {
        let outline = Outline {
            rect: [-500.0, -500.0, 3000.0, 3000.0],
            angle: 0.0,
        };
        let area = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(640.0, 360.0));
        let handles = Handles::new(&outline, true, area, |p| p);
        let all = handles.edges.iter().map(|(_, p)| *p);
        assert!(all.chain([handles.turn]).all(|p| area.contains(p)));
        assert_eq!(handles.corners[2], egui::pos2(637.0, 357.0));
    }

    /// The real window, driven by a mouse and a keyboard.
    #[test]
    fn mouse_and_keys_in_the_window() {
        let shared = Arc::new(std::sync::Mutex::new(None));
        let seen = shared.clone();
        let mut app: Option<DirectCastApp> = None;
        let mut harness = egui_kittest::Harness::builder()
            .with_size([1400.0, 820.0])
            .with_context_setup(theme::apply)
            .build_ui(move |ui| {
                let app = app.get_or_insert_with(|| {
                    let scenes = scenes(&["a", "b"]);
                    DirectCastApp::with(ui.ctx(), Config::default(), scenes)
                });
                app.update_preview(&ui.ctx().clone());
                app.keyboard(&ui.ctx().clone());
                app.show(ui);
                *seen.lock().unwrap() = Some((read(&app.scenes).clone(), app.stage));
            });
        harness.run_steps(3);
        let look = || shared.lock().unwrap().clone().unwrap();
        let (start, stage) = look();
        let scale = stage.width() / 1280.0;
        let at = |x: f32, y: f32| stage.min + egui::vec2(x, y) * scale;
        let place = |i: usize| {
            let (sc, _) = look();
            let s = &sc.scenes[0].sources[i];
            (s.x.round(), s.y.round())
        };

        // Both are in the middle: a click picks the front one, and a drag takes the one picked.
        harness.drag_at(at(640.0, 360.0));
        harness.run_steps(1);
        harness.drop_at(at(640.0, 360.0));
        harness.run_steps(2);
        harness.drag_at(at(640.0, 360.0));
        harness.run_steps(1);
        harness.hover_at(at(500.0, 300.0));
        harness.run_steps(1);
        harness.hover_at(at(103.0, 200.0));
        harness.run_steps(1);
        harness.drop_at(at(103.0, 200.0));
        harness.run_steps(2);
        assert_eq!(place(0), (640.0, 360.0));
        assert_eq!(place(1), (100.0, 200.0), "pulled by the left edge");

        harness.key_press(Key::ArrowRight);
        harness.run_steps(1);
        harness.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
        harness.run_steps(1);
        assert_eq!(place(1), (101.0, 210.0));

        harness.key_press_modifiers(Modifiers::COMMAND, Key::D);
        harness.run_steps(1);
        assert_eq!(names(&look().0), ["a", "b", "b"]);
        harness.key_press(Key::Delete);
        harness.run_steps(1);
        assert_eq!(names(&look().0), ["a", "b"]);

        for _ in 0..4 {
            harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
            harness.run_steps(1);
        }
        assert_eq!(look().0.scenes, start.scenes);
        let again = Modifiers::COMMAND | Modifiers::SHIFT;
        harness.key_press_modifiers(again, Key::Z);
        harness.run_steps(1);
        assert_ne!(look().0.scenes, start.scenes);
    }
}
