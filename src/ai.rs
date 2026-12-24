//! Talking to a model app that runs on this PC, such as Ollama or LM Studio. Off by default.
//!
//! It only ever connects to this computer: any other address is refused before a connection is made.
//! Everything slow happens on worker threads, so the buddies never wait for an answer.
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// Where the well-known model apps listen.
const KNOWN: [(u16, &str); 5] = [(11434, "Ollama"), (1234, "LM Studio"), (8080, "Local server"), (1337, "Jan"), (5001, "KoboldCpp")];
const CONNECT: Duration = Duration::from_millis(500);
const LOOK_FOR: Duration = Duration::from_secs(4);
/// The first answer waits for the whole model to load from disk, which can take minutes.
const ANSWER_FOR: Duration = Duration::from_secs(240);
const POLL: Duration = Duration::from_millis(150);     // how quickly a cancelled answer lets go
/// Model apps unload a model after about five quiet minutes.
const STILL_LOADED: Duration = Duration::from_secs(240);
const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_TOKENS: u32 = 700;
const MAX_MODELS: usize = 60;
pub const MAX_REPLY: usize = 600;
pub const REMEMBER: usize = 12;                        // messages each buddy keeps in mind

// ---- addresses ------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint { pub hosts: Vec<IpAddr>, pub port: u16, pub base: String }

impl Endpoint {
    fn local(port: u16) -> Self { Endpoint { hosts: vec![Ipv4Addr::LOCALHOST.into()], port, base: "/v1".into() } }

    /// Reads "localhost:11434" or "http://127.0.0.1:1234/v1". Anything that isn't this PC is None.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim();
        let t = if t.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) { &t[7..] } else { t };
        if t.is_empty() || t.contains("://") || t.contains('@') || t.chars().any(|c| c.is_whitespace() || c.is_control()) { return None; }
        let (place, path) = t.find('/').map_or((t, ""), |i| t.split_at(i));
        let (host, port) = if let Some(rest) = place.strip_prefix('[') {
            let (host, after) = rest.split_once(']')?;
            (host, after.strip_prefix(':').unwrap_or(""))
        } else {
            place.split_once(':').unwrap_or((place, ""))
        };
        let hosts: Vec<IpAddr> = if host.eq_ignore_ascii_case("localhost") {
            vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]
        } else {
            vec![host.parse().ok()?]
        };
        if !hosts.iter().all(IpAddr::is_loopback) { return None; }
        let port = if port.is_empty() { 80 } else { port.parse().ok().filter(|p| *p != 0)? };
        let path = path.trim_end_matches('/').trim_end_matches("/chat/completions").trim_end_matches("/models");
        let base = if path.is_empty() { "/v1".to_string() } else { path.to_string() };
        if !base.is_ascii() || base.contains(['?', '#']) { return None; }
        Some(Endpoint { hosts, port, base })
    }
}

// ---- a very small HTTP client -----------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// Nothing is listening there.
    Unreachable,
    Cancelled,
    TooSlow,
    /// The model app answered, but with an error or something unreadable.
    Refused(String),
}

struct Response { status: u16, body: Vec<u8> }

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> { hay.windows(needle.len()).position(|w| w == needle) }

/// Undoes "chunked" encoding. None means more is still coming.
fn unchunk(mut raw: &[u8]) -> Option<Result<Vec<u8>, ()>> {
    let mut out = Vec::new();
    loop {
        let end = find(raw, b"\r\n")?;
        let size = std::str::from_utf8(&raw[..end]).ok().and_then(|l| usize::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).ok());
        let Some(size) = size.filter(|s| *s <= MAX_RESPONSE) else { return Some(Err(())) };
        raw = &raw[end + 2..];
        if size == 0 { return Some(Ok(out)); }
        if raw.len() < size + 2 { return None; }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

/// The finished response once enough has arrived. `closed` means the other side has nothing more to say.
fn complete(raw: &[u8], closed: bool) -> Option<Result<Response, Trouble>> {
    let odd = || Trouble::Refused("it sent something unreadable".into());
    let Some(end) = find(raw, b"\r\n\r\n") else { return closed.then(|| Err(odd())) };
    let head = String::from_utf8_lossy(&raw[..end]);
    let body = &raw[end + 4..];
    let mut lines = head.split("\r\n");
    let Some(status) = lines.next().filter(|l| l.starts_with("HTTP/1.")).and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse::<u16>().ok()) else { return Some(Err(odd())) };
    let (mut length, mut chunked) = (None, false);
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        if name.eq_ignore_ascii_case("content-length") { length = value.trim().parse::<usize>().ok(); }
        if name.eq_ignore_ascii_case("transfer-encoding") { chunked = value.to_ascii_lowercase().contains("chunked"); }
    }
    if chunked {
        return match unchunk(body) {
            Some(Ok(body)) => Some(Ok(Response { status, body })),
            Some(Err(())) => Some(Err(odd())),
            None => closed.then(|| Err(odd())),
        };
    }
    match length {
        Some(n) if body.len() >= n => Some(Ok(Response { status, body: body[..n].to_vec() })),
        Some(_) => closed.then(|| Err(odd())),
        None => closed.then(|| Ok(Response { status, body: body.to_vec() })),
    }
}

