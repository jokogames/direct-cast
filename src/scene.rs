//! Scene model and compositor.
//!
//! The compositor is CPU-based and kept behind `Renderer::render` so it can be swapped for a
//! GPU one without touching callers. Raster sources (images, captures) get their pixels from a
//! `FrameSource`, so the compositor never deals with files or processes itself.

use std::sync::Arc;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use serde::{Deserialize, Serialize};

/// Output size of the composed picture, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
}

impl Canvas {
    pub const HD: Canvas = Canvas {
        width: 1280,
        height: 720,
    };

    /// The 16:9 sizes offered in the interface.
    pub const PRESETS: [Canvas; 4] = [
        Canvas {
            width: 854,
            height: 480,
        },
        Canvas::HD,
        Canvas {
            width: 1600,
            height: 900,
        },
        Canvas {
            width: 1920,
            height: 1080,
        },
    ];

    pub fn label(self) -> String {
        format!("{}×{}", self.width, self.height)
    }

    pub fn bytes(self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

/// An RGBA picture (straight alpha).
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What a capture source films. Also the key under which captures are shared: two sources
/// filming the same thing use one capture.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptureDevice {
    /// The whole desktop, or a region of it: x, y, width, height in screen pixels.
    Screen { region: Option<[i32; 4]> },
    /// A window, by its exact title.
    Window { title: String },
    /// A camera, by the name ffmpeg lists.
    Webcam { name: String },
    /// A moving test picture, made by ffmpeg.
    TestPattern,
}

impl CaptureDevice {
    pub fn label(&self) -> &'static str {
        match self {
            CaptureDevice::Screen { .. } => crate::lang::t("Screen", "Écran"),
            CaptureDevice::Window { .. } => crate::lang::t("Window", "Fenêtre"),
            CaptureDevice::Webcam { .. } => "Webcam",
            CaptureDevice::TestPattern => crate::lang::t("Test pattern", "Mire de test"),
        }
    }

