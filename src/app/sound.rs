//! The microphone and sound tab: what is heard in the scene, each with its settings, then what holds for all.

use eframe::egui;
use egui_phosphor::regular as icon;

use super::properties::{field, percent, section, slider};
use super::views::kind_icon;
use super::{DirectCastApp, device_combo};
use crate::audio::{APP, DELAY_MAX, DESKTOP, Desk, Filters, OUTPUT, decibels, is_played};
use crate::config::AUDIO_CHOICES;
use crate::lang::t;
use crate::scene::{SceneCollection, Source, SourceKind};
use crate::sync::write;
use crate::theme::{self, WARN};

/// What to call what a source listens to.
fn device_name(device: &str) -> &str {
    if device == DESKTOP {
        return t("The whole computer", "Tout l'ordinateur");
    }
    let name = device.strip_prefix(OUTPUT).unwrap_or(device);
    name.strip_prefix(APP).unwrap_or(name)
}

/// A setting that may be off: a box to tick, then its slider.
fn optional(
    ui: &mut egui::Ui,
    label: &str,
    hint: &str,
    value: &mut Option<f32>,
    first: f32,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    let mut on = value.is_some();
    let ticked = ui.checkbox(&mut on, label).on_hover_text(hint).changed();
    if ticked {
        *value = on.then_some(first);
    }
    let level = t("Level", "Niveau");
    let moved = value
        .as_mut()
        .is_some_and(|v| slider(ui, level, v, range, " dB"));
    ticked || moved
}

/// Everything done to one input; true when something changed.
fn filter_settings(ui: &mut egui::Ui, f: &mut Filters, voice: bool) -> bool {
    let mut changed = false;
    if voice {
        ui.horizontal(|ui| {
            let clear = format!("{}  {}", icon::SPARKLE, t("Clear voice", "Voix claire"));
            let hint = t(
                "Settings that suit most microphones",
                "Des réglages qui vont à la plupart des micros",
            );
            if ui.button(clear).on_hover_text(hint).clicked() {
                *f = Filters {
                    monitor: f.monitor,
                    delay_ms: f.delay_ms,
                    ..Filters::clear_voice()
                };
                changed = true;
            }
            let none = t("Raw sound", "Son brut");
            if ui.button(none).clicked() {
                *f = Filters {
                    monitor: f.monitor,
                    delay_ms: f.delay_ms,
                    ..Filters::default()
                };
                changed = true;
            }
        });
    }
    changed |= slider(ui, "Gain", &mut f.gain_db, -20.0..=30.0, " dB");
    if voice {
        let hint = t(
            "Takes away fans, keyboards and hiss",
            "Enlève ventilateurs, clavier et souffle",
        );
        let label = t("Noise reduction", "Réduction de bruit");
        let denoise = ui.checkbox(&mut f.denoise, label).on_hover_text(hint);
        changed |= denoise.changed();
        let hint = t(
            "Silence when you are not speaking",
            "Silence quand tu ne parles pas",
        );
        let label = t("Noise gate", "Porte de bruit");
        changed |= optional(ui, label, hint, &mut f.gate_db, -45.0, -70.0..=-10.0);
        let mut cut = (f.low_cut_hz > 0.0).then_some(f.low_cut_hz);
        let label = t("Cut rumble", "Couper les grondements");
        let mut on = cut.is_some();
        if ui.checkbox(&mut on, label).changed() {
            cut = on.then_some(80.0);
            changed = true;
        }
        if let Some(hz) = &mut cut {
            changed |= slider(ui, t("Under", "Sous"), hz, 40.0..=300.0, " Hz");
        }
        f.low_cut_hz = cut.unwrap_or(0.0);
    }
    for (label, db) in [
        t("Low", "Graves"),
        t("Middle", "Médiums"),
        t("High", "Aigus"),
    ]
    .into_iter()
    .zip(&mut f.tones)
    {
        changed |= slider(ui, label, db, -15.0..=15.0, " dB");
    }
    changed |= percent(ui, t("Compress.", "Compresseur"), &mut f.compress, 1.0);
    let hint = t("Never louder than this", "Jamais plus fort que ça");
    let label = t("Limiter", "Limiteur");
    changed |= optional(ui, label, hint, &mut f.limit_db, -3.0, -20.0..=0.0);
    let mono = t("Same on both sides (mono)", "Pareil des deux côtés (mono)");
    changed |= ui.checkbox(&mut f.mono, mono).changed();
    changed |= slider(ui, "Balance", &mut f.balance, -1.0..=1.0, "");
    field(ui, t("Delay", "Décalage"), |ui, id| {
        let delay = egui::Slider::new(&mut f.delay_ms, 0..=DELAY_MAX).suffix(" ms");
        let hint = t(
            "When sound comes before the picture",
            "Quand le son arrive avant l'image",
        );
        let r = ui.add(delay).labelled_by(id).on_hover_text(hint);
        changed |= r.changed();
    });
    changed
}

