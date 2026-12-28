//! Recordings: H.264 and AAC in an MP4 file.
//!
//! While recording, the file is made of fragments of about two seconds, each readable on its own:
//! after a crash or a power cut, only the last one is lost. When the recording ends, a complete
//! table of contents goes at the end and one header at the start hides the fragments, which
//! makes it an ordinary MP4 that every player and editor opens and moves around in.

use std::io::{self, Seek, SeekFrom, Write};
use std::time::Duration;

use crate::audio::RATE;
use crate::h264;

/// Units in a second for pictures.
const VIDEO_SCALE: u32 = 90_000;
/// Samples in a piece of AAC.
const AAC_FRAME: u32 = 1024;
/// Of the header left empty at the start: a size on 8 bytes fits.
const ROOM: usize = 16;
const VIDEO: u32 = 1;
/// The first one: others follow.
const SOUND: u32 = 2;
/// For decoders: everything can start here, or only what came before allows it.
const KEY: u32 = 0x0200_0000;
const PARTIAL: u32 = 0x0101_0000;

#[derive(Clone, Copy)]
struct Sample {
    size: u32,
    duration: u32,
    key: bool,
}

/// A run of samples next to each other in the file.
struct Chunk {
    offset: u64,
    samples: u32,
}

#[derive(Default)]
struct Track {
    samples: Vec<Sample>,
    chunks: Vec<Chunk>,
    /// The length of the samples already in the file.
    written: u64,
    /// What the next fragment will hold: bytes, and how many samples.
    data: Vec<u8>,
    waiting: usize,
}

impl Track {
    fn push(&mut self, data: &[u8], duration: u32, key: bool) {
        self.data.extend(data);
        self.waiting += 1;
        self.samples.push(Sample {
            size: data.len() as u32,
            duration,
            key,
        });
    }

    fn next(&self) -> &[Sample] {
        &self.samples[self.samples.len() - self.waiting..]
    }

    fn length(&self) -> u64 {
        self.samples.iter().map(|s| u64::from(s.duration)).sum()
    }
}

/// The last picture: how long it lasts is known when the next one comes.
struct Held {
    time: Duration,
    data: Vec<u8>,
    key: bool,
}

pub struct Mp4<W: Write + Seek> {
    out: W,
    at: u64,
    size: (u32, u32),
    fps: u32,
    /// What decoders need first (`avcC`), and the time of the first picture.
    begun: Option<(Vec<u8>, Duration)>,
    held: Option<Held>,
    video: Track,
    /// Several mixes of the same moment, by name; players play the first.
    sounds: Vec<(String, Track)>,
    aac: [u8; 2],
    fragments: u32,
    /// Where the empty header is.
    room: u64,
}

impl<W: Write + Seek> Mp4<W> {
    pub fn new(out: W, size: (u32, u32), fps: u32, aac: [u8; 2], sounds: &[&str]) -> Self {
        Self {
            out,
            at: 0,
            size,
            fps,
            begun: None,
            held: None,
            video: Track::default(),
            sounds: sounds
                .iter()
                .map(|s| (format!("{s}\0"), Track::default()))
                .collect(),
            aac,
            fragments: 0,
            room: 0,
        }
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.out.write_all(data)?;
        self.at += data.len() as u64;
        Ok(())
    }

    /// Adds a picture as the encoder gave it. Those before the first whole one are left out.
    pub fn picture(&mut self, time: Duration, encoded: &[u8]) -> io::Result<()> {
        let Some(picture) = h264::picture(encoded) else {
            return Ok(());
        };
        if self.begun.is_none() {
            let Some(header) = picture.header.filter(|_| picture.key) else {
                return Ok(());
            };
            self.begin(header[h264::PREFIX..].into(), time)?;
        }
        self.hold(Some(Held {
            time,
            data: picture.data[h264::PREFIX..].into(),
            key: picture.key,
        }))
    }

