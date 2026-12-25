//! The colours, fonts and drawing helpers that Deskling Studio and the talk bar share, so they look like one app.
use std::cell::Cell;

use windows::core::{w, Result, HSTRING};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::gpu::Color;
use crate::sprites;

/// The window itself, then each layer on top of it a little lighter.
pub const BASE: Color = [0.047, 0.047, 0.063, 1.0];
pub const PANEL: Color = [0.075, 0.075, 0.098, 1.0];
pub const CARD: Color = [0.102, 0.102, 0.133, 1.0];
pub const RAISED: Color = [0.157, 0.157, 0.200, 1.0];
pub const HOVER: Color = [0.208, 0.208, 0.259, 1.0];
pub const LINE: Color = [1.0, 1.0, 1.0, 0.065];
pub const EDGE: Color = [1.0, 1.0, 1.0, 0.11];
pub const INK: Color = [0.96, 0.96, 0.98, 1.0];
pub const MUTED: Color = [0.63, 0.63, 0.70, 1.0];
pub const FAINT: Color = [0.44, 0.44, 0.52, 1.0];
pub const ACCENT: Color = [0.843, 0.467, 0.341, 1.0];
pub const ACCENT_HI: Color = [0.937, 0.588, 0.451, 1.0];
pub const GOOD: Color = [0.302, 0.835, 0.600, 1.0];
pub const WAIT: Color = [1.0, 0.784, 0.341, 1.0];
pub const BAD: Color = [0.957, 0.420, 0.459, 1.0];
pub const LIVE: Color = [1.0, 0.302, 0.427, 1.0];
pub const CLEAR: Color = [0.0; 4];

pub fn rgb(v: u32) -> Color {
    let c = sprites::rgb(v);
    [c[0], c[1], c[2], 1.0]
}

pub fn alpha(c: Color, a: f32) -> Color { [c[0], c[1], c[2], c[3] * a] }

pub fn mix(a: Color, b: Color, t: f32) -> Color { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) }

/// Dark buddies need light eyes.
pub fn is_dark(c: Color) -> bool { c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11 < 0.3 }

pub fn d2c(c: Color) -> D2D1_COLOR_F { D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: c[3] } }

pub fn rc(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F { D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h } }

