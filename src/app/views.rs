//! What is on screen: the bars, the side panels and the login window. The state and what the
//! buttons start live in the parent module.

use std::sync::atomic::Ordering;

use eframe::egui;
use egui::{Align, Color32, CornerRadius, Layout, Margin, RichText, Vec2};
use egui_phosphor::regular as icon;

use super::{Auth, DirectCastApp, device_combo, file_name, needs_client_id, pick_image};
use crate::config::{Encoder, FPS_CHOICES};
use crate::lang::t;
use crate::scene::{Canvas, CaptureDevice, Scene, Source, SourceKind};
use crate::sync::{lock, read, write};
use crate::theme::{self, LIVE, MUTED, TEXT, WARN};

fn kind_icon(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::Text { .. } => icon::TEXT_T,
        SourceKind::Image { .. } => icon::IMAGE,
        SourceKind::Capture { device } => device_icon(device),
        SourceKind::Audio { .. } => icon::MICROPHONE,
    }
}

fn device_icon(device: &CaptureDevice) -> &'static str {
    match device {
        CaptureDevice::Screen { .. } => icon::MONITOR,
        CaptureDevice::Window { .. } => icon::APP_WINDOW,
        CaptureDevice::Webcam { .. } => icon::WEBCAM,
        CaptureDevice::TestPattern => icon::TEST_TUBE,
    }
}

/// A line of a list, as wide as what is left of the row.
fn row(ui: &mut egui::Ui, selected: bool, text: RichText) -> egui::Response {
    let fill = if selected {
        theme::ACCENT
    } else {
        Color32::TRANSPARENT
    };
    let button = egui::Button::new(text.color(TEXT))
        .fill(fill)
        .truncate()
        .corner_radius(CornerRadius::same(6));
    let size = Vec2::new(ui.available_width(), 28.0);
    ui.allocate_ui_with_layout(size, Layout::top_down_justified(Align::Min), |ui| {
        ui.add(button)
    })
    .inner
}

