//! The app's state, and what the buttons of the window start. The views are in `views`.

mod properties;
mod views;

use crate::lang::t;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::config::{self, Config};
use crate::media::{self, Devices, Media};
use crate::scene::{Canvas, Renderer, SceneCollection, Source, SourceKind, place};
use crate::stream::{self, Stream, StreamSettings};
use crate::sync::{lock, read, write};
use crate::theme;
use crate::twitch::{self, Account, DeviceCode, Tokens};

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
    show_login: bool,
    /// Whether settings and scenes are written to disk (not in tests).
    persist: bool,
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
        .truncate()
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

/// Where a source is on the canvas: its rectangle before rotation, and its angle.
#[derive(Clone, Copy)]
struct Outline {
    rect: [f32; 4],
    angle: f32,
}

impl Outline {
    fn center(&self) -> egui::Pos2 {
        let [x, y, w, h] = self.rect;
        egui::pos2(x + w / 2.0, y + h / 2.0)
    }

    fn corners(&self) -> [egui::Pos2; 4] {
        let [_, _, w, h] = self.rect;
        let turn = egui::emath::Rot2::from_angle(self.angle);
        [(-w, -h), (w, -h), (w, h), (-w, h)]
            .map(|(x, y)| self.center() + turn * egui::vec2(x / 2.0, y / 2.0))
    }

    fn contains(&self, p: egui::Pos2) -> bool {
        let [_, _, w, h] = self.rect;
        let back = egui::emath::Rot2::from_angle(-self.angle);
        let d = back * (p - self.center());
        d.x.abs() <= w / 2.0 && d.y.abs() <= h / 2.0
    }
}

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
        theme::apply(&cc.egui_ctx);
        let config = Config::load();
        theme::set_accent(&cc.egui_ctx, config.accent);
        let mut app = Self::with(&cc.egui_ctx, config, config::load_scenes());
        app.persist = true;
        app.ffmpeg = stream::find_ffmpeg(&app.config.ffmpeg_path);
        app.refresh_devices();
        app.restore_session();
        app
    }

    /// The app with these settings and scenes, touching neither the disk nor the network.
    fn with(ctx: &egui::Context, config: Config, scenes: SceneCollection) -> Self {
        let (tx, rx) = channel();
        let renderer = Renderer::new();
        Self {
            client_id_input: config.twitch_client_id.clone(),
            config,
            auth: Auth::LoggedOut,
            auth_error: None,
            login_attempt: 0,
            scenes: Arc::new(RwLock::new(scenes)),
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
            show_login: false,
            persist: false,
            tx,
            rx,
            ctx: ctx.clone(),
        }
    }

    fn refresh_devices(&mut self) {
        let ffmpeg = self.ffmpeg.clone();
        self.spawn(move || Msg::Devices(media::list_devices(ffmpeg.as_deref())));
    }

    /// Writes the scenes a second after the last change, not at every keystroke.
    fn save_scenes_when_idle(&mut self, force: bool) {
        let sc = read(&self.scenes);
        if !self.persist || sc.revision == self.saved_rev {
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
        if self.persist
            && let Err(e) = self.config.save()
        {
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
        let (Some(tex), Some(renderer)) = (&self.preview_tex, &self.renderer) else {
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
        if self.stream.is_some() {
            // On air: the whole picture is outlined in red.
            let red = egui::Stroke::new(3.0, theme::LIVE);
            ui.painter()
                .rect_stroke(rect, 0.0, red, egui::StrokeKind::Outside);
        }
        let scale = rect.width() / canvas.width as f32;
        let to_canvas = |p: egui::Pos2| ((p - rect.min) / scale).to_pos2();
        let media = self.media.clone();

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
                .find(|(_, s)| outline(s, renderer, &media).is_some_and(|o| o.contains(p)))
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
                && !src.locked
                && d != egui::Vec2::ZERO
            {
                src.x = (src.x + d.x).clamp(0.0, canvas.width as f32);
                src.y = (src.y + d.y).clamp(0.0, canvas.height as f32);
                sc.revision += 1;
            }
        }
        if let Some(src) = sc.active_scene().sources.get(selected)
            && let Some(o) = outline(src, renderer, &media)
        {
            let corners = o.corners().map(|p| rect.min + p.to_vec2() * scale);
            let line = egui::Stroke::new(2.0, theme::accent_light());
            ui.painter()
                .with_clip_rect(rect.expand(2.0))
                .add(egui::Shape::closed_line(corners.to_vec(), line));
        }
    }
}

impl eframe::App for DirectCastApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_messages();
        let live = {
            let sc = read(&self.scenes);
            self.media
                .sync_captures(sc.canvas, self.config.fps, &sc.wanted_captures());
            sc.active_scene().is_live()
        };
        self.save_scenes_when_idle(false);
        self.update_preview(&ctx);

        self.show(ui);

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

    /// The whole window, laid out without a screen. With DIRECT_CAST_SHOTS set to a folder,
    /// also writes what it looks like there (needs a GPU).
    #[test]
    fn the_window_is_laid_out() {
        let shots = std::env::var_os("DIRECT_CAST_SHOTS").map(PathBuf::from);
        let mut scenes = SceneCollection::with_test_scene();
        let canvas = scenes.canvas;
        scenes.scenes[0].name = "Jeu".into();
        scenes.scenes[0].background_bottom = Some([20, 70, 130, 255]);
        let title = &mut scenes.scenes[0].sources[0];
        (title.name, title.look.rotation) = ("Titre".into(), -6.0);
        if let SourceKind::Text { text, style, .. } = &mut title.kind {
            *text = "Direct\nce soir".into();
            (style.outline, style.shadow) = (5.0, true);
        }
        for name in ["Pause", "Discussion"] {
            scenes.scenes.push(crate::scene::Scene::empty(name));
        }
        let mic = SourceKind::Audio {
            device: "Micro".into(),
            volume: 1.0,
        };
        scenes.scenes[0]
            .sources
            .push(Source::new("Micro", mic, canvas));
        for (shot, size, login) in [
            ("main", [1400.0, 820.0], false),
            ("small", [960.0, 600.0], false),
            ("tall", [1400.0, 1500.0], false),
            ("login", [1400.0, 820.0], true),
        ] {
            let mut builder = egui_kittest::Harness::builder()
                .with_size(size)
                .with_context_setup(theme::apply);
            if shots.is_some() {
                builder = builder.wgpu();
            }
            let scenes = scenes.clone();
            let mut app: Option<DirectCastApp> = None;
            let mut harness = builder.build_ui(move |ui| {
                let app = app.get_or_insert_with(|| {
                    DirectCastApp::with(ui.ctx(), Config::default(), scenes.clone())
                });
                app.show_login = login;
                app.update_preview(&ui.ctx().clone());
                app.show(ui);
            });
            harness.run_steps(4);
            if let Some(dir) = &shots {
                let image = harness.render().expect("render");
                image.save(dir.join(format!("{shot}.png"))).expect("write");
            }
        }
    }
}
