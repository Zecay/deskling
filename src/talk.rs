//! Talking to buddies: the talk bar's buttons, the microphone, looking at the screen, and what happens with the answers.
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use super::*;
use crate::accounts;
use crate::ai::{Answer, Message, Picture, Pull, Question, Speaker, Trick, Wish};
use crate::bar::{Card, Input, Line, Look, Mic, Person, Said};
use crate::ear::{self, Ear, Heard};
use crate::eyes;
use crate::gpu::Color;
use crate::who::{self, To};

/// The microphone switches itself off after this long without a word.
const GIVE_UP: f64 = 20.0;
/// After a buddy speaks aloud, the room still echoes for a moment.
const ECHO: f64 = 0.35;
const WHAT_IS_THIS: &str = "What do you see on my screen?";

/// What the user was about to do when something was missing.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Wanted { Listen, Look(String), Ask(String) }

/// A card in the talk bar that asks for something, or explains what's missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Notice { NeedsModel, NeedsOllama, OpenOllama, Opening, StayedShut, Loading, MicBlocked, NoMic, MayHear, MayLook }

/// A picture of the screen that's being taken, and the question that goes with it.
pub(super) struct Shot { text: String, front: String, done: Receiver<Option<Vec<u8>>> }

#[derive(Default)]
pub(super) struct Talk {
    pub draft: String,               // what was typed when the talk bar was closed
    pub before: HWND,                // the last window of another app you used
    pub everyone: bool,              // you were talking to all of them last time
    attention: f64,                  // until when the buddies being talked to stand still
    history: HashMap<u32, Vec<Message>>,
    ear: Option<Ear>,
    heard_at: f64,
    quiet_until: f64,
    wants_ear: bool,                 // waiting to know which models there are
    notice: Option<Notice>,
    after: Option<Wanted>,
    shot: Option<Shot>,
    offer: bool,                     // the bar just opened: if Ollama is closed, ask whether to open it
    missed: f64,                     // until when the bar says it didn't catch that
    resume: bool,                    // carry on with it once it's clear which models there are
}

impl App {
    fn wish(&self) -> Wish { self.settings.wish() }

    fn labels(&self) -> Vec<String> { who::labels(self.crew.brains.iter().map(|b| (b.name.trim(), b.tint.as_str())), self.settings.skin.custom) }

    fn coat(&self, i: usize) -> Color {
        let c = if self.settings.skin.custom { sprites::rgb(self.settings.skin.color) } else { sprites::tint_rgb(&self.crew.brains[i].tint) };
        [c[0], c[1], c[2], 1.0]
    }

    pub(super) fn microphone_on(&self) -> bool { self.talk.ear.is_some() }

    // ---- opening and closing ----------------------------------------------------------

    /// Opens the talk bar for whoever you talked to last, or for the buddy closest to the pointer.
    pub(super) fn open_talk(&mut self) {
        let c = self.last_cursor;
        let near = |b: &Brain| (b.x - c.0).hypot(b.y - c.1);
        let id = self.bar.as_ref().map(|b| b.buddy).or_else(|| self.crew.brains.iter().min_by(|a, b| near(a).total_cmp(&near(b))).map(|b| b.id));
        let everyone = self.bar.as_ref().map_or(self.talk.everyone, |b| b.all);
        if let Some(id) = id { self.open_bar(id, everyone); }
    }

    /// Points the talk bar at this buddy. Until AI chat is on, it leads to the page that explains it.
    pub(super) fn open_bar(&mut self, id: u32, everyone: bool) {
        if !self.settings.ai { self.open_studio(studio::AI); return; }
        self.shut_menu(false);
        self.end_select(false);
        let Some(i) = self.index_of(id) else { return };
        if self.screen.is_none() { return; }
        self.note_front();
        if self.bar.is_none() {
            let c = win::cursor();
            match Bar::new(self.ui, id, self.settings.ai_place, win::work_area_at(c.0, c.1), &std::mem::take(&mut self.talk.draft)) {
                Ok(b) => { self.bar = Some(b); self.talk.offer = true; }
                Err(e) => { win::alert(&format!("Could not open the talk bar: {e}")); return; }
            }
        }
        self.turn_to(id, everyone);
        if let Some(b) = &self.bar {
            b.focus();
            // On another monitor you'd miss the answer, so he comes over.
            let (l, _, r, floor) = b.area();
            let x = self.crew.brains[i].x;
            let reachable = self.rooms.iter().any(|a| room_gap(a, ((l + r) / 2) as f64, floor as f64) < 1.0);
            if reachable && (x < l as f64 || x > r as f64) { let _ = self.crew.brains[i].command("leap", &json!({"x": (l + r) / 2, "y": floor}), &self.crew.world); }
        }
        let w = self.wish();
        self.ai.get_ready(&w);
        if self.talk.offer && self.ai.known.local.is_empty() { self.ai.look(&w); }
        self.ai.warm_up(&settings::clean_name(&self.crew.brains[i].name), &self.settings.ai_style, &w);
    }

