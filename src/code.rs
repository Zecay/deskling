//! Answers from your own Claude Code, so a Claude plan is enough and no key is needed.
//!
//! You open Claude Code yourself, signed in with your own plan. It starts a tiny second copy of Deskling (`--link`), which
//! passes messages along: what you say goes in as a "channel" message, and the answer comes back through a tool.
//! In that window Claude has no tools except these two, so it can't touch your files or run anything.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::core::{w, HSTRING};
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::net::{base64, Trouble};
use crate::{ai, ipc, settings};

/// How settings and permissions call it.
pub const SOURCE: &str = "claude-code";
/// How Claude Code calls us. Not just "deskling", because that's what people name the tools that move the buddies.
pub const NAME: &str = "deskling-chat";
pub const GET: &str = "https://code.claude.com/docs/en/setup";
pub const MODELS: [&str; 3] = ["haiku", "sonnet", "opus"];
const RULES: &str = "buddy.md";
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const ANSWER_FOR: Duration = Duration::from_secs(90);
const TRY_AGAIN: Duration = Duration::from_secs(2);
const MAX_LINE: u64 = 256 * 1024;

// ---- the app's side -------------------------------------------------------------------------

struct Open { tell: Sender<String>, picture: Option<Arc<Vec<u8>>> }

struct Hub {
    /// Only a program that can read your settings folder knows this, so nobody else can listen in.
    key: String,
    line: Option<(u64, Sender<String>)>,
    next: u64,
    asked: HashMap<String, Open>,
}

static HUB: Mutex<Option<Hub>> = Mutex::new(None);

fn hub<T>(f: impl FnOnce(&mut Option<Hub>) -> T) -> T { f(&mut HUB.lock().unwrap_or_else(|e| e.into_inner())) }

fn key_file() -> PathBuf { settings::default_path().with_file_name("link.key") }

fn random_key() -> String {
    let mut bytes = [0u8; 24];
    if unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_err() { return String::new(); }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Gets ready for Claude Code to connect. Every run has its own key.
pub fn prepare() {
    hub(|h| {
        if h.is_some() { return; }
        let key = random_key();
        let file = key_file();
        if let Some(dir) = file.parent() { let _ = std::fs::create_dir_all(dir); }
        let key = if std::fs::write(&file, &key).is_ok() { key } else { String::new() };
        // Numbers never repeat, also when Deskling restarts while Claude Code stays open.
        let next = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() % 1_000_000 * 10);
        *h = Some(Hub { key, line: None, next, asked: HashMap::new() });
    });
}

pub fn connected() -> bool { hub(|h| h.as_ref().is_some_and(|h| h.line.is_some())) }

/// What's said to a buddy, on its way to Claude Code.
pub struct Said<'a> { pub text: &'a str, pub buddy: &'a str, pub style: &'a str, pub picture: Option<Arc<Vec<u8>>> }

/// These end up inside a tag, so nothing in them may close it.
fn plain(t: &str) -> String { t.chars().filter(|c| !c.is_control() && !"<>&\"".contains(*c)).collect::<String>().trim().to_string() }

/// Passes it on and waits for the answer.
pub fn ask(s: &Said, stop: &AtomicBool) -> Result<String, Trouble> {
    let (tell, done) = channel();
    let id = hub(|h| {
        let h = h.as_mut()?;
        h.next += 1;
        let id = h.next.to_string();
        let mut meta = json!({"question": id, "buddy": plain(s.buddy)});
        if !s.style.trim().is_empty() { meta["personality"] = json!(plain(s.style)); }
        if s.picture.is_some() { meta["picture"] = json!("yes"); }
        h.line.as_ref()?.1.send(json!({"ask": {"content": s.text, "meta": meta}}).to_string()).ok()?;
        h.asked.insert(id.clone(), Open { tell, picture: s.picture.clone() });
        Some(id)
    }).ok_or(Trouble::Unreachable)?;
    let began = Instant::now();
    let end = loop {
        match done.recv_timeout(Duration::from_millis(100)) {
            Ok(text) => break Ok(text),
            Err(RecvTimeoutError::Disconnected) => break Err(Trouble::Unreachable),
            Err(_) if stop.load(Ordering::Relaxed) => break Err(Trouble::Cancelled),
            Err(_) if began.elapsed() > ANSWER_FOR => break Err(Trouble::TooSlow),
            Err(_) => {}
        }
    };
    hub(|h| h.as_mut().and_then(|h| h.asked.remove(&id)));
    end
}

