//! Finding and opening Ollama, the free app that runs models on this PC, so nobody is sent to its website for no reason.
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows::core::w;
use windows::Win32::System::Registry::*;

const APP: &str = "ollama app.exe";          // the one with the tray icon, which keeps the other running
const SERVER: &str = "ollama.exe";
const NO_WINDOW: u32 = 0x0800_0000;

/// Where its installer says it is.
fn listed(root: HKEY) -> Option<PathBuf> {
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{44E83376-CE68-45EB-8FC1-393500EB558C}_is1");
    let (mut text, mut size) = ([0u16; 520], 1040u32);
    let read = unsafe { RegGetValueW(root, key, w!("InstallLocation"), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
    let end = text.iter().position(|c| *c == 0)?;
    (read.is_ok() && end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&text[..end])))
}

/// The program to start in this folder, if Ollama is there.
fn program(folder: &Path) -> Option<PathBuf> { [APP, SERVER].iter().map(|n| folder.join(n)).find(|p| p.is_file()) }

/// The program that opens Ollama, or None if it isn't installed.
pub fn installed() -> Option<PathBuf> {
    let usual = std::env::var_os("LOCALAPPDATA").map(|d| Path::new(&d).join("Programs").join("Ollama"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Only full paths, so a file that happens to lie in the current folder is never started.
    usual.into_iter().chain(listed(HKEY_CURRENT_USER)).chain(listed(HKEY_LOCAL_MACHINE)).chain(std::env::split_paths(&path).filter(|p| p.is_absolute())).find_map(|f| program(&f))
}

/// Starts it, just like clicking it in the Start menu. False means it couldn't.
pub fn open() -> bool {
    let Some(app) = installed() else { return false };
    let mut run = Command::new(&app);
    if app.ends_with(SERVER) { run.arg("serve").creation_flags(NO_WINDOW); }
    if let Some(home) = app.parent() { run.current_dir(home); }
    run.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_with_the_tray_icon_comes_first() {
        let folder = std::env::temp_dir().join(format!("deskling-ollama-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(program(&folder), None);
        std::fs::write(folder.join(SERVER), b"").unwrap();
        assert_eq!(program(&folder), Some(folder.join(SERVER)));
        std::fs::write(folder.join(APP), b"").unwrap();
        assert_eq!(program(&folder), Some(folder.join(APP)));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
