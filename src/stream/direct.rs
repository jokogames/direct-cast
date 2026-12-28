//! Streaming without any other program: the encoders of Windows, and our own RTMP.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::{StreamSettings, StreamStats};
use crate::audio::{self, Audio};
use crate::media::Media;
use crate::native::{AAC_CONFIG, Encoded, SoundEncoder, VideoEncoder};
use crate::rtmp::{Publisher, Value};
use crate::scene::{Renderer, SceneCollection};
use crate::sync::{lock, read};
use crate::{h264, rtmp};

/// Pieces that may wait for the network, some seconds of them, before encoding waits too.
const WAITING: usize = 512;
/// When one of picture and sound is this many pieces ahead, the other is not coming.
const AHEAD: usize = 90;

enum Piece {
    Video(Encoded),
    Audio(Encoded),
}

/// What is streamed, and what tells how it goes.
pub struct Show<'a> {
    pub renderer: &'a Renderer,
    pub scenes: &'a RwLock<SceneCollection>,
    pub media: &'a Media,
    pub audio: &'a Audio,
    pub stats: &'a StreamStats,
    pub stop: &'a AtomicBool,
}

/// Streams until stopped, or until something breaks.
pub fn run(settings: &StreamSettings, show: &Show<'_>) -> Result<()> {
    let publisher = Publisher::connect(&settings.url)?;
    show.stats.push_log("RTMP: connected".into());
    publisher.metadata(description(settings))?;
    publisher.audio(0, h264::sound_header(&AAC_CONFIG))?;

    let start = Instant::now();
    let (pieces, queue) = sync_channel(WAITING);
    let ended = AtomicBool::new(false);
    let over = || show.stop.load(Ordering::Relaxed) || ended.load(Ordering::Relaxed);
    std::thread::scope(|s| {
        // Whichever ends first ends the others; the first problem is the one told.
        let (ended, over) = (&ended, &over);
        let ending = move |result: Result<()>| {
            ended.store(true, Ordering::Relaxed);
            result
        };
        let sound = pieces.clone();
        let sound = s.spawn(move || ending(listen(show, start, &sound, over)));
        let sender = s.spawn(move || ending(send(&publisher, &queue)));
        let video = ending(film(settings, show, start, &pieces, over));
        drop(pieces);
        let joined = |r: std::thread::Result<Result<()>>| {
            r.unwrap_or_else(|_| Err(anyhow::anyhow!("erreur interne")))
        };
        let (sound, sender) = (joined(sound.join()), joined(sender.join()));
        sender.and(video).and(sound)
    })
}

fn description(s: &StreamSettings) -> Vec<(String, Value)> {
    let number = |n: u32| rtmp::Value::Number(n.into());
    [
        ("width", number(s.canvas.width)),
        ("height", number(s.canvas.height)),
        ("framerate", number(s.fps)),
        ("videocodecid", number(7)),
        ("videodatarate", number(s.bitrate_kbps)),
        ("audiocodecid", number(10)),
        ("audiodatarate", number(160)),
        ("audiosamplerate", number(audio::RATE as u32)),
        ("stereo", Value::Bool(true)),
        ("encoder", Value::text("Direct Cast")),
    ]
    .map(|(k, v)| (k.to_owned(), v))
    .into()
}

