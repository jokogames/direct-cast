//! Pixels for raster sources: images read from disk, and captures (screen, window, webcam,
//! test pattern) each filmed by an ffmpeg process that writes raw RGBA frames to its stdout.
//!
//! Captures are shared by what they film, run for every visible capture source of every scene
//! (so switching scenes is instant), and always deliver frames the size of the canvas, the
//! picture letterboxed with transparent bars, so a frame's size is known before it arrives.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::scene::{Canvas, CaptureDevice, Frame, FrameSource};
use crate::stream::hidden;
use crate::sync::lock;

/// Images are decoded once and kept, scaled down to at most this many pixels a side.
const IMAGE_MAX_SIDE: u32 = 3840;

#[derive(Default)]
pub struct Media {
    images: Mutex<HashMap<String, Result<Arc<Frame>, String>>>,
    captures: Mutex<Captures>,
}

#[derive(Default)]
struct Captures {
    ffmpeg: Option<PathBuf>,
    canvas: Option<(Canvas, u32)>,
    running: HashMap<CaptureDevice, Capture>,
}

struct Capture {
    latest: Arc<Mutex<Option<Arc<Frame>>>>,
    error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = lock(&self.child).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Media {
    /// Why an image could not be shown, if it could not.
    pub fn image_error(&self, path: &str) -> Option<String> {
        self.load_image(path).err()
    }

    /// Why a capture is not delivering, if it is not.
    pub fn capture_error(&self, device: &CaptureDevice) -> Option<String> {
        let caps = lock(&self.captures);
        if caps.ffmpeg.is_none() && device.is_complete() {
            return Some("ffmpeg introuvable".into());
        }
        caps.running
            .get(device)
            .and_then(|c| lock(&c.error).clone())
    }

    /// Forgets a decoded image, so it is read again (after the file changed).
    pub fn reload_image(&self, path: &str) {
        lock(&self.images).remove(path);
    }

    fn load_image(&self, path: &str) -> Result<Arc<Frame>, String> {
        lock(&self.images)
            .entry(path.to_owned())
            .or_insert_with(|| decode_image(Path::new(path)).map(Arc::new))
            .clone()
    }

    /// Starts the captures `wanted` asks for and stops the others; restarts them all when the
    /// canvas, the frame rate or ffmpeg changed.
    pub fn sync_captures(
        &self,
        ffmpeg: Option<&Path>,
        canvas: Canvas,
        fps: u32,
        wanted: &[CaptureDevice],
    ) {
        let mut caps = lock(&self.captures);
        let ffmpeg = ffmpeg.map(Path::to_path_buf);
        if caps.ffmpeg != ffmpeg || caps.canvas != Some((canvas, fps)) {
            caps.running.clear();
            caps.ffmpeg = ffmpeg;
            caps.canvas = Some((canvas, fps));
        }
        caps.running.retain(|d, _| wanted.contains(d));
        let Some(ffmpeg) = caps.ffmpeg.clone() else {
            return;
        };
        for device in wanted {
            if !caps.running.contains_key(device) {
                let capture = start_capture(&ffmpeg, device, canvas, fps);
                caps.running.insert(device.clone(), capture);
            }
        }
    }

    /// Stops a capture so the next sync starts it again (after an error).
    pub fn restart_capture(&self, device: &CaptureDevice) {
        lock(&self.captures).running.remove(device);
    }
}

impl FrameSource for Media {
    fn image(&self, path: &str) -> Option<Arc<Frame>> {
        self.load_image(path).ok()
    }

