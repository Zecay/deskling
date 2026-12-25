//! Clicking and typing for you. Only after you switched that on, and only while a glowing edge around your screens says so.
//!
//! What a model says is never enough on its own. This file decides what's off limits: windows where you run commands,
//! password managers, system tools, password boxes and our own windows. Buttons that buy, send or delete need your yes.
//! Esc stops it, and it lets go as soon as you use the mouse or keyboard yourself.
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{apps, spots, win};

type At = (i32, i32);

/// Written into everything we send, so your own mouse and keyboard are never mistaken for ours.
const OURS: usize = 0x4445_534B;
/// This many things in one go. After that they have to look again.
pub const AT_ONCE: usize = 4;
const LONGEST_HOLD: f32 = 8.0;
const LONGEST_WAIT: f32 = 15.0;
const LONGEST_TEXT: usize = 1500;

/// One thing to do. Places are pixels on the desktop.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// `bar` is the monitor whose taskbar it's on. That one may have slid away since.
    Click { at: At, right: bool, twice: bool, name: String, bar: Option<RECT> },
    Drag { from: At, to: At },
    Scroll { at: Option<At>, up: bool },
    Type(String),
    Keys { keys: Vec<u16>, secs: f32 },
    /// An app, by its name in the Start menu.
    Open(String),
    Wait(f32),
}

/// How it went.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Done,
    /// You pressed something or moved the mouse, or it was stopped.
    Interrupted,
    /// It can't be done like this, so they have to find another way.
    /// The number says how many parts of it did happen.
    Refused(String, usize),
    /// Only you can do this, such as typing a password.
    Yours(String),
    /// This needs your yes first. `left` is what's still to do.
    Ask { what: String, left: Vec<Act> },
}

enum No { Stop, Cant(String), Yours(String), Ask(String) }

fn cant<T>(why: &str) -> Result<T, No> { Err(No::Cant(why.into())) }

// ---- what's off limits ----------------------------------------------------------------------

/// Programs nobody but you touches: where commands are run, where passwords are, and what keeps Windows safe.
const PRIVATE: [&str; 36] = [
    "cmd", "powershell", "pwsh", "powershell_ise", "windowsterminal", "openconsole", "conhost", "wsl", "wslhost", "bash", "mintty", "alacritty", "wezterm-gui", "hyper", "tabby", "putty",
    "regedit", "mmc", "taskmgr", "consent", "credentialuibroker", "logonui", "sechealthui", "securityhealthsystray", "msiexec",
    "1password", "bitwarden", "keepass", "keepassxc", "lastpass", "dashlane", "protonpass", "nordpass", "enpass", "claude", "deskling",
];

/// Typing one of these into the Start menu would run commands.
const COMMANDS: [&str; 15] = ["cmd", "powershell", "pwsh", "wscript", "cscript", "mshta", "rundll32", "regsvr32", "regedit", "reg", "msiexec", "certutil", "bitsadmin", "schtasks", "taskkill"];

/// Buttons with one of these words need your yes: they cost money, tell other people something, or can't be undone.
const SERIOUS: [&str; 76] = [
    "buy", "purchase", "pay", "order", "checkout", "subscribe", "donate", "bid", "sell", "trade", "transfer", "withdraw", "gift",
    "send", "post", "publish", "tweet", "reply", "comment", "share", "submit", "invite", "call",
    "delete", "remove", "erase", "clear", "discard", "overwrite", "replace", "uninstall", "format", "reset", "restore", "unfriend", "unfollow", "block", "report", "leave", "deactivate",
    "accept", "agree", "allow", "grant", "authorize", "approve", "confirm", "install", "download", "restart", "shutdown", "logout", "signout",
    "compra", "acquista", "paga", "ordina", "abbonati", "invia", "pubblica", "condividi", "elimina", "rimuovi", "cancella", "accetta", "consenti", "conferma", "installa", "disinstalla", "scarica",
    "kaufen", "senden", "löschen", "comprar", "enviar", "eliminar",
];

