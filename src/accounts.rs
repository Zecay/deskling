//! Your own accounts with online AI services. None is connected until you add a key yourself.
//!
//! Keys live in Windows' Credential Manager, encrypted with your Windows sign-in. They're never written to the settings
//! file or a log, and Deskling only shows their last four characters.
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Security::Credentials::*;

use crate::code;
use crate::net::{Dialect, Site};

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    /// Who gets what you say.
    pub company: &'static str,
    address: &'static str,
    /// Where to make a key.
    pub keys: &'static str,
    /// How its keys begin.
    start: &'static str,
    /// Its model for turning speech into text, if it has one.
    pub ear: &'static str,
    /// Good first picks, the best one first. Any model that contains the text counts.
    pub first: &'static [&'static str],
    /// The models that can look at pictures, for a service that doesn't say so itself. Empty when nobody knows.
    pub sees: &'static [&'static str],
}

pub const PROVIDERS: [Provider; 5] = [
    Provider { id: "claude", name: "Claude", company: "Anthropic", address: "https://api.anthropic.com/v1", keys: "https://platform.claude.com/settings/keys", start: "sk-ant-", ear: "", first: &["claude-opus-5-6", "claude-opus"], sees: &[] },
    Provider { id: "openai", name: "ChatGPT", company: "OpenAI", address: "https://api.openai.com/v1", keys: "https://platform.openai.com/api-keys", start: "sk-", ear: "whisper-1", first: &["gpt-"], sees: &[] },
    Provider { id: "gemini", name: "Gemini", company: "Google", address: "https://generativelanguage.googleapis.com/v1beta/openai", keys: "https://aistudio.google.com/apikey", start: "AIza", ear: "", first: &["gemini-flash-latest", "flash"], sees: &[] },
    Provider { id: "groq", name: "Groq", company: "Groq", address: "https://api.groq.com/openai/v1", keys: "https://console.groq.com/keys", start: "gsk_", ear: "whisper-large-v3-turbo", first: &["gpt-oss-120b", "gpt-oss", "qwen3.8", "qwen"], sees: &["qwen3.8", "vision"] },
    Provider { id: "openrouter", name: "OpenRouter", company: "OpenRouter", address: "https://openrouter.ai/api/v1", keys: "https://openrouter.ai/keys", start: "sk-or-", ear: "", first: &["openrouter/auto"], sees: &[] },
];

/// Any other service that speaks the same language as OpenAI, at an address you type in.
pub const OTHER: &str = "other";

pub fn provider(id: &str) -> Option<&'static Provider> { PROVIDERS.iter().find(|p| p.id == id) }

pub fn name(source: &str) -> &str { if source == code::SOURCE { "Claude Code" } else { provider(source).map_or("Your service", |p| p.name) } }
pub fn company(source: &str) -> &str { if source == code::SOURCE { "Anthropic" } else { provider(source).map_or("the service you connected", |p| p.company) } }

/// Where this source lives. The address only matters for "other".
pub fn site(source: &str, address: &str) -> Option<Site> {
    let Some(p) = provider(source) else { return (source == OTHER).then(|| Site::parse(address)).flatten() };
    let mut site = Site::parse(p.address)?;
    if p.id == "claude" { site.dialect = Dialect::Claude; }
    Some(site)
}

/// Whose key this is, going by how it begins.
fn maker(key: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().filter(|p| p.start.len() > 3 && key.starts_with(p.start)).max_by_key(|p| p.start.len())
}

// ---- keys -------------------------------------------------------------------------------

/// Text that's wiped from memory when it's no longer needed.
pub struct Secret(pub String);
impl Drop for Secret {
    fn drop(&mut self) { for b in unsafe { self.0.as_bytes_mut() } { unsafe { std::ptr::write_volatile(b, 0); } } }
}

pub struct Key(Secret);

impl Key {
    /// Takes a pasted key, with or without quotes and spaces around it.
    pub fn new(text: &str) -> Option<Key> {
        let t = text.trim().trim_matches(['"', '\'', '`']);
        let t = t.strip_prefix("Bearer ").unwrap_or(t).trim();
        ((8..=600).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_graphic())).then(|| Key(Secret(t.to_string())))
    }
    pub fn reveal(&self) -> &str { &self.0 .0 }
    pub fn tail(&self) -> String { self.reveal()[self.reveal().len() - 4..].to_string() }
}

/// Checks a pasted key before anything is done with it. The problem is worded for the user.
pub fn check(source: &str, pasted: &str) -> Result<Key, String> {
    let key = Key::new(pasted).ok_or("Copy your key first, then press Paste key")?;
    match (maker(key.reveal()), provider(source)) {
        // Sending someone's key to a different company would give it away.
        (Some(m), p) if p.map_or(true, |p| p.id != m.id) => Err(format!("That's a {} key, so it wasn't used here", m.name)),
        (None, Some(p)) if !key.reveal().starts_with(p.start) && p.id != "gemini" => Err(format!("That doesn't look like a {} key", p.name)),
        _ => Ok(key),
    }
}

