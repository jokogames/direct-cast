//! What is done to the sound of an input before it is mixed: noise, tone, loudness, delay.
//!
//! Each input has one `Chain`, run by its own thread on every packet, so filters keep their
//! state whatever listens. Settings may change between two packets.

use std::collections::VecDeque;

use nnnoiseless::DenoiseState;
use serde::{Deserialize, Serialize};

use super::{RATE, Sample};

/// The longest delay, in milliseconds.
pub const DELAY_MAX: u32 = 2000;

/// The settings of an input. The default leaves the sound as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// More or less of it before anything else, in dB.
    pub gain_db: f32,
    /// From -1, only on the left, to 1, only on the right.
    pub balance: f32,
    /// Heard in the headphones.
    pub monitor: bool,
    /// Both sides become the same: for a microphone heard on one side only.
    pub mono: bool,
    /// Takes away fans, keyboards and hiss, keeping the voice.
    pub denoise: bool,
    /// Takes away rumble under this frequency; 0 for none.
    pub low_cut_hz: f32,
    /// Silent under this level, in dB.
    pub gate_db: Option<f32>,
    /// Low, middle and high tones, in dB.
    pub tones: [f32; 3],
    /// From 0 to 1: brings whispers and shouts closer.
    pub compress: f32,
    /// Never louder than this, in dB.
    pub limit_db: Option<f32>,
    pub delay_ms: u32,
}

impl Filters {
    /// A good start for a voice.
    pub fn clear_voice() -> Self {
        Self {
            mono: true,
            denoise: true,
            low_cut_hz: 80.0,
            gate_db: None,
            tones: [0.0, 0.0, 2.0],
            compress: 0.5,
            limit_db: Some(-3.0),
            ..Self::default()
        }
    }
}

pub fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn decibels(gain: f32) -> f32 {
    20.0 * gain.max(1e-6).log10()
}

/// How fast a level is followed, for a time in milliseconds.
fn pace(ms: f32) -> f32 {
    1.0 - (-1.0 / (ms * RATE as f32 / 1000.0)).exp()
}

#[derive(Default)]
pub struct Chain {
    denoise: Option<Box<[Denoise; 2]>>,
    low_cut: Biquad,
    tones: [Biquad; 3],
    gate: Gate,
    compressor: f32,
    limiter: f32,
    delayed: VecDeque<Sample>,
}

impl Chain {
    pub fn process(&mut self, f: &Filters, samples: &mut [Sample]) {
        if f.gain_db != 0.0 {
            let g = gain(f.gain_db);
            for v in samples.as_flattened_mut() {
                *v *= g;
            }
        }
        if f.mono {
            for s in samples.iter_mut() {
                *s = [(s[0] + s[1]) / 2.0; 2];
            }
        }
        if f.denoise {
            let sides = self.denoise.get_or_insert_with(Default::default);
            if f.mono {
                // The same on both sides: once is enough.
                for s in samples.iter_mut() {
                    *s = [sides[0].next(s[0]); 2];
                }
            } else {
                for s in samples.iter_mut() {
                    *s = [sides[0].next(s[0]), sides[1].next(s[1])];
                }
            }
        } else {
            self.denoise = None;
        }
        if f.low_cut_hz > 0.0 {
            self.low_cut.run(Shape::low_cut(f.low_cut_hz), samples);
        }
        let shapes = [
            Shape::low_shelf(200.0, f.tones[0]),
            Shape::peak(1500.0, f.tones[1]),
            Shape::high_shelf(5000.0, f.tones[2]),
        ];
        for ((tone, shape), db) in self.tones.iter_mut().zip(shapes).zip(f.tones) {
            if db != 0.0 {
                tone.run(shape, samples);
            }
        }
        if let Some(db) = f.gate_db {
            self.gate.run(gain(db), samples);
        }
        if f.compress > 0.0 {
            self.compress(f.compress.min(1.0), samples);
        }
        if let Some(db) = f.limit_db {
            self.limit(gain(db), samples);
        }
        if f.balance != 0.0 {
            let sides = [(1.0 - f.balance).min(1.0), (1.0 + f.balance).min(1.0)];
            for s in samples.iter_mut() {
                *s = [s[0] * sides[0], s[1] * sides[1]];
            }
        }
        self.delay(f.delay_ms.min(DELAY_MAX), samples);
    }

    /// Above a threshold loudness grows slower; what is lost on average is given back.
    fn compress(&mut self, amount: f32, samples: &mut [Sample]) {
        let threshold = -12.0 - 18.0 * amount;
        let slope = 1.0 - 1.0 / (1.0 + 3.0 * amount);
        let makeup = -threshold * slope * 0.5;
        let (attack, release) = (pace(5.0), pace(150.0));
        for s in samples {
            let peak = s[0].abs().max(s[1].abs());
            let speed = if peak > self.compressor {
                attack
            } else {
                release
            };
            self.compressor += (peak - self.compressor) * speed;
            let over = (decibels(self.compressor) - threshold).max(0.0);
            let g = gain(makeup - over * slope);
            *s = s.map(|v| v * g);
        }
    }

