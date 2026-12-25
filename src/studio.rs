//! Deskling Studio: the real settings window. It's drawn natively, so it needs no extra runtime,
//! and it only exists while it's open, so it costs nothing the rest of the time.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{w, Result, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, ScreenToClient, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::accounts;
use crate::code;
use crate::ai::{self, Ai, Can, Pull};
use crate::net::Endpoint;
use crate::win;
use crate::brain::{Brain, Mode, Tune, LINE_KEYS, SPEECH_BUILT_IN, SPEECH_ONLY_MINE};
use crate::crowd::MAX_BUDDIES;
use crate::gpu::Color;
use crate::menu::THEMES;
use crate::paint::*;
use crate::screens::{self, Monitor};
use crate::settings::{self, Settings, Skin, TYPED, GLASSES, HATS, MAX_LINE, MAX_NAME, MAX_PHRASES, MAX_STYLE, PATTERNS, SPEECH_MODES, TRAILS};
use crate::sprites;
use crate::wear::{self, Slot, Wardrobe, Wear};

pub const PAGES: [(&str, &str, &str); 9] = [
    (icon::LOOK, "Look", "Colors, patterns and accessories for your crew"),
    (icon::MOOD, "Personality", "How they behave"),
    (icon::WORLD, "World", "Where they can go, physics and size"),
    (icon::MENU, "Menu", "Pick your right-click menu and make it yours"),
    (icon::GENERAL, "General", "Everyday options"),
    (icon::ABOUT, "About", "Controls, hotkeys and privacy"),
    (icon::SPEECH, "Speech", "Write what your crew says, and when"),
    (icon::CREW, "Crew", "Who lives on your desktop, and what they're called"),
    (icon::AI, "AI chat", "Talk to your buddies, out loud or by typing"),
];
const LOOK: usize = 0;
const WORLD: usize = 2;
pub const CREW: usize = 7;
pub const AI: usize = 8;
/// Sidebar order. Page numbers stay fixed because the right-click menu links to them.
const NAV: [(&str, &[usize]); 3] = [("Buddies", &[LOOK, 1, 6, AI, CREW]), ("Desktop", &[WORLD, 3]), ("App", &[4, 5])];

#[derive(Clone, Copy, PartialEq)]
enum Field { Phrase(usize), New, Line(usize), Name(u32), Style, Address, Site }

const WIDTH: f32 = 980.0;
const HEIGHT: f32 = 690.0;
const SIDE: f32 = 212.0;
const RIM: f32 = 8.0;                 // the page sits this far inside the window
const HEAD: f32 = 106.0;              // where the page's title ends and its content begins
const GRIP: f32 = 58.0;               // grab the window anywhere above this
const BUTTONS: f32 = 2.0 * 38.0;      // minimize and close
const LABEL: f32 = 176.0;             // room for a setting's name before its control
const PAD: f32 = 16.0;
const TICK: Duration = Duration::from_millis(66);
const SCROLLBAR: u32 = u32::MAX;
const SWATCHES: [u32; 16] = [0xD77757, 0xFF4D6D, 0xE86FA6, 0xB36BFF, 0x5B6BD6, 0x4D9DFF, 0x3FB8AF, 0x4DD599,
                             0x8BC34A, 0xFFD23F, 0xFF8A3D, 0xA0522D, 0xE8E4DC, 0x9AA7B8, 0x3A3A3A, 0x111114];

#[derive(Default)]
struct Input { x: f32, y: f32, press_x: f32, press_y: f32, down: bool, pressed: bool, released: bool, wheel: f32, chars: Vec<char>, close: bool, dirty: bool }

thread_local! {
    static INPUT: RefCell<Input> = RefCell::new(Input::default());
    static ZOOM: Cell<f32> = const { Cell::new(1.0) };
}

/// The top of the window moves it, apart from its two buttons.
fn is_grip(x: f32, y: f32) -> bool {
    let right = WIDTH - RIM - 12.0;
    y < GRIP && !(x >= right - BUTTONS && x < right && y > RIM)
}

