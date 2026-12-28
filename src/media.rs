//! Pixels for raster sources: images read from disk, and captures (screen, window, webcam, test
//! pattern), each filmed on its own thread.
//!
//! Captures are shared by what they film and run for every visible capture source of every scene
//! (so switching scenes is instant). Their pictures keep their proportions and are never larger
//! than the canvas.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

use crate::scene::{Canvas, CaptureDevice, Frame, FrameSource, fit_in_box};
use crate::stream::hidden;
use crate::sync::lock;

/// Images are decoded once and kept, scaled down to at most this many pixels a side.
const IMAGE_MAX_SIDE: u32 = 3840;

/// Where a capture leaves its pictures, and learns when to stop.
#[derive(Clone)]
pub struct Feed(Arc<Shared>);

struct Shared {
    canvas: Canvas,
    fps: u32,
    latest: Mutex<Option<Arc<Frame>>>,
    error: Mutex<Option<String>>,
    stop: AtomicBool,
    resizer: Mutex<Resizer>,
}

impl Feed {
    pub fn new(canvas: Canvas, fps: u32) -> Self {
        Self(Arc::new(Shared {
            canvas,
            fps: fps.max(1),
            latest: Mutex::default(),
            error: Mutex::default(),
            stop: AtomicBool::new(false),
            resizer: Mutex::new(Resizer::new()),
        }))
    }

    pub fn canvas(&self) -> Canvas {
        self.0.canvas
    }

    pub fn fps(&self) -> u32 {
        self.0.fps
    }

    /// The time between two pictures.
    pub fn period(&self) -> Duration {
        Duration::from_secs(1) / self.0.fps
    }

    pub fn stopped(&self) -> bool {
        self.0.stop.load(Ordering::Relaxed)
    }

    fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }

    /// Waits, but not past a stop.
    pub fn pause(&self, time: Duration) {
        let end = Instant::now() + time;
        while !self.stopped() {
            let Some(rest) = end.checked_duration_since(Instant::now()) else {
                return;
            };
            std::thread::sleep(rest.min(Duration::from_millis(20)));
        }
    }

    /// Says why there is no picture; the last one is dropped.
    pub fn fail(&self, why: String) {
        *lock(&self.0.error) = Some(why);
        *lock(&self.0.latest) = None;
    }

    pub fn publish(&self, frame: Frame) {
        *lock(&self.0.latest) = Some(Arc::new(frame));
        *lock(&self.0.error) = None;
    }

    /// Publishes a picture given as BGRA without padding (alpha ignored), scaled down when it is
    /// larger than the canvas.
    pub fn publish_bgra(&self, pixels: &[u8], width: u32, height: u32) {
        let (w, h) = shrunk(width, height, self.0.canvas);
        let mut rgba = if (w, h) == (width, height) {
            pixels.to_vec()
        } else {
            let Ok(from) = ImageRef::new(width, height, pixels, PixelType::U8x4) else {
                return;
            };
            let mut to = Image::new(w, h, PixelType::U8x4);
            let options = ResizeOptions::new()
                .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
                .use_alpha(false);
            if lock(&self.0.resizer)
                .resize(&from, &mut to, &options)
                .is_err()
            {
                return;
            }
            to.into_vec()
        };
        for px in rgba.as_chunks_mut::<4>().0 {
            *px = [px[2], px[1], px[0], 255];
        }
        self.publish(Frame {
            width: w,
            height: h,
            rgba,
        });
    }
}

/// The size of a picture once it fits in the canvas; never enlarged.
fn shrunk(width: u32, height: u32, canvas: Canvas) -> (u32, u32) {
    if width <= canvas.width && height <= canvas.height {
        return (width, height);
    }
    let (cw, ch) = (canvas.width as f32, canvas.height as f32);
    let [_, _, w, h] = fit_in_box(width, height, 0.0, 0.0, cw, ch);
    ((w.round() as u32).max(1), (h.round() as u32).max(1))
}

#[derive(Default)]
pub struct Media {
    images: Mutex<HashMap<String, Result<Arc<Frame>, String>>>,
    captures: Mutex<Captures>,
}

#[derive(Default)]
struct Captures {
    canvas: Option<(Canvas, u32)>,
    running: HashMap<CaptureDevice, Capture>,
}