fn clock(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

impl DirectCastApp {
    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top")
            .frame(theme::bar(theme::PANEL))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("broadcast")
            .frame(theme::bar(theme::PANEL))
            .show(ui, |ui| self.broadcast_bar(ui));
        egui::Panel::left("scenes")
            .default_size(270.0)
            .size_range(230.0..=400.0)
            .frame(theme::bar(theme::PANEL))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.scenes_panel(ui));
            });
        egui::Panel::right("settings")
            .default_size(300.0)
            .size_range(270.0..=420.0)
            .frame(theme::bar(theme::PANEL))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.settings_panel(ui));
            });
        if self.show_log {
            egui::Panel::bottom("log")
                .default_size(140.0)
                .resizable(true)
                .frame(theme::bar(theme::PANEL))
                .show(ui, |ui| self.log_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::STAGE)
                    .inner_margin(Margin::same(16)),
            )
            .show(ui, |ui| self.preview(ui));

        if matches!(self.auth, Auth::LoggedIn { .. }) {
            self.show_login = false;
        } else if self.show_login {
            self.login_window(&ui.ctx().clone());
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let mut logout = false;
        ui.horizontal(|ui| {
            theme::logo(ui, 28.0);
            ui.heading(RichText::new("Direct Cast").strong().color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match &self.auth {
                    Auth::LoggedIn { account, .. } => {
                        let name = format!("{}  {}", icon::USER, account.login);
                        ui.menu_button(name, |ui| {
                            let channel = format!(
                                "{}  {}",
                                icon::ARROW_SQUARE_OUT,
                                t("See my channel on Twitch", "Voir ma chaîne sur Twitch")
                            );
                            if ui.button(channel).clicked() {
                                let _ =
                                    open::that(format!("https://www.twitch.tv/{}", account.login));
                            }
                            let out =
                                format!("{}  {}", icon::SIGN_OUT, t("Log out", "Se déconnecter"));
                            logout = ui.button(out).clicked();
                        });
                    }
                    Auth::Checking => {
                        ui.spinner();
                    }
                    _ => {
                        let login = format!(
                            "{}  {}",
                            icon::USER,
                            t("Log in with Twitch", "Se connecter avec Twitch")
                        );
                        if ui.button(login).clicked() {
                            self.show_login = true;
                        }
                    }
                }
            });
        });
        if logout {
            self.logout();
        }
    }

    /// The big button, and how the stream is doing next to it.
    fn broadcast_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(42.0);
            if self.stream.is_some() {
                let stop = format!(
                    "{}  {}",
                    icon::STOP,
                    t("Stop the stream", "Arrêter le stream")
                );
                if ui.add(theme::main_button(stop, LIVE)).clicked() {
                    self.stop_stream();
                }
            } else if self.stream_starting {
                ui.spinner();
                ui.label(t(
                    "Getting the stream key…",
                    "Récupération de la clé de stream…",
                ));
            } else {
                let start = format!(
                    "{}  {}",
                    icon::BROADCAST,
                    t("Start the stream", "Démarrer le stream")
                );
                if ui.add(theme::main_button(start, theme::ACCENT)).clicked() {
                    if matches!(self.auth, Auth::LoggedIn { .. }) {
                        self.start_stream();
                    } else {
                        self.show_login = true;
                    }
                }
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let log = t("Technical log", "Journal technique");
                if theme::icon_button(ui, true, icon::TERMINAL_WINDOW, log) {
                    self.show_log = !self.show_log;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.status(ui);
                });
            });
        });
    }

    fn status(&self, ui: &mut egui::Ui) {
        if let Some(s) = &self.stream {
            let secs = s.started.elapsed().as_secs();
            let frames = s.stats.frames.load(Ordering::Relaxed);
            egui::Frame::new()
                .fill(LIVE)
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    let live = RichText::new(t("LIVE", "EN DIRECT")).strong();
                    ui.label(live.color(TEXT));
                });
            ui.label(
                RichText::new(clock(secs))
                    .monospace()
                    .size(16.0)
                    .color(TEXT),
            );
            ui.label(
                RichText::new(format!(
                    "{} kb/s  ·  {} {}",
                    self.config.video_bitrate_kbps,
                    frames.checked_div(secs).unwrap_or(0),
                    t("fps", "i/s"),
                ))
                .color(MUTED),
            );
        }
        let error = self.stream_error.as_deref();
        if let Some(text) = error.or(self.stream_notice.as_deref()) {
            let text = format!("{}  {text}", icon::WARNING);
            ui.add(egui::Label::new(RichText::new(&text).color(WARN)).truncate())
                .on_hover_text(&text);
        } else if self.stream.is_none() && !self.stream_starting {
            let ready = if matches!(self.auth, Auth::LoggedIn { .. }) {
                t("Ready to stream", "Prêt à diffuser")
            } else {
                t(
                    "Log in to Twitch to stream",
                    "Connecte-toi à Twitch pour diffuser",
                )
            };
            ui.label(RichText::new(ready).color(MUTED));
        }
    }

    fn scenes_panel(&mut self, ui: &mut egui::Ui) {
        let scenes = self.scenes.clone();
        let mut sc = write(&scenes);
        let mut changed = false;
        theme::card(ui, icon::STACK, t("Scenes", "Scènes"), |ui| {
            let active = sc.active;
            for i in 0..sc.scenes.len() {
                let name = RichText::new(&sc.scenes[i].name);
                if row(ui, i == active, name).clicked() && i != active {
                    sc.active = i;
                    self.selected_source = 0;
                    changed = true;
                }
            }
            ui.horizontal(|ui| {
                if theme::icon_button(ui, true, icon::PLUS, t("New scene", "Nouvelle scène")) {
                    let name = sc.fresh_name(t("Scene", "Scène"));
                    sc.scenes.push(Scene::empty(name));
                    sc.active = sc.scenes.len() - 1;
                    self.selected_source = 0;
                    changed = true;
                }
                let duplicate = t("Duplicate the scene", "Dupliquer la scène");
                if theme::icon_button(ui, true, icon::COPY, duplicate) {
                    let mut copy = sc.active_scene().clone();
                    copy.name = sc.fresh_name(&format!("{} {}", copy.name, t("copy", "copie")));
                    let at = sc.active + 1;
                    sc.scenes.insert(at, copy);
                    sc.active = at;
                    changed = true;
                }
                let delete = t("Delete the scene", "Supprimer la scène");
                if theme::icon_button(ui, sc.scenes.len() > 1, icon::TRASH, delete) {
                    let at = sc.active;
                    sc.scenes.remove(at);
                    sc.active = at.min(sc.scenes.len() - 1);
                    self.selected_source = 0;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                let scene = sc.active_scene_mut();
                changed |= ui
                    .color_edit_button_srgba_unmultiplied(&mut scene.background)
                    .on_hover_text(t("Background", "Fond"))
                    .changed();
                let name = egui::TextEdit::singleline(&mut scene.name)
                    .hint_text(t("Name of the scene", "Nom de la scène"))
                    .desired_width(f32::INFINITY);
                changed |= ui.add(name).changed();
            });
        });

        theme::card(ui, icon::SQUARES_FOUR, "Sources", |ui| {
            let canvas = sc.canvas;
            let scene = sc.active_scene_mut();
            if scene.sources.is_empty() {
                ui.label(
                    RichText::new(t(
                        "This scene is empty: add a source.",
                        "Cette scène est vide : ajoute une source.",
                    ))
                    .color(MUTED),
                );
            }
            // The front one first, as they are seen.
            for i in (0..scene.sources.len()).rev() {
                let src = &mut scene.sources[i];
                ui.horizontal(|ui| {
                    let (eye, hint) = if src.visible {
                        (icon::EYE, t("Hide", "Masquer"))
                    } else {
                        (icon::EYE_SLASH, t("Show", "Afficher"))
                    };
                    if theme::icon_button(ui, true, eye, hint) {
                        src.visible = !src.visible;
                        changed = true;
                    }
                    let mut text = RichText::new(format!("{}  {}", kind_icon(&src.kind), src.name));
                    if !src.visible {
                        text = text.strikethrough();
                    }
                    if row(ui, i == self.selected_source, text).clicked() {
                        self.selected_source = i;
                    }
                });
            }
            ui.horizontal(|ui| {
                let add = format!("{}  {}", icon::PLUS, t("Add", "Ajouter"));
                ui.menu_button(add, |ui| {
                    if let Some(src) = self.new_source_menu(ui, canvas) {
                        scene.sources.push(src);
                        self.selected_source = scene.sources.len() - 1;
                        changed = true;
                    }
                });
                let n = scene.sources.len();
                let i = self.selected_source;
                let forward = t("Bring forward", "Vers l'avant");
                if theme::icon_button(ui, i + 1 < n, icon::ARROW_UP, forward) {
                    scene.sources.swap(i, i + 1);
                    self.selected_source += 1;
                    changed = true;
                }
                let backward = t("Send backward", "Vers l'arrière");
                if theme::icon_button(ui, i > 0 && i < n, icon::ARROW_DOWN, backward) {
                    scene.sources.swap(i, i - 1);
                    self.selected_source -= 1;
                    changed = true;
                }
                let delete = t("Delete the source", "Supprimer la source");
                if theme::icon_button(ui, i < n, icon::TRASH, delete) {
                    scene.sources.remove(i);
                    self.selected_source = i.saturating_sub(1);
                    changed = true;
                }
            });
        });
        if changed {
            sc.revision += 1;
        }
    }

    /// The kinds of sources to add; the one picked.
    fn new_source_menu(&self, ui: &mut egui::Ui, canvas: Canvas) -> Option<Source> {
        let mut picked = None;
        let item = |ui: &mut egui::Ui, icon: &str, label: &str| {
            ui.button(format!("{icon}  {label}")).clicked()
        };
        if item(ui, icon::TEXT_T, t("Text", "Texte")) {
            let mut src = Source::text(t("Text", "Texte"), canvas);
            src.name = t("Text", "Texte").into();
            picked = Some(src);
        }
        if item(ui, icon::IMAGE, "Image…") {
            let path = pick_image().unwrap_or_default();
            picked = Some(Source::new("Image", SourceKind::Image { path }, canvas));
        }
        let captures = [
            CaptureDevice::Screen { region: None },
            CaptureDevice::Window {
                title: String::new(),
            },
            CaptureDevice::Webcam {
                name: self.devices.video.first().cloned().unwrap_or_default(),
            },
            CaptureDevice::TestPattern,
        ];
        for device in captures {
            if item(ui, device_icon(&device), device.label()) {
                let name = device.label();
                picked = Some(Source::new(name, SourceKind::Capture { device }, canvas));
            }
        }
        if item(ui, icon::MICROPHONE, "Audio") {
            let device = self.devices.audio.first().cloned().unwrap_or_default();
            let kind = SourceKind::Audio {
                device,
                volume: 1.0,
            };
            picked = Some(Source::new("Audio", kind, canvas));
        }
        picked
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let scenes = self.scenes.clone();
        {
            let mut sc = write(&scenes);
            let canvas = sc.canvas;
            let selected = self.selected_source;
            let mut changed = false;
            if let Some(src) = sc.active_scene_mut().sources.get_mut(selected) {
                let symbol = kind_icon(&src.kind);
                theme::card(ui, symbol, t("Selected source", "Source choisie"), |ui| {
                    changed = self.source_properties(ui, src, canvas);
                });
            }
            if changed {
                sc.revision += 1;
            }
        }
        theme::card(ui, icon::GEAR, t("Streaming", "Diffusion"), |ui| {
            let idle = self.stream.is_none() && !self.stream_starting;
            ui.add_enabled_ui(idle, |ui| self.output_settings(ui));
        });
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
            egui::ComboBox::from_id_salt("encoder")
                .selected_text(self.config.encoder.label())
                .width(150.0)
                .show_ui(ui, |ui| {
                    for e in [Encoder::Nvenc, Encoder::X264] {
                        save |= ui
                            .selectable_value(&mut self.config.encoder, e, e.label())
                            .changed();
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
        if save {
            self.save_config();
        }
    }

    fn source_properties(&mut self, ui: &mut egui::Ui, src: &mut Source, canvas: Canvas) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let label = ui.label(t("Name", "Nom"));
            let name = ui.text_edit_singleline(&mut src.name);
            changed |= name.labelled_by(label.id).changed();
        });
        match &mut src.kind {
            SourceKind::Text { text, size, color } => {
                let label = ui.label(t("Text", "Texte"));
                let field = ui.text_edit_singleline(text);
                changed |= field.labelled_by(label.id).changed();
                changed |= ui
                    .add(
                        egui::Slider::new(size, 12.0..=canvas.height as f32 * 0.6)
                            .text(t("Size", "Taille")),
                    )
                    .changed();
                ui.horizontal(|ui| {
                    ui.label(t("Color", "Couleur"));
                    changed |= ui.color_edit_button_srgba_unmultiplied(color).changed();
                });
            }
            SourceKind::Image { path } => {
                ui.label(if path.is_empty() {
                    t("No file", "Aucun fichier").to_owned()
                } else {
                    file_name(path)
                })
                .on_hover_text(path.as_str());
                ui.horizontal(|ui| {
                    if ui.button(t("Choose…", "Choisir…")).clicked()
                        && let Some(p) = pick_image()
                    {
                        *path = p;
                        changed = true;
                    }
                    if ui.button(t("Reload", "Recharger")).clicked() {
                        self.media.reload_image(path);
                        changed = true;
                    }
                });
                if let Some(e) = self.media.image_error(path) {
                    ui.colored_label(WARN, e);
                }
            }
            SourceKind::Capture { device } => {
                changed |= self.capture_properties(ui, device);
                if let Some(e) = self.media.capture_error(device) {
                    ui.colored_label(WARN, e);
                    if ui
                        .button(t("Restart the capture", "Relancer la capture"))
                        .clicked()
                    {
                        self.media.restart_capture(device);
                    }
                }
            }
            SourceKind::Audio { device, volume } => {
                changed |= device_combo(ui, t("Input", "Entrée"), device, &self.devices.audio);
                changed |= ui
                    .add(egui::Slider::new(volume, 0.0..=2.0).text("Volume"))
                    .changed();
                ui.small(
                    t("Mixed into the stream when it starts, if it is visible in the active scene.", "Mixée dans le stream à son démarrage, si elle est visible dans la scène active."),
                );
                if ui
                    .small_button(t("Refresh the list", "Actualiser la liste"))
                    .clicked()
                {
                    self.refresh_devices();
                }
                return changed;
            }
        }
        if src.kind.is_raster() {
            let (w, h) = (canvas.width as f32, canvas.height as f32);
            changed |= ui
                .add(egui::Slider::new(&mut src.width, 16.0..=w * 2.0).text(t("Width", "Largeur")))
                .changed();
            changed |= ui
                .add(
                    egui::Slider::new(&mut src.height, 16.0..=h * 2.0).text(t("Height", "Hauteur")),
                )
                .changed();
            if ui.button(t("Full frame", "Plein cadre")).clicked() {
                (src.x, src.y, src.width, src.height) = (w / 2.0, h / 2.0, w, h);
                changed = true;
            }
        }
        changed |= ui
            .add(egui::Slider::new(&mut src.x, 0.0..=canvas.width as f32).text("X"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut src.y, 0.0..=canvas.height as f32).text("Y"))
            .changed();
        ui.small(t(
            "Tip: drag the source in the preview.",
            "Astuce : fais glisser la source dans l'aperçu.",
        ));
        changed
    }

    fn capture_properties(&mut self, ui: &mut egui::Ui, device: &mut CaptureDevice) -> bool {
        let mut changed = false;
        match device {
            CaptureDevice::Screen { region } => {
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
                let label = ui.label(t("Exact window title", "Titre exact de la fenêtre"));
                // Applied when the field is left, so ffmpeg is not restarted at every key.
                let id = ui.make_persistent_id("window-title");
                let mut buf = ui
                    .data_mut(|d| d.get_temp::<String>(id))
                    .unwrap_or_else(|| title.clone());
                let r = ui.text_edit_singleline(&mut buf).labelled_by(label.id);
                if r.lost_focus() && buf != *title {
                    *title = buf.clone();
                    changed = true;
                }
                if r.has_focus() {
                    ui.data_mut(|d| d.insert_temp(id, buf));
                } else {
                    ui.data_mut(|d| d.remove::<String>(id));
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
                    "A moving picture made by ffmpeg, to try things out.",
                    "Une image animée produite par ffmpeg, pour essayer.",
                ));
            }
        }
        changed
    }

    fn login_window(&mut self, ctx: &egui::Context) {
        let mut start = false;
        let mut cancel = false;
        let mut close = false;
        egui::Window::new(t("Twitch login", "Connexion à Twitch"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(380.0);
                if let Auth::WaitingForUser(code) = &self.auth {
                    ui.label(t(
                        "A Twitch page opened in your browser.",
                        "Une page Twitch s'est ouverte dans ton navigateur.",
                    ));
                    ui.label(t(
                        "Check that the code shown is:",
                        "Vérifie que le code affiché est bien :",
                    ));
                    ui.add_space(6.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(&code.user_code)
                                .size(32.0)
                                .monospace()
                                .strong(),
                        );
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t(
                            "Waiting for your approval…",
                            "En attente de ta validation…",
                        ));
                    });
                    ui.horizontal(|ui| {
                        if ui.button(t("Reopen the page", "Rouvrir la page")).clicked() {
                            let _ = open::that(&code.verification_uri);
                        }
                        cancel = ui.button(t("Cancel", "Annuler")).clicked();
                    });
                } else {
                    ui.label(t(
                        "Connect your Twitch account to stream.",
                        "Connecte ton compte Twitch pour pouvoir diffuser.",
                    ));
                    ui.add_space(6.0);
                    let input = &mut self.client_id_input;
                    let mut client_id_field = |ui: &mut egui::Ui| {
                        let label = ui.label(t(
                            "Client ID of your Twitch application:",
                            "Client ID de ton application Twitch :",
                        ));
                        ui.text_edit_singleline(input).labelled_by(label.id);
                        ui.hyperlink_to(
                            t("Twitch developer console", "Console développeur Twitch"),
                            "https://dev.twitch.tv/console/apps",
                        );
                    };
                    if needs_client_id(&self.config.twitch_client_id) {
                        client_id_field(ui);
                    } else {
                        ui.collapsing(
                            t(
                                "Advanced: use another Twitch application",
                                "Avancé : utiliser une autre application Twitch",
                            ),
                            client_id_field,
                        );
                    }
                    ui.add_space(6.0);
                    let ok = !self.client_id_input.trim().is_empty();
                    ui.horizontal(|ui| {
                        let login = t("Log in with Twitch", "Se connecter avec Twitch");
                        let login = egui::Button::new(login).fill(theme::ACCENT);
                        start = ui.add_enabled(ok, login).clicked();
                        close = ui.button(t("Later", "Plus tard")).clicked();
                    });
                    if let Some(e) = &self.auth_error {
                        ui.colored_label(WARN, e);
                    }
                }
            });
        if start {
            self.start_login();
        }
        if close {
            self.show_login = false;
        }
        if cancel {
            self.cancel_login();
        }
    }

    fn log_panel(&self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| match &self.stream {
                Some(s) => {
                    for l in lock(&s.stats.log).iter() {
                        ui.monospace(l);
                    }
                }
                None => {
                    ui.weak(t("No stream running.", "Aucun flux en cours."));
                }
            });
    }
}