    /// Adds the picture that was held, now that the next one or the end is there.
    fn hold(&mut self, next: Option<Held>) -> io::Result<()> {
        let (key, until) = match &next {
            Some(n) => (n.key, Some(n.time)),
            None => (false, None),
        };
        if let Some(held) = std::mem::replace(&mut self.held, next) {
            // From rounded times, so that rounding never adds up.
            let ticks =
                |t: Duration| (t.as_nanos() * u128::from(VIDEO_SCALE) / 1_000_000_000) as u64;
            let duration = match until {
                Some(until) => ticks(until).saturating_sub(ticks(held.time)) as u32,
                None => VIDEO_SCALE / self.fps,
            };
            self.video.push(&held.data, duration, held.key);
        }
        if key { self.fragment() } else { Ok(()) }
    }

    /// Adds a piece of sound. Pieces follow each other without a gap from the first picture on.
    pub fn sound(&mut self, track: usize, time: Duration, encoded: &[u8]) {
        let half = Duration::from_millis(10);
        if let Some((_, start)) = &self.begun
            && let Some((_, track)) = self.sounds.get_mut(track)
            && (!track.samples.is_empty() || time + half >= *start)
        {
            track.push(encoded, AAC_FRAME, true);
        }
    }

    fn begin(&mut self, header: Vec<u8>, time: Duration) -> io::Result<()> {
        self.begun = Some((header, time));
        self.write(&boxed(b"ftyp", &[b"isom", &be(512), b"isomiso6avc1mp41"]))?;
        self.room = self.at;
        self.write(&boxed(b"free", &[&[0; ROOM - 8]]))?;
        let contents = self.contents(true);
        self.write(&contents)
    }

    /// Pictures, then each sound, with their numbers in the file.
    fn tracks(&self) -> impl Iterator<Item = (u32, &Track)> {
        let sounds = self.sounds.iter().map(|(_, track)| track);
        (VIDEO..).zip(std::iter::once(&self.video).chain(sounds))
    }

    /// Writes what waits as a fragment.
    fn fragment(&mut self) -> io::Result<()> {
        if self.tracks().all(|(_, t)| t.waiting == 0) {
            return Ok(());
        }
        self.fragments += 1;
        // The size of the description does not depend on the offsets in it.
        let blank = self.description(0);
        let data = blank.len() as u32 + 8;
        let description = self.description(data);
        self.write(&description)?;
        let len = self.tracks().map(|(_, t)| t.data.len()).sum::<usize>() + 8;
        self.write(&[&be(len as u32)[..], b"mdat"].concat())?;
        let mut offset = self.at;
        let sounds = self.sounds.iter_mut().map(|(_, track)| track);
        for track in std::iter::once(&mut self.video).chain(sounds) {
            if track.waiting > 0 {
                track.chunks.push(Chunk {
                    offset,
                    samples: track.waiting as u32,
                });
                track.written += track
                    .next()
                    .iter()
                    .map(|s| u64::from(s.duration))
                    .sum::<u64>();
            }
            self.out.write_all(&track.data)?;
            offset += track.data.len() as u64;
            track.data.clear();
            track.waiting = 0;
        }
        self.at = offset;
        self.out.flush()
    }

    /// The `moof` of the samples that wait, whose bytes come `data` bytes after its start.
    fn description(&self, data: u32) -> Vec<u8> {
        let mut parts = vec![full(b"mfhd", 0, 0, &[&be(self.fragments)])];
        let mut data = data;
        for (id, track) in self.tracks() {
            if track.waiting == 0 {
                continue;
            }
            let mut run = [be(track.waiting as u32), be(data)].concat();
            for s in track.next() {
                let flags = if s.key { KEY } else { PARTIAL };
                run.extend([be(s.duration), be(s.size), be(flags)].concat());
            }
            // Offsets count from the start of the `moof`.
            let head = full(b"tfhd", 0, 0x02_0000, &[&be(id)]);
            let time = full(b"tfdt", 1, 0, &[&track.written.to_be_bytes()]);
            // Offset of the data, then for each sample its duration, size and flags.
            let run = full(b"trun", 0, 0x701, &[&run]);
            parts.push(boxed(b"traf", &[&head, &time, &run]));
            data += track.data.len() as u32;
        }
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        boxed(b"moof", &parts)
    }