    fn capture(&self, device: &CaptureDevice) -> Option<Arc<Frame>> {
        let caps = lock(&self.captures);
        caps.running
            .get(device)
            .and_then(|c| lock(&c.latest).clone())
    }
}

fn decode_image(path: &Path) -> Result<Frame, String> {
    if path.as_os_str().is_empty() {
        return Err("aucun fichier choisi".into());
    }
    let img = image::open(path).map_err(|e| format!("image illisible : {e}"))?;
    let img = if img.width().max(img.height()) > IMAGE_MAX_SIDE {
        img.thumbnail(IMAGE_MAX_SIDE, IMAGE_MAX_SIDE)
    } else {
        img
    };
    let rgba = img.into_rgba8();
    Ok(Frame {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

/// The ffmpeg input options for a device; `windows` picks the Windows grabbers.
fn input_args_for(device: &CaptureDevice, fps: u32, windows: bool) -> Result<Vec<String>, String> {
    let rate = fps.to_string();
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    Ok(match (device, windows) {
        (CaptureDevice::TestPattern, _) => s(&[
            "-re",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size=1280x720:rate={fps}"),
        ]),
        (CaptureDevice::Screen { region }, true) => {
            let mut a = s(&["-f", "gdigrab", "-framerate", &rate]);
            if let Some([x, y, w, h]) = region {
                a.extend(s(&[
                    "-offset_x",
                    &x.to_string(),
                    "-offset_y",
                    &y.to_string(),
                    "-video_size",
                    &format!("{w}x{h}"),
                ]));
            }
            a.extend(s(&["-i", "desktop"]));
            a
        }
        (CaptureDevice::Screen { region }, false) => {
            let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
            let mut a = s(&["-f", "x11grab", "-framerate", &rate]);
            let input = match region {
                Some([x, y, w, h]) => {
                    a.extend(s(&["-video_size", &format!("{w}x{h}")]));
                    format!("{display}+{x},{y}")
                }
                None => display,
            };
            a.extend(s(&["-i", &input]));
            a
        }
        (CaptureDevice::Window { title }, true) => s(&[
            "-f",
            "gdigrab",
            "-framerate",
            &rate,
            "-i",
            &format!("title={title}"),
        ]),
        (CaptureDevice::Window { .. }, false) => {
            return Err("la capture de fenêtre n'existe que sous Windows".into());
        }
        (CaptureDevice::Webcam { name }, true) => s(&[
            "-f",
            "dshow",
            "-rtbufsize",
            "64M",
            "-i",
            &format!("video={name}"),
        ]),
        (CaptureDevice::Webcam { name }, false) => s(&["-f", "v4l2", "-i", name]),
    })
}

/// The whole command line of a capture: its input, then raw RGBA frames the size of the canvas.
pub fn capture_args(
    device: &CaptureDevice,
    canvas: Canvas,
    fps: u32,
    windows: bool,
) -> Result<Vec<String>, String> {
    let (w, h) = (canvas.width, canvas.height);
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin"]
        .iter()
        .map(|x| x.to_string())
        .collect();
    a.extend(input_args_for(device, fps, windows)?);
    let filter = format!(
        "fps={fps},scale={w}:{h}:force_original_aspect_ratio=decrease,format=rgba,\
         pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0"
    );
    a.extend(
        [
            "-an", "-vf", &filter, "-f", "rawvideo", "-pix_fmt", "rgba", "-",
        ]
        .iter()
        .map(|x| x.to_string()),
    );
    Ok(a)
}

fn start_capture(ffmpeg: &Path, device: &CaptureDevice, canvas: Canvas, fps: u32) -> Capture {
    let capture = Capture {
        latest: Arc::default(),
        error: Arc::default(),
        stop: Arc::default(),
        child: Arc::default(),
    };
    let args = match capture_args(device, canvas, fps, cfg!(windows)) {
        Ok(a) => a,
        Err(e) => {
            *lock(&capture.error) = Some(e);
            return capture;
        }
    };
    let spawned = hidden(Command::new(ffmpeg).args(&args))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            *lock(&capture.error) = Some(format!("lancement de ffmpeg impossible : {e}"));
            return capture;
        }
    };
    let (Some(mut stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        *lock(&capture.error) = Some("ffmpeg sans sortie".into());
        return capture;
    };
    *lock(&capture.child) = Some(child);

    let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
    {
        let tail = tail.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut t = lock(&tail);
                if t.len() >= 4 {
                    t.pop_front();
                }
                t.push_back(line);
            }
        });
    }
    {
        let latest = capture.latest.clone();
        let error = capture.error.clone();
        let stop = capture.stop.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; canvas.bytes()];
            while !stop.load(Ordering::Relaxed) {
                if stdout.read_exact(&mut buf).is_err() {
                    break;
                }
                *lock(&latest) = Some(Arc::new(Frame {
                    width: canvas.width,
                    height: canvas.height,
                    rgba: buf.clone(),
                }));
            }
            if !stop.load(Ordering::Relaxed) {
                // Let the stderr reader catch up before quoting it.
                std::thread::sleep(std::time::Duration::from_millis(200));
                let why = lock(&tail).iter().cloned().collect::<Vec<_>>().join(" ");
                *lock(&error) = Some(if why.is_empty() {
                    "la capture s'est arrêtée".into()
                } else {
                    format!("la capture s'est arrêtée : {why}")
                });
            }
        });
    }
    capture
}

