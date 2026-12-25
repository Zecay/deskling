//! What can be clicked in the window you're using: each button's name and exactly where it is. This is what screen readers
//! use, so it works in most apps, but not in games or anything else that draws its own buttons.
//! It's only read when you ask to be shown something, and only kept until the next question.
use std::sync::mpsc::{channel, Receiver};

use windows::core::{Interface, Result, VARIANT};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;

use crate::win;

type Area = (i32, i32, i32, i32);

/// More than this only makes it harder for a model to pick the right one.
const MOST: usize = 80;
const MOST_IN_TASKBAR: usize = 14;
const LONGEST: usize = 48;

#[derive(Clone, Debug, PartialEq)]
pub struct Spot { pub name: String, pub kind: &'static str, pub area: Area, pub window: isize }

impl Spot {
    /// You type there, so clicking it isn't the end of that step.
    pub fn is_box(&self) -> bool { self.kind == "text box" }
    pub fn line(&self) -> String { if self.name.is_empty() { self.kind.into() } else { format!("{} \"{}\"", self.kind, self.name) } }
}

const KINDS: [(UIA_CONTROLTYPE_ID, &str); 13] = [
    (UIA_ButtonControlTypeId, "button"), (UIA_MenuItemControlTypeId, "menu item"), (UIA_HyperlinkControlTypeId, "link"), (UIA_TabItemControlTypeId, "tab"),
    (UIA_CheckBoxControlTypeId, "checkbox"), (UIA_RadioButtonControlTypeId, "option"), (UIA_ComboBoxControlTypeId, "drop-down"), (UIA_EditControlTypeId, "text box"),
    (UIA_SplitButtonControlTypeId, "button"), (UIA_ListItemControlTypeId, "item"), (UIA_TreeItemControlTypeId, "item"), (UIA_SliderControlTypeId, "slider"), (UIA_HeaderItemControlTypeId, "column"),
];

/// Looks through the window in front on each of these screens, its open menus and the taskbar. `about` is what you need help with.
pub fn find(places: &[(HWND, RECT)], about: &str) -> Receiver<Vec<Spot>> {
    let (tell, done) = channel();
    let most = match places.len() { 0 | 1 => MOST, 2 => 55, _ => 40 };
    let each: Vec<Receiver<Vec<Spot>>> = places.iter().map(|(w, r)| find_on(*w, *r, about, most)).collect();
    std::thread::spawn(move || { let _ = tell.send(each.into_iter().flat_map(|r| r.recv().unwrap_or_default()).collect()); });
    done
}

fn find_on(window: HWND, inside: RECT, about: &str, most: usize) -> Receiver<Vec<Spot>> {
    let (tell, done) = channel();
    let (window, about) = (window.0 as isize, about.to_string());
    std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let screen = (inside.left, inside.top, inside.right, inside.bottom);
        let mut spots = Vec::new();
        for (w, most) in win::menus_of(window).into_iter().chain([window]).map(|w| (w, 600)).chain(win::taskbar_on(inside).map(|w| (w, MOST_IN_TASKBAR))) {
            if w != 0 { spots.extend(collect(w, screen).unwrap_or_default().into_iter().take(most)); }
        }
        // What's behind another window can't be clicked. Asking about thousands of them would take too long.
        if spots.len() <= 800 {
            spots.retain(|s| !win::covered((s.area.0 + s.area.2) / 2, (s.area.1 + s.area.3) / 2, s.window));
        }
        let _ = tell.send(best(spots, &about, most));
        if com { CoUninitialize(); }
    });
    done
}

unsafe fn reader() -> Result<IUIAutomation> {
    let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
    // An app that hangs shouldn't keep you waiting.
    if let Ok(u) = uia.cast::<IUIAutomation2>() { let _ = (u.SetConnectionTimeout(1200), u.SetTransactionTimeout(2500)); }
    Ok(uia)
}

/// What's in one place. It's checked right before something is clicked or typed there. `text` is what's already written in the box that has the keyboard.
#[derive(Clone, Debug, Default)]
pub struct There { pub name: String, pub password: bool, pub button: bool, pub text: String }

/// The button at this point, or whatever else is there. Needs COM on this thread.
pub fn at_point(x: i32, y: i32) -> Option<There> { unsafe { let u = reader().ok()?; there(&u, u.ElementFromPoint(POINT { x, y }).ok()?) } }
/// What the keyboard goes to right now.
pub fn focused() -> Option<There> {
    unsafe {
        let u = reader().ok()?;
        let e = u.GetFocusedElement().ok()?;
        let found = there(&u, e.clone())?;
        if found.password { return Some(found); }
        let text = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|v| v.CurrentValue()).map(|t| t.to_string()).unwrap_or_default();
        Some(There { text, ..found })
    }
}

unsafe fn there(uia: &IUIAutomation, e: IUIAutomationElement) -> Option<There> {
    let name = |e: &IUIAutomationElement| e.CurrentName().map(|n| n.to_string()).unwrap_or_default();
    let button = |e: &IUIAutomationElement| e.CurrentControlType().is_ok_and(|t| t != UIA_EditControlTypeId && KINDS.iter().any(|k| k.0 == t));
    let found = There { name: name(&e), password: e.CurrentIsPassword().is_ok_and(|p| p.as_bool()), button: button(&e), text: String::new() };
    if found.button && !found.name.is_empty() { return Some(found); }
    // Often it's only the picture or the text inside of the button.
    let walker = uia.ControlViewWalker().ok()?;
    let mut up = e;
    for _ in 0..3 {
        let Ok(parent) = walker.GetParentElement(&up) else { break };
        if button(&parent) { let n = name(&parent); return Some(There { name: if n.is_empty() { found.name } else { n }, button: true, ..found }); }
        up = parent;
    }
    Some(found)
}

