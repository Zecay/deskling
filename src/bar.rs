//! The talk bar: a floating pill for typing or speaking to one buddy or all of them, with the answers right inside it.
//! Drag it and it snaps to the nearest corner or edge.
//!
//! It's three windows that move as one. The glow is see-through to the mouse, the plate is everything you can click,
//! and on top sits a real Windows text box, so pasting, selecting and other keyboards all work.
//! They're only redrawn when something changed, so an open bar that's just waiting costs nothing.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gpu::Color;
use crate::paint::*;

pub const MAX_MESSAGE: usize = 2000;
pub const SPOTS: usize = 6;
pub const DEFAULT_SPOT: u8 = 1;       // top centre
/// Things to try, shown until you've said something.
pub const IDEAS: [&str; 4] = ["Do a backflip", "Draw a heart", "Come here", "Tell me a joke"];
const MAX_ROWS: i32 = 5;
const GLIDE: f32 = 0.2;               // s to a new spot
const APPEAR: f32 = 0.18;
const FRAME: Duration = Duration::from_millis(30);

// Sizes before display scaling.
const WIDTH: f64 = 600.0;
const MARGIN: f64 = 14.0;             // to the edge of the screen
const ROW: f64 = 56.0;
const CORNER: f32 = 26.0;
const TEXT_X: f64 = 66.0;
const TEXT_W: f64 = 362.0;
const HALO: f64 = 34.0;               // how far the glow reaches
const TALLEST: f64 = 700.0;

const BACK: u32 = 0x17171E;
const TEXT: u32 = 0xF5F5FA;
const HINT_INK: u32 = 0x8A8A9C;

const EM_SETSEL: u32 = 0xB1;
const EM_LINESCROLL: u32 = 0xB6;
const EM_SCROLLCARET: u32 = 0xB7;
const EM_GETLINECOUNT: u32 = 0xBA;
const EM_SETLIMITTEXT: u32 = 0xC5;
const EM_SETMARGINS: u32 = 0xD3;
const EN_CHANGE: usize = 0x300;
const WM_MOUSELEAVE: u32 = 0x2A3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input { Send, Escape, Mic, Eye, Close, Press, Release, Focus(bool), Changed, Idea(usize), Who, Person(usize), Button(usize) }

/// What the microphone is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mic { #[default] Off, On, Talking, Writing, Muted }

/// Someone you can talk to.
#[derive(Clone, Debug, PartialEq)]
pub struct Person { pub name: String, pub coat: Color, pub picked: bool, pub all: bool }

/// What the bar shows about who it's talking to. Several coats means everyone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look { pub hint: String, pub coats: Vec<Color>, pub frame: usize, pub mic: Mic }

/// The last thing said to them, and what came back so far. `more` means someone is still thinking.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said { pub asked: String, pub looked: bool, pub lines: Vec<Line>, pub more: bool }
#[derive(Clone, Debug, PartialEq)]
pub struct Line { pub coat: Color, pub text: String, pub trick: String, pub failed: bool }

/// Something they need from you first, with buttons to answer it.
#[derive(Clone, Debug, PartialEq)]
pub struct Card { pub text: String, pub buttons: Vec<String>, pub progress: Option<f32> }

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Zone { #[default] Nothing, Mic, Send, Close, Eye, Who, Chip(usize) }

/// How many people fit in the list. The rest are still there under Everyone.
pub const MOST_PEOPLE: usize = 15;
const LIT: usize = 5 + MOST_PEOPLE + 1;

enum Raw { Key(Input), Down(i32, i32), Up }

#[derive(Clone, Copy, Default)]
struct Tools { ui: f64, body: HFONT, back: HBRUSH }

thread_local! {
    static RAW: RefCell<Vec<Raw>> = const { RefCell::new(Vec::new()) };
    static HINT: RefCell<String> = const { RefCell::new(String::new()) };
    static TOOLS: Cell<Tools> = Cell::new(Tools::default());
    static MOUSE: Cell<(i32, i32)> = const { Cell::new((-1, -1)) };
    static BOX_PROC: Cell<isize> = const { Cell::new(0) };
}

fn push(i: Input) { RAW.with(|q| q.borrow_mut().push(Raw::Key(i))); }

fn bgr(c: u32) -> COLORREF { COLORREF(((c & 0xFF) << 16) | (c & 0xFF00) | (c >> 16)) }

fn px(v: f64) -> i32 { (v * TOOLS.with(Cell::get).ui).round() as i32 }

/// Everything apart from the text box: buttons, and dragging.
extern "system" fn plate_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = ((lp.0 & 0xFFFF) as u16 as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32);
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),      // the text box keeps the keyboard
            WM_LBUTTONDOWN => { SetCapture(hwnd); RAW.with(|q| q.borrow_mut().push(Raw::Down(at.0, at.1))); LRESULT(0) }
            WM_LBUTTONUP => { let _ = ReleaseCapture(); RAW.with(|q| q.borrow_mut().push(Raw::Up)); LRESULT(0) }
            WM_MOUSEMOVE => {
                MOUSE.with(|m| m.set(at));
                let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut track);
                LRESULT(0)
            }
            WM_MOUSELEAVE => { MOUSE.with(|m| m.set((-1, -1))); LRESULT(0) }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// The window that holds the text box.
extern "system" fn bar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                FillRect(HDC(wp.0 as *mut c_void), &r, TOOLS.with(Cell::get).back);
                LRESULT(1)
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as *mut c_void);
                SetTextColor(dc, bgr(TEXT));
                SetBkColor(dc, bgr(BACK));
                LRESULT(TOOLS.with(Cell::get).back.0 as isize)
            }
            WM_COMMAND if (wp.0 >> 16) & 0xFFFF == EN_CHANGE => { push(Input::Changed); LRESULT(0) }
            WM_SETFOCUS => { if let Ok(edit) = GetWindow(hwnd, GW_CHILD) { let _ = SetFocus(edit); } LRESULT(0) }
            WM_CLOSE => { push(Input::Close); LRESULT(0) }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Adds to the Windows text box: Enter sends, Esc backs out, Ctrl+Backspace takes a word, and a hint shows while it's empty.
