//! Marks drawn over your screen: a glowing frame around the thing to click, around the monitor they'd look at, or around
//! every monitor while they use your PC.
//! Clicks go straight through them.
use std::time::Instant;

use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::bar::Layer;
use crate::paint::*;

type Area = (i32, i32, i32, i32);

const HALO: f32 = 26.0;
const ABOVE: f32 = 50.0;              // room for the arrow
/// Something big glows without moving, because redrawing it all the time would be a waste.
const CALM: i64 = 260_000;

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// Click this. `round` is for a rough place instead of an exact button.
    Click { round: bool },
    /// A whole monitor, with a line of text.
    Screen { text: String, open: bool },
    /// They're using your PC. `low` puts the text at the bottom, `foot` pixels above the edge.
    Using { text: String, note: String, low: bool, foot: i32 },
}

pub struct Mark { layer: Layer, fonts: Fonts, k: f32, pub what: What, pub area: Area, below: bool, born: Instant, drawn: Instant }

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { if msg == WM_NCHITTEST { LRESULT(HTTRANSPARENT as isize) } else { DefWindowProcW(hwnd, msg, wp, lp) } }
}

impl Mark {
    /// `top` is where the monitor begins, so the arrow is never off the screen.
    pub fn new(ui: f64, what: What, area: Area, top: i32) -> Result<Mark> {
        let k = ui as f32;
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: GetModuleHandleW(None)?.into(), lpszClassName: w!("DesklingMark"), ..Default::default() });
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let fonts = Fonts::new(k)?;
            let size = Self::frame(&what, area, k).1;
            let layer = Layer::new(&factory, w!("DesklingMark"), WS_EX_TRANSPARENT, HWND::default(), size)?;
            let now = Instant::now();
            let mark = Mark { layer, fonts, k, what, area, below: ((area.1 - top) as f32) < ABOVE * k, born: now, drawn: now };
            mark.paint();
            let _ = ShowWindow(mark.layer.hwnd, SW_SHOWNOACTIVATE);
            Ok(mark)
        }
    }

    /// The window's corner and size.
    fn frame(what: &What, a: Area, k: f32) -> ((i32, i32), (i32, i32)) {
        let (x, y) = match what { What::Click { .. } => ((HALO * k) as i32, (ABOVE * k) as i32), _ => (0, 0) };
        ((a.0 - x, a.1 - y), (a.2 - a.0 + 2 * x, a.3 - a.1 + 2 * y))
    }

    /// Called every step while it's shown.
    pub fn step(&mut self) {
        let big = (self.area.2 - self.area.0) as i64 * (self.area.3 - self.area.1) as i64 > CALM;
        if matches!(self.what, What::Using { .. }) && self.drawn.elapsed().as_millis() >= 50 {
            // It breathes by getting a bit more see-through, which costs next to nothing.
            self.drawn = Instant::now();
            self.layer.fade(0.80 + 0.20 * (self.born.elapsed().as_secs_f32() * 2.6).cos());
        }
        let moving = matches!(self.what, What::Click { .. }) && !big;
        if !moving || self.drawn.elapsed().as_millis() < 32 { return; }
        self.drawn = Instant::now();
        self.paint();
    }

    /// Changes what it says.
    pub fn say(&mut self, what: What) { if what != self.what { self.what = what; self.paint(); } }

    /// Not part of a picture that's being taken.
    pub fn hide_from_pictures(&self, hide: bool) { unsafe { let _ = SetWindowDisplayAffinity(self.layer.hwnd, if hide { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }); } }

    /// Out of sight while something fills the screen.
    pub fn tuck(&self, away: bool) { unsafe { let _ = ShowWindow(self.layer.hwnd, if away { SW_HIDE } else { SW_SHOWNOACTIVATE }); } }

    /// The window it belongs to moved.
    pub fn shift(&mut self, dx: i32, dy: i32) {
        self.area = (self.area.0 + dx, self.area.1 + dy, self.area.2 + dx, self.area.3 + dy);
        self.paint();
    }

    pub fn holds(&self, x: i32, y: i32) -> bool { x >= self.area.0 && x < self.area.2 && y >= self.area.1 && y < self.area.3 }

    fn paint(&self) {
        let k = self.k;
        let t = self.born.elapsed().as_secs_f32();
        let (at, size) = Self::frame(&self.what, self.area, k);
        let (w, h) = ((self.area.2 - self.area.0) as f32, (self.area.3 - self.area.1) as f32);
        self.layer.draw(size, &self.fonts, k, |p| match &self.what {
            What::Click { round } => {
                let (x, y) = (HALO.mul_add(k, 0.0).floor(), ABOVE.mul_add(k, 0.0).floor());
                let pulse = 0.5 + 0.5 * (t * 4.2).sin();
                let (pad, r) = (4.0 * k, if *round { w / 2.0 + 4.0 * k } else { 9.0 * k });
                for i in 1..=8 {
                    let s = pad + i as f32 * (1.5 + 0.9 * pulse) * k;
                    p.edge(x - s, y - s, w + 2.0 * s, h + 2.0 * s, r + s - pad, alpha(ACCENT, 0.17 * (1.0 - i as f32 / 9.0)), 2.4 * k);
                }
                p.edge(x - pad, y - pad, w + 2.0 * pad, h + 2.0 * pad, r, ACCENT, 3.0 * k);
                p.edge(x - pad - k, y - pad - k, w + 2.0 * pad + 2.0 * k, h + 2.0 * pad + 2.0 * k, r + k, [1.0, 1.0, 1.0, 0.55], k);
                // The arrow hops towards it.
                let hop = (t * 5.0).sin().abs() * 7.0 * k;
                let cx = (x + w / 2.0).round();
                let cy = if self.below { y + h + pad + 20.0 * k + hop } else { y - pad - 20.0 * k - hop };
                p.dot(cx, cy + 1.5 * k, 15.5 * k, [0.0, 0.0, 0.0, 0.30]);
                p.accent(cx - 15.0 * k, cy - 15.0 * k, 30.0 * k, 30.0 * k, 15.0 * k, 0.4);
                p.edge(cx - 15.0 * k, cy - 15.0 * k, 30.0 * k, 30.0 * k, 15.0 * k, [1.0, 1.0, 1.0, 0.85], 1.6 * k);
                p.text(if self.below { icon::SEND } else { icon::POINT }, &p.f.icon, cx - 15.0 * k, cy - 15.0 * k, 30.0 * k, 30.0 * k, [1.0; 4]);
            }
            What::Screen { text, open } => {
                let c = if *open { ACCENT } else { MUTED };
                for i in 0..14 {
                    let s = i as f32 * 2.0 * k;
                    p.edge(s, s, w - 2.0 * s, h - 2.0 * s, 10.0 * k, alpha(c, 0.30 * (1.0 - i as f32 / 14.0).powi(2)), 2.0 * k);
                }
                p.edge(0.0, 0.0, w, h, 10.0 * k, c, 5.0 * k);
                let tw = p.f.measure(text, &p.f.body, 1e5).0;
                let (bw, bh) = (tw + 62.0 * k, 42.0 * k);
                let (bx, by) = (((w - bw) / 2.0).round(), (h * 0.5 - bh / 2.0).round());
                p.fill(bx, by + 2.0 * k, bw, bh, bh / 2.0, [0.0, 0.0, 0.0, 0.35]);
                p.fill(bx, by, bw, bh, bh / 2.0, rgb(0x17171E));
                p.edge(bx, by, bw, bh, bh / 2.0, alpha(c, 0.8), 1.4 * k);
                p.text(if *open { icon::EYE } else { icon::CROSS }, &p.f.icon, bx + 12.0 * k, by + 5.0 * k, 32.0 * k, 32.0 * k, if *open { ACCENT_HI } else { MUTED });
                p.text(text, &p.f.body, bx + 46.0 * k, by + 10.0 * k, tw + 4.0 * k, 24.0 * k, INK);
            }
            What::Using { text, note, low, foot } => {
                for i in 0..42 {
                    let s = i as f32 * 2.0 * k;
                    p.edge(s, s, w - 2.0 * s, h - 2.0 * s, 10.0 * k, alpha(ACCENT, 0.62 * (1.0 - i as f32 / 42.0).powi(2)), 2.0 * k);
                }
                p.edge(0.0, 0.0, w, h, 10.0 * k, ACCENT, 6.0 * k);
                let (tw, nw) = (p.f.measure(text, &p.f.body, 1e5).0, p.f.measure(note, &p.f.small, 1e5).0);
                let (bw, bh) = (tw + nw + 74.0 * k, 38.0 * k);
                let (bx, by) = (((w - bw) / 2.0).round(), if *low { h - *foot as f32 - bh - 16.0 * k } else { 16.0 * k }.round());
                p.fill(bx, by + 2.0 * k, bw, bh, bh / 2.0, [0.0, 0.0, 0.0, 0.35]);
                p.fill(bx, by, bw, bh, bh / 2.0, rgb(0x17171E));
                p.edge(bx, by, bw, bh, bh / 2.0, ACCENT, 1.6 * k);
                p.dot(bx + 21.0 * k, by + bh / 2.0, 5.0 * k, ACCENT);
                p.text(text, &p.f.body, bx + 36.0 * k, by + 8.0 * k, tw + 4.0 * k, 24.0 * k, INK);
                p.text(note, &p.f.small, bx + tw + 52.0 * k, by + 10.0 * k, nw + 4.0 * k, 20.0 * k, MUTED);
            }
        });
        self.layer.show(at, size, 1.0);
    }
}
