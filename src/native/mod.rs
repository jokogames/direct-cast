//! What Windows gives directly: pictures of the screens, the windows and the cameras.
//!
//! The only place of the app with `unsafe`: every call into Windows stays in this module, behind
//! functions that are safe to call. Each capture runs on its own thread until its `Feed` is
//! stopped, starts again by itself after a problem, and leaves its latest picture in the `Feed`.

mod cursor;
mod screen;
mod webcam;
mod window;

use std::time::Duration;

use crate::media::Feed;
use crate::scene::CaptureDevice;

pub use screen::monitors;
pub use webcam::names as webcams;
pub use window::titles as windows;

/// How long to wait before trying again what failed.
const RETRY: Duration = Duration::from_secs(1);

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