fn http(at: &Endpoint, path: &str, body: Option<&str>, limit: Duration, stop: &AtomicBool) -> Result<Response, Trouble> {
    let began = Instant::now();
    let mut conn = at.hosts.iter().find_map(|h| TcpStream::connect_timeout(&SocketAddr::new(*h, at.port), CONNECT).ok()).ok_or(Trouble::Unreachable)?;
    let _ = conn.set_read_timeout(Some(POLL));
    let _ = conn.set_write_timeout(Some(Duration::from_secs(5)));
    let verb = if body.is_some() { "POST" } else { "GET" };
    let body = body.unwrap_or("");
    let head = format!("{verb} {}{path} HTTP/1.1\r\nHost: localhost:{}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", at.base, at.port, body.len());
    conn.write_all(head.as_bytes()).and_then(|()| conn.write_all(body.as_bytes())).map_err(|_| Trouble::Unreachable)?;
    let (mut raw, mut part) = (Vec::new(), [0u8; 16 * 1024]);
    loop {
        // Hanging up is also what tells the model app to stop working on the answer.
        if stop.load(Ordering::Relaxed) { return Err(Trouble::Cancelled); }
        if began.elapsed() > limit { return Err(Trouble::TooSlow); }
        let closed = match conn.read(&mut part) {
            Ok(0) => true,
            Ok(n) => { raw.extend_from_slice(&part[..n]); false }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
            Err(_) => true,
        };
        if raw.len() > MAX_RESPONSE { return Err(Trouble::Refused("its answer was far too long".into())); }
        if let Some(done) = complete(&raw, closed) { return done; }
    }
}

// ---- finding models ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Server { pub name: String, pub at: Endpoint, pub models: Vec<String> }

/// Models that can't hold a conversation.
fn chats(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    !["embed", "bge-", "whisper", "tts", "rerank", "minilm"].iter().any(|w| m.contains(w))
}

/// Ollama can also list models that run on its own servers. Those are never picked without being asked for.
pub fn runs_online(model: &str) -> bool { model.ends_with("-cloud") || model.ends_with(":cloud") }

fn models_at(name: &str, at: Endpoint) -> Option<Server> {
    let r = http(&at, "/models", None, LOOK_FOR, &AtomicBool::new(false)).ok().filter(|r| r.status == 200)?;
    let list: Value = serde_json::from_slice(&r.body).ok()?;
    // Ollama with nothing downloaded sends null instead of an empty list.
    if !list.get("data").is_some_and(|d| d.is_array() || d.is_null()) { return None; }
    let mut models: Vec<String> = list["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str())
        .filter(|m| !m.is_empty() && m.len() <= 200 && !m.chars().any(char::is_control) && chats(m)).take(MAX_MODELS).map(String::from).collect();
    models.sort_by_key(|m| (runs_online(m), m.to_lowercase()));
    Some(Server { name: name.into(), at, models })
}

/// Asks every place a model app could be, all at once.
fn look(address: &str) -> Vec<Server> {
    let places: Vec<(String, Endpoint)> = if address.trim().is_empty() {
        KNOWN.iter().map(|(port, name)| (name.to_string(), Endpoint::local(*port))).collect()
    } else {
        Endpoint::parse(address).map(|e| (KNOWN.iter().find(|k| k.0 == e.port).map_or("Your model app", |k| k.1).to_string(), e)).into_iter().collect()
    };
    let asked: Vec<_> = places.into_iter().map(|(name, at)| std::thread::spawn(move || models_at(&name, at))).collect();
    asked.into_iter().filter_map(|t| t.join().ok().flatten()).collect()
}

/// The model the user chose, or the first one that runs on this PC.
pub fn choose<'a>(servers: &'a [Server], wanted: &str) -> Option<(&'a Server, &'a str)> {
    let all = || servers.iter().flat_map(|s| s.models.iter().map(move |m| (s, m.as_str())));
    all().find(|(_, m)| !wanted.is_empty() && *m == wanted).or_else(|| all().find(|(_, m)| !runs_online(m)))
}