extern "system" fn studio_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const WM_MOUSELEAVE: u32 = 0x2A3;
    let with = |f: &mut dyn FnMut(&mut Input)| INPUT.with(|i| { let mut i = i.borrow_mut(); f(&mut i); i.dirty = true; });
    let (x, y) = ((lp.0 & 0xFFFF) as u16 as i16 as f32, ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as f32);
    unsafe {
        match msg {
            // The page draws its own frame, so the whole window is ours. Windows still adds the shadow and round corners.
            WM_NCCALCSIZE if wp.0 != 0 => LRESULT(0),
            WM_NCACTIVATE => DefWindowProcW(hwnd, msg, wp, LPARAM(-1)),
            WM_NCHITTEST => {
                let mut p = POINT { x: x as i32, y: y as i32 };
                let _ = ScreenToClient(hwnd, &mut p);
                let k = ZOOM.with(Cell::get);
                LRESULT(if is_grip(p.x as f32 / k, p.y as f32 / k) { HTCAPTION } else { HTCLIENT } as isize)
            }
            WM_MOUSEMOVE => {
                with(&mut |i| { i.x = x; i.y = y; });
                let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut track);
                LRESULT(0)
            }
            WM_MOUSELEAVE => { with(&mut |i| if !i.down { i.x = -1.0; i.y = -1.0; }); LRESULT(0) }
            WM_LBUTTONDOWN => {
                let _ = SetCapture(hwnd);
                let _ = SetFocus(hwnd);
                with(&mut |i| { i.x = x; i.y = y; i.press_x = x; i.press_y = y; i.down = true; i.pressed = true; });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                with(&mut |i| { i.x = x; i.y = y; i.down = false; i.released = true; });
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let d = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
                with(&mut |i| i.wheel += d);
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(c) = char::from_u32(wp.0 as u32) { with(&mut |i| i.chars.push(c)); }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                with(&mut |_| {});
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_CLOSE => { with(&mut |i| i.close = true); LRESULT(0) }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// A slider position (0 to 1) to its value, and back.
fn slide_value(t: f32, lo: f64, hi: f64) -> f64 { lo + (hi - lo) * t.clamp(0.0, 1.0) as f64 }
fn slide_pos(v: f64, lo: f64, hi: f64) -> f32 { (((v - lo) / (hi - lo)) as f32).clamp(0.0, 1.0) }

fn percent(v: f64) -> String { format!("{}%", (v * 100.0).round() as i64) }
fn whole(v: f64) -> String { format!("{}", v.round() as i64) }

/// Huge typed numbers, short enough for their little box: 5000000% becomes 5M%.
fn compact(text: String) -> String {
    if text.len() <= 8 { return text; }
    let (digits, unit) = text.strip_suffix('%').map_or((text.as_str(), ""), |d| (d, "%"));
    let Ok(v) = digits.parse::<f64>() else { return text };
    let (v, suffix) = if v.abs() >= 1e9 { (v / 1e9, "B") } else { (v / 1e6, "M") };
    format!("{}{suffix}{unit}", (v * 10.0).round() / 10.0)
}

fn with_channel(c: u32, shift: u32, value: u32) -> u32 { (c & !(0xFF << shift)) | ((value & 0xFF) << shift) }

/// A typed number waiting for "are you sure?", because it's past the normal range.
struct Ask { id: u32, value: f64, head: &'static str, text: String, note: &'static str, yes: &'static str }

/// The question before they may click and type. Sliders have their own numbers, which start at 1.
const HANDS: u32 = u32::MAX;

#[derive(Default)]
struct Numbers { typing: Option<(u32, String)>, ask: Option<Ask>, apply: Option<(u32, f64)> }

/// Reads what was typed in the units on screen. Percent sliders store 150% as 1.5.
fn parse_number(text: &str, per: f64) -> Option<f64> {
    let v = text.trim().trim_end_matches('%').trim().parse::<f64>().ok()?;
    v.is_finite().then_some(v / per)
}

fn plain(v: f64) -> String { format!("{}", (v * 100.0).round() / 100.0) }

struct Card { key: u64, y: f32, shown: Option<f32> }

struct Ui<'a> {
    pen: Pen<'a>,
    art: &'a HashMap<String, ID2D1Bitmap>,
    input: &'a Input,
    active: &'a mut Option<u32>,
    nums: &'a mut Numbers,
    /// Where each animated thing is right now.
    anim: &'a mut HashMap<u64, f32>,
    dt: f32,
    moving: bool,
    blocked: bool,
    next: u32,
    page: usize,
    x: f32,
    y: f32,
    w: f32,
    top: f32,
    bottom: f32,
    changed: bool,
    card: Option<Card>,
    cards: usize,
    rows: u32,
}

impl<'a> Deref for Ui<'a> {
    type Target = Pen<'a>;
    fn deref(&self) -> &Pen<'a> { &self.pen }
}

impl Ui<'_> {
    fn over(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let m = (self.input.x, self.input.y);
        !self.blocked && m.1 >= self.top && m.1 < self.bottom && m.0 >= x && m.0 <= x + w && m.1 >= y && m.1 <= y + h
    }

    /// Uses where the button went down, so a pointer moving before the next frame can't hit another control.
    fn clicked(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let (px, py) = (self.input.press_x, self.input.press_y);
        !self.blocked && self.input.pressed && py >= self.top && py < self.bottom && px >= x && px <= x + w && py >= y && py <= y + h
    }

    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next
    }

    fn key(&self, what: &str, n: usize) -> u64 {
        what.bytes().chain([self.page as u8, n as u8, (n >> 8) as u8]).fold(0xCBF2_9CE4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3))
    }

    /// Moves a remembered value towards where it should be. New things start there right away.
    fn glide(&mut self, key: u64, to: f32, speed: f32) -> f32 {
        let v = self.anim.entry(key).or_insert(to);
        *v = ease(*v, to, self.dt, speed);
        if *v != to { self.moving = true; }
        *v
    }

    fn lit(&mut self, what: &str, n: usize, on: bool) -> f32 {
        let key = self.key(what, n);
        self.glide(key, on as u8 as f32, 22.0)
    }

    // ---- cards and rows --------------------------------------------------------------

    /// Settings that belong together sit in one card. It grows and shrinks smoothly when rows come and go.
    fn begin(&mut self, title: &str) {
        let k = self.k;
        if !title.is_empty() {
            self.text(title, &self.f.head, self.x + 2.0 * k, self.y, self.w, 20.0 * k, MUTED);
            self.y += 28.0 * k;
        }
        self.cards += 1;
        let key = self.key("card", self.cards);
        let shown = self.anim.get(&key).copied();
        let h = shown.unwrap_or(0.0);
        if h > 0.0 {
            self.fill(self.x, self.y, self.w, h, 12.0 * k, CARD);
            self.edge(self.x, self.y, self.w, h, 12.0 * k, LINE, k);
        }
        unsafe { self.rt.PushAxisAlignedClip(&rc(self.x, self.y, self.w, h), D2D1_ANTIALIAS_MODE_ALIASED); }
        self.card = Some(Card { key, y: self.y, shown });
        self.rows = 0;
        self.x += PAD * k;
        self.w -= 2.0 * PAD * k;
        self.y += 5.0 * k;
    }

    fn end(&mut self) {
        let k = self.k;
        unsafe { self.rt.PopAxisAlignedClip(); }
        let Some(c) = self.card.take() else { return };
        let real = self.y + 5.0 * k - c.y;
        if c.shown.is_none() { self.moving = true; }
        let h = self.glide(c.key, real, 20.0);
        self.x -= PAD * k;
        self.w += 2.0 * PAD * k;
        self.y = c.y + h + 22.0 * k;
    }

    /// Room for one row, with a thin line above it unless it's the first. Returns where it starts.
    fn row(&mut self, h: f32) -> f32 {
        let y = self.y;
        if self.rows > 0 { self.rect(self.x, y, self.w, self.k.round().max(1.0), LINE); }
        self.rows += 1;
        self.y += h * self.k;
        y
    }

    fn label(&self, t: &str, y: f32, h: f32) { self.text(t, &self.f.body, self.x, y + (h - 20.0) / 2.0 * self.k, LABEL * self.k, 22.0 * self.k, INK); }

    fn para(&mut self, t: &str) {
        let k = self.k;
        let h = self.f.measure(t, &self.f.body, self.w).1;
        self.text(t, &self.f.body, self.x, self.y + 7.0 * k, self.w, h + 4.0 * k, MUTED);
        self.y += h + 14.0 * k;
    }

    fn note(&mut self, t: &str, c: Color) {
        let k = self.k;
        let h = self.f.measure(t, &self.f.small, self.w).1;
        self.text(t, &self.f.small, self.x, self.y + 2.0 * k, self.w, h + 4.0 * k, c);
        self.y += h + 12.0 * k;
    }

    // ---- controls -------------------------------------------------------------------

    fn toggle(&mut self, title: &str, hint: &str, v: &mut bool) {
        let k = self.k;
        let y = self.row(58.0);
        let h = 58.0 * k;
        self.text(title, &self.f.body, self.x, y + 10.0 * k, self.w - 70.0 * k, 22.0 * k, INK);
        self.text(hint, &self.f.small, self.x, y + 30.0 * k, self.w - 70.0 * k, 18.0 * k, MUTED);
        if self.clicked(self.x, y, self.w, h) {
            *v = !*v;
            self.changed = true;
        }
        let hot = self.over(self.x, y, self.w, h);
        let (on, hot) = (self.lit(title, 0, *v), self.lit(title, 1, hot));
        let (tw, th) = (42.0 * k, 24.0 * k);
        let (tx, ty) = (self.x + self.w - tw, y + (h - th) / 2.0);
        self.shade(tx, ty, tw, th, th / 2.0, mix(mix(RAISED, HOVER, hot), ACCENT_HI, on), mix(mix(RAISED, HOVER, hot), ACCENT, on));
        self.edge(tx, ty, tw, th, th / 2.0, EDGE, k);
        let r = (8.0 + 0.7 * hot) * k;
        self.dot(tx + th / 2.0 + (tw - th) * on, ty + th / 2.0 + 0.8 * k, r, [0.0, 0.0, 0.0, 0.22]);
        self.dot(tx + th / 2.0 + (tw - th) * on, ty + th / 2.0, r, mix(MUTED, [1.0; 4], on));
    }

    fn slider(&mut self, title: &str, v: &mut f64, lo: f64, hi: f64, show: fn(f64) -> String) {
        let k = self.k;
        let id = self.id();
        let y = self.row(44.0);
        let h = 44.0 * k;
        self.label(title, y, 44.0);
        let (tx, tw) = (self.x + LABEL * k + 8.0 * k, self.w - (LABEL + 90.0) * k);
        if self.clicked(tx - 8.0 * k, y, tw + 16.0 * k, h) { *self.active = Some(id); }
        let held = *self.active == Some(id) && self.input.down;
        if held {
            let next = slide_value((self.input.x - tx) / tw, lo, hi);
            if (next - *v).abs() > 1e-6 {
                *v = next;
                self.changed = true;
            }
        }
        let hot = held || self.over(tx - 8.0 * k, y, tw + 16.0 * k, h);
        let hot = self.lit(title, 2, hot);
        // Straight to the pointer while dragging, and gliding there after a preset or reset.
        let to = slide_pos(*v, lo, hi);
        let key = self.key(title, 3);
        if held { self.anim.insert(key, to); }
        let t = self.glide(key, to, 16.0);
        let (mid, thick) = (y + h / 2.0, 4.0 * k);
        self.fill(tx, mid - thick / 2.0, tw, thick, thick / 2.0, RAISED);
        if tw * t > 1.0 {
            if let Ok(b) = self.blend((tx, 0.0), (tx + tw * t, 0.0), &[(0.0, ACCENT), (1.0, ACCENT_HI)]) {
                unsafe { self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rc(tx, mid - thick / 2.0, tw * t, thick), radiusX: thick / 2.0, radiusY: thick / 2.0 }, &b); }
            }
        }
        let kx = tx + tw * t;
        if hot > 0.0 { self.dot(kx, mid, (9.0 + 6.0 * hot) * k, alpha(ACCENT_HI, 0.20 * hot)); }
        self.dot(kx, mid + 1.0 * k, 8.6 * k, [0.0, 0.0, 0.0, 0.28]);
        self.dot(kx, mid, 8.0 * k, [1.0; 4]);
        self.dot(kx, mid, (3.2 + 0.9 * hot) * k, ACCENT);
        self.text(&show(*v), &self.f.center, self.x + self.w - 64.0 * k, y, 64.0 * k, h, MUTED);
    }

    /// A slider whose number can be clicked and typed. Past the normal range it asks first.
    fn number(&mut self, title: &str, v: &mut f64, range: (f64, f64), hard: (f64, f64), per: f64) {
        let show: fn(f64) -> String = if per == 100.0 { percent } else { whole };
        let id = self.next + 1;
        if let Some((who, value)) = self.nums.apply {
            if who == id {
                *v = value;
                self.nums.apply = None;
                self.changed = true;
            }
        }
        let y = self.y;
        let typing_here = self.nums.typing.as_ref().is_some_and(|t| t.0 == id);
        let k = self.k;
        let (bx, by, bw, bh) = (self.x + self.w - 64.0 * k, y + 8.0 * k, 64.0 * k, 28.0 * k);
        // The slider is drawn first with its own label covered by the number box.
        self.slider(title, v, range.0, range.1, show);
        let hot = self.over(bx, by, bw, bh);
        let hot = self.lit(title, 4, hot || typing_here);
        self.fill(bx, by, bw, bh, 7.0 * k, if typing_here { BASE } else { mix(RAISED, HOVER, hot) });
        self.edge(bx, by, bw, bh, 7.0 * k, if typing_here { ACCENT } else { EDGE }, if typing_here { 1.5 } else { 1.0 } * k);
        let on_box = self.clicked(bx, by, bw, bh);
        let mut commit = false;
        if typing_here {
            let input = self.input;
            if input.pressed && !on_box { commit = true; }
            for &c in &input.chars {
                let Some((_, text)) = self.nums.typing.as_mut() else { break };
                match c {
                    '\u{8}' => { text.pop(); }
                    '\r' => commit = true,
                    '\u{1b}' => { self.nums.typing = None; commit = false; break; }
                    c if (c.is_ascii_digit() || c == '.' || c == '-' || c == '%') && text.len() < 9 => text.push(c),
                    _ => {}
                }
            }
        } else if on_box {
            self.nums.typing = Some((id, plain(*v * per)));
        }
        if commit {
            if let Some((_, text)) = self.nums.typing.take() {
                if let Some(value) = parse_number(&text, per) {
                    let value = value.clamp(hard.0, hard.1);
                    if value >= range.0 - 1e-9 && value <= range.1 + 1e-9 {
                        *v = value;
                        self.changed = true;
                    } else {
                        self.nums.ask = Some(Ask {
                            id, value, head: "Outside the normal range", yes: "Use it anyway",
                            text: format!("{title} will be set to {}. The normal range is {} to {}.", show(value), show(range.0), show(range.1)),
                            note: "Buddies may fly off, jitter or act strangely. You can always use Reset.",
                        });
                    }
                }
            }
        }
        let label = match self.nums.typing.as_ref() {
            Some((who, text)) if *who == id => format!("{text}|"),
            _ => compact(show(*v)),
        };
        self.text(&label, &self.f.center, bx, by, bw, bh, INK);
    }

    /// The "are you sure?" card, on top of everything.
    fn confirm_box(&mut self, live: bool) {
        let Some(ask) = self.nums.ask.take() else { return };
        let k = self.k;
        self.blocked = false;
        self.top = 0.0;
        self.fill(0.0, 0.0, WIDTH * k, HEIGHT * k, 0.0, [0.0, 0.0, 0.0, 0.64]);
        let (tall, low) = (self.f.measure(&ask.text, &self.f.body, 392.0 * k).1, self.f.measure(ask.note, &self.f.small, 392.0 * k).1);
        let (w, h) = (440.0 * k, 150.0 * k + tall + low);
        let (x, y) = ((WIDTH * k - w) / 2.0, (HEIGHT * k - h) / 2.0);
        for i in (1..=10).rev() { let s = i as f32 * 3.0 * k; self.fill(x - s, y - s + 6.0 * k, w + 2.0 * s, h + 2.0 * s, 14.0 * k + s, [0.0, 0.0, 0.0, 0.035]); }
        self.shade(x, y, w, h, 14.0 * k, CARD, PANEL);
        self.edge(x, y, w, h, 14.0 * k, EDGE, k);
        self.text(ask.head, &self.f.title, x + 24.0 * k, y + 18.0 * k, w - 48.0 * k, 36.0 * k, INK);
        self.text(&ask.text, &self.f.body, x + 24.0 * k, y + 62.0 * k, w - 48.0 * k, tall + 4.0 * k, INK);
        self.text(ask.note, &self.f.small, x + 24.0 * k, y + 70.0 * k + tall, w - 48.0 * k, low + 4.0 * k, MUTED);
        let bw = (w - 58.0 * k) / 2.0;
        let cancel = self.button(x + 24.0 * k, y + h - 58.0 * k, bw, "Cancel", false);
        let accept = self.button(x + 34.0 * k + bw, y + h - 58.0 * k, bw, ask.yes, true);
        let keys = if live { self.input.chars.as_slice() } else { &[] };
        if accept || keys.contains(&'\r') {
            self.nums.apply = Some((ask.id, ask.value));
        } else if !cancel && !keys.contains(&'\u{1b}') {
            self.nums.ask = Some(ask);
        }
    }

    fn choice(&mut self, title: &str, options: &[&str], v: &mut u8) {
        let k = self.k;
        let y = self.row(52.0);
        self.label(title, y, 52.0);
        let (bx, by, bw, bh) = (self.x + LABEL * k, y + 9.0 * k, self.w - LABEL * k, 34.0 * k);
        let cell = (bw - 6.0 * k) / options.len() as f32;
        self.fill(bx, by, bw, bh, 9.0 * k, BASE);
        self.edge(bx, by, bw, bh, 9.0 * k, LINE, k);
        for i in 0..options.len() {
            if self.clicked(bx + 3.0 * k + cell * i as f32, by, cell, bh) && *v != i as u8 {
                *v = i as u8;
                self.changed = true;
            }
        }
        // One marker that slides to the choice. Nothing is marked while an imported picture is in use.
        let any = (*v as usize) < options.len();
        let key = self.key(title, 5);
        if any {
            let at = self.glide(key, *v as f32, 20.0);
            let px = bx + 3.0 * k + cell * at;
            self.shade(px, by + 3.0 * k, cell, bh - 6.0 * k, 7.0 * k, HOVER, RAISED);
            self.edge(px, by + 3.0 * k, cell, bh - 6.0 * k, 7.0 * k, EDGE, k);
            self.fill(px + cell / 2.0 - 7.0 * k, by + bh - 5.5 * k, 14.0 * k, 2.0 * k, k, ACCENT);
        } else {
            self.anim.remove(&key);
        }
        for (i, o) in options.iter().enumerate() {
            let cx = bx + 3.0 * k + cell * i as f32;
            let hot = self.over(cx, by, cell, bh) || *v == i as u8;
            let hot = self.lit(title, 6 + i, hot);
            self.text(o, &self.f.center, cx, by, cell, bh, mix(MUTED, INK, hot));
        }
    }

    fn color(&mut self, title: &str, v: &mut u32) {
        let k = self.k;
        let y = self.row(84.0);
        self.label(title, y, 48.0);
        // The colour you're making, big enough to judge, with its code.
        let chip = 66.0 * k;
        let (cx, cw) = (self.x + self.w - chip, self.w - LABEL * k - chip - 14.0 * k);
        self.fill(cx, y + 11.0 * k, chip, 40.0 * k, 9.0 * k, rgb(*v));
        self.edge(cx, y + 11.0 * k, chip, 40.0 * k, 9.0 * k, [1.0, 1.0, 1.0, 0.28], 1.2 * k);
        self.text(&format!("#{:06X}", *v), &self.f.note, cx - 8.0 * k, y + 54.0 * k, chip + 16.0 * k, 18.0 * k, MUTED);
        let bx = self.x + LABEL * k;
        let cell = cw / SWATCHES.len() as f32;
        for (i, &c) in SWATCHES.iter().enumerate() {
            let (sx, sy) = (bx + cell * (i as f32 + 0.5), y + 25.0 * k);
            if self.clicked(sx - cell / 2.0, y + 10.0 * k, cell, 30.0 * k) && *v != c {
                *v = c;
                self.changed = true;
            }
            let hot = self.over(sx - cell / 2.0, y + 10.0 * k, cell, 30.0 * k);
            let r = (9.0 + 1.6 * self.lit(title, 20 + i, hot || *v == c)) * k;
            self.dot(sx, sy, r, rgb(c));
            if *v == c {
                self.dot(sx, sy, r - 2.0 * k, CARD);
                self.dot(sx, sy, r - 3.6 * k, rgb(c));
            } else {
                self.edge(sx - r, sy - r, 2.0 * r, 2.0 * r, r, EDGE, k);
            }
        }
        // Any colour at all: one small bar each for red, green and blue.
        let bar = (cw - 40.0 * k) / 3.0;
        for (n, (shift, tint)) in [(16u32, 0xFF5C5Cu32), (8, 0x4DD577), (0, 0x5C8DFF)].into_iter().enumerate() {
            let id = self.id();
            let bx2 = bx + 8.0 * k + (bar + 12.0 * k) * n as f32;
            let (by, bh) = (y + 48.0 * k, 26.0 * k);
            if self.clicked(bx2 - 6.0 * k, by, bar + 12.0 * k, bh) { *self.active = Some(id); }
            if *self.active == Some(id) && self.input.down {
                let value = (((self.input.x - bx2) / bar).clamp(0.0, 1.0) * 255.0).round() as u32;
                let next = with_channel(*v, shift, value);
                if next != *v {
                    *v = next;
                    self.changed = true;
                }
            }
            let part = ((*v >> shift) & 255) as f32 / 255.0;
            let mid = by + bh / 2.0;
            self.fill(bx2, mid - 2.0 * k, bar, 4.0 * k, 2.0 * k, RAISED);
            self.fill(bx2, mid - 2.0 * k, bar * part, 4.0 * k, 2.0 * k, rgb(tint));
            self.dot(bx2 + bar * part, mid, 6.0 * k, [1.0; 4]);
        }
    }

    /// Your imported pictures: a + tile, then one tile each. Returns true if the choice changed.
    fn gallery(&mut self, title: &str, slot: Slot, items: &[Arc<Wear>], picked: &mut String, out: &mut Out) -> bool {
        let k = self.k;
        let (tile, gap) = (48.0 * k, 7.0 * k);
        let (bx, bw) = (self.x + LABEL * k, self.w - LABEL * k);
        let per = ((bw + gap) / (tile + gap)).floor().max(1.0) as usize;
        let lines = (items.len() + 1).div_ceil(per) as f32;
        let y = self.row((lines * (tile + gap) - gap) / k + 18.0);
        let y0 = y + 9.0 * k;
        self.label(title, y0, 48.0);
        let spot = |n: usize| (bx + (n % per) as f32 * (tile + gap), y0 + (n / per) as f32 * (tile + gap));
        let (ax, ay) = spot(0);
        let hot = self.over(ax, ay, tile, tile);
        let hot = self.lit(title, 0, hot);
        self.fill(ax, ay, tile, tile, 10.0 * k, mix(BASE, RAISED, hot));
        self.edge(ax, ay, tile, tile, 10.0 * k, mix(EDGE, ACCENT, 0.35 + 0.65 * hot), k);
        self.text(icon::ADD, &self.f.icon, ax, ay - 6.0 * k, tile, tile, INK);
        self.text("Import", &self.f.tiny, ax, ay + 15.0 * k, tile, tile - 15.0 * k, MUTED);
        if self.clicked(ax, ay, tile, tile) { out.import = Some(slot); }
        let mut changed = false;
        for (i, item) in items.iter().enumerate() {
            let (x, y) = spot(i + 1);
            let on = *picked == item.name;
            let hot = self.over(x, y, tile, tile);
            let hot = self.lit(title, i + 1, hot);
            self.fill(x, y, tile, tile, 10.0 * k, mix(BASE, RAISED, hot));
            if let Some(b) = self.art.get(&art_key(slot, &item.name)) {
                let fit = (tile - 12.0 * k) / item.w.max(item.h) as f32;
                let (dw, dh) = (item.w as f32 * fit, item.h as f32 * fit);
                unsafe { self.rt.DrawBitmap(b, Some(&rc(x + (tile - dw) / 2.0, y + (tile - dh) / 2.0, dw, dh)), self.fade.get(), D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None); }
            }
            self.edge(x, y, tile, tile, 10.0 * k, if on { ACCENT_HI } else { EDGE }, if on { 2.0 } else { 1.0 } * k);
            if on {
                let (dx, dy, dr) = (x + tile - 8.0 * k, y + 8.0 * k, 8.0 * k);
                self.dot(dx, dy, dr, BAD);
                self.text(icon::CROSS, &self.f.icon_small, dx - dr, dy - dr, dr * 2.0, dr * 2.0, [1.0; 4]);
                if self.clicked(dx - dr, dy - dr, dr * 2.0, dr * 2.0) {
                    out.delete = Some((slot, item.name.clone()));
                    continue;
                }
            }
            if self.clicked(x, y, tile, tile) && !on {
                picked.clone_from(&item.name);
                changed = true;
                self.changed = true;
            }
        }
        changed
    }

    /// A one-line text box with a clear button. Returns true when Enter is pressed in it.
    #[allow(clippy::too_many_arguments)]
    fn field(&mut self, x: f32, y: f32, w: f32, value: &mut String, hint: &str, me: Field, focus: &mut Option<Field>, t: f64) -> bool {
        let k = self.k;
        let h = 34.0 * k;
        let (cross_x, cross) = (x + w - 29.0 * k, 24.0 * k);
        if !value.is_empty() && self.clicked(cross_x, y + 5.0 * k, cross, cross) {
            value.clear();
            self.changed = true;
        } else if self.clicked(x, y, w, h) {
            *focus = Some(me);
        }
        let mut entered = false;
        let most = match me { Field::Name(_) => MAX_NAME, Field::Style | Field::Site => MAX_STYLE, _ => MAX_LINE };
        if *focus == Some(me) {
            let input = self.input;
            for &c in &input.chars {
                match c {
                    '\u{8}' => { if value.pop().is_some() { self.changed = true; } }
                    '\r' => entered = true,
                    '\u{1b}' => *focus = None,
                    c if !c.is_control() && value.chars().count() < most => { value.push(c); self.changed = true; }
                    _ => {}
                }
            }
        }
        let on = *focus == Some(me);
        let hot = self.over(x, y, w, h);
        self.fill(x, y, w, h, 8.0 * k, if hot || on { mix(BASE, PANEL, 0.4) } else { BASE });
        if on {
            self.edge(x - 2.0 * k, y - 2.0 * k, w + 4.0 * k, h + 4.0 * k, 10.0 * k, alpha(ACCENT, 0.25), 2.0 * k);
            self.edge(x, y, w, h, 8.0 * k, ACCENT, 1.4 * k);
        } else {
            self.edge(x, y, w, h, 8.0 * k, if hot { EDGE } else { LINE }, k);
        }
        let room = w - 48.0 * k;
        if value.is_empty() && !on {
            self.text(hint, &self.f.body, x + 12.0 * k, y + 7.0 * k, room, 22.0 * k, FAINT);
        } else {
            // The end of a long line stays in view, because that's where the typing happens.
            let all: Vec<char> = value.chars().collect();
            let from = |n: usize| all[n..].iter().collect::<String>();
            let (mut lo, mut hi) = (0, all.len());
            while lo < hi {
                let mid = (lo + hi) / 2;
                if self.f.measure(&from(mid), &self.f.body, 1e5).0 <= room { hi = mid; } else { lo = mid + 1; }
            }
            let shown = from(lo);
            self.text(&shown, &self.f.body, x + 12.0 * k, y + 7.0 * k, room + 8.0 * k, 22.0 * k, INK);
            if on && (t * 2.0) as i64 % 2 == 0 {
                let at = self.f.measure(&shown, &self.f.body, 1e5).0;
                self.rect(x + 12.0 * k + at + k, y + 9.0 * k, (1.4 * k).round().max(1.0), 17.0 * k, ACCENT_HI);
            }
        }
        if !value.is_empty() {
            if self.over(cross_x, y + 5.0 * k, cross, cross) { self.fill(cross_x, y + 5.0 * k, cross, cross, 6.0 * k, EDGE); }
            self.text(icon::CROSS, &self.f.icon_small, cross_x, y + 5.0 * k, cross, cross, MUTED);
        }
        entered
    }

    fn button(&mut self, x: f32, y: f32, w: f32, t: &str, primary: bool) -> bool {
        let k = self.k;
        let h = 36.0 * k;
        let over = self.over(x, y, w, h);
        let held = over && self.input.down;
        let hot = self.lit(t, 40, over);
        if primary {
            self.accent(x, y, w, h, 9.0 * k, hot);
        } else {
            self.shade(x, y, w, h, 9.0 * k, mix(RAISED, HOVER, hot), mix(mix(RAISED, CARD, 0.35), HOVER, hot * 0.8));
            self.edge(x, y, w, h, 9.0 * k, EDGE, k);
        }
        if held { self.fill(x, y, w, h, 9.0 * k, [0.0, 0.0, 0.0, 0.18]); }
        self.text(t, &self.f.center, x, y, w, h, if primary { [1.0; 4] } else { INK });
        self.clicked(x, y, w, h)
    }

    /// In place of a button that was just pressed, while what it does takes a moment.
    fn busy(&mut self, t: &str, time: f32) {
        let k = self.k;
        let (y, h) = (self.row(54.0) + 9.0 * k, 36.0 * k);
        self.fill(self.x, y, self.w, h, 9.0 * k, mix(CARD, RAISED, 0.5));
        self.edge(self.x, y, self.w, h, 9.0 * k, EDGE, k);
        self.text(t, &self.f.center, self.x, y, self.w, h, MUTED);
        let wide = self.f.measure(t, &self.f.center, 1e5).0;
        self.spinner(self.x + (self.w - wide) / 2.0 - 19.0 * k, y + h / 2.0, 7.0 * k, time, ACCENT_HI);
        self.moving = true;
    }

    fn buttons(&mut self, labels: &[&str], primary: bool) -> Option<usize> {
        let k = self.k;
        let cell = (self.w - 8.0 * k * (labels.len() as f32 - 1.0)) / labels.len() as f32;
        let y = self.row(54.0) + 9.0 * k;
        let mut hit = None;
        for (i, l) in labels.iter().enumerate() {
            if self.button(self.x + (cell + 8.0 * k) * i as f32, y, cell, l, primary && i == 0) { hit = Some(i); }
        }
        hit
    }

    /// One key on a keyboard. Returns how wide it is.
    fn keycap(&self, x: f32, y: f32, t: &str) -> f32 {
        let k = self.k;
        let w = (self.f.measure(t, &self.f.center, 1e5).0 + 16.0 * k).max(28.0 * k);
        self.fill(x, y + 2.0 * k, w, 26.0 * k, 6.0 * k, BASE);
        self.shade(x, y, w, 26.0 * k, 6.0 * k, HOVER, RAISED);
        self.edge(x, y, w, 26.0 * k, 6.0 * k, EDGE, k);
        self.text(t, &self.f.center, x, y, w, 25.0 * k, INK);
        w
    }
}