/// Composes and compresses the pictures.
fn film(
    settings: &StreamSettings,
    show: &Show<'_>,
    start: Instant,
    out: &SyncSender<Piece>,
    over: &impl Fn() -> bool,
) -> Result<()> {
    let (canvas, fps) = (settings.canvas, settings.fps);
    let mut encoder = VideoEncoder::new(canvas, fps, settings.bitrate_kbps)
        .context("Windows ne sait pas compresser la vidéo")?;
    let by = match encoder.hardware {
        true => "graphics card",
        false => "processor",
    };
    show.stats.push_log(format!(
        "H.264: {by}, {}x{} at {fps} fps, {} kb/s",
        canvas.width, canvas.height, settings.bitrate_kbps
    ));
    let at = |n: u64| Duration::from_nanos(n * 1_000_000_000 / u64::from(fps));
    let mut picture = Arc::new(Vec::new());
    let mut rendered = None;
    // Opening the encoder took a while: start from the present.
    let mut n = frame_at(start.elapsed(), fps) + 1;
    let mut sent = 0;
    while !over() {
        std::thread::sleep(at(n).saturating_sub(start.elapsed()));
        {
            let scenes = read(show.scenes);
            let scene = scenes.active_scene();
            // Captures change on their own: a live scene is composed every time.
            if rendered != Some(scenes.revision) || scene.is_live() {
                let picture = Arc::make_mut(&mut picture);
                show.renderer.render(scene, canvas, show.media, picture);
                rendered = Some(scenes.revision);
            }
        }
        for piece in encoder.encode(&picture, at(n))? {
            if out.send(Piece::Video(piece)).is_err() {
                return Ok(()); // the sender ended, and says why
            }
        }
        sent += 1;
        show.stats.frames.store(sent, Ordering::Relaxed);
        *lock(&show.stats.last_frame) = Some((sent, picture.clone()));
        // Too slow for the rate asked: leave pictures out rather than fall behind.
        let next = frame_at(start.elapsed(), fps).max(n + 1);
        let skipped = next - n - 1;
        show.stats.skipped.fetch_add(skipped, Ordering::Relaxed);
        n = next;
    }
    Ok(())
}

/// The number of the picture shown at `time`.
fn frame_at(time: Duration, fps: u32) -> u64 {
    (time.as_nanos() * u128::from(fps) / 1_000_000_000) as u64
}