// ---- what a buddy may do while talking ----------------------------------------------------

/// Everything a model can make a buddy do. It's a fixed list of tricks, so a strange answer can't do more than look silly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trick { Act(&'static str), Fx(&'static str), Draw(&'static str), Come }

impl Trick {
    /// Its name with a capital, for people to read.
    pub fn label(self) -> String {
        let name = TRICKS.iter().find(|t| t.1 == self).map_or("", |t| t.0);
        name.chars().take(1).flat_map(char::to_uppercase).chain(name.chars().skip(1)).collect()
    }
}

const TRICKS: [(&str, Trick); 20] = [
    ("wave", Trick::Act("wave")), ("dance", Trick::Act("dance")), ("happy", Trick::Act("happy")), ("jump", Trick::Act("jump")),
    ("backflip", Trick::Act("backflip")), ("spin", Trick::Act("spin")), ("love", Trick::Act("love")), ("sit", Trick::Act("sit")),
    ("sleep", Trick::Act("sleep")), ("angry", Trick::Act("angry")), ("scared", Trick::Act("scared")), ("dizzy", Trick::Act("dizzy")),
    ("explode", Trick::Act("explode")), ("chase", Trick::Act("chase")), ("confetti", Trick::Fx("confetti")), ("fireworks", Trick::Fx("fireworks")),
    ("snow", Trick::Fx("snow")), ("heart", Trick::Draw("heart")), ("star", Trick::Draw("star")), ("come", Trick::Come),
];

/// Finds the trick in words like "dance", "Dances" or "does a backflip".
fn trick(words: &str) -> Option<Trick> {
    words.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).find_map(|w| {
        let w = w.to_lowercase();
        TRICKS.iter().find(|(name, _)| w == *name || w.strip_suffix('s') == Some(name) || w.strip_suffix("es") == Some(name)
            || w.strip_suffix("ing").is_some_and(|stem| stem == *name || name.strip_suffix('e') == Some(stem))).map(|t| t.1)
    })
}

/// The trick in a plain request like "do a backflip" or "please draw me a star". Small models sometimes miss
/// those, so the buddy makes sure. Anything less direct, like "why do people dance?", is left to the model.
fn asked_for(text: &str, name: &str) -> Option<Trick> {
    const LEAD_IN: [&str; 33] = ["please", "pls", "can", "could", "would", "will", "you", "u", "now", "hey", "hi", "ok", "okay", "and", "then", "do", "a", "an", "the", "some",
        "me", "us", "it", "make", "draw", "set", "off", "go", "let's", "lets", "give", "show", "to"];
    let words = text.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).map(str::to_lowercase);
    let first = words.into_iter().find(|w| !LEAD_IN.contains(&w.as_str()) && *w != name.to_lowercase())?;
    trick(&first)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply { pub text: String, pub trick: Option<Trick> }

impl Reply {
    /// The reply as the model should have written it. Remembering it this way keeps the model using tags.
    pub fn tagged(&self) -> String {
        match self.trick.and_then(|t| TRICKS.iter().find(|k| k.1 == t)) {
            Some((name, _)) => format!("[{name}] {}", self.text),
            None => self.text.clone(),
        }
    }
}

/// Part of a picture made of slashes, like /\\_/\\.
fn is_letter_art(line: &str) -> bool { line.contains(['/', '\\', '|', '_']) && !line.chars().any(char::is_alphanumeric) }

fn drop_between(text: &str, open: &str, close: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(open) {
        out.push_str(&rest[..i]);
        match rest[i..].find(close) {
            Some(j) => rest = &rest[i + j + close.len()..],
            None => return out,      // it never finished that thought
        }
    }
    out + rest
}

