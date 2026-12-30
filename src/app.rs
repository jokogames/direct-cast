//! The app's state, and what the buttons of the window start. The views are in `views`.

mod chat;
mod history;
mod infos;
mod properties;
mod shape;
mod sound;
mod stage;
mod views;

use crate::lang::t;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use eframe::egui;

use chat::Talk;
use history::History;
use infos::Infos;

use crate::audio::Audio;
use crate::config::{self, Config, Encoder};
use crate::hotkeys::{Action, Combo};
use crate::media::{self, Devices, Media};
#[cfg(windows)]
use crate::native;
use crate::scene::{Canvas, Renderer, SceneCollection, Source};
use crate::stream::{self, Stream, StreamSettings};
use crate::sync::{lock, read, write};
use crate::theme;
use crate::twitch::channel::{Book, Category, Info};
use crate::twitch::chat::Event;
use crate::twitch::{self, Account, DeviceCode, Session, Tokens};

/// Login messages carry the attempt number so a cancelled attempt cannot sign in later.
enum Msg {
    SessionRestored(Tokens, Account),
    SessionMissing,
    DeviceCode(u64, DeviceCode),
    LoggedIn(u64, Tokens, Account),
    LoginFailed(u64, String),
    StreamReady(String),
    StreamFailed(String),
    Devices(Devices),
    /// The infos of the stream as Twitch has them, then as just changed.
    Infos(Result<Info, String>),
    InfosChanged(Result<Info, String>),
    /// What a search found, after what was searched.
    Categories(String, Result<Vec<Category>, String>),
    /// The picture at an address.
    Picture(String, Option<image::RgbaImage>),
    Chat(Event),
    /// Whether this message could be sent.
    ChatSent(String, Result<(), String>),
    #[cfg(windows)]
    Key(native::Pressed),
}

enum Auth {
    Checking,
    LoggedOut,
    WaitingForUser(DeviceCode),
    LoggedIn(Arc<Session>),
}

pub struct DirectCastApp {
    config: Config,
    client_id_input: String,
    auth: Auth,
    auth_error: Option<String>,
    login_attempt: u64,
    scenes: Arc<RwLock<SceneCollection>>,
    media: Arc<Media>,
    audio: Arc<Audio>,
    devices: Devices,
    /// Revision last written to disk, and when the scenes last changed.
    saved_rev: u64,
    seen_rev: u64,
    changed_at: Instant,
    renderer: Option<Renderer>,
    preview_buf: Vec<u8>,
    preview_rev: u64,
    preview_frame: u64,
    /// Whether the picture was moving by itself.
    preview_moved: bool,
    preview_at: Instant,
    preview_tex: Option<egui::TextureHandle>,
    /// Its place in the active scene, or `NOTHING`.
    selected_source: usize,
    /// What the mouse is doing in the preview, and the sources as they were before.
    drag: Option<shape::Drag>,
    before_drag: Option<Vec<Source>>,
    history: History,
    show_shortcuts: bool,
    infos: Infos,
    talk: Talk,
    tab: Tab,
    /// Listens to the global shortcuts, and what it was last asked.
    #[cfg(windows)]
    hotkeys: Option<native::Hotkeys>,
    #[cfg(windows)]
    asked_keys: Vec<(Combo, Action)>,
    /// Those another program holds.
    taken: Vec<Combo>,
    /// The shortcut being set: the next keys are for it.
    capturing: Option<&'static str>,
    /// Where the picture is in the window.
    #[cfg(test)]
    stage: egui::Rect,
    stream: Option<Stream>,
    /// What is being recorded and where, then where the last recording is.
    recording: Option<(Stream, PathBuf)>,
    recorded: Option<PathBuf>,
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

/// What the right panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Settings,
    Sound,
    Chat,
}

