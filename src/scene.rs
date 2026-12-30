//! Scene model. The compositor is in `draw`, CPU-based and kept behind `Renderer::render` so it can
//! be swapped for a GPU one without touching callers. Raster sources (images, captures) get their
//! pixels from a `FrameSource`, so it never deals with files or devices itself.

mod draw;

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::audio::{Desk, is_played};
use crate::hotkeys::Combo;

pub use draw::{Renderer, fit_in_box, place};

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
    /// A screen, or a region of it: x, y, width, height in its pixels.
    Screen {
        region: Option<[i32; 4]>,
        /// The name Windows gives the screen; empty for the main one.
        #[serde(default)]
        monitor: String,
    },
    /// A window, by its title.
    Window { title: String },
    /// A camera, by its name.
    Webcam { name: String },
    /// A moving test picture.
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
            CaptureDevice::Screen {
                region: Some(r), ..
            } => r[2] > 0 && r[3] > 0,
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
        #[serde(default)]
        style: TextStyle,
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

/// How a text is laid out and made to stand out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextStyle {
    pub align: Align,
    /// Thickness of the outline, in canvas pixels; none at zero.
    pub outline: f32,
    pub outline_color: [u8; 4],
    pub shadow: bool,
    /// The color of a box behind the text.
    pub boxed: Option<[u8; 4]>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            align: Align::Center,
            outline: 0.0,
            outline_color: [0, 0, 0, 255],
            shadow: false,
            boxed: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

/// How a picture goes in its box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fit {
    /// Whole, with its proportions.
    #[default]
    Contain,
    /// Filling the box with its proportions, the rest cut.
    Cover,
    /// Filling the box, out of shape if needed.
    Stretch,
}

/// What can be done to the picture of any source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// From 0 (invisible) to 1.
    pub opacity: f32,
    /// Clockwise, in degrees.
    pub rotation: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    /// Parts cut off: left, top, right, bottom, from 0 to 1.
    pub crop: [f32; 4],
    pub fit: Fit,
    /// Thickness of the border, in canvas pixels; none at zero.
    pub border: f32,
    pub border_color: [u8; 4],
    /// How round the corners are: 1 makes a circle of a square.
    pub rounding: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
            crop: [0.0; 4],
            fit: Fit::Contain,
            border: 0.0,
            border_color: [255, 255, 255, 255],
            rounding: 0.0,
        }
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
    #[serde(default)]
    pub look: Look,
    /// Cannot be moved by dragging it in the preview.
    #[serde(default)]
    pub locked: bool,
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
            look: Look::default(),
            locked: false,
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
                style: TextStyle::default(),
            },
            canvas,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub name: String,
    pub background: [u8; 4],
    /// With it, the background goes from `background` at the top to this at the bottom.
    #[serde(default)]
    pub background_bottom: Option<[u8; 4]>,
    /// A picture filling the background; none when empty.
    #[serde(default)]
    pub background_image: String,
    /// The infos the stream takes while this scene is on, by the name of their preset.
    #[serde(default)]
    pub preset: Option<String>,
    /// Goes to this scene from any program.
    #[serde(default)]
    pub hotkey: Option<Combo>,
    pub sources: Vec<Source>,
}

impl Scene {
    pub fn has_microphone(&self) -> bool {
        let voice =
            |s: &Source| matches!(&s.kind, SourceKind::Audio { device, .. } if !is_played(device));
        self.sources.iter().any(voice)
    }

    pub fn empty(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            background: [16, 16, 24, 255],
            background_bottom: None,
            background_image: String::new(),
            preset: None,
            hotkey: None,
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

/// How a scene gives way to the next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transition {
    Cut,
    #[default]
    Fade,
    Slide,
}

fn transition_ms() -> u32 {
    300
}

/// `revision` is bumped on every edit so consumers only recompose when needed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneCollection {
    pub scenes: Vec<Scene>,
    pub active: usize,
    /// The canvas the positions and sizes are expressed in.
    pub canvas: Canvas,
    #[serde(default)]
    pub transition: Transition,
    #[serde(default = "transition_ms")]
    pub transition_ms: u32,
    /// Settings of the sound, the same in every scene.
    #[serde(default)]
    pub desk: Desk,
    /// The scene being left, and since when.
    #[serde(skip)]
    pub leaving: Option<(usize, Instant)>,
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
            transition: Transition::default(),
            transition_ms: transition_ms(),
            desk: Desk::default(),
            leaving: None,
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