/// What Claude does with one of its two tools.
fn called(h: &mut Hub, call: &Value) -> Value {
    let id = call["question"].as_str().map(String::from).unwrap_or_else(|| call["question"].to_string());
    let late = json!({"ok": false, "msg": "They're no longer waiting for this one. Wait for the next message."});
    let Some(open) = h.asked.get(&id) else { return late };
    match call["what"].as_str() {
        Some("look") => match &open.picture {
            Some(p) => json!({"ok": true, "msg": "Their screen right now", "picture": base64(p)}),
            None => json!({"ok": false, "msg": "There's no picture with this message."}),
        },
        Some("answer") => {
            let text: String = call["text"].as_str().unwrap_or("").chars().take(4000).collect();
            if open.tell.send(text).is_err() { return late; }
            h.asked.remove(&id);
            json!({"ok": true, "msg": "Said."})
        }
        _ => json!({"ok": false, "msg": "unknown tool"}),
    }
}

/// Keeps the line to Claude Code open until one side closes. Called on the connection's own thread.
pub fn serve(args: &Value, mut reader: BufReader<TcpStream>, mut writer: TcpStream) -> std::io::Result<()> {
    let (tell, lines) = channel::<String>();
    let mine = hub(|h| {
        let h = h.as_mut().filter(|h| !h.key.is_empty() && args["key"].as_str() == Some(h.key.as_str()))?;
        h.next += 1;
        // The newest window wins. Dropping the old line ends the other one.
        h.line = Some((h.next, tell.clone()));
        Some(h.next)
    });
    let Some(mine) = mine else { return writer.write_all(b"{\"ok\":false}\n") };
    writer.write_all(b"{\"ok\":true}\n")?;
    reader.get_ref().set_read_timeout(None)?;
    let ear = reader.get_ref().try_clone()?;
    std::thread::spawn(move || {
        for l in lines { if writer.write_all((l + "\n").as_bytes()).is_err() { break; } }
        let _ = ear.shutdown(std::net::Shutdown::Both);
    });
    loop {
        let mut line = Vec::new();
        if !matches!(reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line), Ok(n) if n > 0) { break; }
        let Ok(call) = serde_json::from_slice::<Value>(&line) else { break };
        let still = hub(|h| {
            let Some(h) = h.as_mut().filter(|h| h.line.as_ref().is_some_and(|l| l.0 == mine)) else { return false };
            let mut reply = called(h, &call);
            reply["reply"] = call["call"].clone();
            tell.send(reply.to_string()).is_ok()
        });
        if !still { break; }
    }
    hub(|h| if let Some(h) = h.as_mut().filter(|h| h.line.as_ref().is_some_and(|l| l.0 == mine)) {
        h.line = None;
        h.asked.clear();        // whoever is waiting hears about it right away
    });
    Ok(())
}

// ---- opening it --------------------------------------------------------------------------------

