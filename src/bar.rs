//! The talk bar: a small window at the top of the screen for typing or speaking to a buddy.
//! Drag it and it snaps to the nearest corner or edge. It's a real window with a real Windows text box,
//! so pasting, selecting, other keyboards and Windows' voice typing all work. It only draws when something changed.
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::sprites;

pub const MAX_MESSAGE: usize = 2000;
pub const SPOTS: usize = 6;
pub const DEFAULT_SPOT: u8 = 1;       // top centre
const MAX_ROWS: i32 = 5;
/// When speaking, a pause this long sends the message.
const PAUSE: Duration = Duration::from_millis(1700);
const GLIDE: Duration = Duration::from_millis(170);

// Sizes before display scaling.
const WIDTH: f64 = 450.0;
const EDGE: f64 = 12.0;
const TEXT_X: f64 = 60.0;
const TEXT_Y: f64 = 11.0;
const FOOTER: f64 = 16.0;
const BUTTON: f64 = 34.0;

const BACK: u32 = 0x17171E;
const HOVER: u32 = 0x2C2C38;
const INK: u32 = 0xF2F2F7;
const QUIET: u32 = 0x9E9EB0;
const ACCENT: u32 = 0xD77757;
const LIVE: u32 = 0xFF4D6D;

const EM_SETSEL: u32 = 0xB1;
const EM_LINESCROLL: u32 = 0xB6;
const EM_SCROLLCARET: u32 = 0xB7;
const EM_GETLINECOUNT: u32 = 0xBA;
const EM_SETLIMITTEXT: u32 = 0xC5;
const EM_SETMARGINS: u32 = 0xD3;
const EN_CHANGE: usize = 0x300;
const WM_MOUSELEAVE: u32 = 0x2A3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input { Send, Escape, Mic, Close, Press, Release, Focus(bool), Changed }

/// Everything visible apart from the text itself. The window repaints when this changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look { pub hint: String, pub footer: String, pub face: u32, pub live: bool }

#[derive(Clone, Copy, Default, PartialEq)]
enum Spot { #[default] Nothing, Mic, Close }

#[derive(Clone, Copy, Default)]
struct Tools { ui: f64, body: HFONT, small: HFONT, icons: HFONT, back: HBRUSH }

thread_local! {
    static INPUT: RefCell<Vec<Input>> = const { RefCell::new(Vec::new()) };
    static LOOK: RefCell<Look> = RefCell::new(Look::default());
    static TOOLS: Cell<Tools> = Cell::new(Tools::default());
    static OVER: Cell<Spot> = const { Cell::new(Spot::Nothing) };
    static BOX_PROC: Cell<isize> = const { Cell::new(0) };
}

fn push(i: Input) { INPUT.with(|q| q.borrow_mut().push(i)); }

fn bgr(c: u32) -> COLORREF { COLORREF(((c & 0xFF) << 16) | (c & 0xFF00) | (c >> 16)) }

fn px(v: f64) -> i32 { (v * TOOLS.with(Cell::get).ui).round() as i32 }

fn button_at(which: Spot) -> RECT {
    let left = px(WIDTH) - px(EDGE) - px(BUTTON) * if which == Spot::Mic { 2 } else { 1 };
    RECT { left, top: px(11.0), right: left + px(BUTTON), bottom: px(11.0) + px(BUTTON) }
}

fn spot_at(x: i32, y: i32) -> Spot {
    [Spot::Mic, Spot::Close].into_iter().find(|s| { let r = button_at(*s); x >= r.left && x < r.right && y >= r.top && y < r.bottom }).unwrap_or_default()
}

unsafe fn write(dc: HDC, text: &str, font: HFONT, color: u32, mut r: RECT, how: DRAW_TEXT_FORMAT) {
    SelectObject(dc, font);
    SetTextColor(dc, bgr(color));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    if !wide.is_empty() { DrawTextW(dc, &mut wide, &mut r, how | DT_NOPREFIX | DT_SINGLELINE); }
}

unsafe fn block(dc: HDC, r: RECT, c: u32) {
    let b = CreateSolidBrush(bgr(c));
    FillRect(dc, &r, b);
    let _ = DeleteObject(b);
}

unsafe fn paint(hwnd: HWND, dc: HDC) {
    let t = TOOLS.with(Cell::get);
    let mut all = RECT::default();
    let _ = GetClientRect(hwnd, &mut all);
    FillRect(dc, &all, t.back);
    SetBkMode(dc, TRANSPARENT);
    LOOK.with(|l| {
        let l = l.borrow();
        // Whoever is listening, so you know who you're talking to.
        let cell = px(2.0).max(1);
        let dark = ((l.face >> 16 & 255) * 30 + (l.face >> 8 & 255) * 59 + (l.face & 255) * 11) / 100 < 77;
        for (col, row, value) in sprites::pixels(0, false) {
            let (x, y) = (px(16.0) + col as i32 * cell, px(18.0) + row as i32 * cell);
            block(dc, RECT { left: x, top: y, right: x + cell, bottom: y + cell }, if value != sprites::EYE { l.face } else if dark { INK } else { 0x1A1A1A });
        }
        let foot = RECT { left: px(TEXT_X), top: all.bottom - px(FOOTER + 8.0), right: px(WIDTH - EDGE), bottom: all.bottom - px(8.0) };
        write(dc, &l.footer, t.small, if l.live { LIVE } else { QUIET }, foot, DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS);
        let over = OVER.with(Cell::get);
        for (which, icon) in [(Spot::Mic, "\u{E720}"), (Spot::Close, "\u{E711}")] {
            let r = button_at(which);
            let live = which == Spot::Mic && l.live;
            if over == which || live {
                let b = CreateSolidBrush(bgr(if live { LIVE } else { HOVER }));
                let (was_brush, was_pen) = (SelectObject(dc, b), SelectObject(dc, GetStockObject(NULL_PEN)));
                let _ = RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, px(12.0), px(12.0));
                SelectObject(dc, was_brush);
                SelectObject(dc, was_pen);
                let _ = DeleteObject(b);
            }
            write(dc, icon, t.icons, if live || over == which { INK } else { QUIET }, r, DT_CENTER | DT_VCENTER);
        }
    });
}