extern "system" fn box_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let normal = |msg, wp, lp| CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(BOX_PROC.with(Cell::get)), hwnd, msg, wp, lp);
        match (msg, wp.0) {
            (WM_CHAR, 0x0D) if GetKeyState(VK_SHIFT.0 as i32) >= 0 => { push(Input::Send); LRESULT(0) }
            (WM_CHAR, 0x1B) => { push(Input::Escape); LRESULT(0) }
            (WM_CHAR, 0x7F) => {
                let end = GetWindowTextLengthW(hwnd);
                let mut text = vec![0u16; end as usize + 1];
                GetWindowTextW(hwnd, &mut text);
                normal(EM_SETSEL, WPARAM(word_start(&text[..end as usize])), LPARAM(end as isize));
                normal(WM_CLEAR, WPARAM(0), LPARAM(0))
            }
            (WM_PAINT, _) => {
                let r = normal(msg, wp, lp);
                if GetWindowTextLengthW(hwnd) == 0 {
                    let dc = GetDC(hwnd);
                    let mut area = RECT::default();
                    let _ = GetClientRect(hwnd, &mut area);
                    area.left += px(3.0);
                    SetBkMode(dc, TRANSPARENT);
                    let was = SelectObject(dc, TOOLS.with(Cell::get).body);
                    SetTextColor(dc, bgr(HINT_INK));
                    let mut hint: Vec<u16> = HINT.with(|h| h.borrow().encode_utf16().collect());
                    if !hint.is_empty() { DrawTextW(dc, &mut hint, &mut area, DT_LEFT | DT_TOP | DT_END_ELLIPSIS | DT_NOPREFIX | DT_SINGLELINE); }
                    SelectObject(dc, was);
                    ReleaseDC(hwnd, dc);
                }
                r
            }
            (WM_SETFOCUS, _) => { push(Input::Focus(true)); normal(msg, wp, lp) }
            (WM_KILLFOCUS, _) => { push(Input::Focus(false)); normal(msg, wp, lp) }
            _ => normal(msg, wp, lp),
        }
    }
}

/// Where the last word begins, counting the spaces after it.
fn word_start(text: &[u16]) -> usize {
    let blank = |c: u16| char::from_u32(c as u32).is_some_and(char::is_whitespace);
    let end = text.iter().rposition(|c| !blank(*c)).map_or(0, |i| i + 1);
    text[..end].iter().rposition(|c| blank(*c)).map_or(0, |i| i + 1)
}

// ---- where it sits ------------------------------------------------------------------------

type Area = (i32, i32, i32, i32);

/// The top-left corner for a spot: top left, top centre, top right, then the same along the bottom.
pub fn anchor(spot: u8, a: Area, size: (i32, i32), margin: i32) -> (i32, i32) {
    let x = match spot % 3 { 0 => a.0 + margin, 1 => (a.0 + a.2 - size.0) / 2, _ => a.2 - margin - size.0 };
    (x, if spot < 3 { a.1 + margin } else { a.3 - margin - size.1 })
}

/// The spot closest to where it was dropped.
pub fn nearest(at: (i32, i32), a: Area, size: (i32, i32), margin: i32) -> u8 {
    (0..SPOTS as u8).min_by_key(|s| {
        let p = anchor(*s, a, size, margin);
        let (dx, dy) = ((p.0 - at.0) as i64, (p.1 - at.1) as i64);
        dx * dx + dy * dy
    }).unwrap_or(DEFAULT_SPOT)
}

// ---- drawing ------------------------------------------------------------------------------

/// A window without a frame that's drawn pixel by pixel, so it can have any shape and see-through edges.
struct Layer { hwnd: HWND, dc: HDC, picture: HBITMAP, was: HGDIOBJ, rt: ID2D1DCRenderTarget, brush: ID2D1SolidColorBrush }