/// Where Claude Code is, or None if it isn't installed.
pub fn installed() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").map(|h| Path::new(&h).join(".local").join("bin"));
    let npm = std::env::var_os("APPDATA").map(|h| Path::new(&h).join("npm"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Only full paths, so a file that happens to lie in the current folder is never started.
    let folders: Vec<PathBuf> = home.into_iter().chain(std::env::split_paths(&path)).chain(npm).filter(|p| p.is_absolute()).collect();
    ["claude.exe", "claude.cmd"].iter().find_map(|n| folders.iter().map(|f| f.join(n)).find(|p| p.is_file()))
}

/// Which programs Claude Code should start: only us.
fn connection(exe: &str, port: u16) -> Value {
    let mut me = json!({"command": exe, "args": ["--link", "--port", port.to_string()]});
    if let Some(p) = std::env::var_os("DESKLING_SETTINGS") { me["env"] = json!({"DESKLING_SETTINGS": p.to_string_lossy()}); }
    json!({"mcpServers": {NAME: me}})
}

/// No tools of its own, only our two, and none of your other settings: a misheard sentence can't do any damage.
fn arguments(model: &str) -> String {
    let model = MODELS.iter().find(|m| **m == model).unwrap_or(&MODELS[0]);
    format!("--model {model} --effort low --tools \"\" --allowedTools mcp__{NAME}__answer,mcp__{NAME}__look --setting-sources project,local --system-prompt-file {RULES} --dangerously-load-development-channels server:{NAME}")
}

/// Settings the new window shouldn't inherit. A key there would be billed instead of your plan. And if Claude Code itself
/// started Deskling, it left notes meant for its own helpers.
fn leftover(name: &str, nested: bool) -> bool {
    let n = name.to_uppercase();
    ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"].contains(&n.as_str())
        || (nested && (n == "CLAUDECODE" || n.starts_with("ANTHROPIC_") || (n.starts_with("CLAUDE_") && !["CLAUDE_CONFIG_DIR", "CLAUDE_CODE_GIT_BASH_PATH"].contains(&n.as_str()))))
}

/// Opens Claude Code in a window of its own, in an empty folder. It asks you a few things there the first time.
pub fn open(model: &str) -> Result<(), String> {
    let app = installed().ok_or("Claude Code isn't on this PC yet")?;
    prepare();
    let folder = settings::default_path().with_file_name("claude-code");
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let config = serde_json::to_string_pretty(&connection(&exe.to_string_lossy(), ipc::port())).unwrap_or_default();
    let write = |name: &str, text: &str| {
        let file = folder.join(name);
        if std::fs::read_to_string(&file).is_ok_and(|t| t == text) { Ok(()) } else { std::fs::write(file, text) }
    };
    std::fs::create_dir_all(&folder).and_then(|()| write(".mcp.json", &config)).and_then(|()| write(RULES, &ai::rules_for_code())).map_err(|_| "Its folder couldn't be made")?;
    let nested = std::env::var_os("CLAUDECODE").is_some();
    for (name, _) in std::env::vars_os() { if name.to_str().is_some_and(|n| leftover(n, nested)) { std::env::remove_var(name); } }
    let (app, args, folder) = (HSTRING::from(app.as_os_str()), HSTRING::from(arguments(model)), HSTRING::from(folder.as_os_str()));
    let started = unsafe { ShellExecuteW(None, w!("open"), &app, &args, &folder, SW_SHOWNORMAL) }.0 as isize > 32;
    if started { Ok(()) } else { Err("Claude Code didn't open".into()) }
}

// ---- the small copy that Claude Code starts ------------------------------------------------------

type Waiting = Arc<Mutex<HashMap<u64, Sender<Value>>>>;

#[derive(Clone, Default)]
struct Link { line: Arc<Mutex<Option<TcpStream>>>, waiting: Waiting }

fn say(message: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

impl Link {
    /// Stays connected to Deskling, also when that is closed and opened again.
    fn stay(&self, port: u16) {
        loop {
            let _ = self.listen(port);
            if let Ok(mut l) = self.line.lock() { *l = None; }
            if let Ok(mut w) = self.waiting.lock() { w.clear(); }
            std::thread::sleep(TRY_AGAIN);
        }
    }

    fn listen(&self, port: u16) -> std::io::Result<()> {
        let mut conn = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), TRY_AGAIN)?;
        let key = std::fs::read_to_string(key_file())?;
        conn.write_all(format!("{}\n", json!({"cmd": "link", "args": {"key": key.trim()}})).as_bytes())?;
        let mut reader = BufReader::new(conn.try_clone()?);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        if serde_json::from_str::<Value>(&first).map_or(true, |v| v["ok"] != true) { return Ok(()); }
        if let Ok(mut l) = self.line.lock() { *l = Some(conn); }
        for line in reader.lines() {
            let Ok(v) = serde_json::from_str::<Value>(&line?) else { break };
            if v["ask"].is_object() { say(&json!({"jsonrpc": "2.0", "method": "notifications/claude/channel", "params": v["ask"]})); }
            else if let Some(t) = v["reply"].as_u64().and_then(|n| self.waiting.lock().ok()?.remove(&n)) { let _ = t.send(v); }
        }
        Ok(())
    }

    fn call(&self, number: u64, what: &str, args: &Value) -> Option<Value> {
        let (tell, done) = channel();
        self.waiting.lock().ok()?.insert(number, tell);
        let message = json!({"call": number, "what": what, "question": args["question"], "text": args["text"]});
        self.line.lock().ok()?.as_mut()?.write_all(format!("{message}\n").as_bytes()).ok()?;
        done.recv_timeout(Duration::from_secs(10)).ok()
    }
}

