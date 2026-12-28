//! The right panel: everything there is to set about the selected source, the scene and the
//! stream.

use std::ops::RangeInclusive;

use eframe::egui;
use egui::{Id, Key, Response, RichText};
use egui_phosphor::regular as icon;

use super::views::kind_icon;
use super::{DirectCastApp, device_combo, file_name, pick_image};
use crate::config::{Config, Encoder, FPS_CHOICES};
use crate::hotkeys::Combo;
use crate::lang::t;
use crate::scene::{
    Align, Canvas, CaptureDevice, Fit, Look, Scene, SceneCollection, Source, SourceKind, TextStyle,
    Transition,
};
use crate::sync::{read, write};
use crate::theme::{self, Accent, MUTED, WARN};

const LABEL_WIDTH: f32 = 82.0;

/// A line of settings: its label, then what `add` puts, given the label's id to be named by.
pub(super) fn field<R>(
    ui: &mut egui::Ui,
    label: &str,
    add: impl FnOnce(&mut egui::Ui, Id) -> R,
) -> R {
    ui.horizontal(|ui| {
        let size = egui::vec2(LABEL_WIDTH, ui.spacing().interact_size.y);
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        let id = ui
            .allocate_ui_with_layout(size, layout, |ui| {
                ui.set_min_width(LABEL_WIDTH);
                ui.label(RichText::new(label).color(MUTED)).id
            })
            .inner;
        add(ui, id)
    })
    .inner
}

fn text_field(ui: &mut egui::Ui, label: &str, text: &mut String) -> bool {
    field(ui, label, |ui, id| {
        let edit = egui::TextEdit::singleline(text).desired_width(f32::INFINITY);
        ui.add(edit).labelled_by(id).changed()
    })
}

pub(super) fn slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    suffix: &str,
) -> bool {
    field(ui, label, |ui, id| {
        let slider = egui::Slider::new(value, range)
            .suffix(suffix)
            .max_decimals(1);
        ui.add(slider).labelled_by(id).changed()
    })
}

/// A slider in percent for a value from 0 to `max` (1 is 100 %).
pub(super) fn percent(ui: &mut egui::Ui, label: &str, value: &mut f32, max: f32) -> bool {
    let mut shown = (*value * 100.0).round();
    let changed = slider(ui, label, &mut shown, 0.0..=max * 100.0, " %");
    if changed {
        *value = shown / 100.0;
    }
    changed
}

fn color_field(ui: &mut egui::Ui, label: &str, color: &mut [u8; 4]) -> bool {
    field(ui, label, |ui, id| {
        ui.color_edit_button_srgba_unmultiplied(color)
            .labelled_by(id)
            .changed()
    })
}

/// Two numbers on one line, such as X and Y.
fn pair(
    ui: &mut egui::Ui,
    label: &str,
    values: [(&str, &mut f32); 2],
    range: RangeInclusive<f32>,
) -> bool {
    field(ui, label, |ui, _| {
        let mut changed = false;
        for (name, value) in values {
            let id = ui.label(name).id;
            let number = egui::DragValue::new(value)
                .range(range.clone())
                .max_decimals(0);
            changed |= ui.add(number).labelled_by(id).changed();
        }
        changed
    })
}

/// One choice among a few, side by side.
fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, all: &[(T, &str, &str)]) -> bool {
    let mut changed = false;
    for (option, shown, hint) in all {
        changed |= ui
            .selectable_value(value, *option, *shown)
            .on_hover_text(*hint)
            .changed();
    }
    changed
}

/// A part of a card that folds away.
pub(super) fn section(
    ui: &mut egui::Ui,
    title: &str,
    open: bool,
    add: impl FnOnce(&mut egui::Ui) -> bool,
) -> bool {
    egui::CollapsingHeader::new(RichText::new(title).strong())
        .default_open(open)
        .show_unindented(ui, add)
        .body_returned
        .unwrap_or(false)
}

