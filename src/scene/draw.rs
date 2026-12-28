//! The compositor: draws a scene on the CPU.

use std::sync::{Arc, Mutex};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};

use super::{
    Align, Canvas, Fit, Frame, FrameSource, Scene, SceneCollection, Source, SourceKind, TextStyle,
    Transition,
};
use crate::sync::lock;

/// The largest rectangle of `frame`'s proportions fitting in the box centered on (cx, cy):
/// x0, y0, width, height in canvas pixels.
pub fn fit_in_box(frame_w: u32, frame_h: u32, cx: f32, cy: f32, w: f32, h: f32) -> [f32; 4] {
    if frame_w == 0 || frame_h == 0 || w <= 0.0 || h <= 0.0 {
        return [cx, cy, 0.0, 0.0];
    }
    let ratio = frame_w as f32 / frame_h as f32;
    let (fw, fh) = if w / h > ratio {
        (h * ratio, h)
    } else {
        (w, w / ratio)
    };
    [cx - fw / 2.0, cy - fh / 2.0, fw, fh]
}

/// Which part of a picture is drawn (`from`: x, y, width, height in its pixels), and where on
/// the canvas before rotation (`to`: the same, in canvas pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub from: [f32; 4],
    pub to: [f32; 4],
}

pub fn place(src: &Source, frame_w: u32, frame_h: u32) -> Placement {
    let (fw, fh) = (frame_w as f32, frame_h as f32);
    let [l, t, r, b] = src.look.crop.map(|c| c.clamp(0.0, 0.95));
    let mut from = [
        fw * l,
        fh * t,
        (fw * (1.0 - l - r)).max(1.0),
        (fh * (1.0 - t - b)).max(1.0),
    ];
    if !src.kind.is_raster() {
        // Text is drawn at its own size.
        let [_, _, w, h] = from;
        let to = [src.x - w / 2.0, src.y - h / 2.0, w, h];
        return Placement { from, to };
    }
    let (w, h) = (src.width.max(0.0), src.height.max(0.0));
    let whole = [src.x - w / 2.0, src.y - h / 2.0, w, h];
    let to = match src.look.fit {
        Fit::Stretch => whole,
        Fit::Contain => {
            let scale = (w / from[2]).min(h / from[3]);
            let (dw, dh) = (from[2] * scale, from[3] * scale);
            [src.x - dw / 2.0, src.y - dh / 2.0, dw, dh]
        }
        Fit::Cover => {
            // The box is filled: what sticks out of its proportions is left out.
            let scale = (w / from[2]).max(h / from[3]).max(f32::EPSILON);
            let (vw, vh) = (w / scale, h / scale);
            from = [
                from[0] + (from[2] - vw) / 2.0,
                from[1] + (from[3] - vh) / 2.0,
                vw,
                vh,
            ];
            whole
        }
    };
    Placement { from, to }
}

/// What a text layer was made from.
#[derive(Clone, PartialEq)]
struct TextKey {
    text: String,
    size: f32,
    color: [u8; 4],
    style: TextStyle,
}

/// Text layers kept from one picture to the next.
const TEXTS_KEPT: usize = 32;

pub struct Renderer {
    font: FontVec,
    texts: Mutex<Vec<(TextKey, Arc<Frame>)>>,
}

/// Mixes `old` into the picture, `at` being how much of the new one is seen.
fn fade(new: &mut [u8], old: &[u8], at: f32) {
    let at = (at * 256.0) as u32;
    for (n, o) in new.iter_mut().zip(old) {
        *n = ((u32::from(*n) * at + u32::from(*o) * (256 - at)) >> 8) as u8;
    }
}

/// The new picture pushes the old one out to the left.
fn slide(new: &mut [u8], old: &[u8], width: usize, at: f32) {
    let seen = ((width as f32 * at) as usize).min(width) * 4;
    let hidden = width * 4 - seen;
    let rows = new.chunks_exact_mut(width * 4);
    for (new, old) in rows.zip(old.chunks_exact(width * 4)) {
        new.copy_within(..seen, hidden);
        new[..hidden].copy_from_slice(&old[seen..]);
    }
}

