//! Scene model and compositor.
//!
//! The compositor is CPU-based for now and kept behind `Renderer::render` so it can be
//! swapped for a GPU one without touching callers.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
pub const FPS: u32 = 30;

#[derive(Debug, Clone)]
pub enum SourceKind {
    Text {
        text: String,
        size: f32,
        color: [u8; 4],
    },
}

#[derive(Debug, Clone)]
pub struct Source {
    pub name: String,
    pub visible: bool,
    /// Center of the source, in canvas pixels.
    pub x: f32,
    pub y: f32,
    pub kind: SourceKind,
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub name: String,
    pub background: [u8; 4],
    pub sources: Vec<Source>,
}

/// `revision` is bumped on every edit so consumers only recompose when needed.
#[derive(Debug, Clone)]
pub struct SceneCollection {
    pub scenes: Vec<Scene>,
    pub active: usize,
    pub revision: u64,
}

impl SceneCollection {
    pub fn with_test_scene() -> Self {
        Self {
            scenes: vec![Scene {
                name: "Test".into(),
                background: [16, 16, 24, 255],
                sources: vec![Source {
                    name: "Test".into(),
                    visible: true,
                    x: WIDTH as f32 / 2.0,
                    y: HEIGHT as f32 / 2.0,
                    kind: SourceKind::Text {
                        text: "Test".into(),
                        size: 140.0,
                        color: [255, 255, 255, 255],
                    },
                }],
            }],
            active: 0,
            revision: 1,
        }
    }

    pub fn active_scene(&self) -> &Scene {
        &self.scenes[self.active]
    }
}

pub struct Renderer {
    font: FontVec,
}

impl Renderer {
    pub fn new() -> anyhow::Result<Self> {
        let candidates = [
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
        ];
        candidates
            .into_iter()
            .filter_map(|path| std::fs::read(path).ok())
            .find_map(|bytes| FontVec::try_from_vec(bytes).ok())
            .map(|font| Self { font })
            .ok_or_else(|| anyhow::anyhow!("aucune police système trouvée (Segoe UI / Arial)"))
    }

    /// Composes `scene` into `buf` as RGBA, WIDTH x HEIGHT.
    pub fn render(&self, scene: &Scene, buf: &mut Vec<u8>) {
        buf.resize((WIDTH * HEIGHT * 4) as usize, 0);
        for px in buf.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&scene.background);
        }
        for src in scene.sources.iter().filter(|s| s.visible) {
            match &src.kind {
                SourceKind::Text { text, size, color } => {
                    self.draw_text(buf, text, *size, *color, src.x, src.y)
                }
            }
        }
    }

    fn draw_text(&self, buf: &mut [u8], text: &str, size: f32, color: [u8; 4], cx: f32, cy: f32) {
        let scale = PxScale::from(size);
        let font = self.font.as_scaled(scale);

        let mut glyphs = Vec::new();
        let mut caret = 0.0f32;
        let mut prev = None;
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            if let Some(p) = prev {
                caret += font.kern(p, id);
            }
            glyphs.push(id.with_scale_and_position(scale, point(caret, 0.0)));
            caret += font.h_advance(id);
            prev = Some(id);
        }
        let ox = cx - caret / 2.0;
        let oy = cy - (font.ascent() - font.descent()) / 2.0 + font.ascent();

        for mut g in glyphs {
            g.position.x += ox;
            g.position.y += oy;
            let Some(outline) = font.outline_glyph(g) else {
                continue;
            };
            let b = outline.px_bounds();
            outline.draw(|gx, gy, cov| {
                let x = b.min.x as i32 + gx as i32;
                let y = b.min.y as i32 + gy as i32;
                if x < 0 || y < 0 || x >= WIDTH as i32 || y >= HEIGHT as i32 {
                    return;
                }
                let a = cov.clamp(0.0, 1.0) * f32::from(color[3]) / 255.0;
                let i = ((y as u32 * WIDTH + x as u32) * 4) as usize;
                for c in 0..3 {
                    let dst = f32::from(buf[i + c]);
                    buf[i + c] = (dst + (f32::from(color[c]) - dst) * a).round() as u8;
                }
                buf[i + 3] = 255;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG: [u8; 4] = [16, 16, 24, 255];

    fn render(sc: &SceneCollection) -> Vec<u8> {
        let mut buf = Vec::new();
        Renderer::new().unwrap().render(sc.active_scene(), &mut buf);
        buf
    }

    fn bright_pixels(buf: &[u8], cx: u32, cy: u32) -> usize {
        (cy - 40..cy + 40)
            .flat_map(|y| (cx - 150..cx + 150).map(move |x| (x, y)))
            .filter(|&(x, y)| buf[((y * WIDTH + x) * 4) as usize] > 200)
            .count()
    }

    #[test]
    fn test_scene_draws_text_in_center() {
        let buf = render(&SceneCollection::with_test_scene());
        assert_eq!(buf.len(), (WIDTH * HEIGHT * 4) as usize);
        assert_eq!(&buf[0..4], &BG);
        assert!(bright_pixels(&buf, WIDTH / 2, HEIGHT / 2) > 1000);
    }

    #[test]
    fn hidden_source_is_not_drawn() {
        let mut sc = SceneCollection::with_test_scene();
        sc.scenes[0].sources[0].visible = false;
        let buf = render(&sc);
        assert!(buf.as_chunks::<4>().0.iter().all(|px| *px == BG));
    }

    #[test]
    fn text_follows_source_position() {
        let mut sc = SceneCollection::with_test_scene();
        sc.scenes[0].sources[0].x = 300.0;
        sc.scenes[0].sources[0].y = 200.0;
        let buf = render(&sc);
        assert!(bright_pixels(&buf, 300, 200) > 1000);
        assert_eq!(bright_pixels(&buf, WIDTH - 200, HEIGHT - 100), 0);
    }

    #[test]
    fn text_partly_off_canvas_does_not_panic() {
        let mut sc = SceneCollection::with_test_scene();
        sc.scenes[0].sources[0].x = 0.0;
        sc.scenes[0].sources[0].y = 0.0;
        render(&sc);
    }

    #[test]
    fn empty_text_leaves_background() {
        let mut sc = SceneCollection::with_test_scene();
        let SourceKind::Text { text, .. } = &mut sc.scenes[0].sources[0].kind;
        text.clear();
        assert!(render(&sc).as_chunks::<4>().0.iter().all(|px| *px == BG));
    }
}