fn image_field(ui: &mut egui::Ui, label: &str, path: &mut String) -> (bool, Option<Response>) {
    field(ui, label, |ui, _| {
        let mut changed = false;
        if ui.button(t("Choose…", "Choisir…")).clicked()
            && let Some(p) = pick_image()
        {
            *path = p;
            changed = true;
        }
        let mut reload = None;
        if !path.is_empty() {
            let r = ui.button(icon::ARROWS_CLOCKWISE);
            reload = Some(r.on_hover_text(t("Read the file again", "Relire le fichier")));
            let shown = egui::Label::new(file_name(path)).truncate();
            ui.add(shown).on_hover_text(path.as_str());
        }
        (changed, reload)
    })
}

fn text_properties(ui: &mut egui::Ui, kind: &mut SourceKind, canvas: Canvas) -> bool {
    let SourceKind::Text {
        text,
        size,
        color,
        style,
    } = kind
    else {
        return false;
    };
    let mut changed = field(ui, t("Text", "Texte"), |ui, id| {
        let edit = egui::TextEdit::multiline(text)
            .desired_rows(2)
            .desired_width(f32::INFINITY);
        ui.add(edit).labelled_by(id).changed()
    });
    let largest = canvas.height as f32 * 0.6;
    changed |= slider(ui, t("Size", "Taille"), size, 12.0..=largest, " px");
    changed |= color_field(ui, t("Color", "Couleur"), color);
    changed |= field(ui, t("Alignment", "Alignement"), |ui, _| {
        let all = [
            (Align::Left, icon::TEXT_ALIGN_LEFT, t("Left", "Gauche")),
            (
                Align::Center,
                icon::TEXT_ALIGN_CENTER,
                t("Center", "Centre"),
            ),
            (Align::Right, icon::TEXT_ALIGN_RIGHT, t("Right", "Droite")),
        ];
        choice(ui, &mut style.align, &all)
    });
    changed |= text_style(ui, style, canvas);
    changed
}

fn text_style(ui: &mut egui::Ui, style: &mut TextStyle, canvas: Canvas) -> bool {
    let thickest = (canvas.height as f32 * 0.02).round();
    let outline = t("Outline", "Contour");
    let mut changed = slider(ui, outline, &mut style.outline, 0.0..=thickest, " px");
    if style.outline > 0.0 {
        let label = t("Its color", "Sa couleur");
        changed |= color_field(ui, label, &mut style.outline_color);
    }
    changed |= field(ui, t("Shadow", "Ombre"), |ui, id| {
        ui.checkbox(&mut style.shadow, "").labelled_by(id).changed()
    });
    changed |= optional_color(ui, t("Box", "Encadré"), &mut style.boxed, [0, 0, 0, 160]);
    changed
}

/// A color that can be left out.
fn optional_color(
    ui: &mut egui::Ui,
    label: &str,
    color: &mut Option<[u8; 4]>,
    first: [u8; 4],
) -> bool {
    field(ui, label, |ui, id| {
        let mut on = color.is_some();
        let mut changed = ui.checkbox(&mut on, "").labelled_by(id).changed();
        if changed {
            *color = on.then_some(first);
        }
        if let Some(c) = color {
            changed |= ui
                .color_edit_button_srgba_unmultiplied(c)
                .labelled_by(id)
                .changed();
        }
        changed
    })
}