    /// Ends the file; false when nothing was recorded.
    pub fn finish(mut self) -> io::Result<bool> {
        if self.begun.is_none() {
            return Ok(false);
        }
        self.hold(None)?;
        self.fragment()?;
        let end = self.at;
        let contents = self.contents(false);
        self.write(&contents)?;
        self.out.flush()?;
        // Only now: until here the fragments could be read.
        self.out.seek(SeekFrom::Start(self.room))?;
        let hides = (end - self.room).to_be_bytes();
        self.out
            .write_all(&[&be(1)[..], b"mdat", &hides].concat())?;
        self.out.flush()?;
        Ok(true)
    }

    /// The `moov`: what is in the file, or only what fragments will hold.
    fn contents(&self, fragmented: bool) -> Vec<u8> {
        let length = self.tracks().map(|(id, track)| millis(id, track)).max();
        let last = VIDEO + self.sounds.len() as u32;
        let head = [
            &[0; 8][..], // made at an unknown time
            &be(1000),
            &be(length.unwrap_or(0)),
            &be(0x1_0000), // speed
            &[1, 0],       // volume
            &[0; 10],
            &MATRIX,
            &[0; 24],
            &be(last + 1),
        ]
        .concat();
        let head = full(b"mvhd", 0, 0, &[&head]);
        let mut parts = vec![head];
        parts.extend(self.tracks().map(|(id, track)| self.track(id, track)));
        if fragmented {
            let extends = (VIDEO..=last).flat_map(|id| {
                let defaults = [be(id), be(1), be(0), be(0), be(0)].concat();
                full(b"trex", 0, 0, &[&defaults])
            });
            parts.push(boxed(b"mvex", &[&extends.collect::<Vec<u8>>()]));
        }
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        boxed(b"moov", &parts)
    }

    fn track(&self, id: u32, track: &Track) -> Vec<u8> {
        let is_video = id == VIDEO;
        let millis = millis(id, track);
        let scale = scale(id);
        let (width, height) = if is_video { self.size } else { (0, 0) };
        let volume = if is_video { [0, 0] } else { [1, 0] };
        let head = [
            &[0; 8][..],
            &be(id),
            &[0; 4],
            &be(millis),
            &[0; 11],
            // Sounds replace each other: only one is to be played.
            &[u8::from(!is_video)],
            &volume,
            &[0; 2],
            &MATRIX,
            &be(width << 16),
            &be(height << 16),
        ]
        .concat();
        let on = if id <= SOUND { 3 } else { 2 };
        let head = full(b"tkhd", 0, on, &[&head]);
        // The length on 8 bytes: 90 000 a second fill 4 in 13 hours.
        let length = track.length().to_be_bytes();
        let undefined = [0x55, 0xC4, 0, 0]; // the language
        let clock = full(b"mdhd", 1, 0, &[&[0; 16], &be(scale), &length, &undefined]);
        let name = |i: u32| {
            self.sounds
                .get(i as usize)
                .map_or(&b"\0"[..], |(n, _)| n.as_bytes())
        };
        let (kind, name, media) = match is_video {
            true => (b"vide", &b"Video\0"[..], full(b"vmhd", 0, 1, &[&[0; 8]])),
            false => (b"soun", name(id - SOUND), full(b"smhd", 0, 0, &[&[0; 4]])),
        };
        let handler = full(b"hdlr", 0, 0, &[&[0; 4], kind, &[0; 12], name]);
        let here = full(b"url ", 0, 1, &[]);
        let place = boxed(b"dinf", &[&full(b"dref", 0, 0, &[&be(1), &here])]);
        let format = if is_video { self.avc() } else { self.mp4a() };
        let table = table(track, &format, is_video);
        let inside = boxed(b"minf", &[&media, &place, &table]);
        let media = boxed(b"mdia", &[&clock, &handler, &inside]);
        boxed(b"trak", &[&head, &media])
    }

