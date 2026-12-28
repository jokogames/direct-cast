//! The mouse cursor, which the pictures of a screen come without.

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, HCURSOR, HICON,
    ICONINFO,
};

/// Cursors are drawn at their own size, up to this many pixels a side.
const SIDE: usize = 128;

struct Shape {
    handle: HCURSOR,
    hotspot: (i32, i32),
    /// BGRA, `SIDE` pixels a side.
    pixels: Vec<u8>,
}

/// Remembers the last shape, asked for again only when it changes.
#[derive(Default)]
pub struct Cursor {
    shape: Option<Shape>,
    /// Where the top left corner of the shape is on the desktop; `None` while hidden.
    at: Option<(i32, i32)>,
}

impl Cursor {
    /// Looks at the cursor again; true when it moved or changed.
    pub fn update(&mut self) -> bool {
        let before = (self.at, self.shape.as_ref().map(|s| s.handle));
        self.at = None;
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` is a valid CURSORINFO with its size filled in.
        let known = unsafe { GetCursorInfo(&mut info) }.is_ok();
        if known && info.flags == CURSOR_SHOWING && !info.hCursor.is_invalid() {
            if self.shape.as_ref().is_none_or(|s| s.handle != info.hCursor) {
                self.shape = read_shape(info.hCursor);
            }
            let POINT { x, y } = info.ptScreenPos;
            self.at = self
                .shape
                .as_ref()
                .map(|s| (x - s.hotspot.0, y - s.hotspot.1));
        }
        before != (self.at, self.shape.as_ref().map(|s| s.handle))
    }

    /// Draws the cursor over a BGRA picture whose top left corner is at `origin` on the desktop.
    pub fn draw(&self, bgra: &mut [u8], width: usize, height: usize, origin: (i32, i32)) {
        let (Some(at), Some(shape)) = (self.at, &self.shape) else {
            return;
        };
        let (left, top) = (at.0 - origin.0, at.1 - origin.1);
        for sy in 0..SIDE {
            let y = top + sy as i32;
            if y < 0 || y as usize >= height {
                continue;
            }
            for sx in 0..SIDE {
                let x = left + sx as i32;
                if x < 0 || x as usize >= width {
                    continue;
                }
                let s = &shape.pixels[(sy * SIDE + sx) * 4..][..4];
                let alpha = u32::from(s[3]);
                if alpha == 0 {
                    continue;
                }
                let d = &mut bgra[(y as usize * width + x as usize) * 4..][..3];
                for c in 0..3 {
                    // The shape's colors are already multiplied by its alpha.
                    d[c] = (u32::from(s[c]) + u32::from(d[c]) * (255 - alpha) / 255).min(255) as u8;
                }
            }
        }
    }
}

fn read_shape(handle: HCURSOR) -> Option<Shape> {
    let icon = HICON(handle.0);
    let mut info = ICONINFO::default();
    // SAFETY: `icon` was just given by GetCursorInfo; a cursor destroyed since makes the call
    // fail. The two bitmaps it returns are ours to delete.
    unsafe {
        GetIconInfo(icon, &mut info).ok()?;
        let _ = DeleteObject(info.hbmMask.into());
        let _ = DeleteObject(info.hbmColor.into());
    }
    let on_black = draw_on(icon, 0)?;
    let on_white = draw_on(icon, 255)?;
    Some(Shape {
        handle,
        hotspot: (info.xHotspot as i32, info.yHotspot as i32),
        pixels: with_alpha(&on_black, &on_white),
    })
}

/// Drawn on black and on white, a pixel tells how see-through it is.
fn with_alpha(on_black: &[u8], on_white: &[u8]) -> Vec<u8> {
    let mut out = on_black.to_vec();
    let pixels = out.as_chunks_mut::<4>().0.iter_mut();
    for (black, white) in pixels.zip(on_white.as_chunks::<4>().0) {
        let through = (0..3)
            .map(|c| white[c].saturating_sub(black[c]))
            .max()
            .unwrap_or(0);
        black[3] = 255 - through;
    }
    out
}

/// The icon drawn on a plain background, as BGRA (alpha meaningless).
fn draw_on(icon: HICON, background: u8) -> Option<Vec<u8>> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIDE as i32,
            // Negative: top row first.
            biHeight: -(SIDE as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let len = SIDE * SIDE * 4;
    // SAFETY: the bitmap's memory is `len` bytes as described by `info`, is only used while the
    // bitmap lives, and everything created here is deleted here.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let out = bitmap.ok().and_then(|bitmap| {
            let old = SelectObject(dc, bitmap.into());
            let pixels = (!bits.is_null()).then(|| {
                std::slice::from_raw_parts_mut(bits.cast::<u8>(), len).fill(background);
                let _ = DrawIconEx(dc, 0, 0, icon, 0, 0, 0, None, DI_NORMAL);
                std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec()
            });
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            pixels
        });
        let _ = DeleteDC(dc);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_comes_from_the_two_backgrounds() {
        // Opaque red, nothing at all, half-transparent white.
        let black = [0, 0, 255, 0, 0, 0, 0, 0, 128, 128, 128, 0];
        let white = [0, 0, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0];
        let out = with_alpha(&black, &white);
        assert_eq!(&out[0..4], &[0, 0, 255, 255]);
        assert_eq!(out[7], 0);
        assert_eq!(out[11], 128);
    }

    #[test]
    fn a_cursor_partly_outside_is_cut() {
        let cursor = Cursor {
            shape: Some(Shape {
                handle: HCURSOR::default(),
                hotspot: (0, 0),
                pixels: vec![255; SIDE * SIDE * 4],
            }),
            at: Some((98, -5)),
        };
        let mut picture = vec![0; 10 * 10 * 4];
        cursor.draw(&mut picture, 10, 10, (90, 0));
        assert_eq!(picture[7 * 4], 0);
        assert_eq!(picture[8 * 4], 255);
    }
}