fn place_properties(ui: &mut egui::Ui, src: &mut Source, canvas: Canvas) -> bool {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let position = t("Position", "Position");
    let mut changed = pair(
        ui,
        position,
        [("X", &mut src.x), ("Y", &mut src.y)],
        -w..=2.0 * w,
    );
    if src.kind.is_raster() {
        let names = (t("W", "L"), "H");
        let values = [(names.0, &mut src.width), (names.1, &mut src.height)];
        changed |= pair(ui, t("Size", "Taille"), values, 16.0..=4.0 * w);
        changed |= field(ui, t("Fit", "Cadrage"), |ui, _| {
            let all = [
                (
                    Fit::Contain,
                    t("Whole", "Entier"),
                    t("All of the picture", "Toute l'image"),
                ),
                (
                    Fit::Cover,
                    t("Fill", "Rempli"),
                    t(
                        "Fills its box, the rest is cut",
                        "Remplit son cadre, le reste est coupé",
                    ),
                ),
                (
                    Fit::Stretch,
                    t("Stretch", "Étiré"),
                    t("Fills its box, out of shape", "Remplit son cadre, déformée"),
                ),
            ];
            choice(ui, &mut src.look.fit, &all)
        });
    }
    let turn = &mut src.look.rotation;
    changed |= slider(ui, "Rotation", turn, -180.0..=180.0, "°");
    field(ui, t("Place", "Placer"), |ui, _| {
        let across = t("Center across", "Centrer en largeur");
        if theme::icon_button(ui, true, icon::ALIGN_CENTER_HORIZONTAL, across) {
            src.x = w / 2.0;
            changed = true;
        }
        let down = t("Center in height", "Centrer en hauteur");
        if theme::icon_button(ui, true, icon::ALIGN_CENTER_VERTICAL, down) {
            src.y = h / 2.0;
            changed = true;
        }
        let whole = t("Full frame", "Plein cadre");
        if src.kind.is_raster() && theme::icon_button(ui, true, icon::FRAME_CORNERS, whole) {
            (src.x, src.y, src.width, src.height) = (w / 2.0, h / 2.0, w, h);
            changed = true;
        }
    });
    changed |= ui
        .checkbox(
            &mut src.locked,
            t(
                "Locked: the mouse does not move it",
                "Verrouillée : la souris ne la déplace pas",
            ),
        )
        .changed();
    changed
}

fn look_properties(ui: &mut egui::Ui, look: &mut Look, canvas: Canvas) -> bool {
    let mut changed = percent(ui, t("Opacity", "Opacité"), &mut look.opacity, 1.0);
    changed |= field(ui, t("Mirror", "Miroir"), |ui, _| {
        let across = t("Left to right", "Gauche-droite");
        let down = t("Top to bottom", "Haut-bas");
        ui.toggle_value(&mut look.flip_h, icon::FLIP_HORIZONTAL)
            .on_hover_text(across)
            .changed()
            | ui.toggle_value(&mut look.flip_v, icon::FLIP_VERTICAL)
                .on_hover_text(down)
                .changed()
    });
    let thickest = (canvas.height as f32 * 0.05).round();
    let round = t("Round corners", "Coins arrondis");
    changed |= percent(ui, round, &mut look.rounding, 1.0);
    let border = t("Border", "Bordure");
    changed |= slider(ui, border, &mut look.border, 0.0..=thickest, " px");
    if look.border > 0.0 {
        let label = t("Its color", "Sa couleur");
        changed |= color_field(ui, label, &mut look.border_color);
    }
    let [left, top, right, bottom] = &mut look.crop;
    for (label, value) in [
        (t("Cut left", "Couper à g."), left),
        (t("Cut top", "Couper en h."), top),
        (t("Cut right", "Couper à dr."), right),
        (t("Cut bottom", "Couper en b."), bottom),
    ] {
        changed |= percent(ui, label, value, 0.9);
    }
    let reset = format!(
        "{}  {}",
        icon::ARROW_COUNTER_CLOCKWISE,
        t("Reset the look", "Rétablir l'apparence")
    );
    if ui.button(reset).clicked() {
        *look = Look {
            fit: look.fit,
            rotation: look.rotation,
            ..Look::default()
        };
        changed = true;
    }
    changed
}