fn off_limits(window: isize) -> Option<String> {
    if window == 0 { return None; }
    if win::is_ours(window) { return Some("that's one of Deskling's own windows, and only they may use those".into()); }
    let exe = win::program_of(window);
    let private = win::is_terminal(HWND(window as *mut _)) || PRIVATE.contains(&exe.trim_end_matches(".exe"));
    private.then(|| format!("{} is off limits, for safety", if exe.is_empty() { "that window" } else { exe.trim_end_matches(".exe") }))
}

/// Whether a button with this name needs a yes. Long names are sentences or titles, not buttons.
fn serious(name: &str) -> bool {
    let low = name.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.len() > 6 { return false; }
    let pair = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);
    let price = low.contains(['€', '$', '£', '¥']) && low.contains(|c: char| c.is_ascii_digit());
    price || words.iter().any(|w| SERIOUS.contains(w)) || pair("sign", "out") || pair("log", "out") || pair("shut", "down") || pair("check", "out") || pair("don", "t")
}

/// A box where you write to other people.
fn is_chat(name: &str) -> bool {
    let low = name.to_lowercase();
    ["message", "reply", "comment", "chat", "write a post", "what's happening", "messaggio", "rispondi", "commento", "nachricht", "mensaje"].iter().any(|w| low.contains(w))
}

fn runs_commands(text: &str) -> bool {
    let low = text.trim().trim_matches('"').to_lowercase();
    if low.starts_with("\\\\") || [".exe", ".bat", ".cmd", ".ps1", ".msi", ".vbs", ".scr", ".lnk", ".hta", ".jar"].iter().any(|e| low.ends_with(e)) { return true; }
    let first = text.split_whitespace().next().unwrap_or("").trim_matches(['"', '\'']).to_lowercase();
    let first = first.rsplit(['\\', '/']).next().unwrap_or("");
    COMMANDS.contains(&first.trim_end_matches(".exe"))
}

/// Turns "enter", "ctrl+a" or "w+d" into keys. Shortcuts that could do real harm aren't there.
pub fn keys(text: &str) -> Result<Vec<u16>, String> {
    let no = || Err(format!("they may not press \"{}\"", text.trim()));
    let mut list: Vec<u16> = Vec::new();
    for name in text.to_lowercase().split(['+', ' ']).map(str::trim).filter(|n| !n.is_empty()) {
        let k = match name {
            "enter" | "return" => VK_RETURN, "tab" => VK_TAB, "esc" | "escape" => VK_ESCAPE, "space" | "spacebar" => VK_SPACE, "backspace" => VK_BACK, "delete" | "del" => VK_DELETE,
            "up" | "arrowup" | "uparrow" => VK_UP, "down" | "arrowdown" | "downarrow" => VK_DOWN, "left" | "arrowleft" | "leftarrow" => VK_LEFT, "right" | "arrowright" | "rightarrow" => VK_RIGHT,
            "home" => VK_HOME, "end" => VK_END, "pageup" | "pgup" => VK_PRIOR, "pagedown" | "pgdn" => VK_NEXT,
            "ctrl" | "control" => VK_CONTROL, "shift" => VK_SHIFT, "alt" => VK_MENU, "win" | "windows" | "start" | "super" => VK_LWIN,
            n if n.len() == 1 && n.as_bytes()[0].is_ascii_alphanumeric() => VIRTUAL_KEY(n.as_bytes()[0].to_ascii_uppercase() as u16),
            n if n.starts_with('f') && n[1..].parse::<u16>().is_ok_and(|n| (1..=12).contains(&n)) => VIRTUAL_KEY(VK_F1.0 + n[1..].parse::<u16>().unwrap_or(1) - 1),
            _ => return no(),
        };
        if !list.contains(&k.0) { list.push(k.0); }
    }
    let has = |k: VIRTUAL_KEY| list.contains(&k.0);
    let plain: Vec<u16> = list.iter().copied().filter(|k| ![VK_CONTROL.0, VK_SHIFT.0, VK_MENU.0, VK_LWIN.0].contains(k)).collect();
    let fine = match (has(VK_LWIN), has(VK_MENU), has(VK_CONTROL)) {
        _ if list.is_empty() || plain.len() > 3 => false,
        (true, _, _) => list.len() == 1,                                                                   // only the Start menu
        (_, true, true) => false,
        (_, true, _) => plain.len() == 1 && [VK_TAB, VK_LEFT, VK_RIGHT].iter().any(|k| k.0 == plain[0]),     // not Alt+F4
        // Not Shift+Delete, which skips the recycle bin, and not Ctrl+V: who knows what's on your clipboard.
        (_, _, true) => plain.is_empty() || (plain.len() == 1 && (b"ACXZYFSTNLBIU".iter().any(|k| *k as u16 == plain[0]) || [VK_TAB, VK_HOME, VK_END, VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN].iter().any(|k| k.0 == plain[0]))),
        _ => !(has(VK_SHIFT) && has(VK_DELETE)),
    };
    if fine { Ok(list) } else { no() }
}

