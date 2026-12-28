//! What Windows gives directly: pictures of the screens, the windows and the cameras, sound,
//! and the encoders that compress them.
//!
//! The only place of the app with `unsafe`: every call into Windows stays in this module, behind
//! functions that are safe to call. Each capture runs on its own thread until its `Feed` is
//! stopped, starts again by itself after a problem, and leaves its latest picture in the `Feed`.

mod cursor;
mod encode;
mod hotkeys;
mod screen;
mod sound;
mod webcam;
mod window;

use std::time::Duration;

use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::audio::Sink;
use crate::media::Feed;
use crate::scene::CaptureDevice;

pub use encode::{AAC_CONFIG, Encoded, SoundEncoder, VideoEncoder, video_encoders};
pub use hotkeys::{Hotkeys, Pressed};
pub use screen::monitors;
pub use sound::{apps as playing_apps, microphones, outputs, play};
pub use webcam::names as webcams;
pub use window::titles as windows;

/// How long to wait before trying again what failed.
const RETRY: Duration = Duration::from_secs(1);

/// The date and time here, fit for the name of a file.
pub fn local_time() -> String {
    // SAFETY: only reads the clock.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Films `device` until the feed is stopped.
pub fn film(device: &CaptureDevice, feed: &Feed) {
    while !feed.stopped() {
        let result = match device {
            CaptureDevice::Screen { region, monitor } => screen::film(monitor, *region, feed),
            CaptureDevice::Window { title } => window::film(title, feed),
            CaptureDevice::Webcam { name } => webcam::film(name, feed),
            CaptureDevice::TestPattern => return,
        };
        if let Err(why) = result {
            feed.fail(why);
        }
        feed.pause(RETRY);
    }
}

/// Listens to the audio input `name` until the sink is stopped.
pub fn listen(name: &str, sink: &Sink) {
    while !sink.stopped() {
        if let Err(why) = sound::listen(name, sink) {
            sink.fail(why);
        }
        sink.pause(RETRY);
    }
}

/// COM, open on this thread as long as this lives.
struct Com(bool);

impl Com {
    fn open() -> Self {
        // SAFETY: undone once, on this thread, in `drop`, if it succeeded.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: undoes the successful call of `open`.
            unsafe { CoUninitialize() };
        }
    }
}

/// COM and Media Foundation, open on this thread as long as this lives.
struct Session {
    _com: Com,
}

impl Session {
    fn open() -> windows::core::Result<Self> {
        let com = Com::open();
        // SAFETY: undone once, on this thread, in `drop`.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(Self { _com: com })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: undoes what `open` did, once; COM is closed after.
        unsafe {
            let _ = MFShutdown();
        }
    }
}