/// A running capture; its thread ends by itself soon after this is dropped.
struct Capture(Feed);

impl Drop for Capture {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Media {
    /// Why an image could not be shown, if it could not.
    pub fn image_error(&self, path: &str) -> Option<String> {
        self.load_image(path).err()
    }

    /// Why a capture is not delivering, if it is not.
    pub fn capture_error(&self, device: &CaptureDevice) -> Option<String> {
        lock(&self.captures)
            .running
            .get(device)
            .and_then(|c| lock(&c.0.0.error).clone())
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
    /// canvas or the frame rate changed.
    pub fn sync_captures(&self, canvas: Canvas, fps: u32, wanted: &[CaptureDevice]) {
        let mut caps = lock(&self.captures);
        if caps.canvas != Some((canvas, fps)) {
            caps.running.clear();
            caps.canvas = Some((canvas, fps));
        }
        caps.running.retain(|d, _| wanted.contains(d));
        for device in wanted {
            if !caps.running.contains_key(device) {
                let feed = Feed::new(canvas, fps);
                caps.running.insert(device.clone(), Capture(feed.clone()));
                start_capture(device.clone(), feed);
            }
        }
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
            .and_then(|c| lock(&c.0.0.latest).clone())
    }
}

fn start_capture(device: CaptureDevice, feed: Feed) {
    let on_thread = feed.clone();
    let spawned = std::thread::Builder::new()
        .name("capture".into())
        .spawn(move || match device {
            CaptureDevice::TestPattern => film_pattern(&on_thread),
            #[cfg(windows)]
            device => crate::native::film(&device, &on_thread),
            #[cfg(not(windows))]
            _ => on_thread.fail(crate::lang::t("only on Windows", "seulement sous Windows").into()),
        });
    if let Err(e) = spawned {
        feed.fail(e.to_string());
    }
}

fn film_pattern(feed: &Feed) {
    let started = Instant::now();
    while !feed.stopped() {
        feed.publish(test_pattern(feed.canvas(), started.elapsed().as_secs_f32()));
        feed.pause(feed.period());
    }
}

/// Color bars, with a light one crossing them every four seconds.
fn test_pattern(canvas: Canvas, seconds: f32) -> Frame {
    const BARS: [[u8; 3]; 8] = [
        [235, 235, 235],
        [235, 235, 16],
        [16, 235, 235],
        [16, 235, 16],
        [235, 16, 235],
        [235, 16, 16],
        [16, 16, 235],
        [16, 16, 16],
    ];
    let (width, height) = (canvas.width as usize, canvas.height as usize);
    let at = (seconds / 4.0).fract() * width as f32;
    let row: Vec<u8> = (0..width)
        .flat_map(|x| {
            let [r, g, b] = if (x as f32 - at).abs() < width as f32 / 80.0 {
                [244, 241, 234]
            } else {
                BARS[x * BARS.len() / width]
            };
            [r, g, b, 255]
        })
        .collect();
    Frame {
        width: canvas.width,
        height: canvas.height,
        rgba: row.repeat(height),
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

/// What can be captured on this computer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Devices {
    pub video: Vec<String>,
    pub audio: Vec<String>,
    /// Screens: name for Windows, name to show.
    pub monitors: Vec<(String, String)>,
    /// Titles of the open windows.
    pub windows: Vec<String>,
}

/// What there is to capture now. Audio inputs still come from ffmpeg (DirectShow).
pub fn list_devices(ffmpeg: Option<&Path>) -> Devices {
    #[cfg(windows)]
    {
        Devices {
            video: crate::native::webcams(),
            audio: ffmpeg.map(dshow_audio).unwrap_or_default(),
            monitors: crate::native::monitors(),
            windows: crate::native::windows(),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = ffmpeg;
        Devices::default()
    }
}

#[cfg(windows)]
fn dshow_audio(ffmpeg: &Path) -> Vec<String> {
    let listing = [
        "-hide_banner",
        "-list_devices",
        "true",
        "-f",
        "dshow",
        "-i",
        "dummy",
    ];
    let out = hidden(Command::new(ffmpeg).args(listing))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output();
    out.map(|o| parse_dshow_audio(&String::from_utf8_lossy(&o.stderr)))
        .unwrap_or_default()
}

/// Reads `ffmpeg -list_devices true -f dshow -i dummy`, in both the old layout (sections headed
/// "DirectShow video devices") and the new one (a "(video)" or "(audio)" tag on each line).
fn parse_dshow_audio(text: &str) -> Vec<String> {
    let mut audio: Vec<String> = Vec::new();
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
        if kind == Some(false) && !audio.contains(&name) {
            audio.push(name);
        }
    }
    audio
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let audio = parse_dshow_audio(text);
        assert_eq!(audio, vec!["Microphone (Realtek(R) Audio)"]);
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
        let audio = parse_dshow_audio(text);
        assert_eq!(audio, vec!["Mixage stéréo (Realtek)"]);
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
    fn a_test_pattern_is_filmed_until_no_longer_wanted() {
        let m = Media::default();
        let canvas = Canvas {
            width: 320,
            height: 180,
        };
        m.sync_captures(canvas, 30, &[CaptureDevice::TestPattern]);
        let frame = first_frame(&m, &CaptureDevice::TestPattern).expect("a frame");
        assert_eq!((frame.width, frame.height), (320, 180));
        assert_eq!(frame.rgba.len(), canvas.bytes());
        m.sync_captures(canvas, 30, &[]);
        assert!(m.capture(&CaptureDevice::TestPattern).is_none());
    }

    fn first_frame(m: &Media, device: &CaptureDevice) -> Option<Arc<Frame>> {
        (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(50));
            m.capture(device)
        })
    }

