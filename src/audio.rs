//! Sound: the inputs being listened to, how loud each is, and their mix.
//!
//! Every input runs on its own thread and gives stereo samples at 48 kHz. Whoever sends the
//! sound away (`mix`) asks for as many as its clock says; an input that has none counts as
//! silent, so the mix never waits.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::sync::lock;

pub const RATE: usize = 48_000;

/// The device name standing for what the computer plays.
pub const DESKTOP: &str = "@desktop";

/// What an input keeps at most: more only adds delay.
const KEPT: usize = RATE / 5;
/// What an input gathers before it is heard, so small hiccups are not.
const PRIMED: usize = RATE / 25;

pub type Sample = [f32; 2];

/// Where an input leaves its samples, and learns when to stop.
#[derive(Clone, Default)]
pub struct Sink(Arc<Shared>);

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    level: Mutex<Option<(f32, Instant)>>,
    error: Mutex<Option<String>>,
    stop: AtomicBool,
}

#[derive(Default)]
struct Queue {
    /// The latest ones, and how many there ever were.
    samples: VecDeque<Sample>,
    pushed: u64,
}

impl Sink {
    pub fn stopped(&self) -> bool {
        self.0.stop.load(Ordering::Relaxed)
    }

    pub fn pause(&self, time: Duration) {
        let end = Instant::now() + time;
        while !self.stopped() {
            let Some(rest) = end.checked_duration_since(Instant::now()) else {
                return;
            };
            std::thread::sleep(rest.min(Duration::from_millis(20)));
        }
    }

    pub fn fail(&self, why: String) {
        *lock(&self.0.error) = Some(why);
    }

    pub fn working(&self) {
        *lock(&self.0.error) = None;
    }

    pub fn push(&self, samples: impl Iterator<Item = Sample>) {
        let mut peak = 0.0f32;
        {
            let mut queue = lock(&self.0.queue);
            for s in samples {
                peak = peak.max(s[0].abs()).max(s[1].abs());
                queue.samples.push_back(s);
                queue.pushed += 1;
            }
            let extra = queue.samples.len().saturating_sub(KEPT);
            queue.samples.drain(..extra);
        }
        let now = Instant::now();
        let mut level = lock(&self.0.level);
        *level = Some((peak.max(faded(*level, now)), now));
    }

    fn level(&self) -> f32 {
        faded(*lock(&self.0.level), Instant::now())
    }

    /// Adds the next samples to `mix`, `volume` times as loud, from where `place` is.
    fn add_to(&self, mix: &mut [Sample], volume: f32, place: &mut Option<Place>) {
        let queue = lock(&self.0.queue);
        let (len, end) = (queue.samples.len(), queue.pushed);
        let recent = end - len.min(PRIMED) as u64;
        // Too old when the listener was slow, too new when the input has started again.
        let known = place.filter(|p| (end - len as u64..=end).contains(&p.at));
        let place = place.insert(known.unwrap_or(Place {
            at: recent,
            primed: false,
        }));
        let ready = (end - place.at) as usize;
        if !place.primed && ready < PRIMED {
            return;
        }
        let samples = queue.samples.range(len - ready..);
        for (out, s) in mix.iter_mut().zip(samples) {
            out[0] += s[0] * volume;
            out[1] += s[1] * volume;
        }
        place.at += ready.min(mix.len()) as u64;
        place.primed = ready >= mix.len();
    }
}

/// Up to where a listener has heard an input.
#[derive(Clone, Copy)]
struct Place {
    at: u64,
    /// Enough was gathered for it to be heard.
    primed: bool,
}

/// Someone who takes the mix: each hears everything, at their own pace.
#[derive(Default)]
pub struct Listener(HashMap<String, Place>);

/// A level falls back by itself, by half every tenth of a second.
fn faded(level: Option<(f32, Instant)>, now: Instant) -> f32 {
    level.map_or(0.0, |(peak, at)| {
        let tenths = now.saturating_duration_since(at).as_secs_f32() * 10.0;
        peak * 0.5f32.powf(tenths)
    })
}