fn round(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT { D2D1_ROUNDED_RECT { rect: rc(x, y, w, h), radiusX: r, radiusY: r } }

/// One step of an animation towards its target, the same speed at any frame rate. Lands exactly.
pub fn ease(from: f32, to: f32, dt: f32, speed: f32) -> f32 {
    let next = from + (to - from) * (1.0 - (-dt * speed).exp());
    if (next - to).abs() < 0.003 * (to - from).abs().max(1.0) { to } else { next }
}

/// Symbols from Windows' own icon font.
pub mod icon {
    pub const LOOK: &str = "\u{E790}";
    pub const MOOD: &str = "\u{E76E}";
    pub const SPEECH: &str = "\u{E8BD}";
    pub const AI: &str = "\u{E99A}";
    pub const CREW: &str = "\u{E716}";
    pub const WORLD: &str = "\u{E774}";
    pub const MENU: &str = "\u{E700}";
    pub const GENERAL: &str = "\u{E713}";
    pub const ABOUT: &str = "\u{E946}";
    pub const QUIT: &str = "\u{E7E8}";
    pub const CLOSE: &str = "\u{E8BB}";
    pub const SHRINK: &str = "\u{E921}";
    pub const MIC: &str = "\u{E720}";
    pub const SEND: &str = "\u{E74A}";
    pub const EYE: &str = "\u{E890}";
    pub const POINT: &str = "\u{E74B}";
    pub const SCREEN: &str = "\u{E7F4}";
    pub const DOWN: &str = "\u{E70D}";
    pub const UP: &str = "\u{E70E}";
    pub const CHECK: &str = "\u{E73E}";
    pub const ADD: &str = "\u{E710}";
    pub const CROSS: &str = "\u{E711}";
}

pub struct Fonts {
    dw: IDWriteFactory,
    pub title: IDWriteTextFormat, pub head: IDWriteTextFormat, pub body: IDWriteTextFormat, pub small: IDWriteTextFormat,
    pub center: IDWriteTextFormat, pub note: IDWriteTextFormat, pub tiny: IDWriteTextFormat, pub icon: IDWriteTextFormat, pub icon_small: IDWriteTextFormat,
}

impl Fonts {
    pub fn new(k: f32) -> Result<Fonts> {
        unsafe {
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut installed = None;
            dw.GetSystemFontCollection(&mut installed, false)?;
            // Windows 11 has newer versions of both fonts. Windows 10 gets the ones it knows.
            let first = |names: [&'static str; 2]| {
                let (mut at, mut found) = (0, BOOL(0));
                let new = installed.as_ref().is_some_and(|c| c.FindFamilyName(&HSTRING::from(names[0]), &mut at, &mut found).is_ok() && found.as_bool());
                HSTRING::from(if new { names[0] } else { names[1] })
            };
            let (display, words, icons) = (first(["Segoe UI Variable Display", "Segoe UI"]), first(["Segoe UI Variable Text", "Segoe UI"]), first(["Segoe Fluent Icons", "Segoe MDL2 Assets"]));
            let font = |family: &HSTRING, weight, size: f32| dw.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size * k, w!("en-us"));
            let (normal, half) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
            let fonts = Fonts {
                title: font(&display, half, 27.0)?, head: font(&words, half, 14.0)?, body: font(&words, normal, 14.0)?, small: font(&words, normal, 12.0)?,
                center: font(&words, half, 13.0)?, note: font(&words, normal, 12.0)?, tiny: font(&words, half, 10.5)?, icon: font(&icons, normal, 16.0)?, icon_small: font(&icons, normal, 10.0)?,
                dw: dw.clone(),
            };
            for f in [&fonts.center, &fonts.note, &fonts.tiny, &fonts.icon, &fonts.icon_small] {
                f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            }
            Ok(fonts)
        }
    }

    /// How wide and tall this text is when it may use this much width.
    pub fn measure(&self, t: &str, font: &IDWriteTextFormat, room: f32) -> (f32, f32) {
        let wide: Vec<u16> = t.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { if let Ok(l) = self.dw.CreateTextLayout(&wide, font, room, 10_000.0) { let _ = l.GetMetrics(&mut m); } }
        (m.widthIncludingTrailingWhitespace, m.height)
    }

    /// The text on one line, cut off with "…" when it doesn't fit.
    pub fn short(&self, t: &str, font: &IDWriteTextFormat, room: f32) -> String {
        let t = t.replace(['\n', '\r'], " ");
        if self.measure(&t, font, 1e5).0 <= room { return t; }
        let all: Vec<char> = t.chars().collect();
        let cut = |n: usize| all[..n].iter().collect::<String>().trim_end().to_string() + "…";
        let (mut lo, mut hi) = (0, all.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if self.measure(&cut(mid), font, 1e5).0 <= room { lo = mid; } else { hi = mid - 1; }
        }
        cut(lo)
    }
}

/// How one buddy is coloured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coat { pub body: Color, pub second: Color, pub pattern: u8 }

impl Coat {
    pub fn plain(body: Color) -> Coat { Coat { body, second: body, pattern: 0 } }

    /// The same rule as the sprite shader, so pictures of a buddy match the real thing.
    pub fn at(&self, col: usize, row: usize) -> Color {
        let (a, b) = (self.body, self.second);
        match self.pattern {
            1 => mix(a, b, ((row as f32 - 2.0) / 6.0).clamp(0.0, 1.0)),
            2 if row % 2 == 1 => b,
            3 if (col + 2 * row) % 5 == 0 => b,
            _ => a,
        }
    }
}

const HALO_PAD: usize = 5;       // cells of light around him
const HALO_STEPS: usize = 3;     // samples per cell

/// How much light there is around one picture of Clawd: his shape, blurred. Width, height, and values from 0 to 1.
fn halo(frame: usize) -> (usize, usize, Vec<f32>) {
    let (w, h) = ((16 + 2 * HALO_PAD) * HALO_STEPS, (10 + 2 * HALO_PAD) * HALO_STEPS);
    let mut v = vec![0.0f32; w * h];
    for (col, row, _) in sprites::pixels(frame, false) {
        for y in 0..HALO_STEPS { for x in 0..HALO_STEPS { v[((row as usize + HALO_PAD) * HALO_STEPS + y) * w + (col as usize + HALO_PAD) * HALO_STEPS + x] = 1.0; } }
    }
    let reach = HALO_PAD * HALO_STEPS - 1;
    let spread = 1.5 * HALO_STEPS as f32;
    let weights: Vec<f32> = (0..=2 * reach).map(|i| (-((i as f32 - reach as f32) / spread).powi(2) / 2.0).exp()).collect();
    let total: f32 = weights.iter().sum();
    // Sideways, then up and down.
    for (length, lines, step, next) in [(w, h, 1, w), (h, w, w, 1)] {
        for line in 0..lines {
            let old: Vec<f32> = (0..length).map(|i| v[line * next + i * step]).collect();
            for i in 0..length {
                v[line * next + i * step] = weights.iter().enumerate().filter_map(|(k, g)| (i + k).checked_sub(reach).and_then(|j| old.get(j)).map(|o| o * g)).sum::<f32>() / total;
            }
        }
    }
    (w, h, v)
}