    /// Turned down at once when too loud, then slowly back.
    fn limit(&mut self, most: f32, samples: &mut [Sample]) {
        let release = pace(80.0);
        for s in samples {
            let peak = s[0].abs().max(s[1].abs());
            self.limiter += (peak - self.limiter) * release;
            self.limiter = self.limiter.max(peak);
            if self.limiter > most {
                let g = most / self.limiter;
                *s = s.map(|v| v * g);
            }
        }
    }

    fn delay(&mut self, ms: u32, samples: &mut [Sample]) {
        let wanted = ms as usize * RATE / 1000;
        if wanted == 0 && self.delayed.is_empty() {
            return;
        }
        // A new setting skips a little sound or adds a little silence.
        let extra = self.delayed.len().saturating_sub(wanted);
        self.delayed.drain(..extra);
        for _ in self.delayed.len()..wanted {
            self.delayed.push_front([0.0; 2]);
        }
        for s in samples {
            self.delayed.push_back(*s);
            *s = self.delayed.pop_front().unwrap_or_default();
        }
    }
}

/// Noise reduction works on blocks of 10 ms, so it gives them back that much later.
struct Denoise {
    state: Box<DenoiseState<'static>>,
    given: Vec<f32>,
    cleaned: [f32; DenoiseState::FRAME_SIZE],
}

impl Default for Denoise {
    fn default() -> Self {
        Self {
            state: DenoiseState::new(),
            given: Vec::with_capacity(DenoiseState::FRAME_SIZE),
            cleaned: [0.0; DenoiseState::FRAME_SIZE],
        }
    }
}

impl Denoise {
    fn next(&mut self, v: f32) -> f32 {
        let out = self.cleaned[self.given.len()] / 32768.0;
        // The network was taught with 16-bit samples.
        self.given.push(v * 32768.0);
        if self.given.len() == DenoiseState::FRAME_SIZE {
            self.state.process_frame(&mut self.cleaned, &self.given);
            self.given.clear();
        }
        out
    }
}

/// Opens at once, stays open between words, closes softly.
#[derive(Default)]
struct Gate {
    /// Samples it still stays open for.
    open: usize,
    gain: f32,
}

impl Gate {
    fn run(&mut self, threshold: f32, samples: &mut [Sample]) {
        let (rise, fall) = (pace(2.0), pace(60.0));
        for s in samples {
            if s[0].abs().max(s[1].abs()) >= threshold {
                self.open = RATE / 4;
            }
            let (goal, speed) = if self.open > 0 {
                (1.0, rise)
            } else {
                (0.0, fall)
            };
            self.open = self.open.saturating_sub(1);
            self.gain += (goal - self.gain) * speed;
            *s = s.map(|v| v * self.gain);
        }
    }
}

/// A filter's coefficients, from the usual formulas ("Audio EQ Cookbook").
#[derive(Clone, Copy)]
struct Shape {
    b: [f32; 3],
    a: [f32; 2],
}

