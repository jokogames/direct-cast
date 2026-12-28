//! Pictures of a screen, by desktop duplication: no border drawn around the screen, whatever
//! the version of Windows. The cursor is added afterwards.

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows_capture::dxgi_duplication_api::{DxgiDuplicationApi, DxgiDuplicationFormat, Error};
use windows_capture::monitor::Monitor;

use super::cursor::Cursor;
use crate::media::Feed;

/// The screens: the name Windows gives each, and what to show for it.
pub fn monitors() -> Vec<(String, String)> {
    let list = Monitor::enumerate().unwrap_or_default();
    list.into_iter()
        .filter_map(|m| {
            let id = m.device_name().ok()?;
            let size = format!("{}×{}", m.width().ok()?, m.height().ok()?);
            let name = m.name().unwrap_or_else(|_| id.clone());
            Some((id, format!("{name} ({size})")))
        })
        .collect()
}

/// The screen of that name, or the main one when there is no name.
fn find(name: &str) -> Result<Monitor, String> {
    if name.is_empty() {
        return Monitor::primary().map_err(|e| e.to_string());
    }
    Monitor::enumerate()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|m| m.device_name().is_ok_and(|n| n == name))
        .ok_or_else(|| crate::lang::t("screen not connected", "écran débranché").into())
}

/// Where the screen's top left corner is on the desktop.
fn origin(monitor: &Monitor) -> (i32, i32) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a valid MONITORINFO with its size filled in; a stale handle only fails.
    let known = unsafe { GetMonitorInfoW(HMONITOR(monitor.as_raw_hmonitor()), &mut info) };
    if known.as_bool() {
        (info.rcMonitor.left, info.rcMonitor.top)
    } else {
        (0, 0)
    }
}

/// The part of a screen `region` (x, y, width, height) covers: left, top, right, bottom.
fn crop(region: Option<[i32; 4]>, width: u32, height: u32) -> [u32; 4] {
    let Some([x, y, w, h]) = region else {
        return [0, 0, width, height];
    };
    let left = x.clamp(0, width as i32 - 1);
    let top = y.clamp(0, height as i32 - 1);
    let right = x.saturating_add(w).clamp(left + 1, width as i32);
    let bottom = y.saturating_add(h).clamp(top + 1, height as i32);
    [left, top, right, bottom].map(|v| v as u32)
}

pub fn film(name: &str, region: Option<[i32; 4]>, feed: &Feed) -> Result<(), String> {
    let monitor = find(name)?;
    let corner = origin(&monitor);
    let mut screen = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
        .map_err(|e| e.to_string())?;
    let [left, top, right, bottom] = crop(region, screen.width(), screen.height());
    let (width, height) = ((right - left) as usize, (bottom - top) as usize);
    let corner = (corner.0 + left as i32, corner.1 + top as i32);

    let mut cursor = Cursor::default();
    // The screen without its cursor, kept for when only the cursor moves.
    let mut bare: Vec<u8> = Vec::new();
    let mut picture: Vec<u8> = Vec::new();
    let mut spare: Vec<u8> = Vec::new();
    let mut next = Instant::now();
    while !feed.stopped() {
        let mut changed = false;
        match screen.acquire_next_frame(feed.period().as_millis() as u32) {
            Ok(mut frame) => {
                // Zero: nothing but the cursor moved.
                if frame.frame_info().LastPresentTime != 0 || bare.is_empty() {
                    let buffer = frame
                        .buffer_crop(left, top, right, bottom)
                        .map_err(|e| e.to_string())?;
                    let pixels = buffer.as_nopadding_buffer(&mut spare);
                    bare.clear();
                    bare.extend_from_slice(&pixels[..width * height * 4]);
                    changed = true;
                }
            }
            Err(Error::Timeout) => {}
            // The resolution changed, or a full-screen program or a prompt took the screen:
            // start over.
            Err(Error::AccessLost) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        }
        changed |= cursor.update();
        if changed && !bare.is_empty() {
            picture.clone_from(&bare);
            cursor.draw(&mut picture, width, height, corner);
            feed.publish_bgra(&picture, width as u32, height as u32);
        }
        // No faster than the stream, however fast the screen changes.
        next += feed.period();
        let now = Instant::now();
        match next.checked_duration_since(now) {
            Some(rest) => std::thread::sleep(rest.min(Duration::from_millis(100))),
            None => next = now,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_region_stays_on_the_screen() {
        assert_eq!(crop(None, 1920, 1080), [0, 0, 1920, 1080]);
        assert_eq!(
            crop(Some([100, 50, 800, 600]), 1920, 1080),
            [100, 50, 900, 650]
        );
        assert_eq!(
            crop(Some([-10, 1000, 5000, 5000]), 1920, 1080),
            [0, 1000, 1920, 1080]
        );
        assert_eq!(
            crop(Some([4000, 0, 10, 10]), 1920, 1080),
            [1919, 0, 1920, 10]
        );
    }
}
