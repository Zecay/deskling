//! The Win32 calls for the world around the buddies: screen, taskbar, windows, cursor and input.
use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        let (l, t) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        (l, t, l + GetSystemMetrics(SM_CXVIRTUALSCREEN), t + GetSystemMetrics(SM_CYVIRTUALSCREEN))
    }
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe { let _ = GetCursorPos(&mut p); }
    (p.x, p.y)
}

pub fn left_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

pub fn any_button_down() -> bool {
    unsafe { ((GetAsyncKeyState(VK_LBUTTON.0 as i32) | GetAsyncKeyState(VK_RBUTTON.0 as i32)) as u16 & 0x8000) != 0 }
}

/// (tick of the last input anywhere, seconds since then). Windows only says *that* input happened,
/// never what it was, so this can't see which keys are pressed.
pub fn last_input() -> (u32, f64) {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut info).as_bool() { return (0, 0.0); }
        (info.dwTime, GetTickCount().wrapping_sub(info.dwTime) as f64 / 1000.0)
    }
}

/// A game that uses the whole screen in its own way. It may not even show anything on top of it, so clicks are always for the game.
pub fn game_runs() -> bool { unsafe { SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN) } }

/// The app in front hides the pointer, like a game you look around in with the mouse. (With touch or a pen it's only "suppressed".)
pub fn pointer_hidden() -> bool {
    let mut c = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    unsafe { GetCursorInfo(&mut c).is_ok() && c.flags.0 == 0 }
}

/// The window that fills this whole monitor, the taskbar's place too, unless the taskbar is in front of it.
pub fn filled(area: (i32, i32, i32, i32)) -> Option<isize> {
    let area = RECT { left: area.0, top: area.1, right: area.2, bottom: area.3 };
    let mut full = None;
    front_to_back(|w, r| {
        if matches!(class_name(w).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") { return !center_in(r, &area); }
        if r.left > area.left || r.top > area.top || r.right < area.right || r.bottom < area.bottom || see_through(w) { return true; }
        // While the taskbar hides itself, a maximized window is just as big. But that's still an ordinary window.
        full = unsafe { !IsZoomed(w).as_bool() }.then_some(w.0 as isize);
        false
    });
    full
}

/// Is `window` somewhere behind `front`?
pub fn is_behind(window: isize, front: isize) -> bool {
    unsafe {
        let mut above = GetWindow(HWND(window as *mut c_void), GW_HWNDPREV);
        for _ in 0..MOST_WINDOWS {
            let Ok(w) = above else { break };
            if w.0.is_null() { break; }
            if w.0 as isize == front { return true; }
            above = GetWindow(w, GW_HWNDPREV);
        }
    }
    false
}

/// The desktop itself, and overlays of other apps, are as big as the screen too, but they don't hide anything.
fn see_through(w: HWND) -> bool {
    unsafe {
        let shell = owner(GetShellWindow());
        GetWindowLongW(w, GWL_EXSTYLE) as u32 & (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) != 0 || (shell != 0 && owner(w) == shell)
    }
}

/// Puts our window back over an app that covers it, because some games keep themselves on top of everything too.
pub fn above_all(ours: HWND) {
    let mut under = false;
    unsafe {
        let mut above = GetWindow(ours, GW_HWNDPREV);
        for _ in 0..MOST_WINDOWS {
            let Ok(w) = above else { break };
            if w.0.is_null() { break; }
            if IsWindowVisible(w).as_bool() && !class_name(w).starts_with("Deskling") && busy_window(w) && !see_through(w) { under = true; break; }
            above = GetWindow(w, GW_HWNDPREV);
        }
        if under { let _ = SetWindowPos(ours, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); }
    }
}

/// A fullscreen game, video or presentation is running, so the buddies should get out of the way if you want them to.
/// (QUNS_BUSY isn't used: our own screen-sized topmost overlay would count as that.)
pub fn busy_fullscreen(own: &[isize]) -> bool {
    unsafe {
        if SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE) { return true; }
        let hwnd = GetForegroundWindow();
        // A maximized window's rectangle overshoots the screen a little, but it isn't fullscreen.
        if hwnd.0.is_null() || own.contains(&(hwnd.0 as isize)) || IsZoomed(hwnd).as_bool() { return false; }
        let class = class_name(hwnd);
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") { return false; }
        // Alt+Tab and Task View fill the screen too, but only while you pick a window.
        if owner(hwnd) != 0 && owner(hwnd) == owner(GetShellWindow()) { return false; }
        busy_window(hwnd)
    }
}