// ---- noticing you -----------------------------------------------------------------------------

static ESC: AtomicBool = AtomicBool::new(false);
static TOOK: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU32 = AtomicU32::new(0);
static SINCE: AtomicU32 = AtomicU32::new(0);
static MOVED: AtomicI32 = AtomicI32::new(0);
/// A bumped desk isn't someone taking over.
const TOOK_OVER: i32 = 40;

/// Whether Esc was pressed since the last time this was asked.
pub fn escaped() -> bool { ESC.swap(false, Ordering::Relaxed) }
/// Whether you took over while something was being done.
fn taken() -> bool { TOOK.load(Ordering::Relaxed) || ESC.load(Ordering::Relaxed) }
/// Seconds since you last used the mouse or keyboard yourself.
pub fn calm() -> f32 { unsafe { GetTickCount() }.wrapping_sub(LAST.load(Ordering::Relaxed)) as f32 / 1000.0 }

/// Tells your own mouse and keyboard apart from ours. It only runs while they use your PC, and keeps nothing.
pub struct Watch(u32);

impl Watch {
    pub fn new() -> Option<Watch> {
        for f in [&ESC, &TOOK] { f.store(false, Ordering::Relaxed); }
        let (tell, ready) = channel();
        std::thread::spawn(move || unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return };
            let hooks = [SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0), SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0)];
            if hooks.iter().all(Result::is_ok) && tell.send(GetCurrentThreadId()).is_ok() {
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
            }
            for h in hooks.into_iter().flatten() { let _ = UnhookWindowsHookEx(h); }
        });
        ready.recv_timeout(Duration::from_secs(2)).ok().map(Watch)
    }
}

impl Drop for Watch { fn drop(&mut self) { unsafe { let _ = PostThreadMessageW(self.0, WM_QUIT, WPARAM(0), LPARAM(0)); } } }

fn you(took: bool) {
    LAST.store(unsafe { GetTickCount() }, Ordering::Relaxed);
    if took && BUSY.load(Ordering::Relaxed) { TOOK.store(true, Ordering::Relaxed); }
}

