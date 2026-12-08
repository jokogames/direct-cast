//! Main window.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use eframe::egui;

use crate::config::{Config, Encoder};
use crate::scene::{HEIGHT, Renderer, SceneCollection, SourceKind, WIDTH};
use crate::stream::{self, Stream, StreamSettings};
use crate::sync::{lock, read, write};
use crate::twitch::{self, Account, DeviceCode, Tokens};

const WARN: egui::Color32 = egui::Color32::from_rgb(235, 120, 52);
const LIVE: egui::Color32 = egui::Color32::from_rgb(235, 64, 52);

/// Login messages carry the attempt number so a cancelled attempt cannot sign in later.
enum Msg {
    SessionRestored(Tokens, Account),
    SessionMissing,
    DeviceCode(u64, DeviceCode),
    LoggedIn(u64, Tokens, Account),
    LoginFailed(u64, String),
    StreamReady { tokens: Tokens, url: String },
    StreamFailed(String),
}

enum Auth {
    Checking,
    LoggedOut,
    WaitingForUser(DeviceCode),
    LoggedIn { tokens: Tokens, account: Account },
}

pub struct DirectCastApp {
    config: Config,
    client_id_input: String,
    auth: Auth,
    auth_error: Option<String>,
    login_attempt: u64,
    scenes: Arc<RwLock<SceneCollection>>,
    renderer: Option<Renderer>,
    preview_buf: Vec<u8>,
    preview_rev: u64,
    preview_tex: Option<egui::TextureHandle>,
    selected_source: usize,
    stream: Option<Stream>,
    stream_starting: bool,
    stream_error: Option<String>,
    stream_notice: Option<String>,
    show_log: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,
}

/// A built-in or saved Client ID makes the field an advanced option.
fn needs_client_id(known: &str) -> bool {
    known.trim().is_empty()
}

/// Largest 16:9 size fitting in `avail`.
fn fit_canvas(avail: egui::Vec2) -> egui::Vec2 {
    let ratio = WIDTH as f32 / HEIGHT as f32;
    if avail.y <= 0.0 || avail.x <= 0.0 {
        egui::Vec2::ZERO
    } else if avail.x / avail.y > ratio {
        egui::vec2(avail.y * ratio, avail.y)
    } else {
        egui::vec2(avail.x, avail.x / ratio)
    }
}