/// Does it fill its monitor?
fn busy_window(hwnd: HWND) -> bool {
    unsafe {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() { return false; }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() { return false; }
        let m = info.rcMonitor;
        rc.left <= m.left && rc.top <= m.top && rc.right >= m.right && rc.bottom >= m.bottom
    }
}

pub fn window_at(x: i32, y: i32) -> isize {
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() { return 0; }
        let root = GetAncestor(hwnd, GA_ROOT);
        (if root.0.is_null() { hwnd } else { root }).0 as isize
    }
}

/// The program a window belongs to.
fn owner(hwnd: HWND) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut p)); }
    p
}

/// One of our own windows.
pub fn is_ours(window: isize) -> bool { owner(HWND(window as *mut c_void)) == std::process::id() }

/// The file name of the program a window belongs to, in small letters. Store apps live inside a frame of Windows itself.
pub fn program_of(window: isize) -> String {
    unsafe {
        let hwnd = HWND(window as *mut c_void);
        let inside = FindWindowExW(hwnd, None, w!("Windows.UI.Core.CoreWindow"), None).unwrap_or_default();
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, owner(if inside.0.is_null() { hwnd } else { inside })) else { return String::new() };
        let mut path = [0u16; 1024];
        let mut n = path.len() as u32;
        let found = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(path.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(p);
        if !found { return String::new(); }
        String::from_utf16_lossy(&path[..n as usize]).rsplit('\\').next().unwrap_or("").to_lowercase()
    }
}

/// A window you type commands in, like the one Claude Code runs in.
pub fn is_terminal(hwnd: HWND) -> bool { matches!(class_name(hwnd).as_str(), "CASCADIA_HOSTING_WINDOW_CLASS" | "ConsoleWindowClass" | "mintty" | "org.wezfurlong.wezterm") }

/// Another app's window lies over this spot, so you can't see what's there. Our own windows don't count, because they move aside.
pub fn covered(x: i32, y: i32, window: isize) -> bool {
    let top = window_at(x, y);
    let who = owner(HWND(top as *mut c_void));
    top != 0 && top != window && who != std::process::id() && who != owner(HWND(window as *mut c_void))
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn frame_rect(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut rc as *mut _ as *mut c_void, size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(hwnd, &mut rc);
        }
    }
    rc
}

fn cloaked(hwnd: HWND) -> bool {
    let mut value = 0i32;
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut value as *mut _ as *mut c_void, 4).is_ok() && value != 0
    }
}

fn is_app_window(hwnd: HWND) -> bool {
    unsafe { GetWindowTextLengthW(hwnd) > 0 && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0 }
}

/// Windows can change places while we go through them, so walking along them always ends somewhere.
const MOST_WINDOWS: usize = 5000;

/// Is an app window sitting over this point of `hwnd`? Our own windows don't count.
pub fn covered_at(hwnd: HWND, x: i32, y: i32) -> bool {
    unsafe {
        let mut above = GetWindow(hwnd, GW_HWNDPREV);
        for _ in 0..MOST_WINDOWS {
            let Ok(w) = above else { break };
            if w.0.is_null() { break; }
            let clear = see_through(w) && (GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 || busy_window(w));
            if IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() && !clear && !cloaked(w) && !class_name(w).starts_with("Deskling") {
                let r = frame_rect(w);
                if x >= r.left && x < r.right && y >= r.top && y < r.bottom { return true; }
            }
            above = GetWindow(w, GW_HWNDPREV);
        }
    }
    false
}

/// Is this point on the taskbar, or on something that belongs to it, like a window preview or a tray flyout?
/// Buddies often stand right there, and an auto-hidden taskbar slides up over them, so clicks have to go to it.
pub fn shell_at(x: i32, y: i32) -> bool {
    unsafe {
        let mut shell = 0u32;
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut shell));
        if shell == 0 { return false; }
        let mut next = GetTopWindow(None);
        for _ in 0..MOST_WINDOWS {
            let Ok(w) = next else { break };
            if w.0.is_null() { break; }
            next = GetWindow(w, GW_HWNDNEXT);
            let style = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            if style & WS_EX_TOPMOST.0 == 0 { break; }        // below here are only normal windows
            if !IsWindowVisible(w).as_bool() || style & WS_EX_TRANSPARENT.0 != 0 { continue; }
            let mut r = RECT::default();
            if GetWindowRect(w, &mut r).is_err() || x < r.left || x >= r.right || y < r.top || y >= r.bottom { continue; }
            if class_name(w).starts_with("Deskling") || cloaked(w) { continue; }
            let mut owner = 0u32;
            GetWindowThreadProcessId(w, Some(&mut owner));
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut info);
            let m = info.rcMonitor;
            // Explorer also keeps screen-sized helper windows around, and those don't take clicks.
            let huge = (r.right - r.left) as i64 * (r.bottom - r.top) as i64 * 2 > (m.right - m.left) as i64 * (m.bottom - m.top) as i64;
            if owner == shell { if huge { continue; } return true; }
            return false;
        }
    }
    false
}