impl Renderer {
    pub fn new() -> anyhow::Result<Self> {
        let candidates = [
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ];
        candidates
            .into_iter()
            .filter_map(|path| std::fs::read(path).ok())
            .find_map(|bytes| FontVec::try_from_vec(bytes).ok())
            .map(|font| Self {
                font,
                texts: Mutex::default(),
            })
            .ok_or_else(|| anyhow::anyhow!("aucune police système trouvée (Segoe UI / Arial)"))
    }

    /// Composes what is on now into `buf`: the active scene, or the way to it.
    pub fn show(
        &self,
        scenes: &SceneCollection,
        canvas: Canvas,
        frames: &dyn FrameSource,
        buf: &mut Vec<u8>,
    ) {
        self.render(scenes.active_scene(), canvas, frames, buf);
        if let Some((from, at)) = scenes.turning() {
            let mut old = Vec::new();
            self.render(from, canvas, frames, &mut old);
            match scenes.transition {
                Transition::Slide => slide(buf, &old, canvas.width as usize, at),
                _ => fade(buf, &old, at),
            }
        }
    }

    /// Composes `scene` into `buf` as RGBA, the size of `canvas`.
    pub fn render(
        &self,
        scene: &Scene,
        canvas: Canvas,
        frames: &dyn FrameSource,
        buf: &mut Vec<u8>,
    ) {
        buf.resize(canvas.bytes(), 0);
        self.background(scene, canvas, frames, buf);
        for src in scene.sources.iter().filter(|s| s.visible) {
            if let Some(f) = self.pixels(src, frames) {
                blit(buf, canvas, &f, src);
            }
        }
    }

    /// The pixels of a source, before it is placed.
    pub fn pixels(&self, src: &Source, frames: &dyn FrameSource) -> Option<Arc<Frame>> {
        match &src.kind {
            SourceKind::Text {
                text,
                size,
                color,
                style,
            } => self.text(TextKey {
                text: text.clone(),
                size: *size,
                color: *color,
                style: style.clone(),
            }),
            SourceKind::Image { path } => frames.image(path),
            SourceKind::Capture { device } => frames.capture(device),
            SourceKind::Audio { .. } => None,
        }
    }

    fn background(&self, scene: &Scene, canvas: Canvas, frames: &dyn FrameSource, buf: &mut [u8]) {
        let row = canvas.width as usize * 4;
        let (top, bottom) = (scene.background, scene.background_bottom);
        for (y, line) in buf.chunks_exact_mut(row).enumerate() {
            let mut color = top;
            if let Some(bottom) = bottom {
                let at = y as f32 / (canvas.height.max(2) - 1) as f32;
                for c in 0..3 {
                    color[c] = mix(top[c], bottom[c], at);
                }
            }
            color[3] = 255;
            for px in line.as_chunks_mut::<4>().0 {
                *px = color;
            }
        }
        if !scene.background_image.is_empty()
            && let Some(f) = frames.image(&scene.background_image)
        {
            let kind = SourceKind::Image {
                path: String::new(),
            };
            let mut whole = Source::new("", kind, canvas);
            whole.look.fit = Fit::Cover;
            blit(buf, canvas, &f, &whole);
        }
    }

    fn text(&self, key: TextKey) -> Option<Arc<Frame>> {
        let mut texts = lock(&self.texts);
        if let Some((_, frame)) = texts.iter().find(|(k, _)| *k == key) {
            return Some(frame.clone());
        }
        let frame = Arc::new(self.draw_text(&key)?);
        if texts.len() >= TEXTS_KEPT {
            texts.remove(0);
        }
        texts.push((key, frame.clone()));
        Some(frame)
    }