impl DirectCastApp {
    /// What a source listens to: a microphone, or something the computer plays.
    pub(super) fn sound_device(&mut self, ui: &mut egui::Ui, device: &mut String) -> bool {
        let mut changed = false;
        if is_played(device) {
            field(ui, t("Sound of", "Son de"), |ui, id| {
                egui::ComboBox::from_id_salt("played")
                    .selected_text(device_name(device))
                    .width(ui.available_width())
                    .truncate()
                    .show_ui(ui, |ui| {
                        let mut offer = |ui: &mut egui::Ui, value: String| {
                            let name = device_name(&value).to_owned();
                            changed |= ui.selectable_value(device, value, name).changed();
                        };
                        offer(ui, DESKTOP.into());
                        for (title, prefix, all) in [
                            (
                                t("One program", "Un seul programme"),
                                APP,
                                &self.devices.apps,
                            ),
                            (
                                t("One device", "Une seule sortie"),
                                OUTPUT,
                                &self.devices.outputs,
                            ),
                        ] {
                            if !all.is_empty() {
                                ui.separator();
                                ui.weak(title);
                            }
                            for name in all {
                                offer(ui, format!("{prefix}{name}"));
                            }
                        }
                    })
                    .response
                    .labelled_by(id);
            });
        } else {
            changed |= device_combo(ui, t("Input", "Entrée"), device, &self.devices.audio);
        }
        self.refresh_button(ui);
        changed
    }

    pub(super) fn sound_panel(&mut self, ui: &mut egui::Ui) {
        let scenes = self.scenes.clone();
        let mut sc = write(&scenes);
        let sc: &mut SceneCollection = &mut sc;
        let (active, mut changed) = (sc.active, false);
        if !sc.active_scene().has_microphone() {
            let add = |ui: &mut egui::Ui| self.microphones_to_add(ui);
            let title = t("Microphone", "Micro");
            if let Some(device) = theme::card(ui, icon::MICROPHONE, title, add) {
                self.add_sound(sc, title, device);
                changed = true;
            }
        }
        for (i, src) in sc.scenes[active].sources.iter_mut().enumerate() {
            let symbol = kind_icon(&src.kind);
            let SourceKind::Audio { device, volume } = &mut src.kind else {
                continue;
            };
            theme::card(ui, symbol, &src.name, |ui| {
                ui.push_id(("sound", i), |ui| {
                    changed |= self.input(ui, device, volume, &mut src.visible, &mut sc.desk);
                });
            });
        }
        let sources = &sc.active_scene().sources;
        let heard =
            |s: &Source| matches!(&s.kind, SourceKind::Audio { device, .. } if is_played(device));
        if !sources.iter().any(heard) {
            let title = t("PC sound", "Son du PC");
            let add = t("Add the computer's sound", "Ajouter le son de l'ordinateur");
            let add = format!("{}  {add}", icon::PLUS);
            if theme::card(ui, icon::SPEAKER_HIGH, title, |ui| ui.button(add).clicked()) {
                self.add_sound(sc, title, DESKTOP.into());
                changed = true;
            }
        }
        theme::card(ui, icon::HEADPHONES, t("Monitoring", "Écoute"), |ui| {
            changed |= self.monitoring(ui, &mut sc.desk);
        });
        theme::card(ui, icon::FADERS, t("Whole mix", "Mixage"), |ui| {
            changed |= percent(ui, "Volume", &mut sc.desk.master, 2.0);
            let quieter = t("Quieter PC", "PC baissé de");
            changed |= slider(ui, quieter, &mut sc.desk.duck_db, 0.0..=30.0, " dB");
            ui.small(t(
                "The computer's sound goes down while you speak.",
                "Le son de l'ordinateur baisse pendant que tu parles.",
            ));
        });
        if changed {
            sc.revision += 1;
        }
        theme::card(ui, icon::BROADCAST, t("Sending", "Envoi"), |ui| {
            let idle = !self.is_filming();
            ui.add_enabled_ui(idle, |ui| self.sound_output(ui));
        });
    }

    /// What to show while the scene has no microphone: a button for each one plugged in; the one
    /// picked.
    fn microphones_to_add(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let mut picked = None;
        if self.devices.audio.is_empty() {
            ui.label(t(
                "No microphone found: plug one in, then refresh.",
                "Aucun micro trouvé : branches-en un, puis actualise.",
            ));
        } else {
            ui.label(t(
                "Viewers do not hear you: this scene has no microphone. Add yours to get its settings.",
                "On ne t'entend pas : cette scène n'a pas de micro. Ajoute le tien pour avoir ses réglages.",
            ));
        }
        for name in &self.devices.audio {
            let label = format!("{}  {name}", icon::PLUS);
            let size = egui::vec2(ui.available_width(), 32.0);
            let button = egui::Button::new(label).fill(theme::accent()).truncate();
            if ui.add(button.min_size(size)).clicked() {
                picked = Some(name.clone());
            }
        }
        self.refresh_button(ui);
        picked
    }