/// Where the taskbars are right now. Quick enough to ask many times a second.
pub fn taskbars() -> [i32; 4] {
    let mut tops = [0; 4];
    let mut n = 0;
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut after = HWND::default();
        while let Ok(bar) = unsafe { FindWindowExW(None, after, class, None) } {
            if bar.0.is_null() || n == tops.len() { break; }
            after = bar;
            let mut r = RECT::default();
            if unsafe { GetWindowRect(bar, &mut r) }.is_ok() { tops[n] = r.top; }
            n += 1;
        }
    }
    tops
}

pub struct Edge { pub hwnd: isize, pub left: i32, pub top: i32, pub right: i32, pub taskbar: bool }

struct Search<'a> { own: &'a [isize], min_top: i32, max_bottom: i32, found: Vec<Edge> }

unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::Win32::Foundation::BOOL {
    let s = &mut *(lparam.0 as *mut Search);
    if s.own.contains(&(hwnd.0 as isize)) || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() { return TRUE; }
    let rc = frame_rect(hwnd);
    if rc.top < s.min_top || rc.top > s.max_bottom { return TRUE; }
    let class = class_name(hwnd);
    let taskbar = class == "Shell_TrayWnd" || class == "Shell_SecondaryTrayWnd";
    if !taskbar {
        const SKIP: [&str; 5] = ["Progman", "WorkerW", "Windows.UI.Core.CoreWindow", "NotifyIconOverflowWindow", "TopLevelWindowForOverflowXamlIsland"];
        if SKIP.contains(&class.as_str()) || !is_app_window(hwnd) || cloaked(hwnd) { return TRUE; }
        if rc.right - rc.left < 160 || rc.bottom - rc.top < 60 { return TRUE; }
    }
    s.found.push(Edge { hwnd: hwnd.0 as isize, left: rc.left, top: rc.top, right: rc.right, taskbar });
    TRUE
}

fn center_in(r: &RECT, area: &RECT) -> bool {
    let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    x >= area.left && x < area.right && y >= area.top && y < area.bottom
}

/// All windows from front to back, except ours and hidden ones, until `f` says stop.
fn front_to_back(mut f: impl FnMut(HWND, &RECT) -> bool) {
    unsafe {
        let mut next = GetTopWindow(None);
        for _ in 0..MOST_WINDOWS {
            let Ok(w) = next else { break };
            if w.0.is_null() { break; }
            next = GetWindow(w, GW_HWNDNEXT);
            if !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() || class_name(w).starts_with("Deskling") || cloaked(w) { continue; }
            if !f(w, &frame_rect(w)) { break; }
        }
    }
}

/// The app window in front on this monitor.
pub fn top_window_on(area: RECT, except: HWND) -> HWND {
    let mut found = HWND::default();
    front_to_back(|w, r| { if w != except && is_app_window(w) && center_in(r, &area) { found = w; } found.0.is_null() });
    found
}

/// Every app window that's open, on any monitor.
pub fn app_windows() -> Vec<isize> {
    let mut found = Vec::new();
    front_to_back(|w, _| { if is_app_window(w) { found.push(w.0 as isize); } true });
    found
}

/// Puts a window over the others without giving it the keyboard. Windows keeps what a background app opens behind the rest.
pub fn bring_up(window: isize) {
    for place in [HWND_TOPMOST, HWND_NOTOPMOST] { unsafe { let _ = SetWindowPos(HWND(window as *mut c_void), place, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); } }
}