extern "system" fn bar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = ((lp.0 & 0xFFFF) as u16 as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32);
    let hover = |s: Spot| if OVER.with(|o| o.replace(s)) != s { unsafe { let _ = InvalidateRect(hwnd, None, false); } };
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                // Drawn off screen first, so it never flickers.
                let (back, picture) = (CreateCompatibleDC(dc), CreateCompatibleBitmap(dc, r.right, r.bottom));
                let was = SelectObject(back, picture);
                paint(hwnd, back);
                let _ = BitBlt(dc, 0, 0, r.right, r.bottom, back, 0, 0, SRCCOPY);
                SelectObject(back, was);
                let _ = DeleteObject(picture);
                let _ = DeleteDC(back);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as *mut c_void);
                SetTextColor(dc, bgr(INK));
                SetBkColor(dc, bgr(BACK));
                LRESULT(TOOLS.with(Cell::get).back.0 as isize)
            }
            WM_COMMAND if (wp.0 >> 16) & 0xFFFF == EN_CHANGE => { push(Input::Changed); LRESULT(0) }
            WM_LBUTTONDOWN => {
                match spot_at(at.0, at.1) {
                    Spot::Mic => push(Input::Mic),
                    Spot::Close => push(Input::Close),
                    Spot::Nothing => { SetCapture(hwnd); push(Input::Press); }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => { let _ = ReleaseCapture(); push(Input::Release); LRESULT(0) }
            WM_MOUSEMOVE => {
                hover(spot_at(at.0, at.1));
                let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut track);
                LRESULT(0)
            }
            WM_MOUSELEAVE => { hover(Spot::Nothing); LRESULT(0) }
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
                    LOOK.with(|l| write(dc, &l.borrow().hint, TOOLS.with(Cell::get).body, QUIET, area, DT_LEFT | DT_TOP | DT_END_ELLIPSIS));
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

pub struct Bar {
    hwnd: HWND,
    edit: HWND,
    tools: Tools,
    pub buddy: u32,
    pub waiting: Option<Instant>,
    /// Windows' voice typing was started from here, so a pause sends what was said.
    pub voice: bool,
    pub focused: bool,
    changed: Instant,
    spot: u8,
    area: Area,
    rows: i32,
    line: i32,
    at: (i32, i32),
    drag: Option<(i32, i32)>,
    glide: Option<((i32, i32), Instant)>,
}

impl Bar {
    pub fn new(ui: f64, buddy: u32, spot: u8, area: Area, draft: &str) -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(bar_proc), hInstance: module.into(), lpszClassName: w!("DesklingBar"),
                                        hIcon: LoadIconW(module, PCWSTR(1 as *const u16)).unwrap_or_default(), hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
            let font = |family: PCWSTR, size: f64, weight: FONT_WEIGHT| CreateFontW(-(size * ui).round() as i32, 0, 0, 0, weight.0 as i32, 0, 0, 0,
                DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, 0, family);
            let tools = Tools { ui, body: font(w!("Segoe UI"), 15.0, FW_NORMAL), small: font(w!("Segoe UI"), 11.5, FW_SEMIBOLD),
                                icons: font(w!("Segoe MDL2 Assets"), 15.0, FW_NORMAL), back: CreateSolidBrush(bgr(BACK)) };
            TOOLS.with(|t| t.set(tools));
            INPUT.with(|q| q.borrow_mut().clear());
            let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("DesklingBar"), w!("Talk to a Deskling"), WS_POPUP | WS_CLIPCHILDREN, 0, 0, 10, 10, None, None, module, None)?;
            // From here on, dropping the bar cleans everything up.
            let mut bar = Bar { hwnd, edit: HWND::default(), tools, buddy, waiting: None, voice: false, focused: false, changed: Instant::now(), spot, area, rows: 1, line: 20, at: (0, 0), drag: None, glide: None };
            let set = |what, value: u32| { let _ = DwmSetWindowAttribute(hwnd, what, &value as *const u32 as *const c_void, 4); };
            set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
            set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0 as u32);     // Windows 11 only, square corners before that
            set(DWMWA_BORDER_COLOR, bgr(ACCENT).0);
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
            bar.at = anchor(spot, area, bar.size(), px(EDGE));
            bar.arrange();
            bar.set_text(draft);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Ok(bar)
        }
    }

    fn size(&self) -> (i32, i32) { (px(WIDTH), px(TEXT_Y) + self.rows * self.line + px(4.0 + FOOTER + 8.0)) }

    /// Puts the window and its text box where they belong for the current size.
    fn arrange(&self) {
        let (w, h) = self.size();
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, self.at.0, self.at.1, w, h, SWP_NOACTIVATE);
            let _ = SetWindowPos(self.edit, HWND::default(), px(TEXT_X), px(TEXT_Y), px(WIDTH - TEXT_X - EDGE - 2.0 * BUTTON - 6.0), self.rows * self.line + 1, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn hwnd(&self) -> HWND { self.hwnd }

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
    pub fn raise(&self) { unsafe { let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); } }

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
        let rows = unsafe { SendMessageW(self.edit, EM_GETLINECOUNT, WPARAM(0), LPARAM(0)) }.0 as i32;
        let rows = rows.clamp(1, MAX_ROWS);
        if rows == self.rows { return; }
        self.rows = rows;
        if self.drag.is_none() && self.glide.is_none() { self.at = anchor(self.spot, self.area, self.size(), px(EDGE)); }
        self.arrange();
        unsafe {
            SendMessageW(self.edit, EM_LINESCROLL, WPARAM(0), LPARAM(-1000));
            SendMessageW(self.edit, EM_SCROLLCARET, WPARAM(0), LPARAM(0));
        }
    }

    pub fn show(&self, look: Look) {
        let changed = LOOK.with(|l| { let mut l = l.borrow_mut(); let c = *l != look; *l = look; c });
        if changed {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
                let _ = InvalidateRect(self.edit, None, true);
            }
        }
    }

    pub fn inputs(&mut self) -> Vec<Input> {
        let list = INPUT.with(|q| std::mem::take(&mut *q.borrow_mut()));
        for i in &list {
            match i {
                Input::Changed => { self.changed = Instant::now(); self.fit(); }
                Input::Focus(on) => { self.focused = *on; if !on { self.voice = false; } }
                _ => {}
            }
        }
        list
    }

    /// They were talking and have stopped, so it's time to send.
    pub fn paused(&self) -> bool { self.voice && self.waiting.is_none() && self.changed.elapsed() > PAUSE && unsafe { GetWindowTextLengthW(self.edit) } > 0 }

    pub fn moved_monitor(&mut self, area: Area) {
        self.area = area;
        self.drag = None;
        self.glide = None;
        self.at = anchor(self.spot, area, self.size(), px(EDGE));
        self.arrange();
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
        self.spot = nearest(self.at, self.area, (w, h), px(EDGE));
        self.glide = Some((self.at, Instant::now()));
        Some(self.spot)
    }

    /// Moves it while it's being dragged or gliding into place.
    pub fn step(&mut self, cursor: (i32, i32)) {
        let to = if let Some((dx, dy)) = self.drag {
            (cursor.0 - dx, cursor.1 - dy)
        } else if let Some((from, began)) = self.glide {
            let t = (began.elapsed().as_secs_f64() / GLIDE.as_secs_f64()).min(1.0);
            if t >= 1.0 { self.glide = None; }
            let ease = 1.0 - (1.0 - t).powi(3);
            let end = anchor(self.spot, self.area, self.size(), px(EDGE));
            (from.0 + ((end.0 - from.0) as f64 * ease).round() as i32, from.1 + ((end.1 - from.1) as f64 * ease).round() as i32)
        } else {
            return;
        };
        if to != self.at {
            self.at = to;
            unsafe { let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, to.0, to.1, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE); }
        }
    }

    pub fn area(&self) -> Area { self.area }
}

impl Drop for Bar {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);     // takes the text box with it
            for f in [self.tools.body, self.tools.small, self.tools.icons] { let _ = DeleteObject(f); }
            let _ = DeleteObject(self.tools.back);
        }
        OVER.with(|o| o.set(Spot::Nothing));
        LOOK.with(|l| *l.borrow_mut() = Look::default());
        INPUT.with(|q| q.borrow_mut().clear());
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
    fn ctrl_backspace_finds_the_last_word() {
        let f = |t: &str| word_start(&t.encode_utf16().collect::<Vec<_>>());
        assert_eq!((f("two words"), f("two words  "), f("one"), f(""), f("   "), f("a\r\nhéy 🦀")), (4, 4, 0, 0, 0, 7));
    }
}