unsafe extern "system" fn on_mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let m = &*(lp.0 as *const MSLLHOOKSTRUCT);
        if m.dwExtraInfo != OURS {
            if wp.0 as u32 == WM_MOUSEMOVE {
                // Only what your hand adds counts, because they move the same pointer.
                let (now, c) = (GetTickCount(), win::cursor());
                if now.wrapping_sub(SINCE.load(Ordering::Relaxed)) > 700 { SINCE.store(now, Ordering::Relaxed); MOVED.store(0, Ordering::Relaxed); }
                let far = (m.pt.x - c.0).abs() + (m.pt.y - c.1).abs();
                you(MOVED.fetch_add(far, Ordering::Relaxed) + far > TOOK_OVER);
            } else { you(true); }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo != OURS {
            // Your Esc is meant for us, so the app you're in doesn't get it.
            if k.vkCode == VK_ESCAPE.0 as u32 { ESC.store(true, Ordering::Relaxed); return LRESULT(1); }
            you(wp.0 as u32 == WM_KEYDOWN || wp.0 as u32 == WM_SYSKEYDOWN);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

// ---- doing it ------------------------------------------------------------------------------------

/// What they're doing right now, on a thread of its own. Dropping it stops it.
pub struct Job { stop: Arc<AtomicBool>, end: Receiver<End> }

impl Job {
    /// You already said yes to the first `sure` of them. `back` is the window to type in when one of ours is in front.
    pub fn new(acts: Vec<Act>, sure: usize, back: isize) -> Job {
        let (tell, end) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        TOOK.store(false, Ordering::Relaxed);
        BUSY.store(true, Ordering::Relaxed);
        std::thread::spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let end = run(&acts, sure, back, &flag);
            BUSY.store(false, Ordering::Relaxed);
            let _ = tell.send(end);
            if com { unsafe { CoUninitialize(); } }
        });
        Job { stop, end }
    }

    pub fn poll(&self) -> Option<End> {
        match self.end.try_recv() { Ok(e) => Some(e), Err(TryRecvError::Empty) => None, Err(TryRecvError::Disconnected) => Some(End::Interrupted) }
    }
}

impl Drop for Job {
    /// Waits a moment, so no key or button stays down.
    fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); let _ = self.end.recv_timeout(Duration::from_millis(300)); }
}

/// The place they can't get to, because our own talk bar is over it. It then moves aside.
pub fn in_the_way() -> Option<At> { WAY.lock().ok()?.take() }
static WAY: Mutex<Option<At>> = Mutex::new(None);

fn run(acts: &[Act], sure: usize, back: isize, stop: &AtomicBool) -> End {
    for (i, act) in acts.iter().enumerate() {
        let r = rest(if i == 0 { 0.0 } else { 0.18 }, stop).and_then(|()| act_out(act, i < sure, back, stop));
        match r {
            Ok(()) => {}
            Err(No::Stop) => return End::Interrupted,
            Err(No::Cant(why)) => return End::Refused(why, i),
            Err(No::Yours(what)) => return End::Yours(what),
            Err(No::Ask(what)) => return End::Ask { what, left: acts[i..].to_vec() },
        }
    }
    End::Done
}

