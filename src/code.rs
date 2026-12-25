//! Answers from your own Claude Code, so a Claude plan is enough and no key is needed.
//!
//! You open Claude Code yourself, signed in with your own plan. It starts a tiny second copy of Deskling (`--link`), which
//! passes messages along: what you say goes in as a "channel" message, and the answer comes back through a tool.
//! You can also type right in that window: then Claude uses the same tools without a question number, and we do it all the same.
//! In that window Claude may use no tools except these two, so it can't touch your files or run anything by itself. If you allow
//! clicking and typing, its answers can ask for that, and `hands` decides what's really done.
use std::collections::{HashMap, VecDeque};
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
/// Not a sign of life for this long, and it gets a reminder.
const REMIND_AFTER: Duration = Duration::from_secs(15);
/// It has already looked at the picture, so it's surely awake.
const REMIND_SEEN: Duration = Duration::from_secs(8);
const ANSWER_FOR: Duration = Duration::from_secs(40);
const REMEMBERED: usize = 20;
const TRY_AGAIN: Duration = Duration::from_secs(2);
/// How long the small copy waits for Deskling to do what Claude asked.
const ANSWER_IN: Duration = Duration::from_secs(10);
const MOST_TYPED: usize = 8;
const MAX_LINE: u64 = 256 * 1024;

// ---- the app's side -------------------------------------------------------------------------

/// A question, and the window it went to.
struct Open { tell: Sender<String>, text: String, pictures: Vec<Shot>, line: u64, stirred: Instant, seen: bool }

/// A picture, and what the screen on it is called.
pub type Shot = (String, Arc<Vec<u8>>);

/// Something Claude does because of what you typed in its own window, so there's no question of ours that it belongs to.
#[derive(Debug, PartialEq)]
pub enum Typed { Say { asked: String, text: String },
    /// `screen` is the one Claude wants to see, if it said so. `show` means they want something highlighted.
    Look { asked: String, screen: String, show: bool, back: Back } }

/// Which call is waiting for the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Back { line: u64, call: u64 }

struct Hub {
    /// Only a program that can read your settings folder knows this, so nobody else can listen in.
    key: String,
    /// Every window that's connected. The last one is the newest, and questions go there.
    lines: Vec<(u64, Sender<String>)>,
    next: u64,
    asked: HashMap<String, Open>,
    /// The last ones that got their answer.
    over: VecDeque<String>,
    typed: VecDeque<Typed>,
}

static HUB: Mutex<Option<Hub>> = Mutex::new(None);
/// All the buddies are hidden, so nobody can do anything about what's typed in Claude Code's window.
static AWAY: AtomicBool = AtomicBool::new(false);
const NOBODY: &str = "Their buddies are hidden right now, because they hid them or because an app fills the whole screen. Tell them to leave full screen, or to click Deskling's icon next to the clock.";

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
        *h = Some(Hub { key, lines: Vec::new(), next, asked: HashMap::new(), over: VecDeque::new(), typed: VecDeque::new() });
    });
}

/// The number of the window that questions go to. Another window has another number.
pub fn line() -> Option<u64> { hub(|h| h.as_ref()?.lines.last().map(|l| l.0)) }

/// The next thing that came from Claude Code's own window.
pub fn typed() -> Option<Typed> { hub(|h| h.as_mut()?.typed.pop_front()) }

/// While the buddies are hidden, whatever is typed there is turned down right away instead of done much later.
pub fn hidden(away: bool) {
    AWAY.store(away, Ordering::Relaxed);
    if away { while let Some(t) = typed() { if let Typed::Look { back, .. } = t { show(back, Err(NOBODY)); } } }
}

/// The first one has its own place, because a window that was opened by an older version only knows that one.
fn with_pictures(about: &str, p: &[Shot]) -> Value {
    let mut reply = json!({"ok": true, "msg": about});
    if let Some((_, first)) = p.first() { reply["picture"] = json!(base64(first)); }
    if p.len() > 1 { reply["names"] = json!(p.iter().map(|s| &s.0).collect::<Vec<_>>()); reply["more"] = json!(p[1..].iter().map(|s| base64(&s.1)).collect::<Vec<_>>()); }
    reply
}