/// Turns raw model output into something a buddy can say, plus at most one trick.
pub fn read_reply(raw: &str, name: &str) -> Reply {
    let text = drop_between(raw, "<think>", "</think>");
    let text = text.rsplit("</think>").next().unwrap_or("");      // some apps cut off the opening tag
    let text = text.replace("**", "").replace("```", " ").replace('`', "");
    let art = text.lines().filter(|l| is_letter_art(l)).count() > 1;
    let text = text.lines().filter(|l| !(art && is_letter_art(l))).map(|l| l.trim_start().trim_start_matches(['#', '-', '•']).trim_start_matches("* ")).collect::<Vec<_>>().join("\n");
    let mut found = None;
    let mut said = String::new();
    let mut rest = text.as_str();
    // [dance] is what they're asked for. *dances happily* is what small models like to write instead.
    while let Some(i) = rest.find(['[', '*']) {
        let tag = rest.as_bytes()[i] == b'[';
        said.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let inside = after.find(if tag { ']' } else { '*' }).map(|j| &after[..j])
            .filter(|t| t.chars().next().is_some_and(char::is_alphabetic) && t.chars().count() <= 40 && !t.contains('\n'));
        let joined = said.chars().last().is_some_and(char::is_alphanumeric);          // 5*3 or list[i]
        let fresh = said.trim_end().chars().last().map_or(true, |c| ".!?…:\")".contains(c));   // between sentences, not in one
        match inside {
            Some(inside) if !joined && (fresh || (tag && trick(inside).is_some())) => {
                if found.is_none() { found = trick(inside); }
                said.push(' ');
                rest = &after[inside.len() + 1..];
            }
            Some(inside) if !joined && !tag => {      // *really* is only emphasis
                said.push_str(inside);
                rest = &after[inside.len() + 1..];
            }
            _ => {
                said.push(if tag { '[' } else { '*' });
                rest = after;
            }
        }
    }
    said.push_str(rest);
    let mut line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    for who in [name, "Assistant", "Deskling"] {
        if who.is_empty() { continue; }
        if let Some(tail) = line.get(..who.len()).filter(|h| h.eq_ignore_ascii_case(who)).and_then(|_| line[who.len()..].strip_prefix(':')) { line = tail.trim_start().to_string(); }
    }
    if line.starts_with('[') && line.ends_with(']') && line.matches('[').count() == 1 { line = line[1..line.len() - 1].trim().to_string(); }      // the whole answer as one long tag
    if line.len() > 2 && line.starts_with('"') && line.ends_with('"') && line.matches('"').count() == 2 { line = line[1..line.len() - 1].to_string(); }
    if line.chars().count() > MAX_REPLY {
        let cut: String = line.chars().take(MAX_REPLY - 1).collect();
        line = format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |c| c.0).trim_end_matches([',', ';', ':']));
    }
    Reply { text: line, trick: found }
}

// ---- asking -------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Message { pub mine: bool, pub text: String }

/// Who the buddy is. `style` is the user's own words about their personality.
fn persona(name: &str, style: &str, model: &str) -> String {
    let who = if name.is_empty() { "You are a tiny pixel-art pet".to_string() } else { format!("Your name is {name}. You are a tiny pixel-art pet") };
    let tricks = TRICKS.iter().map(|t| format!("[{}]", t.0)).collect::<Vec<_>>().join(" ");
    let style = if style.trim().is_empty() { "You are warm, playful and a little cheeky.".to_string() } else { format!("Your personality: {}.", style.trim().trim_end_matches('.')) };
    format!("{who} living on the user's Windows desktop. You walk on their taskbar and windows. {style}\n\
        You talk in a small speech bubble, so answer in one or two short sentences, in the same language the user writes in. Plain text only: no lists, no markdown, no emoji.\n\
        You are small but very clever, and you know as much as any good assistant. When they ask a question, always start with the correct answer. Never say you're just a pet.\n\
        You can do one trick by starting your answer with its tag. The tags are: {tricks}. If they ask for one of these, use its tag. Otherwise use a tag only when it fits. [come] walks to their mouse pointer. The tag really does the trick, so don't describe it and never draw with letters. Always add a few words after the tag.\n\
        Examples: \"dance for me\" gets \"[dance] Watch this!\", \"draw a heart\" gets \"[heart] Here you go!\", \"come here\" gets \"[come] On my way!\". A question gets its answer, without a tag.\n\
        You can't see the screen, open apps or change anything on the PC. If asked what you run on, it's the model {model}.")
}

fn error_text(body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let text = v["error"]["message"].as_str().or_else(|| v["error"].as_str()).or_else(|| v["message"].as_str()).unwrap_or("it didn't say why");
    text.chars().filter(|c| !c.is_control()).take(120).collect()
}

fn ask_model(at: &Endpoint, model: &str, messages: &[Value], stop: &AtomicBool) -> Result<String, Trouble> {
    let mut body = json!({"model": model, "messages": messages, "stream": false, "max_tokens": MAX_TOKENS, "temperature": 0.5});
    // Small talk needs no long thinking. Some models can't turn it off, and some apps don't know the option at all.
    let mut r = Response { status: 0, body: Vec::new() };
    for effort in ["none", "low", ""] {
        if effort.is_empty() { if let Some(o) = body.as_object_mut() { o.remove("reasoning_effort"); } } else { body["reasoning_effort"] = json!(effort); }
        r = http(at, "/chat/completions", Some(&body.to_string()), ANSWER_FOR, stop)?;
        if !matches!(r.status, 400 | 422) { break; }
    }
    if r.status != 200 { return Err(Trouble::Refused(error_text(&r.body))); }
    let v: Value = serde_json::from_slice(&r.body).map_err(|_| Trouble::Refused("it sent something unreadable".into()))?;
    v["choices"][0]["message"]["content"].as_str().map(String::from).ok_or_else(|| Trouble::Refused(error_text(&r.body)))
}