/// Waits, but not a moment longer once it has to stop.
fn rest(secs: f32, stop: &AtomicBool) -> Result<(), No> {
    let end = Instant::now() + Duration::from_secs_f32(secs.clamp(0.0, LONGEST_WAIT));
    loop {
        if stop.load(Ordering::Relaxed) || taken() { return Err(No::Stop); }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() { return Ok(()); }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

fn act_out(act: &Act, sure: bool, back: isize, stop: &AtomicBool) -> Result<(), No> {
    match act {
        Act::Click { at, right, twice, name, bar } => {
            if let Some(area) = bar { show_taskbar(*at, area, stop)?; }
            free(*at, stop)?;
            if !sure {
                let there = spots::at_point(at.0, at.1).map(|t| t.name).unwrap_or_default();
                let names = [there, name.clone()];
                if let Some(n) = names.iter().find(|n| serious(n) || runs_commands(n)) { return Err(No::Ask(format!("click \"{n}\""))); }
            }
            glide(*at, stop)?;
            free(*at, stop)?;        // something may have opened there in the meantime
            let button = if *right { (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP) } else { (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP) };
            for n in 0..if *twice { 2 } else { 1 } {
                if n > 0 { rest(0.07, stop)?; }
                let _held = Held::button(button)?;
                std::thread::sleep(Duration::from_millis(45));
            }
            Ok(())
        }
        Act::Drag { from, to } => {
            free(*from, stop)?;
            free(*to, stop)?;
            glide(*from, stop)?;
            let _held = Held::button((MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP))?;
            rest(0.12, stop)?;
            glide(*to, stop)?;
            rest(0.12, stop)
        }
        Act::Scroll { at, up } => {
            let at = at.unwrap_or_else(win::cursor);
            free(at, stop)?;
            glide(at, stop)?;
            for _ in 0..5 { send(&[mouse(MOUSEEVENTF_WHEEL, (0, 0), if *up { 120 } else { -120 })])?; rest(0.04, stop)?; }
            Ok(())
        }
        Act::Type(text) => {
            may_type(back, stop)?;
            may_write(text, &spots::focused().unwrap_or_default())?;
            for unit in text.chars().filter(|c| !c.is_control()).take(LONGEST_TEXT).collect::<String>().encode_utf16() {
                let key = |up: bool| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: unit, dwFlags: if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE }, time: 0, dwExtraInfo: OURS } } };
                send(&[key(false), key(true)])?;
                rest(0.012, stop)?;
            }
            Ok(())
        }
        Act::Keys { keys, .. } if keys[..] == [VK_LWIN.0] => open_start(stop),
        Act::Keys { keys, secs } => {
            may_type(back, stop)?;
            let enter = keys.contains(&VK_RETURN.0);
            // Letters, one key at a time, are writing too.
            let letters: String = if keys.contains(&VK_CONTROL.0) { String::new() } else { keys.iter().filter_map(|k| u8::try_from(*k).ok()).filter(u8::is_ascii_alphanumeric).map(char::from).collect() };
            if !letters.is_empty() { may_write(&letters, &spots::focused().unwrap_or_default())?; }
            if keys.contains(&VK_DELETE.0) && !sure && !spots::focused().is_some_and(|t| !t.text.is_empty()) && win::program_of(unsafe { GetForegroundWindow() }.0 as isize) == "explorer.exe" {
                return Err(No::Ask("delete what's selected".into()));
            }
            if enter || keys.contains(&VK_SPACE.0) {
                let t = spots::focused().unwrap_or_default();
                if is_terminal(&t) { return cant(TERMINAL); }
                if enter && !t.text.contains('\n') && runs_commands(&t.text) { return cant(COMMAND); }
                if !sure && t.button && serious(&t.name) { return Err(No::Ask(format!("press \"{}\"", t.name))); }
                // Enter in there tells other people something.
                if !sure && !t.button && keys.contains(&VK_RETURN.0) && is_chat(&t.name) { return Err(No::Ask("send that message".into())); }
            }
            let _held = Held::keys(keys)?;
            rest(secs.clamp(0.04, LONGEST_HOLD), stop)
        }
        Act::Open(name) => open(name, sure, stop),
        Act::Wait(secs) => rest(*secs, stop),
    }
}

const COMMAND: &str = "they may not type commands or start programs by their file name";
const TERMINAL: &str = "command windows are off limits, for safety";

/// The terminal inside of an editor.
fn is_terminal(t: &spots::There) -> bool { t.name.to_lowercase().starts_with("terminal") }

/// Whether this may be written where the text cursor is. What's there already counts too, so a command can't be typed in two halves.
fn may_write(text: &str, there: &spots::There) -> Result<(), No> {
    if there.password { return Err(No::Yours("That's a password box, so please type it yourself. Then press Go on.".into())); }
    if is_terminal(there) { return cant(TERMINAL); }
    if runs_commands(text) || (!there.text.contains('\n') && runs_commands(&format!("{}{text}", there.text))) { return cant(COMMAND); }
    Ok(())
}

/// Makes sure that what's there may be clicked. Our own bar gets a moment to move aside.
fn free(at: At, stop: &AtomicBool) -> Result<(), No> {
    let began = Instant::now();
    loop {
        let there = win::window_at(at.0, at.1);
        if there != 0 && win::is_ours(there) && began.elapsed() < Duration::from_millis(1500) {
            if let Ok(mut w) = WAY.lock() { *w = Some(at); }
            rest(0.05, stop)?;
            continue;
        }
        return off_limits(there).map_or(Ok(()), |why| Err(No::Cant(why)));
    }
}

fn front() -> isize { unsafe { GetForegroundWindow() }.0 as isize }