#[derive(Default)]
pub struct Out {
    pub changed: bool, pub close: bool, pub try_menu: bool, pub add: usize, pub remove_all: bool, pub test_voice: bool, pub quit: bool, pub talk: bool, pub paste_key: bool, pub remove_key: bool, pub download: bool, pub stop_download: bool, pub wake: bool, pub open_code: bool, pub open: Option<&'static str>,
    pub import: Option<Slot>, pub delete: Option<(Slot, String)>,
}

fn art_key(slot: Slot, name: &str) -> String { format!("{slot:?}/{name}") }

pub struct Studio {
    hwnd: HWND,
    factory: ID2D1Factory,
    target: Option<(ID2D1HwndRenderTarget, ID2D1SolidColorBrush)>,
    art: HashMap<String, ID2D1Bitmap>,
    fonts: Fonts,
    k: f32,
    page: usize,
    scroll: [f32; PAGES.len()],
    aim: f32,                    // where the wheel is taking the scroll
    extent: f32,
    active: Option<u32>,
    grabbed: f32,                // where on the scroll bar it was grabbed
    focus: Option<Field>,
    all_models: bool,            // the whole list of models, not just the first few
    numbers: Numbers,
    draft: String,
    on_top: bool,
    began: Instant,
    last: Instant,
    turned: Instant,             // when this page was opened
    anim: HashMap<u64, f32>,
    warn: Option<Instant>,
    again: bool,
    moving: bool,
    count: usize,
    reveal: Option<u32>,         // scroll to this buddy's name
    ai_seen: u32,
}

/// Kept for the next time Studio opens: starting the drawing from scratch each time leaves something behind in some graphics drivers.
fn factory() -> Result<ID2D1Factory> {
    // Never let go of. That would happen when the program has all but ended, and Windows calls that a crash.
    thread_local! { static KEPT: RefCell<Option<ManuallyDrop<ID2D1Factory>>> = const { RefCell::new(None) }; }
    if let Some(f) = KEPT.with(|k| k.borrow().clone()) { return Ok(ManuallyDrop::into_inner(f)); }
    let f: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }?;
    KEPT.with(|k| *k.borrow_mut() = Some(ManuallyDrop::new(f.clone())));
    Ok(f)
}

impl Studio {
    pub fn new(ui: f64, page: usize) -> Result<Self> {
        let k = ui as f32;
        ZOOM.with(|z| z.set(k));
        unsafe {
            let module = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(studio_proc), hInstance: module.into(), lpszClassName: w!("DesklingStudio"),
                                        hIcon: LoadIconW(module, PCWSTR(1 as *const u16)).unwrap_or_default(), hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
            // In the middle of the monitor you're using.
            let c = win::cursor();
            let a = win::work_area_at(c.0, c.1);
            let (w, h) = ((WIDTH * k) as i32, (HEIGHT * k) as i32);
            let (x, y) = ((a.0 + a.2 - w) / 2, ((a.1 + a.3 - h) / 2).max(a.1));
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("DesklingStudio"), w!("Deskling Studio"), WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, x, y, w, h, None, None, module, None)?;
            // The colours and corners are Windows 11 only. Windows 10 ignores them.
            let set = |what, value: u32| { let _ = DwmSetWindowAttribute(hwnd, what, &value as *const u32 as *const c_void, 4); };
            set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
            set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0 as u32);
            set(DWMWA_BORDER_COLOR, 0x0036_2E2E);
            let _ = SetWindowPos(hwnd, HWND::default(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let factory = factory()?;
            let fonts = Fonts::new(k)?;
            INPUT.with(|i| *i.borrow_mut() = Input { x: -1.0, y: -1.0, dirty: true, ..Input::default() });
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let now = Instant::now();
            Ok(Studio { hwnd, factory, target: None, art: HashMap::new(), fonts, k, page: page.min(PAGES.len() - 1), scroll: [0.0; PAGES.len()], aim: 0.0, extent: 0.0, active: None, grabbed: 0.0,
                        focus: None, all_models: false, numbers: Numbers::default(), draft: String::new(), on_top: false, began: now, last: now, turned: now, anim: HashMap::new(), warn: None, again: false, moving: false, count: 0, reveal: None, ai_seen: 0 })
        }
    }

    fn turn_to(&mut self, page: usize) {
        self.again = true;
        if page == self.page { return; }
        self.page = page;
        self.aim = self.scroll[page];
        self.turned = Instant::now();
        self.focus = None;
        self.active = None;
        self.numbers = Numbers::default();
    }