/// A selection no scene is long enough for.
const NOTHING: usize = usize::MAX / 2;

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
        app.infos.book = Book::load();
        app.refresh_devices();
        app.restore_session();
        app
    }

    /// The app with these settings and scenes, touching neither the disk nor the network.
    fn with(ctx: &egui::Context, config: Config, scenes: SceneCollection) -> Self {
        let (tx, rx) = channel();
        let renderer = Renderer::new();
        let history = History::new(&scenes);
        Self {
            client_id_input: config.twitch_client_id.clone(),
            config,
            auth: Auth::LoggedOut,
            auth_error: None,
            login_attempt: 0,
            scenes: Arc::new(RwLock::new(scenes)),
            media: Arc::default(),
            audio: Arc::default(),
            devices: Devices::default(),
            saved_rev: 1,
            seen_rev: 1,
            changed_at: Instant::now(),
            preview_buf: Vec::new(),
            preview_rev: 0,
            preview_frame: 0,
            preview_moved: false,
            preview_at: Instant::now(),
            preview_tex: None,
            selected_source: 0,
            drag: None,
            before_drag: None,
            history,
            show_shortcuts: false,
            infos: Infos::default(),
            talk: Talk::default(),
            tab: Tab::default(),
            #[cfg(windows)]
            hotkeys: None,
            #[cfg(windows)]
            asked_keys: Vec::new(),
            taken: Vec::new(),
            capturing: None,
            #[cfg(test)]
            stage: egui::Rect::NOTHING,
            stream: None,
            recording: None,
            recorded: None,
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
        self.spawn(|| Msg::Devices(media::list_devices()));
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

    fn logged_in(&mut self, tokens: Tokens, account: Account) {
        let client_id = self.config.twitch_client_id.clone();
        self.auth = Auth::LoggedIn(Arc::new(Session::new(client_id, tokens, account)));
        self.fetch_infos();
        self.follow_chat();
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
        self.infos.now = None;
        self.talk = Talk::default();
        self.auth = Auth::LoggedOut;
    }

    fn start_stream(&mut self) {
        let Auth::LoggedIn(session) = &self.auth else {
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
        let session = session.clone();
        self.spawn(move || match session.stream_key() {
            Ok(key) => Msg::StreamReady(twitch::ingest_url(&key)),
            Err(e) => Msg::StreamFailed(format!("{e:#}")),
        });
    }

    fn launch_pipeline(&mut self, url: String) {
        self.stream_starting = false;
        let ffmpeg = if self.config.use_ffmpeg {
            let Some(found) = self.ffmpeg_to_use() else {
                self.stream_error = Some(
                    t("ffmpeg not found. Install it (winget install Gyan.FFmpeg), or stream without it.", "ffmpeg introuvable. Installe-le (winget install Gyan.FFmpeg), ou diffuse sans lui.")
                        .into(),
                );
                return;
            };
            Some(found)
        } else {
            None
        };
        let canvas = read(&self.scenes).canvas;
        let settings = StreamSettings {
            ffmpeg,
            bitrate_kbps: self.config.video_bitrate_kbps,
            canvas,
            fps: self.config.fps,
            url,
            file: None,
            audio_kbps: self.config.audio_kbps,
            encoder: self.config.windows_encoder.clone(),
            tracks: false,
        };
        let (scenes, media) = (self.scenes.clone(), self.media.clone());
        match Stream::start(settings, scenes, media, self.audio.clone()) {
            Ok(s) => self.stream = Some(s),
            Err(e) => self.stream_error = Some(format!("{e:#}")),
        }
    }

    /// Where ffmpeg is and what it can encode with here.
    fn ffmpeg_to_use(&mut self) -> Option<(PathBuf, Encoder)> {
        let ffmpeg = stream::find_ffmpeg(&self.config.ffmpeg_path)?;
        let (encoder, fell_back) =
            stream::resolve_encoder(self.config.encoder, || stream::nvenc_works(&ffmpeg));
        self.stream_notice = fell_back.then(|| {
            t("NVENC unavailable (NVIDIA driver too old for this ffmpeg): streaming with x264.", "NVENC indisponible (pilote NVIDIA trop ancien pour ce ffmpeg) : diffusion en x264.")
                .into()
        });
        Some((ffmpeg, encoder))
    }

    fn stop_stream(&mut self) {
        if let Some(mut s) = self.stream.take() {
            s.stop();
        }
        self.stream_starting = false;
    }

    fn start_recording(&mut self) {
        self.stream_error = None;
        match self.record() {
            Ok(recording) => self.recording = Some(recording),
            Err(e) => self.stream_error = Some(format!("{e:#}")),
        }
    }

    #[cfg(windows)]
    fn record(&self) -> anyhow::Result<(Stream, PathBuf)> {
        let name = format!("{}.mp4", crate::native::local_time());
        let path = config::recordings_dir()?.join(name);
        let settings = StreamSettings {
            ffmpeg: None,
            bitrate_kbps: self.config.record_kbps,
            canvas: read(&self.scenes).canvas,
            fps: self.config.fps,
            url: String::new(),
            file: Some(path.clone()),
            audio_kbps: self.config.audio_kbps,
            encoder: self.config.windows_encoder.clone(),
            tracks: self.config.separate_tracks,
        };
        let (scenes, media) = (self.scenes.clone(), self.media.clone());
        let stream = Stream::start(settings, scenes, media, self.audio.clone())?;
        Ok((stream, path))
    }

    #[cfg(not(windows))]
    fn record(&self) -> anyhow::Result<(Stream, PathBuf)> {
        anyhow::bail!("seulement sous Windows")
    }

    fn stop_recording(&mut self) {
        if let Some((mut recording, path)) = self.recording.take() {
            recording.stop();
            if path.exists() {
                self.recorded = Some(path);
            }
        }
    }

    /// Whether pictures go somewhere: their size and rate must then stay as they are.
    fn is_filming(&self) -> bool {
        self.stream.is_some() || self.stream_starting || self.recording.is_some()
    }

    /// Does what a global shortcut asks.
    #[cfg(windows)]
    fn act(&mut self, action: &Action) {
        match action {
            Action::Stream if self.stream.is_some() => self.stop_stream(),
            // Nobody is there to look at the infos: straight on.
            Action::Stream if !self.stream_starting => self.start_stream(),
            Action::Stream => {}
            Action::Record if self.recording.is_some() => self.stop_recording(),
            Action::Record => self.start_recording(),
            // Already done where the key was heard.
            Action::Mute | Action::CutMics | Action::OpenMics => {}
            Action::NextScene | Action::PreviousScene | Action::Scene(_) => {
                let mut sc = write(&self.scenes);
                let (n, at) = (sc.scenes.len(), sc.active);
                let to = match action {
                    Action::NextScene => Some((at + 1) % n),
                    Action::PreviousScene => Some((at + n - 1) % n),
                    Action::Scene(name) => sc.scenes.iter().position(|s| s.name == *name),
                    _ => None,
                };
                if to.is_some_and(|to| sc.go_to(to)) {
                    self.selected_source = 0;
                }
            }
        }
    }

    /// Asks Windows for the shortcuts now set, and for none while one is being chosen.
    #[cfg(windows)]
    fn follow_hotkeys(&mut self) {
        if !self.persist {
            return;
        }
        let wanted = match self.capturing {
            Some(_) => Vec::new(),
            None => self.config.shortcuts.all(&read(&self.scenes).scenes),
        };
        if wanted == self.asked_keys {
            return;
        }
        self.taken.clear();
        let (send, audio) = (self.sender(), self.audio.clone());
        let tell = move |p| {
            if let native::Pressed::Do(action) = &p {
                audio.obey(action);
            }
            send(Msg::Key(p));
        };
        self.hotkeys
            .get_or_insert_with(|| native::Hotkeys::new(tell))
            .set(wanted.clone());
        self.asked_keys = wanted;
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
                    self.logged_in(tokens, account);
                }
                Msg::SessionMissing => self.auth = Auth::LoggedOut,
                Msg::DeviceCode(n, c) if n == self.login_attempt => {
                    self.auth = Auth::WaitingForUser(c);
                }
                Msg::LoggedIn(n, tokens, account) if n == self.login_attempt => {
                    twitch::store_tokens(&tokens);
                    self.logged_in(tokens, account);
                }
                Msg::LoginFailed(n, e) if n == self.login_attempt => {
                    self.auth = Auth::LoggedOut;
                    self.auth_error = Some(e);
                }
                Msg::DeviceCode(..) | Msg::LoggedIn(..) | Msg::LoginFailed(..) => {}
                Msg::StreamReady(url) => {
                    if self.stream_starting {
                        self.launch_pipeline(url);
                    }
                }
                Msg::StreamFailed(e) => {
                    self.stream_starting = false;
                    self.stream_error = Some(e);
                }
                Msg::Devices(d) => self.devices = d,
                Msg::Infos(got) => self.infos_received(got),
                Msg::InfosChanged(got) => self.infos_changed(got),
                Msg::Categories(query, got) => self.categories_received(&query, got),
                Msg::Picture(url, picture) => self.picture_received(url, picture),
                Msg::Chat(event) => self.talk.hear(event),
                Msg::ChatSent(text, done) => self.talk.sent(text, done),
                #[cfg(windows)]
                Msg::Key(native::Pressed::Do(action)) => self.act(&action),
                #[cfg(windows)]
                Msg::Key(native::Pressed::Taken(combo)) => self.taken.push(combo),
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
        let ended = self
            .recording
            .as_ref()
            .filter(|(r, _)| r.stats.stopped.load(Ordering::Relaxed))
            .map(|(r, _)| lock(&r.stats.error).clone());
        if let Some(err) = ended {
            self.stream_error = err.or(Some(
                t("the recording stopped", "l'enregistrement s'est arrêté").into(),
            ));
            self.stop_recording();
        }
    }

    fn update_preview(&mut self, ctx: &egui::Context) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        let (canvas, rev, live) = {
            let sc = read(&self.scenes);
            (sc.canvas, sc.revision, sc.is_moving())
        };
        let size = [canvas.width as usize, canvas.height as usize];
        // While filming, show what is sent rather than composing it once more.
        let recording = self.recording.as_ref().map(|(r, _)| r);
        let sent = self
            .stream
            .as_ref()
            .or(recording)
            .and_then(|s| lock(&s.stats.last_frame).clone())
            .filter(|(_, f)| f.len() == canvas.bytes());
        let img = if let Some((n, frame)) = sent {
            if n == self.preview_frame && self.preview_tex.is_some() {
                return;
            }
            self.preview_frame = n;
            egui::ColorImage::from_rgba_unmultiplied(size, &frame)
        } else {
            let ended = std::mem::replace(&mut self.preview_moved, live) && !live;
            let stale = ended || rev != self.preview_rev || self.preview_tex.is_none();
            if !stale && !(live && self.preview_at.elapsed() >= PREVIEW_PERIOD) {
                return;
            }
            let sc = read(&self.scenes);
            renderer.show(&sc, canvas, self.media.as_ref(), &mut self.preview_buf);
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
}

impl eframe::App for DirectCastApp {
    /// Also runs while the window is hidden, behind a game say.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_messages();
        self.follow_scene();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let live = {
            let sc = read(&self.scenes);
            self.media
                .sync_captures(sc.canvas, self.config.fps, &sc.wanted_captures());
            let audio = sc.wanted_audio();
            self.audio.sync(&audio, &sc.desk);
            // Meters move by themselves, like captures.
            sc.is_moving() || self.preview_moved || !audio.is_empty()
        };
        self.save_scenes_when_idle(false);
        self.update_preview(&ctx);

        self.keyboard(&ctx);
        self.show(ui);
        #[cfg(windows)]
        self.follow_hotkeys();

        if live {
            ctx.request_repaint_after(PREVIEW_PERIOD);
        } else if self.is_filming() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

impl Drop for DirectCastApp {
    fn drop(&mut self) {
        self.stop_stream();
        self.stop_recording();
        self.save_scenes_when_idle(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio;
    use crate::scene::SourceKind;

    impl DirectCastApp {
        fn pretend_login(&mut self) {
            if matches!(self.auth, Auth::LoggedIn(_)) {
                return;
            }
            let tokens = Tokens {
                access_token: String::new(),
                refresh_token: String::new(),
            };
            let account = Account {
                user_id: "1".into(),
                login: "jokogames".into(),
                can_edit: true,
                can_chat: true,
            };
            let session = Session::new(String::new(), tokens, account);
            self.auth = Auth::LoggedIn(Arc::new(session));
            self.infos = infos::example();
            self.talk = chat::example();
        }
    }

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

    #[test]
    fn a_microphone_is_one_click_away_from_the_sound_tab() {
        use egui_kittest::kittest::Queryable;
        use egui_phosphor::regular as icon;
        let scenes = SceneCollection::with_test_scene();
        let mut app: Option<DirectCastApp> = None;
        let kept = Arc::new(std::sync::Mutex::new(None));
        let seen = kept.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size([1366.0, 900.0])
            .with_context_setup(theme::apply)
            .build_ui(move |ui| {
                let app = app.get_or_insert_with(|| {
                    let app = DirectCastApp::with(ui.ctx(), Config::default(), scenes.clone());
                    *seen.lock().unwrap() = Some(app.scenes.clone());
                    app
                });
                app.devices.audio = vec!["Yeti".into()];
                app.show(ui);
            });
        harness.run_steps(2);
        let settings = format!("{}  {}", icon::FADERS, t("Mic settings", "Réglages micro"));
        harness.get_by_label(&settings).click();
        harness.run_steps(2);
        let add = format!("{}  Yeti", icon::PLUS);
        harness.get_by_label(&add).click();
        harness.run_steps(2);
        let scenes = kept.lock().unwrap().clone().unwrap();
        assert!(crate::sync::read(&scenes).active_scene().has_microphone());
        assert!(harness.query_by_label(&add).is_none());
        harness.get_by_label(t("Noise reduction", "Réduction de bruit"));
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
        for (name, device) in [("Micro", "Micro"), ("Son du PC", audio::DESKTOP)] {
            let kind = SourceKind::Audio {
                device: device.into(),
                volume: 1.0,
            };
            scenes.scenes[0]
                .sources
                .push(Source::new(name, kind, canvas));
        }
        scenes.scenes[0].sources[1].visible = false;
        let voice = audio::Filters::clear_voice();
        scenes.desk.inputs.insert("Micro".into(), voice);
        for (shot, size, login) in [
            ("main", [1400.0, 820.0], false),
            ("small", [960.0, 600.0], false),
            ("tall", [1400.0, 1500.0], false),
            ("login", [1400.0, 820.0], true),
            ("infos", [1366.0, 768.0], false),
            ("shortcuts", [1366.0, 900.0], false),
            ("chat", [1366.0, 768.0], false),
            ("sound", [1366.0, 1500.0], false),
            ("nomic", [1366.0, 768.0], false),
        ] {
            let mut builder = egui_kittest::Harness::builder()
                .with_size(size)
                .with_context_setup(theme::apply);
            if shots.is_some() {
                builder = builder.wgpu();
            }
            let mut scenes = scenes.clone();
            if shot == "small" {
                // A source that fills the picture, with everything that shows at its edges.
                let kind = SourceKind::Image {
                    path: "logo/icon-512.png".into(),
                };
                let mut full = Source::new("Fond", kind, canvas);
                full.look.fit = crate::scene::Fit::Cover;
                (full.look.rounding, full.look.border) = (0.3, 12.0);
                scenes.scenes[0].sources.insert(0, full);
            }
            if shot == "nomic" {
                scenes.scenes[0]
                    .sources
                    .retain(|s| !matches!(s.kind, SourceKind::Audio { .. }));
            }
            let mut app: Option<DirectCastApp> = None;
            let mut harness = builder.build_ui(move |ui| {
                let app = app.get_or_insert_with(|| {
                    DirectCastApp::with(ui.ctx(), Config::default(), scenes.clone())
                });
                app.show_login = login;
                if shot != "login" {
                    app.pretend_login();
                    app.infos.open = shot == "infos";
                    app.show_shortcuts = shot == "shortcuts";
                    app.show_tab(match shot {
                        "chat" => Tab::Chat,
                        "sound" | "nomic" => Tab::Sound,
                        _ => Tab::Settings,
                    });
                }
                if shot == "nomic" {
                    app.devices.audio = vec!["Microphone (Yeti Stereo Microphone)".into()];
                }
                app.audio.pretend(audio::DESKTOP, 0.3);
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