impl DirectCastApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (tx, rx) = channel();
        let config = Config::load();
        let renderer = Renderer::new();
        let mut app = Self {
            client_id_input: config.twitch_client_id.clone(),
            config,
            auth: Auth::Checking,
            auth_error: None,
            login_attempt: 0,
            scenes: Arc::new(RwLock::new(SceneCollection::with_test_scene())),
            preview_buf: Vec::new(),
            preview_rev: 0,
            preview_tex: None,
            selected_source: 0,
            stream: None,
            stream_starting: false,
            stream_error: renderer.as_ref().err().map(|e| e.to_string()),
            stream_notice: None,
            renderer: renderer.ok(),
            show_log: false,
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
        };
        app.restore_session();
        app
    }

    fn sender(&self) -> impl Fn(Msg) + Send + 'static {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        move |m| {
            let _ = tx.send(m);
            ctx.request_repaint();
        }
    }

    fn spawn(&self, job: impl FnOnce() -> Msg + Send + 'static) {
        let send = self.sender();
        std::thread::spawn(move || send(job()));
    }

    fn restore_session(&mut self) {
        let client_id = self.config.twitch_client_id.clone();
        if client_id.is_empty() {
            self.auth = Auth::LoggedOut;
            return;
        }
        self.auth = Auth::Checking;
        self.spawn(move || match twitch::load_tokens() {
            None => Msg::SessionMissing,
            Some(t) => match twitch::ensure_valid(&client_id, t) {
                Ok((t, a)) => Msg::SessionRestored(t, a),
                Err(_) => Msg::SessionMissing,
            },
        });
    }

    fn start_login(&mut self) {
        let client_id = self.client_id_input.trim().to_owned();
        if client_id != self.config.twitch_client_id {
            self.config.twitch_client_id = client_id.clone();
            if let Err(e) = self.config.save() {
                self.auth_error = Some(format!("{e:#}"));
            }
        }
        self.auth_error = None;
        self.auth = Auth::Checking;
        self.login_attempt += 1;
        let attempt = self.login_attempt;
        let send = self.sender();
        std::thread::spawn(move || {
            let code = match twitch::start_device_flow(&client_id) {
                Ok(c) => c,
                Err(e) => return send(Msg::LoginFailed(attempt, format!("{e:#}"))),
            };
            let _ = open::that(&code.verification_uri);
            send(Msg::DeviceCode(attempt, code.clone()));
            let res = twitch::poll_device_flow(&client_id, &code)
                .and_then(|t| twitch::ensure_valid(&client_id, t));
            send(match res {
                Ok((t, a)) => Msg::LoggedIn(attempt, t, a),
                Err(e) => Msg::LoginFailed(attempt, format!("{e:#}")),
            });
        });
    }

    fn cancel_login(&mut self) {
        self.login_attempt += 1;
        self.auth = Auth::LoggedOut;
    }

    fn logout(&mut self) {
        self.stop_stream();
        twitch::clear_tokens();
        self.auth = Auth::LoggedOut;
    }

    fn start_stream(&mut self) {
        let Auth::LoggedIn { tokens, .. } = &self.auth else {
            return;
        };
        if self.renderer.is_none() {
            self.stream_error = Some("aucune police système trouvée".into());
            return;
        }
        self.stream_error = None;
        self.stream_notice = None;
        self.stream_starting = true;
        let client_id = self.config.twitch_client_id.clone();
        let tokens = tokens.clone();
        self.spawn(move || {
            let res = twitch::ensure_valid(&client_id, tokens).and_then(|(t, a)| {
                let key = twitch::fetch_stream_key(&client_id, &t, &a)?;
                Ok((t, twitch::ingest_url(&key)))
            });
            match res {
                Ok((tokens, url)) => Msg::StreamReady { tokens, url },
                Err(e) => Msg::StreamFailed(format!("{e:#}")),
            }
        });
    }

    fn launch_pipeline(&mut self, url: String) {
        self.stream_starting = false;
        let Some(ffmpeg) = stream::find_ffmpeg(&self.config.ffmpeg_path) else {
            self.stream_error = Some(
                "ffmpeg introuvable. Installe-le (winget install Gyan.FFmpeg) puis relance Direct Cast."
                    .into(),
            );
            return;
        };
        let (encoder, fell_back) =
            stream::resolve_encoder(self.config.encoder, || stream::nvenc_works(&ffmpeg));
        self.stream_notice = fell_back.then(|| {
            "NVENC indisponible (pilote NVIDIA trop ancien pour ce ffmpeg) : diffusion en x264."
                .into()
        });
        let settings = StreamSettings {
            ffmpeg,
            encoder,
            bitrate_kbps: self.config.video_bitrate_kbps,
            url,
        };
        match Stream::start(settings, self.scenes.clone()) {
            Ok(s) => self.stream = Some(s),
            Err(e) => self.stream_error = Some(format!("{e:#}")),
        }
    }

    fn stop_stream(&mut self) {
        if let Some(mut s) = self.stream.take() {
            s.stop();
        }
        self.stream_starting = false;
    }

    fn save_config(&mut self) {
        if let Err(e) = self.config.save() {
            self.stream_error = Some(format!("{e:#}"));
        }
    }

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::SessionRestored(tokens, account) => {
                    self.auth = Auth::LoggedIn { tokens, account };
                }
                Msg::SessionMissing => self.auth = Auth::LoggedOut,
                Msg::DeviceCode(n, c) if n == self.login_attempt => {
                    self.auth = Auth::WaitingForUser(c);
                }
                Msg::LoggedIn(n, tokens, account) if n == self.login_attempt => {
                    twitch::store_tokens(&tokens);
                    self.auth = Auth::LoggedIn { tokens, account };
                }
                Msg::LoginFailed(n, e) if n == self.login_attempt => {
                    self.auth = Auth::LoggedOut;
                    self.auth_error = Some(e);
                }
                Msg::DeviceCode(..) | Msg::LoggedIn(..) | Msg::LoginFailed(..) => {}
                Msg::StreamReady { tokens, url } => {
                    if let Auth::LoggedIn { tokens: t, .. } = &mut self.auth {
                        *t = tokens;
                    }
                    if self.stream_starting {
                        self.launch_pipeline(url);
                    }
                }
                Msg::StreamFailed(e) => {
                    self.stream_starting = false;
                    self.stream_error = Some(e);
                }
            }
        }
        let ended = self
            .stream
            .as_ref()
            .filter(|s| s.stats.stopped.load(Ordering::Relaxed))
            .map(|s| lock(&s.stats.error).clone());
        if let Some(err) = ended {
            self.stream_error = Some(err.unwrap_or_else(|| "le flux s'est arrêté".into()));
            self.show_log = true;
            self.stop_stream();
        }
    }

    fn update_preview(&mut self, ctx: &egui::Context) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        let sc = read(&self.scenes);
        if sc.revision == self.preview_rev && self.preview_tex.is_some() {
            return;
        }
        renderer.render(sc.active_scene(), &mut self.preview_buf);
        self.preview_rev = sc.revision;
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [WIDTH as usize, HEIGHT as usize],
            &self.preview_buf,
        );
        match &mut self.preview_tex {
            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
            None => {
                self.preview_tex =
                    Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR))
            }
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let mut logout = false;
        ui.horizontal(|ui| {
            ui.heading("Direct Cast");
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| match &self.auth {
                    Auth::LoggedIn { account, .. } => {
                        logout = ui.button("Se déconnecter").clicked();
                        ui.label(format!("Connecté : {}", account.login));
                    }
                    Auth::Checking => {
                        ui.spinner();
                    }
                    _ => {
                        ui.label("Non connecté");
                    }
                },
            );
        });
        if logout {
            self.logout();
        }
    }

    fn scenes_panel(&mut self, ui: &mut egui::Ui) {
        let mut sc = write(&self.scenes);
        let mut changed = false;
        ui.heading("Scènes");
        let active = sc.active;
        for i in 0..sc.scenes.len() {
            if ui
                .selectable_label(i == active, &sc.scenes[i].name)
                .clicked()
                && i != active
            {
                sc.active = i;
                self.selected_source = 0;
                changed = true;
            }
        }
        ui.separator();
        ui.heading("Sources");
        let active = sc.active;
        let scene = &mut sc.scenes[active];
        for (i, src) in scene.sources.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut src.visible, "").changed();
                if ui
                    .selectable_label(i == self.selected_source, &src.name)
                    .clicked()
                {
                    self.selected_source = i;
                }
            });
        }
        if let Some(src) = scene.sources.get_mut(self.selected_source) {
            ui.separator();
            ui.label(egui::RichText::new(format!("Propriétés : {}", src.name)).strong());
            match &mut src.kind {
                SourceKind::Text { text, size, color } => {
                    ui.label("Texte");
                    changed |= ui.text_edit_singleline(text).changed();
                    changed |= ui
                        .add(egui::Slider::new(size, 12.0..=400.0).text("Taille"))
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label("Couleur");
                        changed |= ui.color_edit_button_srgba_unmultiplied(color).changed();
                    });
                }
            }
            changed |= ui
                .add(egui::Slider::new(&mut src.x, 0.0..=WIDTH as f32).text("X"))
                .changed();
            changed |= ui
                .add(egui::Slider::new(&mut src.y, 0.0..=HEIGHT as f32).text("Y"))
                .changed();
        }
        if changed {
            sc.revision += 1;
        }
    }

    fn controls_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Diffusion");
        let live = self.stream.is_some();
        let logged = matches!(self.auth, Auth::LoggedIn { .. });
        let mut save = false;

        ui.add_enabled_ui(!live && !self.stream_starting, |ui| {
            egui::ComboBox::from_label("Encodeur")
                .selected_text(self.config.encoder.label())
                .show_ui(ui, |ui| {
                    for e in [Encoder::Nvenc, Encoder::X264] {
                        save |= ui
                            .selectable_value(&mut self.config.encoder, e, e.label())
                            .changed();
                    }
                });
            save |= ui
                .add(
                    egui::Slider::new(&mut self.config.video_bitrate_kbps, 1000..=6000)
                        .text("Débit vidéo (kb/s)"),
                )
                .drag_stopped();
        });
        if save {
            self.save_config();
        }
        ui.add_space(8.0);

        let wide = egui::vec2(ui.available_width(), 36.0);
        if live {
            if ui
                .add(egui::Button::new("Arrêter le stream").min_size(wide))
                .clicked()
            {
                self.stop_stream();
            }
        } else if self.stream_starting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Récupération de la clé de stream…");
            });
        } else {
            let btn = egui::Button::new("Démarrer le stream").min_size(wide);
            if ui.add_enabled(logged, btn).clicked() {
                self.start_stream();
            }
            if !logged {
                ui.small("Connecte-toi à Twitch pour diffuser.");
            }
        }

        if let Some(s) = &self.stream {
            let secs = s.started.elapsed().as_secs();
            let frames = s.stats.frames.load(Ordering::Relaxed);
            ui.colored_label(LIVE, "● EN DIRECT");
            ui.label(format!(
                "Durée : {:02}:{:02}:{:02}",
                secs / 3600,
                secs / 60 % 60,
                secs % 60
            ));
            ui.label(format!("Images envoyées : {frames}"));
        }
        if let Some(n) = &self.stream_notice {
            ui.small(n);
        }
        if let Some(e) = &self.stream_error {
            ui.colored_label(WARN, e);
        }
        if let Auth::LoggedIn { account, .. } = &self.auth {
            ui.add_space(8.0);
            if ui.button("Voir ma chaîne sur Twitch").clicked() {
                let _ = open::that(format!("https://www.twitch.tv/{}", account.login));
            }
        }
        ui.add_space(8.0);
        ui.checkbox(&mut self.show_log, "Journal ffmpeg");
    }

    fn login_window(&mut self, ctx: &egui::Context) {
        let mut start = false;
        let mut cancel = false;
        egui::Window::new("Connexion à Twitch")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(380.0);
                if let Auth::WaitingForUser(code) = &self.auth {
                    ui.label("Une page Twitch s'est ouverte dans ton navigateur.");
                    ui.label("Vérifie que le code affiché est bien :");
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
                        ui.label("En attente de ta validation…");
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Rouvrir la page").clicked() {
                            let _ = open::that(&code.verification_uri);
                        }
                        cancel = ui.button("Annuler").clicked();
                    });
                } else {
                    ui.label("Connecte ton compte Twitch pour pouvoir diffuser.");
                    ui.add_space(6.0);
                    let input = &mut self.client_id_input;
                    let mut client_id_field = |ui: &mut egui::Ui| {
                        ui.label("Client ID de ton application Twitch :");
                        ui.text_edit_singleline(input);
                        ui.hyperlink_to(
                            "Console développeur Twitch",
                            "https://dev.twitch.tv/console/apps",
                        );
                    };
                    if needs_client_id(&self.config.twitch_client_id) {
                        client_id_field(ui);
                    } else {
                        ui.collapsing(
                            "Avancé : utiliser une autre application Twitch",
                            client_id_field,
                        );
                    }
                    ui.add_space(6.0);
                    let ok = !self.client_id_input.trim().is_empty();
                    start = ui
                        .add_enabled(ok, egui::Button::new("Se connecter avec Twitch"))
                        .clicked();
                    if let Some(e) = &self.auth_error {
                        ui.colored_label(WARN, e);
                    }
                }
            });
        if start {
            self.start_login();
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
                    ui.weak("Aucun flux en cours.");
                }
            });
    }
}