/// Hands over the pictures it asked for, or says why there are none.
pub fn show(back: Back, pictures: Result<(&str, &[Shot]), &str>) {
    let mut reply = match pictures {
        Ok((about, p)) => with_pictures(about, p),
        Err(why) => json!({"ok": false, "msg": why}),
    };
    reply["reply"] = json!(back.call);
    hub(|h| if let Some(l) = h.as_ref().and_then(|h| h.lines.iter().find(|l| l.0 == back.line)) { let _ = l.1.send(reply.to_string()); });
}

/// What's said to a buddy, on its way to Claude Code.
pub struct Said<'a> { pub text: &'a str, pub buddy: &'a str, pub style: &'a str, pub pictures: Vec<Shot> }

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
        if !s.pictures.is_empty() { meta["picture"] = json!("yes"); }
        // Small models sometimes only write the answer in their own window, where nobody hears it.
        let remind = if s.pictures.is_empty() { "" } else { "\n\n(First call look with this question number, then pass your answer to the answer tool, tags and all, also when it's [done]. What you only write in this window isn't heard.)" };
        let (line, window) = h.lines.last()?;
        window.send(json!({"ask": {"content": format!("{}{remind}", s.text), "meta": meta}}).to_string()).ok()?;
        h.asked.insert(id.clone(), Open { tell, text: s.text.chars().take(1000).collect(), pictures: s.pictures.clone(), line: *line, stirred: Instant::now(), seen: false });
        Some(id)
    }).ok_or(Trouble::Unreachable)?;
    let mut reminded = false;
    let end = loop {
        match done.recv_timeout(Duration::from_millis(100)) {
            Ok(text) => break Ok(text),
            Err(RecvTimeoutError::Disconnected) => break Err(Trouble::Unreachable),
            Err(_) if stop.load(Ordering::Relaxed) => break Err(Trouble::Cancelled),
            Err(_) => {
                let (quiet, patience) = hub(|h| h.as_ref()?.asked.get(&id).map(|o| (o.stirred.elapsed(), if o.seen { REMIND_SEEN } else { REMIND_AFTER }))).unwrap_or_default();
                if quiet > ANSWER_FOR { break Err(Trouble::TooSlow); }
                // It's done, but only wrote something in its own window, or thought this wasn't meant for it.
                if quiet > patience && !std::mem::replace(&mut reminded, true) { remind(&id, s.buddy); }
            }
        }
    };
    hub(|h| h.as_mut().and_then(|h| h.asked.remove(&id)));
    end
}

/// Sends the question's number once more, in case it was passed over.
fn remind(id: &str, buddy: &str) {
    let text = format!("(A reminder from Deskling: question {id} still has no answer, and the user is waiting. It's their own message, and you speak for every buddy. Pass what {} says to the answer tool now, with question {id}. If you just did, there's nothing left to do.)", plain(buddy));
    hub(|h| {
        let h = h.as_ref()?;
        let line = h.asked.get(id)?.line;
        h.lines.iter().find(|l| l.0 == line)?.1.send(json!({"ask": {"content": text, "meta": {"question": id, "buddy": plain(buddy)}}}).to_string()).ok()
    });
}