    #[test]
    fn pictures_are_shrunk_to_the_canvas_never_enlarged() {
        assert_eq!(shrunk(1920, 1080, Canvas::HD), (1280, 720));
        assert_eq!(shrunk(640, 480, Canvas::HD), (640, 480));
        assert_eq!(shrunk(1000, 2000, Canvas::HD), (360, 720));
    }

    #[test]
    fn bgra_becomes_opaque_rgba() {
        let feed = Feed::new(Canvas::HD, 30);
        feed.fail("before".into());
        feed.publish_bgra(&[1, 2, 3, 0], 1, 1);
        assert_eq!(lock(&feed.0.latest).as_ref().unwrap().rgba, [3, 2, 1, 255]);
        assert!(lock(&feed.0.error).is_none());
        feed.publish_bgra(&[9; 2560 * 1440 * 4], 2560, 1440);
        let frame = lock(&feed.0.latest).clone().unwrap();
        assert_eq!((frame.width, frame.height), (1280, 720));
        assert_eq!(&frame.rgba[..4], &[9, 9, 9, 255]);
    }

    /// Films this computer's screen: only when asked, a build machine may have none.
    #[test]
    #[ignore]
    fn the_real_screen_and_windows() {
        let m = Media::default();
        let screen = CaptureDevice::Screen {
            region: None,
            monitor: String::new(),
        };
        let mut wanted = vec![screen];
        let devices = list_devices(None);
        eprintln!("{devices:?}");
        if let Ok(title) = std::env::var("DIRECT_CAST_WINDOW") {
            wanted.push(CaptureDevice::Window { title });
        }
        m.sync_captures(Canvas::HD, 30, &wanted);
        for (i, device) in wanted.iter().enumerate() {
            let frame = first_frame(&m, device);
            let frame = frame.unwrap_or_else(|| panic!("{:?}", m.capture_error(device)));
            eprintln!("{}: {}x{}", device.label(), frame.width, frame.height);
            let mut pictures = 0;
            let mut last = frame.clone();
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
                if let Some(f) = m.capture(device)
                    && !Arc::ptr_eq(&f, &last)
                {
                    pictures += 1;
                    last = f;
                }
            }
            eprintln!("  {pictures} pictures in 3 s");
            let mut levels = [false; 256];
            for px in last.rgba.chunks_exact(4) {
                levels[usize::from(px[1])] = true;
            }
            let levels = levels.iter().filter(|l| **l).count();
            eprintln!("  {levels} levels of green");
            assert!(levels > 1, "a plain picture");
            if let Some(dir) = std::env::var_os("DIRECT_CAST_SHOTS") {
                image::RgbaImage::from_raw(last.width, last.height, last.rgba.clone())
                    .unwrap()
                    .save(Path::new(&dir).join(format!("capture{i}.png")))
                    .unwrap();
            }
        }
    }
}