    fn add_sound(&mut self, sc: &mut SceneCollection, name: &str, device: String) {
        let canvas = sc.canvas;
        let kind = SourceKind::Audio {
            device,
            volume: 1.0,
        };
        let sources = &mut sc.active_scene_mut().sources;
        sources.push(Source::new(name, kind, canvas));
        self.selected_source = sources.len() - 1;
    }

    /// One input: its level, what decides if it is heard, and its filters.
    fn input(
        &mut self,
        ui: &mut egui::Ui,
        device: &mut String,
        volume: &mut f32,
        heard: &mut bool,
        desk: &mut Desk,
    ) -> bool {
        let voice = !is_played(device);
        let mut changed = self.sound_device(ui, device);
        let off = voice && self.audio.is_muted();
        let level = self.audio.heard_level(device) * *volume;
        if off {
            let back = t("Microphone off: turn it on", "Micro coupé : le remettre");
            let back = format!("{}  {back}", icon::MICROPHONE_SLASH);
            let size = egui::vec2(ui.available_width(), 32.0);
            let button = egui::Button::new(back).fill(theme::LIVE).min_size(size);
            if ui.add(button).clicked() {
                self.audio.mute(false);
            }
        }
        theme::meter(ui, level);
        changed |= percent(ui, "Volume", volume, 2.0);
        let known = desk.inputs.get(device);
        let mut filters = known.cloned().unwrap_or_default();
        let mut set = false;
        ui.horizontal(|ui| {
            let (symbol, label) = match *heard {
                true => (icon::SPEAKER_HIGH, t("Heard", "Entendu")),
                false => (icon::SPEAKER_SLASH, t("Muted", "Coupé")),
            };
            let button = egui::Button::new(format!("{symbol}  {label}")).selected(*heard);
            if ui.add(button).clicked() {
                *heard = !*heard;
                changed = true;
            }
            if voice {
                let label = format!("{}  {}", icon::HEADPHONES, t("Monitor", "M'écouter"));
                let hint = t(
                    "Hear this microphone in your headphones",
                    "Entendre ce micro dans ton casque",
                );
                let button = egui::Button::new(label).selected(filters.monitor);
                if ui.add(button).on_hover_text(hint).clicked() {
                    filters.monitor = !filters.monitor;
                    set = true;
                }
            }
            if level > 0.001 {
                ui.weak(format!("{:.0} dB", decibels(level)));
            }
        });
        if let Some(e) = self.audio.error(device) {
            ui.colored_label(WARN, e);
        }
        set |= section(ui, t("Filters", "Filtres"), voice, |ui| {
            filter_settings(ui, &mut filters, voice)
        });
        if set {
            desk.inputs.insert(device.clone(), filters);
        }
        changed | set
    }

    fn monitoring(&self, ui: &mut egui::Ui, desk: &mut Desk) -> bool {
        let usual = t("Usual device", "Sortie habituelle");
        let mut changed = false;
        let shown = match desk.monitor.as_str() {
            "" => usual.to_owned(),
            name => name.to_owned(),
        };
        field(ui, t("Output", "Sortie"), |ui, id| {
            egui::ComboBox::from_id_salt("monitor")
                .selected_text(shown)
                .width(ui.available_width())
                .truncate()
                .show_ui(ui, |ui| {
                    let now = &mut desk.monitor;
                    changed |= ui.selectable_value(now, String::new(), usual).changed();
                    for name in &self.devices.outputs {
                        changed |= ui.selectable_value(now, name.clone(), name).changed();
                    }
                })
                .response
                .labelled_by(id);
        });
        ui.small(t(
            "For microphones with “Monitor” on. If the scene also has the sound of this device, viewers hear them twice.",
            "Pour les micros où « M'écouter » est actif. Si la scène contient aussi le son de cette sortie, les spectateurs les entendent en double.",
        ));
        if let Some(e) = self.audio.monitor_error() {
            ui.colored_label(WARN, e);
        }
        changed
    }

    fn sound_output(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        field(ui, t("Bitrate", "Débit"), |ui, _| {
            for kbps in AUDIO_CHOICES {
                let now = &mut self.config.audio_kbps;
                save |= ui.selectable_value(now, kbps, kbps.to_string()).changed();
            }
            ui.weak("kb/s");
        });
        let label = t(
            "Separate tracks in recordings",
            "Pistes séparées à l'enregistrement",
        );
        let hint = t(
            "Microphones and the computer's sound also get a track each, for editing",
            "Les micros et le son du PC ont aussi chacun leur piste, pour le montage",
        );
        let tracks = &mut self.config.separate_tracks;
        save |= ui.checkbox(tracks, label).on_hover_text(hint).changed();
        if save {
            self.save_config();
        }
    }
}