    /// Shows another scene, with the transition; false when there is nothing to change.
    pub fn go_to(&mut self, scene: usize) -> bool {
        if scene >= self.scenes.len() || scene == self.active {
            return false;
        }
        self.leaving = Some((self.active, Instant::now()));
        self.active = scene;
        self.revision += 1;
        true
    }

    /// The scene being left and how far the next one is in, from 0 to 1.
    pub fn turning(&self) -> Option<(&Scene, f32)> {
        let (scene, since) = self.leaving?;
        if self.transition == Transition::Cut || scene == self.active {
            return None;
        }
        let at = since.elapsed().as_secs_f32() * 1000.0 / self.transition_ms.max(1) as f32;
        // Slow at both ends.
        let eased = at * at * (3.0 - 2.0 * at);
        (at < 1.0).then_some((self.scenes.get(scene)?, eased))
    }

    /// Whether the picture changes on its own, without any edit.
    pub fn is_moving(&self) -> bool {
        self.active_scene().is_live() || self.turning().is_some()
    }

    /// What is heard, with volumes: sound goes from scene to scene like pictures.
    pub fn audio_inputs(&self) -> Vec<(String, f32)> {
        let mut inputs = self.active_scene().audio_inputs();
        if let Some((from, at)) = self.turning() {
            inputs.iter_mut().for_each(|(_, volume)| *volume *= at);
            let leaving = from.audio_inputs().into_iter();
            inputs.extend(leaving.map(|(name, volume)| (name, volume * (1.0 - at))));
        }
        inputs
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

    /// Every audio input any scene uses, so switching scenes is instant and levels are known.
    pub fn wanted_audio(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for src in self.scenes.iter().flat_map(|s| &s.sources) {
            if let SourceKind::Audio { device, .. } = &src.kind
                && !device.trim().is_empty()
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
            src.look.border *= sy;
            if let SourceKind::Text { size, style, .. } = &mut src.kind {
                *size *= sy;
                style.outline *= sy;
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
                    monitor: String::new(),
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
            ..SceneCollection::with_test_scene()
        }
        .sanitize();
        assert_eq!(sc.scenes.len(), 1);
        assert_eq!(sc.active, 0);
        assert_eq!(sc.canvas, Canvas::HD);
    }

    #[test]
    fn scenes_give_way_to_each_other() {
        let mut sc = SceneCollection::with_test_scene();
        let sound = SourceKind::Audio {
            device: "Micro".into(),
            volume: 1.0,
        };
        let canvas = sc.canvas;
        sc.scenes[0].sources.push(Source::new("m", sound, canvas));
        sc.scenes.push(sc.scenes[0].clone());
        sc.transition_ms = 1_000_000;
        assert!(!sc.go_to(0) && !sc.go_to(2) && sc.turning().is_none());
        assert!(sc.go_to(1) && sc.is_moving());
        let (from, at) = sc.turning().unwrap();
        assert!(from == &sc.scenes[0] && at < 0.1);
        let volume: f32 = sc.audio_inputs().iter().map(|(_, v)| v).sum();
        assert!((volume - 1.0).abs() < 1e-3, "as loud all along: {volume}");
        sc.transition = Transition::Cut;
        assert!(!sc.is_moving());
        sc.transition = Transition::Fade;
        sc.transition_ms = 0;
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(!sc.is_moving(), "it ends");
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

    fn one_image(change: impl FnOnce(&mut Source), frame: Arc<Frame>) -> Vec<u8> {
        let mut sc = SceneCollection::with_test_scene();
        let mut img = Source::new("I", SourceKind::Image { path: "a".into() }, sc.canvas);
        (img.x, img.y, img.width, img.height) = (300.0, 300.0, 200.0, 100.0);
        change(&mut img);
        sc.scenes[0].sources = vec![img];
        render_with(&sc, &Frames(HashMap::from([("a".into(), frame)])))
    }

    /// Red on the left, blue on the right, 20 by 10.
    fn halves() -> Arc<Frame> {
        let row = [[255, 0, 0, 255].repeat(10), [0, 0, 255, 255].repeat(10)].concat();
        Arc::new(Frame {
            width: 20,
            height: 10,
            rgba: row.repeat(10),
        })
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    #[test]
    fn a_flipped_picture_swaps_its_sides() {
        let buf = one_image(|_| {}, halves());
        assert_eq!((px(&buf, 210, 300), px(&buf, 390, 300)), (RED, BLUE));
        let buf = one_image(|s| s.look.flip_h = true, halves());
        assert_eq!((px(&buf, 210, 300), px(&buf, 390, 300)), (BLUE, RED));
    }

    #[test]
    fn a_quarter_turn_puts_the_left_side_on_top() {
        let buf = one_image(|s| s.look.rotation = 90.0, halves());
        assert_eq!((px(&buf, 300, 210), px(&buf, 300, 390)), (RED, BLUE));
        assert_eq!(px(&buf, 210, 300), BG);
    }

    #[test]
    fn cropping_leaves_a_side_out() {
        // Only the blue half is left, 10 by 10: 100 by 100 in the box.
        let buf = one_image(|s| s.look.crop = [0.5, 0.0, 0.0, 0.0], halves());
        assert_eq!((px(&buf, 260, 300), px(&buf, 340, 300)), (BLUE, BLUE));
        assert_eq!(px(&buf, 240, 300), BG);
    }

    #[test]
    fn cover_and_stretch_fill_the_box() {
        let square = solid(10, 10, RED);
        for (fit, corner) in [(Fit::Contain, BG), (Fit::Cover, RED), (Fit::Stretch, RED)] {
            let buf = one_image(|s| s.look.fit = fit, square.clone());
            assert_eq!(px(&buf, 205, 255), corner, "{fit:?}");
        }
    }

    #[test]
    fn corners_are_rounded_with_their_border() {
        let look = |s: &mut Source| {
            (s.look.rounding, s.look.border) = (1.0, 4.0);
            s.look.border_color = [0, 255, 0, 255];
        };
        let round = one_image(look, halves());
        let straight = one_image(|_| {}, halves());
        let first = straight.iter().zip(&round).position(|(a, b)| a != b);
        assert!(first.is_some());
        let green = round.as_chunks::<4>().0.iter().filter(|p| p[1] > 200);
        assert!(green.count() > 10, "the border follows the corners");
    }

    #[test]
    fn opacity_and_border_are_drawn() {
        let buf = one_image(|s| s.look.opacity = 0.5, halves());
        assert_eq!(px(&buf, 210, 300), [136, 8, 12, 255]);
        let buf = one_image(|s| s.look.border = 4.0, halves());
        assert_eq!(px(&buf, 201, 300), [255, 255, 255, 255]);
        assert_eq!(px(&buf, 210, 300), RED);
    }

    #[test]
    fn a_boxed_outlined_text_is_drawn_on_two_lines() {
        let mut sc = SceneCollection::with_test_scene();
        if let SourceKind::Text { text, style, .. } = &mut sc.scenes[0].sources[0].kind {
            *text = "Un\nDeux".into();
            style.boxed = Some([0, 80, 0, 255]);
            style.outline = 3.0;
            style.shadow = true;
        }
        let buf = render(&sc);
        let count = |color: [u8; 4]| {
            buf.as_chunks::<4>()
                .0
                .iter()
                .filter(|p| **p == color)
                .count()
        };
        assert!(count([0, 80, 0, 255]) > 10_000);
        assert!(count([0, 0, 0, 255]) > 500);
        assert!(count([255, 255, 255, 255]) > 1000);
    }

    #[test]
    fn a_background_can_go_from_one_color_to_another() {
        let mut sc = SceneCollection::with_test_scene();
        sc.scenes[0].sources.clear();
        sc.scenes[0].background = [0, 0, 0, 255];
        sc.scenes[0].background_bottom = Some([200, 100, 0, 255]);
        let buf = render(&sc);
        assert_eq!(px(&buf, 5, 0), [0, 0, 0, 255]);
        assert_eq!(px(&buf, 5, H - 1), [200, 100, 0, 255]);
        sc.scenes[0].background_image = "a".into();
        let frames = Frames(HashMap::from([("a".into(), solid(3, 3, RED))]));
        assert_eq!(px(&render_with(&sc, &frames), 0, 0), RED);
    }

    #[test]
    fn scenes_saved_before_the_looks_are_still_read() {
        let old = r#"{"scenes":[{"name":"A","background":[1,2,3,255],"sources":[
            {"name":"T","visible":true,"x":1.0,"y":2.0,"kind":{"Text":{"text":"a","size":20.0,"color":[1,2,3,4]}}},
            {"name":"S","visible":true,"x":1.0,"y":2.0,"kind":{"Capture":{"device":{"Screen":{"region":null}}}}}
        ]}],"active":0,"canvas":{"width":1280,"height":720}}"#;
        let sc: SceneCollection = serde_json::from_str(old).unwrap();
        assert_eq!(sc.scenes[0].sources[0].look, Look::default());
        assert_eq!(sc.scenes[0].sources.len(), 2);
    }
}
