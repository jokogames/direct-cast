//! Output: composes the pictures at a fixed rate, mixes the sound, and streams both.
//! `direct` does it all here; the older way, through ffmpeg, stays until that has proved itself.

#[cfg(windows)]
mod direct;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::audio::{self, Audio};
use crate::config::Encoder;
use crate::media::Media;
use crate::scene::{Canvas, Renderer, SceneCollection};
use crate::sync::{lock, read};

const LOG_CAPACITY: usize = 200;
const MASKED_URL: &str = "rtmp://…/[clé masquée]";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Configured path first, then next to the executable, then PATH.
pub fn find_ffmpeg(configured: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if !configured.trim().is_empty() {
        candidates.push(PathBuf::from(configured.trim()));
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(PathBuf::from))
    {
        candidates.push(dir.join("ffmpeg.exe"));
        candidates.push(dir.join("ffmpeg").join("ffmpeg.exe"));
    }
    candidates.push(PathBuf::from("ffmpeg"));
    candidates.into_iter().find(|p| {
        hidden(Command::new(p).arg("-version"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Encodes a few frames for real: ffmpeg listing h264_nvenc says nothing about the driver,
/// which recent ffmpeg builds require to be newer than some GPUs can get.
pub fn nvenc_works(ffmpeg: &Path) -> bool {
    hidden(Command::new(ffmpeg).args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=s=256x144:r=30:d=0.2",
        "-c:v",
        "h264_nvenc",
        "-f",
        "null",
        "-",
    ]))
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .is_ok_and(|s| s.success())
}

/// The encoder to use and whether it differs from the one asked for.
pub fn resolve_encoder(wanted: Encoder, nvenc_ok: impl FnOnce() -> bool) -> (Encoder, bool) {
    match wanted {
        Encoder::Nvenc if !nvenc_ok() => (Encoder::X264, true),
        e => (e, false),
    }
}

pub struct StreamSettings {
    /// The ffmpeg to go through, and what it encodes with; none means Windows and ourselves.
    pub ffmpeg: Option<(PathBuf, Encoder)>,
    /// The encoder of Windows to use, by its name; empty for the best one that works.
    pub encoder: String,
    pub bitrate_kbps: u32,
    pub canvas: Canvas,
    pub fps: u32,
    /// Contains the stream key: never display it.
    pub url: String,
    /// Record there rather than stream.
    pub file: Option<PathBuf>,
    pub audio_kbps: u32,
    /// Record microphones and what the computer plays on tracks of their own too.
    pub tracks: bool,
}

#[derive(Default)]
pub struct StreamStats {
    pub frames: AtomicU64,
    /// What compresses the pictures, once known.
    pub encoder: Mutex<String>,
    /// Pictures left out because the computer could not keep up.
    pub skipped: AtomicU64,
    pub stopped: AtomicBool,
    pub log: Mutex<VecDeque<String>>,
    pub error: Mutex<Option<String>>,
    /// The last picture sent, for the preview: (frame number, RGBA).
    pub last_frame: Mutex<Option<(u64, Arc<Vec<u8>>)>>,
}

impl StreamStats {
    fn push_log(&self, line: String) {
        let mut log = lock(&self.log);
        if log.len() >= LOG_CAPACITY {
            log.pop_front();
        }
        log.push_back(line);
    }
}

fn mask_secret(line: &str, secret_url: &str) -> String {
    if secret_url.is_empty() {
        line.to_owned()
    } else {
        line.replace(secret_url, MASKED_URL)
    }
}

pub struct Stream {
    pub stats: Arc<StreamStats>,
    pub started: Instant,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn start(
        settings: StreamSettings,
        scenes: Arc<RwLock<SceneCollection>>,
        media: Arc<Media>,
        audio: Arc<Audio>,
    ) -> Result<Self> {
        let renderer = Renderer::new()?;
        let ffmpeg = settings.ffmpeg.clone().filter(|_| settings.file.is_none());
        let Some((ffmpeg, encoder)) = ffmpeg else {
            return Self::start_direct(settings, renderer, scenes, media, audio);
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let args = ffmpeg_args(&settings, encoder, listener.local_addr()?);
        let mut child = hidden(Command::new(&ffmpeg).args(args))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("lancement de ffmpeg impossible")?;
        let stdin = child.stdin.take().context("stdin ffmpeg")?;
        let stderr = child.stderr.take().context("stderr ffmpeg")?;

        let (canvas, fps) = (settings.canvas, settings.fps);
        let stats = Arc::new(StreamStats::default());
        *lock(&stats.encoder) = match encoder {
            Encoder::Nvenc => "ffmpeg, NVENC".into(),
            Encoder::X264 => "ffmpeg, x264".into(),
        };
        let stop = Arc::new(AtomicBool::new(false));

        {
            let stats = stats.clone();
            let secret = settings.url.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    stats.push_log(mask_secret(&line, &secret));
                }
            });
        }

        let start = Instant::now();
        {
            let (scenes, stop) = (scenes.clone(), stop.clone());
            // When this ends early ffmpeg does too, and says why.
            std::thread::spawn(move || serve_audio(&listener, start, &scenes, &audio, &stop));
        }

        let worker = {
            let stats = stats.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let res = frame_loop(
                    stdin,
                    &renderer,
                    &scenes,
                    &media,
                    (canvas, fps, start),
                    &stats,
                    &stop,
                );
                let status = finish(child, &stop);
                let err = match (res, status) {
                    (Err(e), _) => Some(format!("{e:#}")),
                    (Ok(()), Err(e)) => Some(e),
                    _ => None,
                };
                if let Some(e) = err.filter(|_| !stop.load(Ordering::Relaxed)) {
                    *lock(&stats.error) = Some(e);
                }
                stats.stopped.store(true, Ordering::Relaxed);
            })
        };

        Ok(Self {
            stats,
            started: start,
            stop,
            worker: Some(worker),
        })
    }

    #[cfg(windows)]
    fn start_direct(
        settings: StreamSettings,
        renderer: Renderer,
        scenes: Arc<RwLock<SceneCollection>>,
        media: Arc<Media>,
        audio: Arc<Audio>,
    ) -> Result<Self> {
        let stats = Arc::new(StreamStats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stats, stop) = (stats.clone(), stop.clone());
            std::thread::Builder::new()
                .name("stream".into())
                .spawn(move || {
                    let show = direct::Show {
                        renderer: &renderer,
                        scenes: &scenes,
                        media: &media,
                        audio: &audio,
                        stats: &stats,
                        stop: &stop,
                    };
                    let result = direct::run(&settings, &show);
                    if let Err(e) = result
                        && !stop.load(Ordering::Relaxed)
                    {
                        let e = mask_secret(&format!("{e:#}"), &settings.url);
                        stats.push_log(e.clone());
                        *lock(&stats.error) = Some(e);
                    }
                    stats.stopped.store(true, Ordering::Relaxed);
                })?
        };
        Ok(Self {
            stats,
            started: Instant::now(),
            stop,
            worker: Some(worker),
        })
    }

    #[cfg(not(windows))]
    fn start_direct(
        _: StreamSettings,
        _: Renderer,
        _: Arc<RwLock<SceneCollection>>,
        _: Arc<Media>,
        _: Arc<Audio>,
    ) -> Result<Self> {
        bail!("sans ffmpeg, seulement sous Windows")
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
            // Tests leave no trace on the computer they run on.
            if !cfg!(test)
                && let Ok(dir) = crate::config::data_dir()
            {
                // Only helps to understand a problem: without it, everything still works.
                let _ = std::fs::write(dir.join("last-stream.log"), self.report());
            }
        }
    }

    /// How it went, without the stream key: the lines were masked as they came.
    fn report(&self) -> String {
        let count = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let error = lock(&self.stats.error).clone();
        let mut lines = vec![
            format!("Direct Cast {}", env!("CARGO_PKG_VERSION")),
            format!("length: {} s", self.started.elapsed().as_secs()),
            format!("encoder: {}", lock(&self.stats.encoder)),
            format!("pictures: {}", count(&self.stats.frames)),
            format!("left out: {}", count(&self.stats.skipped)),
            format!("error: {}", error.as_deref().unwrap_or("none")),
            String::new(),
        ];
        lines.extend(lock(&self.stats.log).iter().cloned());
        lines.join("\n")
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `audio` is where the mixed sound is served (see `serve_audio`).
fn ffmpeg_args(s: &StreamSettings, encoder: Encoder, audio: SocketAddr) -> Vec<String> {
    let b = s.bitrate_kbps;
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|x| x.to_string()));
    push(&["-hide_banner", "-loglevel", "warning", "-stats_period", "5"]);
    push(&[
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s",
        &format!("{}x{}", s.canvas.width, s.canvas.height),
    ]);
    push(&["-framerate", &s.fps.to_string(), "-i", "-"]);
    push(&["-f", "f32le", "-ar", "48000", "-ac", "2"]);
    push(&["-i", &format!("tcp://{audio}")]);
    push(&["-map", "0:v", "-map", "1:a"]);
    match encoder {
        Encoder::Nvenc => push(&[
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p4",
            "-tune",
            "ll",
            "-rc",
            "cbr",
            "-bf",
            "0",
        ]),
        Encoder::X264 => push(&[
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-tune",
            "zerolatency",
            "-x264-params",
            "nal-hrd=cbr",
        ]),
    }
    push(&[
        "-pix_fmt",
        "yuv420p",
        "-profile:v",
        "high",
        "-g",
        &(s.fps * 2).to_string(),
    ]);
    push(&["-b:v", &format!("{b}k"), "-maxrate", &format!("{b}k")]);
    push(&["-bufsize", &format!("{}k", b * 2)]);
    let sound = format!("{}k", s.audio_kbps);
    push(&["-c:a", "aac", "-b:a", &sound, "-ar", "48000"]);
    push(&["-f", "flv", &s.url]);
    a
}

