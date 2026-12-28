//! Streaming and recording without any other program: the encoders of Windows, our own RTMP and
//! our own MP4.

use std::collections::VecDeque;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::{StreamSettings, StreamStats};
use crate::audio::{self, Audio, Listener, Part};
use crate::media::Media;
use crate::mp4::Mp4;
use crate::native::{AAC_CONFIG, Encoded, SoundEncoder, VideoEncoder};
use crate::rtmp::{Publisher, Value};
use crate::scene::{Renderer, SceneCollection};
use crate::sync::{lock, read};
use crate::{h264, rtmp};

/// Pieces that may wait for the network, some seconds of them, before encoding waits too.
const WAITING: usize = 512;
/// When one of picture and sound is this many pieces ahead, the other is not coming.
const AHEAD: usize = 90;

const DISK: &str = "écriture de l'enregistrement";

enum Piece {
    Video(Encoded),
    /// And its track.
    Audio(usize, Encoded),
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
    let out = Output::open(settings, show.stats)?;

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
        let sound = s.spawn(move || ending(listen(settings, show, start, &sound, over)));
        let sender = s.spawn(move || ending(send(out, &queue)));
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
        ("audiodatarate", number(s.audio_kbps)),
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
    let mut encoder = VideoEncoder::new(canvas, fps, settings.bitrate_kbps, &settings.encoder)
        .context("Windows ne sait pas compresser la vidéo")?;
    let by = match encoder.hardware {
        true => "graphics card",
        false => "processor",
    };
    let name = encoder.name().to_owned();
    show.stats.push_log(format!(
        "H.264: {name} ({by}), {}x{} at {fps} fps, {} kb/s",
        canvas.width, canvas.height, settings.bitrate_kbps
    ));
    *lock(&show.stats.encoder) = name;
    let at = |n: u64| Duration::from_nanos(n * 1_000_000_000 / u64::from(fps));
    let mut picture = Arc::new(Vec::new());
    let mut rendered = None;
    let mut moved = false;
    // Opening the encoder took a while: start from the present.
    let mut n = frame_at(start.elapsed(), fps) + 1;
    let mut sent = 0;
    while !over() {
        std::thread::sleep(at(n).saturating_sub(start.elapsed()));
        {
            let scenes = read(show.scenes);
            // Captures and transitions change on their own, and end with one last picture.
            let moves = scenes.is_moving();
            if rendered != Some(scenes.revision) || moves || moved {
                let picture = Arc::make_mut(&mut picture);
                show.renderer.show(&scenes, canvas, show.media, picture);
                rendered = Some(scenes.revision);
            }
            moved = moves;
        }
        for mut piece in encoder.encode(&picture, at(n))? {
            // The one that opened the encoder: right before the first real one.
            if piece.time.is_zero() {
                piece.time = at(n - 1);
            }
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

/// What each track of sound holds, and its name in recordings.
fn parts(settings: &StreamSettings) -> &'static [(Part, &'static str)] {
    let all: &'static [_] = &[
        (Part::All, "Mix"),
        (Part::Voices, "Microphones"),
        (Part::Played, "PC"),
    ];
    if settings.tracks { all } else { &all[..1] }
}