unsafe fn collect(window: isize, screen: Area) -> Result<Vec<Spot>> {
    let uia = reader()?;
    let kinds = KINDS.iter().map(|k| uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(k.0 .0)).map(Some)).collect::<Result<Vec<_>>>()?;
    let (seen, on) = (uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?, uia.CreatePropertyCondition(UIA_IsEnabledPropertyId, &VARIANT::from(true))?);
    let wanted = uia.CreateAndCondition(&uia.CreateAndCondition(&seen, &on)?, &uia.CreateOrConditionFromNativeArray(&kinds)?)?;
    let details = uia.CreateCacheRequest()?;
    for p in [UIA_NamePropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId] { details.AddProperty(p)?; }
    details.SetAutomationElementMode(AutomationElementMode_None)?;
    let found = uia.ElementFromHandle(HWND(window as *mut _))?.FindAllBuildCache(TreeScope_Descendants, &wanted, &details)?;
    let mut out = Vec::new();
    for i in 0..found.Length()?.min(3000) {
        let e = found.GetElement(i)?;
        let (Ok(r), Ok(kind)) = (e.CachedBoundingRectangle(), e.CachedControlType()) else { continue };
        let name = e.CachedName().map(|n| n.to_string()).unwrap_or_default();
        let kind = KINDS.iter().find(|k| k.0 == kind).map_or("button", |k| k.1);
        out.extend(spot(&name, kind, (r.left, r.top, r.right, r.bottom), screen, window));
    }
    Ok(out)
}

/// Tidies one up, or drops it when there's nothing to point at.
fn spot(name: &str, kind: &'static str, a: Area, screen: Area, window: isize) -> Option<Spot> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'");
    let name = if name.chars().count() > LONGEST { format!("{}…", name.chars().take(LONGEST - 1).collect::<String>().trim_end()) } else { name };
    if !name.chars().any(char::is_alphanumeric) && kind != "text box" { return None; }
    let area = (a.0.max(screen.0), a.1.max(screen.1), a.2.min(screen.2), a.3.min(screen.3));
    let (w, h) = (area.2 - area.0, area.3 - area.1);
    (w >= 6 && h >= 6).then_some(Spot { name, kind, area, window })
}

/// Keeps what fits: first whatever sounds like what you asked about. Then it's in reading order again.
fn best(mut list: Vec<Spot>, about: &str, most: usize) -> Vec<Spot> {
    let words = |t: &str| t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 2).map(str::to_lowercase).collect::<Vec<_>>();
    let mut seen = std::collections::HashSet::new();
    list.retain(|s| seen.insert((s.name.clone(), s.area)));
    let about = words(about);
    // Long lists of files or messages would push out the buttons.
    let rank = |s: &Spot| (std::cmp::Reverse(words(&s.name).iter().filter(|w| about.contains(w)).count()), s.kind == "item" || s.kind == "link");
    let mut order: Vec<usize> = (0..list.len()).collect();
    order.sort_by_key(|i| (rank(&list[*i]), *i));
    order.truncate(most);
    order.sort_unstable();
    order.into_iter().map(|i| list[i].clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = (0, 0, 1000, 800);

    #[test]
    fn only_things_you_can_see_and_name_count() {
        let s = |n: &str, k, a| spot(n, k, a, SCREEN, 1);
        assert_eq!(s("  Save \n as \"x\" ", "button", (10, 10, 60, 30)).unwrap().line(), "button \"Save as 'x'\"");
        assert!(s("", "button", (10, 10, 60, 30)).is_none() && s("\u{E711}", "button", (10, 10, 60, 30)).is_none());
        assert_eq!(s("", "text box", (10, 10, 60, 30)).unwrap().line(), "text box");
        assert!(s("Far away", "button", (1200, 10, 1260, 30)).is_none(), "on another screen");
        assert_eq!(s("Half", "button", (980, 10, 1100, 30)).unwrap().area, (980, 10, 1000, 30));
        assert_eq!(s(&"long name ".repeat(20), "link", (0, 0, 50, 50)).unwrap().name.chars().count(), LONGEST);
    }

    #[test]
    fn what_you_asked_about_is_never_pushed_out() {
        let at = |n: String, kind, i: i32| Spot { name: n, kind, area: (0, i, 50, i + 20), window: 1 };
        let mut list: Vec<Spot> = (0..200).map(|i| at(format!("Mail {i}"), "item", i)).collect();
        list.push(at("Export as PDF".into(), "item", 500));
        list.push(at("Settings".into(), "button", 600));
        list.push(at("Settings".into(), "button", 600));
        let b = best(list, "how do I export this?", MOST);
        let names: Vec<&str> = b.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(b.len(), MOST);
        assert_eq!((names[0], names[MOST - 2], names[MOST - 1]), ("Mail 0", "Export as PDF", "Settings"));
    }
}