/// Encoders under the names people know rather than those of Windows.
pub(super) fn encoder_label(name: &str) -> String {
    let known = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if known(&["ffmpeg"]) {
        name.to_owned()
    } else if known(&["NVIDIA"]) {
        "NVENC (NVIDIA)".into()
    } else if known(&["AMD"]) {
        "AMF (AMD)".into()
    } else if known(&["Intel"]) {
        "Quick Sync (Intel)".into()
    } else if name == "H264 Encoder MFT" {
        t("Processor (slower)", "Processeur (plus lent)").into()
    } else {
        name.to_owned()
    }
}

fn transition_settings(ui: &mut egui::Ui, scenes: &mut SceneCollection) {
    let mut changed = false;
    ui.horizontal(|ui| {
        for (kind, name) in [
            (Transition::Cut, t("Cut", "Coupe")),
            (Transition::Fade, t("Fade", "Fondu")),
            (Transition::Slide, t("Slide", "Glissement")),
        ] {
            changed |= ui
                .selectable_value(&mut scenes.transition, kind, name)
                .changed();
        }
    });
    if scenes.transition != Transition::Cut {
        field(ui, t("Length", "Durée"), |ui, id| {
            let length = egui::Slider::new(&mut scenes.transition_ms, 100..=2000);
            let length = length.step_by(50.0).suffix(" ms");
            changed |= ui.add(length).labelled_by(id).changed();
        });
    }
    if changed {
        scenes.revision += 1;
    }
}