/// Mixes and compresses the sound, on the same clock as the pictures.
fn listen(
    settings: &StreamSettings,
    show: &Show<'_>,
    start: Instant,
    out: &SyncSender<Piece>,
    over: &impl Fn() -> bool,
) -> Result<()> {
    let mut tracks = Vec::new();
    for (part, _) in parts(settings) {
        let encoder = SoundEncoder::new(settings.audio_kbps);
        let encoder = encoder.context("Windows ne sait pas compresser le son")?;
        tracks.push((Listener::to(*part), encoder));
    }
    let mut given = 0;
    while !over() {
        let due = (start.elapsed().as_secs_f64() * audio::RATE as f64) as usize;
        let inputs = read(show.scenes).audio_inputs();
        for (i, (listener, encoder)) in tracks.iter_mut().enumerate() {
            let mix = show.audio.mix(listener, &inputs, due - given);
            for piece in encoder.encode(&mix)? {
                if out.send(Piece::Audio(i, piece)).is_err() {
                    return Ok(());
                }
            }
        }
        given = due;
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Where pictures and sound go.
enum Output {
    Twitch {
        publisher: Publisher,
        /// What decoders need first, as last sent.
        header: Option<Vec<u8>>,
    },
    File {
        mp4: Box<Mp4<BufWriter<File>>>,
        path: PathBuf,
    },
}

impl Output {
    fn open(settings: &StreamSettings, stats: &StreamStats) -> Result<Self> {
        if let Some(path) = &settings.file {
            let file = File::create_new(path)
                .with_context(|| format!("écriture de {}", path.display()))?;
            stats.push_log(format!("MP4: {}", path.display()));
            let size = (settings.canvas.width, settings.canvas.height);
            let names: Vec<_> = parts(settings).iter().map(|(_, name)| *name).collect();
            let mp4 = Mp4::new(BufWriter::new(file), size, settings.fps, AAC_CONFIG, &names);
            return Ok(Self::File {
                mp4: Box::new(mp4),
                path: path.clone(),
            });
        }
        let publisher = Publisher::connect(&settings.url)?;
        stats.push_log("RTMP: connected".into());
        publisher.metadata(description(settings))?;
        publisher.audio(0, h264::sound_header(&AAC_CONFIG))?;
        Ok(Self::Twitch {
            publisher,
            header: None,
        })
    }

    fn give(&mut self, piece: &Piece) -> Result<()> {
        match (self, piece) {
            (Self::Twitch { publisher, header }, Piece::Video(p)) => {
                send_picture(publisher, p, header)
            }
            (Self::Twitch { publisher, .. }, Piece::Audio(_, p)) => {
                publisher.audio(millis(p.time), h264::sound(&p.data))
            }
            (Self::File { mp4, .. }, Piece::Video(p)) => mp4.picture(p.time, &p.data).context(DISK),
            (Self::File { mp4, .. }, Piece::Audio(track, p)) => {
                mp4.sound(*track, p.time, &p.data);
                Ok(())
            }
        }
    }

    fn end(self) -> Result<()> {
        if let Self::File { mp4, path } = self
            && !mp4.finish().context(DISK)?
        {
            // Not one picture: nothing worth keeping.
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }
}

/// Hands over pictures and sound in the order of time, whichever is ready first.
fn send(mut out: Output, queue: &Receiver<Piece>) -> Result<()> {
    let given = give_all(&mut out, queue);
    // A recording that broke is still ended as well as it can be.
    let ended = out.end();
    given.and(ended)
}

fn give_all(out: &mut Output, queue: &Receiver<Piece>) -> Result<()> {
    let (mut video, mut sound) = (VecDeque::new(), VecDeque::new());
    for piece in queue {
        match piece {
            Piece::Video(p) => video.push_back(p),
            Piece::Audio(track, p) => sound.push_back((track, p)),
        }
        while let Some(piece) = next(&mut video, &mut sound) {
            out.give(&piece)?;
        }
    }
    Ok(())
}

fn next(video: &mut VecDeque<Encoded>, sound: &mut VecDeque<(usize, Encoded)>) -> Option<Piece> {
    let video_first = match (video.front(), sound.front()) {
        (Some(v), Some((_, s))) => v.time <= s.time,
        (Some(_), None) if video.len() > AHEAD => true,
        (None, Some(_)) if sound.len() > AHEAD => false,
        _ => return None,
    };
    match video_first {
        true => video.pop_front().map(Piece::Video),
        false => sound.pop_front().map(|(track, p)| Piece::Audio(track, p)),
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
        let mut sound = sound.drain(..).map(|p| (0, p)).collect();
        let mut order = Vec::new();
        while let Some(piece) = next(&mut video, &mut sound) {
            order.push(match piece {
                Piece::Video(p) => ("v", p.time.as_millis()),
                Piece::Audio(_, p) => ("a", p.time.as_millis()),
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
        let mut encoder = VideoEncoder::new(canvas, 60, 3000, "").unwrap();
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

    /// The bitrates offered are those Windows takes.
    #[test]
    #[ignore]
    fn every_sound_bitrate_works() {
        for kbps in crate::config::AUDIO_CHOICES {
            let mut encoder = SoundEncoder::new(kbps).unwrap();
            assert!(
                !encoder
                    .encode(&vec![[0.1; 2]; audio::RATE])
                    .unwrap()
                    .is_empty()
            );
        }
    }

    /// Streams the test pattern for 6 s to DIRECT_CAST_RTMP, an RTMP address on this computer.
    #[test]
    #[ignore]
    fn to_a_local_server() {
        let url = std::env::var("DIRECT_CAST_RTMP").unwrap();
        assert!(
            url.starts_with("rtmp://127.0.0.1:"),
            "only to this computer"
        );
        film_the_pattern(url, None);
    }

    /// Records the test pattern for 6 s to DIRECT_CAST_MP4, a file that does not exist yet.
    #[test]
    #[ignore]
    fn to_a_file() {
        let path = std::env::var("DIRECT_CAST_MP4").unwrap();
        film_the_pattern(String::new(), Some(path.into()));
    }

    fn film_the_pattern(url: String, file: Option<PathBuf>) {
        use crate::scene::{CaptureDevice, Source, SourceKind};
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
            // Every track in recordings.
            tracks: file.is_some(),
            file,
            audio_kbps: 160,
            encoder: std::env::var("DIRECT_CAST_ENCODER").unwrap_or_default(),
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