fn tools() -> Value {
    let question = json!({"type": "string", "description": "The question number in the message's tag"});
    json!([
        {"name": "answer", "description": "Says this out loud as the buddy, in its speech bubble. Use it exactly once for every message.",
         "inputSchema": {"type": "object", "properties": {"question": question, "text": {"type": "string", "description": "What the buddy says, starting with a [tag] if there is one"}}, "required": ["question", "text"]}},
        {"name": "look", "description": "The picture of the user's screen that came with a message that has picture=\"yes\".",
         "inputSchema": {"type": "object", "properties": {"question": question}, "required": ["question"]}},
    ])
}

fn greeting(params: &Value) -> Value {
    let wanted = params["protocolVersion"].as_str();
    let version = wanted.filter(|v| PROTOCOLS.contains(v)).unwrap_or(PROTOCOLS[0]);
    json!({"protocolVersion": version, "capabilities": {"experimental": {"claude/channel": {}}, "tools": {}}, "serverInfo": {"name": NAME, "version": env!("CARGO_PKG_VERSION")},
           "instructions": format!("What the user says to their desktop pets arrives as <channel source=\"{NAME}\" question=\"...\" buddy=\"...\">. Reply to every message with the answer tool, once, passing its question number. Only what you pass there reaches the user. If the tag has picture=\"yes\", use the look tool first.")})
}

