//! What the mouse does to a source, as plain geometry: moving, resizing, cropping, turning, and
//! what pulls it on the way. Everything is in canvas pixels and starts from the source as it was
//! when the button went down, so nothing adds up and going back really goes back.

use eframe::egui::emath::Rot2;
use eframe::egui::{Pos2, Vec2, pos2, vec2};

use crate::scene::{Canvas, Fit, Source, SourceKind};

/// Nothing gets smaller than this.
const SMALLEST: f32 = 16.0;
/// Turning by steps, and how near a quarter turn pulls, in degrees.
const STEP: f32 = 15.0;
const NEAR: f32 = 3.0;

/// Where a source is on the canvas: its rectangle before rotation, and its angle.
#[derive(Clone, Copy, Debug)]
pub struct Outline {
    pub rect: [f32; 4],
    pub angle: f32,
}

impl Outline {
    pub fn center(&self) -> Pos2 {
        let [x, y, w, h] = self.rect;
        pos2(x + w / 2.0, y + h / 2.0)
    }

    /// The point `across` and `down` from the center, 1 being the edge.
    pub fn at(&self, across: f32, down: f32) -> Pos2 {
        let [_, _, w, h] = self.rect;
        let from_center = vec2(across * w / 2.0, down * h / 2.0);
        self.center() + Rot2::from_angle(self.angle) * from_center
    }

    pub fn corners(&self) -> [Pos2; 4] {
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| self.at(x, y))
    }

    pub fn contains(&self, p: Pos2) -> bool {
        let [_, _, w, h] = self.rect;
        let d = Rot2::from_angle(-self.angle) * (p - self.center());
        d.x.abs() <= w / 2.0 && d.y.abs() <= h / 2.0
    }

    /// Its left, middle and right, then its top, middle and bottom, as seen once turned.
    fn lines(&self) -> [[f32; 3]; 2] {
        let corners = self.corners();
        [corners.map(|p| p.x), corners.map(|p| p.y)].map(|v| {
            let low = v.into_iter().fold(f32::INFINITY, f32::min);
            let high = v.into_iter().fold(f32::NEG_INFINITY, f32::max);
            [low, (low + high) / 2.0, high]
        })
    }
}

/// What a drag does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grip {
    Body,
    /// A corner or a side: -1, 0 or 1 across, then down.
    Edge(f32, f32),
    Turn,
}

/// The keys held while dragging.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// The lines that pull what comes near.
#[derive(Clone, Debug, Default)]
pub struct Magnets {
    pub across: Vec<f32>,
    pub down: Vec<f32>,
    /// How near is near.
    pub reach: f32,
}

impl Magnets {
    /// The edges and middle of the canvas and of the `others`.
    pub fn new(canvas: Canvas, others: impl Iterator<Item = Outline>, reach: f32) -> Self {
        let (w, h) = (canvas.width as f32, canvas.height as f32);
        let mut out = Self {
            across: vec![0.0, w / 2.0, w],
            down: vec![0.0, h / 2.0, h],
            reach,
        };
        for [across, down] in others.map(|o| o.lines()) {
            out.across.extend(across);
            out.down.extend(down);
        }
        out
    }
}

/// The nearest pull on any of `lines`: how far to go, and the line reached.
fn pull(lines: &[f32], magnets: &[f32], reach: f32) -> Option<(f32, f32)> {
    let pairs = lines
        .iter()
        .flat_map(|line| magnets.iter().map(move |m| (m - line, *m)));
    pairs
        .filter(|(d, _)| d.abs() <= reach)
        .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
}

/// The lines reached, to be shown: vertical, then horizontal.
pub type Guides = [Option<f32>; 2];

/// A drag under way.
#[derive(Clone, Debug)]
pub struct Drag {
    pub grip: Grip,
    pub from: Pos2,
    pub source: Source,
    pub outline: Outline,
}

impl Drag {
    /// The source with the pointer at `to`, and the lines that hold it.
    pub fn apply(&self, to: Pos2, keys: Keys, magnets: &Magnets) -> (Source, Guides) {
        let mut src = self.source.clone();
        let guides = match self.grip {
            Grip::Body => self.shift(&mut src, to - self.from, keys, magnets),
            Grip::Edge(x, y) if keys.alt => {
                self.crop(&mut src, to - self.from, (x, y));
                [None, None]
            }
            Grip::Edge(x, y) => self.resize(&mut src, to - self.from, (x, y), keys, magnets),
            Grip::Turn => {
                src.look.rotation = self.turn(to, keys);
                [None, None]
            }
        };
        (src, guides)
    }

