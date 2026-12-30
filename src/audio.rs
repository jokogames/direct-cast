//! Sound: the inputs being listened to, how loud each is, and their mix.
//!
//! Every input runs on its own thread and gives stereo samples at 48 kHz. Whoever sends the
//! sound away (`mix`) asks for as many as its clock says; an input that has none counts as
//! silent, so the mix never waits.

mod filters;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::hotkeys::Action;
use crate::sync::lock;
pub use filters::{Chain, DELAY_MAX, Filters, decibels, gain};

pub const RATE: usize = 48_000;

/// The device name standing for what the computer plays.
pub const DESKTOP: &str = "@desktop";
/// Before the name of a device that plays: only what it plays.
pub const OUTPUT: &str = "@output:";
/// Before the name of a program: only what it plays.
pub const APP: &str = "@app:";

/// Whether this is something the computer plays rather than a microphone.
pub fn is_played(name: &str) -> bool {
    name == DESKTOP || name.starts_with(OUTPUT) || name.starts_with(APP)
}

/// Settings of the sound that hold for every scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Desk {
    /// By input.
    pub inputs: BTreeMap<String, Filters>,
    /// The volume of everything together.
    pub master: f32,
    /// How much what the computer plays goes down when someone speaks, in dB.
    pub duck_db: f32,
    /// Where monitored inputs are heard; empty for the usual device.
    pub monitor: String,
}

impl Default for Desk {
    fn default() -> Self {
        Self {
            inputs: BTreeMap::new(),
            master: 1.0,
            duck_db: 0.0,
            monitor: String::new(),
        }
    }
}

/// Louder than this, in dB, someone speaks.
const VOICE_DB: f32 = -35.0;