    fn avc(&self) -> Vec<u8> {
        let header = self.begun.as_ref().map_or(&[][..], |(h, _)| h);
        let (width, height) = (self.size.0 as u16, self.size.1 as u16);
        let about = [
            &[0, 0, 0, 0, 0, 0, 0, 1][..],
            &[0; 16],
            &width.to_be_bytes(),
            &height.to_be_bytes(),
            &be(0x48_0000), // 72 dots an inch, both ways
            &be(0x48_0000),
            &[0; 4],
            &[0, 1], // one picture in a sample
            &[0; 32],
            &[0, 24, 0xFF, 0xFF],
        ]
        .concat();
        // BT.709, in the range of video.
        let colour = boxed(b"colr", &[b"nclx", &[0, 1, 0, 1, 0, 1, 0]]);
        boxed(b"avc1", &[&about, &boxed(b"avcC", &[header]), &colour])
    }

    fn mp4a(&self) -> Vec<u8> {
        let about = [
            &[0, 0, 0, 0, 0, 0, 0, 1][..],
            &[0; 8],
            &[0, 2, 0, 16], // stereo, 16 bits
            &[0; 4],
            &be((RATE as u32) << 16),
        ]
        .concat();
        // Descriptors, each with its kind and length: stream, decoder (AAC, sound), its setup.
        let setup = [&[5, 2][..], &self.aac].concat();
        let decoder = [&[4, 17, 0x40, 0x15][..], &[0; 11], &setup].concat();
        let stream = [&[3, 25, 0, 2, 0][..], &decoder, &[6, 1, 2]].concat();
        boxed(b"mp4a", &[&about, &full(b"esds", 0, 0, &[&stream])])
    }
}

fn scale(id: u32) -> u32 {
    if id == VIDEO {
        VIDEO_SCALE
    } else {
        RATE as u32
    }
}

fn millis(id: u32, track: &Track) -> u32 {
    (track.length() * 1000 / u64::from(scale(id))) as u32
}

/// The `stbl`: how to find each sample already in the file.
fn table(track: &Track, format: &[u8], is_video: bool) -> Vec<u8> {
    let known = track.samples.len() - track.waiting;
    let samples = &track.samples[..known];
    let list =
        |kind: &[u8; 4], n: usize, entries: Vec<u8>| full(kind, 0, 0, &[&be(n as u32), &entries]);
    let mut times: Vec<(u32, u32)> = Vec::new();
    for s in samples {
        match times.last_mut() {
            Some((n, duration)) if *duration == s.duration => *n += 1,
            _ => times.push((1, s.duration)),
        }
    }
    let entries = times.iter().flat_map(|(n, d)| [be(*n), be(*d)].concat());
    let times = list(b"stts", times.len(), entries.collect());
    let keys: Vec<u32> = (1..)
        .zip(samples)
        .filter_map(|(i, s)| s.key.then_some(i))
        .collect();
    let keys = list(
        b"stss",
        keys.len(),
        keys.iter().flat_map(|i| be(*i)).collect(),
    );
    // Without this list, every sample is one to start from.
    let keys = if is_video { &keys[..] } else { &[] };
    let runs = (1..).zip(&track.chunks);
    let runs = runs.flat_map(|(i, c): (u32, _)| [be(i), be(c.samples), be(1)].concat());
    let runs = list(b"stsc", track.chunks.len(), runs.collect());
    let sizes: Vec<u8> = samples.iter().flat_map(|s| be(s.size)).collect();
    let sizes = full(b"stsz", 0, 0, &[&[0; 4], &be(known as u32), &sizes]);
    let places = track.chunks.iter().flat_map(|c| c.offset.to_be_bytes());
    let places = list(b"co64", track.chunks.len(), places.collect());
    let format = full(b"stsd", 0, 0, &[&be(1), format]);
    boxed(b"stbl", &[&format, &times, keys, &runs, &sizes, &places])
}