    pub fn show(&mut self, page: usize) {
        self.turn_to(page.min(PAGES.len() - 1));
        unsafe {
            if IsIconic(self.hwnd).as_bool() { let _ = ShowWindow(self.hwnd, SW_RESTORE); }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// Ready to type this buddy's name, straight from the right-click menu.
    pub fn edit_name(&mut self, id: u32) {
        self.focus = Some(Field::Name(id));
        self.reveal = Some(id);
        self.again = true;
    }

    pub fn hwnd(&self) -> HWND { self.hwnd }
    pub fn page(&self) -> usize { self.page }
    /// Someone is still typing the address of their own service.
    pub fn typing_address(&self) -> bool { self.focus == Some(Field::Site) }
    pub fn is_on_top(&self) -> bool { self.on_top }
    pub fn focused(&self) -> bool { unsafe { GetForegroundWindow() == self.hwnd } }

    /// Is this screen point on the open Studio window?
    pub fn covers(&self, x: i32, y: i32) -> bool {
        let mut r = RECT::default();
        unsafe {
            !IsIconic(self.hwnd).as_bool() && GetWindowRect(self.hwnd, &mut r).is_ok() && x >= r.left && x < r.right && y >= r.top && y < r.bottom
                && (self.on_top || !win::covered_at(self.hwnd, x, y))
        }
    }

    pub fn keep_on_top(&mut self, on: bool) {
        if on == self.on_top { return; }
        self.on_top = on;
        unsafe {
            // Stepping back goes right under the app you switched to, instead of staying over it.
            let front = GetForegroundWindow();
            let normal_app = !front.0.is_null() && front != self.hwnd && (GetWindowLongW(front, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) == 0;
            let place = if on { HWND_TOPMOST } else if normal_app { front } else { HWND_NOTOPMOST };
            let _ = SetWindowPos(self.hwnd, place, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Back above the buddies, in case something else climbed over it.
    pub fn raise(&self) {
        if !self.on_top { return; }
        unsafe { let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); }
    }

    fn make_target(&mut self) -> Result<()> {
        if self.target.is_some() { return Ok(()); }
        unsafe {
            let mut c = RECT::default();
            GetClientRect(self.hwnd, &mut c)?;
            let size = D2D_SIZE_U { width: (c.right - c.left).max(1) as u32, height: (c.bottom - c.top).max(1) as u32 };
            // IMMEDIATELY: waiting for vsync here would stall the buddies' main loop.
            let rt = self.factory.CreateHwndRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES::default(),
                &D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd: self.hwnd, pixelSize: size, presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY })?;
            rt.SetDpi(96.0, 96.0);
            let brush = rt.CreateSolidColorBrush(&d2c(INK), None)?;
            self.target = Some((rt, brush));
        }
        Ok(())
    }

    /// Hats and glasses the user imported, as pictures this window can draw.
    fn load_art(&mut self, rt: &ID2D1HwndRenderTarget, closet: &Wardrobe) {
        self.art.retain(|key, _| [Slot::Hat, Slot::Glasses].iter().any(|&slot| closet.list(slot).iter().any(|w| art_key(slot, &w.name) == *key)));
        for slot in [Slot::Hat, Slot::Glasses] {
            for w in closet.list(slot) {
                let key = art_key(slot, &w.name);
                if self.art.contains_key(&key) { continue; }
                let props = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0, dpiY: 96.0,
                };
                if let Ok(b) = unsafe { rt.CreateBitmap(D2D_SIZE_U { width: w.w, height: w.h }, Some(w.bgra.as_ptr() as *const c_void), w.w * 4, &props) } {
                    self.art.insert(key, b);
                }
            }
        }
    }

    /// Called every loop. It only draws when something happened, so an idle Studio is nearly free.
    pub fn frame(&mut self, s: &mut Settings, closet: &Wardrobe, crew: &mut [Brain], brain: &Ai, monitors: &[Monitor]) -> Out {
        let mut out = Out::default();
        let count = crew.len();
        let input = INPUT.with(|i| {
            let mut i = i.borrow_mut();
            let snap = Input { x: i.x, y: i.y, press_x: i.press_x, press_y: i.press_y, down: i.down, pressed: i.pressed, released: i.released, wheel: i.wheel,
                               chars: std::mem::take(&mut i.chars), close: i.close, dirty: i.dirty };
            i.pressed = false;
            i.released = false;
            i.wheel = 0.0;
            i.dirty = false;
            snap
        });
        if input.close {
            out.close = true;
            return out;
        }
        // The little scenes only play while you're looking at this window.
        let animate = self.last.elapsed() >= TICK && (self.focused() || self.focus.is_some() || self.numbers.typing.is_some());
        if closet.hats.len() + closet.glasses.len() != self.art.len() { self.again = true; }
        if count != self.count {
            self.count = count;
            self.again = true;
        }
        if brain.version != self.ai_seen {
            self.ai_seen = brain.version;
            self.again = true;
        }
        if !input.dirty && !animate && !self.again && !self.moving { return out; }
        if unsafe { IsIconic(self.hwnd).as_bool() } { return out; }
        self.again = false;
        // The first step after a rest is a normal one, not the whole time it was still.
        let dt = if self.moving { self.last.elapsed().as_secs_f32().min(0.05) } else { 1.0 / 60.0 };
        self.last = Instant::now();
        if self.make_target().is_err() { return out; }
        let Some((rt, brush)) = self.target.clone() else { return out };
        self.load_art(&rt, closet);
        let k = self.k;
        let (view, room) = ((HEIGHT - RIM - HEAD) * k, |extent: f32| (extent - (HEIGHT - RIM - HEAD) * k).max(0.0));
        if input.wheel != 0.0 { self.aim = (self.aim - input.wheel * 76.0 * k).clamp(0.0, room(self.extent)); }
        if input.pressed && input.press_x < SIDE * k { self.focus = None; }
        let track = (WIDTH - RIM - 9.0) * k;
        let thumb = (view / self.extent.max(view) * (view - 12.0 * k)).max(36.0 * k);
        let travel = (view - 12.0 * k - thumb).max(1.0);
        if room(self.extent) > 0.0 && self.numbers.ask.is_none() && input.pressed && input.press_x >= track - 6.0 * k && input.press_x < (WIDTH - RIM) * k && input.press_y >= HEAD * k {
            self.active = Some(SCROLLBAR);
            let at = input.press_y - (HEAD + 6.0) * k - self.scroll[self.page] / room(self.extent) * travel;
            self.grabbed = if (0.0..=thumb).contains(&at) { at } else { thumb / 2.0 };
        }
        if self.active == Some(SCROLLBAR) && input.down {
            self.aim = ((input.y - (HEAD + 6.0) * k - self.grabbed) / travel * room(self.extent)).clamp(0.0, room(self.extent));
            self.scroll[self.page] = self.aim;
        }
        self.scroll[self.page] = ease(self.scroll[self.page], self.aim, dt, 20.0);
        let scroll = self.scroll[self.page].round();
        let modal = self.numbers.ask.is_some();
        let page = self.page;
        // A new page fades in while it settles into place.
        let turn = (self.turned.elapsed().as_secs_f32() / 0.22).min(1.0);
        let settle = 1.0 - (1.0 - turn).powi(3);
        let mut ui = Ui { pen: Pen { rt: &rt, brush: &brush, f: &self.fonts, k, fade: Cell::new(settle) }, art: &self.art, input: &input, active: &mut self.active, nums: &mut self.numbers,
                          anim: &mut self.anim, dt, moving: turn < 1.0 || self.scroll[page] != self.aim, blocked: modal, next: 0, page,
                          x: (SIDE + 28.0) * k, y: (HEAD + 18.0) * k - scroll + ((1.0 - settle) * 12.0 * k).round(), w: (WIDTH - SIDE - RIM - 56.0) * k,
                          top: HEAD * k, bottom: (HEIGHT - RIM) * k, changed: false, card: None, cards: 0, rows: 0 };
        let (px, pw, ph) = (SIDE * k, (WIDTH - SIDE - RIM) * k, (HEIGHT - 2.0 * RIM) * k);
        unsafe {
            rt.BeginDraw();
            rt.SetTransform(&Matrix3x2::identity());
            rt.Clear(Some(&d2c(BASE)));
        }
        ui.fade.set(1.0);
        ui.fill(px, RIM * k, pw, ph, 12.0 * k, PANEL);
        ui.fade.set(settle);
        unsafe { rt.PushAxisAlignedClip(&rc(px + k, HEAD * k, pw - 2.0 * k, view - k), D2D1_ANTIALIAS_MODE_ALIASED); }
        let start = ui.y;
        let t = self.began.elapsed().as_secs_f64();
        let mut found = None;
        match page {
            LOOK => page_look(&mut ui, s, closet, &mut out, t),
            1 => page_personality(&mut ui, s, t),
            WORLD => page_world(&mut ui, s, monitors, crew, &mut self.warn),
            CREW => found = page_crew(&mut ui, s, crew, &mut self.focus, self.reveal, &mut out, t),
            3 => page_menu(&mut ui, s, &mut out),
            4 => page_general(&mut ui, s),
            5 => page_about(&mut ui),
            AI => page_ai(&mut ui, s, brain, &mut self.focus, &mut self.all_models, &mut out, t),
            _ => page_speech(&mut ui, s, &mut self.draft, &mut self.focus, &mut out, t),
        }
        let extent = ui.y - start + 14.0 * k;
        unsafe { rt.PopAxisAlignedClip(); }

        // The title stays put while the page scrolls under it.
        ui.top = 0.0;
        ui.bottom = HEIGHT * k;
        if scroll > 0.0 {
            if let Ok(b) = ui.blend((0.0, HEAD * k), (0.0, (HEAD + 18.0) * k), &[(0.0, PANEL), (1.0, alpha(PANEL, 0.0))]) { unsafe { rt.FillRectangle(&rc(px + k, HEAD * k, pw - 2.0 * k, 18.0 * k), &b); } }
        }
        let (_, title, about) = PAGES[page];
        ui.text(title, &self.fonts.title, px + 28.0 * k, 24.0 * k, 480.0 * k, 38.0 * k, INK);
        ui.text(about, &self.fonts.body, px + 29.0 * k, 63.0 * k, 560.0 * k, 24.0 * k, MUTED);
        if page != LOOK { header_buddy(&ui, s, closet, page, t); }
        ui.fade.set(1.0);
        ui.rect(px + k, (HEAD * k - 1.0).round(), pw - 2.0 * k, k.round().max(1.0), LINE);
        ui.edge(px, RIM * k, pw, ph, 12.0 * k, LINE, k);
        if room(extent) > 0.0 && !modal {
            let hot = *ui.active == Some(SCROLLBAR) || ui.over(track - 6.0 * k, HEAD * k, 16.0 * k, view);
            let hot = ui.lit("scroll", 0, hot);
            let (sw, sy) = ((3.0 + 3.0 * hot) * k, (HEAD + 6.0) * k + scroll / room(extent) * travel);
            ui.fill(track + 4.0 * k - sw, sy.min((HEIGHT - RIM - 6.0) * k - thumb), sw, thumb, sw / 2.0, [1.0, 1.0, 1.0, 0.13 + 0.17 * hot]);
        }
        let go = sidebar(&mut ui, s, crew, &mut out);
        let right = (WIDTH - RIM - 12.0) * k;
        for (i, symbol) in [icon::CLOSE, icon::SHRINK].into_iter().enumerate() {
            let (x, y, w, h) = (right - 38.0 * k * (i as f32 + 1.0), 16.0 * k, 36.0 * k, 30.0 * k);
            let over = ui.over(x, y, w, h);
            let hot = ui.lit("frame", i, over);
            ui.fill(x, y, w, h, 7.0 * k, alpha(if i == 0 { [0.85, 0.2, 0.25, 1.0] } else { HOVER }, hot));
            ui.text(symbol, &self.fonts.icon_small, x, y, w, h, mix(MUTED, [1.0; 4], hot));
            if ui.clicked(x, y, w, h) {
                if i == 0 { out.close = true; } else { unsafe { let _ = ShowWindow(self.hwnd, SW_MINIMIZE); } }
            }
        }
        ui.confirm_box(modal);
        out.changed = ui.changed;
        self.moving = ui.moving;
        self.extent = extent;
        if input.released { self.active = None; }
        if out.changed || input.pressed || input.released || self.numbers.apply.is_some() || modal != self.numbers.ask.is_some() { self.again = true; }
        if self.reveal.take().is_some() {
            if let Some(y) = found { self.aim = (y - start - view / 2.0).max(0.0); }
            self.again = true;
        }
        if turn >= 1.0 { self.aim = self.aim.min(room(extent)); }
        if let Some(p) = go { self.turn_to(p); }
        if unsafe { rt.EndDraw(None, None) }.is_err() {
            self.target = None;
            self.art.clear();   // these belong to the old graphics device
        }   // the graphics device was reset
        out
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        self.art.clear();
        self.target = None;
        unsafe { let _ = DestroyWindow(self.hwnd); }
    }
}

/// Where each page's button is in the sidebar, before display scaling.
fn nav_top(page: usize) -> f32 {
    let mut y = 78.0;
    for (_, pages) in NAV {
        y += 22.0;
        if let Some(i) = pages.iter().position(|p| *p == page) { return y + i as f32 * 38.0; }
        y += pages.len() as f32 * 38.0 + 12.0;
    }
    y
}

/// The logo, the pages, who's out right now, and Quit. Returns the page that was clicked.
fn sidebar(ui: &mut Ui, s: &Settings, crew: &[Brain], out: &mut Out) -> Option<usize> {
    let k = ui.k;
    let (x, w) = (12.0 * k, (SIDE - 24.0) * k);
    ui.light(38.0 * k, 38.0 * k, 54.0 * k, 46.0 * k, alpha(ACCENT, 0.20));
    ui.shade(16.0 * k, 18.0 * k, 44.0 * k, 38.0 * k, 11.0 * k, RAISED, CARD);
    ui.edge(16.0 * k, 18.0 * k, 44.0 * k, 38.0 * k, 11.0 * k, EDGE, k);
    let cell = (2.0 * k).round();
    ui.buddy(0, false, (38.0 * k - 8.0 * cell).round(), (37.0 * k - 5.0 * cell).round(), cell, &Coat::plain(rgb(0xD77757)));
    ui.text("Deskling", &ui.f.head, 72.0 * k, 18.0 * k, 130.0 * k, 22.0 * k, INK);
    ui.text(concat!("Studio ", env!("CARGO_PKG_VERSION")), &ui.f.small, 72.0 * k, 37.0 * k, 130.0 * k, 18.0 * k, FAINT);
    let mut go = None;
    // The marker slides from page to page.
    let here = ui.page;
    ui.page = 0;
    let key = ui.key("marker", 0);
    let y = ui.glide(key, nav_top(here), 20.0) * k;
    ui.fill(x, y, w, 36.0 * k, 9.0 * k, RAISED);
    ui.edge(x, y, w, 36.0 * k, 9.0 * k, LINE, k);
    ui.fill(x, y + 10.0 * k, 3.0 * k, 16.0 * k, 1.5 * k, ACCENT);
    for (group, pages) in NAV {
        let first = nav_top(pages[0]);
        ui.text(group, &ui.f.small, x + 12.0 * k, (first - 21.0) * k, w, 16.0 * k, FAINT);
        for &i in pages {
            let y = nav_top(i) * k;
            let hot = ui.over(x, y, w, 36.0 * k);
            let (hot, on) = (ui.lit("nav", i, hot), ui.lit("page", i, i == here));
            ui.fill(x, y, w, 36.0 * k, 9.0 * k, [1.0, 1.0, 1.0, 0.045 * hot * (1.0 - on)]);
            ui.text(PAGES[i].0, &ui.f.icon, x + 10.0 * k, y, 30.0 * k, 36.0 * k, mix(mix(MUTED, INK, hot), ACCENT_HI, on));
            ui.text(PAGES[i].1, &ui.f.body, x + 48.0 * k, y + 8.0 * k, 130.0 * k, 22.0 * k, mix(MUTED, INK, hot.max(on)));
            if ui.clicked(x, y, w, 36.0 * k) { go = Some(i); }
        }
    }
    // Who's out. It leads to their names.
    let y = (HEIGHT - 116.0) * k;
    let over = ui.over(x, y, w, 52.0 * k);
    let hot = ui.lit("out", 0, over);
    ui.fill(x, y, w, 52.0 * k, 11.0 * k, mix(PANEL, CARD, hot));
    ui.edge(x, y, w, 52.0 * k, 11.0 * k, LINE, k);
    let shown = crew.len().min(2);
    for (i, b) in crew.iter().take(2).enumerate() {
        ui.buddy(0, false, (x + (12.0 + 35.0 * i as f32) * k).round(), y + 17.0 * k, cell, &Coat::plain(coat_of(s, b)));
    }
    let tx = x + if shown == 0 { 14.0 } else { 20.0 + 35.0 * shown as f32 } * k;
    ui.text(&if crew.is_empty() { "Nobody's out".to_string() } else { format!("{} out", crew.len()) }, &ui.f.head, tx, y + 8.0 * k, 110.0 * k, 20.0 * k, INK);
    ui.text(if crew.is_empty() { "Add a buddy" } else { "See your crew" }, &ui.f.small, tx, y + 27.0 * k, 110.0 * k, 18.0 * k, FAINT);
    if ui.clicked(x, y, w, 52.0 * k) { go = Some(CREW); }
    let y = (HEIGHT - 52.0) * k;
    let over = ui.over(x, y, w, 36.0 * k);
    let hot = ui.lit("quit", 0, over);
    ui.fill(x, y, w, 36.0 * k, 9.0 * k, alpha(BAD, 0.16 * hot));
    ui.text(icon::QUIT, &ui.f.icon, x + 10.0 * k, y, 30.0 * k, 36.0 * k, mix(MUTED, BAD, hot));
    ui.text("Quit", &ui.f.body, x + 48.0 * k, y + 8.0 * k, 130.0 * k, 22.0 * k, mix(MUTED, BAD, hot));
    if ui.clicked(x, y, w, 36.0 * k) { out.quit = true; }
    ui.page = here;
    go
}

/// The colour this buddy has on the desktop.
fn coat_of(s: &Settings, b: &Brain) -> Color {
    if s.skin.custom { rgb(s.skin.color) } else { let c = sprites::tint_rgb(&b.tint); [c[0], c[1], c[2], 1.0] }
}

fn coat_for(skin: &Skin) -> Coat {
    let body = rgb(if skin.custom { skin.color } else { 0xD77757 });
    Coat { body, second: if skin.custom { rgb(skin.color2) } else { [body[0] * 0.7, body[1] * 0.7, body[2] * 0.7, 1.0] }, pattern: skin.pattern }
}

/// One buddy in the chosen look: glow, pattern, hat and glasses.
#[allow(clippy::too_many_arguments)]
fn dressed(ui: &Ui, skin: &Skin, hat: Option<&Arc<Wear>>, glasses: Option<&Arc<Wear>>, frame: usize, left: f32, top: f32, u: f32) {
    let coat = coat_for(skin);
    if skin.glow {
        ui.glow(frame, left, top, u, mix(coat.body, [1.0; 4], 0.28), skin.glow_power as f32);
    }
    ui.buddy(frame, false, left, top, u, &coat);
    let wear = |grid: &[&str], ox: f32, oy: f32| {
        for (r, line) in grid.iter().enumerate() {
            for (c, ch) in line.bytes().enumerate() {
                if ch != b'.' { ui.rect(left + (ox + c as f32) * u, top + (oy + r as f32) * u, u, u, rgb(sprites::wear_color(ch))); }
            }
        }
    };
    let head = 2.0 + sprites::head_drop(frame) as f32;
    let picture = |p: &Arc<Wear>, slot: Slot, size: f64, lift: f64| {
        if let Some(b) = ui.art.get(&art_key(slot, &p.name)) {
            let (px, py, pw, ph) = wear::place(slot, p.w, p.h, head, size as f32, lift as f32);
            let mode = if p.w.max(p.h) <= 64 { D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
            unsafe { ui.rt.DrawBitmap(b, Some(&rc(left + px * u, top + py * u, pw * u, ph * u)), ui.fade.get(), mode, None); }
        }
    };
    match hat {
        Some(p) => picture(p, Slot::Hat, skin.hat_size, skin.hat_lift),
        None => {
            let hat = sprites::HAT_ART[skin.hat as usize];
            if !hat.is_empty() { wear(hat, (16 - hat[0].len()) as f32 / 2.0, head - hat.len() as f32); }
        }
    }
    match glasses {
        Some(p) => picture(p, Slot::Glasses, skin.glasses_size, skin.glasses_lift),
        None => {
            let glasses = sprites::GLASSES_ART[skin.glasses as usize];
            if !glasses.is_empty() { wear(glasses, 2.0, head); }
        }
    }
}

/// A buddy standing on the line under the title, acting out what the page is about.
fn header_buddy(ui: &Ui, s: &Settings, closet: &Wardrobe, page: usize, t: f64) {
    let k = ui.k;
    let u = (3.0 * k).round().max(1.0);
    let (mode, sub) = match page {
        1 => (Mode::Act, "dance"),
        WORLD => (Mode::Hop, ""),
        3 => (Mode::Act, "think"),
        4 => (Mode::Sit, ""),
        5 => (Mode::Act, "love"),
        CREW => (Mode::Act, "wave"),
        AI => (Mode::Type, ""),
        _ => (Mode::Idle, ""),
    };
    let lift = match page { WORLD => (t * 3.6).sin().abs() as f32 * 7.0, 1 => (t * 9.0).sin().abs() as f32 * 1.5, _ => 0.0 };
    let frame = if page == WORLD && lift < 1.2 { sprites::IDLE } else { sprites::pose(mode, sub, t, false) };
    let feet = (HEAD * k).round() - 1.0;
    let left = ((WIDTH - RIM - 96.0) * k).round();
    let skin = Skin { glow: false, ..s.skin };
    ui.light(left + 8.0 * u, feet, 74.0 * k, 46.0 * k, alpha(coat_for(&skin).body, 0.16));
    ui.oval(left + 8.0 * u, feet, (5.5 * u) * (1.0 - lift * 0.05), 2.0 * k, [0.0, 0.0, 0.0, 0.35]);
    dressed(ui, &skin, closet.find(Slot::Hat, &s.custom_hat).as_ref(), closet.find(Slot::Glasses, &s.custom_glasses).as_ref(), frame, left, feet - 10.0 * u - (lift * u).round(), u);
    if page == 6 {
        // He says one of your own lines, if there are any.
        let mine: Vec<&String> = s.phrases.iter().filter(|p| !p.trim().is_empty()).collect();
        let line = if mine.is_empty() || s.speech_mode == SPEECH_BUILT_IN { "hi!".to_string() } else { ui.f.short(mine[(t / 4.0) as usize % mine.len()], &ui.f.note, 130.0 * k) };
        let w = ui.f.measure(&line, &ui.f.note, 1e5).0 + 20.0 * k;
        let (bx, by) = (left - w - 4.0 * k, feet - 40.0 * k);
        ui.fill(bx, by, w, 24.0 * k, 9.0 * k, RAISED);
        ui.edge(bx, by, w, 24.0 * k, 9.0 * k, EDGE, k);
        ui.text(&line, &ui.f.note, bx, by, w, 23.0 * k, INK);
    }
}

fn page_look(ui: &mut Ui, s: &mut Settings, closet: &Wardrobe, out: &mut Out, t: f64) {
    let k = ui.k;
    let hat_pic = closet.find(Slot::Hat, &s.custom_hat);
    let glasses_pic = closet.find(Slot::Glasses, &s.custom_glasses);
    // The stage: a spotlight on whatever you're making.
    let (x, y, w, h) = (ui.x, ui.y, ui.w, 224.0 * k);
    let coat = coat_for(&s.skin);
    ui.shade(x, y, w, h, 14.0 * k, CARD, BASE);
    let gap = 22.0 * k;
    for row in 1..(h / gap) as usize { for col in 1..(w / gap) as usize { ui.rect((x + col as f32 * gap).round(), (y + row as f32 * gap).round(), k.round().max(1.0), k.round().max(1.0), [1.0, 1.0, 1.0, 0.055]); } }
    unsafe { ui.rt.PushAxisAlignedClip(&rc(x, y, w, h), D2D1_ANTIALIAS_MODE_ALIASED); }
    let u = (11.0 * k).floor();
    let (left, top) = ((x + (w - 16.0 * u) / 2.0).round(), (y + (h - 10.0 * u) / 2.0 + 16.0 * k).round());
    ui.light(x + w / 2.0, top + 5.0 * u, 250.0 * k, 150.0 * k, alpha(coat.body, 0.30));
    ui.oval(x + w / 2.0, top + 10.0 * u, 7.0 * u, 7.0 * k, [0.0, 0.0, 0.0, 0.38]);
    dressed(ui, &s.skin, hat_pic.as_ref(), glasses_pic.as_ref(), sprites::pose(Mode::Walk, "", t * 0.6, false), left, top, u);
    unsafe { ui.rt.PopAxisAlignedClip(); }
    ui.edge(x, y, w, h, 14.0 * k, EDGE, k);
    ui.text("Live preview", &ui.f.small, x + 16.0 * k, y + 13.0 * k, 140.0 * k, 18.0 * k, MUTED);
    ui.y += h + 22.0 * k;

    let skin = &mut s.skin;
    ui.begin("Color");
    ui.toggle("One look for everyone", "Off keeps each buddy's own color", &mut skin.custom);
    if skin.custom {
        ui.color("Main color", &mut skin.color);
        ui.color("Second color", &mut skin.color2);
    }
    ui.choice("Pattern", &PATTERNS, &mut skin.pattern);
    ui.end();
    ui.begin("Hat");
    let mut shown = if hat_pic.is_some() { u8::MAX } else { skin.hat };
    ui.choice("Style", &HATS, &mut shown);
    if shown != u8::MAX && (hat_pic.is_some() || shown != skin.hat) {
        skin.hat = shown;
        s.custom_hat.clear();
        ui.changed = true;
    }
    if ui.gallery("Your hats", Slot::Hat, closet.list(Slot::Hat), &mut s.custom_hat, out) { skin.hat = 0; }
    if hat_pic.is_some() {
        ui.slider("Hat size", &mut skin.hat_size, 0.3, 3.0, percent);
        ui.slider("Hat height", &mut skin.hat_lift, -6.0, 6.0, whole);
    }
    ui.end();
    ui.begin("Glasses");
    let mut shown = if glasses_pic.is_some() { u8::MAX } else { skin.glasses };
    ui.choice("Frames", &GLASSES, &mut shown);
    if shown != u8::MAX && (glasses_pic.is_some() || shown != skin.glasses) {
        skin.glasses = shown;
        s.custom_glasses.clear();
        ui.changed = true;
    }
    if ui.gallery("Your glasses", Slot::Glasses, closet.list(Slot::Glasses), &mut s.custom_glasses, out) { skin.glasses = 0; }
    if glasses_pic.is_some() {
        ui.slider("Glasses size", &mut skin.glasses_size, 0.3, 3.0, percent);
        ui.slider("Glasses height", &mut skin.glasses_lift, -6.0, 6.0, whole);
    }
    ui.end();
    ui.begin("Effects");
    ui.choice("Trail", &TRAILS, &mut skin.trail);
    ui.toggle("Glow", "Soft light that follows their shape", &mut skin.glow);
    if skin.glow { ui.slider("Glow strength", &mut skin.glow_power, 0.2, 2.5, percent); }
    ui.end();
}

fn page_personality(ui: &mut Ui, s: &mut Settings, t: f64) {
    let k = ui.k;
    const MOODS: [(&str, &str, &str, Mode, &str); 4] = [
        ("Calm", "calm", "Slow and sleepy", Mode::Sleep, ""), ("Default", "default", "Clawd as usual", Mode::Idle, ""),
        ("Party", "party", "Always up for fun", Mode::Act, "dance"), ("Chaos", "chaos", "You asked for it", Mode::Act, "angry")];
    ui.text("Quick presets", &ui.f.head, ui.x + 2.0 * k, ui.y, ui.w, 20.0 * k, MUTED);
    let y = ui.y + 28.0 * k;
    let (gap, h) = (10.0 * k, 118.0 * k);
    let w = (ui.w - 3.0 * gap) / 4.0;
    for (i, (name, preset, about, mode, sub)) in MOODS.into_iter().enumerate() {
        let x = ui.x + (w + gap) * i as f32;
        let mut same = s.tune;
        settings::apply_preset(&mut same, preset);
        let over = ui.over(x, y, w, h);
        let (hot, on) = (ui.lit("mood", i, over), ui.lit("mood on", i, same == s.tune));
        ui.shade(x, y, w, h, 12.0 * k, mix(CARD, RAISED, hot), CARD);
        ui.light(x + w / 2.0, y + 52.0 * k, w * 0.55, 50.0 * k, alpha(ACCENT, 0.10 + 0.12 * hot.max(on)));
        ui.edge(x, y, w, h, 12.0 * k, mix(LINE, ACCENT, on), (1.0 + 0.5 * on) * k);
        let u = (3.0 * k).round();
        // They come to life under the pointer.
        let frame = if over || mode == Mode::Sleep { sprites::pose(mode, sub, t, false) } else { sprites::pose(mode, sub, 0.2, false) };
        ui.buddy(frame, false, (x + w / 2.0 - 8.0 * u).round(), (y + 22.0 * k).round(), u, &Coat::plain(coat_for(&s.skin).body));
        ui.text(name, &ui.f.center, x, y + 62.0 * k, w, 22.0 * k, INK);
        ui.text(about, &ui.f.note, x, y + 83.0 * k, w, 18.0 * k, MUTED);
        if ui.clicked(x, y, w, h) {
            settings::apply_preset(&mut s.tune, preset);
            ui.changed = true;
        }
    }
    ui.y = y + h + 22.0 * k;
    let l = s.limits();
    let n: &mut Tune = &mut s.tune;
    ui.begin("Traits");
    ui.slider("Energy", &mut n.energy, 0.25, l.traits, percent);
    ui.slider("Chattiness", &mut n.chatter, 0.2, l.traits, percent);
    ui.slider("Curiosity", &mut n.curiosity, 0.0, l.traits, percent);
    ui.slider("Sleepiness", &mut n.sleepy, 0.25, l.traits, percent);
    ui.slider("Playfulness", &mut n.playful, 0.2, l.traits, percent);
    ui.slider("Chaos", &mut n.chaos, 0.0, l.chaos, percent);
    ui.end();
}

fn page_speech(ui: &mut Ui, s: &mut Settings, draft: &mut String, focus: &mut Option<Field>, out: &mut Out, t: f64) {
    let k = ui.k;
    if ui.input.pressed { *focus = None; }
    if matches!(*focus, Some(Field::Phrase(i)) if i >= s.phrases.len()) { *focus = None; }
    ui.begin("What they say");
    ui.choice("Lines", &SPEECH_MODES, &mut s.speech_mode);
    let note = match s.speech_mode {
        SPEECH_ONLY_MINE if s.phrases.is_empty() => "Add a line below. Until then they only say your action lines.",
        SPEECH_ONLY_MINE => "They will only ever say your lines.",
        SPEECH_BUILT_IN => "Your list is kept, but only the built-in lines are used.",
        _ => "Your lines mixed in with the built-in ones.",
    };
    ui.text(note, &ui.f.small, ui.x + LABEL * k, ui.y - 2.0 * k, ui.w - LABEL * k, 18.0 * k, MUTED);
    ui.y += 26.0 * k;
    ui.toggle("Robot voice", "Clawd reads speech bubbles out loud", &mut s.voice);
    if s.voice {
        ui.toggle("Talk over each other", "Off lets only one speak at a time", &mut s.voice_overlap);
        ui.slider("Voice volume", &mut s.voice_volume, 0.0, 1.0, percent);
        if ui.buttons(&["Test voice"], false).is_some() { out.test_voice = true; }
    }
    ui.end();
    ui.begin(&format!("My lines  {} of {MAX_PHRASES}", s.phrases.len()));
    ui.y += 8.0 * k;
    let (x, w) = (ui.x, ui.w);
    for i in 0..s.phrases.len() {
        let y = ui.y;
        if ui.field(x, y, w, &mut s.phrases[i], "Empty line", Field::Phrase(i), focus, t) { *focus = None; }
        ui.y += 42.0 * k;
    }
    if s.phrases.len() < MAX_PHRASES {
        let y = ui.y;
        if ui.field(x, y, w, draft, "Type a line and press Enter", Field::New, focus, t) && !draft.trim().is_empty() {
            s.phrases.push(draft.trim().to_string());
            draft.clear();
            ui.changed = true;
        }
        ui.y += 42.0 * k;
    }
    ui.end();
    if !matches!(*focus, Some(Field::Phrase(_))) {
        let before = s.phrases.len();
        s.phrases.retain(|p| !p.trim().is_empty());
        if s.phrases.len() != before { ui.changed = true; }
    }
    ui.begin("When they...");
    ui.y += 6.0 * k;
    ui.note("Always say this at that moment. Leave blank for their usual reaction.", MUTED);
    for (i, (_, label)) in LINE_KEYS.iter().enumerate() {
        let y = ui.y;
        ui.y += 42.0 * k;
        ui.label(label, y, 34.0);
        if ui.field(x + LABEL * k, y, w - LABEL * k, &mut s.lines[i], "Usual reaction", Field::Line(i), focus, t) { *focus = None; }
    }
    ui.end();
}

/// Returns where the buddy in `reveal` is on the page.
fn page_crew(ui: &mut Ui, s: &mut Settings, crew: &mut [Brain], focus: &mut Option<Field>, reveal: Option<u32>, out: &mut Out, t: f64) -> Option<f32> {
    let k = ui.k;
    let count = crew.len();
    if ui.input.pressed { *focus = None; }
    ui.begin(&format!("{count} {} out", if count == 1 { "buddy" } else { "buddies" }));
    let added: &[&str] = if s.unleashed { &["+1", "+10", "+100", "+1,000", "Remove all"] } else { &["+1", "+10", "+50", "Remove all"] };
    if let Some(i) = ui.buttons(added, true) {
        if i == added.len() - 1 { out.remove_all = true; }
        else { out.add = if s.unleashed { [1, 10, 100, 1000][i] } else { [1, 10, 50][i] }; }
    }
    ui.toggle("Bring them back next time", "Same buddies, names, colors and sizes after a restart", &mut s.keep_crew);
    ui.toggle("Show nametags", "Only buddies you've named have one", &mut s.nametags);
    ui.end();
    ui.begin("Names");
    ui.y += 8.0 * k;
    if crew.is_empty() { ui.para("Nobody's here yet. Add a buddy above."); }
    let mut found = None;
    let (x, w, bottom) = (ui.x, ui.w, HEIGHT * k);
    let u = (2.0 * k).round();
    for b in crew.iter_mut().take(MAX_BUDDIES) {
        let y = ui.y;
        ui.y += 42.0 * k;
        if reveal == Some(b.id) { found = Some(y); }
        if y > bottom || ui.y < ui.top { continue; }      // scrolled out of view
        ui.buddy(0, false, (x + 2.0 * k).round(), (y + 6.0 * k).round(), u, &Coat::plain(coat_of(s, b)));
        if ui.field(x + 48.0 * k, y, w - 48.0 * k, &mut b.name, "No name yet", Field::Name(b.id), focus, t) { *focus = None; }
    }
    if count > MAX_BUDDIES { ui.para(&format!("Only the first {MAX_BUDDIES} can be named and brought back.")); }
    ui.end();
    found
}

/// How many models are listed until you ask for all of them.
const FEW: usize = 6;

fn page_ai(ui: &mut Ui, s: &mut Settings, ai: &Ai, focus: &mut Option<Field>, all_models: &mut bool, out: &mut Out, t: f64) {
    let k = ui.k;
    if ui.input.pressed { *focus = None; }
    ui.begin("");
    ui.toggle("AI chat (beta)", "Talk to your buddies, and they talk back. It's new, so expect a bug here and there", &mut s.ai);
    if !s.ai {
        ui.row(0.0);
        ui.para("Type or speak to one buddy or all of them, and they answer in a speech bubble. They can dance, jump, draw a heart or come over when you ask.");
        ui.para("It uses a free AI model on your own PC, so nothing you say leaves it. If you'd rather use your own Claude, ChatGPT or Gemini account, you can connect that too.");
        ui.end();
        return;
    }
    let w = s.wish();
    let online = w.online();
    let coded = w.source == code::SOURCE;
    let name = accounts::name(&w.source);
    let servers: Vec<&ai::Server> = if online { ai.known.account.iter().collect() } else { ai.known.local.iter().collect() };
    let count: usize = servers.iter().map(|a| a.models.len()).sum();
    let picked = ai.known.choose(&w).map(|(a, m)| (a.name.clone(), m.to_string()));
    let bad_address = !online && !s.ai_address.trim().is_empty() && Endpoint::parse(&s.ai_address).is_none();
    let (color, status) = if online {
        if let Some(why) = &ai.account_problem { (BAD, why.clone()) }
        else if let Some(why) = &ai.last_problem { (BAD, why.clone()) }
        else if coded && picked.is_some() { (GOOD, "Claude Code is connected and answers for your buddies".into()) }
        else if coded && ai.opened_code.is_some_and(|t| t.elapsed().as_secs() < 300) { (WAIT, "Waiting for Claude Code. Answer its questions in its own window".into()) }
        else if coded { (WAIT, "Open Claude Code below to connect it".into()) }
        else if let Some((_, m)) = &picked { (GOOD, format!("{name} is connected and answers with {m}")) }
        else if ai.connecting { (WAIT, format!("Connecting to {name}...")) }
        else if w.source == accounts::OTHER && accounts::site(&w.source, &w.address).is_none() { (WAIT, "Type your service's address below".into()) }
        else if w.source == accounts::OTHER { (WAIT, "Press Enter to connect".into()) }
        else { (WAIT, format!("Add your {name} key below to connect")) }
    } else if bad_address { (BAD, "That address isn't on this PC".to_string()) }
        else if let Some(a) = servers.iter().find(|a| !a.models.is_empty()) {
            (GOOD, format!("{} is ready with {count} {}", a.name, if count == 1 { "model" } else { "models" }))
        }
        else if let Some(a) = servers.first() { (WAIT, format!("{} is running, but has no models yet", a.name)) }
        else if ai.looked.is_none() { (WAIT, "Looking for a model app...".to_string()) }
        else if ai.waking { (WAIT, "Opening Ollama...".to_string()) }
        else if ai.can_wake(&w) { (WAIT, "Ollama is installed, but it isn't open".to_string()) }
        else { (WAIT, "No model app is running yet".to_string()) };
    light_row(ui, &status, color);
    if count > 0 {
        if ui.buttons(&["Talk to a buddy"], true).is_some() { out.talk = true; }
        ui.note("Or right-click one and pick Play > Talk. Ctrl+Alt+Shift+T types, Ctrl+Alt+Shift+V speaks.", MUTED);
    }
    ui.end();

    ui.begin("Who answers");
    let mut mine = u8::from(online);
    ui.choice("AI runs on", &["This PC", "My own account"], &mut mine);
    if mine != u8::from(online) {
        // Back to the service that already has a key, if there is one.
        let first = accounts::PROVIDERS.iter().map(|p| p.id).find(|id| ai.tails.contains_key(*id)).unwrap_or("claude");
        s.ai_source = if mine == 1 { first.into() } else { String::new() };
    }
    if online {
        let ids: Vec<&str> = accounts::PROVIDERS.iter().map(|p| p.id).chain([accounts::OTHER]).collect();
        let names: Vec<&str> = accounts::PROVIDERS.iter().map(|p| p.name).chain(["Other"]).collect();
        let now = ids.iter().position(|i| *i == w.source).unwrap_or(0) as u8;       // Claude Code is one of the two ways to use Claude
        let mut pick = now;
        ui.choice("Service", &names, &mut pick);
        if pick != now && mine == 1 { s.ai_source = ids[pick as usize].into(); }
        if w.source == accounts::OTHER {
            let (x, w) = (ui.x, ui.w);
            let y = ui.row(54.0) + 10.0 * k;
            ui.label("Address", y, 34.0);
            if ui.field(x + LABEL * k, y, w - LABEL * k, &mut s.ai_site, "https://example.com/v1", Field::Site, focus, t) { *focus = None; }
        }
        if now == 0 {
            let mut how = u8::from(coded);
            ui.choice("Connect with", &["API key", "My Claude plan"], &mut how);
            if how != u8::from(coded) && pick == now && mine == 1 { s.ai_source = if how == 1 { code::SOURCE } else { "claude" }.into(); }
        }
        if coded { claude_code(ui, s, ai, out); } else { key_rows(ui, ai, &w, out); }
    }
    ui.end();

    if !online && count == 0 && !bad_address {
        ui.begin("Get started");
        ui.y += 6.0 * k;
        let (ollama, closed) = (ai.known.has_ollama(), ai.can_wake(&w));
        let steps: &[&str] = if closed { &["Open Ollama. It's already on this PC.", "This page notices it by itself."] } else if ollama { &["Ollama is running. All it needs is a model.", "Gemma 4 is a good first one: it can talk, listen and see."] } else { &["Install Ollama. It's free and runs AI models on your PC.", "Leave it open. This page notices it by itself.", "Then download a model right here with one button."] };
        for (n, step) in steps.iter().enumerate() {
            let y = ui.y;
            ui.y += 34.0 * k;
            ui.dot(ui.x + 12.0 * k, y + 16.0 * k, 12.0 * k, alpha(ACCENT, 0.18));
            ui.text(&format!("{}", n + 1), &ui.f.center, ui.x, y + 4.0 * k, 24.0 * k, 24.0 * k, ACCENT_HI);
            ui.text(step, &ui.f.body, ui.x + 36.0 * k, y + 6.0 * k, ui.w - 36.0 * k, 22.0 * k, INK);
        }
        if ollama { download(ui, ai, out); } else if closed { out.wake |= !ai.waking && ui.buttons(&["Open Ollama"], true).is_some(); } else {
            match ui.buttons(&["Get Ollama", "Get LM Studio"], true) {
                Some(0) => out.open = Some("https://ollama.com/download"),
                Some(_) => out.open = Some("https://lmstudio.ai/download"),
                None => {}
            }
        }
        ui.end();
    }
    if count > 0 && !coded {
        ui.begin("Model");
        // The picked one is always in view.
        let place = servers.iter().flat_map(|a| a.models.iter().map(move |m| (&a.name, &m.id))).position(|m| picked.as_ref().is_some_and(|p| p.0 == *m.0 && p.1 == *m.1)).unwrap_or(0);
        let most = if *all_models { usize::MAX } else { FEW.max(place + 1) };
        for (n, (a, m)) in servers.iter().flat_map(|a| a.models.iter().map(move |m| (a, m))).enumerate().take(most) {
            let y = ui.row(44.0);
            let (x, w, h) = (ui.x, ui.w, 44.0 * k);
            let on = n == place && picked.is_some();
            if ui.clicked(x, y, w, h) && !on {
                if online { s.ai_picks.insert(s.ai_source.clone(), m.id.clone()); } else { s.ai_model.clone_from(&m.id); }
                ui.changed = true;
            }
            let over = ui.over(x, y, w, h);
            let (hot, lit) = (ui.lit("model", n + 1, over), ui.lit("picked", n + 1, on));
            let (dx, dy) = (x + 9.0 * k, y + h / 2.0);
            ui.dot(dx, dy, 9.0 * k, mix(mix(RAISED, HOVER, hot), ACCENT, lit));
            ui.dot(dx, dy, (7.4 - 3.8 * lit) * k, mix(CARD, [1.0; 4], lit));
            ui.text(&ui.f.short(&m.id, &ui.f.body, w - 260.0 * k), &ui.f.body, x + 30.0 * k, y + 12.0 * k, w - 240.0 * k, 22.0 * k, mix(MUTED, INK, hot.max(lit)));
            let skills = match (m.hears, m.sees == Some(true)) { (true, true) => "Hears and sees", (true, _) => "Hears", (_, true) => "Sees", _ => "" };
            let (note, c) = if !online && ai::runs_online(&m.id) { ("Online, not on your PC".to_string(), BAD) } else if online { (skills.to_string(), FAINT) } else if skills.is_empty() { (a.name.clone(), FAINT) } else { (format!("{skills}  \u{2022}  {}", a.name), FAINT) };
            let nw = ui.f.measure(&note, &ui.f.small, 1e5).0;
            ui.text(&note, &ui.f.small, x + w - nw, y + 14.0 * k, nw + 2.0 * k, 18.0 * k, c);
        }
        if count > most && ui.buttons(&[&format!("Show all {count} models")], false).is_some() { *all_models = true; }
        ui.end();
    }
    if count > 0 { senses(ui, s, ai, &w, out); }
    ui.begin("Personality");
    let (x, w) = (ui.x, ui.w);
    let y = ui.row(54.0) + 10.0 * k;
    ui.label("Who they are", y, 34.0);
    if ui.field(x + LABEL * k, y, w - LABEL * k, &mut s.ai_style, "A grumpy pirate who loves snacks", Field::Style, focus, t) { *focus = None; }
    if !online {
        let y = ui.row(54.0) + 10.0 * k;
        ui.label("Address", y, 34.0);
        if ui.field(x + LABEL * k, y, w - LABEL * k, &mut s.ai_address, "Found automatically", Field::Address, focus, t) { *focus = None; }
        ui.text("Only for other model apps, for example localhost:5000. It has to be on this PC.", &ui.f.small, x + LABEL * k, ui.y - 3.0 * k, w - LABEL * k, 18.0 * k, if bad_address { BAD } else { MUTED });
        ui.y += 24.0 * k;
    }
    ui.end();
    ui.begin("Privacy");
    ui.y += 4.0 * k;
    ui.para("The AI only gets what you say, your buddies' names and answers, and the personality above. Chats are forgotten when Deskling closes.");
    ui.para("The microphone is only on while its button is red, and recordings are never saved. Pictures of your screen are only taken when you ask, and never saved either.");
    ui.end();
}

/// The key for a service: adding, showing the end of, and removing it.
fn key_rows(ui: &mut Ui, ai: &Ai, w: &ai::Wish, out: &mut Out) {
    let k = ui.k;
    let y = ui.row(46.0);
    ui.label("Key", y, 46.0);
    let tail = ai.tails.get(&w.source);
    let shown = match tail { Some(t) => format!("\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022} {t}"), None if w.source == accounts::OTHER => "None. Some services don't need one".into(), None => "None yet".into() };
    ui.text(&shown, &ui.f.body, ui.x + LABEL * k, y + 13.0 * k, ui.w - LABEL * k, 22.0 * k, if tail.is_some() { INK } else { MUTED });
    let page = accounts::provider(&w.source).map(|p| p.keys);
    let labels: &[&str] = match (tail.is_some(), page) { (true, _) => &["Remove key", "Paste a new key"], (_, Some(_)) => &["Paste key", "Get a key"], _ => &["Paste key"] };
    match (ui.buttons(labels, tail.is_none()), tail.is_some()) {
        (Some(0), false) | (Some(1), true) => out.paste_key = true,
        (Some(0), true) => out.remove_key = true,
        (Some(_), false) => out.open = page,
        _ => {}
    }
    ui.note("Copy your key, then press Paste key. Windows keeps it encrypted for your user account, and it's only ever sent to this service.", MUTED);
    ui.note(&format!("This runs online: {} gets what you say to your buddies and may charge your account for it.", accounts::company(&w.source)), WAIT);
}

/// Using a Claude plan instead of a key, through the Claude Code app.
fn claude_code(ui: &mut Ui, s: &mut Settings, ai: &Ai, out: &mut Out) {
    let up = ai.known.account.is_some();
    let was = s.ai_picks.get(code::SOURCE).and_then(|p| code::MODELS.iter().position(|m| m == p)).unwrap_or(0) as u8;
    let mut model = was;
    ui.choice("Model", &["Haiku", "Sonnet", "Opus"], &mut model);
    if model != was { s.ai_picks.insert(code::SOURCE.into(), code::MODELS[model as usize].into()); }
    if !ai.has_code {
        ui.note("This works through Claude Code, a free app from Anthropic. Install it and sign in there with your Claude plan.", MUTED);
        if ui.buttons(&["Get Claude Code"], true).is_some() { out.open = Some(code::GET); }
        return;
    }
    let opened = ai.opened_code.is_some();
    if let Some(t) = ai.opening_code() { ui.busy("Opening Claude Code...", t); }
    else if ui.buttons(&[if up || opened { "Open it again" } else { "Open Claude Code" }], !up && !opened).is_some() { out.open_code = true; }
    if up { ui.note("Talk to them in the talk bar, or type right in that window. Keep it open while you chat. After picking another model, close it and open it again.", MUTED); }
    else {
        ui.note("No key needed. Claude Code opens in its own window, signed in with your plan. Keep that window open while you chat.", MUTED);
        ui.note("The first time, it may ask you to sign in, if you trust its folder and if Deskling may connect. It also warns every time that Deskling isn't on Anthropic's list, because this part of Claude Code is still a preview.", MUTED);
    }
    ui.note("In that window, Claude can only speak for your buddies, and look at your screen when you ask. It can click and type for you too, but only if you switch that on below. Everything else is off: files, commands and the connectors of your Claude account.", MUTED);
    ui.note("This runs online: Anthropic gets what you say to your buddies, and it counts toward your plan's limits. Claude Code keeps its own history of the chat on your PC.", WAIT);
}

/// A status light with a line of text next to it.
fn light_row(ui: &mut Ui, text: &str, color: Color) {
    let k = ui.k;
    let tall = ui.f.measure(text, &ui.f.body, ui.w - 28.0 * k).1;
    let y = ui.row(26.0 + tall / k);
    ui.light(ui.x + 8.0 * k, y + 23.0 * k, 16.0 * k, 16.0 * k, alpha(color, 0.55));
    ui.dot(ui.x + 8.0 * k, y + 23.0 * k, 4.5 * k, color);
    ui.text(text, &ui.f.body, ui.x + 28.0 * k, y + 13.0 * k, ui.w - 28.0 * k, tall + 4.0 * k, INK);
}

/// Hearing you and looking at the screen: which model does it, and whether it may.
fn senses(ui: &mut Ui, s: &mut Settings, ai: &Ai, w: &ai::Wish, out: &mut Out) {
    ui.begin("Voice and screen");
    let (ears, eyes) = (ai.known.doer(w, false), ai.known.doer(w, true));
    match &ears {
        Some(d) if d.online => {
            let mut on = w.allows("voice", &d.source);
            let was = on;
            ui.toggle("Listen to you", &format!("{} turns your voice into text while the microphone button is on", d.company), &mut on);
            if on != was { s.allow("voice", &d.source, on); }
        }
        Some(d) => light_row(ui, &format!("They can hear you. {} turns your voice into text on this PC.", d.model), GOOD),
        None => light_row(ui, "They can't hear you yet. That needs a model that can listen, such as Gemma 4.", WAIT),
    }
    match &eyes {
        Some(d) => {
            let mut on = w.allows("screen", &d.source);
            let was = on;
            let reader = if d.online { format!("sent to {}", d.company) } else { format!("read by {} on this PC", d.model) };
            ui.toggle("May look at your screen", &format!("One picture, only when you ask. It's {reader} and never saved"), &mut on);
            if on != was {
                s.allow("screen", &d.source, on);
                if !on { s.allow("hands", &d.source, false); }      // nobody clicks blindfolded
            }
            if ui.nums.apply.is_some_and(|a| a.0 == HANDS) {      // you said yes to the question below
                ui.nums.apply = None;
                for what in ["hands", "screen"] { s.allow(what, &d.source, true); }
                ui.changed = true;
            }
            let was = w.allows("hands", &d.source) && on;
            let mut hands = was;
            ui.toggle("May click and type for you", "Ask for something, such as \"open Edge\", and they do it step by step. Esc stops them", &mut hands);
            if hands && !was {
                ui.nums.ask = Some(Ask {
                    id: HANDS, value: 1.0, head: "Let them use your PC?", yes: "Allow it",
                    text: format!("When you ask for something, they move your mouse and type, like someone sitting at your PC. They look at your screens after every step. The pictures are {reader}."),
                    note: "AI makes mistakes, so stay and watch. A glowing edge shows when they're busy, and Esc stops them right away. They're told to ask before they buy, send or delete something, but don't count on it. Command windows, password managers and password boxes are off limits.",
                });
            } else if was && !hands { s.allow("hands", &d.source, false); }
        }
        None => light_row(ui, "They can't see your screen. That needs a model that can see, such as Gemma 4.", WAIT),
    }
    let missing = ears.is_none() || eyes.is_none();
    if (missing && ai.known.can_hear(w) != Can::Here && ai.known.has_ollama()) || ai.pulling.as_ref().is_some_and(|p| *p != Pull::Done) { download(ui, ai, out); }
    else if missing && ai.can_wake(w) { out.wake |= !ai.waking && ui.buttons(&["Open Ollama to run one on your PC"], false).is_some(); }
    else if missing && !ai.known.has_ollama() && ui.buttons(&["Get Ollama to run one on your PC"], false).is_some() { out.open = Some("https://ollama.com/download"); }
    ui.end();
}

/// The button that downloads Gemma 4, or how far it is.
fn download(ui: &mut Ui, ai: &Ai, out: &mut Out) {
    let k = ui.k;
    match &ai.pulling {
        Some(Pull::Going { done, total }) => {
            let part = if *total > 0 { (*done as f64 / *total as f64) as f32 } else { 0.0 };
            let y = ui.row(48.0);
            let text = if *total > 0 { format!("Downloading Gemma 4: {:.1} of {:.1} GB", *done as f64 / 1e9, *total as f64 / 1e9) } else { "Starting the download...".into() };
            ui.text(&text, &ui.f.body, ui.x, y + 8.0 * k, ui.w, 22.0 * k, INK);
            ui.fill(ui.x, y + 35.0 * k, ui.w, 6.0 * k, 3.0 * k, RAISED);
            ui.accent(ui.x, y + 35.0 * k, (ui.w * part).max(6.0 * k), 6.0 * k, 3.0 * k, 0.3);
            if ui.buttons(&["Stop the download"], false).is_some() { out.stop_download = true; }
        }
        failed => {
            if let Some(Pull::Failed(why)) = failed { if !why.is_empty() { ui.note(&format!("The download didn't finish: {}.", why.trim_end_matches('.')), BAD); } }
            if ui.buttons(&[&format!("Download Gemma 4 ({})", ai::ALL_ROUND_SIZE)], true).is_some() { out.download = true; }
        }
    }
}

/// A small map of your monitors, with your buddies on it. Click one to keep them off it.
fn screen_map(ui: &mut Ui, s: &mut Settings, monitors: &[Monitor], crew: &[Brain], warn: &mut Option<Instant>) {
    let k = ui.k;
    ui.begin("Screens");
    let around = monitors.iter().fold((i32::MAX, i32::MAX, i32::MIN, i32::MIN), |a, m| (a.0.min(m.area.0), a.1.min(m.area.1), a.2.max(m.area.2), a.3.max(m.area.3)));
    let (aw, ah) = ((around.2 - around.0) as f32, (around.3 - around.1) as f32);
    let scale = ((ui.w - 24.0 * k) / aw).min(150.0 * k / ah);
    let (w, h) = (aw * scale, ah * scale);
    let (left, top) = ((ui.x + (ui.w - w) / 2.0).round(), (ui.y + 13.0 * k).round());
    let at = |x: f64, y: f64| (left + (x as f32 - around.0 as f32) * scale, top + (y as f32 - around.1 as f32) * scale);
    let open: Vec<String> = screens::open(monitors, &s.closed_screens).iter().map(|m| m.id.clone()).collect();
    for (i, m) in monitors.iter().enumerate() {
        let ((x, y), (x2, y2)) = (at(m.area.0 as f64, m.area.1 as f64), at(m.area.2 as f64, m.area.3 as f64));
        let (x, y, w, h) = (x + 3.0 * k, y + 3.0 * k, x2 - x - 6.0 * k, y2 - y - 6.0 * k);
        let yes = open.contains(&m.id);
        let over = ui.over(x, y, w, h);
        let (hot, on) = (ui.lit("screen", i, over), ui.lit("open", i, yes));
        // A little dusk wallpaper while it's open, lights out when it isn't.
        ui.shade(x, y, w, h, 9.0 * k, mix(BASE, [0.239, 0.192, 0.341, 1.0], on), mix(BASE, [0.478, 0.278, 0.263, 1.0], on));
        ui.edge(x, y, w, h, 9.0 * k, mix(mix(LINE, alpha(ACCENT_HI, 0.55), on), alpha(INK, 0.55), hot * 0.6), (1.0 + 0.4 * on) * k);
        let name = if m.name.is_empty() { format!("Screen {}", i + 1) } else { ui.f.short(&m.name, &ui.f.center, w - 52.0 * k) };
        ui.text(&name, &ui.f.head, x + 12.0 * k, y + 9.0 * k, w, 20.0 * k, mix(MUTED, INK, on));
        let size = format!("{} × {}{}", m.area.2 - m.area.0, m.area.3 - m.area.1, if m.main { ", main" } else { "" });
        if h > 60.0 * k { ui.text(&size, &ui.f.small, x + 12.0 * k, y + 28.0 * k, w, 18.0 * k, mix(FAINT, alpha(INK, 0.72), on)); }
        let (bx, by) = (x + w - 18.0 * k, y + 18.0 * k);
        ui.dot(bx, by, 9.0 * k, mix(RAISED, ACCENT, on));
        ui.text(if yes { icon::CHECK } else { icon::CROSS }, &ui.f.icon_small, bx - 9.0 * k, by - 9.0 * k, 18.0 * k, 18.0 * k, mix(MUTED, [1.0; 4], on));
        if !yes && h > 90.0 * k { ui.text("No buddies here", &ui.f.note, x, y + h - 34.0 * k, w, 20.0 * k, FAINT); }
        if ui.clicked(x, y, w, h) {
            *warn = None;
            if !yes { s.closed_screens.retain(|c| *c != m.id); ui.changed = true; }
            else if open.len() > 1 {
                s.close_screen(&m.id);
                ui.changed = true;
            }
            else { *warn = Some(Instant::now()); }
        }
    }
    // Where everyone is right now.
    let u = k.round().max(1.0);
    for b in crew.iter().take(60) {
        // Kept inside the picture of the screen he's on, so nobody seems to stand between two.
        let here = |m: &&Monitor| b.x >= m.area.0 as f64 && b.x <= m.area.2 as f64 && b.y >= m.area.1 as f64 && b.y <= m.area.3 as f64 + 1.0;
        let Some(m) = monitors.iter().filter(|m| open.contains(&m.id)).find(here) else { continue };
        let ((x1, y1), (x2, y2)) = (at(m.area.0 as f64, m.area.1 as f64), at(m.area.2 as f64, m.area.3 as f64));
        let (x, y) = at(b.x, b.y);
        let (side, over, under) = (4.0 * k + 9.0 * u, 4.0 * k + 11.0 * u, 5.0 * k);
        if x2 - x1 < 2.0 * side || y2 - y1 < over + under { continue; }
        let (x, y) = (x.clamp(x1 + side, x2 - side), y.clamp(y1 + over, y2 - under));
        let draw = || ui.buddy(sprites::pose(b.mode, b.sub, b.clock, false), b.facing < 0, (x - 8.0 * u).round(), (y - 10.0 * u).round(), u, &Coat::plain(coat_of(s, b)));
        if b.upside_down() { ui.flipped(y - 5.0 * u, draw) } else { draw() }
    }
    ui.y = top + h + 9.0 * k;
    let warned = warn.is_some_and(|w| w.elapsed().as_secs() < 4);
    ui.note(if warned { "At least one screen has to stay open for them." } else { "Click a screen to keep your buddies off it, and click it again to let them back." }, if warned { WAIT } else { MUTED });
    ui.end();
}

fn page_world(ui: &mut Ui, s: &mut Settings, monitors: &[Monitor], crew: &[Brain], warn: &mut Option<Instant>) {
    let l = s.limits();
    if monitors.len() > 1 { screen_map(ui, s, monitors, crew, warn); }
    ui.begin("Full screen");
    ui.toggle("Show on top of full-screen apps", "Over games and videos too. Off hides them until you leave full screen", &mut s.over_full);
    ui.end();
    ui.begin("Physics");
    ui.slider("Buddy size", &mut s.size, 1.0, l.size, whole);
    s.size = s.size.round();
    let n = &mut s.tune;
    ui.number("Gravity", &mut n.gravity, l.gravity, TYPED.gravity, 100.0);
    ui.number("Walk speed", &mut n.speed, l.speed, TYPED.speed, 100.0);
    ui.number("Bounce", &mut n.bounce, (0.0, l.bounce), (0.0, TYPED.bounce), 100.0);
    ui.number("Friction", &mut n.friction, l.friction, TYPED.friction, 100.0);
    ui.number("Max speed", &mut n.max_speed, l.max_speed, TYPED.max_speed, 1.0);
    ui.note("Click a number to type your own. Below 0% gravity pulls up, and friction speeds them up.", MUTED);
    ui.end();
    ui.begin("Behaviors");
    ui.toggle("Bump into each other", "Off lets them walk through each other", &mut n.collide);
    ui.toggle("Walk on windows", "Off makes them fall past your apps, down to the taskbar", &mut n.windows);
    if n.windows { ui.toggle("Climb onto windows", "Hop up onto the top of your apps", &mut n.climb); }
    ui.toggle("Hang out together", "Chats, dance-offs, high fives and tag", &mut n.social);
    ui.toggle("Take naps", "Fall asleep when you step away", &mut n.naps);
    if ui.buttons(&["Reset physics and behaviors"], false).is_some() {
        let keep = s.tune;
        s.tune = Tune { energy: keep.energy, chatter: keep.chatter, curiosity: keep.curiosity, sleepy: keep.sleepy, playful: keep.playful, chaos: keep.chaos, ..Tune::default() };
        s.size = settings::DEFAULT_SIZE;
        ui.changed = true;
    }
    ui.end();
}

fn page_menu(ui: &mut Ui, s: &mut Settings, out: &mut Out) {
    let m = &mut s.menu;
    ui.begin("Style");
    let mut kind = u8::from(m.list);
    ui.choice("Menu type", &["Radial wheel", "Dropdown panel"], &mut kind);
    m.list = kind == 1;
    let names: Vec<&str> = THEMES.iter().map(|t| t.0).collect();
    ui.choice("Theme", &names, &mut m.theme);
    ui.toggle("Rainbow sections", "Off uses your accent color everywhere", &mut m.rainbow);
    if !m.rainbow { ui.color("Accent color", &mut m.accent); }
    ui.end();
    ui.begin("Feel");
    ui.slider("Size", &mut m.size, 0.85, 1.35, percent);
    ui.slider("Opacity", &mut m.opacity, 0.6, 1.0, percent);
    ui.slider("Animation speed", &mut m.speed, 0.5, 2.0, percent);
    match ui.buttons(&["Try it now", "Reset menu"], true) {
        Some(0) => out.try_menu = true,
        Some(_) => {
            *m = Default::default();
            ui.changed = true;
        }
        None => {}
    }
    ui.end();
}

fn page_general(ui: &mut Ui, s: &mut Settings) {
    ui.begin("Options");
    ui.toggle("Start with Windows", "Quietly appears when you sign in", &mut s.autostart);
    ui.toggle("Chatty", "Speech bubbles on their own", &mut s.chatty);
    ui.toggle("Type along when I type", "Only detects that a key was pressed, never which", &mut s.type_along);
    ui.toggle("Pause buddies while menu is open", "Off keeps them moving behind the menu", &mut s.pause_menu);
    ui.toggle("Menu sounds", "Small clicks when using the menu", &mut s.sounds);
    ui.end();
    ui.begin("Unleashed mode");
    let was = s.unleashed;
    ui.toggle("Remove all limits", "Any number of buddies, giant sizes, extreme physics. Your PC may struggle", &mut s.unleashed);
    if was && !s.unleashed { s.fit(); }
    if s.unleashed { ui.note("If it gets too heavy, press Ctrl+Alt+Shift+R to remove every buddy.", WAIT); }
    ui.end();
    ui.begin("Reset");
    if ui.buttons(&["Reset everything to defaults"], false).is_some() {
        *s = Settings::default();
        ui.changed = true;
    }
    ui.end();
}

fn page_about(ui: &mut Ui) {
    let k = ui.k;
    ui.begin("With the mouse");
    ui.y += 6.0 * k;
    const MOUSE: [(&str, &str); 6] = [("Drag", "Carry a buddy"), ("Flick", "Throw them"), ("Click", "Poke"), ("Double-click", "Backflip"), ("Scroll", "Resize"), ("Right-click", "Open the menu")];
    const KEYS: [(&str, &str); 8] = [("B", "Menu"), ("H", "Hide or show"), ("S", "Summon everyone"), ("G", "Select a group"), ("T", "Type to one"), ("V", "Speak to one"), ("C", "Clear drawings"), ("R", "Remove everyone")];
    let grid = |ui: &mut Ui, list: &[(&str, &str)], lead: f32| {
        let half = ui.w / 2.0;
        for (i, (key, does)) in list.iter().enumerate() {
            let (x, y) = (ui.x + half * (i % 2) as f32, ui.y + (i / 2) as f32 * 38.0 * k + 4.0 * k);
            ui.keycap(x, y, key);
            ui.text(does, &ui.f.body, x + lead * k, y + 3.0 * k, half - lead * k, 22.0 * k, MUTED);
        }
        ui.y += list.len().div_ceil(2) as f32 * 38.0 * k + 4.0 * k;
    };
    grid(ui, &MOUSE, 112.0);
    ui.end();
    ui.begin("With the keyboard");
    ui.y += 6.0 * k;
    let mut x = ui.x;
    for key in ["Ctrl", "Alt", "Shift"] {
        x += ui.keycap(x, ui.y + 4.0 * k, key) + 6.0 * k;
        ui.text("+", &ui.f.center, x, ui.y + 4.0 * k, 10.0 * k, 26.0 * k, FAINT);
        x += 16.0 * k;
    }
    ui.text("one of these, anywhere in Windows", &ui.f.body, x + 4.0 * k, ui.y + 7.0 * k, 300.0 * k, 22.0 * k, MUTED);
    ui.y += 42.0 * k;
    ui.row(6.0);
    grid(ui, &KEYS, 44.0);
    ui.note("In the menu: P or middle-click pins a favourite, Shift+arrows reorders pins, Esc goes back.", MUTED);
    ui.end();
    ui.begin("Privacy");
    ui.y += 4.0 * k;
    ui.para("No telemetry, no accounts, and Deskling only ever connects to your own PC. Typing detection never sees which keys you press.");
    ui.end();
    ui.begin("About");
    ui.y += 4.0 * k;
    ui.para("Deskling is basically Clawd living on your desktop. It's an unofficial, fan-made project, not made by or affiliated with Anthropic.");
    ui.end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_maps_both_ways_and_stays_in_range() {
        assert_eq!(slide_value(0.5, 0.0, 2.0), 1.0);
        assert_eq!(slide_value(-3.0, 1.0, 2.0), 1.0);
        assert_eq!(slide_value(9.0, 1.0, 2.0), 2.0);
        assert!((slide_pos(slide_value(0.25, 0.2, 2.5), 0.2, 2.5) - 0.25).abs() < 1e-5);
    }

    #[test]
    fn typed_numbers_use_the_units_on_screen() {
        assert_eq!(parse_number("150%", 100.0), Some(1.5));
        assert_eq!(parse_number("-50", 100.0), Some(-0.5));
        assert_eq!(parse_number("1200", 1.0), Some(1200.0));
        assert_eq!(parse_number("abc", 1.0), None);
        assert_eq!(parse_number("-", 100.0), None);
        assert_eq!(parse_number("50000", 100.0).map(|v| percent(v.clamp(TYPED.gravity.0, TYPED.gravity.1))).as_deref(), Some("50000%"));
        assert!(parse_number("999999999", 1.0).unwrap() <= TYPED.max_speed.1, "the longest number that fits is still kept as typed");
    }

    #[test]
    fn huge_numbers_fit_their_box() {
        assert_eq!(compact("-50000%".into()), "-50000%");
        assert_eq!(compact("5000000%".into()), "5000000%");
        assert_eq!(compact("50000000%".into()), "50M%");
        assert_eq!(compact("-12500000".into()), "-12.5M");
        assert_eq!(compact("999999999".into()), "1000M");
    }

    #[test]
    fn colour_channels_change_alone() {
        assert_eq!(with_channel(0x112233, 8, 0xFF), 0x11FF33);
        assert_eq!(with_channel(0x112233, 16, 0), 0x002233);
    }

    #[test]
    fn the_window_buttons_can_be_clicked_and_the_rest_of_the_top_moves_it() {
        let close = WIDTH - RIM - 12.0 - 20.0;
        assert!(!is_grip(close, 30.0) && !is_grip(close - 38.0, 30.0));
        assert!(is_grip(close - 80.0, 30.0) && is_grip(60.0, 30.0) && is_grip(close, 3.0));
        for (_, pages) in NAV { for &p in pages { assert!(!is_grip(60.0, nav_top(p))); } }
    }

    #[test]
    fn every_page_has_its_own_place_in_the_sidebar() {
        let mut tops: Vec<f32> = (0..PAGES.len()).map(nav_top).collect();
        tops.sort_by(f32::total_cmp);
        assert!(tops.windows(2).all(|t| t[1] - t[0] >= 38.0), "{tops:?}");
        assert!(tops[PAGES.len() - 1] + 38.0 <= HEIGHT - 116.0, "above the crew card");
    }
}
