//! Compressing pictures (H.264) and sound (AAC) with the encoders of Windows: the graphics
//! card's when there is one, Microsoft's otherwise.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{Error, GUID, Interface, PWSTR, Result};

use super::Session;
use crate::audio::{RATE, Sample};
use crate::scene::Canvas;

/// Media Foundation counts time in units of 100 ns.
const SECOND: i64 = 10_000_000;
/// How long a graphics card may take for one picture before it counts as stuck.
const STUCK: Duration = Duration::from_secs(3);
/// What decoders must know about the sound: AAC-LC, 48 kHz, stereo.
pub const AAC_CONFIG: [u8; 2] = [0x11, 0x90];

/// A compressed picture or piece of sound.
pub struct Encoded {
    pub time: Duration,
    pub data: Vec<u8>,
}

/// An encoder of Windows: raw in, compressed out.
struct Encoder {
    /// As its maker calls it.
    name: String,
    transform: IMFTransform,
    /// Graphics cards work on their own and say through events when they want or have something.
    events: Option<IMFMediaEventGenerator>,
    /// How many inputs were asked for and not given yet.
    wanted: usize,
    /// Closed last.
    _session: Session,
}

impl Encoder {
    /// The first encoder that accepts `prepare`, among those called `wanted` if it is given.
    fn find(
        category: GUID,
        output: MFT_REGISTER_TYPE_INFO,
        flags: MFT_ENUM_FLAG,
        wanted: Option<&str>,
        prepare: impl Fn(&IMFTransform) -> Result<()>,
    ) -> Result<Self> {
        let session = Session::open()?;
        let mut last = Error::from(MF_E_TOPO_CODEC_NOT_FOUND);
        for found in enumerate(category, output, flags)? {
            let name = name(&found);
            if wanted.is_some_and(|w| w != name) {
                continue;
            }
            match Self::start(&found, &prepare) {
                Ok((transform, events)) => {
                    return Ok(Self {
                        name,
                        transform,
                        events,
                        wanted: 0,
                        _session: session,
                    });
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn start(
        found: &IMFActivate,
        prepare: &impl Fn(&IMFTransform) -> Result<()>,
    ) -> Result<(IMFTransform, Option<IMFMediaEventGenerator>)> {
        // SAFETY: plain calls on live objects.
        unsafe {
            let transform: IMFTransform = found.ActivateObject()?;
            let on_its_own = transform
                .GetAttributes()
                .and_then(|a| {
                    let on_its_own = a.GetUINT32(&MF_TRANSFORM_ASYNC)? != 0;
                    a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                    Ok(on_its_own)
                })
                .unwrap_or(false);
            let events = if on_its_own {
                Some(transform.cast()?)
            } else {
                None
            };
            prepare(&transform)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok((transform, events))
        }
    }

    /// Gives one input and takes every output there is, usually that of an input given before.
    fn encode(&mut self, input: &IMFSample) -> Result<Vec<Encoded>> {
        let mut out = Vec::new();
        if self.events.is_some() {
            let start = Instant::now();
            loop {
                self.follow_events(&mut out)?;
                if self.wanted > 0 {
                    break;
                }
                if start.elapsed() > STUCK {
                    return Err(Error::new(E_FAIL, "the encoder is stuck"));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            self.wanted -= 1;
            // SAFETY: a live transform that asked for an input.
            unsafe { self.transform.ProcessInput(0, input, 0)? };
            self.follow_events(&mut out)?;
        } else {
            // SAFETY: a live transform, emptied after every input.
            unsafe { self.transform.ProcessInput(0, input, 0)? };
            while let Some(piece) = self.output()? {
                out.push(piece);
            }
        }
        Ok(out)
    }

    fn follow_events(&mut self, out: &mut Vec<Encoded>) -> Result<()> {
        while let Some(events) = &self.events {
            // SAFETY: plain calls on live objects.
            let kind = unsafe {
                match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(event) => MF_EVENT_TYPE(event.GetType()? as i32),
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                    Err(e) => return Err(e),
                }
            };
            if kind == METransformNeedInput {
                self.wanted += 1;
            } else if kind == METransformHaveOutput {
                out.extend(self.output()?);
            }
        }
        Ok(())
    }

    /// The next compressed piece, if one is ready.
    fn output(&self) -> Result<Option<Encoded>> {
        // SAFETY: the sample put in `buffers`, ours or the transform's, is taken out of it once
        // whatever happens; everything else is plain calls on live objects.
        unsafe {
            loop {
                let info = self.transform.GetOutputStreamInfo(0)?;
                let gives =
                    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
                let ours = if info.dwFlags & gives as u32 == 0 {
                    let sample = MFCreateSample()?;
                    sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1))?)?;
                    Some(sample)
                } else {
                    None
                };
                let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(ours),
                    ..Default::default()
                }];
                let mut status = 0;
                let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
                let [mut buffer] = buffers;
                let sample = ManuallyDrop::take(&mut buffer.pSample);
                drop(ManuallyDrop::take(&mut buffer.pEvents));
                match result {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    // The encoder settled the details of what it gives: agree, and ask again.
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        let settled = self.transform.GetOutputAvailableType(0, 0)?;
                        self.transform.SetOutputType(0, &settled, 0)?;
                        if self.events.is_some() {
                            return Ok(None); // another event will say when
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                }
                let Some(sample) = sample else {
                    return Ok(None);
                };
                let time = sample.GetSampleTime()?.max(0) as u64;
                return Ok(Some(Encoded {
                    time: Duration::from_nanos(time * 100),
                    data: contents(&sample)?,
                }));
            }
        }
    }
}

impl Encoder {
    /// Lets an encoder that works on its own finish: closing it while it works can crash.
    fn finish(&mut self) -> Result<()> {
        let Some(events) = &self.events else {
            return Ok(());
        };
        let start = Instant::now();
        // SAFETY: plain calls on live objects.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
            while start.elapsed() < STUCK {
                match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(event) => {
                        let kind = MF_EVENT_TYPE(event.GetType()? as i32);
                        if kind == METransformHaveOutput {
                            self.output()?;
                        } else if kind == METransformDrainComplete {
                            break;
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => return Err(e),
                }
            }
            // It keeps threads until told.
            self.transform.cast::<IMFShutdown>()?.Shutdown()
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // Failing changes nothing: it is being thrown away.
        let _ = self.finish();
    }
}

fn enumerate(
    category: GUID,
    output: MFT_REGISTER_TYPE_INFO,
    flags: MFT_ENUM_FLAG,
) -> Result<Vec<IMFActivate>> {
    let flags = flags | MFT_ENUM_FLAG_SORTANDFILTER;
    let mut list = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: Windows fills an array of `count` objects, each taken out of it once before the
    // array is freed.
    unsafe {
        MFTEnumEx(category, flags, None, Some(&output), &mut list, &mut count)?;
        let found = (0..count as usize)
            .filter_map(|i| list.add(i).read())
            .collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(found)
    }
}

/// What the maker of an encoder calls it.
fn name(found: &IMFActivate) -> String {
    let (mut text, mut len) = (PWSTR::null(), 0);
    // SAFETY: Windows gives a string that ends with a zero, freed once after it is copied.
    unsafe {
        let key = &MFT_FRIENDLY_NAME_Attribute;
        if found.GetAllocatedString(key, &mut text, &mut len).is_err() {
            return String::new();
        }
        let name = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast()));
        name
    }
}