/// The Start menu opens over anything, so it doesn't matter which window is in front. What comes next is typed there, so it
/// has to be open first.
fn open_start(stop: &AtomicBool) -> Result<(), No> {
    let was = front();
    // Pressing it once more would close it.
    if was != 0 && ["startmenuexperiencehost.exe", "searchhost.exe", "searchapp.exe"].contains(&win::program_of(was).as_str()) { return Ok(()); }
    drop(Held::keys(&[VK_LWIN.0])?);
    let began = Instant::now();
    while front() == was {
        if began.elapsed() > Duration::from_millis(2000) { return cant("the Start menu didn't open. To open an app, use [open its name] instead"); }
        rest(0.05, stop)?;
    }
    rest(0.25, stop)
}

/// Opens an app that's in the Start menu, and waits for its window.
fn open(name: &str, sure: bool, stop: &AtomicBool) -> Result<(), No> {
    let list = apps::all();
    let Some(app) = apps::find(&list, name) else {
        let near = apps::alike(&list, name);
        let near = if near.is_empty() { String::new() } else { format!(". There's {}", near.join(", ")) };
        return Err(No::Cant(format!("no app called \"{name}\" is installed on this PC{near}")));
    };
    if !may_open(app) { return Err(No::Cant(format!("{} is off limits, for safety", app.name))); }
    if !sure && serious(&app.name) { return Err(No::Ask(format!("open \"{}\"", app.name))); }
    rest(0.0, stop)?;
    let (was, there) = (front(), win::app_windows());
    if !apps::open(app) { return Err(No::Cant(format!("Windows couldn't open {}", app.name))); }
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(6) {
        rest(0.1, stop)?;
        if let Some(new) = win::app_windows().into_iter().find(|w| !there.contains(w)) {
            rest(0.6, stop)?;
            if front() != new { win::bring_up(new); }
            break;
        }
        // It was open already and only came to the front.
        if front() != was && front() != 0 && !win::is_ours(front()) { break; }
    }
    rest(0.4, stop)
}

/// Only real apps: no terminals, scripts, system tools or password managers.
fn may_open(app: &apps::App) -> bool {
    let file = app.target.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    let (stem, kind) = file.rsplit_once('.').unwrap_or((&file, ""));
    let closed = |t: &str| PRIVATE.contains(&t) || COMMANDS.contains(&t);
    let id: String = app.id.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    let words: Vec<String> = app.name.split(|c: char| !c.is_alphanumeric()).map(str::to_lowercase).collect();
    let last = app.id.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    !closed(stem) && !closed(last.trim_end_matches(".exe")) && !words.iter().any(|w| closed(w)) && (kind.is_empty() || ["exe", "url"].contains(&kind))
        && !["terminal", "powershell", "commandprompt", "ubuntu", "debian", "bitwarden", "keepass", "1password", "lastpass", "dashlane", "protonpass", "nordpass", "enpass"].iter().any(|b| id.contains(b) || words.concat().contains(b))
}

/// A taskbar that hides itself comes back for a pointer at the very edge of the screen.
fn show_taskbar(at: At, area: &RECT, stop: &AtomicBool) -> Result<(), No> {
    if win::taskbar_shown(*area).is_some() { return Ok(()); }
    glide((at.0, if at.1 > (area.top + area.bottom) / 2 { area.bottom - 1 } else { area.top }), stop)?;
    let began = Instant::now();
    while win::taskbar_shown(*area).is_none() && began.elapsed() < Duration::from_millis(1500) { rest(0.05, stop)?; }
    rest(0.2, stop)
}

fn may_type(back: isize, stop: &AtomicBool) -> Result<(), No> {
    if (front() == 0 || win::is_ours(front())) && back != 0 && off_limits(back).is_none() {
        unsafe { let _ = SetForegroundWindow(HWND(back as *mut _)); }
        rest(0.2, stop)?;
    }
    // One of ours in front, over a window that's off limits: that one is the reason.
    let why = off_limits(front()).map(|why| if win::is_ours(front()) { off_limits(back).unwrap_or(why) } else { why });
    why.map_or(Ok(()), |why| Err(No::Cant(format!("{why}, and that's the window in front. First click the one you want to type in, or use [open its name] to open an app"))))
}

