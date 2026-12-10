//! Main window.

use crate::lang::t;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::config::{self, Config, Encoder, FPS_CHOICES};
use crate::media::{self, Devices, Media};
use crate::scene::{
    Canvas, CaptureDevice, Renderer, Scene, SceneCollection, Source, SourceKind, fit_in_box,
};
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
    Devices(Devices),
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
    media: Arc<Media>,
    ffmpeg: Option<PathBuf>,
    devices: Devices,
    /// Revision last written to disk, and when the scenes last changed.
    saved_rev: u64,
    seen_rev: u64,
    changed_at: Instant,
    renderer: Option<Renderer>,
    preview_buf: Vec<u8>,
    preview_rev: u64,
    preview_frame: u64,
    preview_at: Instant,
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

/// The preview is redrawn at most this often while captures run.
const PREVIEW_PERIOD: Duration = Duration::from_millis(33);

fn kind_label(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::Text { .. } => t("text", "texte"),
        SourceKind::Image { .. } => "image",
        SourceKind::Capture { device } => match device {
            CaptureDevice::Screen { .. } => t("screen", "écran"),
            CaptureDevice::Window { .. } => t("window", "fenêtre"),
            CaptureDevice::Webcam { .. } => "webcam",
            CaptureDevice::TestPattern => t("test pattern", "mire"),
        },
        SourceKind::Audio { .. } => "audio",
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

fn pick_image() -> Option<String> {
    rfd::FileDialog::new()
        .add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"])
        .pick_file()
        .map(|p| p.display().to_string())
}

/// A choice among `options`, keeping a current value that is not (or no longer) listed.
fn device_combo(ui: &mut egui::Ui, label: &str, value: &mut String, options: &[String]) -> bool {
    let mut changed = false;
    let shown = if value.is_empty() {
        t("(none)", "(aucun)").to_owned()
    } else {
        value.clone()
    };
    egui::ComboBox::from_label(label)
        .selected_text(shown)
        .width(200.0)
        .show_ui(ui, |ui| {
            for o in options {
                changed |= ui.selectable_value(value, o.clone(), o).changed();
            }
            if options.is_empty() {
                ui.weak(t("No device found", "Aucun périphérique trouvé"));
            }
        });
    changed
}

/// The rectangle a source covers on the canvas, for picking and outlining it in the preview.
fn source_bounds(src: &Source, frame_size: Option<(u32, u32)>) -> Option<[f32; 4]> {
    match &src.kind {
        SourceKind::Audio { .. } => None,
        SourceKind::Text { text, size, .. } => {
            let w = (text.chars().count().max(1) as f32) * size * 0.55;
            Some([src.x - w / 2.0, src.y - size / 2.0, w, *size])
        }
        _ => Some(match frame_size {
            Some((fw, fh)) => fit_in_box(fw, fh, src.x, src.y, src.width, src.height),
            None => [
                src.x - src.width / 2.0,
                src.y - src.height / 2.0,
                src.width,
                src.height,
            ],
        }),
    }
}

/// Largest size of the canvas's proportions fitting in `avail`.
fn fit_canvas(avail: egui::Vec2, canvas: Canvas) -> egui::Vec2 {
    let ratio = canvas.width as f32 / canvas.height as f32;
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
            scenes: Arc::new(RwLock::new(config::load_scenes())),
            media: Arc::default(),
            ffmpeg: None,
            devices: Devices::default(),
            saved_rev: 1,
            seen_rev: 1,
            changed_at: Instant::now(),
            preview_buf: Vec::new(),
            preview_rev: 0,
            preview_frame: 0,
            preview_at: Instant::now(),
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
        app.ffmpeg = stream::find_ffmpeg(&app.config.ffmpeg_path);
        app.refresh_devices();
        app.restore_session();
        app
    }

    fn refresh_devices(&mut self) {
        if let Some(ffmpeg) = self.ffmpeg.clone() {
            self.spawn(move || Msg::Devices(media::list_devices(&ffmpeg)));
        }
    }

    /// Writes the scenes a second after the last change, not at every keystroke.
    fn save_scenes_when_idle(&mut self, force: bool) {
        let sc = read(&self.scenes);
        if sc.revision == self.saved_rev {
            return;
        }
        if self.seen_rev != sc.revision {
            self.seen_rev = sc.revision;
            self.changed_at = Instant::now();
        }
        if force || self.changed_at.elapsed() > Duration::from_secs(1) {
            let res = config::save_scenes(&sc);
            self.saved_rev = sc.revision;
            drop(sc);
            if let Err(e) = res {
                self.stream_error = Some(format!("{e:#}"));
            }
        }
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
            self.stream_error =
                Some(t("no system font found", "aucune police système trouvée").into());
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
        if self.ffmpeg.is_none() {
            self.ffmpeg = stream::find_ffmpeg(&self.config.ffmpeg_path);
            self.refresh_devices();
        }
        let Some(ffmpeg) = self.ffmpeg.clone() else {
            self.stream_error = Some(
                t("ffmpeg not found. Install it (winget install Gyan.FFmpeg), then restart Direct Cast.", "ffmpeg introuvable. Installe-le (winget install Gyan.FFmpeg) puis relance Direct Cast.")
                    .into(),
            );
            return;
        };
        let (encoder, fell_back) =
            stream::resolve_encoder(self.config.encoder, || stream::nvenc_works(&ffmpeg));
        self.stream_notice = fell_back.then(|| {
            t("NVENC unavailable (NVIDIA driver too old for this ffmpeg): streaming with x264.", "NVENC indisponible (pilote NVIDIA trop ancien pour ce ffmpeg) : diffusion en x264.")
                .into()
        });
        let (canvas, audio) = {
            let sc = read(&self.scenes);
            (sc.canvas, sc.active_scene().audio_inputs())
        };
        let settings = StreamSettings {
            ffmpeg,
            encoder,
            bitrate_kbps: self.config.video_bitrate_kbps,
            canvas,
            fps: self.config.fps,
            audio,
            url,
        };
        match Stream::start(settings, self.scenes.clone(), self.media.clone()) {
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
                Msg::Devices(d) => self.devices = d,
            }
        }
        let ended = self
            .stream
            .as_ref()
            .filter(|s| s.stats.stopped.load(Ordering::Relaxed))
            .map(|s| lock(&s.stats.error).clone());
        if let Some(err) = ended {
            self.stream_error =
                Some(err.unwrap_or_else(|| t("the stream stopped", "le flux s'est arrêté").into()));
            self.show_log = true;
            self.stop_stream();
        }
    }

    fn update_preview(&mut self, ctx: &egui::Context) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        let (canvas, rev, live) = {
            let sc = read(&self.scenes);
            (sc.canvas, sc.revision, sc.active_scene().is_live())
        };
        let size = [canvas.width as usize, canvas.height as usize];
        // While streaming, show what is sent rather than composing it a second time.
        let sent = self
            .stream
            .as_ref()
            .and_then(|s| lock(&s.stats.last_frame).clone())
            .filter(|(_, f)| f.len() == canvas.bytes());
        let img = if let Some((n, frame)) = sent {
            if n == self.preview_frame && self.preview_tex.is_some() {
                return;
            }
            self.preview_frame = n;
            egui::ColorImage::from_rgba_unmultiplied(size, &frame)
        } else {
            let stale = rev != self.preview_rev || self.preview_tex.is_none();
            if !stale && !(live && self.preview_at.elapsed() >= PREVIEW_PERIOD) {
                return;
            }
            let sc = read(&self.scenes);
            renderer.render(
                sc.active_scene(),
                canvas,
                self.media.as_ref(),
                &mut self.preview_buf,
            );
            egui::ColorImage::from_rgba_unmultiplied(size, &self.preview_buf)
        };
        self.preview_rev = rev;
        self.preview_at = Instant::now();
        match &mut self.preview_tex {
            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
            None => {
                self.preview_tex =
                    Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR))
            }
        }
    }

    /// The preview, where a click picks a source and a drag moves it.
    fn preview(&mut self, ui: &mut egui::Ui) {
        let Some(tex) = &self.preview_tex else {
            return;
        };
        let mut sc = write(&self.scenes);
        let canvas = sc.canvas;
        let size = fit_canvas(ui.available_size(), canvas);
        let rect = egui::Rect::from_center_size(ui.available_rect_before_wrap().center(), size);
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        ui.painter().image(
            tex.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        let scale = rect.width() / canvas.width as f32;
        let to_canvas = |p: egui::Pos2| ((p - rect.min) / scale).to_pos2();
        let media = self.media.clone();
        let frame_size = |src: &Source| match &src.kind {
            SourceKind::Image { path } => media.image_error(path).is_none().then(|| {
                crate::scene::FrameSource::image(media.as_ref(), path).map(|f| (f.width, f.height))
            })?,
            SourceKind::Capture { .. } => Some((canvas.width, canvas.height)),
            _ => None,
        };

        if (response.clicked() || response.drag_started())
            && let Some(p) = response.interact_pointer_pos()
        {
            let p = to_canvas(p);
            let hit = sc
                .active_scene()
                .sources
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, s)| s.visible)
                .find(|(_, s)| {
                    source_bounds(s, frame_size(s)).is_some_and(|[x, y, w, h]| {
                        p.x >= x && p.x <= x + w && p.y >= y && p.y <= y + h
                    })
                })
                .map(|(i, _)| i);
            if let Some(i) = hit {
                self.selected_source = i;
            }
        }
        let selected = self.selected_source;
        if response.dragged() {
            let d = response.drag_delta() / scale;
            if let Some(src) = sc.active_scene_mut().sources.get_mut(selected)
                && !matches!(src.kind, SourceKind::Audio { .. })
                && d != egui::Vec2::ZERO
            {
                src.x = (src.x + d.x).clamp(0.0, canvas.width as f32);
                src.y = (src.y + d.y).clamp(0.0, canvas.height as f32);
                sc.revision += 1;
            }
        }
        if let Some(src) = sc.active_scene().sources.get(selected)
            && let Some([x, y, w, h]) = source_bounds(src, frame_size(src))
        {
            let r = egui::Rect::from_min_size(
                rect.min + egui::vec2(x, y) * scale,
                egui::vec2(w, h) * scale,
            );
            ui.painter().rect_stroke(
                r.intersect(rect),
                0.0,
                egui::Stroke::new(1.5, LIVE),
                egui::StrokeKind::Outside,
            );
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
                        logout = ui.button(t("Log out", "Se déconnecter")).clicked();
                        ui.label(format!(
                            "{} {}",
                            t("Connected:", "Connecté :"),
                            account.login
                        ));
                    }
                    Auth::Checking => {
                        ui.spinner();
                    }
                    _ => {
                        ui.label(t("Not connected", "Non connecté"));
                    }
                },
            );
        });
        if logout {
            self.logout();
        }
    }

    fn scenes_panel(&mut self, ui: &mut egui::Ui) {
        let scenes = self.scenes.clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut sc = write(&scenes);
            let mut changed = false;
            ui.heading(t("Scenes", "Scènes"));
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
            ui.horizontal(|ui| {
                if ui
                    .button("＋")
                    .on_hover_text(t("New scene", "Nouvelle scène"))
                    .clicked()
                {
                    let name = sc.fresh_name("Scène");
                    sc.scenes.push(Scene::empty(name));
                    sc.active = sc.scenes.len() - 1;
                    self.selected_source = 0;
                    changed = true;
                }
                if ui.button(t("Duplicate", "Dupliquer")).clicked() {
                    let mut copy = sc.active_scene().clone();
                    copy.name = sc.fresh_name(&format!("{} {}", copy.name, t("copy", "copie")));
                    let at = sc.active + 1;
                    sc.scenes.insert(at, copy);
                    sc.active = at;
                    changed = true;
                }
                let can_delete = sc.scenes.len() > 1;
                if ui
                    .add_enabled(can_delete, egui::Button::new(t("Delete", "Supprimer")))
                    .clicked()
                {
                    let at = sc.active;
                    sc.scenes.remove(at);
                    sc.active = at.min(sc.scenes.len() - 1);
                    self.selected_source = 0;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(t("Name", "Nom"));
                changed |= ui
                    .text_edit_singleline(&mut sc.active_scene_mut().name)
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label(t("Background", "Fond"));
                changed |= ui
                    .color_edit_button_srgba_unmultiplied(&mut sc.active_scene_mut().background)
                    .changed();
            });

            ui.separator();
            ui.heading("Sources");
            ui.small(t(
                "Drawn from top to bottom: the last one is in front.",
                "Dessinées de haut en bas : la dernière passe devant.",
            ));
            let canvas = sc.canvas;
            let scene = sc.active_scene_mut();
            for (i, src) in scene.sources.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut src.visible, "").changed();
                    let label = format!("{} · {}", src.name, kind_label(&src.kind));
                    if ui
                        .selectable_label(i == self.selected_source, label)
                        .clicked()
                    {
                        self.selected_source = i;
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.menu_button(t("＋ Add", "＋ Ajouter"), |ui| {
                    let mut add = |src: Source| {
                        scene.sources.push(src);
                        self.selected_source = scene.sources.len() - 1;
                        changed = true;
                    };
                    if ui.button(t("Text", "Texte")).clicked() {
                        add(Source::text("Texte", canvas));
                    }
                    if ui.button(t("Image…", "Image…")).clicked() {
                        let path = pick_image().unwrap_or_default();
                        add(Source::new("Image", SourceKind::Image { path }, canvas));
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
                        if ui.button(device.label()).clicked() {
                            let name = device.label();
                            add(Source::new(name, SourceKind::Capture { device }, canvas));
                        }
                    }
                    if ui.button("Audio").clicked() {
                        let device = self.devices.audio.first().cloned().unwrap_or_default();
                        add(Source::new(
                            "Audio",
                            SourceKind::Audio {
                                device,
                                volume: 1.0,
                            },
                            canvas,
                        ));
                    }
                });
                let n = scene.sources.len();
                let i = self.selected_source;
                if ui
                    .add_enabled(i > 0 && i < n, egui::Button::new("⏶"))
                    .on_hover_text(t("Backward", "Vers l'arrière"))
                    .clicked()
                {
                    scene.sources.swap(i, i - 1);
                    self.selected_source -= 1;
                    changed = true;
                }
                if ui
                    .add_enabled(i + 1 < n, egui::Button::new("⏷"))
                    .on_hover_text(t("Forward", "Vers l'avant"))
                    .clicked()
                {
                    scene.sources.swap(i, i + 1);
                    self.selected_source += 1;
                    changed = true;
                }
                if ui
                    .add_enabled(i < n, egui::Button::new(t("Delete", "Supprimer")))
                    .clicked()
                {
                    scene.sources.remove(i);
                    self.selected_source = i.saturating_sub(1);
                    changed = true;
                }
            });
            if let Some(src) = scene.sources.get_mut(self.selected_source) {
                ui.separator();
                changed |= self.source_properties(ui, src, canvas);
            }
            if changed {
                sc.revision += 1;
            }
        });
    }

    /// The selected source's settings; true when something changed.
    fn source_properties(&mut self, ui: &mut egui::Ui, src: &mut Source, canvas: Canvas) -> bool {
        let mut changed = false;
        ui.label(egui::RichText::new(t("Properties", "Propriétés")).strong());
        ui.horizontal(|ui| {
            ui.label(t("Name", "Nom"));
            changed |= ui.text_edit_singleline(&mut src.name).changed();
        });
        match &mut src.kind {
            SourceKind::Text { text, size, color } => {
                ui.label(t("Text", "Texte"));
                changed |= ui.text_edit_singleline(text).changed();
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
                ui.label(t("Exact window title", "Titre exact de la fenêtre"));
                // Applied when the field is left, so ffmpeg is not restarted at every key.
                let id = ui.make_persistent_id("window-title");
                let mut buf = ui
                    .data_mut(|d| d.get_temp::<String>(id))
                    .unwrap_or_else(|| title.clone());
                let r = ui.text_edit_singleline(&mut buf);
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

    fn controls_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading(t("Streaming", "Diffusion"));
        let live = self.stream.is_some();
        let logged = matches!(self.auth, Auth::LoggedIn { .. });
        let mut save = false;

        ui.add_enabled_ui(!live && !self.stream_starting, |ui| {
            let current = read(&self.scenes).canvas;
            let mut canvas = current;
            egui::ComboBox::from_label(t("Resolution", "Résolution"))
                .selected_text(canvas.label())
                .show_ui(ui, |ui| {
                    for c in Canvas::PRESETS {
                        ui.selectable_value(&mut canvas, c, c.label());
                    }
                });
            if canvas != current {
                write(&self.scenes).set_canvas(canvas);
            }
            egui::ComboBox::from_label(t("Frames per second", "Images par seconde"))
                .selected_text(self.config.fps.to_string())
                .show_ui(ui, |ui| {
                    for f in FPS_CHOICES {
                        save |= ui
                            .selectable_value(&mut self.config.fps, f, f.to_string())
                            .changed();
                    }
                });
            egui::ComboBox::from_label(t("Encoder", "Encodeur"))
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
                    egui::Slider::new(&mut self.config.video_bitrate_kbps, 1000..=8000)
                        .text(t("Video bitrate (kb/s)", "Débit vidéo (kb/s)")),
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
                .add(egui::Button::new(t("Stop the stream", "Arrêter le stream")).min_size(wide))
                .clicked()
            {
                self.stop_stream();
            }
        } else if self.stream_starting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t(
                    "Getting the stream key…",
                    "Récupération de la clé de stream…",
                ));
            });
        } else {
            let btn = egui::Button::new(t("Start the stream", "Démarrer le stream")).min_size(wide);
            if ui.add_enabled(logged, btn).clicked() {
                self.start_stream();
            }
            if !logged {
                ui.small(t(
                    "Log in to Twitch to stream.",
                    "Connecte-toi à Twitch pour diffuser.",
                ));
            }
        }

        if let Some(s) = &self.stream {
            let secs = s.started.elapsed().as_secs();
            let frames = s.stats.frames.load(Ordering::Relaxed);
            ui.colored_label(LIVE, t("● LIVE", "● EN DIRECT"));
            ui.label(format!(
                "{} {:02}:{:02}:{:02}",
                t("Duration:", "Durée :"),
                secs / 3600,
                secs / 60 % 60,
                secs % 60
            ));
            ui.label(format!(
                "{} {frames}",
                t("Frames sent:", "Images envoyées :")
            ));
            ui.small(t(
                "Switching scenes is instant; the audio stays the one from the start.",
                "Changer de scène est immédiat ; l'audio reste celui du démarrage.",
            ));
        }
        if let Some(n) = &self.stream_notice {
            ui.small(n);
        }
        if let Some(e) = &self.stream_error {
            ui.colored_label(WARN, e);
        }
        if let Auth::LoggedIn { account, .. } = &self.auth {
            ui.add_space(8.0);
            if ui
                .button(t("See my channel on Twitch", "Voir ma chaîne sur Twitch"))
                .clicked()
            {
                let _ = open::that(format!("https://www.twitch.tv/{}", account.login));
            }
        }
        ui.add_space(8.0);
        ui.checkbox(&mut self.show_log, t("ffmpeg log", "Journal ffmpeg"));
    }

    fn login_window(&mut self, ctx: &egui::Context) {
        let mut start = false;
        let mut cancel = false;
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
                        ui.label(t(
                            "Client ID of your Twitch application:",
                            "Client ID de ton application Twitch :",
                        ));
                        ui.text_edit_singleline(input);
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
                    start = ui
                        .add_enabled(
                            ok,
                            egui::Button::new(t("Log in with Twitch", "Se connecter avec Twitch")),
                        )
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
                    ui.weak(t("No stream running.", "Aucun flux en cours."));
                }
            });
    }
}