const H264: MFT_REGISTER_TYPE_INFO = MFT_REGISTER_TYPE_INFO {
    guidMajorType: MFMediaType_Video,
    guidSubtype: MFVideoFormat_H264,
};

/// The video encoders of this computer, the graphics cards' first.
pub fn video_encoders() -> Vec<String> {
    let all = || -> Result<Vec<String>> {
        let _session = Session::open()?;
        let mut names = Vec::new();
        for flags in [MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SYNCMFT] {
            let found = enumerate(MFT_CATEGORY_VIDEO_ENCODER, H264, flags)?;
            names.extend(found.iter().map(name).filter(|n| !n.is_empty()));
        }
        Ok(names)
    };
    all().unwrap_or_default()
}

/// The bytes of a sample.
fn contents(sample: &IMFSample) -> Result<Vec<u8>> {
    let mut data = std::ptr::null_mut();
    let mut len = 0;
    // SAFETY: the buffer holds `len` bytes at `data` until it is unlocked.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

/// A sample of `len` bytes written by `fill`.
fn sample(len: usize, time: i64, duration: i64, fill: impl FnOnce(&mut [u8])) -> Result<IMFSample> {
    let mut data = std::ptr::null_mut();
    // SAFETY: the buffer has room for `len` bytes at `data` until it is unlocked; they are
    // zeroed before being seen as a slice.
    unsafe {
        let buffer = MFCreateMemoryBuffer(len as u32)?;
        buffer.Lock(&mut data, None, None)?;
        data.write_bytes(0, len);
        fill(std::slice::from_raw_parts_mut(data, len));
        buffer.Unlock()?;
        buffer.SetCurrentLength(len as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}

fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

pub struct VideoEncoder {
    encoder: Encoder,
    canvas: Canvas,
    fps: u32,
    /// The graphics card does the work.
    pub hardware: bool,
    /// What was compressed while opening, given with the next picture.
    first: Vec<Encoded>,
}

impl VideoEncoder {
    /// The encoder called `wanted` if it works. Otherwise, or when `wanted` is empty, the graphics
    /// card's if there is a working one, else the processor's. Pictures must then have a time
    /// above zero.
    pub fn new(canvas: Canvas, fps: u32, kbps: u32, wanted: &str) -> Result<Self> {
        let open = |hardware, wanted: Option<&str>| -> Result<Self> {
            let flags = if hardware {
                MFT_ENUM_FLAG_HARDWARE
            } else {
                MFT_ENUM_FLAG_SYNCMFT
            };
            let encoder = Encoder::find(MFT_CATEGORY_VIDEO_ENCODER, H264, flags, wanted, |t| {
                set_up_video(t, canvas, fps, kbps)
            })?;
            let mut video = Self {
                encoder,
                canvas,
                fps,
                hardware,
                first: Vec::new(),
            };
            if hardware {
                // A card may accept everything and then fail: only a picture tells. This one starts
                // the stream, black, rather than being taken back out of the encoder.
                let black = vec![0; canvas.width as usize * canvas.height as usize * 4];
                video.first = video.encode(&black, Duration::ZERO)?;
            }
            Ok(video)
        };
        let mut asked = Err(Error::from(MF_E_TOPO_CODEC_NOT_FOUND));
        if !wanted.is_empty() {
            asked = open(true, Some(wanted)).or_else(|_| open(false, Some(wanted)));
        }
        asked
            .or_else(|_| open(true, None))
            .or_else(|_| open(false, None))
    }

    /// As its maker calls it.
    pub fn name(&self) -> &str {
        &self.encoder.name
    }

    /// Compresses an RGBA picture of the size of the canvas.
    pub fn encode(&mut self, rgba: &[u8], time: Duration) -> Result<Vec<Encoded>> {
        let (w, h) = (self.canvas.width as usize, self.canvas.height as usize);
        let time = (time.as_nanos() / 100) as i64;
        let duration = SECOND / i64::from(self.fps);
        let input = sample(w * h * 3 / 2, time, duration, |nv12| {
            crate::h264::to_nv12(rgba, w, nv12);
        })?;
        let mut out = std::mem::take(&mut self.first);
        out.extend(self.encoder.encode(&input)?);
        Ok(out)
    }
}

fn set_up_video(t: &IMFTransform, canvas: Canvas, fps: u32, kbps: u32) -> Result<()> {
    let size = pair(canvas.width, canvas.height);
    let kind = |format: &GUID| -> Result<IMFMediaType> {
        // SAFETY: plain calls on a new object.
        unsafe {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, format)?;
            kind.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            kind.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
            kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            // The colours `to_nv12` makes: those of HD video.
            kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            kind.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            kind.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            Ok(kind)
        }
    };
    let bits = kbps * 1000;
    // SAFETY: plain calls on live objects.
    unsafe {
        if let Ok(codec) = t.cast::<ICodecAPI>() {
            // Twitch wants a constant rate, and a whole picture every 2 seconds.
            for (what, value) in [
                (
                    CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_CBR.0 as u32,
                ),
                (CODECAPI_AVEncCommonMeanBitRate, bits),
                (CODECAPI_AVEncMPVGOPSize, fps * 2),
                (CODECAPI_AVEncMPVDefaultBPictureCount, 0),
            ] {
                // Not every encoder knows them all.
                let _ = codec.SetValue(&what, &VARIANT::from(value));
            }
        }
        let output = kind(&MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, bits)?;
        output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        t.SetOutputType(0, &output, 0)?;
        t.SetInputType(0, &kind(&MFVideoFormat_NV12)?, 0)
    }
}

pub struct SoundEncoder {
    encoder: Encoder,
    /// Samples given so far: they are the clock.
    given: usize,
}

impl SoundEncoder {
    pub fn new(kbps: u32) -> Result<Self> {
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Audio,
            guidSubtype: MFAudioFormat_AAC,
        };
        let encoder = Encoder::find(
            MFT_CATEGORY_AUDIO_ENCODER,
            output,
            MFT_ENUM_FLAG_SYNCMFT,
            None,
            |t| set_up_sound(t, kbps),
        )?;
        Ok(Self { encoder, given: 0 })
    }

    /// Compresses the samples that follow those already given.
    pub fn encode(&mut self, samples: &[Sample]) -> Result<Vec<Encoded>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let time = |n: usize| n as i64 * SECOND / RATE as i64;
        let (from, to) = (time(self.given), time(self.given + samples.len()));
        self.given += samples.len();
        let input = sample(samples.len() * 4, from, to - from, |bytes| {
            for (out, v) in bytes
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(samples.as_flattened())
            {
                *out = ((v * 32767.0) as i16).to_le_bytes();
            }
        })?;
        self.encoder.encode(&input)
    }
}

fn set_up_sound(t: &IMFTransform, kbps: u32) -> Result<()> {
    let kind = |format: &GUID| -> Result<IMFMediaType> {
        // SAFETY: plain calls on a new object.
        unsafe {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            kind.SetGUID(&MF_MT_SUBTYPE, format)?;
            kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE as u32)?;
            kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            Ok(kind)
        }
    };
    // SAFETY: plain calls on live objects.
    unsafe {
        let output = kind(&MFAudioFormat_AAC)?;
        output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, kbps * 125)?;
        output.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        let input = kind(&MFAudioFormat_PCM)?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE as u32 * 4)?;
        t.SetInputType(0, &input, 0)?;
        t.SetOutputType(0, &output, 0)
    }
}