pub struct Question { pub buddy: u32, pub name: String, pub style: String, pub address: String, pub model: String, pub history: Vec<Message>, pub text: String }

pub enum News { Found(Vec<Server>), Answer { ticket: u64, buddy: u32, asked: String, result: Result<Reply, String> } }

/// What to tell the user, in the buddy's bubble.
fn explain(t: &Trouble) -> String {
    match t {
        Trouble::Unreachable => "I can't find a model app. Open Ollama or LM Studio, then ask me again.".into(),
        Trouble::TooSlow => "That took too long. A smaller model would be quicker.".into(),
        Trouble::Refused(why) => format!("The model app had a problem: {}.", why.trim_end_matches('.')),
        Trouble::Cancelled => String::new(),
    }
}

fn answer(q: &Question, mut servers: Vec<Server>, tell: &Sender<News>, stop: &AtomicBool) -> Result<Reply, Trouble> {
    for fresh in [false, true] {
        if fresh || servers.is_empty() {
            servers = look(&q.address);
            let _ = tell.send(News::Found(servers.clone()));
        }
        if servers.is_empty() { return Err(Trouble::Unreachable); }
        let Some((server, model)) = choose(&servers, &q.model) else {
            return Err(Trouble::Refused(format!("{} has no models yet. Download a small one in it first", servers[0].name)));
        };
        let mut messages = vec![json!({"role": "system", "content": persona(&q.name, &q.style, model)})];
        messages.extend(q.history.iter().map(|m| json!({"role": if m.mine { "assistant" } else { "user" }, "content": m.text})));
        messages.push(json!({"role": "user", "content": q.text}));
        let mut raw = ask_model(&server.at, model, &messages, stop);
        // Even good models send an empty message now and then.
        if raw.as_ref().is_ok_and(|r| read_reply(r, &q.name) == Reply::default()) { raw = ask_model(&server.at, model, &messages, stop); }
        match raw {
            Err(Trouble::Unreachable) if !fresh => continue,      // the app was closed or restarted since we looked
            Err(e) => return Err(e),
            Ok(raw) => {
                let mut reply = read_reply(&raw, &q.name);
                if let Some(t) = asked_for(&q.text, &q.name) { reply.trick = Some(t); }
                if reply.text.is_empty() {
                    if reply.trick.is_none() { return Err(Trouble::Refused("it answered with nothing. Try again or pick another model".into())); }
                    reply.text = "♪".into();
                }
                return Ok(reply);
            }
        }
    }
    Err(Trouble::Unreachable)
}

/// The app's side: starts work on other threads and collects the results.
pub struct Ai {
    tell: Sender<News>,
    news: Receiver<News>,
    pub servers: Vec<Server>,
    pub looking: bool,
    pub looked: Option<Instant>,
    pub version: u32,             // goes up when the page about it should be redrawn
    ticket: u64,
    used: Option<Instant>,        // when the model was last put to work
    stop: Option<Arc<AtomicBool>>,
}

impl Ai {
    pub fn new() -> Self {
        let (tell, news) = channel();
        Ai { tell, news, servers: Vec::new(), looking: false, looked: None, version: 0, ticket: 0, used: None, stop: None }
    }

    pub fn look(&mut self, address: &str) {
        if self.looking { return; }
        self.looking = true;
        self.version += 1;
        let (tell, address) = (self.tell.clone(), address.to_string());
        std::thread::spawn(move || { let _ = tell.send(News::Found(look(&address))); });
    }

    pub fn ask(&mut self, q: Question) {
        self.cancel();
        self.ticket += 1;
        self.used = Some(Instant::now());
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = Some(stop.clone());
        let (tell, servers, ticket) = (self.tell.clone(), self.servers.clone(), self.ticket);
        std::thread::spawn(move || {
            let result = answer(&q, servers, &tell, &stop);
            if matches!(result, Err(Trouble::Cancelled)) { return; }
            let _ = tell.send(News::Answer { ticket, buddy: q.buddy, asked: q.text, result: result.map_err(|e| explain(&e)) });
        });
    }