/// Gives ffmpeg the mixed sound of the active scene, over a connection local to this computer.
/// ffmpeg has one place for raw data, its standard input, and the picture takes it.
fn serve_audio(
    listener: &TcpListener,
    start: Instant,
    scenes: &RwLock<SceneCollection>,
    audio: &Audio,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let mut out = loop {
        match listener.accept() {
            Ok((out, _)) => break out,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    out.set_nonblocking(false)?;
    out.set_write_timeout(Some(Duration::from_secs(5)))?;
    let (mut sent, mut listener) = (0, audio::Listener::default());
    while !stop.load(Ordering::Relaxed) {
        // As many samples as the time since the first picture: sound and picture stay together.
        let due = (start.elapsed().as_secs_f64() * audio::RATE as f64) as usize;
        let inputs = read(scenes).audio_inputs();
        let mix = audio.mix(&mut listener, &inputs, due - sent);
        sent = due;
        let bytes: Vec<u8> = mix.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        out.write_all(&bytes)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn frame_loop(
    mut stdin: ChildStdin,
    renderer: &Renderer,
    scenes: &RwLock<SceneCollection>,
    media: &Media,
    (canvas, fps, start): (Canvas, u32, Instant),
    stats: &StreamStats,
    stop: &AtomicBool,
) -> Result<()> {
    let frame_dur = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut buf = Arc::new(Vec::new());
    let mut rendered_rev = 0;
    let mut moved = false;
    let mut n: u32 = 0;
    while !stop.load(Ordering::Relaxed) {
        {
            let sc = read(scenes);
            // Captures and transitions change on their own, and end with one last picture.
            let moves = sc.is_moving();
            if sc.revision != rendered_rev || moves || moved {
                renderer.show(&sc, canvas, media, Arc::make_mut(&mut buf));
                rendered_rev = sc.revision;
            }
            moved = moves;
        }
        if stdin.write_all(&buf).is_err() {
            bail!("ffmpeg s'est arrêté (voir le journal)");
        }
        n += 1;
        stats.frames.store(u64::from(n), Ordering::Relaxed);
        *lock(&stats.last_frame) = Some((u64::from(n), buf.clone()));
        // Pace against the start time, not the previous frame, so delays do not accumulate.
        if let Some(wait) = (start + frame_dur * n).checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    // Closing stdin lets ffmpeg flush and end the RTMP session cleanly.
    drop(stdin);
    Ok(())
}

fn finish(mut child: Child, stop: &AtomicBool) -> std::result::Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() || stop.load(Ordering::Relaxed) => return Ok(()),
            Ok(Some(st)) => return Err(format!("ffmpeg a quitté avec le code {:?}", st.code())),
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(encoder: Encoder) -> StreamSettings {
        StreamSettings {
            ffmpeg: Some(("ffmpeg".into(), encoder)),
            bitrate_kbps: 4000,
            canvas: Canvas::HD,
            fps: 30,
            url: "rtmp://live.twitch.tv/app/live_secret".into(),
            file: None,
            audio_kbps: 128,
            encoder: String::new(),
            tracks: false,
        }
    }

    fn args(s: &StreamSettings) -> Vec<String> {
        ffmpeg_args(
            s,
            s.ffmpeg.as_ref().unwrap().1,
            SocketAddr::from((Ipv4Addr::LOCALHOST, 4000)),
        )
    }

    fn value_after(args: &[String], flag: &str) -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1).cloned())
    }

    #[test]
    fn args_select_encoder() {
        let nv = args(&settings(Encoder::Nvenc));
        assert_eq!(value_after(&nv, "-c:v").as_deref(), Some("h264_nvenc"));
        let x = args(&settings(Encoder::X264));
        assert_eq!(value_after(&x, "-c:v").as_deref(), Some("libx264"));
    }

    #[test]
    fn args_match_canvas_and_bitrate() {
        let a = args(&settings(Encoder::Nvenc));
        assert_eq!(value_after(&a, "-s").as_deref(), Some("1280x720"));
        assert_eq!(value_after(&a, "-b:v").as_deref(), Some("4000k"));
        assert_eq!(value_after(&a, "-bufsize").as_deref(), Some("8000k"));
        assert_eq!(value_after(&a, "-g").as_deref(), Some("60"));
    }

    #[test]
    fn args_follow_canvas_and_fps() {
        let mut s = settings(Encoder::X264);
        s.canvas = Canvas {
            width: 1920,
            height: 1080,
        };
        s.fps = 60;
        let a = args(&s);
        assert_eq!(value_after(&a, "-s").as_deref(), Some("1920x1080"));
        assert_eq!(value_after(&a, "-framerate").as_deref(), Some("60"));
        assert_eq!(value_after(&a, "-g").as_deref(), Some("120"));
    }

    #[test]
    fn the_mixed_sound_is_the_second_input() {
        let a = args(&settings(Encoder::X264));
        let inputs: Vec<_> = a
            .windows(2)
            .filter(|w| w[0] == "-i")
            .map(|w| &w[1])
            .collect();
        assert_eq!(inputs, ["-", "tcp://127.0.0.1:4000"]);
        assert!(a.windows(2).any(|w| w == ["-map", "1:a"]));
    }

    #[test]
    fn args_end_with_flv_output_url() {
        let a = args(&settings(Encoder::X264));
        assert_eq!(
            &a[a.len() - 3..],
            ["-f", "flv", "rtmp://live.twitch.tv/app/live_secret"]
        );
    }

    #[test]
    fn secret_url_is_masked_in_logs() {
        let url = "rtmp://live.twitch.tv/app/live_secret";
        let masked = mask_secret(&format!("[flv] error writing to {url}"), url);
        assert!(!masked.contains("live_secret"));
        assert!(masked.contains(MASKED_URL));
        assert_eq!(mask_secret("plain", ""), "plain");
    }

    #[test]
    fn log_keeps_only_latest_lines() {
        let s = StreamStats::default();
        for i in 0..LOG_CAPACITY + 5 {
            s.push_log(i.to_string());
        }
        let log = lock(&s.log);
        assert_eq!(log.len(), LOG_CAPACITY);
        assert_eq!(log.front().map(String::as_str), Some("5"));
    }

    #[test]
    fn nvenc_kept_when_it_works() {
        assert_eq!(
            resolve_encoder(Encoder::Nvenc, || true),
            (Encoder::Nvenc, false)
        );
    }

    #[test]
    fn nvenc_falls_back_to_x264() {
        assert_eq!(
            resolve_encoder(Encoder::Nvenc, || false),
            (Encoder::X264, true)
        );
    }

    #[test]
    fn x264_never_probes_nvenc() {
        let probe = || panic!("probed");
        assert_eq!(
            resolve_encoder(Encoder::X264, probe),
            (Encoder::X264, false)
        );
    }

    #[test]
    fn nvenc_probe_fails_without_ffmpeg() {
        assert!(!nvenc_works(Path::new("no-such-ffmpeg-binary")));
    }

    #[test]
    fn a_live_scene_is_encoded_when_ffmpeg_exists() {
        use crate::scene::{CaptureDevice, Source, SourceKind};
        let Some(ffmpeg) = find_ffmpeg("") else {
            return;
        };
        let canvas = Canvas {
            width: 320,
            height: 180,
        };
        let mut sc = SceneCollection::with_test_scene();
        sc.set_canvas(canvas);
        sc.scenes[0].sources.insert(
            0,
            Source::new(
                "Mire",
                SourceKind::Capture {
                    device: CaptureDevice::TestPattern,
                },
                canvas,
            ),
        );
        let media = Arc::new(Media::default());
        media.sync_captures(canvas, 30, &sc.wanted_captures());
        let out = std::env::temp_dir().join(format!("direct-cast-{}.flv", std::process::id()));
        let settings = StreamSettings {
            ffmpeg: Some((ffmpeg, Encoder::X264)),
            bitrate_kbps: 500,
            canvas,
            fps: 30,
            url: out.display().to_string(),
            file: None,
            audio_kbps: 128,
            encoder: String::new(),
            tracks: false,
        };
        let mut stream =
            Stream::start(settings, Arc::new(RwLock::new(sc)), media, Arc::default()).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        stream.stop();
        assert!(lock(&stream.stats.error).is_none());
        assert!(stream.stats.frames.load(Ordering::Relaxed) > 30);
        let len = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        let _ = std::fs::remove_file(&out);
        assert!(len > 10_000, "only {len} bytes written");
    }
}
