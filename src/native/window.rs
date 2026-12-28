//! Pictures of a window, by Windows Graphics Capture: right even when other windows cover it.

use std::time::{Duration, Instant};

use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

use crate::lang::t;
use crate::media::Feed;

/// The titles of the open windows, sorted.
pub fn titles() -> Vec<String> {
    let mut titles: Vec<String> = Window::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter(Window::is_valid)
        .filter_map(|w| w.title().ok())
        .filter(|title| !title.trim().is_empty() && title != "Program Manager")
        .collect();
    titles.sort_by_key(|title| title.to_lowercase());
    titles.dedup();
    titles
}

/// The window with that title, else the first one whose title contains it.
fn find(title: &str) -> Option<Window> {
    let windows = Window::enumerate().ok()?;
    let named: Vec<(Window, String)> = windows
        .into_iter()
        .filter(Window::is_valid)
        .filter_map(|w| w.title().ok().map(|name| (w, name)))
        .collect();
    let exact = named.iter().find(|(_, name)| name == title);
    exact
        .or_else(|| named.iter().find(|(_, name)| name.contains(title)))
        .map(|(w, _)| *w)
}

struct Handler {
    feed: Feed,
    next: Instant,
    spare: Vec<u8>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Feed;
    type Error = String;

    fn new(ctx: Context<Feed>) -> Result<Self, String> {
        Ok(Self {
            feed: ctx.flags,
            next: Instant::now(),
            spare: Vec::new(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        control: InternalCaptureControl,
    ) -> Result<(), String> {
        if self.feed.stopped() {
            control.stop();
            return Ok(());
        }
        // No faster than the stream; a little early is fine, or every other frame is lost.
        let now = Instant::now();
        if now + self.feed.period() / 4 < self.next {
            return Ok(());
        }
        self.next = (self.next + self.feed.period()).max(now);
        let buffer = frame.buffer().map_err(|e| e.to_string())?;
        let (width, height) = (buffer.width(), buffer.height());
        let pixels = buffer.as_nopadding_buffer(&mut self.spare);
        self.feed.publish_bgra(pixels, width, height);
        Ok(())
    }
}

pub fn film(title: &str, feed: &Feed) -> Result<(), String> {
    let window =
        find(title).ok_or_else(|| t("window not found", "fenêtre introuvable").to_owned())?;
    // Windows 10 always draws its yellow border around a captured window.
    let border = match GraphicsCaptureApi::is_border_settings_supported() {
        Ok(true) => DrawBorderSettings::WithoutBorder,
        _ => DrawBorderSettings::Default,
    };
    let settings = Settings::new(
        window,
        CursorCaptureSettings::Default,
        border,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        feed.clone(),
    );
    let capture = Handler::start_free_threaded(settings).map_err(|e| e.to_string())?;
    while !feed.stopped() && !capture.is_finished() {
        feed.pause(Duration::from_millis(100));
    }
    let closed = !feed.stopped();
    capture.stop().map_err(|e| e.to_string())?;
    if closed {
        return Err(t("the window was closed", "la fenêtre a été fermée").into());
    }
    Ok(())
}
