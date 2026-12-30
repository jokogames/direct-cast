//! What is on screen: the bars, the side panels and the login window. The state and what the
//! buttons start live in the parent module.

use std::sync::atomic::Ordering;

use eframe::egui;
use egui::{Align, CornerRadius, Layout, Margin, RichText};
use egui_phosphor::regular as icon;

use super::properties::encoder_label;
use super::{Auth, DirectCastApp, Tab, needs_client_id, pick_image};
use crate::audio::{self, DESKTOP};
use crate::lang::t;
use crate::scene::{Canvas, CaptureDevice, Scene, Source, SourceKind};
use crate::sync::{lock, write};
use crate::theme::{self, LIVE, MUTED, TEXT, WARN};

pub(super) fn kind_icon(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::Text { .. } => icon::TEXT_T,
        SourceKind::Image { .. } => icon::IMAGE,
        SourceKind::Capture { device } => device_icon(device),
        SourceKind::Audio { device, .. } if audio::is_played(device) => icon::SPEAKER_HIGH,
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

/// The title of a list, with how many rows it has.
fn count(title: &str, n: usize) -> String {
    format!("{title} ({n})")
}

fn clock(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

impl DirectCastApp {
    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top")
            .frame(theme::bar(theme::PANEL))
            .show(ui, |ui| self.top_bar(ui));
        if matches!(self.auth, Auth::LoggedIn(_)) {
            egui::Panel::top("infos")
                .frame(theme::bar(theme::CARD))
                .show(ui, |ui| self.infos_bar(ui));
        }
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
                self.tabs(ui);
                let area = egui::ScrollArea::vertical();
                match self.tab() {
                    Tab::Chat => self.chat_panel(ui),
                    Tab::Sound => {
                        area.id_salt("sound").show(ui, |ui| self.sound_panel(ui));
                    }
                    Tab::Settings => {
                        area.show(ui, |ui| self.settings_panel(ui));
                    }
                }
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

        self.infos_window(&ui.ctx().clone());
        self.shortcuts_window(&ui.ctx().clone());
        if matches!(self.auth, Auth::LoggedIn(_)) {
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
                    Auth::LoggedIn(session) => {
                        let account = &session.account;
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
                if ui.add(theme::main_button(start, theme::accent())).clicked() {
                    if matches!(self.auth, Auth::LoggedIn(_)) {
                        self.ask_to_start();
                    } else {
                        self.show_login = true;
                    }
                }
            }
            self.record_button(ui);
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let log = t("Technical log", "Journal technique");
                if theme::icon_button(ui, true, icon::TERMINAL_WINDOW, log) {
                    self.show_log = !self.show_log;
                }
                self.history_buttons(ui);
                self.microphone_buttons(ui);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.status(ui);
                });
            });
        });
    }

    /// Opens the tab where a source is set, unless the chat is being read.
    fn show_source_tab(&mut self, kind: &SourceKind) {
        if self.tab() != Tab::Chat {
            self.show_tab(match kind {
                SourceKind::Audio { .. } => Tab::Sound,
                _ => Tab::Settings,
            });
        }
    }

    /// The microphones: cut or not, and the way to their settings.
    fn microphone_buttons(&mut self, ui: &mut egui::Ui) {
        let settings = t("Mic settings", "Réglages micro");
        let button = egui::Button::new(format!("{}  {settings}", icon::FADERS));
        if ui.add(button.min_size(egui::vec2(0.0, 28.0))).clicked() {
            self.show_tab(Tab::Sound);
        }
        self.mute_button(ui);
    }

    /// Cuts every microphone, or gives them back.
    fn mute_button(&mut self, ui: &mut egui::Ui) {
        let muted = self.audio.is_muted();
        let clicked = if muted {
            let label = t("Microphones off", "Micros coupés");
            let label = format!("{}  {label}", icon::MICROPHONE_SLASH);
            let button = egui::Button::new(RichText::new(label).color(TEXT)).fill(LIVE);
            ui.add(button.min_size(egui::vec2(0.0, 28.0))).clicked()
        } else {
            let mute = t("Cut the microphones", "Couper les micros");
            theme::icon_button(ui, true, icon::MICROPHONE, mute)
        };
        if clicked {
            self.audio.mute(!muted);
        }
    }

    fn record_button(&mut self, ui: &mut egui::Ui) {
        let since = self.recording.as_ref().map(|(r, _)| r.started.elapsed());
        let (label, hint) = match since {
            Some(time) => (
                format!("{}  {}", icon::STOP, clock(time.as_secs())),
                t("Stop recording", "Arrêter l'enregistrement"),
            ),
            None => (
                format!("{}  {}", icon::RECORD, t("Record", "Enregistrer")),
                t(
                    "Records to a file, streaming or not",
                    "Enregistre dans un fichier, en stream ou non",
                ),
            ),
        };
        let mut button =
            egui::Button::new(RichText::new(label).size(15.0)).min_size(egui::vec2(120.0, 42.0));
        if since.is_some() {
            button = button.stroke(egui::Stroke::new(2.0, LIVE));
        }
        if ui.add(button).on_hover_text(hint).clicked() {
            match since {
                Some(_) => self.stop_recording(),
                None => self.start_recording(),
            }
        }
        if let Some(path) = &self.recorded {
            let hint = t("Open the recordings", "Ouvrir les enregistrements");
            if theme::icon_button(ui, true, icon::FOLDER_OPEN, hint)
                && let Some(folder) = path.parent()
            {
                let _ = open::that(folder);
            }
        }
    }

    fn status(&self, ui: &mut egui::Ui) {
        if let Some(s) = &self.stream {
            let secs = s.started.elapsed().as_secs();
            let frames = s.stats.frames.load(Ordering::Relaxed);
            egui::Frame::new()
                .fill(LIVE)
                .corner_radius(CornerRadius::same(2))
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
                    "{} kb/s  ·  {} {}  ·  {}",
                    self.config.video_bitrate_kbps,
                    frames.checked_div(secs).unwrap_or(0),
                    t("fps", "i/s"),
                    encoder_label(&lock(&s.stats.encoder)),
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
            let ready = if matches!(self.auth, Auth::LoggedIn(_)) {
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
        theme::card(
            ui,
            icon::STACK,
            &count(t("Scenes", "Scènes"), sc.scenes.len()),
            |ui| {
                let active = sc.active;
                let clicked = theme::list(ui, |ui| {
                    let mut clicked = None;
                    for (i, scene) in sc.scenes.iter().enumerate() {
                        let row = theme::Row {
                            index: i,
                            selected: i == active,
                            icon: icon::FILM_SLATE,
                            name: &scene.name,
                            dim: false,
                            actions: &[],
                            level: None,
                        };
                        let row = ui.push_id(i, |ui| theme::row(ui, row)).inner;
                        clicked = row.map(|_| i).or(clicked);
                    }
                    clicked
                });
                if clicked.is_some_and(|i| sc.go_to(i)) {
                    self.selected_source = 0;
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
                        copy.hotkey = None;
                        copy.name = sc.fresh_name(&format!("{} {}", copy.name, t("copy", "copie")));
                        let at = sc.active + 1;
                        sc.scenes.insert(at, copy);
                        sc.active = at;
                        changed = true;
                    }
                    let (at, last) = (sc.active, sc.scenes.len() - 1);
                    let up = t("Move up", "Monter");
                    if theme::icon_button(ui, at > 0, icon::ARROW_UP, up) {
                        sc.scenes.swap(at, at - 1);
                        sc.active -= 1;
                        changed = true;
                    }
                    let down = t("Move down", "Descendre");
                    if theme::icon_button(ui, at < last, icon::ARROW_DOWN, down) {
                        sc.scenes.swap(at, at + 1);
                        sc.active += 1;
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
            },
        );

        theme::card(
            ui,
            icon::LIST_BULLETS,
            &count("Sources", sc.active_scene().sources.len()),
            |ui| {
                let canvas = sc.canvas;
                let scene = sc.active_scene_mut();
                theme::list(ui, |ui| {
                    if scene.sources.is_empty() {
                        let empty = t(
                            "This scene is empty: add a source.",
                            "Cette scène est vide : ajoute une source.",
                        );
                        theme::empty_list(ui, empty);
                    }
                    // The front one first, as they are seen.
                    let n = scene.sources.len();
                    for (i, src) in scene.sources.iter_mut().enumerate().rev() {
                        let sound = match &src.kind {
                            SourceKind::Audio { device, .. } => Some(device),
                            _ => None,
                        };
                        let shown = match (sound.is_some(), src.visible) {
                            (false, true) => (icon::EYE, t("Hide", "Masquer")),
                            (false, false) => (icon::EYE_SLASH, t("Show", "Afficher")),
                            (true, true) => (icon::SPEAKER_HIGH, t("Mute", "Couper")),
                            (true, false) => (icon::SPEAKER_SLASH, t("Unmute", "Rétablir")),
                        };

                        let lock = if src.locked {
                            (icon::LOCK_SIMPLE, t("Unlock", "Déverrouiller"))
                        } else {
                            (icon::LOCK_SIMPLE_OPEN, t("Lock", "Verrouiller"))
                        };
                        let row = theme::Row {
                            index: n - 1 - i,
                            selected: i == self.selected_source,
                            icon: kind_icon(&src.kind),
                            name: &src.name,
                            dim: !src.visible,
                            actions: &[lock, shown],
                            level: sound.map(|d| {
                                if src.visible {
                                    self.audio.heard_level(d)
                                } else {
                                    0.0
                                }
                            }),
                        };
                        match ui.push_id(i, |ui| theme::row(ui, row)).inner {
                            Some(theme::RowClick::Row) => {
                                self.selected_source = i;
                                self.show_source_tab(&src.kind);
                            }
                            Some(theme::RowClick::Action(0)) => {
                                src.locked = !src.locked;
                                changed = true;
                            }
                            Some(theme::RowClick::Action(_)) => {
                                src.visible = !src.visible;
                                changed = true;
                            }
                            None => {}
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let add = format!("{}  {}", icon::PLUS, t("Add", "Ajouter"));
                    ui.menu_button(add, |ui| {
                        if let Some(src) = self.new_source_menu(ui, canvas) {
                            self.show_source_tab(&src.kind);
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
            },
        );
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
            CaptureDevice::Screen {
                region: None,
                monitor: String::new(),
            },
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
        let mic = self.devices.audio.first().cloned().unwrap_or_default();
        for (symbol, name, device) in [
            (
                icon::SPEAKER_HIGH,
                t("PC sound", "Son du PC"),
                DESKTOP.to_owned(),
            ),
            (icon::MICROPHONE, t("Microphone", "Micro"), mic),
        ] {
            if item(ui, symbol, name) {
                let kind = SourceKind::Audio {
                    device,
                    volume: 1.0,
                };
                picked = Some(Source::new(name, kind, canvas));
            }
        }
        picked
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
                        let login = egui::Button::new(login).fill(theme::accent());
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