impl Layer {
    unsafe fn new(factory: &ID2D1Factory, class: PCWSTR, extra: WINDOW_EX_STYLE, owner: HWND, most: (i32, i32)) -> Result<Layer> {
        let module = GetModuleHandleW(None)?;
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: most.0, biHeight: -most.1, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,      // small, and it has to end up in memory anyway
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0, dpiY: 96.0, ..Default::default()
        };
        let rt = factory.CreateDCRenderTarget(&props)?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush = rt.CreateSolidColorBrush(&d2c(INK), None)?;
        let mut bits = std::ptr::null_mut();
        let picture = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dc = CreateCompatibleDC(None);
        let was = SelectObject(dc, picture);
        let mut layer = Layer { hwnd: HWND::default(), dc, picture, was, rt, brush };
        layer.hwnd = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | extra, class, None, WS_POPUP, 0, 0, 1, 1, owner, None, module, None)?;
        Ok(layer)
    }

    fn draw(&self, size: (i32, i32), fonts: &Fonts, k: f32, f: impl FnOnce(&Pen)) {
        unsafe {
            if self.rt.BindDC(self.dc, &RECT { left: 0, top: 0, right: size.0, bottom: size.1 }).is_err() { return; }
            self.rt.BeginDraw();
            self.rt.Clear(Some(&d2c(CLEAR)));
            f(&Pen { rt: &self.rt, brush: &self.brush, f: fonts, k, fade: Cell::new(1.0) });
            let _ = self.rt.EndDraw(None, None);
        }
    }

    /// Puts the finished picture on screen, in one go with its position and size.
    fn show(&self, at: (i32, i32), size: (i32, i32), strength: f32) {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (strength.clamp(0.0, 1.0) * 255.0).round() as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
        unsafe { let _ = UpdateLayeredWindow(self.hwnd, None, Some(&POINT { x: at.0, y: at.1 }), Some(&SIZE { cx: size.0, cy: size.1 }), self.dc, Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA); }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() { let _ = DestroyWindow(self.hwnd); }
            SelectObject(self.dc, self.was);
            let _ = DeleteObject(self.picture);
            let _ = DeleteDC(self.dc);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Below { Ideas, Wave, Talk, Who, Card }

/// A button's place on the shelf below the text: left, top, width, height.
type Chip = (f32, f32, f32, f32);

/// Places buttons this wide next to each other, on as many rows as it takes.
fn flow(widths: &[f32], left: f32, top: f32, right: f32, height: f32, gap: f32) -> Vec<Chip> {
    let (mut x, mut y) = (left, top);
    widths.iter().map(|w| {
        let w = w.min(right - left);
        if x > left && x + w > right { x = left; y += height + gap; }
        let chip = (x, y, w, height);
        x += w + gap;
        chip
    }).collect()
}

pub struct Bar {
    plate: Layer,                // before the glow, which owns it
    glow: Layer,
    hwnd: HWND,
    edit: HWND,
    tools: Tools,
    fonts: Fonts,
    pub buddy: u32,
    pub waiting: Option<Instant>,
    /// Talking to all of them. `buddy` is then the one closest by.
    pub all: bool,
    pub focused: bool,
    said: Option<Said>,
    people: Vec<Person>,         // not empty while you're choosing who to talk to
    others: usize,               // how many more there are than the list shows
    card: Option<Card>,
    look: Look,
    mic_since: Instant,
    spot: u8,
    area: Area,
    rows: i32,
    line: i32,
    at: (i32, i32),
    drag: Option<(i32, i32)>,
    glide: Option<((i32, i32), Instant)>,
    born: Instant,
    drawn: Instant,
    dirty: bool,
    empty: bool,
    room: f32,                   // height of the part below the text, on its way to `wanted`
    heat: f32,                   // how strongly the edge glows
    lit: [f32; LIT],
    levels: VecDeque<f32>,
    chips: Vec<Chip>,
    laid: Option<Below>,         // what the chips were placed for
}

impl Bar {
    pub fn new(ui: f64, buddy: u32, spot: u8, area: Area, draft: &str) -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(None)?;
            let class = |name: PCWSTR, proc: WNDPROC| -> Result<()> {
                RegisterClassW(&WNDCLASSW { lpfnWndProc: proc, hInstance: module.into(), lpszClassName: name,
                                            hIcon: LoadIconW(module, PCWSTR(1 as *const u16)).unwrap_or_default(), hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
                Ok(())
            };
            class(w!("DesklingPlate"), Some(plate_proc))?;
            class(w!("DesklingBar"), Some(bar_proc))?;
            let body = CreateFontW(-(16.0 * ui).round() as i32, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
                DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, 0, w!("Segoe UI"));
            let tools = Tools { ui, body, back: CreateSolidBrush(bgr(BACK)) };
            TOOLS.with(|t| t.set(tools));
            RAW.with(|q| q.borrow_mut().clear());
            MOUSE.with(|m| m.set((-1, -1)));
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let fonts = Fonts::new(ui as f32)?;
            let most = (px(WIDTH), px(TALLEST));
            let glow = Layer::new(&factory, w!("DesklingPlate"), WS_EX_TRANSPARENT, HWND::default(), (most.0 + 2 * px(HALO), most.1 + 2 * px(HALO)))?;
            let plate = Layer::new(&factory, w!("DesklingPlate"), WINDOW_EX_STYLE(0), glow.hwnd, most)?;
            let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED, w!("DesklingBar"), w!("Talk to a Deskling"), WS_POPUP | WS_CLIPCHILDREN, 0, 0, 10, 10, plate.hwnd, None, module, None)?;
            // From here on, dropping the bar cleans everything up.
            let now = Instant::now();
            let mut bar = Bar { glow, plate, hwnd, edit: HWND::default(), tools, fonts, buddy, waiting: None, all: false, focused: false, said: None, people: Vec::new(), others: 0, card: None, look: Look::default(), mic_since: now, spot, area,
                                rows: 1, line: 20, at: (0, 0), drag: None, glide: None, born: now, drawn: now, dirty: true, empty: true, room: 0.0, heat: 0.0, lit: [0.0; LIT],
                                levels: VecDeque::new(), chips: Vec::new(), laid: None };
            bar.lay();
            bar.room = bar.wanted();
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL) as u32);
            bar.edit = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), style, 0, 0, 10, 10, hwnd, None, module, None)?;
            BOX_PROC.with(|p| p.set(SetWindowLongPtrW(bar.edit, GWLP_WNDPROC, box_proc as *const () as usize as isize)));
            SendMessageW(bar.edit, WM_SETFONT, WPARAM(tools.body.0 as usize), LPARAM(0));
            SendMessageW(bar.edit, EM_SETLIMITTEXT, WPARAM(MAX_MESSAGE), LPARAM(0));
            SendMessageW(bar.edit, EM_SETMARGINS, WPARAM(3), LPARAM(0));
            let dc = GetDC(bar.edit);
            let was = SelectObject(dc, tools.body);
            let mut m = TEXTMETRICW::default();
            if GetTextMetricsW(dc, &mut m).as_bool() { bar.line = m.tmHeight; }
            SelectObject(dc, was);
            ReleaseDC(bar.edit, dc);
            bar.at = anchor(spot, area, bar.size(), px(MARGIN));
            bar.place(bar.at);
            bar.set_text(draft);
            for h in [bar.glow.hwnd, bar.plate.hwnd, hwnd] { let _ = ShowWindow(h, SW_SHOWNOACTIVATE); }
            Ok(bar)
        }
    }

    fn below(&self) -> Below {
        match self.look.mic {
            _ if self.card.is_some() => Below::Card,
            _ if !self.people.is_empty() => Below::Who,
            Mic::Talking | Mic::Writing => Below::Wave,
            Mic::On if self.said.is_none() => Below::Wave,
            _ if self.said.is_some() => Below::Talk,
            _ => Below::Ideas,
        }
    }

    // What's shown below the text. Each of these redraws the bar only when it really changes something.
    pub fn say(&mut self, said: Option<Said>) { self.dirty = true; self.laid = None; self.said = said; }
    pub fn add_line(&mut self, line: Option<Line>, more: bool) {
        if let Some(s) = &mut self.said { s.lines.extend(line); s.more = more; }
        self.dirty = true;
        self.laid = None;
    }
    pub fn show_card(&mut self, card: Option<Card>) {
        if card != self.card { self.card = card; self.people.clear(); self.dirty = true; self.laid = None; }
    }
    pub fn has_card(&self) -> bool { self.card.is_some() }
    pub fn choosing(&self) -> bool { !self.people.is_empty() }
    /// Opens the list of people, or closes it again when it's empty.
    pub fn show_people(&mut self, people: Vec<Person>, others: usize) {
        if people != self.people || others != self.others { self.people = people; self.others = others; self.dirty = true; self.laid = None; }
    }

    /// Works out where the buttons on the shelf go.
    fn lay(&mut self) {
        let k = self.tools.ui as f32;
        let (left, right) = (16.0 * k, (WIDTH as f32 - 16.0) * k);
        let wide = |t: &str, extra: f32| self.fonts.measure(t, &self.fonts.note, 1e5).0 + extra * k;
        let below = self.below();
        self.chips = match (below, &self.card) {
            (Below::Ideas, _) => flow(&IDEAS.map(|t| wide(t, 26.0)), left, 10.0 * k, right, 28.0 * k, 8.0 * k),
            (Below::Who, _) => flow(&self.people.iter().map(|p| wide(&p.name, 46.0)).collect::<Vec<_>>(), left, 36.0 * k, right, 30.0 * k, 7.0 * k),
            (Below::Card, Some(c)) => {
                let top = 14.0 * k + self.card_text(c) + if c.progress.is_some() { 20.0 * k } else { 0.0 } + 11.0 * k;
                flow(&c.buttons.iter().map(|t| wide(t, 34.0)).collect::<Vec<_>>(), 20.0 * k, top, right, 32.0 * k, 9.0 * k)
            }
            _ => Vec::new(),
        };
        self.laid = Some(below);
    }

    fn card_text(&self, c: &Card) -> f32 {
        let k = self.tools.ui as f32;
        self.fonts.measure(&c.text, &self.fonts.body, (WIDTH as f32 - 40.0) * k).1
    }

    fn row(&self) -> i32 { px(ROW) + (self.rows - 1) * self.line }
    /// At the bottom of the screen the answer goes above the text, so the text stays where it is.
    fn upward(&self) -> bool { self.spot >= 3 }
    fn row_top(&self) -> i32 { if self.upward() { self.room.round() as i32 } else { 0 } }
    fn size(&self) -> (i32, i32) { (px(WIDTH), self.row() + self.room.round() as i32) }

    /// Where each answer goes: its left edge, top and height. With several of them, each gets a small picture of who said it.
    fn lines(&self, said: &Said) -> Vec<(f32, f32, f32)> {
        let k = self.tools.ui as f32;
        let many = self.many(said);
        let (left, most, gap) = if many { (48.0 * k, 150.0 * k, 9.0 * k) } else { (20.0 * k, 300.0 * k, 0.0) };
        let mut y = 33.0 * k;
        said.lines.iter().map(|l| {
            let h = self.fonts.measure(&l.text, &self.fonts.body, WIDTH as f32 * k - 20.0 * k - left).1.min(most);
            let at = (left, y, h);
            y += h + gap;
            at
        }).collect()
    }
    fn many(&self, said: &Said) -> bool { said.lines.len() > 1 || (said.more && !said.lines.is_empty()) }

    /// How tall the part below the text should be.
    fn wanted(&self) -> f32 {
        let k = self.tools.ui as f32;
        let under = |room: f32| self.chips.last().map_or(40.0 * k, |c| c.1 + c.3) + room * k;
        match (self.below(), &self.said) {
            (Below::Ideas, _) => 48.0 * k,
            (Below::Wave, _) => 60.0 * k,
            (Below::Who, _) => under(if self.others > 0 { 32.0 } else { 14.0 }),
            (Below::Card, _) => under(14.0),
            (_, Some(s)) if !s.lines.is_empty() => {
                let end = self.lines(s).last().map_or(0.0, |l| l.1 + l.2);
                end + if s.more { 34.0 } else { 19.0 } * k
            }
            _ => 70.0 * k,
        }.round()
    }

    /// The text box goes over its place on the plate.
    fn place(&self, at: (i32, i32)) {
        let (x, y) = (at.0 + px(TEXT_X), at.1 + self.row_top() + (px(ROW) - self.line) / 2);
        let (w, h) = (px(TEXT_W), self.rows * self.line + 1);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND::default(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = SetWindowPos(self.edit, HWND::default(), 0, 0, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    pub fn hwnd(&self) -> HWND { self.hwnd }
    pub fn plate(&self) -> HWND { self.plate.hwnd }

    pub fn covers(&self, x: i32, y: i32) -> bool {
        let (w, h) = self.size();
        x >= self.at.0 && x < self.at.0 + w && y >= self.at.1 && y < self.at.1 + h
    }

    pub fn focus(&self) {
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.edit);
        }
    }

    /// Back above the buddies, in case something else climbed over it.
    pub fn raise(&self) {
        for h in [self.glow.hwnd, self.plate.hwnd, self.hwnd] { unsafe { let _ = SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); } }
    }

    pub fn text(&self) -> String {
        unsafe {
            let mut text = vec![0u16; GetWindowTextLengthW(self.edit) as usize + 1];
            let n = GetWindowTextW(self.edit, &mut text) as usize;
            String::from_utf16_lossy(&text[..n]).replace("\r\n", "\n")
        }
    }

    pub fn set_text(&mut self, text: &str) {
        let end = LPARAM(isize::MAX);
        unsafe {
            let _ = SetWindowTextW(self.edit, &HSTRING::from(text.replace('\n', "\r\n")));
            SendMessageW(self.edit, EM_SETSEL, WPARAM(text.encode_utf16().count() * 2), end);
        }
        self.fit();
    }

    /// Grows with the message, up to a few lines.
    fn fit(&mut self) {
        self.empty = unsafe { GetWindowTextLengthW(self.edit) } == 0;
        self.dirty = true;
        let rows = unsafe { SendMessageW(self.edit, EM_GETLINECOUNT, WPARAM(0), LPARAM(0)) }.0 as i32;
        let rows = rows.clamp(1, MAX_ROWS);
        if rows == self.rows { return; }
        self.rows = rows;
        self.settle();
        self.place(self.at);
        unsafe {
            SendMessageW(self.edit, EM_LINESCROLL, WPARAM(0), LPARAM(-1000));
            SendMessageW(self.edit, EM_SCROLLCARET, WPARAM(0), LPARAM(0));
        }
    }

    /// Stays put in its corner when its size changes.
    fn settle(&mut self) {
        if self.drag.is_none() && self.glide.is_none() { self.at = anchor(self.spot, self.area, self.size(), px(MARGIN)); }
    }

    /// Which button is at this point of the plate.
    fn zone(&self, (x, y): (i32, i32)) -> Zone {
        if x < 0 || y < 0 { return Zone::Nothing; }
        let k = self.tools.ui as f32;
        let (x, y) = (x as f32, y as f32);
        let top = self.row_top() as f32;
        for (zone, cx, r) in [(Zone::Close, CLOSE_X, 14.0), (Zone::Send, SEND_X, 20.0), (Zone::Mic, MIC_X, 20.0), (Zone::Eye, EYE_X, 20.0)] {
            if (x - cx * k).abs() <= r * k && (y - top - 28.0 * k).abs() <= r * k { return zone; }
        }
        if x >= 6.0 * k && x <= 63.0 * k && (y - top - 28.0 * k).abs() <= 22.0 * k { return Zone::Who; }
        let y = y - self.shelf_top() as f32;
        if self.laid == Some(self.below()) {
            if let Some(i) = self.chips.iter().position(|c| x >= c.0 && x <= c.0 + c.2 && y >= c.1 - 3.0 * k && y <= c.1 + c.3 + 3.0 * k) { return Zone::Chip(i); }
        }
        Zone::Nothing
    }

    fn shelf_top(&self) -> i32 { if self.upward() { 0 } else { self.row() } }

    pub fn inputs(&mut self) -> Vec<Input> {
        let raw = RAW.with(|q| std::mem::take(&mut *q.borrow_mut()));
        let mut list = Vec::with_capacity(raw.len());
        for r in raw {
            let i = match r {
                Raw::Key(i) => i,
                Raw::Up => Input::Release,
                Raw::Down(x, y) => match self.zone((x, y)) {
                    Zone::Mic => Input::Mic,
                    Zone::Send => if self.waiting.is_some() { Input::Escape } else { Input::Send },
                    Zone::Close => Input::Close,
                    Zone::Eye => Input::Eye,
                    Zone::Who => Input::Who,
                    Zone::Chip(i) => match self.below() { Below::Who => Input::Person(i), Below::Card => Input::Button(i), _ => Input::Idea(i) },
                    Zone::Nothing => Input::Press,
                },
            };
            match i {
                Input::Changed => self.fit(),
                Input::Focus(on) => self.focused = on,
                _ => {}
            }
            list.push(i);
        }
        list
    }

    /// Leaves the bar out of pictures of the screen for a moment, so it doesn't cover what you're asking about.
    pub fn hide_from_pictures(&self, hide: bool) {
        for h in [self.glow.hwnd, self.plate.hwnd, self.hwnd] { unsafe { let _ = SetWindowDisplayAffinity(h, if hide { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }); } }
    }

    pub fn moved_monitor(&mut self, area: Area) {
        self.area = area;
        self.drag = None;
        self.glide = None;
        self.settle();
        self.dirty = true;
    }

    pub fn pick_up(&mut self, cursor: (i32, i32)) {
        self.glide = None;
        self.drag = Some((cursor.0 - self.at.0, cursor.1 - self.at.1));
    }

    /// Let go: it glides to the nearest spot on the monitor it's over. Returns that spot.
    pub fn drop_it(&mut self, area_at: impl Fn(i32, i32) -> Area) -> Option<u8> {
        self.drag.take()?;
        let (w, h) = self.size();
        self.area = area_at(self.at.0 + w / 2, self.at.1 + h / 2);
        self.spot = nearest(self.at, self.area, (w, h), px(MARGIN));
        self.glide = Some((self.at, Instant::now()));
        self.dirty = true;
        Some(self.spot)
    }

    pub fn area(&self) -> Area { self.area }

    /// Called every step: moves it, plays its animations, and redraws only if something is different.
    /// `level` is how loud your voice is right now.
    pub fn update(&mut self, look: Look, level: f32, cursor: (i32, i32)) {
        if look != self.look {
            let hint = look.hint != self.look.hint;
            if hint { HINT.with(|h| h.borrow_mut().clone_from(&look.hint)); }
            if look.mic != self.look.mic { self.mic_since = Instant::now(); }
            self.look = look;
            self.dirty = true;
            if hint { unsafe { let _ = InvalidateRect(self.edit, None, true); } }
        }
        let (listening, thinking) = (self.listening(), self.waiting.is_some());
        if listening == self.levels.is_empty() { self.levels = if listening { VecDeque::from(vec![0.0; WAVE]) } else { VecDeque::new() }; }
        if self.laid != Some(self.below()) { self.lay(); self.dirty = true; }
        let since = self.drawn.elapsed();
        let hot = self.zone(MOUSE.with(Cell::get));
        let goals: [f32; LIT] = std::array::from_fn(|i| {
            let mine = match i { 0 => hot == Zone::Mic, 1 => hot == Zone::Send, 2 => hot == Zone::Close, 3 => hot == Zone::Eye, 4 => hot == Zone::Who, i => hot == Zone::Chip(i - 5) };
            f32::from(u8::from(mine))
        });
        let heat = if listening || thinking { 1.0 } else { 0.0 };
        let wanted = self.wanted();
        let appearing = self.born.elapsed().as_secs_f32() < APPEAR + 0.1;
        let resting = self.room == wanted && self.heat == heat && self.lit == goals && !appearing;
        let busy = (listening || thinking) && since >= FRAME;
        // A move only shifts the windows. Everything else needs a new picture.
        let from = self.at;
        if let Some((dx, dy)) = self.drag {
            self.at = (cursor.0 - dx, cursor.1 - dy);
        } else if let Some((start, began)) = self.glide {
            let t = (began.elapsed().as_secs_f32() / GLIDE).min(1.0);
            let end = anchor(self.spot, self.area, self.size(), px(MARGIN));
            let e = 1.0 - (1.0 - t).powi(3);
            self.at = (start.0 + ((end.0 - start.0) as f32 * e).round() as i32, start.1 + ((end.1 - start.1) as f32 * e).round() as i32);
            if t >= 1.0 { self.glide = None; }
        }
        if !self.dirty && resting && !busy {
            if self.at != from { self.shift(); }
            return;
        }
        let dt = since.as_secs_f32().min(0.034);
        self.room = ease(self.room, wanted, dt, 20.0);
        self.heat = ease(self.heat, heat, dt, 9.0);
        for (v, goal) in self.lit.iter_mut().zip(goals) { *v = ease(*v, goal, dt, 24.0); }
        if listening && busy {
            self.levels.pop_front();
            self.levels.push_back(level.clamp(0.0, 1.0));
        }
        self.drawn = Instant::now();
        self.dirty = false;
        self.settle();
        self.paint();
    }

    fn listening(&self) -> bool { matches!(self.look.mic, Mic::On | Mic::Talking | Mic::Writing) && self.waiting.is_none() }

    fn shift(&self) {
        let halo = px(HALO);
        unsafe {
            // All three in one go, so they never come apart.
            let Ok(mut d) = BeginDeferWindowPos(3) else { return };
            let text = (self.at.0 + px(TEXT_X), self.at.1 + self.row_top() + (px(ROW) - self.line) / 2);
            for (h, at) in [(self.glow.hwnd, (self.at.0 - halo, self.at.1 - halo)), (self.plate.hwnd, self.at), (self.hwnd, text)] {
                match DeferWindowPos(d, h, HWND::default(), at.0, at.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) { Ok(next) => d = next, Err(_) => return }
            }
            let _ = EndDeferWindowPos(d);
        }
    }

    fn paint(&self) {
        let k = self.tools.ui as f32;
        let size = self.size();
        let t = self.born.elapsed().as_secs_f32();
        let open = (t / APPEAR).min(1.0);
        let open = 1.0 - (1.0 - open).powi(3);
        let slide = ((1.0 - open) * 10.0 * k).round() as i32 * if self.upward() { 1 } else { -1 };
        let at = (self.at.0, self.at.1 + slide);
        let halo = px(HALO);
        let big = (size.0 + 2 * halo, size.1 + 2 * halo);
        let listening = self.listening();
        let loud = self.levels.back().copied().unwrap_or(0.0);
        let (w, h) = (size.0 as f32, size.1 as f32);
        // The light travels around the edge.
        let ring = |p: &Pen, x: f32, y: f32, a: f32| {
            let (cx, cy, turn) = (x + w / 2.0, y + h / 2.0, t * if listening { 3.4 } else { 2.2 });
            let (dx, dy) = (turn.cos() * w / 2.0, turn.sin() * w / 2.0);
            let colors = if listening { [LIVE, rgb(0xFF7A59), rgb(0xC65BFF)] } else { [ACCENT_HI, rgb(0xFF5C8A), rgb(0x9B7BFF)] };
            p.blend((cx - dx, cy - dy), (cx + dx, cy + dy), &[(0.0, alpha(colors[0], a)), (0.5, alpha(colors[1], a)), (1.0, alpha(colors[2], a))])
        };
        self.glow.draw(big, &self.fonts, k, |p| {
            let o = halo as f32;
            for i in (1..=13).rev() {
                let s = i as f32 * 2.1 * k;
                p.fill(o - s, o - s + 5.0 * k, w + 2.0 * s, h + 2.0 * s, CORNER * k + s, [0.0, 0.0, 0.0, 0.046 * (1.0 - i as f32 / 14.0)]);
            }
            if self.heat > 0.0 {
                let power = self.heat * if listening { 0.45 + 0.55 * loud } else { 0.62 + 0.14 * (t * 3.0).sin() };
                for i in 1..=9 {
                    let s = i as f32 * 2.6 * k;
                    if let Ok(b) = ring(p, o, o, 0.13 * power * (1.0 - i as f32 / 10.0)) { p.edge_with(o - s, o - s, w + 2.0 * s, h + 2.0 * s, CORNER * k + s, &b.into(), s); }
                }
            }
        });
        self.plate.draw(size, &self.fonts, k, |p| {
            p.fill(0.0, 0.0, w, h, CORNER * k, rgb(BACK));
            self.paint_row(p, t);
            let shelf = self.shelf_top() as f32;
            if self.room > 1.0 {
                let line = if self.upward() { self.room - k } else { shelf };
                p.rect(20.0 * k, line.round(), w - 40.0 * k, k.round().max(1.0), LINE);
                // It comes in as the room for it opens up.
                p.fade.set((self.room / self.wanted()).clamp(0.0, 1.0).powi(2));
                self.paint_below(p, shelf, t);
                p.fade.set(1.0);
            }
            p.edge(0.0, 0.0, w, h, CORNER * k, [1.0, 1.0, 1.0, 0.13], k);
            if self.heat > 0.0 { if let Ok(b) = ring(p, 0.0, 0.0, self.heat) { p.edge_with(0.0, 0.0, w, h, CORNER * k, &b.into(), 1.8 * k); } }
        });
        self.glow.show((at.0 - halo, at.1 - halo), big, open);
        self.plate.show(at, size, open);
        self.place(at);
        unsafe { let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), (open * 255.0) as u8, LWA_ALPHA); }
    }

    /// Who you're talking to, the text, and the buttons.
    fn paint_row(&self, p: &Pen, t: f32) {
        let k = p.k;
        let top = self.row_top() as f32;
        let mid = top + 28.0 * k;
        let coats = &self.look.coats;
        let coat = coats.first().copied().unwrap_or(ACCENT);
        let (listening, thinking) = (self.listening(), self.waiting.is_some());
        let [mic, send, close, eye, who] = [self.lit[0], self.lit[1], self.lit[2], self.lit[3], self.lit[4]];
        let who = if self.choosing() { 1.0 } else { who };
        p.shade(9.0 * k, mid - 19.0 * k, 38.0 * k, 38.0 * k, 19.0 * k, mix(RAISED, coat, 0.22 + 0.10 * who), mix(CARD, coat, 0.10 + 0.10 * who));
        p.edge(9.0 * k, mid - 19.0 * k, 38.0 * k, 38.0 * k, 19.0 * k, mix(EDGE, [1.0, 1.0, 1.0, 0.3], who), k);
        if coats.len() > 1 {
            let cell = (1.15 * k).round().max(1.0);
            for (i, (dx, dy)) in [(-8.5, -7.0), (8.5, -7.0), (0.0, 5.0)].into_iter().enumerate() {
                p.buddy(self.look.frame, i == 1, (28.0 * k + dx * k - 8.0 * cell).round(), (mid + dy * k - 5.0 * cell).round(), cell, &Coat::plain(coats[(i + 1) % coats.len()]));
            }
        } else {
            let cell = (2.0 * k).round();
            p.buddy(self.look.frame, false, (28.0 * k - 8.0 * cell).round(), (mid - 5.0 * cell - k).round(), cell, &Coat::plain(coat));
        }
        let state = if listening { LIVE } else if thinking { WAIT } else { GOOD };
        p.dot(42.5 * k, mid + 13.0 * k, 6.0 * k, rgb(BACK));
        p.dot(42.5 * k, mid + 13.0 * k, 4.0 * k, state);
        p.text(if self.choosing() { icon::UP } else { icon::DOWN }, &p.f.icon_small, 47.0 * k, mid - 9.0 * k, 18.0 * k, 18.0 * k, mix(FAINT, INK, who));

        let loud = self.levels.back().copied().unwrap_or(0.0);
        if listening {
            let beat = if self.look.mic == Mic::Writing { 0.5 + 0.5 * (t * 6.0).sin() } else { loud * 1.6 };
            p.dot(MIC_X * k, mid, (17.5 + 6.0 * beat.min(1.0)) * k, alpha(LIVE, 0.25));
            p.dot(MIC_X * k, mid, 17.0 * k, mix(LIVE, [1.0; 4], 0.12 * mic));
        } else {
            p.dot(MIC_X * k, mid, 18.0 * k, if self.look.mic == Mic::Muted { mix(alpha(LIVE, 0.22), alpha(LIVE, 0.4), mic) } else { alpha(HOVER, mic) });
        }
        let button = |cx: f32, t: &str, font, c: Color| p.text(t, font, cx * k - 18.0 * k, mid - 18.0 * k, 36.0 * k, 36.0 * k, c);
        button(MIC_X, icon::MIC, &p.f.icon, if listening { [1.0; 4] } else { mix(MUTED, INK, mic) });
        let looking = thinking && self.said.as_ref().is_some_and(|s| s.looked);
        p.dot(EYE_X * k, mid, 18.0 * k, if looking { alpha(ACCENT, 0.25) } else { alpha(HOVER, eye) });
        button(EYE_X, icon::EYE, &p.f.icon, if looking { ACCENT_HI } else { mix(MUTED, INK, eye) });
        if thinking {
            p.dot(SEND_X * k, mid, 18.0 * k, mix(RAISED, HOVER, send));
            p.fill(SEND_X * k - 5.0 * k, mid - 5.0 * k, 10.0 * k, 10.0 * k, 2.4 * k, INK);
        } else {
            let ready = !self.empty;
            if ready { p.accent((SEND_X - 18.0) * k, mid - 18.0 * k, 36.0 * k, 36.0 * k, 18.0 * k, send); } else { p.dot(SEND_X * k, mid, 18.0 * k, mix(CARD, RAISED, 0.6)); }
            button(SEND_X, icon::SEND, &p.f.icon, if ready { [1.0; 4] } else { FAINT });
        }
        p.dot(CLOSE_X * k, mid, 13.0 * k, alpha(HOVER, close));
        button(CLOSE_X, icon::CROSS, &p.f.icon_small, mix(FAINT, INK, close));
    }

    fn paint_below(&self, p: &Pen, top: f32, t: f32) {
        let k = p.k;
        let w = self.size().0 as f32;
        match self.below() {
            Below::Ideas => for (i, c) in self.chips.iter().enumerate().take(IDEAS.len()) {
                let (y, hot) = (top + c.1, self.lit[5 + i]);
                p.fill(c.0, y, c.2, c.3, c.3 / 2.0, mix(CARD, HOVER, 0.25 + 0.6 * hot));
                p.edge(c.0, y, c.2, c.3, c.3 / 2.0, EDGE, k);
                p.text(IDEAS[i], &p.f.note, c.0, y, c.2, c.3 - k, mix(MUTED, INK, hot));
            },
            Below::Who => {
                p.text("Who do you want to talk to?", &p.f.small, 20.0 * k, top + 11.0 * k, w - 40.0 * k, 18.0 * k, FAINT);
                for (i, (c, who)) in self.chips.iter().zip(&self.people).enumerate() {
                    let (y, hot) = (top + c.1, self.lit[5 + i]);
                    let coat = who.coat;
                    p.fill(c.0, y, c.2, c.3, c.3 / 2.0, mix(mix(CARD, coat, if who.picked { 0.30 } else { 0.08 }), HOVER, 0.55 * hot));
                    p.edge(c.0, y, c.2, c.3, c.3 / 2.0, if who.picked { alpha(coat, 0.9) } else { EDGE }, if who.picked { 1.4 * k } else { k });
                    let cell = (1.1 * k).round().max(1.0);
                    if who.all { p.text(icon::CREW, &p.f.icon_small, c.0 + 9.0 * k, y, 18.0 * k, c.3, mix(coat, [1.0; 4], 0.25)); }
                    else { p.buddy(0, false, (c.0 + 18.0 * k - 8.0 * cell).round(), (y + c.3 / 2.0 - 5.0 * cell).round(), cell, &Coat::plain(coat)); }
                    p.text(&who.name, &p.f.note, c.0 + 25.0 * k, y, c.2 - 31.0 * k, c.3 - k, mix(MUTED, INK, hot.max(f32::from(u8::from(who.picked)))));
                }
                if self.others > 0 {
                    let y = self.chips.last().map_or(0.0, |c| c.1 + c.3) + 8.0 * k;
                    p.text(&format!("And {} more. Right-click a buddy to talk to that one.", self.others), &p.f.small, 20.0 * k, top + y, w - 40.0 * k, 18.0 * k, FAINT);
                }
            }
            Below::Card => {
                let Some(card) = &self.card else { return };
                let tall = self.card_text(card);
                p.text(&card.text, &p.f.body, 20.0 * k, top + 14.0 * k, w - 40.0 * k, tall + 2.0, INK);
                if let Some(done) = card.progress {
                    let (y, wide) = (top + 14.0 * k + tall + 12.0 * k, w - 40.0 * k);
                    p.fill(20.0 * k, y, wide, 6.0 * k, 3.0 * k, RAISED);
                    p.accent(20.0 * k, y, (wide * done.clamp(0.0, 1.0)).max(6.0 * k), 6.0 * k, 3.0 * k, 0.3);
                }
                for (i, (c, name)) in self.chips.iter().zip(&card.buttons).enumerate() {
                    let (y, hot) = (top + c.1, self.lit[5 + i]);
                    if i == 0 && card.buttons.len() > 1 { p.accent(c.0, y, c.2, c.3, 9.0 * k, hot); } else {
                        p.fill(c.0, y, c.2, c.3, 9.0 * k, mix(RAISED, HOVER, hot));
                        p.edge(c.0, y, c.2, c.3, 9.0 * k, EDGE, k);
                    }
                    p.text(name, &p.f.note, c.0, y, c.2, c.3 - k, INK);
                }
            }
            Below::Wave if self.look.mic == Mic::Writing => {
                let slow = self.mic_since.elapsed().as_secs() >= 4;
                self.dots(p, w / 2.0 - 82.0 * k, top + 31.0 * k, t);
                p.text("Got it, one moment", &p.f.note, w / 2.0 - 45.0 * k, top + if slow { 12.0 } else { 20.0 } * k, 160.0 * k, 20.0 * k, MUTED);
                if slow { p.text("The first time can take a minute", &p.f.small, w / 2.0 - 45.0 * k, top + 31.0 * k, 240.0 * k, 18.0 * k, FAINT); }
            }
            Below::Wave => {
                // Your voice, newest in the middle and running out to both sides.
                let step = 8.0 * k;
                for i in 0..WAVE {
                    let v = self.levels.get(WAVE - 1 - i).copied().unwrap_or(0.0);
                    let far = i as f32 / WAVE as f32;
                    let idle = 2.0 + 1.6 * (t * 5.0 - i as f32 * 0.55).sin().max(0.0);
                    let tall = (idle + 34.0 * v * (1.0 - far * 0.6)) * k;
                    let c = alpha(mix(LIVE, rgb(0xC65BFF), far), 1.0 - far * 0.85);
                    for side in [-1.0f32, 1.0] {
                        if i == 0 && side < 0.0 { continue; }
                        p.fill(w / 2.0 + side * i as f32 * step - 1.6 * k, top + 30.0 * k - tall / 2.0, 3.2 * k, tall, 1.6 * k, c);
                    }
                }
            }
            Below::Talk => {
                let Some(said) = &self.said else { return };
                let trick = said.lines.iter().map(|l| l.trick.as_str()).find(|t| !t.is_empty()).unwrap_or("");
                let mut room = w - 40.0 * k;
                if !trick.is_empty() {
                    let tw = p.f.measure(trick, &p.f.tiny, 1e5).0 + 18.0 * k;
                    p.fill(w - 20.0 * k - tw, top + 11.0 * k, tw, 19.0 * k, 9.5 * k, alpha(ACCENT, 0.20));
                    p.text(trick, &p.f.tiny, w - 20.0 * k - tw, top + 11.0 * k, tw, 19.0 * k, ACCENT_HI);
                    room -= tw + 12.0 * k;
                }
                let mut left = 20.0 * k;
                if said.looked {
                    p.text(icon::EYE, &p.f.icon_small, left - 2.0 * k, top + 12.0 * k, 18.0 * k, 18.0 * k, ACCENT_HI);
                    left += 22.0 * k;
                    room -= 22.0 * k;
                }
                p.text(&p.f.short(&said.asked, &p.f.small, room), &p.f.small, left, top + 12.0 * k, room + 4.0 * k, 18.0 * k, FAINT);
                let spots = self.lines(said);
                for ((x, y, h), l) in spots.iter().zip(&said.lines) {
                    if self.many(said) {
                        let cell = (1.1 * k).round().max(1.0);
                        p.buddy(0, false, (30.0 * k - 8.0 * cell).round(), (top + y + 11.0 * k - 5.0 * cell).round(), cell, &Coat::plain(l.coat));
                    }
                    p.text(&l.text, &p.f.body, *x, top + y, w - 20.0 * k - x, h + 2.0, if l.failed { BAD } else { INK });
                }
                if said.more {
                    let y = spots.last().map_or(46.0 * k, |l| l.1 + l.2 + 18.0 * k);
                    self.dots(p, 24.0 * k, top + y, t);
                    let slow = said.lines.is_empty() && self.waiting.is_some_and(|w| w.elapsed().as_secs() >= 8);
                    if slow { p.text("Still thinking. The first time can take a minute.", &p.f.small, 64.0 * k, top + 38.0 * k, w - 84.0 * k, 18.0 * k, MUTED); }
                }
            }
        }
    }

    /// Three dots that hop in turn: someone is busy.
    fn dots(&self, p: &Pen, x: f32, y: f32, t: f32) {
        for i in 0..3 {
            let up = (t * 6.0 - i as f32 * 0.7).sin().max(0.0);
            p.dot(x + 11.0 * i as f32 * p.k, y - up * 4.0 * p.k, 3.1 * p.k, mix(FAINT, ACCENT_HI, up));
        }
    }
}

