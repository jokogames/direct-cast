//! Sound, by WASAPI: microphones and other inputs, what the computer, one device or one program
//! plays, and playing what is monitored.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use wasapi::{
    AudioClient, Device, DeviceEnumerator, Direction, SampleType, SessionState, StreamMode,
    WasapiError, WaveFormat,
};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

use super::Com;
use crate::audio::{APP, DESKTOP, OUTPUT, RATE, Sample, Sink};
use crate::lang::t;

/// The names of the inputs.
pub fn microphones() -> Vec<String> {
    names(Direction::Capture)
}

/// The names of the devices that play.
pub fn outputs() -> Vec<String> {
    names(Direction::Render)
}

fn names(direction: Direction) -> Vec<String> {
    let _com = Com::open();
    let all = || -> Result<Vec<String>, WasapiError> {
        let devices = DeviceEnumerator::new()?.get_device_collection(direction)?;
        let count = devices.get_nbr_devices()?;
        Ok((0..count)
            .filter_map(|i| devices.get_device_at_index(i).ok()?.get_friendlyname().ok())
            .collect())
    };
    all().unwrap_or_default()
}

pub fn listen(name: &str, sink: &Sink) -> Result<(), String> {
    let _com = Com::open();
    let Some(app) = name.strip_prefix(APP) else {
        return read(name, sink).map_err(|e| e.to_string());
    };
    let playing = sessions().map_err(|e| e.to_string())?;
    let Some((process, _)) = playing.into_iter().find(|(_, name)| name == app) else {
        let closed = t(
            "this program plays nothing now",
            "ce programme ne joue rien en ce moment",
        );
        return Err(closed.into());
    };
    read_app(app, process, sink).map_err(|e| e.to_string())
}

/// The programs that have something to play, by the name of their file.
pub fn apps() -> Vec<String> {
    let _com = Com::open();
    let all = sessions().unwrap_or_default();
    let mut names: Vec<String> = all.into_iter().map(|(_, name)| name).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// The processes that play, whatever the device, with the name of their file.
fn sessions() -> Result<Vec<(u32, String)>, WasapiError> {
    let devices = DeviceEnumerator::new()?.get_device_collection(Direction::Render)?;
    let mut found = Vec::new();
    for i in 0..devices.get_nbr_devices()? {
        let manager = devices.get_device_at_index(i)?.get_iaudiosessionmanager()?;
        let sessions = manager.get_audiosessionenumerator()?;
        for i in 0..sessions.get_count()? {
            let session = sessions.get_session(i)?;
            if matches!(session.get_state()?, SessionState::Expired) {
                continue;
            }
            // The sounds of Windows itself belong to no program.
            if let Ok(id) = session.get_process_id()
                && id != std::process::id()
                && let Some(name) = program(id)
            {
                found.push((id, name));
            }
        }
    }
    Ok(found)
}

/// The name of the file a process runs.
fn program(id: u32) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: the buffer is as long as `len` says, and the handle is closed once.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let name = PWSTR(path.as_mut_ptr());
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, name, &mut len);
        let _ = CloseHandle(process);
        read.ok()?;
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    path.rsplit('\\').next().map(str::to_owned)
}

/// What the app asks for, whatever the device's own format: Windows converts.
fn format() -> WaveFormat {
    WaveFormat::new(32, 32, SampleType::Float, RATE, 2, None)
}

const MODE: StreamMode = StreamMode::PollingShared {
    autoconvert: true,
    buffer_duration_hns: 2_000_000, // 0.2 s
};

fn output(name: &str) -> Result<Device, WasapiError> {
    let devices = DeviceEnumerator::new()?;
    if name.is_empty() {
        return devices.get_default_device(Direction::Render);
    }
    let all = devices.get_device_collection(Direction::Render)?;
    all.get_device_with_name(name)
}

/// Plays what `next` gives for a number of samples, until it gives nothing.
pub fn play(
    device: &str,
    next: &mut dyn FnMut(usize) -> Option<Vec<Sample>>,
) -> Result<(), String> {
    let _com = Com::open();
    write(device, next).map_err(|e| e.to_string())
}

fn write(
    device: &str,
    next: &mut dyn FnMut(usize) -> Option<Vec<Sample>>,
) -> Result<(), WasapiError> {
    let mut client = output(device)?.get_iaudioclient()?;
    // Short: people hear themselves late otherwise.
    let mode = StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 400_000,
    };
    client.initialize_client(&format(), Direction::Render, mode, None)?;
    let render = client.get_audiorenderclient()?;
    client.start_stream()?;
    loop {
        let room = client.get_available_space_in_frames()? as usize;
        let Some(samples) = next(room) else {
            break;
        };
        let values = samples.as_flattened().iter();
        let bytes: Vec<u8> = values.flat_map(|v| v.to_le_bytes()).collect();
        render.write_to_device(&bytes, None)?;
        std::thread::sleep(Duration::from_millis(5));
    }
    client.stop_stream()
}

/// What one program and those it started play, until stopped or until it plays no more.
fn read_app(name: &str, process: u32, sink: &Sink) -> Result<(), WasapiError> {
    let client = AudioClient::new_application_loopback_client(process, true).join()?;
    take(client, sink, || {
        Ok(sessions()?
            .iter()
            .any(|(id, n)| *id == process && n == name))
    })
}

/// Samples until stopped, or until another device becomes the one that plays.
fn read(name: &str, sink: &Sink) -> Result<(), WasapiError> {
    let devices = DeviceEnumerator::new()?;
    let playing = name == DESKTOP;
    let device = if playing {
        devices.get_default_device(Direction::Render)?
    } else if let Some(name) = name.strip_prefix(OUTPUT) {
        output(name)?
    } else {
        devices
            .get_device_collection(Direction::Capture)?
            .get_device_with_name(name)?
    };
    let id = device.get_id()?;
    take(device.get_iaudioclient()?, sink, || {
        Ok(!playing || devices.get_default_device(Direction::Render)?.get_id()? == id)
    })
}

/// Samples until stopped, or until `goes_on`, asked now and then, says no.
fn take(
    mut client: AudioClient,
    sink: &Sink,
    goes_on: impl Fn() -> Result<bool, WasapiError>,
) -> Result<(), WasapiError> {
    // Capturing from a device that plays gives what it plays.
    client.initialize_client(&format(), Direction::Capture, MODE, None)?;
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
        if looked.elapsed() > Duration::from_secs(2) {
            looked = Instant::now();
            if !goes_on()? {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    client.stop_stream()
}