    fn shift(&self, src: &mut Source, mut d: Vec2, keys: Keys, magnets: &Magnets) -> Guides {
        let still = match (keys.shift, d.x.abs() < d.y.abs()) {
            (false, _) => [false, false],
            (true, along) => [along, !along],
        };
        for axis in [0, 1].into_iter().filter(|a| still[*a]) {
            d[axis] = 0.0;
        }
        let mut guides = [None, None];
        if !keys.ctrl {
            let lines = self.outline.lines();
            let all = [&magnets.across, &magnets.down];
            for axis in [0, 1].into_iter().filter(|a| !still[*a]) {
                let moved = lines[axis].map(|l| l + d[axis]);
                if let Some((more, line)) = pull(&moved, all[axis], magnets.reach) {
                    d[axis] += more;
                    guides[axis] = Some(line);
                }
            }
        }
        src.x += d.x;
        src.y += d.y;
        guides
    }

    fn resize(
        &self,
        src: &mut Source,
        d: Vec2,
        (x, y): (f32, f32),
        keys: Keys,
        magnets: &Magnets,
    ) -> Guides {
        let [_, _, w, h] = self.outline.rect;
        if w <= 0.0 || h <= 0.0 {
            return [None, None];
        }
        let d = Rot2::from_angle(-self.outline.angle) * d;
        let mut size = vec2(w + x * d.x, h + y * d.y);
        let raster = src.kind.is_raster();
        // A text has the proportions of its letters.
        let keeps = !raster || (x != 0.0 && y != 0.0 && !keys.shift);
        let whole = |k: f32| vec2(w, h) * k.max(SMALLEST / w.min(h));
        if keeps {
            size = whole((size.x * w + size.y * h) / (w * w + h * h));
        }

        let mut guides = [None, None];
        if !keys.ctrl && self.outline.angle == 0.0 {
            // The side that moves is pulled, the one across from it stays.
            let start = self.outline.rect;
            let hold = |axis: usize, size: f32| {
                let side = [x, y][axis];
                let [from, len] = [start[axis], start[axis + 2]];
                let fixed = if side < 0.0 { from + len } else { from };
                let all = [&magnets.across, &magnets.down][axis];
                let found = pull(&[fixed + side * size], all, magnets.reach);
                found
                    .filter(|_| side != 0.0)
                    .map(|(more, line)| (more, size + side * more, line))
            };
            let mut held = [hold(0, size.x), hold(1, size.y)];
            if keeps {
                // One size for both: the nearest wins.
                let far = |h: Option<(f32, f32, f32)>| h.map_or(f32::INFINITY, |h| h.0.abs());
                let axis = usize::from(far(held[1]) < far(held[0]));
                held[1 - axis] = None;
                if let Some((_, len, _)) = held[axis] {
                    size = whole(len / [w, h][axis]);
                }
            }
            for axis in [0, 1] {
                if let Some((_, len, line)) = held[axis] {
                    guides[axis] = Some(line);
                    if !keeps {
                        size[axis] = len;
                    }
                }
            }
        }
        let size = size.max(Vec2::splat(SMALLEST.min(w).min(h)));
        self.keep_opposite(src, size, (x, y));
        match &mut src.kind {
            SourceKind::Text {
                size: letters,
                style,
                ..
            } => {
                let k = size.x / w;
                *letters *= k;
                style.outline *= k;
            }
            _ => {
                (src.width, src.height) = (size.x, size.y);
                if !keeps && src.look.fit == Fit::Contain {
                    src.look.fit = Fit::Stretch;
                }
            }
        }
        guides
    }

    /// Places the center so that, at this new size, the side opposite to the grip has not moved.
    fn keep_opposite(&self, src: &mut Source, size: Vec2, (x, y): (f32, f32)) {
        let [_, _, w, h] = self.outline.rect;
        let d = vec2(x * (size.x - w) / 2.0, y * (size.y - h) / 2.0);
        let d = Rot2::from_angle(self.outline.angle) * d;
        src.x += d.x;
        src.y += d.y;
    }

