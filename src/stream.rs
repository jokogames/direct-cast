//! Output: renders frames at a fixed rate and pipes them into ffmpeg, which encodes
//! (H.264 + AAC) and pushes the stream over RTMP. Audio inputs are opened by ffmpeg itself and
//! mixed there.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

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
    pub ffmpeg: PathBuf,
    pub encoder: Encoder,
    pub bitrate_kbps: u32,
    pub canvas: Canvas,
    pub fps: u32,
    /// Audio inputs to mix, with their volume (1.0 unchanged); none means a silent track.
    pub audio: Vec<(String, f32)>,
    /// Contains the stream key: never display it.
    pub url: String,
}

#[derive(Default)]
pub struct StreamStats {
    pub frames: AtomicU64,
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
    ) -> Result<Self> {
        let renderer = Renderer::new()?;
        let mut child = hidden(Command::new(&settings.ffmpeg).args(ffmpeg_args(&settings)))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("lancement de ffmpeg impossible")?;
        let stdin = child.stdin.take().context("stdin ffmpeg")?;
        let stderr = child.stderr.take().context("stderr ffmpeg")?;

        let (canvas, fps) = (settings.canvas, settings.fps);
        let stats = Arc::new(StreamStats::default());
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

        let worker = {
            let stats = stats.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let res = frame_loop(
                    stdin,
                    &renderer,
                    &scenes,
                    &media,
                    (canvas, fps),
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
            started: Instant::now(),
            stop,
            worker: Some(worker),
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn ffmpeg_args(s: &StreamSettings) -> Vec<String> {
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
    if s.audio.is_empty() {
        // Twitch expects an audio track: silence when there is no audio input.
        push(&[
            "-f",
            "lavfi",
            "-i",
            "anullsrc=channel_layout=stereo:sample_rate=48000",
        ]);
        push(&["-map", "0:v", "-map", "1:a"]);
    } else {
        for (device, _) in &s.audio {
            let input = audio_input_args(device, cfg!(windows));
            push(&input.iter().map(String::as_str).collect::<Vec<_>>());
        }
        push(&[
            "-filter_complex",
            &audio_filter(&s.audio),
            "-map",
            "0:v",
            "-map",
            "[aout]",
        ]);
    }
    match s.encoder {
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
    push(&["-c:a", "aac", "-b:a", "128k", "-ar", "48000"]);
    push(&["-f", "flv", &s.url]);
    a
}

/// The input options of one audio device.
fn audio_input_args(device: &str, windows: bool) -> Vec<String> {
    let a: Vec<&str> = if windows {
        vec!["-f", "dshow", "-audio_buffer_size", "50", "-i"]
    } else {
        vec!["-f", "pulse", "-i"]
    };
    let mut a: Vec<String> = a.into_iter().map(String::from).collect();
    a.push(if windows {
        format!("audio={device}")
    } else {
        device.to_owned()
    });
    a
}

/// Sets each input's volume, keeps it in step with the clock, and mixes them into [aout].
/// Audio inputs come after the video, so the first is input 1.
fn audio_filter(audio: &[(String, f32)]) -> String {
    let mut parts: Vec<String> = audio
        .iter()
        .enumerate()
        .map(|(i, (_, vol))| {
            format!(
                "[{}:a]aresample=48000:async=1,aformat=channel_layouts=stereo,volume={vol:.2}[a{i}]",
                i + 1
            )
        })
        .collect();
    let labels: String = (0..audio.len()).map(|i| format!("[a{i}]")).collect();
    if audio.len() == 1 {
        parts.push("[a0]anull[aout]".into());
    } else {
        parts.push(format!(
            "{labels}amix=inputs={}:normalize=0:dropout_transition=0[aout]",
            audio.len()
        ));
    }
    parts.join(";")
}

fn frame_loop(
    mut stdin: ChildStdin,
    renderer: &Renderer,
    scenes: &RwLock<SceneCollection>,
    media: &Media,
    (canvas, fps): (Canvas, u32),
    stats: &StreamStats,
    stop: &AtomicBool,
) -> Result<()> {
    let frame_dur = Duration::from_secs_f64(1.0 / f64::from(fps));
    let start = Instant::now();
    let mut buf = Arc::new(Vec::new());
    let mut rendered_rev = 0;
    let mut n: u32 = 0;
    while !stop.load(Ordering::Relaxed) {
        {
            let sc = read(scenes);
            let scene = sc.active_scene();
            // Captures change on their own: a live scene is composed every frame.
            if sc.revision != rendered_rev || scene.is_live() {
                renderer.render(scene, canvas, media, Arc::make_mut(&mut buf));
                rendered_rev = sc.revision;
            }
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
            ffmpeg: PathBuf::from("ffmpeg"),
            encoder,
            bitrate_kbps: 4000,
            canvas: Canvas::HD,
            fps: 30,
            audio: Vec::new(),
            url: "rtmp://live.twitch.tv/app/live_secret".into(),
        }
    }

    fn value_after(args: &[String], flag: &str) -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1).cloned())
    }

    #[test]
    fn args_select_encoder() {
        let nv = ffmpeg_args(&settings(Encoder::Nvenc));
        assert_eq!(value_after(&nv, "-c:v").as_deref(), Some("h264_nvenc"));
        let x = ffmpeg_args(&settings(Encoder::X264));
        assert_eq!(value_after(&x, "-c:v").as_deref(), Some("libx264"));
    }

    #[test]
    fn args_match_canvas_and_bitrate() {
        let a = ffmpeg_args(&settings(Encoder::Nvenc));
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
        let a = ffmpeg_args(&s);
        assert_eq!(value_after(&a, "-s").as_deref(), Some("1920x1080"));
        assert_eq!(value_after(&a, "-framerate").as_deref(), Some("60"));
        assert_eq!(value_after(&a, "-g").as_deref(), Some("120"));
    }

    #[test]
    fn silent_track_without_audio_inputs() {
        let a = ffmpeg_args(&settings(Encoder::X264));
        assert!(a.iter().any(|x| x.starts_with("anullsrc")));
        assert!(!a.contains(&"-filter_complex".to_string()));
    }

    #[test]
    fn audio_inputs_are_opened_and_mixed() {
        let mut s = settings(Encoder::X264);
        s.audio = vec![("Micro".into(), 1.0), ("Mixage stéréo".into(), 0.5)];
        let a = ffmpeg_args(&s);
        assert!(!a.iter().any(|x| x.starts_with("anullsrc")));
        let filter = value_after(&a, "-filter_complex").unwrap();
        assert!(filter.contains("[1:a]"));
        assert!(filter.contains("[2:a]"));
        assert!(filter.contains("volume=0.50"));
        assert!(filter.contains("amix=inputs=2"));
        let maps: Vec<_> = a
            .iter()
            .enumerate()
            .filter(|(_, x)| *x == "-map")
            .map(|(i, _)| a[i + 1].clone())
            .collect();
        assert_eq!(maps, ["0:v", "[aout]"]);
    }

    #[test]
    fn one_audio_input_is_not_mixed() {
        let f = audio_filter(&[("Micro".into(), 0.8)]);
        assert!(!f.contains("amix"));
        assert!(f.ends_with("[aout]"));
    }

    #[test]
    fn dshow_audio_input_on_windows() {
        assert_eq!(
            audio_input_args("Micro (USB)", true),
            [
                "-f",
                "dshow",
                "-audio_buffer_size",
                "50",
                "-i",
                "audio=Micro (USB)"
            ]
        );
    }

    #[test]
    fn args_end_with_flv_output_url() {
        let a = ffmpeg_args(&settings(Encoder::X264));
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
        media.sync_captures(Some(&ffmpeg), canvas, 30, &sc.wanted_captures());
        let out = std::env::temp_dir().join(format!("direct-cast-{}.flv", std::process::id()));
        let settings = StreamSettings {
            ffmpeg,
            encoder: Encoder::X264,
            bitrate_kbps: 500,
            canvas,
            fps: 30,
            audio: Vec::new(),
            url: out.display().to_string(),
        };
        let mut stream = Stream::start(settings, Arc::new(RwLock::new(sc)), media).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        stream.stop();
        assert!(lock(&stream.stats.error).is_none());
        assert!(stream.stats.frames.load(Ordering::Relaxed) > 30);
        let len = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        let _ = std::fs::remove_file(&out);
        assert!(len > 10_000, "only {len} bytes written");
    }
}