impl DirectCastApp {
    pub(super) fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let scenes = self.scenes.clone();
        {
            let mut sc = write(&scenes);
            let canvas = sc.canvas;
            let selected = self.selected_source;
            let mut changed = false;
            let scene = sc.active_scene_mut();
            if let Some(src) = scene.sources.get_mut(selected) {
                let symbol = kind_icon(&src.kind);
                theme::card(ui, symbol, t("Selected source", "Source choisie"), |ui| {
                    ui.push_id(("source", selected), |ui| {
                        changed |= self.source_properties(ui, src, canvas);
                    });
                });
            }
            theme::card(ui, icon::STACK, t("Scene", "Scène"), |ui| {
                changed |= self.scene_properties(ui, scene);
            });
            if changed {
                sc.revision += 1;
            }
        }
        theme::card(ui, icon::BROADCAST, t("Streaming", "Diffusion"), |ui| {
            let idle = !self.is_filming();
            ui.add_enabled_ui(idle, |ui| self.output_settings(ui));
        });
        theme::card(ui, icon::SWAP, "Transitions", |ui| {
            transition_settings(ui, &mut write(&scenes));
        });
        let keys = t("Global shortcuts", "Raccourcis globaux");
        theme::card(ui, icon::KEYBOARD, keys, |ui| self.shortcut_settings(ui));
        theme::card(ui, icon::PALETTE, "Interface", |ui| {
            self.interface_settings(ui)
        });
    }

    /// The selected source's settings; true when something changed.
    fn source_properties(&mut self, ui: &mut egui::Ui, src: &mut Source, canvas: Canvas) -> bool {
        let mut changed = text_field(ui, t("Name", "Nom"), &mut src.name);
        changed |= section(ui, t("Content", "Contenu"), true, |ui| {
            self.content_properties(ui, &mut src.kind, canvas)
        });
        if matches!(src.kind, SourceKind::Audio { .. }) {
            return changed;
        }
        changed |= section(ui, t("Place", "Emplacement"), true, |ui| {
            place_properties(ui, src, canvas)
        });
        changed |= section(ui, t("Look", "Apparence"), false, |ui| {
            look_properties(ui, &mut src.look, canvas)
        });
        changed
    }

    fn content_properties(
        &mut self,
        ui: &mut egui::Ui,
        kind: &mut SourceKind,
        canvas: Canvas,
    ) -> bool {
        let mut changed = false;
        match kind {
            SourceKind::Text { .. } => changed = text_properties(ui, kind, canvas),
            SourceKind::Image { path } => changed = self.image_properties(ui, "Image", path),
            SourceKind::Capture { device } => {
                changed = self.capture_properties(ui, device);
                if let Some(e) = self.media.capture_error(device) {
                    ui.colored_label(WARN, e);
                }
            }
            SourceKind::Audio { device, volume } => {
                changed |= self.sound_device(ui, device);
                changed |= percent(ui, "Volume", volume, 2.0);
                theme::meter(ui, self.audio.level(device) * *volume);
                if let Some(e) = self.audio.error(device) {
                    ui.colored_label(WARN, e);
                }
                let more = t("More sound settings", "Plus de réglages du son");
                if ui.button(format!("{}  {more}", icon::FADERS)).clicked() {
                    self.show_tab(super::Tab::Sound);
                }
            }
        }
        changed
    }

    fn image_properties(&self, ui: &mut egui::Ui, label: &str, path: &mut String) -> bool {
        let (mut changed, reload) = image_field(ui, label, path);
        if reload.is_some_and(|r| r.clicked()) {
            self.media.reload_image(path);
            changed = true;
        }
        if !path.is_empty()
            && let Some(e) = self.media.image_error(path)
        {
            ui.colored_label(WARN, e);
        }
        changed
    }

    pub(super) fn refresh_button(&mut self, ui: &mut egui::Ui) {
        let refresh = t("Refresh the list", "Actualiser la liste");
        if ui.small_button(refresh).clicked() {
            self.refresh_devices();
        }
    }

    fn scene_properties(&mut self, ui: &mut egui::Ui, scene: &mut Scene) -> bool {
        let mut changed = text_field(ui, t("Name", "Nom"), &mut scene.name);
        let shortcut = t("Global key", "Touche");
        changed |= self.combo_field(ui, shortcut, "scene", &mut scene.hotkey);
        changed |= color_field(ui, t("Background", "Fond"), &mut scene.background);
        let gradient = t("Gradient to", "Dégradé vers");
        let first = scene.background.map(|c| c.saturating_add(60));
        changed |= optional_color(ui, gradient, &mut scene.background_bottom, first);
        let image = &mut scene.background_image;
        changed |= self.image_properties(ui, t("Picture", "Image"), image);
        if !image.is_empty()
            && ui
                .button(t("Remove the picture", "Retirer l'image"))
                .clicked()
        {
            image.clear();
            changed = true;
        }
        changed
    }

    /// Keys that work from any program: click, then press them.
    fn combo_field(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        id: &'static str,
        combo: &mut Option<Combo>,
    ) -> bool {
        field(ui, label, |ui, label| {
            let capturing = self.capturing == Some(id);
            let shown = match combo {
                _ if capturing => t("Press the keys…", "Appuie sur les touches…").to_owned(),
                Some(combo) => combo.to_string(),
                None => t("None", "Aucune").to_owned(),
            };
            let button = egui::Button::new(shown)
                .selected(capturing)
                .min_size(egui::vec2(120.0, 0.0));
            if ui.add(button).labelled_by(label).clicked() {
                self.capturing = (!capturing).then_some(id);
                return false;
            }
            if combo.is_some() && !capturing {
                let clear = t("Remove", "Retirer");
                if ui.small_button(icon::X).on_hover_text(clear).clicked() {
                    *combo = None;
                    return true;
                }
            }
            if !capturing {
                return false;
            }
            let pressed = ui.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*modifiers, *key)),
                    _ => None,
                })
            });
            match pressed {
                Some((_, Key::Escape)) => self.capturing = None,
                Some((modifiers, key)) => {
                    // Keys that cannot be one are passed over, to try others.
                    if let Some(new) = Combo::new(modifiers, key) {
                        *combo = Some(new);
                        self.capturing = None;
                        return true;
                    }
                }
                None => {}
            }
            false
        })
    }

    fn shortcut_settings(&mut self, ui: &mut egui::Ui) {
        ui.small(t(
            "They work during a game too. Use Ctrl, Alt or an F key.",
            "Ils marchent aussi pendant un jeu. Utilise Ctrl, Alt ou une touche F.",
        ));
        let mut keys = self.config.shortcuts.clone();
        let mut changed = false;
        for (label, id, combo) in [
            ("Stream", "stream", &mut keys.stream),
            (t("Record", "Enregistrer"), "record", &mut keys.record),
            (t("Mute mics", "Micros"), "mute", &mut keys.mute),
            (t("Next scene", "Scène suiv."), "next", &mut keys.next_scene),
            (
                t("Prev. scene", "Scène préc."),
                "previous",
                &mut keys.previous_scene,
            ),
        ] {
            changed |= self.combo_field(ui, label, id, combo);
        }
        for combo in &self.taken {
            let taken = t(
                "already used by another program",
                "déjà pris par un autre programme",
            );
            ui.colored_label(WARN, format!("{combo} : {taken}"));
        }
        if changed {
            self.config.shortcuts = keys;
            self.save_config();
        }
    }

    fn interface_settings(&mut self, ui: &mut egui::Ui) {
        let mut accent = self.config.accent;
        field(ui, t("Color", "Couleur"), |ui, _| {
            for a in Accent::ALL {
                let swatch = egui::Button::new(if a == accent { icon::CHECK } else { " " })
                    .fill(a.color())
                    .min_size(egui::vec2(26.0, 26.0));
                let r = ui.add(swatch).on_hover_text(a.label());
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, a.label()));
                if r.clicked() {
                    accent = a;
                }
            }
        });
        if accent != self.config.accent {
            self.config.accent = accent;
            theme::set_accent(ui.ctx(), accent);
            self.save_config();
        }
    }

    fn output_settings(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let current = read(&self.scenes).canvas;
        let mut canvas = current;
        egui::Grid::new("output").num_columns(2).show(ui, |ui| {
            let label = ui.label(t("Resolution", "Résolution"));
            egui::ComboBox::from_id_salt("resolution")
                .selected_text(canvas.label())
                .show_ui(ui, |ui| {
                    for c in Canvas::PRESETS {
                        ui.selectable_value(&mut canvas, c, c.label());
                    }
                })
                .response
                .labelled_by(label.id);
            ui.end_row();
            ui.label(t("Frame rate", "Images par seconde"));
            ui.horizontal(|ui| {
                for f in FPS_CHOICES {
                    save |= ui
                        .selectable_value(&mut self.config.fps, f, f.to_string())
                        .changed();
                }
            });
            ui.end_row();
            let label = ui.label(t("Encoder", "Encodeur"));
            let config = &mut self.config;
            let best = t("Automatic", "Automatique").to_owned();
            // With ffmpeg or not, ffmpeg's encoder, that of Windows, and what to show.
            let mut choices = vec![(false, Encoder::Nvenc, String::new(), best)];
            for name in &self.devices.encoders {
                let shown = encoder_label(name);
                choices.push((false, Encoder::Nvenc, name.clone(), shown));
            }
            for (encoder, shown) in [
                (Encoder::Nvenc, "ffmpeg, NVENC"),
                (Encoder::X264, "ffmpeg, x264"),
            ] {
                choices.push((true, encoder, String::new(), shown.to_owned()));
            }
            let is_chosen = |c: &Config, (with, encoder, name, _): &(bool, Encoder, String, _)| {
                let same = match with {
                    true => c.encoder == *encoder,
                    false => c.windows_encoder == *name,
                };
                c.use_ffmpeg == *with && same
            };
            let now = choices.iter().find(|c| is_chosen(config, c));
            // One chosen earlier may be gone, with its graphics card.
            let shown = now.map_or(encoder_label(&config.windows_encoder), |c| c.3.clone());
            egui::ComboBox::from_id_salt("encoder")
                .selected_text(shown)
                .width(150.0)
                .show_ui(ui, |ui| {
                    for choice in &choices {
                        let chosen = is_chosen(config, choice);
                        if ui.selectable_label(chosen, &choice.3).clicked() {
                            (config.use_ffmpeg, config.encoder) = (choice.0, choice.1);
                            config.windows_encoder.clone_from(&choice.2);
                            save = true;
                        }
                    }
                })
                .response
                .labelled_by(label.id);
            ui.end_row();
        });
        if canvas != current {
            write(&self.scenes).set_canvas(canvas);
        }
        let label = ui.label(t("Video bitrate", "Débit vidéo"));
        let bitrate = egui::Slider::new(&mut self.config.video_bitrate_kbps, 1000..=8000);
        let r = ui
            .add(bitrate.step_by(100.0).suffix(" kb/s"))
            .labelled_by(label.id);
        save |= r.drag_stopped() || (r.changed() && !r.dragged());
        let label = ui.label(t("Recording bitrate", "Débit des enregistrements"));
        let bitrate = egui::Slider::new(&mut self.config.record_kbps, 2000..=40_000);
        let r = ui
            .add(bitrate.step_by(1000.0).suffix(" kb/s"))
            .labelled_by(label.id);
        save |= r.drag_stopped() || (r.changed() && !r.dragged());
        if save {
            self.save_config();
        }
    }

    fn capture_properties(&mut self, ui: &mut egui::Ui, device: &mut CaptureDevice) -> bool {
        let mut changed = false;
        match device {
            CaptureDevice::Screen { region, monitor } => {
                let main = t("Main screen", "Écran principal");
                let shown = self.devices.monitors.iter().find(|(id, _)| id == monitor);
                let shown = shown.map_or(main, |(_, name)| name.as_str());
                let label = ui.label(t("Screen", "Écran"));
                egui::ComboBox::from_id_salt("monitor")
                    .selected_text(shown)
                    .width(200.0)
                    .truncate()
                    .show_ui(ui, |ui| {
                        changed |= ui.selectable_value(monitor, String::new(), main).changed();
                        for (id, name) in &self.devices.monitors {
                            changed |= ui.selectable_value(monitor, id.clone(), name).changed();
                        }
                    })
                    .response
                    .labelled_by(label.id);
                let mut zone = region.is_some();
                if ui
                    .checkbox(&mut zone, t("Only an area", "Seulement une zone"))
                    .changed()
                {
                    *region = zone.then_some([0, 0, 1280, 720]);
                    changed = true;
                }
                if let Some(r) = region {
                    ui.horizontal(|ui| {
                        for (label, v, min) in [("x", 0, i32::MIN), ("y", 1, i32::MIN)] {
                            ui.label(label);
                            changed |= ui
                                .add(egui::DragValue::new(&mut r[v]).range(min..=16384))
                                .changed();
                        }
                    });
                    ui.horizontal(|ui| {
                        for (label, v) in [("l", 2), ("h", 3)] {
                            ui.label(label);
                            changed |= ui
                                .add(egui::DragValue::new(&mut r[v]).range(16..=16384))
                                .changed();
                        }
                    });
                }
            }
            CaptureDevice::Window { title } => {
                changed |= device_combo(ui, t("Window", "Fenêtre"), title, &self.devices.windows);
                if ui
                    .small_button(t("Refresh the list", "Actualiser la liste"))
                    .clicked()
                {
                    self.refresh_devices();
                }
            }
            CaptureDevice::Webcam { name } => {
                changed |= device_combo(ui, t("Camera", "Caméra"), name, &self.devices.video);
                if ui
                    .small_button(t("Refresh the list", "Actualiser la liste"))
                    .clicked()
                {
                    self.refresh_devices();
                }
            }
            CaptureDevice::TestPattern => {
                ui.small(t(
                    "A moving picture, to try things out.",
                    "Une image animée, pour essayer.",
                ));
            }
        }
        changed
    }
}