impl Shape {
    fn new(b: [f32; 3], a: [f32; 3]) -> Self {
        Self {
            b: b.map(|v| v / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
        }
    }

    /// The angle's cosine, and its sine over twice the sharpness.
    fn angle(hz: f32, q: f32) -> (f32, f32) {
        let (sin, cos) = (std::f32::consts::TAU * hz / RATE as f32).sin_cos();
        (cos, sin / (2.0 * q))
    }

    fn low_cut(hz: f32) -> Self {
        let (cos, alpha) = Self::angle(hz, std::f32::consts::FRAC_1_SQRT_2);
        let b = (1.0 + cos) / 2.0;
        Self::new([b, -2.0 * b, b], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
    }

    fn peak(hz: f32, db: f32) -> Self {
        let (cos, alpha) = Self::angle(hz, 0.7);
        let a = gain(db / 2.0);
        Self::new(
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        )
    }

    fn low_shelf(hz: f32, db: f32) -> Self {
        Self::shelf(hz, db, 1.0)
    }

    fn high_shelf(hz: f32, db: f32) -> Self {
        Self::shelf(hz, db, -1.0)
    }

    /// `side` is 1 for the low tones, -1 for the high ones.
    fn shelf(hz: f32, db: f32, side: f32) -> Self {
        let (cos, alpha) = Self::angle(hz, std::f32::consts::FRAC_1_SQRT_2);
        let a = gain(db / 2.0);
        let (up, down, root) = (a + 1.0, a - 1.0, 2.0 * a.sqrt() * alpha);
        let cos = cos * side;
        Self::new(
            [
                a * (up - down * cos + root),
                2.0 * a * (down - up * cos) * side,
                a * (up - down * cos - root),
            ],
            [
                up + down * cos + root,
                -2.0 * (down + up * cos) * side,
                up + down * cos - root,
            ],
        )
    }
}

#[derive(Default)]
struct Biquad([[f32; 2]; 2]);

impl Biquad {
    fn run(&mut self, s: Shape, samples: &mut [Sample]) {
        for sample in samples {
            for (v, z) in sample.iter_mut().zip(&mut self.0) {
                let out = s.b[0] * *v + z[0];
                z[0] = s.b[1] * *v - s.a[0] * out + z[1];
                z[1] = s.b[2] * *v - s.a[1] * out;
                *v = out;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second of a tone.
    fn tone(hz: f32, level: f32) -> Vec<Sample> {
        let step = std::f32::consts::TAU * hz / RATE as f32;
        (0..RATE)
            .map(|i| [level * (i as f32 * step).sin(); 2])
            .collect()
    }

    /// Its peak once the filters have settled.
    fn peak(f: &Filters, mut samples: Vec<Sample>) -> f32 {
        let mut chain = Chain::default();
        for packet in samples.chunks_mut(441) {
            chain.process(f, packet);
        }
        let end = &samples[RATE / 2..];
        end.iter().fold(0.0, |m, s| m.max(s[0].abs()))
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.02, "{a} is not {b}");
    }

    #[test]
    fn nothing_asked_changes_nothing() {
        let mut samples = tone(440.0, 0.5);
        Chain::default().process(&Filters::default(), &mut samples);
        assert_eq!(samples, tone(440.0, 0.5));
    }

    #[test]
    fn tones_change_only_their_part() {
        let f = |tones| Filters {
            tones,
            ..Default::default()
        };
        near(peak(&f([6.0, 0.0, 0.0]), tone(40.0, 0.4)), 0.4 * gain(6.0));
        near(peak(&f([6.0, 0.0, 0.0]), tone(6000.0, 0.4)), 0.4);
        near(
            peak(&f([0.0, -6.0, 0.0]), tone(1500.0, 0.4)),
            0.4 * gain(-6.0),
        );
        near(
            peak(&f([0.0, 0.0, 6.0]), tone(15000.0, 0.4)),
            0.4 * gain(6.0),
        );
        near(peak(&f([0.0, 0.0, 6.0]), tone(100.0, 0.4)), 0.4);
    }

    #[test]
    fn rumble_goes_and_voices_stay() {
        let f = Filters {
            low_cut_hz: 100.0,
            ..Default::default()
        };
        assert!(peak(&f, tone(20.0, 0.5)) < 0.05);
        near(peak(&f, tone(1000.0, 0.5)), 0.5);
    }

    #[test]
    fn the_gate_closes_on_quiet_sound() {
        let f = Filters {
            gate_db: Some(-30.0),
            ..Default::default()
        };
        assert!(peak(&f, tone(440.0, 0.01)) < 0.001);
        near(peak(&f, tone(440.0, 0.5)), 0.5);
    }

    #[test]
    fn compressing_brings_levels_closer_and_the_limit_holds() {
        let f = Filters {
            compress: 1.0,
            ..Default::default()
        };
        let ratio = |f: &Filters| peak(f, tone(440.0, 0.5)) / peak(f, tone(440.0, 0.05));
        assert!(ratio(&f) < 6.0, "{}", ratio(&f));
        let f = Filters {
            limit_db: Some(-6.0),
            ..Default::default()
        };
        assert!(peak(&f, tone(440.0, 1.0)) <= gain(-6.0) + 1e-4);
        near(peak(&f, tone(440.0, 0.2)), 0.2);
    }

    #[test]
    fn a_delay_moves_the_sound() {
        let mut samples = vec![[0.0; 2]; RATE];
        samples[0] = [1.0; 2];
        let f = Filters {
            delay_ms: 100,
            ..Default::default()
        };
        let mut chain = Chain::default();
        for packet in samples.chunks_mut(480) {
            chain.process(&f, packet);
        }
        assert_eq!(samples.iter().position(|s| s[0] == 1.0), Some(RATE / 10));
    }

    #[test]
    fn a_fan_is_silenced() {
        let (mut seed, mut low) = (1u32, 0.0f32);
        let noise: Vec<Sample> = (0..RATE * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Mostly low tones, as fans make.
                low += ((seed >> 16) as f32 / 65536.0 - 0.5 - low) * 0.05;
                [low * 0.3; 2]
            })
            .collect();
        let f = Filters {
            mono: true,
            denoise: true,
            ..Default::default()
        };
        let energy = |s: &[Sample]| s[RATE * 3..].iter().map(|s| s[0] * s[0]).sum::<f32>();
        let mut cleaned = noise.clone();
        let mut chain = Chain::default();
        for packet in cleaned.chunks_mut(441) {
            chain.process(&f, packet);
        }
        let left = energy(&cleaned) / energy(&noise);
        assert!(left < 0.01, "{left} of the noise is left");
    }
}
