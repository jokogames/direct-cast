//! Pictures of a camera, by Media Foundation, which also decodes what the camera sends.

use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR,
    MF_VERSION, MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromMediaSource,
    MFEnumDeviceSources, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
    MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{PWSTR, Result};

use crate::lang::t;
use crate::media::Feed;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// COM and Media Foundation, open on this thread as long as this lives.
struct Session {
    com: bool,
}

impl Session {
    fn open() -> Result<Self> {
        // SAFETY: each successful call is undone once, on this thread, in `drop`.
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let session = Self { com };
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                if session.com {
                    CoUninitialize();
                }
                std::mem::forget(session);
                return Err(e);
            }
            Ok(session)
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: undoes what `open` did, once.
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

fn attributes() -> Result<IMFAttributes> {
    let mut out = None;
    // SAFETY: `out` receives the new object.
    unsafe { MFCreateAttributes(&mut out, 1)? };
    out.ok_or_else(windows::core::Error::empty)
}

fn cameras() -> Result<Vec<(String, IMFActivate)>> {
    let wanted = attributes()?;
    let mut cameras = Vec::new();
    // SAFETY: Windows fills an array of `count` objects, each taken out of it once before the
    // array is freed; the names are freed once copied.
    unsafe {
        wanted.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let mut list = std::ptr::null_mut();
        let mut count = 0;
        MFEnumDeviceSources(&wanted, &mut list, &mut count)?;
        for i in 0..count as usize {
            let Some(camera) = (*list.add(i)).take() else {
                continue;
            };
            let mut name = PWSTR::null();
            let mut len = 0;
            let named = camera.GetAllocatedString(
                &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                &mut name,
                &mut len,
            );
            if named.is_ok() {
                let text = name.to_string().unwrap_or_default();
                CoTaskMemFree(Some(name.0 as *const _));
                cameras.push((text, camera));
            }
        }
        CoTaskMemFree(Some(list as *const _));
    }
    Ok(cameras)
}

/// The names of the cameras.
pub fn names() -> Vec<String> {
    let Ok(_session) = Session::open() else {
        return Vec::new();
    };
    let cameras = cameras().unwrap_or_default();
    cameras.into_iter().map(|(name, _)| name).collect()
}

/// Two numbers Media Foundation packs in one.
fn pair(value: u64) -> (u32, u32) {
    ((value >> 32) as u32, value as u32)
}

/// How good a camera's picture size and rate are for a stream `height` high at `fps`: smooth
/// first, then the size nearest to the stream's.
fn score(size: (u32, u32), rate: f32, height: u32, fps: u32) -> (bool, i64) {
    let smooth = rate + 0.5 >= fps.min(30) as f32;
    (smooth, -i64::from(size.1.abs_diff(height)))
}

fn best_format(reader: &IMFSourceReader, height: u32, fps: u32) -> Option<IMFMediaType> {
    let mut best: Option<((bool, i64), IMFMediaType)> = None;
    for i in 0.. {
        // SAFETY: plain calls on a live object; the first index past the end is an error.
        let found = unsafe {
            let Ok(kind) = reader.GetNativeMediaType(VIDEO, i) else {
                break;
            };
            let size = kind.GetUINT64(&MF_MT_FRAME_SIZE).map(pair);
            let rate = kind.GetUINT64(&MF_MT_FRAME_RATE).map(pair);
            size.and_then(|s| rate.map(|r| (kind, s, r)))
        };
        let Ok((kind, size, (num, den))) = found else {
            continue;
        };
        let score = score(size, num as f32 / den.max(1) as f32, height, fps);
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, kind));
        }
    }
    best.map(|(_, kind)| kind)
}

/// Rows of `stride` bytes (last row first when negative) into rows without padding.
fn unpack(data: &[u8], stride: i32, width: usize, height: usize, out: &mut Vec<u8>) -> bool {
    let (row, step) = (width * 4, stride.unsigned_abs() as usize);
    if step < row || height == 0 || data.len() < step * (height - 1) + row {
        return false;
    }
    out.clear();
    for y in 0..height {
        let y = if stride < 0 { height - 1 - y } else { y };
        out.extend_from_slice(&data[y * step..][..row]);
    }
    true
}

pub fn film(name: &str, feed: &Feed) -> std::result::Result<(), String> {
    let _session = Session::open().map_err(|e| e.message())?;
    let camera = cameras()
        .map_err(|e| e.message())?
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, camera)| camera)
        .ok_or_else(|| t("camera not found", "caméra introuvable").to_owned())?;
    // SAFETY: plain calls on a live object.
    let source: IMFMediaSource =
        unsafe { camera.ActivateObject() }.map_err(|e| e.message().to_string())?;
    let result = read(&source, feed);
    // SAFETY: the source is not used afterwards.
    unsafe {
        let _ = source.Shutdown();
        let _ = camera.ShutdownObject();
    }
    result.map_err(|e| e.message())
}

fn read(source: &IMFMediaSource, feed: &Feed) -> Result<()> {
    let options = attributes()?;
    // SAFETY: plain calls on live objects; a locked buffer is read within the length given and
    // before it is unlocked.
    unsafe {
        options.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromMediaSource(source, &options)?;
        if let Some(kind) = best_format(&reader, feed.canvas().height, feed.fps()) {
            reader.SetCurrentMediaType(VIDEO, None, &kind)?;
        }
        let rgb = MFCreateMediaType()?;
        rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(VIDEO, None, &rgb)?;
        let given = reader.GetCurrentMediaType(VIDEO)?;
        let (width, height) = pair(given.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let stride = given
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map_or(width as i32 * 4, |s| s as i32);

        let mut picture = Vec::new();
        while !feed.stopped() {
            let mut flags = 0;
            let mut sample: Option<IMFSample> = None;
            reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            let over = MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0;
            if flags & over as u32 != 0 {
                break;
            }
            let Some(sample) = sample else {
                continue;
            };
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut len = 0;
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let bytes = std::slice::from_raw_parts(data, len as usize);
            let whole = unpack(bytes, stride, width as usize, height as usize, &mut picture);
            buffer.Unlock()?;
            if whole {
                feed.publish_bgra(&picture, width, height);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_smooth_format_near_the_stream_wins() {
        let hd30 = score((1280, 720), 30.0, 720, 60);
        assert!(hd30 > score((1920, 1080), 30.0, 720, 60));
        assert!(hd30 > score((640, 480), 30.0, 720, 60));
        assert!(score((640, 480), 29.97, 720, 30) > score((1280, 720), 10.0, 720, 30));
    }

    #[test]
    fn rows_are_unpacked_in_both_directions() {
        let data: Vec<u8> = (0..24).collect(); // 1 pixel wide, 12 bytes a row, 2 rows
        let mut out = Vec::new();
        assert!(unpack(&data, 12, 1, 2, &mut out));
        assert_eq!(out, [0, 1, 2, 3, 12, 13, 14, 15]);
        assert!(unpack(&data, -12, 1, 2, &mut out));
        assert_eq!(out, [12, 13, 14, 15, 0, 1, 2, 3]);
        assert!(!unpack(&data, 12, 1, 3, &mut out));
    }
}