/// Neither turned nor resized.
const MATRIX: [u8; 36] = {
    let mut m = [0; 36];
    (m[1], m[17], m[32]) = (1, 1, 0x40);
    m
};

fn be(n: u32) -> [u8; 4] {
    n.to_be_bytes()
}

fn boxed(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut out = Vec::with_capacity(len);
    out.extend(be(len as u32));
    out.extend(kind);
    parts.iter().for_each(|p| out.extend(*p));
    out
}

/// A box that starts with a version and flags.
fn full(kind: &[u8; 4], version: u8, flags: u32, parts: &[&[u8]]) -> Vec<u8> {
    let head = be(u32::from(version) << 24 | flags);
    boxed(kind, &[&[&head[..]], parts].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// The boxes at the top of a file: kind, start and length.
    fn boxes(data: &[u8]) -> Vec<(String, usize, usize)> {
        let mut found = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let n = |from: usize, len: usize| {
                data[from..from + len]
                    .iter()
                    .fold(0, |n, b| n << 8 | usize::from(*b))
            };
            let len = match n(at, 4) {
                1 => n(at + 8, 8),
                len => len,
            };
            let kind = String::from_utf8_lossy(&data[at + 4..at + 8]).into_owned();
            found.push((kind, at, len));
            at += len;
        }
        assert_eq!(at, data.len(), "the last box ends with the file");
        found
    }

    fn kinds(data: &[u8]) -> Vec<String> {
        boxes(data).into_iter().map(|(kind, ..)| kind).collect()
    }

    /// Half a second at 30 fps with a whole picture every five, and its sound.
    fn record(out: &mut Cursor<Vec<u8>>, end: bool) {
        let whole = [
            0, 0, 1, 0x67, 100, 0, 31, 9, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 0xAA,
        ];
        let mut mp4 = Mp4::new(out, (1280, 720), 30, [0x11, 0x90], &["Mix", "PC"]);
        for n in 0..15u64 {
            let time = Duration::from_nanos(n * 1_000_000_000 / 30);
            let partial = [0, 0, 1, 0x41, 0xBB, n as u8 + 1];
            let data = if n % 5 == 0 { &whole[..] } else { &partial };
            mp4.picture(time, data).unwrap();
            mp4.sound(0, time, &[0xCC; 7]);
            mp4.sound(1, time, &[0xDD; 9]);
        }
        if end {
            assert!(mp4.finish().unwrap());
        }
    }

    #[test]
    fn unfinished_files_are_made_of_fragments() {
        let mut out = Cursor::default();
        record(&mut out, false);
        let expected = ["ftyp", "free", "moov", "moof", "mdat", "moof", "mdat"];
        assert_eq!(kinds(out.get_ref()), expected);
    }

    #[test]
    fn finished_files_are_ordinary() {
        let mut out = Cursor::default();
        record(&mut out, true);
        let data = out.into_inner();
        assert_eq!(kinds(&data), ["ftyp", "mdat", "moov"]);
        // The first place told for pictures is where the first one is.
        let at = data.windows(4).rposition(|w| w == b"stss").unwrap();
        let at = at + data[at..].windows(4).position(|w| w == b"co64").unwrap() + 12;
        let place = u64::from_be_bytes(data[at..at + 8].try_into().unwrap()) as usize;
        assert_eq!(data[place..place + 6], [0, 0, 0, 2, 0x65, 0xAA]);
    }

    #[test]
    fn nothing_is_kept_before_a_whole_picture() {
        let mut mp4 = Mp4::new(
            Cursor::new(Vec::new()),
            (1280, 720),
            30,
            [0x11, 0x90],
            &["Mix"],
        );
        mp4.sound(0, Duration::ZERO, &[1]);
        mp4.picture(Duration::ZERO, &[0, 0, 1, 0x41, 9]).unwrap();
        assert!(!mp4.finish().unwrap());
    }
}