/// Mixes and compresses the sound, on the same clock as the pictures.
fn listen(
    show: &Show<'_>,
    start: Instant,
    out: &SyncSender<Piece>,
    over: &impl Fn() -> bool,
) -> Result<()> {
    let mut encoder = SoundEncoder::new().context("Windows ne sait pas compresser le son")?;
    let mut given = 0;
    while !over() {
        let due = (start.elapsed().as_secs_f64() * audio::RATE as f64) as usize;
        let inputs = read(show.scenes).active_scene().audio_inputs();
        let mix = show.audio.mix(&inputs, due - given);
        given = due;
        for piece in encoder.encode(&mix)? {
            if out.send(Piece::Audio(piece)).is_err() {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Sends pictures and sound in the order of time, whichever is ready first.
fn send(publisher: &Publisher, queue: &Receiver<Piece>) -> Result<()> {
    let (mut video, mut sound) = (VecDeque::new(), VecDeque::new());
    let mut header = None;
    for piece in queue {
        match piece {
            Piece::Video(p) => video.push_back(p),
            Piece::Audio(p) => sound.push_back(p),
        }
        while let Some(piece) = next(&mut video, &mut sound) {
            match piece {
                Piece::Video(p) => send_picture(publisher, &p, &mut header)?,
                Piece::Audio(p) => publisher.audio(millis(p.time), h264::sound(&p.data))?,
            }
        }
    }
    Ok(())
}

fn next(video: &mut VecDeque<Encoded>, sound: &mut VecDeque<Encoded>) -> Option<Piece> {
    let video_first = match (video.front(), sound.front()) {
        (Some(v), Some(s)) => v.time <= s.time,
        (Some(_), None) if video.len() > AHEAD => true,
        (None, Some(_)) if sound.len() > AHEAD => false,
        _ => return None,
    };
    match video_first {
        true => video.pop_front().map(Piece::Video),
        false => sound.pop_front().map(Piece::Audio),
    }
}

fn send_picture(publisher: &Publisher, p: &Encoded, header: &mut Option<Vec<u8>>) -> Result<()> {
    let Some(picture) = h264::picture(&p.data) else {
        return Ok(());
    };
    let time = millis(p.time);
    if let Some(new) = picture.header
        && header.as_ref() != Some(&new)
    {
        publisher.video(time, new.clone())?;
        *header = Some(new);
    }
    // Nothing can be shown before the first whole picture and its header.
    if header.is_some() {
        publisher.video(time, picture.data)?;
    }
    Ok(())
}

fn millis(time: Duration) -> u32 {
    // Starts again after 49 days, as RTMP wants.
    time.as_millis() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(times: &[u64]) -> VecDeque<Encoded> {
        let piece = |ms: &u64| Encoded {
            time: Duration::from_millis(*ms),
            data: Vec::new(),
        };
        times.iter().map(piece).collect()
    }

    #[test]
    fn pieces_go_out_in_the_order_of_time() {
        let (mut video, mut sound) = (pieces(&[0, 33, 66]), pieces(&[10, 20, 40]));
        let mut order = Vec::new();
        while let Some(piece) = next(&mut video, &mut sound) {
            order.push(match piece {
                Piece::Video(p) => ("v", p.time.as_millis()),
                Piece::Audio(p) => ("a", p.time.as_millis()),
            });
        }
        assert_eq!(
            order,
            [("v", 0), ("a", 10), ("a", 20), ("v", 33), ("a", 40)]
        );
        // The last picture waits for sound that may come before it.
        assert_eq!(video.len(), 1);
    }

    #[test]
    fn one_that_stays_silent_does_not_hold_the_other() {
        let mut video = pieces(&vec![5; AHEAD + 1]);
        assert!(next(&mut video, &mut VecDeque::new()).is_some());
        assert!(next(&mut video, &mut VecDeque::new()).is_none());
    }

    #[test]
    fn frames_are_numbered_by_the_clock() {
        assert_eq!(frame_at(Duration::ZERO, 60), 0);
        assert_eq!(frame_at(Duration::from_millis(1001), 60), 60);
    }

    /// Prints how long each step of a picture takes here.
    #[test]
    #[ignore]
    fn what_a_picture_costs() {
        use crate::scene::{CaptureDevice, Source, SourceKind};
        let mut scenes = SceneCollection::with_test_scene();
        let canvas = scenes.canvas;
        let device = CaptureDevice::TestPattern;
        let source = Source::new("Mire", SourceKind::Capture { device }, canvas);
        let media = Media::default();
        let renderer = Renderer::new().unwrap();
        let mut encoder = VideoEncoder::new(canvas, 60, 3000).unwrap();
        let mut picture = Vec::new();
        let time = |what: &str, n: u32, step: &mut dyn FnMut()| {
            let start = Instant::now();
            (0..n).for_each(|_| step());
            eprintln!("{what}: {:?}", start.elapsed() / n);
        };
        time("text alone", 30, &mut || {
            renderer.render(scenes.active_scene(), canvas, &media, &mut picture);
        });
        scenes.scenes[0].sources.insert(0, source);
        media.sync_captures(canvas, 60, &scenes.wanted_captures());
        std::thread::sleep(Duration::from_millis(500));
        time("text over a capture", 30, &mut || {
            renderer.render(scenes.active_scene(), canvas, &media, &mut picture);
        });
        let mut nv12 = vec![0; canvas.bytes() * 3 / 8];
        time("to NV12", 30, &mut || {
            h264::to_nv12(&picture, canvas.width as usize, &mut nv12);
        });
        let mut n = 0;
        time("to H.264", 60, &mut || {
            n += 1;
            encoder
                .encode(&picture, Duration::from_millis(n * 17))
                .unwrap();
        });
    }

    /// Streams the test pattern for 6 s to DIRECT_CAST_RTMP, an RTMP address on this computer.
    #[test]
    #[ignore]
    fn to_a_local_server() {
        use crate::scene::{CaptureDevice, Source, SourceKind};
        let url = std::env::var("DIRECT_CAST_RTMP").unwrap();
        assert!(
            url.starts_with("rtmp://127.0.0.1:"),
            "only to this computer"
        );
        let mut scenes = SceneCollection::with_test_scene();
        let canvas = scenes.canvas;
        let kind = SourceKind::Capture {
            device: CaptureDevice::TestPattern,
        };
        scenes.scenes[0]
            .sources
            .insert(0, Source::new("Mire", kind, canvas));
        let media = Arc::new(Media::default());
        media.sync_captures(canvas, 60, &scenes.wanted_captures());
        let settings = StreamSettings {
            ffmpeg: None,
            bitrate_kbps: 3000,
            canvas,
            fps: 60,
            url,
        };
        let scenes = Arc::new(RwLock::new(scenes));
        let mut stream =
            super::super::Stream::start(settings, scenes, media, Arc::default()).unwrap();
        std::thread::sleep(Duration::from_secs(6));
        stream.stop();
        let stats = &stream.stats;
        eprintln!(
            "{} pictures, {} left out, {:?}",
            stats.frames.load(Ordering::Relaxed),
            stats.skipped.load(Ordering::Relaxed),
            lock(&stats.log)
        );
        assert_eq!(*lock(&stats.error), None);
    }
}