/// Video and audio inputs ffmpeg can open on this system.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Devices {
    pub video: Vec<String>,
    pub audio: Vec<String>,
}

/// Asks ffmpeg for the cameras and audio inputs (DirectShow on Windows; elsewhere the V4L2
/// cameras and the PulseAudio default input).
pub fn list_devices(ffmpeg: &Path) -> Devices {
    if cfg!(windows) {
        let out = hidden(Command::new(ffmpeg).args([
            "-hide_banner",
            "-list_devices",
            "true",
            "-f",
            "dshow",
            "-i",
            "dummy",
        ]))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output();
        match out {
            Ok(o) => parse_dshow_devices(&String::from_utf8_lossy(&o.stderr)),
            Err(_) => Devices::default(),
        }
    } else {
        let mut video: Vec<String> = std::fs::read_dir("/dev")
            .map(|d| {
                d.filter_map(Result::ok)
                    .map(|e| e.path().display().to_string())
                    .filter(|p| p.starts_with("/dev/video"))
                    .collect()
            })
            .unwrap_or_default();
        video.sort();
        Devices {
            video,
            audio: vec!["default".into()],
        }
    }
}

/// Reads `ffmpeg -list_devices true -f dshow -i dummy`, in both the old layout (sections headed
/// "DirectShow video devices") and the new one (a "(video)" or "(audio)" tag on each line).
pub fn parse_dshow_devices(text: &str) -> Devices {
    let mut d = Devices::default();
    let mut section: Option<bool> = None; // Some(true) video, Some(false) audio
    for line in text.lines() {
        if line.contains("Alternative name") {
            continue;
        }
        if line.contains("DirectShow video devices") {
            section = Some(true);
            continue;
        }
        if line.contains("DirectShow audio devices") {
            section = Some(false);
            continue;
        }
        let Some(start) = line.find('"') else {
            continue;
        };
        let rest = &line[start + 1..];
        let Some(end) = rest.find('"') else {
            continue;
        };
        let name = rest[..end].to_owned();
        let after = &rest[end + 1..];
        let kind = if after.contains("(video)") {
            Some(true)
        } else if after.contains("(audio)") {
            Some(false)
        } else if after.contains("(none)") {
            None
        } else {
            section
        };
        let list = match kind {
            Some(true) => &mut d.video,
            Some(false) => &mut d.audio,
            None => continue,
        };
        if !list.contains(&name) {
            list.push(name);
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value_after(args: &[String], flag: &str) -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1).cloned())
    }

    #[test]
    fn captures_end_with_raw_rgba_at_canvas_size() {
        let a = capture_args(&CaptureDevice::TestPattern, Canvas::HD, 30, true).unwrap();
        assert_eq!(
            &a[a.len() - 5..],
            ["-f", "rawvideo", "-pix_fmt", "rgba", "-"]
        );
        let vf = value_after(&a, "-vf").unwrap();
        assert!(vf.starts_with("fps=30,scale=1280:720:force_original_aspect_ratio=decrease"));
        assert!(vf.contains("pad=1280:720"));
    }

    #[test]
    fn screen_region_uses_gdigrab_offsets_on_windows() {
        let dev = CaptureDevice::Screen {
            region: Some([100, 50, 800, 600]),
        };
        let a = input_args_for(&dev, 60, true).unwrap();
        assert_eq!(value_after(&a, "-f").as_deref(), Some("gdigrab"));
        assert_eq!(value_after(&a, "-offset_x").as_deref(), Some("100"));
        assert_eq!(value_after(&a, "-video_size").as_deref(), Some("800x600"));
        assert_eq!(value_after(&a, "-framerate").as_deref(), Some("60"));
        assert_eq!(a.last().map(String::as_str), Some("desktop"));
    }

    #[test]
    fn window_and_webcam_inputs_on_windows() {
        let w = input_args_for(
            &CaptureDevice::Window {
                title: "Bloc-notes".into(),
            },
            30,
            true,
        )
        .unwrap();
        assert_eq!(w.last().map(String::as_str), Some("title=Bloc-notes"));
        let c = input_args_for(
            &CaptureDevice::Webcam {
                name: "HD Webcam".into(),
            },
            30,
            true,
        )
        .unwrap();
        assert_eq!(value_after(&c, "-f").as_deref(), Some("dshow"));
        assert_eq!(c.last().map(String::as_str), Some("video=HD Webcam"));
    }

    #[test]
    fn window_capture_is_refused_off_windows() {
        let dev = CaptureDevice::Window { title: "x".into() };
        assert!(input_args_for(&dev, 30, false).is_err());
    }

    #[test]
    fn dshow_listing_new_layout() {
        let text = r#"
[dshow @ 000001] "Integrated Camera" (video)
[dshow @ 000001]   Alternative name "@device_pnp_\\?\usb#vid"
[dshow @ 000001] "OBS Virtual Camera" (none)
[dshow @ 000001] "Microphone (Realtek(R) Audio)" (audio)
[dshow @ 000001]   Alternative name "@device_cm_{33D9A762}\wave_{1}"
dummy: Immediate exit requested
"#;
        let d = parse_dshow_devices(text);
        assert_eq!(d.video, vec!["Integrated Camera"]);
        assert_eq!(d.audio, vec!["Microphone (Realtek(R) Audio)"]);
    }

    #[test]
    fn dshow_listing_old_layout() {
        let text = r#"
[dshow @ 0x1] DirectShow video devices (some may be both video and audio devices)
[dshow @ 0x1]  "HD Webcam"
[dshow @ 0x1]     Alternative name "@device_pnp_x"
[dshow @ 0x1] DirectShow audio devices
[dshow @ 0x1]  "Mixage stéréo (Realtek)"
"#;
        let d = parse_dshow_devices(text);
        assert_eq!(d.video, vec!["HD Webcam"]);
        assert_eq!(d.audio, vec!["Mixage stéréo (Realtek)"]);
    }

    #[test]
    fn missing_image_reports_an_error_and_draws_nothing() {
        let m = Media::default();
        assert!(m.image("no/such/file.png").is_none());
        assert!(m.image_error("no/such/file.png").is_some());
        assert!(m.image_error("").is_some());
    }

    #[test]
    fn image_is_decoded_to_rgba() {
        let dir = std::env::temp_dir().join(format!("direct-cast-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pixel.png");
        image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 128]))
            .save(&path)
            .unwrap();
        let m = Media::default();
        let f = m.image(&path.display().to_string()).unwrap();
        assert_eq!((f.width, f.height), (3, 2));
        assert_eq!(&f.rgba[0..4], &[10, 20, 30, 128]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_pattern_capture_delivers_frames_when_ffmpeg_exists() {
        let Some(ffmpeg) = crate::stream::find_ffmpeg("") else {
            return;
        };
        let m = Media::default();
        let canvas = Canvas {
            width: 320,
            height: 180,
        };
        m.sync_captures(Some(&ffmpeg), canvas, 30, &[CaptureDevice::TestPattern]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let frame = loop {
            if let Some(f) = m.capture(&CaptureDevice::TestPattern) {
                break f;
            }
            assert!(std::time::Instant::now() < deadline, "no frame");
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert_eq!((frame.width, frame.height), (320, 180));
        assert_eq!(frame.rgba.len(), canvas.bytes());
        m.sync_captures(Some(&ffmpeg), canvas, 30, &[]);
        assert!(m.capture(&CaptureDevice::TestPattern).is_none());
    }
}