/// Draws on any Direct2D surface. `fade` makes everything it draws see-through, for whole pages at once.
pub struct Pen<'a> { pub rt: &'a ID2D1RenderTarget, pub brush: &'a ID2D1SolidColorBrush, pub f: &'a Fonts, pub k: f32, pub fade: Cell<f32> }

impl Pen<'_> {
    fn ink(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&d2c(alpha(c, self.fade.get()))); }
        self.brush
    }

    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) { unsafe { self.rt.FillRoundedRectangle(&round(x, y, w, h, r), self.ink(c)); } }

    /// An outline that stays inside the shape, so it's crisp.
    pub fn edge(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, width: f32) {
        let i = width / 2.0;
        unsafe { self.rt.DrawRoundedRectangle(&round(x + i, y + i, w - width, h - width, (r - i).max(0.0)), self.ink(c), width, None); }
    }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, c: Color) { unsafe { self.rt.FillRectangle(&rc(x, y, w, h), self.ink(c)); } }

    pub fn dot(&self, x: f32, y: f32, r: f32, c: Color) { self.oval(x, y, r, r, c); }

    /// Something is on its way: a ring of dots with a bright one going round.
    pub fn spinner(&self, x: f32, y: f32, r: f32, t: f32, c: Color) {
        for i in 0..8 {
            let turn = i as f32 / 8.0;
            let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
            let age = (t * 1.1 - turn).rem_euclid(1.0);
            self.dot(x + sin * r, y - cos * r, r * 0.26, alpha(c, c[3] * (0.16 + 0.84 * (1.0 - age).powi(2))));
        }
    }

    pub fn oval(&self, x: f32, y: f32, rx: f32, ry: f32, c: Color) {
        unsafe { self.rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x, y }, radiusX: rx, radiusY: ry }, self.ink(c)); }
    }

    pub fn text(&self, t: &str, font: &IDWriteTextFormat, x: f32, y: f32, w: f32, h: f32, c: Color) {
        let wide: Vec<u16> = t.encode_utf16().collect();
        unsafe { self.rt.DrawText(&wide, font, &rc(x, y, w, h), self.ink(c), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL); }
    }

    fn stops(&self, list: &[(f32, Color)]) -> Result<ID2D1GradientStopCollection> {
        let s: Vec<D2D1_GRADIENT_STOP> = list.iter().map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: d2c(alpha(*c, self.fade.get())) }).collect();
        unsafe { self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) }
    }

    /// A brush that blends through these colours from one point to another.
    pub fn blend(&self, from: (f32, f32), to: (f32, f32), list: &[(f32, Color)]) -> Result<ID2D1LinearGradientBrush> {
        let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: D2D_POINT_2F { x: from.0, y: from.1 }, endPoint: D2D_POINT_2F { x: to.0, y: to.1 } };
        unsafe { self.rt.CreateLinearGradientBrush(&p, None, &self.stops(list)?) }
    }

    /// Filled from one colour at the top to another at the bottom.
    pub fn shade(&self, x: f32, y: f32, w: f32, h: f32, r: f32, top: Color, bottom: Color) {
        if let Ok(b) = self.blend((x, y), (x, y + h), &[(0.0, top), (1.0, bottom)]) { unsafe { self.rt.FillRoundedRectangle(&round(x, y, w, h, r), &b); } }
    }

    pub fn accent(&self, x: f32, y: f32, w: f32, h: f32, r: f32, hot: f32) {
        self.shade(x, y, w, h, r, mix(ACCENT_HI, INK, hot * 0.12), mix(ACCENT, ACCENT_HI, hot * 0.4));
        self.edge(x, y, w, h, r, alpha(INK, 0.16), self.k);
    }

    pub fn edge_with(&self, x: f32, y: f32, w: f32, h: f32, r: f32, brush: &ID2D1Brush, width: f32) {
        let i = width / 2.0;
        unsafe { self.rt.DrawRoundedRectangle(&round(x + i, y + i, w - width, h - width, (r - i).max(0.0)), brush, width, None); }
    }

    /// A soft pool of light.
    pub fn light(&self, x: f32, y: f32, rx: f32, ry: f32, c: Color) {
        let Ok(stops) = self.stops(&[(0.0, c), (0.45, alpha(c, 0.42)), (1.0, alpha(c, 0.0))]) else { return };
        let p = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: D2D_POINT_2F { x, y }, gradientOriginOffset: D2D_POINT_2F::default(), radiusX: rx, radiusY: ry };
        unsafe {
            if let Ok(b) = self.rt.CreateRadialGradientBrush(&p, None, &stops) {
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x, y }, radiusX: rx, radiusY: ry }, &b);
            }
        }
    }

    /// Soft light in Clawd's shape, from a small blurred picture of him that gets stretched smoothly.
    pub fn glow(&self, frame: usize, left: f32, top: f32, cell: f32, c: Color, power: f32) {
        let (w, h, soft) = halo(frame);
        let mut bytes = Vec::with_capacity(w * h * 4);
        for v in soft {
            let a = (v * 0.9 * power).min(0.85);
            for part in [c[2], c[1], c[0], 1.0] { bytes.push((part * a * 255.0).round() as u8); }
        }
        let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
        let (pad, step) = (HALO_PAD as f32 * cell, cell / HALO_STEPS as f32);
        unsafe {
            if let Ok(b) = self.rt.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, Some(bytes.as_ptr().cast()), w as u32 * 4, &props) {
                self.rt.DrawBitmap(&b, Some(&rc(left - pad, top - pad, w as f32 * step, h as f32 * step)), self.fade.get(), D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
    }

    /// One picture of Clawd, 16 by 10 cells. Cells are drawn without smoothing so there are no seams between them.
    pub fn buddy(&self, frame: usize, flip: bool, left: f32, top: f32, cell: f32, coat: &Coat) {
        let eye = if is_dark(coat.body) { rgb(0xFFFFFF) } else { rgb(0x1A1A1A) };
        unsafe { self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED); }
        for (col, row, value) in sprites::pixels(frame, flip) {
            let c = match value { sprites::BODY => coat.at(col, row), sprites::EYE => eye, sprites::BLUSH => rgb(0xF4A29A), _ => rgb(0xFF4D6D) };
            self.rect(left + col as f32 * cell, top + row as f32 * cell, cell, cell, c);
        }
        unsafe { self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE); }
    }

    /// Upside down, for buddies walking along the top of the screen.
    pub fn flipped(&self, middle: f32, draw: impl FnOnce()) {
        unsafe {
            self.rt.SetTransform(&Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: -1.0, M31: 0.0, M32: 2.0 * middle });
            draw();
            self.rt.SetTransform(&Matrix3x2::identity());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_patterns_match_the_shader_rule() {
        let (a, b) = ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]);
        let at = |pattern, col, row| Coat { body: a, second: b, pattern }.at(col, row);
        assert_eq!(at(0, 3, 3), a);
        assert_eq!(at(2, 3, 3), b);
        assert_eq!(at(2, 3, 4), a);
        assert_eq!(at(3, 1, 2), b);
        assert_eq!(at(1, 0, 8), b);
    }

    #[test]
    fn the_glow_is_bright_at_the_body_and_gone_at_the_edge() {
        let (w, h, v) = halo(0);
        let at = |x: usize, y: usize| v[y * w + x];
        assert!(at(w / 2, h / 2) > 0.7);
        for x in 0..w { assert!(at(x, 0) < 0.02 && at(x, h - 1) < 0.02); }
        for y in 0..h { assert!(at(0, y) < 0.02 && at(w - 1, y) < 0.02); }
        for y in 0..h { for x in 1..w { assert!((at(x, y) - at(x - 1, y)).abs() < 0.12, "no visible steps"); } }
    }

    #[test]
    fn animations_arrive_and_stop() {
        let mut v = 0.0;
        let mut frames = 0;
        while v != 1.0 { v = ease(v, 1.0, 1.0 / 60.0, 18.0); frames += 1; assert!(frames < 60); }
        assert_eq!(ease(1.0, 1.0, 0.016, 18.0), 1.0);
        let mut y = 400.0;
        for _ in 0..90 { y = ease(y, 0.0, 1.0 / 60.0, 18.0); }
        assert_eq!(y, 0.0, "long distances settle too");
    }
}
