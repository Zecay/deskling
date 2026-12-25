//! Which monitors there are, and which of them buddies may use.
use std::collections::HashMap;
use std::mem::size_of;

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

use crate::brain::Room;
use crate::who::Which;

type Area = (i32, i32, i32, i32);

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// Stays the same for this monitor on this port, also after a restart.
    pub id: String,
    pub name: String,
    pub area: Area,
    /// Without the taskbar.
    pub work: Area,
    pub main: bool,
}

unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    let list = &mut *(list.0 as *mut Vec<Monitor>);
    let mut info = MONITORINFOEXW { monitorInfo: MONITORINFO { cbSize: size_of::<MONITORINFOEXW>() as u32, ..Default::default() }, ..Default::default() };
    if GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
        let tuple = |r: RECT| (r.left, r.top, r.right, r.bottom);
        list.push(Monitor { id: text(&info.szDevice), name: String::new(), area: tuple(info.monitorInfo.rcMonitor), work: tuple(info.monitorInfo.rcWork),
                            main: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0 });
    }
    TRUE
}

fn text(wide: &[u16]) -> String { String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())]) }

/// Every connected monitor, left to right. Quick enough to ask often; `named` also looks up what they're called.
pub fn quick() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    unsafe { let _ = EnumDisplayMonitors(HDC::default(), None, Some(add), LPARAM(&mut list as *mut _ as isize)); }
    list.sort_by_key(|m| (m.area.0, m.area.1));
    list
}

pub fn named() -> Vec<Monitor> {
    let mut list = quick();
    let names = unsafe { lookup() }.unwrap_or_default();
    for m in &mut list {
        if let Some((id, name)) = names.get(&m.id) {
            if !id.is_empty() { m.id.clone_from(id); }
            m.name.clone_from(name);
        }
    }
    list
}

/// From "\\.\DISPLAY1" to the monitor's lasting id and the name its maker gave it.
unsafe fn lookup() -> Option<HashMap<String, (String, String)>> {
    let (mut paths, mut modes) = (0u32, 0u32);
    GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes).ok().ok()?;
    let (mut path, mut mode) = (vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize], vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize]);
    QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path.as_mut_ptr(), &mut modes, mode.as_mut_ptr(), None).ok().ok()?;
    let mut out = HashMap::new();
    for p in path.iter().take(paths as usize) {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32, adapterId: p.sourceInfo.adapterId, id: p.sourceInfo.id };
        let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        target.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32, adapterId: p.targetInfo.adapterId, id: p.targetInfo.id };
        if DisplayConfigGetDeviceInfo(&mut source.header) != 0 || DisplayConfigGetDeviceInfo(&mut target.header) != 0 { continue; }
        out.entry(text(&source.viewGdiDeviceName)).or_insert((text(&target.monitorDevicePath), text(&target.monitorFriendlyDeviceName).trim().to_string()));
    }
    Some(out)
}

/// Whether they stand next to each other, or on top of each other.
fn beside(list: &[Monitor]) -> bool { list.windows(2).all(|m| m[0].area.2 <= m[1].area.0) }
fn stacked(list: &[Monitor]) -> bool { !beside(list) && list.windows(2).all(|m| m[0].area.0 < m[1].area.2 && m[1].area.0 < m[0].area.2) }

/// Its place from the top, for stacked ones.
fn from_top(list: &[Monitor]) -> Vec<usize> { let mut order: Vec<usize> = (0..list.len()).collect(); order.sort_by_key(|i| list[*i].area.1); order }

/// What people call this one: "left screen", or just "screen" when it's the only one.
pub fn call(list: &[Monitor], i: usize) -> String {
    let n = list.len();
    let place = match i { _ if n < 2 => return "screen".into(), 0 => "left", _ if i + 1 == n => "right", _ if n == 3 => "middle", _ => "" };
    if beside(list) && !place.is_empty() { return format!("{place} screen"); }
    if n == 2 && stacked(list) { return if from_top(list)[0] == i { "top screen" } else { "bottom screen" }.into(); }
    format!("screen {}", i + 1)
}

/// The one they mean. `now` is the one you're working on.
pub fn find(list: &[Monitor], which: Which, now: usize) -> Option<usize> {
    let n = list.len();
    match which {
        _ if n == 0 => None,
        Which::All => Some(now),
        Which::Left => Some(0),
        Which::Right => Some(n - 1),
        Which::Middle => (n > 2).then_some(n / 2),
        Which::Top => from_top(list).first().copied(),
        Which::Bottom => from_top(list).last().copied(),
        Which::Main => list.iter().position(|m| m.main),
        Which::Other => Some((now + 1) % n),
        Which::Number(k) => (1..=n).contains(&k).then(|| k - 1),
    }
}

/// The monitors buddies may use. They always need somewhere to be, so with none left it's all of them.
pub fn open<'a>(list: &'a [Monitor], closed: &[String]) -> Vec<&'a Monitor> {
    let some: Vec<&Monitor> = list.iter().filter(|m| !closed.contains(&m.id)).collect();
    if some.is_empty() { list.iter().collect() } else { some }
}