/// What Claude does with one of its two tools. None means the answer follows later, through `show`.
fn called(h: &mut Hub, mine: u64, call: &Value, away: bool) -> Option<Value> {
    let id = call["question"].as_str().map(|q| q.trim().to_string()).unwrap_or_else(|| call["question"].to_string());
    if !id.starts_with(|c: char| c.is_ascii_digit()) { return if away { Some(json!({"ok": false, "msg": NOBODY})) } else { typed_there(h, mine, call) }; }
    let late = json!({"ok": false, "msg": "They're no longer waiting for that question. If they typed this right in this window, call the tool again without a question number."});
    // Said twice, after a reminder perhaps. Being told it's late, it would only say it once more.
    if call["what"] == "answer" && h.over.contains(&id) { return Some(json!({"ok": true, "msg": "That one already has its answer. There's nothing left to do."})); }
    let Some(open) = h.asked.get_mut(&id) else { return Some(late) };
    (open.stirred, open.seen) = (Instant::now(), true);
    Some(match call["what"].as_str() {
        // Several pictures are all the screens it may see, so naming one doesn't need another look.
        Some("look") if open.pictures.len() > 1 || !open.pictures.is_empty() && call["screen"].as_str().map_or(true, |s| s.trim().is_empty()) => with_pictures("Their screen right now", &open.pictures),
        // It understood better than we did that this is about the screen, or it wants to see another one.
        Some("look") => { let mut mine_too = call.clone(); mine_too["asked"] = json!(open.text); return if away { Some(json!({"ok": false, "msg": NOBODY})) } else { typed_there(h, mine, &mine_too) }; }
        Some("answer") => {
            let text: String = call["text"].as_str().unwrap_or("").chars().take(4000).collect();
            if open.tell.send(text).is_err() { return Some(late); }
            h.asked.remove(&id);
            h.over.push_back(id);
            if h.over.len() > REMEMBERED { h.over.pop_front(); }
            json!({"ok": true, "msg": "Said."})
        }
        _ => json!({"ok": false, "msg": "unknown tool"}),
    })
}

/// It answers something you typed in its own window.
fn typed_there(h: &mut Hub, mine: u64, call: &Value) -> Option<Value> {
    if h.typed.len() >= MOST_TYPED { return Some(json!({"ok": false, "msg": "Too much at once. Wait a moment."})); }
    let short = |v: &Value, most| v.as_str().unwrap_or("").chars().take(most).collect::<String>().trim().to_string();
    let asked = short(&call["asked"], 1000);
    match (call["what"].as_str(), call["call"].as_u64()) {
        (Some("look"), Some(n)) => { h.typed.push_back(Typed::Look { asked, screen: short(&call["screen"], 30), show: call["highlight"] == true || call["highlight"] == "true", back: Back { line: mine, call: n } }); None }
        (Some("answer"), _) => {
            let text = short(&call["text"], 4000);
            if text.is_empty() { return Some(json!({"ok": false, "msg": "There's nothing to say in it."})); }
            h.typed.push_back(Typed::Say { asked, text });
            Some(json!({"ok": true, "msg": "Said."}))
        }
        _ => Some(json!({"ok": false, "msg": "unknown tool"})),
    }
}