    /// A text with its outline, shadow and box, on a transparent layer just large enough.
    fn draw_text(&self, key: &TextKey) -> Option<Frame> {
        let TextKey {
            text,
            size,
            color,
            style,
        } = key;
        if text.trim().is_empty() {
            return None;
        }
        let scale = PxScale::from(size.max(1.0));
        let font = self.font.as_scaled(scale);
        let line_height = font.height() + font.line_gap();

        let mut lines = Vec::new();
        for line in text.lines() {
            let mut glyphs = Vec::new();
            let mut caret = 0.0f32;
            let mut prev = None;
            for c in line.chars() {
                let id = font.glyph_id(c);
                if let Some(p) = prev {
                    caret += font.kern(p, id);
                }
                glyphs.push((id, caret));
                caret += font.h_advance(id);
                prev = Some(id);
            }
            lines.push((glyphs, caret));
        }
        let widest = lines.iter().map(|(_, w)| *w).fold(1.0, f32::max);

        let shadow = if style.shadow { size * 0.06 } else { 0.0 };
        let around = style.outline.max(0.0) + shadow + 2.0;
        let around = around
            + if style.boxed.is_some() {
                size * 0.25
            } else {
                0.0
            };
        let width = (widest + 2.0 * around).ceil() as usize;
        let height = (line_height * lines.len() as f32 + 2.0 * around).ceil() as usize;
        // Far more than any canvas shows.
        if width * height > 64_000_000 {
            return None;
        }

        let mut fill = vec![0u8; width * height];
        for (n, (glyphs, line_width)) in lines.iter().enumerate() {
            let left = around
                + match style.align {
                    Align::Left => 0.0,
                    Align::Center => (widest - line_width) / 2.0,
                    Align::Right => widest - line_width,
                };
            let base = around + n as f32 * line_height + font.ascent();
            for (id, x) in glyphs {
                let glyph = id.with_scale_and_position(scale, point(left + x, base));
                let Some(outline) = font.outline_glyph(glyph) else {
                    continue;
                };
                let b = outline.px_bounds();
                outline.draw(|gx, gy, cov| {
                    let x = b.min.x as i32 + gx as i32;
                    let y = b.min.y as i32 + gy as i32;
                    if x >= 0 && y >= 0 && (x as usize) < width && (y as usize) < height {
                        let m = &mut fill[y as usize * width + x as usize];
                        *m = (*m).max((cov.clamp(0.0, 1.0) * 255.0) as u8);
                    }
                });
            }
        }
        let outline = (style.outline > 0.0).then(|| thicken(&fill, width, height, style.outline));

        let mut rgba = match style.boxed {
            Some(color) => color.repeat(width * height),
            None => vec![0; width * height * 4],
        };
        if shadow > 0.0 {
            let by = shadow.round() as usize;
            let shape = outline.as_ref().unwrap_or(&fill);
            for y in by..height {
                for x in by..width {
                    let m = shape[(y - by) * width + x - by];
                    over(&mut rgba[(y * width + x) * 4..][..4], [0, 0, 0, 150], m);
                }
            }
        }
        let layers = [
            (outline.as_ref(), style.outline_color),
            (Some(&fill), *color),
        ];
        for (mask, color) in layers {
            let Some(mask) = mask else { continue };
            for (px, m) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(mask) {
                over(px, color, *m);
            }
        }
        Some(Frame {
            width: width as u32,
            height: height as u32,
            rgba,
        })
    }
}

/// The mask grown by `radius` pixels all around.
fn thicken(mask: &[u8], width: usize, height: usize, radius: f32) -> Vec<u8> {
    let r = radius.ceil() as i32;
    let offsets: Vec<(i32, i32)> = (-r..=r)
        .flat_map(|y| (-r..=r).map(move |x| (x, y)))
        // Only the rim: the inside is covered by the text itself, or by the rims of its edge.
        .filter(|(x, y)| {
            let d = ((x * x + y * y) as f32).sqrt();
            d <= radius + 0.3 && d > radius - 1.2
        })
        .collect();
    let mut out = mask.to_vec();
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let m = mask[y as usize * width + x as usize];
            if m == 0 {
                continue;
            }
            for (dx, dy) in &offsets {
                let (x, y) = (x + dx, y + dy);
                if x >= 0 && y >= 0 && x < width as i32 && y < height as i32 {
                    let o = &mut out[y as usize * width + x as usize];
                    *o = (*o).max(m);
                }
            }
        }
    }
    out
}

