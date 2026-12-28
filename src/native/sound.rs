//! Sound, by WASAPI: microphones and other inputs, and what the computer plays.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WasapiError, WaveFormat};

use super::Com;
use crate::audio::{DESKTOP, RATE, Sink};

/// The names of the inputs.
pub fn names() -> Vec<String> {
    let _com = Com::open();
    let all = || -> Result<Vec<String>, WasapiError> {
        let devices = DeviceEnumerator::new()?.get_device_collection(Direction::Capture)?;
        let count = devices.get_nbr_devices()?;
        Ok((0..count)
            .filter_map(|i| devices.get_device_at_index(i).ok()?.get_friendlyname().ok())
            .collect())
    };
    all().unwrap_or_default()
}

pub fn listen(name: &str, sink: &Sink) -> Result<(), String> {
    let _com = Com::open();
    read(name, sink).map_err(|e| e.to_string())
}

/// Samples until stopped, or until another device becomes the one that plays.
fn read(name: &str, sink: &Sink) -> Result<(), WasapiError> {
    let devices = DeviceEnumerator::new()?;
    let playing = name == DESKTOP;
    let device = if playing {
        devices.get_default_device(Direction::Render)?
    } else {
        devices
            .get_device_collection(Direction::Capture)?
            .get_device_with_name(name)?
    };
    let id = device.get_id()?;
    let mut client = device.get_iaudioclient()?;
    // Whatever the device's own format, Windows converts.
    let format = WaveFormat::new(32, 32, SampleType::Float, RATE, 2, None);
    let mode = StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 2_000_000, // 0.2 s
    };
    // Capturing from a device that plays gives what it plays.
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    sink.working();

    let mut bytes = VecDeque::new();
    let mut looked = Instant::now();
    while !sink.stopped() {
        while capture.get_next_packet_size()?.is_some_and(|n| n > 0) {
            capture.read_from_device_to_deque(&mut bytes)?;
        }
        if !bytes.is_empty() {
            let whole = bytes.make_contiguous().as_chunks::<8>().0;
            sink.push(whole.iter().map(|b| {
                let [a, b, c, d, e, f, g, h] = *b;
                [
                    f32::from_le_bytes([a, b, c, d]),
                    f32::from_le_bytes([e, f, g, h]),
                ]
            }));
            bytes.clear();
        }
        if playing && looked.elapsed() > Duration::from_secs(2) {
            looked = Instant::now();
            if devices.get_default_device(Direction::Render)?.get_id()? != id {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    client.stop_stream()
}