/// Keeps the line to Claude Code open until one side closes. Called on the connection's own thread.
pub fn serve(args: &Value, mut reader: BufReader<TcpStream>, mut writer: TcpStream) -> std::io::Result<()> {
    let (tell, lines) = channel::<String>();
    let mine = hub(|h| {
        let h = h.as_mut().filter(|h| !h.key.is_empty() && args["key"].as_str() == Some(h.key.as_str()))?;
        h.next += 1;
        h.lines.push((h.next, tell.clone()));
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
            let Some(h) = h.as_mut() else { return false };
            let Some(mut reply) = called(h, mine, &call, AWAY.load(Ordering::Relaxed)) else { return true };
            reply["reply"] = call["call"].clone();
            tell.send(reply.to_string()).is_ok()
        });
        if !still { break; }
    }
    hub(|h| if let Some(h) = h.as_mut() {
        h.lines.retain(|l| l.0 != mine);
        h.typed.retain(|t| !matches!(t, Typed::Look { back, .. } if back.line == mine));
        h.asked.retain(|_, q| q.line != mine);        // whoever is waiting hears about it right away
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

/// No tools of its own, only our two (`dontAsk` refuses all others, such as connectors from your account), and none of your other settings.
/// Clicking and typing goes through our answer tool too, and only works after you allowed it.
fn arguments(model: &str) -> String {
    let model = MODELS.iter().find(|m| **m == model).unwrap_or(&MODELS[0]);
    format!("--model {model} --effort low --tools \"\" --permission-mode dontAsk --allowedTools mcp__{NAME}__answer,mcp__{NAME}__look --setting-sources project,local --system-prompt-file {RULES} --dangerously-load-development-channels server:{NAME}")
}

/// Things from your account and your other projects that have no business in a chat with pets.
const QUIET: [(&str, &str); 3] = [("ENABLE_CLAUDEAI_MCP_SERVERS", "false"), ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"), ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")];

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
    for (name, value) in QUIET { std::env::set_var(name, value); }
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

    fn call(&self, number: u64, what: &str, args: &Value) -> Result<Value, &'static str> {
        const SHUT: &str = "Deskling isn't open right now.";
        let (tell, done) = channel();
        if let Ok(mut w) = self.waiting.lock() { w.insert(number, tell); }
        let message = json!({"call": number, "what": what, "question": args["question"], "text": args["text"], "asked": args["asked"], "screen": args["screen"], "highlight": args["highlight"]});
        let sent = self.line.lock().ok().and_then(|mut l| l.as_mut()?.write_all(format!("{message}\n").as_bytes()).ok()).is_some();
        let answer = if !sent { Err(SHUT) } else {
            done.recv_timeout(ANSWER_IN).map_err(|e| if e == RecvTimeoutError::Timeout { "Deskling is busy and didn't answer. Try again in a moment." } else { SHUT })
        };
        if let Ok(mut w) = self.waiting.lock() { w.remove(&number); }
        answer
    }
}

fn tools() -> Value {
    let question = json!({"type": "string", "description": "The question number in the message's tag. Leave it out if the message has no tag, because they typed it right in this window."});
    let asked = json!({"type": "string", "description": "Only without a question number: what they typed, word for word"});
    json!([
        {"name": "answer", "description": "Says this out loud as the buddy, in its speech bubble. Use it exactly once for every message.",
         "inputSchema": {"type": "object", "properties": {"question": question, "text": {"type": "string", "description": "What the buddy says, starting with its [tags] if there are any"}, "asked": asked}, "required": ["text"]}},
        {"name": "look", "description": "Shows you the user's screen as it is right now, and tells you how to highlight things on it. Only use it when what they just said or typed is about their screen.",
         "inputSchema": {"type": "object", "properties": {"question": question, "asked": asked,
             "screen": {"type": "string", "description": "Only if they have several and mean a certain one: \"left\", \"right\", \"other\", a number, or \"both\" to see all of them at once"},
             "highlight": {"type": "boolean", "description": "true if they want something highlighted, pointed at or explained step by step, or ask where to click. You then also get a list of the buttons"}}}},
    ])
}