/// Menus and other small windows this app has open on top of its window.
pub fn menus_of(window: isize) -> Vec<isize> {
    let (mine, mut found) = (owner(HWND(window as *mut c_void)), Vec::new());
    if mine == 0 { return found; }
    front_to_back(|w, r| {
        if w.0 as isize == window { return false; }
        let real = r.right - r.left > 30 && r.bottom - r.top > 20;
        if real && owner(w) == mine && !matches!(class_name(w).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") { found.push(w.0 as isize); }
        found.len() < 4
    });
    found
}

/// The taskbar on this monitor, while it's in view.
pub fn taskbar_on(area: RECT) -> Option<isize> {
    let mut found = None;
    front_to_back(|w, r| { if matches!(class_name(w).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") && center_in(r, &area) { found = Some(w.0 as isize); } found.is_none() });
    found
}

/// Where the taskbar on this monitor is, while it's in view.
pub fn taskbar_shown(area: RECT) -> Option<RECT> { taskbar_on(area).map(|w| frame_rect(HWND(w as *mut c_void))) }

/// Where a window is right now, or None while you can't see it.
pub fn place_of(window: isize) -> Option<(i32, i32)> {
    let w = HWND(window as *mut c_void);
    if unsafe { !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() } { return None; }
    let r = frame_rect(w);
    Some((r.left, r.top))
}

/// Top edges a buddy can stand on, for taskbars and app windows.
pub fn window_edges(own: &[isize], min_top: i32, max_bottom: i32) -> Vec<Edge> {
    let mut search = Search { own, min_top, max_bottom, found: Vec::new() };
    unsafe { let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut _ as isize)); }
    search.found
}

/// The usable area (no taskbar) of the monitor under a point.
pub fn work_area_at(x: i32, y: i32) -> (i32, i32, i32, i32) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut info);
    }
    let (r, m) = (info.rcWork, info.rcMonitor);
    let mut area = (r.left, r.top, r.right, r.bottom);
    // An auto-hidden taskbar isn't part of the "work area", but it still slides over whatever is there.
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut after = HWND::default();
        while let Ok(bar) = unsafe { FindWindowExW(None, after, class, None) } {
            if bar.0.is_null() { break; }
            after = bar;
            let mut b = RECT::default();
            if unsafe { GetWindowRect(bar, &mut b) }.is_err() { continue; }
            let (bw, bh) = (b.right - b.left, b.bottom - b.top);
            if bw >= bh {
                let mid = (b.left + b.right) / 2;
                if mid < m.left || mid >= m.right { continue; }
                if (b.bottom - m.bottom).abs() <= bh { area.3 = area.3.min(m.bottom - bh); }
                else if (b.top - m.top).abs() <= bh { area.1 = area.1.max(m.top + bh); }
            } else {
                let mid = (b.top + b.bottom) / 2;
                if mid < m.top || mid >= m.bottom { continue; }
                if (b.right - m.right).abs() <= bw { area.2 = area.2.min(m.right - bw); }
                else if (b.left - m.left).abs() <= bw { area.0 = area.0.max(m.left + bw); }
            }
        }
    }
    area
}

pub const TRAY_MESSAGE: u32 = WM_APP + 1;

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

pub fn add_tray(hwnd: HWND) {
    let mut data = tray_data(hwnd);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = TRAY_MESSAGE;
    for (slot, ch) in data.szTip.iter_mut().zip("Deskling: click to show or hide, right-click for menu".encode_utf16()) { *slot = ch; }
    unsafe {
        // The Clawd icon built into the .exe, at the size this display wants.
        if let Ok(module) = GetModuleHandleW(None) {
            let (w, h) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
            if let Ok(icon) = LoadImageW(module, PCWSTR(1 as *const u16), IMAGE_ICON, w, h, LR_DEFAULTCOLOR) { data.hIcon = HICON(icon.0); }
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

pub fn remove_tray(hwnd: HWND) {
    unsafe { let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(hwnd)); }
}

// ---- starting with Windows ------------------------------------------------------------

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// Where Task Manager and Settings remember that the user switched a startup app off.
const APPROVED_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");

/// A copy running with its own settings file is a test, so it must not touch the real entry.
fn startup_name() -> PCWSTR { if std::env::var_os("DESKLING_SETTINGS").is_some() { w!("Deskling test") } else { w!("Deskling") } }

fn read_registry(key: PCWSTR, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, key, startup_name(), kind, None, None, Some(&mut size)) != ERROR_SUCCESS { return None; }
        let mut bytes = vec![0u8; size as usize];
        if RegGetValueW(HKEY_CURRENT_USER, key, startup_name(), kind, None, Some(bytes.as_mut_ptr().cast()), Some(&mut size)) != ERROR_SUCCESS { return None; }
        bytes.truncate(size as usize);
        Some(bytes)
    }
}