    /// Whether there is enough to start the capture.
    pub fn is_complete(&self) -> bool {
        match self {
            CaptureDevice::Window { title } => !title.trim().is_empty(),
            CaptureDevice::Webcam { name } => !name.trim().is_empty(),
            CaptureDevice::Screen { region: Some(r) } => r[2] > 0 && r[3] > 0,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SourceKind {
    Text {
        text: String,
        size: f32,
        color: [u8; 4],
    },
    Image {
        path: String,
    },
    Capture {
        device: CaptureDevice,
    },
    /// An audio input, mixed into the stream. Not drawn.
    Audio {
        device: String,
        volume: f32,
    },
}

impl SourceKind {
    pub fn is_raster(&self) -> bool {
        matches!(self, SourceKind::Image { .. } | SourceKind::Capture { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub visible: bool,
    /// Center of the source, in canvas pixels.
    pub x: f32,
    pub y: f32,
    /// Box an image or a capture is fitted into, in canvas pixels; unused by text and audio.
    #[serde(default)]
    pub width: f32,
    #[serde(default)]
    pub height: f32,
    pub kind: SourceKind,
}

impl Source {
    /// A new source filling the canvas.
    pub fn new(name: impl Into<String>, kind: SourceKind, canvas: Canvas) -> Self {
        Self {
            name: name.into(),
            visible: true,
            x: canvas.width as f32 / 2.0,
            y: canvas.height as f32 / 2.0,
            width: canvas.width as f32,
            height: canvas.height as f32,
            kind,
        }
    }

    pub fn text(text: &str, canvas: Canvas) -> Self {
        Self::new(
            "Texte",
            SourceKind::Text {
                text: text.into(),
                size: canvas.height as f32 * 0.2,
                color: [255, 255, 255, 255],
            },
            canvas,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub name: String,
    pub background: [u8; 4],
    pub sources: Vec<Source>,
}

impl Scene {
    pub fn empty(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            background: [16, 16, 24, 255],
            sources: Vec::new(),
        }
    }

    /// Whether the picture changes on its own, without any edit.
    pub fn is_live(&self) -> bool {
        self.sources
            .iter()
            .any(|s| s.visible && matches!(s.kind, SourceKind::Capture { .. }))
    }

    /// The visible audio inputs, with their volume.
    pub fn audio_inputs(&self) -> Vec<(String, f32)> {
        self.sources
            .iter()
            .filter(|s| s.visible)
            .filter_map(|s| match &s.kind {
                SourceKind::Audio { device, volume } if !device.trim().is_empty() => {
                    Some((device.clone(), *volume))
                }
                _ => None,
            })
            .collect()
    }
}

/// `revision` is bumped on every edit so consumers only recompose when needed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneCollection {
    pub scenes: Vec<Scene>,
    pub active: usize,
    /// The canvas the positions and sizes are expressed in.
    pub canvas: Canvas,
    #[serde(skip)]
    pub revision: u64,
}

impl SceneCollection {
    pub fn with_test_scene() -> Self {
        let canvas = Canvas::HD;
        let mut scene = Scene::empty("Test");
        let mut text = Source::text("Test", canvas);
        text.name = "Test".into();
        if let SourceKind::Text { size, .. } = &mut text.kind {
            *size = 140.0;
        }
        scene.sources.push(text);
        Self {
            scenes: vec![scene],
            active: 0,
            canvas,
            revision: 1,
        }
    }

    pub fn active_scene(&self) -> &Scene {
        &self.scenes[self.active.min(self.scenes.len() - 1)]
    }

    pub fn active_scene_mut(&mut self) -> &mut Scene {
        let i = self.active.min(self.scenes.len() - 1);
        &mut self.scenes[i]
    }

    /// Repairs what a hand-edited or old file could get wrong.
    pub fn sanitize(mut self) -> Self {
        if self.scenes.is_empty() {
            self.scenes.push(Scene::empty("Scène 1"));
        }
        self.active = self.active.min(self.scenes.len() - 1);
        if self.canvas.width == 0 || self.canvas.height == 0 {
            self.canvas = Canvas::HD;
        }
        let canvas = self.canvas;
        for src in self.scenes.iter_mut().flat_map(|s| s.sources.iter_mut()) {
            if src.kind.is_raster() && (src.width <= 0.0 || src.height <= 0.0) {
                src.width = canvas.width as f32;
                src.height = canvas.height as f32;
            }
        }
        self.revision = self.revision.max(1);
        self
    }

    /// Every capture any visible source of any scene asks for, so switching scenes is instant.
    pub fn wanted_captures(&self) -> Vec<CaptureDevice> {
        let mut out: Vec<CaptureDevice> = Vec::new();
        for src in self.scenes.iter().flat_map(|s| &s.sources) {
            if let SourceKind::Capture { device } = &src.kind
                && src.visible
                && device.is_complete()
                && !out.contains(device)
            {
                out.push(device.clone());
            }
        }
        out
    }

    /// A new scene name not used yet.
    pub fn fresh_name(&self, base: &str) -> String {
        (1..)
            .map(|n| format!("{base} {n}"))
            .find(|n| self.scenes.iter().all(|s| &s.name != n))
            .unwrap_or_else(|| base.to_owned())
    }

    /// Moves to another output size, scaling every position and size along.
    pub fn set_canvas(&mut self, canvas: Canvas) {
        if canvas == self.canvas {
            return;
        }
        let sx = canvas.width as f32 / self.canvas.width as f32;
        let sy = canvas.height as f32 / self.canvas.height as f32;
        for src in self.scenes.iter_mut().flat_map(|s| s.sources.iter_mut()) {
            src.x *= sx;
            src.y *= sy;
            src.width *= sx;
            src.height *= sy;
            if let SourceKind::Text { size, .. } = &mut src.kind {
                *size *= sy;
            }
        }
        self.canvas = canvas;
        self.revision += 1;
    }
}

/// Where the compositor gets the pixels of images and captures.
pub trait FrameSource {
    fn image(&self, path: &str) -> Option<Arc<Frame>>;
    fn capture(&self, device: &CaptureDevice) -> Option<Arc<Frame>>;
}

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

pub struct Renderer {
    font: FontVec,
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
            .map(|font| Self { font })
            .ok_or_else(|| anyhow::anyhow!("aucune police système trouvée (Segoe UI / Arial)"))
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
        for px in buf.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&scene.background);
        }
        for src in scene.sources.iter().filter(|s| s.visible) {
            match &src.kind {
                SourceKind::Text { text, size, color } => {
                    self.draw_text(buf, canvas, text, *size, *color, src.x, src.y)
                }
                SourceKind::Image { path } => {
                    if let Some(f) = frames.image(path) {
                        blit(buf, canvas, &f, src);
                    }
                }
                SourceKind::Capture { device } => {
                    if let Some(f) = frames.capture(device) {
                        blit(buf, canvas, &f, src);
                    }
                }
                SourceKind::Audio { .. } => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &self,
        buf: &mut [u8],
        canvas: Canvas,
        text: &str,
        size: f32,
        color: [u8; 4],
        cx: f32,
        cy: f32,
    ) {
        let (cw, ch) = (canvas.width as i32, canvas.height as i32);
        let scale = PxScale::from(size.max(1.0));
        let font = self.font.as_scaled(scale);

        let mut glyphs = Vec::new();
        let mut caret = 0.0f32;
        let mut prev = None;
        for c in text.chars() {
            let id = font.glyph_id(c);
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
                if x < 0 || y < 0 || x >= cw || y >= ch {
                    return;
                }
                let a = cov.clamp(0.0, 1.0) * f32::from(color[3]) / 255.0;
                let i = ((y * cw + x) * 4) as usize;
                blend(&mut buf[i..i + 4], color, a);
            });
        }
    }
}

fn blend(dst: &mut [u8], src: [u8; 4], a: f32) {
    for c in 0..3 {
        let d = f32::from(dst[c]);
        dst[c] = (d + (f32::from(src[c]) - d) * a).round() as u8;
    }
    dst[3] = 255;
}

/// Draws `frame` fitted into the source's box, nearest-neighbour, alpha-blended.
fn blit(buf: &mut [u8], canvas: Canvas, frame: &Frame, src: &Source) {
    if frame.rgba.len() < frame.width as usize * frame.height as usize * 4 {
        return;
    }
    let [x0, y0, w, h] = fit_in_box(
        frame.width,
        frame.height,
        src.x,
        src.y,
        src.width,
        src.height,
    );
    if w < 1.0 || h < 1.0 {
        return;
    }
    let (cw, ch) = (canvas.width as i32, canvas.height as i32);
    let left = (x0.round() as i32).max(0);
    let top = (y0.round() as i32).max(0);
    let right = ((x0 + w).round() as i32).min(cw);
    let bottom = ((y0 + h).round() as i32).min(ch);
    if left >= right || top >= bottom {
        return;
    }
    let sx = frame.width as f32 / w;
    let sy = frame.height as f32 / h;
    let cols: Vec<usize> = (left..right)
        .map(|x| (((x as f32 + 0.5 - x0) * sx) as usize).min(frame.width as usize - 1))
        .collect();
    for y in top..bottom {
        let fy = (((y as f32 + 0.5 - y0) * sy) as usize).min(frame.height as usize - 1);
        let row = fy * frame.width as usize * 4;
        let out = (y * cw + left) as usize * 4;
        for (k, &fx) in cols.iter().enumerate() {
            let s = row + fx * 4;
            let px = [
                frame.rgba[s],
                frame.rgba[s + 1],
                frame.rgba[s + 2],
                frame.rgba[s + 3],
            ];
            let d = out + k * 4;
            match px[3] {
                0 => {}
                255 => buf[d..d + 4].copy_from_slice(&px),
                a => blend(&mut buf[d..d + 4], px, f32::from(a) / 255.0),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// No pixels at all: images and captures are left out.
    pub struct NoFrames;

    impl FrameSource for NoFrames {
        fn image(&self, _: &str) -> Option<Arc<Frame>> {
            None
        }
        fn capture(&self, _: &CaptureDevice) -> Option<Arc<Frame>> {
            None
        }
    }

    const BG: [u8; 4] = [16, 16, 24, 255];
    const W: u32 = 1280;
    const H: u32 = 720;

    fn render(sc: &SceneCollection) -> Vec<u8> {
        render_with(sc, &NoFrames)
    }

    fn render_with(sc: &SceneCollection, frames: &dyn FrameSource) -> Vec<u8> {
        let mut buf = Vec::new();
        Renderer::new()
            .unwrap()
            .render(sc.active_scene(), sc.canvas, frames, &mut buf);
        buf
    }

    fn px(buf: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * W + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    fn bright_pixels(buf: &[u8], cx: u32, cy: u32) -> usize {
        (cy - 40..cy + 40)
            .flat_map(|y| (cx - 150..cx + 150).map(move |x| (x, y)))
            .filter(|&(x, y)| buf[((y * W + x) * 4) as usize] > 200)
            .count()
    }

    struct Frames(HashMap<String, Arc<Frame>>);

    impl FrameSource for Frames {
        fn image(&self, path: &str) -> Option<Arc<Frame>> {
            self.0.get(path).cloned()
        }
        fn capture(&self, _: &CaptureDevice) -> Option<Arc<Frame>> {
            self.0.get("capture").cloned()
        }
    }

    fn solid(w: u32, h: u32, color: [u8; 4]) -> Arc<Frame> {
        Arc::new(Frame {
            width: w,
            height: h,
            rgba: color.repeat((w * h) as usize),
        })
    }

    #[test]
    fn test_scene_draws_text_in_center() {
        let buf = render(&SceneCollection::with_test_scene());
        assert_eq!(buf.len(), (W * H * 4) as usize);
        assert_eq!(&buf[0..4], &BG);
        assert!(bright_pixels(&buf, W / 2, H / 2) > 1000);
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
        assert_eq!(bright_pixels(&buf, W - 200, H - 100), 0);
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
        if let SourceKind::Text { text, .. } = &mut sc.scenes[0].sources[0].kind {
            text.clear();
        }
        assert!(render(&sc).as_chunks::<4>().0.iter().all(|px| *px == BG));
    }

    #[test]
    fn image_is_fitted_into_its_box_keeping_proportions() {
        let mut sc = SceneCollection::with_test_scene();
        let canvas = sc.canvas;
        let mut img = Source::new(
            "Image",
            SourceKind::Image {
                path: "red.png".into(),
            },
            canvas,
        );
        // A square image in a 400x200 box centered on (300, 300): drawn 200x200, x 200..400.
        img.x = 300.0;
        img.y = 300.0;
        img.width = 400.0;
        img.height = 200.0;
        sc.scenes[0].sources = vec![img];
        let frames = Frames(HashMap::from([(
            "red.png".into(),
            solid(10, 10, [255, 0, 0, 255]),
        )]));
        let buf = render_with(&sc, &frames);
        assert_eq!(px(&buf, 300, 300), [255, 0, 0, 255]);
        assert_eq!(px(&buf, 205, 205), [255, 0, 0, 255]);
        assert_eq!(px(&buf, 195, 300), BG);
        assert_eq!(px(&buf, 405, 300), BG);
        assert_eq!(px(&buf, 300, 195), BG);
    }

    #[test]
    fn transparent_pixels_keep_what_is_under_them() {
        let mut sc = SceneCollection::with_test_scene();
        let canvas = sc.canvas;
        sc.scenes[0].sources = vec![Source::new(
            "Capture",
            SourceKind::Capture {
                device: CaptureDevice::TestPattern,
            },
            canvas,
        )];
        let frames = Frames(HashMap::from([(
            "capture".into(),
            solid(64, 36, [0, 0, 0, 0]),
        )]));
        assert!(
            render_with(&sc, &frames)
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px == BG)
        );
    }

    #[test]
    fn missing_pixels_draw_nothing() {
        let mut sc = SceneCollection::with_test_scene();
        let canvas = sc.canvas;
        sc.scenes[0].sources = vec![Source::new(
            "Image",
            SourceKind::Image {
                path: "nowhere.png".into(),
            },
            canvas,
        )];
        assert!(render(&sc).as_chunks::<4>().0.iter().all(|px| *px == BG));
    }

    #[test]
    fn image_off_canvas_does_not_panic() {
        let mut sc = SceneCollection::with_test_scene();
        let canvas = sc.canvas;
        let mut img = Source::new("I", SourceKind::Image { path: "a".into() }, canvas);
        img.x = -500.0;
        img.y = 5000.0;
        sc.scenes[0].sources = vec![img];
        let frames = Frames(HashMap::from([("a".into(), solid(3, 3, [1, 2, 3, 255]))]));
        render_with(&sc, &frames);
    }

    #[test]
    fn render_follows_canvas_size() {
        let mut sc = SceneCollection::with_test_scene();
        sc.set_canvas(Canvas {
            width: 1920,
            height: 1080,
        });
        let mut buf = Vec::new();
        Renderer::new()
            .unwrap()
            .render(sc.active_scene(), sc.canvas, &NoFrames, &mut buf);
        assert_eq!(buf.len(), 1920 * 1080 * 4);
    }

    #[test]
    fn changing_canvas_scales_sources() {
        let mut sc = SceneCollection::with_test_scene();
        sc.set_canvas(Canvas {
            width: 1920,
            height: 1080,
        });
        let src = &sc.scenes[0].sources[0];
        assert_eq!((src.x, src.y), (960.0, 540.0));
        let SourceKind::Text { size, .. } = src.kind else {
            panic!("text expected");
        };
        assert!((size - 210.0).abs() < 0.01);
    }

    #[test]
    fn wanted_captures_are_visible_complete_and_unique() {
        let mut sc = SceneCollection::with_test_scene();
        let c = sc.canvas;
        let cap = |device| Source::new("c", SourceKind::Capture { device }, c);
        sc.scenes[0].sources.push(cap(CaptureDevice::TestPattern));
        let mut other = Scene::empty("B");
        other.sources.push(cap(CaptureDevice::TestPattern));
        other.sources.push(cap(CaptureDevice::Webcam {
            name: String::new(),
        }));
        let mut hidden = cap(CaptureDevice::Window { title: "x".into() });
        hidden.visible = false;
        other.sources.push(hidden);
        sc.scenes.push(other);
        assert_eq!(sc.wanted_captures(), vec![CaptureDevice::TestPattern]);
        assert!(sc.scenes[0].is_live());
    }

    #[test]
    fn audio_inputs_skip_hidden_and_unnamed() {
        let c = Canvas::HD;
        let audio = |device: &str, visible| {
            let mut s = Source::new(
                "a",
                SourceKind::Audio {
                    device: device.into(),
                    volume: 0.5,
                },
                c,
            );
            s.visible = visible;
            s
        };
        let mut scene = Scene::empty("A");
        scene.sources = vec![audio("Micro", true), audio("Off", false), audio(" ", true)];
        assert_eq!(scene.audio_inputs(), vec![("Micro".to_string(), 0.5)]);
    }

    #[test]
    fn collection_roundtrips_through_json() {
        let mut sc = SceneCollection::with_test_scene();
        sc.scenes.push(Scene::empty("Deux"));
        sc.scenes[1].sources.push(Source::new(
            "Écran",
            SourceKind::Capture {
                device: CaptureDevice::Screen {
                    region: Some([0, 0, 800, 600]),
                },
            },
            sc.canvas,
        ));
        let text = serde_json::to_string(&sc).unwrap();
        let back: SceneCollection = serde_json::from_str::<SceneCollection>(&text)
            .unwrap()
            .sanitize();
        assert_eq!(back.scenes, sc.scenes);
        assert_eq!(back.canvas, sc.canvas);
    }

    #[test]
    fn sanitize_repairs_empty_and_out_of_range() {
        let sc = SceneCollection {
            scenes: Vec::new(),
            active: 7,
            canvas: Canvas {
                width: 0,
                height: 0,
            },
            revision: 0,
        }
        .sanitize();
        assert_eq!(sc.scenes.len(), 1);
        assert_eq!(sc.active, 0);
        assert_eq!(sc.canvas, Canvas::HD);
    }

    #[test]
    fn fresh_names_do_not_collide() {
        let mut sc = SceneCollection::with_test_scene();
        sc.scenes.push(Scene::empty("Scène 1"));
        assert_eq!(sc.fresh_name("Scène"), "Scène 2");
    }

    #[test]
    fn fit_in_box_handles_degenerate_sizes() {
        assert_eq!(fit_in_box(0, 10, 5.0, 5.0, 10.0, 10.0)[2], 0.0);
        assert_eq!(
            fit_in_box(16, 9, 0.0, 0.0, 160.0, 900.0),
            [-80.0, -45.0, 160.0, 90.0]
        );
    }
}