    /// Gets the model loading while the user is still typing, so the first answer comes sooner. Never for online models.
    pub fn warm_up(&mut self, name: &str, style: &str, address: &str, model: &str) {
        if self.busy() || (!self.servers.is_empty() && self.used.is_some_and(|t| t.elapsed() < STILL_LOADED)) { return; }
        self.used = Some(Instant::now());
        let (tell, known, address, model) = (self.tell.clone(), self.servers.clone(), address.to_string(), model.to_string());
        let (name, style) = (name.to_string(), style.to_string());
        std::thread::spawn(move || {
            let servers = if known.is_empty() { look(&address) } else { known };
            let _ = tell.send(News::Found(servers.clone()));
            let Some((server, model)) = choose(&servers, &model).filter(|(_, m)| !runs_online(m)) else { return };
            let body = json!({"model": model, "stream": false, "max_tokens": 1, "messages": [{"role": "system", "content": persona(&name, &style, model)}, {"role": "user", "content": "hi"}]});
            let _ = http(&server.at, "/chat/completions", Some(&body.to_string()), ANSWER_FOR, &AtomicBool::new(false));
        });
    }

    pub fn cancel(&mut self) {
        if let Some(s) = self.stop.take() { s.store(true, Ordering::Relaxed); }
    }

    pub fn busy(&self) -> bool { self.stop.is_some() }

    /// The address changed, so what was found before no longer counts.
    pub fn forget(&mut self) {
        self.servers.clear();
        self.looked = None;
        self.used = None;
        self.version += 1;
    }