    /// Changes who you're talking to. The first one doesn't need to answer anymore.
    fn turn_to(&mut self, id: u32, everyone: bool) {
        let everyone = everyone && self.crew.brains.len() > 1;
        let Some(b) = &mut self.bar else { return };
        if b.buddy != id || b.all != everyone {
            if b.waiting.take().is_some() { self.stop_answer(); }
            if let Some(b) = &mut self.bar { b.say(None); b.buddy = id; b.all = everyone; }
        }
        self.talk.everyone = everyone;
        self.attend();
    }

    /// Whoever you're talking to stands still and listens for a while. The others go back to their own business.
    fn attend(&mut self) {
        let Some((id, all)) = self.bar.as_ref().map(|b| (b.buddy, b.all)) else { return };
        self.talk.attention = self.now + 15.0;
        for b in &mut self.crew.brains {
            if b.id != id && !all { b.listening = false; } else if !b.listening { b.listen(); }
        }
    }

    pub(super) fn close_bar(&mut self, give_focus_back: bool) {
        let Some(b) = self.bar.take() else { return };
        self.talk.draft = b.text();
        let ours = unsafe { GetForegroundWindow() } == b.hwnd();
        self.deafen();
        self.talk.notice = None;
        self.talk.after = None;
        self.talk.shot = None;
        for b in &mut self.crew.brains { b.listening = false; }
        drop(b);
        if give_focus_back && ours && !self.talk.before.0.is_null() { unsafe { let _ = SetForegroundWindow(self.talk.before); } }
    }