/// A copy running with its own settings file is a test, so it must not touch the real keys.
fn target(source: &str) -> HSTRING {
    HSTRING::from(format!("Deskling{}/{source}", if cfg!(test) || std::env::var_os("DESKLING_SETTINGS").is_some() { " test" } else { "" }))
}

/// Saves the key for one service. It's tied to that address, so it can't end up anywhere else.
pub fn save(source: &str, host: &str, key: &Key) -> bool {
    let (name, mut host): (HSTRING, Vec<u16>) = (target(source), host.encode_utf16().chain([0]).collect());
    let mut bytes = Secret(key.reveal().to_string());
    let cred = CREDENTIALW {
        Flags: CRED_FLAGS(0), Type: CRED_TYPE_GENERIC, TargetName: PWSTR(name.as_ptr() as *mut u16), Comment: PWSTR::null(), LastWritten: FILETIME::default(),
        CredentialBlobSize: bytes.0.len() as u32, CredentialBlob: unsafe { bytes.0.as_bytes_mut() }.as_mut_ptr(), Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0, Attributes: std::ptr::null_mut(), TargetAlias: PWSTR::null(), UserName: PWSTR(host.as_mut_ptr()),
    };
    unsafe { CredWriteW(&cred, 0) }.is_ok()
}

/// The key for this service, if there is one for exactly this address.
pub fn load(source: &str, host: &str) -> Option<Key> {
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        CredReadW(PCWSTR(target(source).as_ptr()), CRED_TYPE_GENERIC, 0, &mut found).ok()?;
        let c = &*found;
        if c.CredentialBlob.is_null() || c.UserName.is_null() {      // not one of ours
            CredFree(found.cast());
            return None;
        }
        let blob = std::slice::from_raw_parts_mut(c.CredentialBlob, c.CredentialBlobSize as usize);
        let same = c.UserName.to_string().is_ok_and(|h| h.eq_ignore_ascii_case(host));
        let key = std::str::from_utf8(blob).ok().filter(|_| same).and_then(Key::new);
        for b in blob { std::ptr::write_volatile(b, 0); }
        CredFree(found.cast());
        key
    }
}

pub fn remove(source: &str) { unsafe { let _ = CredDeleteW(PCWSTR(target(source).as_ptr()), CRED_TYPE_GENERIC, 0); } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_service_has_an_encrypted_address() {
        for p in &PROVIDERS {
            let s = site(p.id, "").unwrap();
            assert!(s.secure && s.port == 443 && p.keys.starts_with("https://"), "{}", p.id);
            assert_eq!(s.dialect == Dialect::Claude, p.id == "claude");
        }
        assert_eq!(site(OTHER, "https://my.server.org/v1").unwrap().host, "my.server.org");
        assert!(site(OTHER, "").is_none() && site("", "https://a.com").is_none());
    }

    #[test]
    fn a_key_for_one_company_is_never_accepted_for_another() {
        let ok = |s: &str, k: &str| check(s, k).is_ok();
        assert!(ok("claude", " sk-ant-api03-abcdefgh \r\n") && ok("openai", "\"sk-proj-abcdefgh\"") && ok("groq", "gsk_abcdefgh") && ok("gemini", "AIzaSyabcdefgh") && ok("openrouter", "sk-or-v1-abcdefgh"));
        assert!(ok("gemini", "AQ.newer-style-key") && ok(OTHER, "sk-anything-goes") && ok(OTHER, "my-own-key"));
        assert_eq!(check("openai", "sk-ant-api03-abcdefgh").err().unwrap(), "That's a Claude key, so it wasn't used here");
        assert!(!ok("openai", "sk-or-v1-abcdefgh") && !ok(OTHER, "gsk_abcdefgh") && !ok("claude", "sk-proj-abcdefgh") && !ok("claude", "AIzaSyabcdefgh"));
        for junk in ["", "short", "two words here", "line\nbreak-in-it", "sk-ant-ünicode"] { assert!(!ok("claude", junk), "{junk}"); }
    }

    #[test]
    fn keys_are_kept_by_windows_and_only_for_their_own_address() {
        let me = format!("unit-{}", std::process::id());
        let key = Key::new("sk-test-not-a-real-key-9876").unwrap();
        assert!(load(&me, "a.com").is_none());
        assert!(save(&me, "a.com", &key));
        assert_eq!(load(&me, "A.com").map(|k| (k.reveal().to_string(), k.tail())), Some(("sk-test-not-a-real-key-9876".into(), "9876".into())));
        assert!(load(&me, "b.com").is_none(), "another address never gets it");
        remove(&me);
        assert!(load(&me, "a.com").is_none());
    }
}