/// What a listener wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// What goes to viewers.
    All,
    /// Microphones alone.
    Voices,
    /// What the computer plays, alone.
    Played,
}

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
    filters: Mutex<Filters>,
    chain: Mutex<Chain>,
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
        let mut samples: Vec<Sample> = samples.collect();
        let filters = lock(&self.0.filters).clone();
        lock(&self.0.chain).process(&filters, &mut samples);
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
    /// The volume goes from the first to the second.
    fn add_to(&self, mix: &mut [Sample], volume: [f32; 2], place: &mut Option<Place>) {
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
        let step = (volume[1] - volume[0]) / mix.len().max(1) as f32;
        let mut volume = volume[0];
        for (out, s) in mix.iter_mut().zip(samples) {
            volume += step;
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
pub struct Listener {
    part: Part,
    places: HashMap<String, Place>,
    /// The volume left to what the computer plays, for voices to be heard.
    ducked: f32,
}

impl Default for Listener {
    fn default() -> Self {
        Self::to(Part::All)
    }
}

impl Listener {
    pub fn to(part: Part) -> Self {
        Self {
            part,
            places: HashMap::new(),
            ducked: 1.0,
        }
    }
}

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
    desk: Mutex<Desk>,
    monitor: Mutex<Option<Monitor>>,
}

/// Plays the monitored inputs; its thread ends by itself soon after this is dropped.
struct Monitor {
    device: String,
    shared: Arc<Playing>,
}

#[derive(Default)]
struct Playing {
    stop: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

impl Audio {
    /// Starts the inputs `wanted` asks for, stops the others, and follows the settings.
    pub fn sync(self: &Arc<Self>, wanted: &[String], desk: &Desk) {
        self.listen(wanted);
        self.set(desk);
        let heard = |name: &String| desk.inputs.get(name).is_some_and(|f| f.monitor);
        let device = wanted.iter().any(heard).then_some(&desk.monitor);
        let mut monitor = lock(&self.monitor);
        if monitor.as_ref().map(|m| &m.device) != device {
            *monitor = device.map(|d| self.play(d.clone()));
        }
    }

    fn set(&self, desk: &Desk) {
        let mut now = lock(&self.desk);
        if *now != *desk {
            now.clone_from(desk);
        }
        for (name, input) in lock(&self.inputs).iter() {
            let wanted = desk.inputs.get(name).cloned().unwrap_or_default();
            let mut filters = lock(&input.0.0.filters);
            if *filters != wanted {
                *filters = wanted;
            }
        }
    }

    fn play(self: &Arc<Self>, device: String) -> Monitor {
        let shared = Arc::new(Playing::default());
        #[cfg(windows)]
        {
            let (audio, shared, device) = (Arc::downgrade(self), shared.clone(), device.clone());
            let play = move || monitor(&audio, &shared, &device);
            // Without a thread nothing is heard, and nothing else suffers.
            let _ = std::thread::Builder::new()
                .name("monitor".into())
                .spawn(play);
        }
        Monitor { device, shared }
    }

    /// Why monitored inputs are not heard, if something is wrong.
    pub fn monitor_error(&self) -> Option<String> {
        let monitor = lock(&self.monitor);
        monitor.as_ref().and_then(|m| lock(&m.shared.error).clone())
    }

    fn listen(&self, wanted: &[String]) {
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

    /// Does what a shortcut asks of the microphones, if it is about them. Called where the key is
    /// heard: it works even when the window is not being drawn.
    pub fn obey(&self, action: &Action) {
        match action {
            Action::Mute => _ = self.muted.fetch_xor(true, Ordering::Relaxed),
            Action::CutMics => self.mute(true),
            Action::OpenMics => self.mute(false),
            _ => {}
        }
    }

    /// How loud an input is for viewers: nothing once the microphones are cut.
    pub fn heard_level(&self, name: &str) -> f32 {
        if self.is_muted() && !is_played(name) {
            return 0.0;
        }
        self.level(name)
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
        let (master, duck) = {
            let desk = lock(&self.desk);
            (desk.master, gain(-desk.duck_db.max(0.0)))
        };
        let running = lock(&self.inputs);
        let is_heard = |name: &str| inputs.iter().any(|(n, v)| n == name && *v > 0.0);
        let speaks = !self.is_muted()
            && running.iter().any(|(name, input)| {
                !is_played(name) && is_heard(name) && input.0.level() > gain(VOICE_DB)
            });
        // Down in about 0.1 s, back up in about 1 s.
        let (goal, time) = if speaks { (duck, 0.05) } else { (1.0, 0.4) };
        let near = 1.0 - (-(frames as f32) / (time * RATE as f32)).exp();
        let before = listener.ducked;
        listener.ducked += (goal - before) * near;
        for (name, input) in running.iter() {
            // The same input twice is heard once, as loud as both.
            let volume = inputs.iter().filter(|(n, _)| n == name).map(|(_, v)| v);
            let played = is_played(name);
            let cut = match listener.part {
                Part::All => self.is_muted() && !played,
                Part::Voices => self.is_muted() || played,
                Part::Played => !played,
            };
            let volume: f32 = if cut { 0.0 } else { volume.sum() };
            let volume = match (listener.part, played) {
                (Part::All, true) => [volume * before, volume * listener.ducked],
                _ => [volume; 2],
            };
            let mut place = listener.places.get(name).copied();
            input.0.add_to(&mut mix, volume, &mut place);
            if let Some(place) = place {
                listener.places.insert(name.clone(), place);
            }
        }
        let master = if listener.part == Part::All {
            master
        } else {
            1.0
        };
        for v in mix.iter_mut().flatten() {
            *v = limited(*v * master);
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

/// Plays the monitored inputs on `device` until told to stop.
#[cfg(windows)]
fn monitor(audio: &Weak<Audio>, playing: &Playing, device: &str) {
    let mut listener = Listener::to(Part::Voices);
    let mut next = |frames| {
        let audio = audio.upgrade()?;
        if playing.stop.load(Ordering::Relaxed) {
            return None;
        }
        let inputs: Vec<(String, f32)> = {
            let desk = lock(&audio.desk);
            let heard = desk.inputs.iter().filter(|(_, f)| f.monitor);
            heard.map(|(name, _)| (name.clone(), 1.0)).collect()
        };
        *lock(&playing.error) = None;
        Some(audio.mix(&mut listener, &inputs, frames))
    };
    while !playing.stop.load(Ordering::Relaxed) && audio.strong_count() > 0 {
        if let Err(why) = crate::native::play(device, &mut next) {
            *lock(&playing.error) = Some(why);
            std::thread::sleep(Duration::from_secs(1));
        }
    }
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
        audio.pretend("a", 0.5);
        assert_eq!(audio.heard_level("a"), 0.0);
        audio.obey(&Action::OpenMics);
        assert!(audio.heard_level("a") > 0.1);
        for (action, muted) in [
            (Action::CutMics, true),
            (Action::CutMics, true),
            (Action::Mute, false),
            (Action::Mute, true),
            (Action::Record, true),
            (Action::OpenMics, false),
        ] {
            audio.obey(&action);
            assert_eq!(audio.is_muted(), muted, "{action:?}");
        }
    }

    #[test]
    fn tracks_hold_only_their_part() {
        let audio = with("a", 0.2, PRIMED);
        let sink = Sink::default();
        sink.push(std::iter::repeat_n([0.1; 2], PRIMED));
        lock(&audio.inputs).insert(format!("{APP}game.exe"), Input(sink));
        let all = [("a".to_owned(), 1.0), (format!("{APP}game.exe"), 1.0)];
        let hear = |part| audio.mix(&mut Listener::to(part), &all, 1)[0][0];
        assert_eq!((hear(Part::Voices), hear(Part::Played)), (0.2, 0.1));
        assert!((hear(Part::All) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn the_computer_goes_down_when_someone_speaks() {
        let audio = with(DESKTOP, 0.1, KEPT);
        audio.set(&Desk {
            duck_db: 20.0,
            master: 0.5,
            ..Default::default()
        });
        let all = [("a".to_owned(), 1.0), (DESKTOP.to_owned(), 1.0)];
        let mut me = Listener::default();
        assert!((audio.mix(&mut me, &all, 1)[0][0] - 0.05).abs() < 1e-3);
        // Someone speaks, but nothing of it is left to hear.
        audio.pretend("a", 0.5);
        audio.mix(&mut me, &all, RATE);
        assert!(me.ducked < 0.11, "{}", me.ducked);
        audio.mute(true);
        audio.mix(&mut me, &all, RATE * 4);
        assert!(me.ducked > 0.99, "{}", me.ducked);
    }

    #[test]
    fn filters_are_applied_to_their_input() {
        let audio = with("a", 0.0, 0);
        let mut desk = Desk::default();
        desk.inputs.entry("a".into()).or_default().gain_db = 20.0;
        audio.set(&desk);
        lock(&audio.inputs)["a"]
            .0
            .push(std::iter::repeat_n([0.01; 2], PRIMED));
        let mix = audio.mix(&mut Listener::default(), &[("a".into(), 1.0)], 1);
        assert!((mix[0][0] - 0.1).abs() < 1e-4);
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

    /// Listens to DIRECT_CAST_APP, the file name of a program that plays something.
    #[test]
    #[ignore]
    fn one_real_program() {
        #[cfg(windows)]
        eprintln!(
            "programs {:?}, outputs {:?}, encoders {:?}",
            crate::native::playing_apps(),
            crate::native::outputs(),
            crate::native::video_encoders()
        );
        let name = format!("{APP}{}", std::env::var("DIRECT_CAST_APP").unwrap());
        let audio = Arc::new(Audio::default());
        audio.sync(std::slice::from_ref(&name), &Desk::default());
        let mut loudest = 0.0f32;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(30));
            loudest = loudest.max(audio.level(&name));
        }
        eprintln!("loudest {loudest:.4}, {:?}", audio.error(&name));
        assert_eq!(audio.error(&name), None);
    }

    /// Opens the first microphone and only looks at its level: nothing is kept.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn a_real_microphone() {
        let name = crate::native::microphones().remove(0);
        let mut desk = Desk::default();
        desk.inputs.insert(name.clone(), Filters::clear_voice());
        let audio = Arc::new(Audio::default());
        audio.sync(std::slice::from_ref(&name), &desk);
        let mut loudest = 0.0f32;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(30));
            loudest = loudest.max(audio.level(&name));
        }
        eprintln!("{name}: loudest {loudest:.5}, {:?}", audio.error(&name));
        assert_eq!(audio.error(&name), None);
    }

    /// A voice, cut then given back by global shortcuts really pressed (F23 and F24,
    /// which no keyboard has), measured in the mix that streams and recordings take.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn a_voice_cut_by_real_keys() {
        use crate::native::{Hotkeys, Pressed};
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, keybd_event,
        };
        let name = "voice".to_owned();
        let audio = Arc::new(Audio::default());
        let sink = Sink::default();
        lock(&audio.inputs).insert(name.clone(), Input(sink.clone()));
        std::thread::spawn(move || {
            let (start, mut given) = (Instant::now(), 0);
            while !sink.stopped() {
                std::thread::sleep(Duration::from_millis(10));
                let due = (start.elapsed().as_secs_f64() * RATE as f64) as usize;
                sink.push((given..due).map(|i| [(i as f32 * 0.05).sin() * 0.3; 2]));
                given = due;
            }
        });
        let obeying = audio.clone();
        let keys = Hotkeys::new(move |p| match p {
            Pressed::Do(action) => obeying.obey(&action),
            Pressed::Taken(combo) => panic!("{combo} is taken"),
        });
        keys.set(vec![
            ("F23".parse().unwrap(), Action::CutMics),
            ("F24".parse().unwrap(), Action::OpenMics),
        ]);
        std::thread::sleep(Duration::from_secs(1));
        let mut me = Listener::default();
        let mut listen = |key: Option<u8>| {
            if let Some(key) = key {
                // SAFETY: plain numbers.
                unsafe {
                    keybd_event(key, 0, KEYBD_EVENT_FLAGS(0), 0);
                    keybd_event(key, 0, KEYEVENTF_KEYUP, 0);
                }
            }
            std::thread::sleep(Duration::from_millis(200));
            let (start, mut taken, mut loudest) = (Instant::now(), 0, 0.0f32);
            while start.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(20));
                let due = (start.elapsed().as_secs_f64() * RATE as f64) as usize;
                let mix = audio.mix(&mut me, &[(name.clone(), 1.0)], due - taken);
                taken = due;
                loudest = mix.iter().flatten().fold(loudest, |l, v| l.max(v.abs()));
            }
            loudest
        };
        let (open, cut, back) = (listen(None), listen(Some(0x86)), listen(Some(0x87)));
        eprintln!("open {open:.6}, cut {cut:.6}, open again {back:.6}");
        assert!(open > 0.2 && cut == 0.0 && back > 0.2);
    }

    /// Listens to what this computer plays: only when asked, a build machine plays nothing.
    #[test]
    #[ignore]
    fn the_real_desktop_sound() {
        #[cfg(windows)]
        eprintln!("inputs: {:?}", crate::native::microphones());
        let audio = Arc::new(Audio::default());
        audio.sync(&[DESKTOP.into()], &Desk::default());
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