fn mix(a: u8, b: u8, at: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * at).round() as u8
}

/// Lays `color`, seen through `mask`, over a pixel that may itself be see-through.
fn over(dst: &mut [u8], color: [u8; 4], mask: u8) {
    let a = f32::from(color[3]) / 255.0 * f32::from(mask) / 255.0;
    if a <= 0.0 {
        return;
    }
    let below = f32::from(dst[3]) / 255.0 * (1.0 - a);
    let alpha = a + below;
    for c in 0..3 {
        let v = f32::from(color[c]) * a + f32::from(dst[c]) * below;
        dst[c] = (v / alpha).round() as u8;
    }
    dst[3] = (alpha * 255.0).round() as u8;
}

fn blend(dst: &mut [u8], src: [u8; 4], a: f32) {
    for c in 0..3 {
        dst[c] = mix(dst[c], src[c], a);
    }
    dst[3] = 255;
}

/// Draws `frame` where the source says, nearest-neighbour, alpha-blended.
fn blit(buf: &mut [u8], canvas: Canvas, frame: &Frame, src: &Source) {
    if frame.rgba.len() < frame.width as usize * frame.height as usize * 4 {
        return;
    }
    let look = &src.look;
    let opacity = look.opacity.clamp(0.0, 1.0);
    let Placement { from, to } = place(src, frame.width, frame.height);
    let [x0, y0, w, h] = to;
    if w < 1.0 || h < 1.0 || opacity <= 0.0 {
        return;
    }
    // A pixel of the picture, by its place in `to`.
    let column = |u: f32| {
        let u = if look.flip_h { w - u } else { u };
        ((from[0] + u / w * from[2]).max(0.0) as usize).min(frame.width as usize - 1)
    };
    let line = |v: f32| {
        let v = if look.flip_v { h - v } else { v };
        ((from[1] + v / h * from[3]).max(0.0) as usize).min(frame.height as usize - 1)
    };
    let pixel = |x: usize, y: usize| {
        let s = (y * frame.width as usize + x) * 4;
        [
            frame.rgba[s],
            frame.rgba[s + 1],
            frame.rgba[s + 2],
            frame.rgba[s + 3],
        ]
    };
    let put = |dst: &mut [u8], (px, shown): ([u8; 4], f32)| match (px[3], opacity * shown) {
        (_, 0.0) => {}
        (0, _) => {}
        (255, 1.0) => dst.copy_from_slice(&px),
        (a, o) => blend(dst, px, f32::from(a) / 255.0 * o),
    };
    let border = look.border.max(0.0).min(w.min(h) / 2.0);
    let on_border = |u: f32, v: f32| u < border || v < border || u >= w - border || v >= h - border;
    let radius = look.rounding.clamp(0.0, 1.0) * w.min(h) / 2.0;
    // What is seen at a place, and how much of it: the edge of a round corner is soft.
    let shade = |u: f32, v: f32, px: [u8; 4]| {
        let in_corner = (radius - u.min(w - u), radius - v.min(h - v));
        if in_corner.0 > 0.0 && in_corner.1 > 0.0 {
            let depth = radius - in_corner.0.hypot(in_corner.1);
            let shown = (depth + 0.5).clamp(0.0, 1.0);
            let edge = if border > 0.0 {
                (border - depth + 0.5).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let color = std::array::from_fn(|i| mix(px[i], look.border_color[i], edge));
            return (color, shown);
        }
        if border > 0.0 && on_border(u, v) {
            (look.border_color, 1.0)
        } else {
            (px, 1.0)
        }
    };

    let (cw, ch) = (canvas.width as i32, canvas.height as i32);
    let angle = look.rotation.to_radians();
    let (sin, cos) = angle.sin_cos();
    // Half the size of what it covers once turned.
    let (rw, rh) = if look.rotation == 0.0 {
        (w / 2.0, h / 2.0)
    } else {
        (
            (w * cos.abs() + h * sin.abs()) / 2.0,
            (w * sin.abs() + h * cos.abs()) / 2.0,
        )
    };
    let (cx, cy) = (x0 + w / 2.0, y0 + h / 2.0);
    let left = ((cx - rw).round() as i32).max(0);
    let top = ((cy - rh).round() as i32).max(0);
    let right = ((cx + rw).round() as i32).min(cw);
    let bottom = ((cy + rh).round() as i32).min(ch);
    if left >= right || top >= bottom {
        return;
    }

    if look.rotation == 0.0 {
        let cols: Vec<(f32, usize)> = (left..right)
            .map(|x| x as f32 + 0.5 - x0)
            .map(|u| (u, column(u)))
            .collect();
        // Borders and round corners are only near the edges: the rest is quick.
        let margin = border.max(radius);
        let inside = |at: f32, size: f32| at >= margin && at < size - margin;
        let from_left = cols.iter().take_while(|(u, _)| !inside(*u, w)).count();
        let from_right = cols.iter().rev().take_while(|(u, _)| !inside(*u, w));
        let to_right = (cols.len() - from_right.count()).max(from_left);
        // Neighbours in the picture that stay neighbours are copied in one go.
        let middle = &cols[from_left..to_right];
        let as_is = opacity == 1.0 && middle.windows(2).all(|p| p[1].1 == p[0].1 + 1);
        let width = frame.width as usize;
        let lines = frame.rgba.as_chunks::<4>().0;
        for y in top..bottom {
            let v = y as f32 + 0.5 - y0;
            let fy = line(v);
            let out = (y * cw + left) as usize * 4;
            let row = &mut buf[out..out + cols.len() * 4];
            let row = row.as_chunks_mut::<4>().0;
            let near = if inside(v, h) {
                from_left..to_right
            } else {
                0..0
            };
            let edges = (0..near.start).chain(near.end..cols.len());
            for i in edges {
                let (u, fx) = cols[i];
                put(&mut row[i], shade(u, v, pixel(fx, fy)));
            }
            if near.is_empty() {
                continue;
            }
            let picture = &lines[fy * width..(fy + 1) * width];
            let dst = &mut row[near];
            if as_is {
                let first = middle[0].1;
                let src = &picture[first..first + middle.len()];
                if src.iter().fold(255, |a, px| a & px[3]) == 255 {
                    dst.copy_from_slice(src);
                    continue;
                }
            }
            for (dst, (_, fx)) in dst.iter_mut().zip(middle) {
                put(dst, (picture[*fx], 1.0));
            }
        }
        return;
    }
    for y in top..bottom {
        for x in left..right {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let u = dx * cos + dy * sin + w / 2.0;
            let v = dy * cos - dx * sin + h / 2.0;
            if u < 0.0 || v < 0.0 || u >= w || v >= h {
                continue;
            }
            let px = shade(u, v, pixel(column(u), line(v)));
            put(&mut buf[(y * cw + x) as usize * 4..][..4], px);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_give_way_to_each_other() {
        let new = [[10u8; 4], [20; 4]].concat();
        let old = [[110u8; 4], [120; 4]].concat();
        let mut half = new.clone();
        fade(&mut half, &old, 0.5);
        assert_eq!(half, [[60; 4], [70; 4]].concat());
        let mut half = new.clone();
        slide(&mut half, &old, 2, 0.5);
        assert_eq!(half, [[120; 4], [10; 4]].concat());
        let mut start = new;
        slide(&mut start, &old, 2, 0.0);
        assert_eq!(start, old);
    }
}