/// Speaks with Claude Code over stdin and stdout, and with Deskling over its local port.
pub fn main(port: u16) {
    let link = Link::default();
    let (mut started, mut number) = (false, 0);
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if line.trim().is_empty() { continue; }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(method) = msg["method"].as_str() else { continue };
        if method == "notifications/initialized" && !started {
            started = true;
            let link = link.clone();
            std::thread::spawn(move || link.stay(port));
        }
        let Some(id) = msg.get("id").filter(|v| !v.is_null()) else { continue };
        let result = match method {
            "initialize" => greeting(&msg["params"]),
            "ping" => json!({}),
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => {
                number += 1;
                let what = msg["params"]["name"].as_str().unwrap_or("");
                let r = link.call(number, what, &msg["params"]["arguments"]).unwrap_or_else(|| json!({"ok": false, "msg": "Deskling isn't open right now."}));
                let mut content = vec![json!({"type": "text", "text": r["msg"]})];
                if let Some(p) = r["picture"].as_str() { content.push(json!({"type": "image", "data": p, "mimeType": "image/jpeg"})); }
                json!({"content": content, "isError": r["ok"] != true})
            }
            _ => { say(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}})); continue }
        };
        say(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// One test for the whole line, because there's only one hub.
    #[test]
    fn questions_go_out_and_answers_come_back_only_with_the_right_key() {
        hub(|h| *h = Some(Hub { key: "right".into(), line: None, next: 0, asked: HashMap::new() }));
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let dial = |key: &str| {
            let c = TcpStream::connect(at).unwrap();
            let (s, _) = l.accept().unwrap();
            let args = json!({"key": key});
            std::thread::spawn(move || { let _ = serve(&args, BufReader::new(s.try_clone().unwrap()), s); });
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            (c, r, first.trim() == "{\"ok\":true}")
        };
        let go = AtomicBool::new(false);
        let said = |picture: bool| Said { text: "hi <there>", buddy: "Bean \"the\" <best>", style: "", picture: picture.then(|| Arc::new(vec![1, 2, 3])) };
        for wrong in ["", "wrong"] { assert!(!dial(wrong).2, "{wrong}"); }
        assert_eq!((connected(), ask(&said(false), &go)), (false, Err(Trouble::Unreachable)));

        let (mut c, mut r, ok) = dial("right");
        assert!(ok && connected());
        let answers = std::thread::spawn(move || {
            let mut next = || { let mut t = String::new(); r.read_line(&mut t).unwrap(); serde_json::from_str::<Value>(&t).unwrap() };
            let q = next();
            let id = q["ask"]["meta"]["question"].as_str().unwrap().to_string();
            let mut send = |v: Value| c.write_all(format!("{v}\n").as_bytes()).unwrap();
            send(json!({"call": 1, "what": "look", "question": id}));
            let picture = next();
            send(json!({"call": 2, "what": "answer", "question": "99999", "text": "for nobody"}));
            let late = next();
            send(json!({"call": 3, "what": "answer", "question": id, "text": "[wave] Hello!"}));
            (q, picture, late, next())
        });
        assert_eq!(ask(&said(true), &go), Ok("[wave] Hello!".into()));
        let (q, picture, late, done) = answers.join().unwrap();
        assert_eq!((q["ask"]["content"].as_str(), q["ask"]["meta"]["buddy"].as_str(), q["ask"]["meta"]["picture"].as_str()), (Some("hi <there>"), Some("Bean the best"), Some("yes")));
        assert_eq!((picture["picture"].as_str(), picture["reply"].as_u64()), (Some("AQID"), Some(1)));
        assert_eq!((late["ok"].as_bool(), done["ok"].as_bool()), (Some(false), Some(true)));
        // Its window was closed, which happened when the thread above ended.
        let began = Instant::now();
        while connected() && began.elapsed().as_secs() < 5 { std::thread::sleep(Duration::from_millis(20)); }
        assert!(!connected());
        assert_eq!(ask(&said(false), &go), Err(Trouble::Unreachable));
    }

    #[test]
    fn the_new_window_uses_your_plan_and_your_own_setup() {
        for n in ["ANTHROPIC_API_KEY", "anthropic_auth_token"] { assert!(leftover(n, false) && leftover(n, true), "{n}"); }
        for n in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "ANTHROPIC_BASE_URL"] { assert!(!leftover(n, false) && leftover(n, true), "{n}"); }
        for n in ["PATH", "CLAUDE_CONFIG_DIR", "CLAUDE_CODE_GIT_BASH_PATH"] { assert!(!leftover(n, true), "{n}"); }
    }

    #[test]
    fn claude_gets_two_harmless_tools_and_nothing_else() {
        let a = arguments("haiku");
        assert!(a.contains("--model haiku") && a.contains("--tools \"\"") && a.ends_with("server:deskling-chat"));
        assert!(!a.contains("skip-permissions") && !a.contains("bypass"));
        assert!(arguments("; calc.exe").contains("--model haiku"), "a damaged settings file can't add anything");
        let names: Vec<String> = tools().as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["answer", "look"]);
        let g = greeting(&json!({"protocolVersion": "2099-01-01"}));
        assert_eq!((g["protocolVersion"].as_str(), g["capabilities"]["experimental"]["claude/channel"].is_object()), (Some("2025-06-18"), true));
        assert!(g["instructions"].as_str().unwrap().len() < 1000);
        assert_eq!(connection("C:\\x.exe", 5)["mcpServers"][NAME]["args"], json!(["--link", "--port", "5"]));
    }
}