    /// Remembers the window of another app you were using, for "look at my screen" and to give the keyboard back.
    fn note_front(&mut self) {
        let front = unsafe { GetForegroundWindow() };
        if front.0.is_null() || front == self.talk.before { return; }
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(front, Some(&mut owner)); }
        if owner != std::process::id() { self.talk.before = front; }
    }

    fn stop_answer(&mut self) {
        self.ai.cancel();
        self.talk.shot = None;
        if let Some(b) = &mut self.bar { b.waiting = None; b.hide_from_pictures(false); }
        for b in self.crew.brains.iter_mut().filter(|b| b.listening) { let _ = b.act("idle"); }
    }

    // ---- asking -------------------------------------------------------------------------

    fn send_typed(&mut self, look: bool) {
        let Some(b) = &mut self.bar else { return };
        if b.waiting.is_some() { return; }
        let mut text = b.text().trim().to_string();
        if text.is_empty() && look { text = WHAT_IS_THIS.into(); }
        if text.is_empty() { return; }
        b.set_text("");
        self.ask(text, look);
    }

    /// Sends what was typed or said to whoever it's for, with a picture of the screen if that's what it's about.
    fn ask(&mut self, text: String, look: bool) {
        if self.bar.as_ref().map_or(true, |b| b.waiting.is_some()) || self.crew.brains.is_empty() { return; }
        match who::spoken_to(&text, &self.labels()) {
            Some((To::Everyone, _)) => if let Some(id) = self.bar.as_ref().map(|b| b.buddy) { self.turn_to(id, true); },
            Some((To::One(i), _)) => { let id = self.crew.brains[i].id; self.turn_to(id, false); }
            None => {}
        }
        let look = if look || who::wants_a_look(&text) { match self.may_look(&text) { Some(l) => l, None => return } } else { false };
        self.attend();
        self.show_card(None);
        let Some(b) = &mut self.bar else { return };
        b.show_people(Vec::new(), 0);
        b.waiting = Some(Instant::now());
        b.say(Some(Said { asked: text.clone(), looked: look, lines: Vec::new(), more: true }));
        for b in self.crew.brains.iter_mut().filter(|b| b.listening) { let _ = b.act("think"); }
        if look {
            if let Some(b) = &self.bar { b.hide_from_pictures(true); }
            let (area, front) = eyes::target(self.talk.before);
            self.talk.shot = Some(Shot { text, front, done: eyes::look(area) });
        } else {
            self.question(text, None);
        }
    }

    fn question(&mut self, text: String, picture: Option<Picture>) {
        let Some((id, all)) = self.bar.as_ref().map(|b| (b.buddy, b.all)) else { return };
        let labels = self.labels();
        let order = ai::asked_for(who::spoken_to(&text, &labels).map_or(text.as_str(), |s| s.1));
        let c = self.last_cursor;
        let mut who: Vec<usize> = (0..self.crew.brains.len()).filter(|i| all || self.crew.brains[*i].id == id).collect();
        // Ones with a name first, then whoever is closest.
        who.sort_by(|a, b| {
            let key = |i: usize| { let b = &self.crew.brains[i]; (b.name.trim().is_empty(), (b.x - c.0).hypot(b.y - c.1)) };
            let (a, b) = (key(*a), key(*b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
        });
        // An order like "everyone dance" needs one answer. They all do it anyway.
        who.truncate(if order.is_some() || picture.is_some() { 1 } else { ai::CHOIR });
        let speakers = who.into_iter().map(|i| {
            let b = &self.crew.brains[i];
            Speaker { buddy: b.id, name: settings::clean_name(&b.name), called: labels[i].clone(), history: self.talk.history.get(&b.id).cloned().unwrap_or_default() }
        }).collect();
        let crowd = if all { self.crew.brains.len() } else { 1 };
        self.ai.ask(Question { who: speakers, crowd, style: self.settings.ai_style.clone(), wish: self.wish(), text, order, picture });
    }

    // ---- looking at the screen --------------------------------------------------------------

    fn doer(&self, look: bool) -> Option<ai::Doer> { self.ai.known.doer(&self.wish(), look) }

    /// Whether a picture may go with this question. None means it has to wait: for a yes, or until it's clear who would see it.
    fn may_look(&mut self, text: &str) -> Option<bool> {
        let w = self.wish();
        let mut notice = None;
        match self.doer(true) {
            Some(d) if w.allows("screen", &d.source) => return Some(true),
            Some(_) => notice = Some(Notice::MayLook),
            None if w.online() && self.ai.known.account.is_none() => if !self.ai.connecting { return Some(false); },      // asking explains what's wrong
            None if self.ai.known.local.is_empty() && self.ai.looked.map_or(true, |t| t.elapsed() > LOOK_AGAIN) => self.ai.look(&w),
            None => notice = Some(self.missing_model()),
        }
        self.talk.resume = notice.is_none();
        self.talk.after = Some(Wanted::Look(text.to_string()));
        self.show_card(notice);
        None
    }

    fn missing_model(&self) -> Notice {
        if matches!(self.ai.pulling, Some(Pull::Going { .. })) { Notice::Loading }
        else if self.ai.known.has_ollama() { Notice::NeedsModel }
        else if self.ai.waking { Notice::Opening }
        else if self.ai.can_wake(&self.wish()) { Notice::OpenOllama }
        else { Notice::NeedsOllama }
    }

    // ---- the microphone -----------------------------------------------------------------

    /// The microphone button. While you're speaking it sends what you said, otherwise it switches off.
    pub(super) fn press_mic(&mut self) {
        match &self.talk.ear {
            Some(e) if e.talking() => e.finish(),
            Some(_) => self.deafen(),
            None => {
                self.talk.wants_ear = true;
                let w = self.wish();
                if self.ai.looked.is_none() { self.ai.look(&w); }
            }
        }
    }

    fn deafen(&mut self) {
        self.talk.ear = None;
        self.talk.wants_ear = false;
        self.ai.stop_hearing();
    }

    /// Opens the microphone, unless something is missing first.
    fn start_listening(&mut self) {
        self.talk.wants_ear = false;
        let w = self.wish();
        let notice = match self.doer(false) {
            None => self.missing_model(),
            Some(d) if d.online && !w.allows("voice", &d.source) => Notice::MayHear,
            _ if ear::blocked() => Notice::MicBlocked,
            _ => {
                self.show_card(None);
                self.talk.ear = Some(Ear::open());
                self.talk.heard_at = self.now;
                self.ai.warm_ears(&w);
                self.attend();
                return;
            }
        };
        self.talk.after = Some(Wanted::Listen);
        self.show_card(Some(notice));
    }

    /// Listens for the next phrase. Not while someone is thinking or speaking, so they never answer themselves.
    fn ear_step(&mut self) -> (Mic, f32) {
        if self.talk.wants_ear && self.ai.looked.is_some() && !self.ai.looking && !self.ai.connecting { self.start_listening(); }
        let speaking = self.voice.as_ref().is_some_and(Voice::speaking);
        if speaking { self.talk.quiet_until = self.now + ECHO; }
        let Some(e) = &self.talk.ear else { return (Mic::Off, 0.0) };
        let writing = self.ai.is_hearing();
        let busy = self.bar.as_ref().is_some_and(|b| b.waiting.is_some());
        let mute = writing || busy || self.now < self.talk.quiet_until;
        e.mute(mute);
        let (talking, level) = (e.talking() && !mute, e.level());
        if mute || talking { self.talk.heard_at = self.now; }
        let mut phrase = None;
        while let Some(h) = e.poll() {
            match h {
                Heard::Phrase(p) => phrase = Some(p),
                Heard::NoMicrophone => {
                    self.deafen();
                    self.show_card(Some(Notice::NoMic));
                    return (Mic::Off, 0.0);
                }
            }
        }
        if let Some(p) = phrase.filter(|_| !busy) {
            let w = self.wish();
            self.ai.hear(p, &w);
            return (Mic::Writing, level);
        }
        if self.now - self.talk.heard_at > GIVE_UP { self.deafen(); return (Mic::Off, 0.0); }
        (if writing { Mic::Writing } else if mute { Mic::Muted } else if talking { Mic::Talking } else { Mic::On }, level)
    }

    // ---- cards ---------------------------------------------------------------------------

    fn show_card(&mut self, notice: Option<Notice>) {
        self.talk.notice = notice;
        let card = notice.map(|n| self.card(n));
        if let Some(b) = &mut self.bar { b.show_card(card); }
    }

    fn card(&self, n: Notice) -> Card {
        let looking = matches!(self.talk.after, Some(Wanted::Look(_)));
        let what = match self.talk.after { Some(Wanted::Look(_)) => "look at your screen", Some(Wanted::Listen) => "hear you", _ => "answer you" };
        let doer = self.doer(looking);
        let (company, model) = doer.as_ref().map_or(("", ""), |d| (d.company.as_str(), d.model.as_str()));
        let mut progress = None;
        let (text, buttons): (String, &[&str]) = match n {
            Notice::NeedsModel => (format!("To {what}, they need a model that can do that. Gemma 4 can talk, listen and see. It's free, runs on your PC, and is a {} download.", ai::ALL_ROUND_SIZE), &["Download Gemma 4", "Not now"]),
            Notice::NeedsOllama => (format!("To {what}, they need a model that can do that. The free app Ollama runs one on your PC. Install it, then try again."), &["Get Ollama", "Not now"]),
            Notice::OpenOllama => ("Ollama is installed, but it isn't open. They need it to think. Open it now?".into(), &["Open Ollama", "Not now"]),
            Notice::Opening => ("Opening Ollama. This only takes a moment.".into(), &["Never mind"]),
            Notice::StayedShut => ("Ollama didn't open. Try it from the Start menu, then ask again.".into(), &["Try again", "Close"]),
            Notice::Loading => match &self.ai.pulling {
                Some(Pull::Going { done, total }) if *total > 0 => {
                    let gb = |b: u64| b as f64 / 1e9;
                    progress = Some((*done as f64 / *total as f64) as f32);
                    (format!("Downloading Gemma 4: {:.1} of {:.1} GB. You can keep typing to them meanwhile.", gb(*done), gb(*total)), &["Hide", "Stop"])
                }
                Some(Pull::Failed(why)) => (format!("The download didn't finish: {}.", why.trim_end_matches('.')), &["Try again", "Close"]),
                _ => { progress = Some(0.0); ("Starting the download...".into(), &["Hide", "Stop"]) }
            },
            Notice::MicBlocked => ("Windows is keeping the microphone off for desktop apps.".into(), &["Open settings", "Not now"]),
            Notice::NoMic => ("There's no working microphone. Plug one in, or check your sound settings.".into(), &["Open settings", "Close"]),
            Notice::MayHear => (format!("Can {company} turn your voice into text? What you say is sent there while the microphone button is on. A model on your PC, such as Gemma 4, would keep it here."), &["Allow", "Not now"]),
            Notice::MayLook if doer.as_ref().is_some_and(|d| d.online) => (format!("Can they look at your screen? It's one picture, only when you ask. It's sent to {company} to be read, and Deskling never saves it."), &["Allow", "Not now"]),
            Notice::MayLook => (format!("Can they look at your screen? It's one picture, only when you ask. {model} reads it on your PC and it's never saved."), &["Allow", "Not now"]),
        };
        Card { text, buttons: buttons.iter().map(|b| b.to_string()).collect(), progress }
    }

    fn press_card(&mut self, button: usize) {
        let Some(n) = self.talk.notice else { return };
        if button > 0 {
            if n == Notice::Loading { self.ai.stop_download(); }
            self.never_mind();
            return;
        }
        match n {
            Notice::NeedsModel => { self.ai.download(); self.show_card(Some(Notice::Loading)); }
            Notice::Loading if matches!(self.ai.pulling, Some(Pull::Failed(_))) => self.ai.download(),
            Notice::Loading => { self.talk.after = None; self.show_card(None); }
            Notice::OpenOllama | Notice::StayedShut => { let w = self.wish(); self.ai.wake(&w); self.show_card(Some(Notice::Opening)); }
            Notice::Opening => self.never_mind(),
            Notice::NeedsOllama => { win::open_page("https://ollama.com/download"); self.show_card(None); }
            Notice::MicBlocked => { win::open_page("ms-settings:privacy-microphone"); self.show_card(None); }
            Notice::NoMic => { win::open_page("ms-settings:sound"); self.show_card(None); }
            Notice::MayHear | Notice::MayLook => {
                let look = n == Notice::MayLook;
                if let Some(d) = self.doer(look) { self.settings.allow(if look { "screen" } else { "voice" }, &d.source, true); }
                self.save_at = Some(Instant::now());
                self.show_card(None);
                self.go_on();
            }
        }
    }

    /// Puts the card away. What you typed goes back into the text box, so it isn't lost.
    fn never_mind(&mut self) {
        if let (Some(Wanted::Ask(text) | Wanted::Look(text)), Some(b)) = (self.talk.after.take(), &mut self.bar) { if b.text().is_empty() && text != WHAT_IS_THIS { b.set_text(&text); } }
        self.show_card(None);
    }

    /// Carries on with what the user wanted before the card came up.
    fn go_on(&mut self) {
        // Ollama can be open and still have nothing to think with.
        if matches!(self.talk.after, Some(Wanted::Ask(_))) && !self.wish().online() && self.ai.known.choose(&self.wish()).is_none() {
            let n = self.missing_model();
            self.show_card(Some(n));
            return;
        }
        match self.talk.after.take() {
            Some(Wanted::Listen) => self.talk.wants_ear = true,
            Some(Wanted::Look(text)) => self.ask(text, true),
            Some(Wanted::Ask(text)) => self.ask(text, false),
            None => {}
        }
    }

    // ---- every step ------------------------------------------------------------------------

    pub(super) fn talk_step(&mut self) {
        let w = self.wish();
        while let Some(event) = self.ai.poll(&w) {
            match event {
                ai::Event::Answer(a) => self.answered(a),
                ai::Event::Heard(Ok(text)) => if text.is_empty() { self.talk.missed = self.now + 4.0; } else { self.ask(text, false); },
                ai::Event::Heard(Err(problem)) => {
                    self.deafen();
                    let coat = self.bar.as_ref().and_then(|b| self.index_of(b.buddy)).map_or([1.0; 4], |i| self.coat(i));
                    if let Some(b) = &mut self.bar { b.say(Some(Said { asked: "Listening".into(), lines: vec![Line { coat, text: problem, trick: String::new(), failed: true }], ..Said::default() })); }
                }
                ai::Event::Pulled(true) => {
                    // It can do everything, and two models at once would crowd most graphics cards.
                    self.settings.ai_model = ai::ALL_ROUND.into();
                    self.save_at = Some(Instant::now());
                    let w = self.wish();
                    self.ai.look(&w);
                    if self.talk.notice == Some(Notice::Loading) { self.show_card(None); }
                    self.talk.resume = true;
                }
                ai::Event::Pulled(false) => {}
                ai::Event::Awake(up) => {
                    if self.talk.notice == Some(Notice::Opening) { self.show_card(if up { None } else { Some(Notice::StayedShut) }); }
                    if up { self.go_on(); }
                }
            }
        }
        if self.bar.is_none() { return; }
        self.note_front();
        if let Some(r) = self.talk.shot.as_ref().map(|s| s.done.try_recv()) {
            if r != Err(std::sync::mpsc::TryRecvError::Empty) {
                if let Some(b) = &self.bar { b.hide_from_pictures(false); }
                let shot = self.talk.shot.take();
                match (r.ok().flatten(), shot) {
                    (Some(jpeg), Some(s)) => self.question(s.text, Some(Picture { jpeg: Arc::new(jpeg), front: s.front })),
                    (_, s) => {
                        let buddy = self.bar.as_ref().map_or(0, |b| b.buddy);
                        self.answered(Answer { buddy, asked: s.map_or_else(String::new, |s| s.text), looked: true, result: Err("I couldn't take a picture of your screen.".into()), last: true, asleep: false });
                    }
                }
            }
        }
        if !self.bar_inputs() { return; }
        let Some(id) = self.bar.as_ref().map(|b| b.buddy) else { return };
        if self.index_of(id).is_none() {      // he was removed: someone else can listen
            self.stop_answer();
            match self.crew.brains.first().map(|b| b.id) {
                Some(next) => { let all = self.bar.as_ref().is_some_and(|b| b.all); self.turn_to(next, all); }
                None => self.close_bar(true),
            }
            return;
        }
        if self.talk.offer && self.ai.looked.is_some() && !self.ai.looking {
            self.talk.offer = false;
            if !w.online() && self.ai.known.local.is_empty() && self.ai.can_wake(&w) && self.talk.notice.is_none() {
                self.show_card(Some(if self.ai.waking { Notice::Opening } else { Notice::OpenOllama }));
            }
        }
        // Opened some other way, for example from the Start menu.
        if self.talk.notice == Some(Notice::OpenOllama) && self.ai.looked.map_or(true, |t| t.elapsed() > LOOK_AGAIN) { self.ai.look(&w); }
        if self.talk.notice == Some(Notice::OpenOllama) && self.ai.known.has_ollama() { self.show_card(None); self.go_on(); }
        if self.talk.notice == Some(Notice::Loading) { self.show_card(Some(Notice::Loading)); }      // it counts up
        if self.talk.resume && !self.ai.looking && !self.ai.connecting { self.talk.resume = false; self.go_on(); }
        let (mic, level) = self.ear_step();
        self.show_bar(mic, level);
    }

    /// Handles what was clicked and typed. False means the bar was closed.
    fn bar_inputs(&mut self) -> bool {
        for input in self.bar.as_mut().map(Bar::inputs).unwrap_or_default() {
            let Some(b) = &mut self.bar else { return false };
            match input {
                Input::Send => self.send_typed(false),
                Input::Eye => { b.focus(); self.send_typed(true); }
                Input::Mic => { b.focus(); self.press_mic(); }
                Input::Who => {
                    let open = !b.choosing();
                    b.focus();
                    self.show_people(open);
                }
                Input::Person(i) => {
                    b.focus();
                    let nearest = b.buddy;
                    if i == 0 && self.crew.brains.len() > 1 { self.turn_to(nearest, true); }
                    else if let Some(id) = self.crew.brains.get(i.saturating_sub(usize::from(self.crew.brains.len() > 1))).map(|b| b.id) { self.turn_to(id, false); }
                    self.show_people(false);
                }
                Input::Button(i) => { b.focus(); self.press_card(i); }
                Input::Release => if let Some(place) = b.drop_it(win::work_area_at) {
                    b.focus();
                    if place != self.settings.ai_place {
                        self.settings.ai_place = place;
                        self.save_at = Some(Instant::now());
                    }
                },
                Input::Changed | Input::Focus(true) => self.attend(),
                Input::Focus(false) => {}
                Input::Idea(i) => { b.focus(); self.ask(bar::IDEAS[i].into(), false); }
                // Esc backs out one step at a time.
                Input::Escape if b.choosing() => self.show_people(false),
                Input::Escape if b.has_card() => self.never_mind(),
                Input::Escape if b.waiting.is_some() => { b.say(None); self.stop_answer(); }
                Input::Escape if self.talk.ear.is_some() || self.talk.wants_ear => self.deafen(),
                Input::Escape | Input::Close => { self.close_bar(true); return false; }
            }
        }
        self.bar.is_some()
    }

    fn show_people(&mut self, open: bool) {
        let labels = self.labels();
        let (id, all) = self.bar.as_ref().map_or((0, false), |b| (b.buddy, b.all));
        let mut people = Vec::new();
        if open {
            if labels.len() > 1 { people.push(Person { name: "Everyone".into(), coat: crate::paint::ACCENT, picked: all, all: true }); }
            people.extend(labels.iter().enumerate().map(|(i, l)| Person { name: l.clone(), coat: self.coat(i), picked: !all && self.crew.brains[i].id == id, all: false }));
        }
        let others = people.len().saturating_sub(bar::MOST_PEOPLE);
        people.truncate(bar::MOST_PEOPLE);
        if open { self.show_card(None); }
        if let Some(b) = &mut self.bar { b.show_people(people, others); }
    }

    fn show_bar(&mut self, mic: Mic, level: f32) {
        let Some((id, all, waiting)) = self.bar.as_ref().map(|b| (b.buddy, b.all, b.waiting.is_some())) else { return };
        let i = self.index_of(id).unwrap_or(0);
        let still = waiting || mic != Mic::Off || self.now < self.talk.attention;
        for b in self.crew.brains.iter_mut().filter(|b| all || b.id == id) {
            if waiting && b.mode == Mode::Idle { let _ = b.act("think"); }
            b.listening = still;
        }
        let w = self.wish();
        let labels = self.labels();
        let who = if all { "everyone" } else { labels.get(i).map_or("your buddy", String::as_str) };
        let online = if w.online() { format!(" ({} answers online)", accounts::name(&w.source)) }
            else if self.ai.known.choose(&w).is_some_and(|m| ai::runs_online(m.1)) { " (this model runs online)".into() } else { String::new() };
        let hint = match mic {
            _ if waiting => "Thinking... Esc to stop".to_string(),
            _ if self.talk.wants_ear => "Getting ready to listen...".into(),
            Mic::Writing => "Writing down what you said...".into(),
            Mic::On if self.now < self.talk.missed => "I didn't catch that. Say it again?".into(),
            Mic::On | Mic::Talking => format!("Listening. Just talk to {who}"),
            _ => format!("Ask {who} anything{online}"),
        };
        let coats = if all { (0..self.crew.brains.len().min(3)).map(|i| self.coat(i)).collect() } else { vec![self.coat(i)] };
        let b = &self.crew.brains[i];
        let frame = sprites::pose(b.mode, b.sub, b.clock, b.looking);
        if let Some(b) = &mut self.bar { b.update(Look { hint, coats, frame, mic }, level, win::cursor()); }
    }

    /// Someone answered: say it, remember it, and do the trick if there was one.
    fn answered(&mut self, a: Answer) {
        if a.asleep && self.ai.can_wake(&self.wish()) {      // one click fixes this, and then they answer after all
            if let Some(b) = &mut self.bar { b.waiting = None; b.say(None); }
            for b in self.crew.brains.iter_mut().filter(|b| b.listening) { let _ = b.act("idle"); }
            self.talk.after = Some(if a.looked { Wanted::Look(a.asked) } else { Wanted::Ask(a.asked) });
            let n = self.missing_model();
            self.show_card(Some(n));
            return;
        }
        let coat = self.index_of(a.buddy).map_or([1.0; 4], |i| self.coat(i));
        let mut all = false;
        let empty = matches!(&a.result, Ok(r) if r.text.is_empty());
        if let Some(b) = &mut self.bar {
            all = b.all;
            if a.last { b.waiting = None; }
            if a.result.is_err() && self.talk.ear.is_none() && b.text().is_empty() && a.asked != WHAT_IS_THIS { b.set_text(&a.asked); }      // ready to try again
            let line = match &a.result {
                Ok(r) => Line { coat, text: r.text.clone(), trick: r.trick.map(|t| t.label()).unwrap_or_default(), failed: false },
                Err(problem) => Line { coat, text: problem.clone(), trick: String::new(), failed: true },
            };
            b.add_line((!empty).then_some(line), !a.last);
        }
        self.attend();
        if a.last { for b in self.crew.brains.iter_mut().filter(|b| b.listening && b.id != a.buddy) { let _ = b.act("idle"); } }
        let Some(i) = self.index_of(a.buddy).filter(|_| !empty) else { return };
        let _ = self.crew.brains[i].act("idle");
        let reply = match a.result {
            Err(problem) => { self.crew.brains[i].answer(&problem); return; }
            Ok(r) => r,
        };
        self.crew.brains[i].answer(&reply.text);
        let talk = self.talk.history.entry(a.buddy).or_default();
        talk.push(Message { mine: false, text: if a.looked { format!("(I showed you a picture of my screen.) {}", a.asked) } else { a.asked } });
        talk.push(Message { mine: true, text: reply.tagged() });
        let extra = talk.len().saturating_sub(ai::REMEMBER);
        talk.drain(..extra);
        let brains = &self.crew.brains;
        self.talk.history.retain(|id, _| brains.iter().any(|b| b.id == *id));
        let Some(trick) = reply.trick else { return };
        // Told to everyone at once, they all do it. One drawing or firework is enough though.
        let together = all && a.last && matches!(trick, Trick::Act(_) | Trick::Come);
        let who: Vec<u32> = self.crew.brains.iter().filter(|b| b.id == a.buddy || (together && b.listening)).map(|b| b.id).collect();
        for id in who { self.do_trick(trick, id); }
    }

    fn do_trick(&mut self, trick: Trick, id: u32) {
        let (cmd, args) = match trick {
            Trick::Draw(kind) => return self.perform(if kind == "heart" { Action::Heart } else { Action::Star }, id),
            Trick::Act(a) => ("act", json!({"action": a})),
            Trick::Fx(k) => ("fx", json!({"kind": k})),
            Trick::Come => ("walk", json!({"to": "cursor"})),
        };
        if let Some(i) = self.index_of(id) { let _ = self.crew.brains[i].command(cmd, &args, &self.crew.world); }
    }

    // ---- your own accounts --------------------------------------------------------------------

    /// The source or address was changed in Studio.
    pub(super) fn source_changed(&mut self) {
        self.stop_answer();
        self.deafen();
        self.show_card(None);
        self.ai.forget();
        let w = self.wish();
        self.ai.read_keys(&w.address);
        // Half an address is nobody's business: get_ready connects once it's all there.
        if self.typing_address() { self.ai.disconnect(); } else { self.ai.connect(&w); }
        self.ai.look(&w);
    }

    pub(super) fn typing_address(&self) -> bool { self.studio.as_ref().is_some_and(|s| s.typing_address()) }

    /// The "Paste key" button: takes the key from the clipboard and tries it right away.
    pub(super) fn paste_key(&mut self) {
        let w = self.wish();
        let Some(site) = accounts::site(&w.source, &w.address) else { return };
        let pasted = accounts::Secret(win::clipboard_text().unwrap_or_default());
        match accounts::check(&w.source, &pasted.0) {
            Ok(_) if !site.secure => self.ai.complain("Keys are only sent to https:// addresses"),
            Ok(key) if accounts::save(&w.source, &site.host, &key) => { self.ai.read_keys(&w.address); self.ai.connect(&w); }
            Ok(_) => self.ai.complain("Windows couldn't save the key"),
            Err(why) => self.ai.complain(&why),
        }
    }

    pub(super) fn remove_key(&mut self) {
        let w = self.wish();
        accounts::remove(&w.source);
        self.ai.read_keys(&w.address);
        self.ai.connect(&w);
    }
}