    /// The answer to the newest question, if it just arrived: (buddy, what was asked, what came back).
    pub fn poll(&mut self) -> Option<(u32, String, Result<Reply, String>)> {
        while let Ok(n) = self.news.try_recv() {
            match n {
                News::Found(servers) => {
                    self.looking = false;
                    self.looked = Some(Instant::now());
                    self.servers = servers;
                    self.version += 1;
                }
                News::Answer { ticket, buddy, asked, result } if ticket == self.ticket && self.stop.is_some() => {
                    self.stop = None;
                    return Some((buddy, asked, result));
                }
                News::Answer { .. } => {}      // an old question that was already cancelled
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    /// A pretend model app that gives each connection the next reply, and hands back what it was sent.
    fn pretend(replies: Vec<Vec<u8>>) -> (Endpoint, Receiver<(String, Value)>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut c, _) = l.accept().unwrap();
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut first, mut length) = (String::new(), 0);
                r.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") { length = n.trim().parse().unwrap(); }
                    if line.trim().is_empty() { break; }
                }
                let mut body = vec![0; length];
                r.read_exact(&mut body).unwrap();
                let _ = tx.send((first.trim().to_string(), serde_json::from_slice(&body).unwrap_or(Value::Null)));
                for piece in reply.chunks(7) { let _ = c.write_all(piece); }      // in dribs and drabs, like a real network
            }
        });
        (Endpoint::local(port), rx)
    }

    fn ok(body: &str) -> Vec<u8> { format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes() }
    fn said(text: &str) -> String { json!({"choices": [{"message": {"content": text}}]}).to_string() }
    fn question(text: &str) -> Question { Question { buddy: 3, name: "Bean".into(), style: String::new(), address: String::new(), model: String::new(), history: Vec::new(), text: text.into() } }

    #[test]
    fn only_this_pc_is_a_valid_address() {
        assert_eq!(Endpoint::parse("localhost:11434").unwrap().port, 11434);
        let e = Endpoint::parse(" http://127.0.0.1:1234/v1/ ").unwrap();
        assert_eq!((e.port, e.base.as_str()), (1234, "/v1"));
        assert_eq!(Endpoint::parse("[::1]:8080/api/v1/chat/completions").unwrap().base, "/api/v1");
        for bad in ["", "example.com", "http://192.168.1.5:11434", "https://localhost:1", "http://localhost@evil.com", "localhost.evil.com:80", "127.0.0.1.evil.com",
                    "10.0.0.1:80", "0.0.0.0:80", "localhost:99999", "localhost:80/a b", "localhost:80/v1\r\nX: y", "file:///c:/x", "héllo:80"] {
            assert_eq!(Endpoint::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn replies_are_cleaned_up_and_tricks_found() {
        let r = |raw: &str| read_reply(raw, "Bean");
        assert_eq!(r("[dance] Sure, watch this!"), Reply { text: "Sure, watch this!".into(), trick: Some(Trick::Act("dance")) });
        assert_eq!(r("*waves happily* Hi there"), Reply { text: "Hi there".into(), trick: Some(Trick::Act("wave")) });
        assert_eq!(r("Bean: \"I love **bold** moves\"").text, "I love bold moves");
        assert_eq!(r("<think>hmm [explode]\nyes</think>\n\nFour."), Reply { text: "Four.".into(), trick: None });
        assert_eq!(r("lost the start</think>Four.").text, "Four.");
        assert_eq!(r("<think>never finished"), Reply::default());
        assert_eq!(r("[format C:] Done"), Reply { text: "Done".into(), trick: None }, "an unknown tag does nothing");
        assert_eq!(r("[jump][explode] Whee").trick, Some(Trick::Act("jump")), "only the first counts");
        for plain in ["2 * 3 = 6 and 4 * 2 = 8", "5*3 and 4*2", "Use list[i] or [1, 2] in C#", "Press [Enter] then wait"] { assert_eq!(r(plain).text, plain); }
        assert_eq!(r("That was *really* good").text, "That was really good");
        assert_eq!(r("Hi! *does a backflip*"), Reply { text: "Hi!".into(), trick: Some(Trick::Act("backflip")) });
        assert_eq!(r("# Title\n* one\n- two").text, "Title one two");
        assert_eq!(r("[waving my paws around, I launch into a flawless backflip]").text, "waving my paws around, I launch into a flawless backflip");
        assert_eq!(r("dancing is fun").trick, None, "only tags are orders");
        assert_eq!(trick("dancing"), Some(Trick::Act("dance")));
        let long = r(&"word ".repeat(400)).text;
        assert!(long.chars().count() <= MAX_REPLY && long.ends_with("word…"));
        assert_eq!(r("[love]\n   /\\   \n  /  \\  \n  \\  /\n   \\/  "), Reply { text: String::new(), trick: Some(Trick::Act("love")) });
        assert_eq!(r("Here!\n /\\_/\\\n( o.o )\n > ^ <\n \\_/").text, "Here! ( o.o ) > ^ <");
        assert_eq!((r("Hmm :/").text, r("a/b\nc|d").text), ("Hmm :/".into(), "a/b c|d".into()));
        for raw in ["[dance] Sure!", "[heart] Here you go!", "Just words."] { assert_eq!(r(raw).tagged(), raw); }
        assert_eq!(r("🦀 héllo [").text, "🦀 héllo [");
    }

    #[test]
    fn plain_requests_always_get_their_trick() {
        let t = |text: &str| asked_for(text, "Bean").and_then(|t| TRICKS.iter().find(|k| k.1 == t)).map(|k| k.0);
        for (text, want) in [("do a backflip", "backflip"), ("Dance!", "dance"), ("Bean, please draw me a star", "star"), ("set off some fireworks", "fireworks"), ("make it snow", "snow"),
                             ("come here please", "come"), ("can you spin?", "spin"), ("ok now go to sleep", "sleep")] {
            assert_eq!(t(text), Some(want), "{text}");
        }
        for text in ["why do people dance?", "don't jump", "what is a star?", "are you angry?", "tell me about snow", "", "?!"] { assert_eq!(t(text), None, "{text}"); }
    }

    #[test]
    fn warming_up_loads_the_model_once_and_never_an_online_one() {
        let (at, rx) = pretend(vec![ok(&said("x")), ok(&said("x"))]);
        let mut ai = Ai::new();
        ai.servers = vec![Server { name: "Test".into(), at, models: vec!["big-cloud".into(), "m".into()] }];
        ai.warm_up("Bean", "", "", "big-cloud");
        assert!(rx.recv_timeout(Duration::from_millis(400)).is_err(), "an online model costs money and needs no loading");
        ai.used = None;
        ai.warm_up("Bean", "", "", "");
        ai.warm_up("Bean", "", "", "");
        let sent = rx.recv_timeout(Duration::from_secs(5)).unwrap().1;
        assert_eq!((sent["model"].as_str(), sent["max_tokens"].as_i64()), (Some("m"), Some(1)));
        assert!(rx.recv_timeout(Duration::from_millis(400)).is_err(), "once is enough");
    }

    #[test]
    fn every_trick_is_one_a_buddy_knows() {
        for (_, t) in TRICKS {
            if let Trick::Act(a) = t { assert!(crate::brain::ACTIONS.contains(&a), "{a}"); }
        }
    }

    #[test]
    fn all_three_ways_to_end_a_response_work() {
        for reply in [ok(&said("hi")), format!("HTTP/1.0 200 OK\r\n\r\n{}", said("hi")).into_bytes(), {
            let s = said("hi");
            let (a, b) = s.split_at(9);
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x};x=y\r\n{b}\r\n0\r\n\r\n", a.len(), b.len()).into_bytes()
        }] {
            let (at, _rx) = pretend(vec![reply]);
            assert_eq!(ask_model(&at, "m", &[], &AtomicBool::new(false)).unwrap(), "hi");
        }
    }

    #[test]
    fn broken_answers_are_errors_not_crashes() {
        for reply in [b"".to_vec(), b"SSH-2.0-hello\r\n\r\n".to_vec(), ok("not json"), ok("{}"), ok("[1]"), b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort".to_vec(),
                      b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n".to_vec(), b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n".to_vec(),
                      b"HTTP/1.1 500 Oops\r\nContent-Length: 0\r\n\r\n".to_vec()] {
            let (at, _rx) = pretend(vec![reply]);
            assert!(matches!(ask_model(&at, "m", &[], &AtomicBool::new(false)), Err(Trouble::Refused(_))));
        }
    }

    #[test]
    fn apps_without_the_reasoning_option_are_asked_again_without_it() {
        let no = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec();
        let (at, rx) = pretend(vec![no.clone(), no, ok(&said("hi"))]);
        assert_eq!(ask_model(&at, "m", &[], &AtomicBool::new(false)).unwrap(), "hi");
        let sent: Vec<Value> = rx.iter().take(3).map(|r| r.1["reasoning_effort"].clone()).collect();
        assert_eq!(sent, [json!("none"), json!("low"), Value::Null]);
    }

    #[test]
    fn models_are_listed_without_the_ones_that_cannot_chat() {
        let (at, rx) = pretend(vec![ok(r#"{"data": [{"id": "qwen3:480b-cloud"}, {"id": "nomic-embed-text"}, {"id": "llama3.2:3b"}, {"nope": 1}]}"#), ok(r#"{"data": null}"#), ok("<html>")]);
        let s = models_at("Ollama", at.clone()).unwrap();
        assert_eq!(s.models, ["llama3.2:3b", "qwen3:480b-cloud"]);
        assert_eq!(rx.recv().unwrap().0, "GET /v1/models HTTP/1.1");
        assert_eq!(models_at("Ollama", at.clone()).unwrap().models.len(), 0);
        assert_eq!(models_at("Some web page", at), None);
    }

    #[test]
    fn online_models_are_only_used_when_picked() {
        let s = [Server { name: "Ollama".into(), at: Endpoint::local(1), models: vec!["big-cloud".into(), "small".into()] }];
        assert_eq!(choose(&s, "").unwrap().1, "small");
        assert_eq!(choose(&s, "gone").unwrap().1, "small");
        assert_eq!(choose(&s, "big-cloud").unwrap().1, "big-cloud");
        let only = [Server { name: "Ollama".into(), at: Endpoint::local(1), models: vec!["big:cloud".into()] }];
        assert!(choose(&only, "").is_none());
    }

    #[test]
    fn a_question_carries_the_name_the_history_and_nothing_else() {
        let (at, rx) = pretend(vec![ok(&said("")), ok(&said("[wave] Hi!"))]);      // an empty answer is asked once more
        let servers = vec![Server { name: "Test".into(), at, models: vec!["m".into()] }];
        let q = Question { history: vec![Message { mine: false, text: "a".into() }, Message { mine: true, text: "b".into() }], style: "a grumpy pirate".into(), ..question("c") };
        let (tell, _news) = channel();
        assert_eq!(answer(&q, servers, &tell, &AtomicBool::new(false)).unwrap().trick, Some(Trick::Act("wave")));
        let sent = rx.recv().unwrap().1;
        let roles: Vec<&str> = sent["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        let system = sent["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("Bean") && system.contains("a grumpy pirate") && system.contains("[backflip]"));
        assert_eq!(sent["messages"][3]["content"], "c");
    }

    #[test]
    fn a_cancelled_question_lets_go_quickly_and_stays_silent() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();      // accepts, then never answers
        let mut ai = Ai::new();
        ai.servers = vec![Server { name: "Slow".into(), at: Endpoint::local(l.local_addr().unwrap().port()), models: vec!["m".into()] }];
        ai.ask(question("hello?"));
        let (mut c, _) = l.accept().unwrap();
        ai.cancel();
        assert!(!ai.busy());
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut sent = Vec::new();
        assert!(c.read_to_end(&mut sent).is_ok(), "the connection was closed, which tells the model app to stop");
        assert!(ai.poll().is_none());
    }

    #[test]
    fn nothing_running_gives_a_helpful_line() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut ai = Ai::new();
        ai.ask(Question { address: format!("localhost:{closed}"), ..question("hi") });
        let began = Instant::now();
        let got = loop {
            if let Some(g) = ai.poll() { break g; }
            assert!(began.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!((got.0, got.1.as_str()), (3, "hi"));
        assert!(got.2.unwrap_err().contains("Open Ollama"));
    }
}