impl eframe::App for DirectCastApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_messages();
        self.update_preview(&ctx);

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        egui::Panel::left("scenes")
            .default_size(240.0)
            .show(ui, |ui| self.scenes_panel(ui));
        egui::Panel::right("controls")
            .default_size(260.0)
            .show(ui, |ui| self.controls_panel(ui));
        if self.show_log {
            egui::Panel::bottom("log")
                .default_size(140.0)
                .resizable(true)
                .show(ui, |ui| self.log_panel(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(tex) = &self.preview_tex {
                let size = fit_canvas(ui.available_size());
                ui.centered_and_justified(|ui| {
                    ui.add(egui::Image::new((tex.id(), size)).fit_to_exact_size(size));
                });
            }
        });

        if !matches!(self.auth, Auth::LoggedIn { .. } | Auth::Checking) {
            self.login_window(&ctx);
        }
        if self.stream.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

impl Drop for DirectCastApp {
    fn drop(&mut self) {
        self.stop_stream();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_canvas_limits_by_height_on_wide_area() {
        let s = fit_canvas(egui::vec2(2000.0, 720.0));
        assert_eq!(s, egui::vec2(1280.0, 720.0));
    }

    #[test]
    fn fit_canvas_limits_by_width_on_tall_area() {
        let s = fit_canvas(egui::vec2(640.0, 2000.0));
        assert_eq!(s, egui::vec2(640.0, 360.0));
    }

    #[test]
    fn client_id_field_only_needed_when_unknown() {
        assert!(needs_client_id(""));
        assert!(needs_client_id("   "));
        assert!(!needs_client_id("abc123"));
    }

    #[test]
    fn fit_canvas_handles_empty_area() {
        assert_eq!(fit_canvas(egui::vec2(0.0, 300.0)), egui::Vec2::ZERO);
        assert_eq!(fit_canvas(egui::vec2(300.0, -1.0)), egui::Vec2::ZERO);
    }
}