/// Moves the pointer there the way a hand would, so you can follow it.
fn glide(to: At, stop: &AtomicBool) -> Result<(), No> {
    let from = win::cursor();
    let far = ((to.0 - from.0) as f32).hypot((to.1 - from.1) as f32);
    let steps = (far / 45.0).clamp(4.0, 26.0) as i32;
    for n in 1..=steps {
        let t = n as f32 / steps as f32;
        let t = t * t * (3.0 - 2.0 * t);
        let at = |a: i32, b: i32| a + ((b - a) as f32 * t).round() as i32;
        send(&[mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, whole((at(from.0, to.0), at(from.1, to.1)), win::virtual_screen()), 0)])?;
        rest(0.012, stop)?;
    }
    rest(0.08, stop)
}

/// Windows wants places as parts of 65535, over all monitors together.
fn whole(p: At, (l, t, r, b): (i32, i32, i32, i32)) -> At {
    let part = |v: i32, from: i32, size: i32| (((v - from) as i64 * 65536 + 32768) / size.max(1) as i64).clamp(0, 65535) as i32;
    (part(p.0, l, r - l), part(p.1, t, b - t))
}

fn mouse(what: MOUSE_EVENT_FLAGS, at: At, wheel: i32) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: at.0, dy: at.1, mouseData: wheel as u32, dwFlags: what, time: 0, dwExtraInfo: OURS } } }
}

fn key(k: u16, up: bool) -> INPUT {
    let far = [VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_DELETE, VK_LWIN].iter().any(|f| f.0 == k);
    let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS::default() };
    if far { flags |= KEYEVENTF_EXTENDEDKEY; }
    // Games look at the place on the keyboard instead of the letter.
    let scan = unsafe { MapVirtualKeyW(k as u32, MAPVK_VK_TO_VSC) } as u16;
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(k), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: OURS } } }
}

fn send(list: &[INPUT]) -> Result<(), No> {
    let sent = unsafe { SendInput(list, std::mem::size_of::<INPUT>() as i32) } as usize;
    if sent == list.len() { Ok(()) } else { cant("Windows didn't let them do that") }
}

/// Keys or a button that are down. They always come up again, also when it's stopped halfway.
struct Held(Vec<INPUT>);

impl Held {
    fn button(b: (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS)) -> Result<Held, No> { send(&[mouse(b.0, (0, 0), 0)])?; Ok(Held(vec![mouse(b.1, (0, 0), 0)])) }
    fn keys(k: &[u16]) -> Result<Held, No> {
        send(&k.iter().map(|k| key(*k, false)).collect::<Vec<_>>())?;
        Ok(Held(k.iter().rev().map(|k| key(*k, true)).collect()))
    }
}