const EYE_X: f32 = 448.0;
const MIC_X: f32 = 490.0;
const SEND_X: f32 = 532.0;
const CLOSE_X: f32 = 572.0;
const WAVE: usize = 30;

impl Drop for Bar {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);     // takes the text box with it, and has to go before the plate that owns it
            let _ = DeleteObject(self.tools.body);
            let _ = DeleteObject(self.tools.back);
        }
        HINT.with(|h| h.borrow_mut().clear());
        RAW.with(|q| q.borrow_mut().clear());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Area = (0, 0, 1920, 1040);
    const S: (i32, i32) = (450, 60);

    #[test]
    fn it_opens_at_the_top_and_reaches_every_corner() {
        assert_eq!(anchor(DEFAULT_SPOT, A, S, 12), (735, 12));
        assert_eq!([0, 2, 3, 4, 5].map(|s| anchor(s, A, S, 12)), [(12, 12), (1458, 12), (12, 968), (735, 968), (1458, 968)]);
        assert_eq!(anchor(2, (1920, -200, 3840, 880), S, 12), (3378, -188), "also on a second monitor");
    }

    #[test]
    fn dropping_it_snaps_to_the_closest_spot() {
        for s in 0..SPOTS as u8 {
            let p = anchor(s, A, S, 12);
            assert_eq!(nearest(p, A, S, 12), s);
            assert_eq!(nearest((p.0 + 90, p.1 - 60), A, S, 12), s);
        }
        assert_eq!(nearest((-4000, 9000), A, S, 12), 3);
        assert_eq!(nearest((1200, 100), A, S, 12), 2);
    }

    #[test]
    fn buttons_wrap_onto_the_next_row_and_never_stick_out() {
        let c = flow(&[100.0, 100.0, 100.0, 900.0, 50.0], 10.0, 5.0, 260.0, 30.0, 8.0);
        assert_eq!(c.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(), [(10.0, 5.0), (118.0, 5.0), (10.0, 43.0), (10.0, 81.0), (10.0, 119.0)]);
        assert!(c.iter().all(|c| c.0 + c.2 <= 260.0));
        assert!(flow(&[], 0.0, 0.0, 100.0, 30.0, 8.0).is_empty());
    }

    #[test]
    fn ctrl_backspace_finds_the_last_word() {
        let f = |t: &str| word_start(&t.encode_utf16().collect::<Vec<_>>());
        assert_eq!((f("two words"), f("two words  "), f("one"), f(""), f("   "), f("a\r\nhéy 🦀")), (4, 4, 0, 0, 0, 7));
    }
}