/// The quoted path at the front of a startup command.
fn command_path(command: &str) -> &str { command.strip_prefix('"').and_then(|c| c.split('"').next()).unwrap_or(command) }

fn startup_command() -> Option<String> {
    let bytes = read_registry(RUN_KEY, RRF_RT_REG_SZ)?;
    let wide: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&c| c != 0).collect();
    Some(String::from_utf16_lossy(&wide))
}

/// Will Windows start Deskling at sign-in? An odd first byte is how Task Manager marks "Disabled".
pub fn starts_with_windows() -> bool {
    startup_command().is_some() && !read_registry(APPROVED_KEY, RRF_RT_REG_BINARY).and_then(|b| b.first().copied()).is_some_and(|b| b & 1 == 1)
}

/// Adds or fully removes the startup entry. Returns what's true afterwards.
pub fn set_start_with_windows(on: bool) -> bool {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, startup_name());
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let command: Vec<u16> = format!("\"{}\" --background", exe.display()).encode_utf16().chain([0]).collect();
                let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, startup_name(), REG_SZ.0, Some(command.as_ptr().cast()), (command.len() * 2) as u32);
            }
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, startup_name());
        }
    }
    starts_with_windows()
}

/// The .exe was moved since startup was turned on, so point the entry at where it is now.
pub fn repair_startup() {
    let Some(command) = startup_command() else { return };
    if starts_with_windows() && !std::path::Path::new(command_path(&command)).exists() { set_start_with_windows(true); }
}

/// The text on the clipboard, only read when the user presses "Paste key".
pub fn clipboard_text() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
            let mem = HGLOBAL(h.0);
            let (at, most) = (GlobalLock(mem) as *const u16, GlobalSize(mem) / 2);
            if at.is_null() { return None; }
            let all = std::slice::from_raw_parts(at, most.min(4096));
            let text = String::from_utf16_lossy(&all[..all.iter().position(|c| *c == 0).unwrap_or(all.len())]);
            let _ = GlobalUnlock(mem);
            Some(text)
        });
        let _ = CloseClipboard();
        text
    }
}

/// Opens a page in the user's browser, after they clicked a button for it.
pub fn open_page(url: &str) {
    unsafe { ShellExecuteW(None, w!("open"), &windows::core::HSTRING::from(url), None, None, SW_SHOWNORMAL); }
}

/// A plain Windows message box, for problems when there's no console to print to.
pub fn alert(text: &str) {
    use windows::core::HSTRING;
    unsafe { let _ = MessageBoxW(None, &HSTRING::from(text), w!("Deskling"), MB_OK | MB_ICONWARNING); }
}

/// Ctrl+Alt+Shift, because plain Ctrl+Alt is AltGr on many keyboards and would eat typed letters.
pub const HOTKEYS: [(i32, u32); 8] = [(7, b'T' as u32), (8, b'V' as u32), (6, b'R' as u32), (1, b'B' as u32), (2, b'H' as u32), (3, b'S' as u32), (4, b'C' as u32), (5, b'G' as u32)];

pub fn add_hotkeys(hwnd: HWND) {
    for (id, key) in HOTKEYS {
        unsafe { let _ = RegisterHotKey(hwnd, id, MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, key); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks at the real taskbar of whoever runs it, so it only runs when asked: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn the_taskbar_gets_its_clicks() {
        let bar = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.unwrap();
        let mut r = RECT::default();
        unsafe { GetWindowRect(bar, &mut r) }.unwrap();
        let m = virtual_screen();
        let y = r.top.max(m.1).min(m.3 - 1);
        println!("taskbar {r:?}");
        assert!(shell_at((r.left + r.right) / 2, y + 1), "over the taskbar, even when it's tucked away");
        assert!(!shell_at((r.left + r.right) / 2, (r.top - 500).max(m.1 + 5)), "not over the middle of the screen");
    }

    #[test]
    fn startup_commands_give_back_their_path() {
        assert_eq!(command_path("\"C:\\My apps\\deskling.exe\" --background"), "C:\\My apps\\deskling.exe");
        assert_eq!(command_path("C:\\deskling.exe"), "C:\\deskling.exe");
    }
}