fn greeting(params: &Value) -> Value {
    let wanted = params["protocolVersion"].as_str();
    let version = wanted.filter(|v| PROTOCOLS.contains(v)).unwrap_or(PROTOCOLS[0]);
    json!({"protocolVersion": version, "capabilities": {"experimental": {"claude/channel": {}}, "tools": {}}, "serverInfo": {"name": NAME, "version": env!("CARGO_PKG_VERSION")},
           "instructions": format!("What the user says to their desktop pets arrives as <channel source=\"{NAME}\" question=\"...\" buddy=\"...\">. Reply to every message with the answer tool, once, passing its question number. Only what you pass there reaches the user. If the tag has picture=\"yes\", use the look tool first. They can also type in this window. Such a message has no tag: use the same tools, without a question number.")})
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
                let r = link.call(number, what, &msg["params"]["arguments"]).unwrap_or_else(|why| json!({"ok": false, "msg": why}));
                let mut content = vec![json!({"type": "text", "text": r["msg"]})];
                let names = r["names"].as_array().cloned().unwrap_or_default();
                for (i, p) in r["picture"].as_str().into_iter().chain(r["more"].as_array().into_iter().flatten().filter_map(Value::as_str)).enumerate() {
                    if let Some(n) = names.get(i).and_then(Value::as_str) { content.push(json!({"type": "text", "text": format!("Their {n}:")})); }
                    content.push(json!({"type": "image", "data": p, "mimeType": "image/jpeg"}));
                }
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
        hub(|h| *h = Some(Hub { key: "right".into(), lines: Vec::new(), next: 0, asked: HashMap::new(), over: VecDeque::new(), typed: VecDeque::new() }));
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
        let connected = || line().is_some();
        let go = AtomicBool::new(false);
        let said = |picture: bool| Said { text: "hi <there>", buddy: "Bean \"the\" <best>", style: "", pictures: if picture { vec![("left screen".into(), Arc::new(vec![1, 2, 3]))] } else { Vec::new() } };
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
            let done = next();
            send(json!({"call": 3, "what": "answer", "question": id, "text": "Hello again!"}));
            assert!(next()["msg"].as_str().unwrap().contains("already"), "it isn't told to say it once more");
            // Typed in its own window: no question number, and the picture comes from the app.
            send(json!({"call": 4, "what": "look", "asked": "what's on my screen", "screen": "both", "highlight": true}));
            let mine = loop { if let Some(t) = typed() { break t; } std::thread::sleep(Duration::from_millis(5)); };
            let Typed::Look { asked, screen, show: wants, back } = mine else { panic!("{mine:?}") };
            assert_eq!((asked.as_str(), screen.as_str(), wants, back.call), ("what's on my screen", "both", true, 4));
            show(Back { line: back.line + 1, ..back }, Err("for another window"));
            show(back, Ok(("Both screens", &[("left screen".into(), Arc::new(vec![1, 2, 3])), ("right screen".into(), Arc::new(vec![4]))])));
            let seen = next();
            assert_eq!((seen["picture"].as_str(), seen["msg"].as_str(), seen["reply"].as_u64()), (Some("AQID"), Some("Both screens"), Some(4)));
            assert_eq!((&seen["names"], &seen["more"]), (&json!(["left screen", "right screen"]), &json!(["BA=="])));
            send(json!({"call": 5, "what": "answer", "question": "", "asked": "dance", "text": " [dance] Watch this! "}));
            assert_eq!(next()["ok"], true);
            assert_eq!(typed(), Some(Typed::Say { asked: "dance".into(), text: "[dance] Watch this!".into() }));
            send(json!({"call": 6, "what": "answer", "question": null, "text": " "}));
            assert_eq!((next()["ok"].as_bool(), typed()), (Some(false), None));
            (q, picture, late, done)
        });
        assert_eq!(ask(&said(true), &go), Ok("[wave] Hello!".into()));
        let (q, picture, late, done) = answers.join().unwrap();
        let text = q["ask"]["content"].as_str().unwrap();
        assert!(text.starts_with("hi <there>\n\n(") && text.contains("answer tool"), "{text}");
        assert_eq!((q["ask"]["meta"]["buddy"].as_str(), q["ask"]["meta"]["picture"].as_str()), (Some("Bean the best"), Some("yes")));
        assert_eq!((picture["picture"].as_str(), picture["reply"].as_u64()), (Some("AQID"), Some(1)));
        assert_eq!((late["ok"].as_bool(), done["ok"].as_bool()), (Some(false), Some(true)));
        // Its window was closed, which happened when the thread above ended.
        let began = Instant::now();
        while connected() && began.elapsed().as_secs() < 5 { std::thread::sleep(Duration::from_millis(20)); }
        assert!(!connected());
        assert_eq!(ask(&said(false), &go), Err(Trouble::Unreachable));

        // Two windows are open: the newest one is asked, but what's typed in the other one still works.
        let ((mut c1, mut r1, _), first) = (dial("right"), line());
        let ((c2, mut r2, _), second) = (dial("right"), line());
        assert!(first.is_some() && second > first);
        let asking = std::thread::spawn(|| ask(&Said { text: "both?", buddy: "Bean", style: "", pictures: Vec::new() }, &AtomicBool::new(false)));
        let read = |r: &mut BufReader<TcpStream>| { let mut t = String::new(); r.read_line(&mut t).unwrap(); serde_json::from_str::<Value>(&t).unwrap() };
        let id = read(&mut r2)["ask"]["meta"]["question"].as_str().unwrap().to_string();
        c1.write_all(b"{\"call\":1,\"what\":\"answer\",\"asked\":\"hi\",\"text\":\"From the old one\"}\n").unwrap();
        assert_eq!(read(&mut r1)["ok"], true);
        assert_eq!(typed(), Some(Typed::Say { asked: "hi".into(), text: "From the old one".into() }));
        c1.write_all(b"{\"call\":2,\"what\":\"look\",\"asked\":\"look\"}\n").unwrap();
        let mut look = None;
        while look.is_none() { look = typed(); }
        let Some(Typed::Look { back, .. }) = look else { panic!("{look:?}") };
        show(back, Err("not now"));
        assert_eq!(read(&mut r1)["msg"], "not now");
        // Closing the newest one ends its question, and the other window takes over.
        let _ = c2.shutdown(std::net::Shutdown::Both);
        assert_eq!(asking.join().unwrap(), Err(Trouble::Unreachable), "question {id} was for the window that closed");
        assert_eq!(line(), first);
        let _ = c1.shutdown(std::net::Shutdown::Both);
    }

    #[test]
    fn nothing_typed_there_is_kept_while_the_buddies_are_hidden() {
        let mut h = Hub { key: "k".into(), lines: Vec::new(), next: 0, asked: HashMap::new(), over: VecDeque::new(), typed: VecDeque::new() };
        for call in [json!({"call": 1, "what": "look", "asked": "look at my screen"}), json!({"call": 2, "what": "answer", "asked": "dance", "text": "[dance] Yes!"})] {
            let r = called(&mut h, 1, &call, true).expect("an answer right away");
            assert_eq!((r["ok"].as_bool(), r["msg"].as_str()), (Some(false), Some(NOBODY)));
        }
        assert!(h.typed.is_empty());
        assert!(called(&mut h, 1, &json!({"call": 3, "what": "look", "asked": "look"}), false).is_none() && h.typed.len() == 1);
    }

    #[test]
    fn it_may_look_for_itself_when_a_question_turns_out_to_be_about_the_screen() {
        let (tell, _done) = channel();
        let mut h = Hub { key: "k".into(), lines: Vec::new(), next: 0, asked: HashMap::new(), over: VecDeque::new(), typed: VecDeque::new() };
        h.asked.insert("7".into(), Open { tell, text: "and the other one?".into(), pictures: vec![("left screen".into(), Arc::new(vec![1]))], line: 1, stirred: Instant::now(), seen: false });
        assert_eq!(called(&mut h, 1, &json!({"call": 1, "what": "look", "question": "7"}), false).unwrap()["picture"], "AQ==");
        assert!(called(&mut h, 1, &json!({"call": 2, "what": "look", "question": "7", "screen": "right"}), false).is_none());
        assert_eq!(h.typed.pop_front(), Some(Typed::Look { asked: "and the other one?".into(), screen: "right".into(), show: false, back: Back { line: 1, call: 2 } }));
        assert_eq!(called(&mut h, 1, &json!({"call": 3, "what": "look", "question": "7", "screen": "right"}), true).unwrap()["msg"], NOBODY);
        assert_eq!(called(&mut h, 1, &json!({"call": 4, "what": "answer", "question": "7", "text": "Got it"}), false).unwrap()["ok"], true, "it can still answer");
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
        assert!(a.contains("--model haiku") && a.contains("--tools \"\"") && a.contains("--permission-mode dontAsk") && a.ends_with("server:deskling-chat"));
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