impl eframe::App for DirectCastApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_messages();
        let live = {
            let sc = read(&self.scenes);
            self.media.sync_captures(
                self.ffmpeg.as_deref(),
                sc.canvas,
                self.config.fps,
                &sc.wanted_captures(),
            );
            sc.active_scene().is_live()
        };
        self.save_scenes_when_idle(false);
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
        egui::CentralPanel::default().show(ui, |ui| self.preview(ui));

        if !matches!(self.auth, Auth::LoggedIn { .. } | Auth::Checking) {
            self.login_window(&ctx);
        }
        if live {
            ctx.request_repaint_after(PREVIEW_PERIOD);
        } else if self.stream.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

impl Drop for DirectCastApp {
    fn drop(&mut self) {
        self.stop_stream();
        self.save_scenes_when_idle(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_canvas_limits_by_height_on_wide_area() {
        let s = fit_canvas(egui::vec2(2000.0, 720.0), Canvas::HD);
        assert_eq!(s, egui::vec2(1280.0, 720.0));
    }

    #[test]
    fn fit_canvas_limits_by_width_on_tall_area() {
        let s = fit_canvas(egui::vec2(640.0, 2000.0), Canvas::HD);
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
        assert_eq!(
            fit_canvas(egui::vec2(0.0, 300.0), Canvas::HD),
            egui::Vec2::ZERO
        );
        assert_eq!(
            fit_canvas(egui::vec2(300.0, -1.0), Canvas::HD),
            egui::Vec2::ZERO
        );
    }
}