    /// Cuts from the side held, or gives back what was cut.
    fn crop(&self, src: &mut Source, d: Vec2, (x, y): (f32, f32)) {
        const MOST: f32 = 0.95;
        let d = Rot2::from_angle(-self.outline.angle) * d;
        let [_, _, w, h] = self.outline.rect;
        let mut size = vec2(w, h);
        for (axis, side, flipped) in [(0, x, src.look.flip_h), (1, y, src.look.flip_v)] {
            if side == 0.0 {
                continue;
            }
            // A mirrored picture shows its right side on the left.
            let cut = if (side > 0.0) != flipped {
                axis + 2
            } else {
                axis
            };
            let other = src.look.crop[(cut + 2) % 4];
            let shown = 1.0 - src.look.crop[cut] - other;
            if shown <= 0.0 {
                continue;
            }
            let full = size[axis] / shown;
            let now = src.look.crop[cut] - side * d[axis] / full;
            let now = now.clamp(0.0, (MOST - other).max(0.0));
            src.look.crop[cut] = now;
            size[axis] = full * (1.0 - now - other);
        }
        self.keep_opposite(src, size, (x, y));
        if src.kind.is_raster() {
            (src.width, src.height) = (size.x, size.y);
        }
    }

    fn turn(&self, to: Pos2, keys: Keys) -> f32 {
        let d = to - self.outline.center();
        // The grip is above the source.
        let angle = d.angle().to_degrees() + 90.0;
        let quarter = (angle / 90.0).round() * 90.0;
        let angle = if keys.shift {
            (angle / STEP).round() * STEP
        } else if !keys.ctrl && (angle - quarter).abs() < NEAR {
            quarter
        } else {
            angle.round()
        };
        if angle > 180.0 { angle - 360.0 } else { angle }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANVAS: Canvas = Canvas::HD;
    const FREE: Keys = Keys {
        shift: false,
        ctrl: true,
        alt: false,
    };
    const PULLED: Keys = Keys {
        ctrl: false,
        ..FREE
    };

    /// A 200×100 image with its top left corner at 100, 100.
    fn image() -> Source {
        let kind = SourceKind::Image { path: "x".into() };
        let mut src = Source::new("Image", kind, CANVAS);
        (src.x, src.y, src.width, src.height) = (200.0, 150.0, 200.0, 100.0);
        src
    }

    fn drag(grip: Grip, source: Source) -> Drag {
        let (w, h) = (source.width, source.height);
        Drag {
            grip,
            from: pos2(0.0, 0.0),
            outline: Outline {
                rect: [source.x - w / 2.0, source.y - h / 2.0, w, h],
                angle: source.look.rotation.to_radians(),
            },
            source,
        }
    }

    fn magnets() -> Magnets {
        Magnets::new(CANVAS, std::iter::empty(), 8.0)
    }

    fn sides(s: &Source) -> [f32; 4] {
        let (w, h) = (s.width / 2.0, s.height / 2.0);
        [s.x - w, s.y - h, s.x + w, s.y + h].map(|v| (v * 100.0).round() / 100.0)
    }

    #[test]
    fn moving_is_pulled_by_edges_and_middle() {
        let drag = drag(Grip::Body, image());
        let (s, guides) = drag.apply(pos2(-95.0, 40.0), PULLED, &magnets());
        assert_eq!((s.x, s.y, guides), (100.0, 190.0, [Some(0.0), None]));
        let (s, guides) = drag.apply(pos2(435.0, 215.0), PULLED, &magnets());
        assert_eq!((s.x, s.y), (640.0, 360.0));
        assert_eq!(guides, [Some(640.0), Some(360.0)]);
        let (s, guides) = drag.apply(pos2(-95.0, 40.0), FREE, &magnets());
        assert_eq!((s.x, guides), (105.0, [None, None]));
    }

    #[test]
    fn moving_is_pulled_by_other_sources() {
        let other = Outline {
            rect: [500.0, 300.0, 100.0, 50.0],
            angle: 0.0,
        };
        let magnets = Magnets::new(CANVAS, std::iter::once(other), 8.0);
        let (s, guides) = drag(Grip::Body, image()).apply(pos2(203.0, 0.0), PULLED, &magnets);
        // Its right side meets their left side.
        assert_eq!((s.x + 100.0, guides[0]), (500.0, Some(500.0)));
    }

    #[test]
    fn shift_moves_along_one_axis() {
        let keys = Keys {
            shift: true,
            ..PULLED
        };
        let (s, _) = drag(Grip::Body, image()).apply(pos2(50.0, 9.0), keys, &magnets());
        assert_eq!((s.x, s.y), (250.0, 150.0));
    }

    #[test]
    fn a_corner_keeps_the_proportions_unless_shift() {
        let drag = drag(Grip::Edge(1.0, 1.0), image());
        let (s, _) = drag.apply(pos2(200.0, 100.0), FREE, &magnets());
        assert_eq!(sides(&s), [100.0, 100.0, 500.0, 300.0]);
        assert_eq!(s.look.fit, Fit::Contain);
        let keys = Keys {
            shift: true,
            ..FREE
        };
        let (s, _) = drag.apply(pos2(50.0, 100.0), keys, &magnets());
        assert_eq!(sides(&s), [100.0, 100.0, 350.0, 300.0]);
        assert_eq!(s.look.fit, Fit::Stretch);
    }

    #[test]
    fn a_side_moves_alone() {
        let (s, _) =
            drag(Grip::Edge(-1.0, 0.0), image()).apply(pos2(-50.0, 70.0), FREE, &magnets());
        assert_eq!(sides(&s), [50.0, 100.0, 300.0, 200.0]);
    }

    #[test]
    fn resizing_is_pulled_too() {
        let drag = drag(Grip::Edge(-1.0, -1.0), image());
        let (s, guides) = drag.apply(pos2(-96.0, -48.0), PULLED, &magnets());
        assert_eq!(sides(&s)[0], 0.0);
        assert_eq!((s.width / s.height, guides[0]), (2.0, Some(0.0)));
    }

    #[test]
    fn a_turned_source_keeps_its_opposite_corner() {
        let mut src = image();
        src.look.rotation = 90.0;
        let drag = drag(Grip::Edge(1.0, 0.0), src);
        let before = drag.outline.at(-1.0, 0.0);
        // Its right side is now at the bottom.
        let (s, _) = drag.apply(pos2(0.0, 60.0), FREE, &magnets());
        assert!((s.width - 260.0).abs() < 0.01);
        let after = super::tests::drag(Grip::Body, s).outline.at(-1.0, 0.0);
        assert!(before.distance(after) < 0.01);
    }

    #[test]
    fn alt_crops() {
        let keys = Keys { alt: true, ..FREE };
        let (s, _) = drag(Grip::Edge(-1.0, 0.0), image()).apply(pos2(50.0, 0.0), keys, &magnets());
        assert_eq!(s.look.crop, [0.25, 0.0, 0.0, 0.0]);
        assert_eq!(sides(&s), [150.0, 100.0, 300.0, 200.0]);
        let (s, _) = drag(Grip::Edge(-1.0, 0.0), s).apply(pos2(-500.0, 0.0), keys, &magnets());
        assert_eq!(sides(&s), [100.0, 100.0, 300.0, 200.0]);
        let mut mirrored = image();
        mirrored.look.flip_h = true;
        let (s, _) = drag(Grip::Edge(-1.0, 0.0), mirrored).apply(pos2(50.0, 0.0), keys, &magnets());
        assert_eq!(s.look.crop, [0.0, 0.0, 0.25, 0.0]);
    }

    #[test]
    fn turning_stops_at_quarters_and_steps() {
        let drag = drag(Grip::Turn, image());
        let at = |degrees: f32, keys| {
            let d = Rot2::from_angle(degrees.to_radians()) * vec2(0.0, -100.0);
            drag.apply(pos2(200.0, 150.0) + d, keys, &magnets())
                .0
                .look
                .rotation
        };
        assert_eq!((at(88.0, PULLED), at(88.0, FREE)), (90.0, 88.0));
        assert_eq!(at(-40.0, PULLED), -40.0);
        let steps = Keys {
            shift: true,
            ..FREE
        };
        assert_eq!(at(40.0, steps), 45.0);
    }
}