/// A running input; its thread ends by itself soon after this is dropped.
struct Input(Sink);

impl Drop for Input {
    fn drop(&mut self) {
        self.0.0.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Audio {
    inputs: Mutex<HashMap<String, Input>>,
    /// Microphones are cut, whatever the scene.
    muted: AtomicBool,
}

impl Audio {
    /// Starts the inputs `wanted` asks for and stops the others.
    pub fn sync(&self, wanted: &[String]) {
        let mut inputs = lock(&self.inputs);
        inputs.retain(|name, _| wanted.contains(name));
        for name in wanted {
            if !inputs.contains_key(name) {
                let sink = Sink::default();
                inputs.insert(name.clone(), Input(sink.clone()));
                start(name.clone(), sink);
            }
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Cuts the microphones, or not: what the computer plays goes on.
    pub fn mute(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// How loud an input is now: 1 is the loudest it can be.
    pub fn level(&self, name: &str) -> f32 {
        lock(&self.inputs).get(name).map_or(0.0, |i| i.0.level())
    }

    /// An input as loud as `level`, for pictures of the window.
    #[cfg(test)]
    pub fn pretend(&self, name: &str, level: f32) {
        let sink = Sink::default();
        sink.push(std::iter::once([level; 2]));
        lock(&self.inputs).insert(name.into(), Input(sink));
    }

    /// Why an input is not heard, if something is wrong.
    pub fn error(&self, name: &str) -> Option<String> {
        lock(&self.inputs)
            .get(name)
            .and_then(|i| lock(&i.0.0.error).clone())
    }

    /// The next `frames` samples of these inputs for this listener, each with its volume.
    pub fn mix(
        &self,
        listener: &mut Listener,
        inputs: &[(String, f32)],
        frames: usize,
    ) -> Vec<Sample> {
        let mut mix = vec![[0.0; 2]; frames];
        let running = lock(&self.inputs);
        for (name, input) in running.iter() {
            // The same input twice is heard once, as loud as both.
            let volume = inputs.iter().filter(|(n, _)| n == name).map(|(_, v)| v);
            let cut = self.is_muted() && name != DESKTOP;
            let volume = if cut { 0.0 } else { volume.sum() };
            let mut place = listener.0.get(name).copied();
            input.0.add_to(&mut mix, volume, &mut place);
            if let Some(place) = place {
                listener.0.insert(name.clone(), place);
            }
        }
        for v in mix.iter_mut().flatten() {
            *v = limited(*v);
        }
        mix
    }
}

/// Untouched up to 0.8, then bent so it never goes past 1: loud mixes do not crackle.
fn limited(v: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let over = v.abs() - KNEE;
    if over <= 0.0 {
        return v;
    }
    let room = 1.0 - KNEE;
    v.signum() * (KNEE + room * (over / room).tanh())
}

fn start(name: String, sink: Sink) {
    let on_thread = sink.clone();
    let spawned = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            #[cfg(windows)]
            crate::native::listen(&name, &on_thread);
            #[cfg(not(windows))]
            {
                let _ = name;
                on_thread.fail(crate::lang::t("only on Windows", "seulement sous Windows").into());
            }
        });
    if let Err(e) = spawned {
        sink.fail(e.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(name: &str, value: f32, len: usize) -> Audio {
        let audio = Audio::default();
        let sink = Sink::default();
        sink.push(std::iter::repeat_n([value; 2], len));
        lock(&audio.inputs).insert(name.into(), Input(sink));
        audio
    }

    #[test]
    fn inputs_are_added_with_their_volume() {
        let mut me = Listener::default();
        let audio = with("a", 0.2, PRIMED);
        let sink = Sink::default();
        sink.push(std::iter::repeat_n([0.1, 0.0], PRIMED));
        lock(&audio.inputs).insert("b".into(), Input(sink));
        let mix = audio.mix(&mut me, &[("a".into(), 2.0), ("b".into(), 1.0)], 4);
        assert!((mix[0][0] - 0.5).abs() < 1e-6 && (mix[3][1] - 0.4).abs() < 1e-6);
    }

    #[test]
    fn an_input_not_asked_for_is_silent_and_still_moves_on() {
        let mut me = Listener::default();
        let audio = with("a", 0.2, PRIMED);
        assert_eq!(audio.mix(&mut me, &[], PRIMED), vec![[0.0; 2]; PRIMED]);
        assert_eq!(audio.mix(&mut me, &[("a".into(), 1.0)], 1), [[0.0; 2]]);
    }

    #[test]
    fn muting_cuts_microphones_only() {
        let audio = with("a", 0.2, PRIMED);
        let sink = Sink::default();
        sink.push(std::iter::repeat_n([0.1; 2], PRIMED));
        lock(&audio.inputs).insert(DESKTOP.into(), Input(sink));
        audio.mute(true);
        let all = [("a".to_owned(), 1.0), (DESKTOP.to_owned(), 1.0)];
        let mix = audio.mix(&mut Listener::default(), &all, 1);
        assert_eq!(mix, [[0.1; 2]]);
    }

    #[test]
    fn two_listeners_hear_the_same() {
        let audio = with("a", 0.2, PRIMED);
        let all = [("a".to_owned(), 1.0)];
        let (mut one, mut two) = (Listener::default(), Listener::default());
        let heard = audio.mix(&mut one, &all, PRIMED);
        assert_eq!(heard, vec![[0.2; 2]; PRIMED]);
        assert_eq!(audio.mix(&mut two, &all, PRIMED), heard);
    }

    #[test]
    fn a_dry_input_gathers_again_before_it_is_heard() {
        let mut me = Listener::default();
        let audio = with("a", 0.2, PRIMED);
        let all = [("a".to_owned(), 1.0)];
        let mix = audio.mix(&mut me, &all, PRIMED + 1);
        assert_eq!((mix[PRIMED - 1][0], mix[PRIMED][0]), (0.2, 0.0));
        let push = |n| {
            lock(&audio.inputs)["a"]
                .0
                .push(std::iter::repeat_n([0.2; 2], n))
        };
        push(10);
        assert_eq!(audio.mix(&mut me, &all, 5), [[0.0; 2]; 5]);
        push(PRIMED);
        assert_eq!(audio.mix(&mut me, &all, 5), [[0.2; 2]; 5]);
    }

    #[test]
    fn an_input_nobody_takes_from_does_not_pile_up() {
        let audio = with("a", 0.2, KEPT * 3);
        assert_eq!(
            lock(&lock(&audio.inputs)["a"].0.0.queue).samples.len(),
            KEPT
        );
    }

    #[test]
    fn loud_mixes_stay_below_one() {
        assert_eq!(limited(0.5), 0.5);
        assert!(limited(1.0) > 0.9 && limited(5.0) <= 1.0 && limited(-5.0) >= -1.0);
    }

    #[test]
    fn a_level_falls_back() {
        let now = Instant::now();
        let later = now + Duration::from_millis(100);
        assert!((faded(Some((0.8, now)), later) - 0.4).abs() < 1e-3);
        assert_eq!(faded(None, now), 0.0);
    }

    /// Listens to what this computer plays: only when asked, a build machine plays nothing.
    #[test]
    #[ignore]
    fn the_real_desktop_sound() {
        #[cfg(windows)]
        eprintln!("inputs: {:?}", crate::native::microphones());
        let audio = Audio::default();
        audio.sync(&[DESKTOP.into()]);
        let start = Instant::now();
        let mut me = Listener::default();
        let (mut taken, mut heard, mut loudest) = (0, 0, 0.0f32);
        while start.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(20));
            let due = (start.elapsed().as_secs_f64() * RATE as f64) as usize;
            let mix = audio.mix(&mut me, &[(DESKTOP.into(), 1.0)], due - taken);
            taken = due;
            heard += mix.iter().filter(|s| s[0] != 0.0 || s[1] != 0.0).count();
            loudest = loudest.max(audio.level(DESKTOP));
        }
        eprintln!("{heard} samples heard out of {taken}, loudest {loudest:.3}");
        assert_eq!(audio.error(DESKTOP), None);
    }
}