impl Drop for Held { fn drop(&mut self) { let _ = send(&self.0); } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "really opens Character Map"]
    fn an_app_really_opens() {
        let (there, began) = (win::app_windows(), Instant::now());
        let went = open("character map", false, &AtomicBool::new(false)).is_ok();
        let new: Vec<String> = win::app_windows().into_iter().filter(|w| !there.contains(w)).map(win::program_of).collect();
        println!("went {went} in {:?}, new windows {new:?}", began.elapsed());
        assert!(went && new.contains(&"charmap.exe".to_string()));
    }

    #[test]
    fn only_real_apps_can_be_opened() {
        let app = |name: &str, id: &str, target: &str| apps::App { name: name.into(), id: id.into(), target: target.into() };
        for a in [app("Roblox Player", "roblox-player", r"C:\Users\me\AppData\Local\Roblox\Versions\version-1\RobloxPlayerBeta.exe"), app("Paint", "Microsoft.Paint_8wekyb3d8bbwe!App", ""),
            app("My Game", "{7C5A40EF}\\My Game.url", "steam://rungameid/1.url"), app("Microsoft Edge", "MSEdge", r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe")] { assert!(may_open(&a), "{}", a.name); }
        for a in [app("Command Prompt", "{1AC14E77}\\cmd.exe", r"C:\Windows\system32\cmd.exe"), app("Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", ""), app("Windows PowerShell", "{1AC14E77}\\WindowsPowerShell\\v1.0\\powershell.exe", ""),
            app("Registry Editor", "{F38BF404}\\regedit.exe", ""), app("Handy tool", "tool", r"C:\tools\clean.bat"), app("Dev Prompt", "x", r"C:\Windows\System32\cmd.exe"), app("Bitwarden", "com.bitwarden.desktop", r"C:\b\Bitwarden.exe"), app("Git Bash", "git", r"C:\Git\git-bash.exe"), app("Claude", "Claude_pzs8sxrjxfjjc!Claude", "")] { assert!(!may_open(&a), "{}", a.name); }
    }

    #[test]
    fn only_harmless_keys_can_be_pressed() {
        for (text, n) in [("enter", 1), ("Ctrl+A", 2), ("w", 1), ("w+d", 2), ("shift+w", 2), ("space", 1), ("win", 1), ("alt+tab", 2), ("ctrl + shift + t", 3), ("F5", 1), ("page down", 0), ("pagedown", 1)] {
            assert_eq!(keys(text).map_or(0, |k| k.len()), n, "{text}");
        }
        for text in ["win+r", "win+x", "alt+f4", "ctrl+alt+delete", "ctrl+shift+esc", "ctrl+v", "ctrl+w", "shift+delete", "alt", "printscreen", "", "f13", "a+b+c+d", "ctrl+alt+t"] { assert!(keys(text).is_err(), "{text}"); }
    }

    #[test]
    fn serious_buttons_need_a_yes() {
        for name in ["Buy", "Buy now", "Place order", "Send message", "Delete", "Don't save", "Sign out", "Accept all", "Invia", "R$ 25", "€ 4,99", "Install"] { assert!(serious(name), "{name}"); }
        for name in ["Play", "Search", "Home", "Save", "Next", "Friends (285)", "", "882", "How to delete a file you no longer need on Windows"] { assert!(!serious(name), "{name}"); }
    }

    #[test]
    fn commands_are_never_typed() {
        for text in ["powershell -c rm x", "cmd", "C:\\Windows\\System32\\cmd.exe /c del", "\"mshta\" http://x", "\\\\evil\\share\\x", "C:\\new\\setup.exe"] { assert!(runs_commands(text), "{text}"); }
        for text in ["roblox", "roblox.com", "hello there", "command centre", ""] { assert!(!runs_commands(text), "{text}"); }
        // Nor in two halves, one letter at a time, or into a password box or an editor's terminal.
        let there = |name: &str, text: &str, password| spots::There { name: name.into(), text: text.into(), password, button: false };
        assert!(matches!(may_write("shell -c rm x", &there("Search", "power", false)), Err(No::Cant(_))));
        assert!(matches!(may_write("D", &there("Search", "cm", false)), Err(No::Cant(_))));
        assert!(matches!(may_write("W", &there("Password", "", true)), Err(No::Yours(_))));
        assert!(matches!(may_write("dir", &there("Terminal 1, bash", "", false)), Err(No::Cant(_))));
        assert!(may_write("shell games", &there("Search", "", false)).is_ok() && may_write("W", &there("", "", false)).is_ok());
    }

    #[test]
    fn places_end_up_on_the_right_monitor() {
        let desk = (-1920, 0, 1920, 1080);
        // Windows turns it back like this.
        let back = |p: At| (p.0 as i64 * 3840 / 65536 - 1920, p.1 as i64 * 1080 / 65536);
        for p in [(-1920, 0), (-1, 5), (0, 540), (960, 1079), (1919, 1079)] { assert_eq!(back(whole(p, desk)), (p.0 as i64, p.1 as i64)); }
    }

    #[test]
    fn our_own_windows_are_off_limits() { assert!(off_limits(0).is_none()); }
}
