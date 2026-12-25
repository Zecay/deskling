//! The apps on this PC, by the names the Start menu has for them, and opening one of them.

use std::sync::mpsc::channel;
use std::time::Duration;
use windows::core::{w, GUID, HSTRING};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2, SHGetKnownFolderItem, ShellExecuteW, KF_FLAG_DEFAULT, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::Interface;

/// The file behind it, for the ones that are a shortcut.
const TARGET: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25), pid: 2 };
const PATIENCE: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct App { pub name: String, pub id: String, pub target: String }

/// Windows wants this on a thread of its own kind. A Start menu that hangs doesn't hold anything up for long.
fn aside<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tell, got) = channel();
    std::thread::spawn(move || {
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let _ = tell.send(f());
        if com { unsafe { CoUninitialize(); } }
    });
    got.recv_timeout(PATIENCE).ok()
}

/// Everything in the Start menu's list of all apps.
pub fn all() -> Vec<App> { aside(|| list().unwrap_or_default()).unwrap_or_default() }

fn list() -> windows::core::Result<Vec<App>> {
    let mut apps = Vec::new();
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut one = [None];
            if items.Next(&mut one, None).is_err() { break; }
            let [Some(item)] = one else { break };
            let text = |kind: SIGDN| item.GetDisplayName(kind).ok().map(|p| { let t = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as *const _)); t }).unwrap_or_default();
            let target = item.cast::<IShellItem2>().and_then(|i| i.GetString(&TARGET)).map(|p| { let t = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as *const _)); t }).unwrap_or_default();
            let app = App { name: text(SIGDN_NORMALDISPLAY), id: text(SIGDN_PARENTRELATIVEPARSING), target };
            if !app.name.is_empty() && !app.id.is_empty() { apps.push(app); }
        }
    }
    Ok(apps)
}

/// The same as clicking it in the Start menu.
pub fn open(app: &App) -> bool {
    let id = HSTRING::from(format!("shell:AppsFolder\\{}", app.id));
    aside(move || unsafe { ShellExecuteW(None, w!("open"), &id, None, None, SW_SHOWNORMAL) }.0 as isize > 32).unwrap_or(false)
}

fn words(t: &str) -> Vec<String> { t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect() }

/// The app they mean by "roblox" or "vs code". The closest name wins, and of those the shortest.
pub fn find<'a>(apps: &'a [App], wanted: &str) -> Option<&'a App> {
    let want: Vec<String> = words(wanted).into_iter().filter(|w| !["the", "app", "exe"].contains(&w.as_str())).collect();
    if want.is_empty() { return None; }
    let near = |name: &str| {
        let have = words(name);
        if have.concat() == want.concat() { return Some(0); }
        if have.starts_with(&want) { return Some(1); }
        if want.iter().all(|w| have.contains(w)) { return Some(2); }
        // "vs code", "gimp 2" or "edge browser"
        if have.concat().starts_with(&want.concat()) || want.iter().all(|w| have.iter().any(|h| h.starts_with(w.as_str()))) { return Some(3); }
        let short: String = have.iter().filter_map(|w| w.chars().next()).collect();
        if want.concat().len() > 1 && short == want.concat() { return Some(4); }
        (have.iter().all(|h| want.contains(h))).then_some(5)
    };
    apps.iter().filter(|a| !words(&a.name).iter().any(|w| ["uninstall", "uninstaller", "disinstalla", "readme"].contains(&w.as_str())))
        .filter_map(|a| Some((near(&a.name)?, a.name.chars().count(), &a.name, a))).min_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2))).map(|a| a.3)
}

/// Some that sound a little like it, for when there's none with that name.
pub fn alike(apps: &[App], wanted: &str) -> Vec<String> {
    let want = words(wanted);
    let close = |a: &App| words(&a.name).iter().any(|h| want.iter().any(|w| w.len() > 2 && h.len() > 2 && (h.contains(w.as_str()) || w.contains(h.as_str()))));
    let mut names: Vec<String> = apps.iter().filter(|a| close(a)).map(|a| a.name.clone()).collect();
    names.sort();
    names.dedup();
    names.truncate(6);
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loose_name_finds_the_right_app() {
        let apps: Vec<App> = ["Roblox Studio", "Roblox Player", "Uninstall Roblox", "Visual Studio Code", "Visual Studio 2022", "Notepad", "Notepad++", "Microsoft Edge", "Paint", "Paint 3D", "Google Chrome"]
            .iter().map(|n| App { name: n.to_string(), id: n.to_string(), target: String::new() }).collect();
        for (say, name) in [("roblox", "Roblox Player"), ("Roblox Studio", "Roblox Studio"), ("the roblox app", "Roblox Player"), ("edge", "Microsoft Edge"), ("chrome", "Google Chrome"), ("notepad", "Notepad"), ("paint", "Paint"),
            ("paint3d", "Paint 3D"), ("visual studio code", "Visual Studio Code"), ("vsc", "Visual Studio Code"), ("notepad.exe", "Notepad"), ("Google Chrome browser", "Google Chrome")] {
            assert_eq!(find(&apps, say).map(|a| a.name.as_str()), Some(name), "{say}");
        }
        for say in ["minecraft", "", "app", "x"] { assert_eq!(find(&apps, say), None, "{say}"); }
        assert_eq!(alike(&apps, "robloxx"), ["Roblox Player", "Roblox Studio", "Uninstall Roblox"]);
    }

    #[test]
    #[ignore = "needs a real Start menu"]
    fn the_start_menu_has_apps_in_it() {
        let began = std::time::Instant::now();
        let apps = all();
        println!("{} apps in {:?}, {} with a file", apps.len(), began.elapsed(), apps.iter().filter(|a| !a.target.is_empty()).count());
        for say in ["notepad", "roblox", "calculator", "paint", "terminal", "powershell", "edge", "discord", "character map"] { println!("{say}: {:?}", find(&apps, say)); }
        assert!(apps.len() > 10);
    }
}