/// The allowed monitors as areas with walls around them. Neighbours become one area, unless that would take in a closed one.
pub fn rooms(list: &[Monitor], closed: &[String]) -> Vec<Room> {
    let yes = open(list, closed);
    let no: Vec<Area> = list.iter().filter(|m| !yes.contains(m)).map(|m| m.area).collect();
    let around = |a: Area, b: Area| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
    let overlap = |a: Area, b: Area| a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3;
    let mut out: Vec<Area> = yes.iter().map(|m| m.area).collect();
    'again: loop {
        for i in 0..out.len() {
            for j in i + 1..out.len() {
                let touching = no.is_empty() || (out[i].0 <= out[j].2 && out[j].0 <= out[i].2 && out[i].1 <= out[j].3 && out[j].1 <= out[i].3);
                let both = around(out[i], out[j]);
                if touching && !no.iter().any(|n| overlap(both, *n)) {
                    out[i] = both;
                    out.remove(j);
                    continue 'again;
                }
            }
        }
        break;
    }
    out.iter().map(|a| (a.0 as f64, a.1 as f64, a.2 as f64, a.3 as f64)).collect()
}

/// The floors as (left, right, y). Side-by-side monitors at the same height share one, so buddies walk straight across.
pub fn floors(open: &[&Monitor]) -> Vec<(i32, i32, i32)> {
    let mut list: Vec<(i32, i32, i32)> = open.iter().map(|m| (m.work.0, m.work.2, m.work.3)).collect();
    list.sort_unstable();
    let mut out: Vec<(i32, i32, i32)> = Vec::new();
    for f in list {
        match out.iter_mut().find(|o| o.2 == f.2 && o.1 == f.0) {
            Some(o) => o.1 = f.1,
            None => out.push(f),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str, area: Area) -> Monitor { Monitor { id: id.into(), name: String::new(), area, work: (area.0, area.1, area.2, area.3 - 48), main: area.0 == 0 } }
    fn row() -> Vec<Monitor> { vec![at("a", (0, 0, 1920, 1080)), at("b", (1920, 0, 3840, 1080)), at("c", (3840, 0, 5760, 1080))] }
    fn no(ids: &[&str]) -> Vec<String> { ids.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn everything_open_is_one_big_area_like_before() {
        assert_eq!(rooms(&row(), &[]), [(0.0, 0.0, 5760.0, 1080.0)]);
        let uneven = vec![at("a", (0, 0, 1920, 1080)), at("b", (1920, -300, 4480, 1140))];
        assert_eq!(rooms(&uneven, &[]), [(0.0, -300.0, 4480.0, 1140.0)]);
    }

    #[test]
    fn a_closed_monitor_is_walled_off() {
        assert_eq!(rooms(&row(), &no(&["c"])), [(0.0, 0.0, 3840.0, 1080.0)]);
        assert_eq!(rooms(&row(), &no(&["b"])), [(0.0, 0.0, 1920.0, 1080.0), (3840.0, 0.0, 5760.0, 1080.0)], "the middle one splits the desktop");
        // An L shape: the two that are left touch, but a box around them would take in the closed one.
        let l = vec![at("a", (0, 0, 100, 100)), at("b", (100, 0, 200, 100)), at("c", (0, 100, 100, 200))];
        assert_eq!(rooms(&l, &no(&["a"])).len(), 2);
    }

    #[test]
    fn monitors_are_called_what_people_call_them() {
        let names = |l: &[Monitor]| (0..l.len()).map(|i| call(l, i)).collect::<Vec<_>>();
        assert_eq!(names(&row()), ["left screen", "middle screen", "right screen"]);
        assert_eq!(names(&row()[..1]), ["screen"]);
        let two = &row()[..2];
        assert_eq!((find(two, Which::Left, 1), find(two, Which::Other, 1), find(two, Which::Other, 0), find(two, Which::Main, 1), find(two, Which::Number(3), 0), find(two, Which::Middle, 0)), (Some(0), Some(0), Some(1), Some(0), None, None));
        let tower = [at("low", (0, 1080, 1920, 2160)), at("high", (100, 0, 2020, 1080))];
        assert_eq!(names(&tower), ["bottom screen", "top screen"]);
        assert_eq!((find(&tower, Which::Top, 0), find(&tower, Which::Bottom, 0)), (Some(1), Some(0)));
    }

    #[test]
    fn they_always_have_somewhere_to_be() {
        assert_eq!(rooms(&row(), &no(&["a", "b", "c"])), [(0.0, 0.0, 5760.0, 1080.0)]);
        assert_eq!(open(&row(), &no(&["gone", "b"])).len(), 2, "a monitor that isn't plugged in changes nothing");
    }

    #[test]
    fn matching_neighbours_share_a_floor_and_others_keep_their_own() {
        let list = row();
        assert_eq!(floors(&open(&list, &[])), [(0, 5760, 1032)]);
        assert_eq!(floors(&open(&list, &no(&["b"]))), [(0, 1920, 1032), (3840, 5760, 1032)]);
        let uneven = [at("a", (0, 0, 1920, 1080)), at("b", (1920, -100, 3840, 980))];
        assert_eq!(floors(&open(&uneven, &[])), [(0, 1920, 1032), (1920, 3840, 932)]);
    }
}
