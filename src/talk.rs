//! Talking to buddies: the talk bar's buttons, the microphone, looking at the screen, and what happens with the answers.
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use super::*;
use crate::accounts;
use crate::ai::{Answer, Help, Message, Picture, Point, Pull, Question, Speaker, Steps, Trick, Wish};
use crate::bar::{Card, Input, Line, Look, Mic, Person, Said, View};
use crate::code;
use crate::ear::{self, Ear, Heard};
use crate::eyes;
use crate::gpu::Color;
use crate::mark::{Mark, What};
use crate::spots::{self, Spot};
use crate::who::{self, Hand, To, Which};

/// The microphone switches itself off after this long without a word.
const GIVE_UP: f64 = 20.0;
/// After a buddy speaks aloud, the room still echoes for a moment.
const ECHO: f64 = 0.35;
const WHAT_IS_THIS: &str = "What do you see on my screen?";
/// Finding the buttons may take this long. After that they only get the picture.
const SEARCH: Duration = Duration::from_secs(4);
/// How long something stays marked when you just asked where it is.
const MARKED: f64 = 25.0;
/// After a click, the app needs a moment to show what's next.
const AFTER_CLICK: f64 = 1.2;
const MOST_STEPS: usize = 40;
/// More pictures than this at once would only make it slow.
const MOST_SCREENS: usize = 4;

/// What the user was about to do when something was missing.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Wanted { Listen, Look(String), Ask(String), Walk(String) }

/// A card in the talk bar that asks for something, or explains what's missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Notice { NeedsModel, NeedsOllama, OpenOllama, Opening, StayedShut, Loading, MicBlocked, NoMic, MayHear, MayLook, MayWalk, OpenCode, OpeningCode, GetCode }

/// A picture of the screen that's being taken, and the question that goes with it.
pub(super) struct Shot { text: String, sight: Sight, done: Receiver<Option<Vec<Vec<u8>>>>, jpeg: Option<Vec<Vec<u8>>>, search: Option<Receiver<Vec<Spot>>>, spots: Vec<Spot>, since: Instant }

impl Shot {
    /// Whether the picture worked, once it's there together with the list of buttons.
    fn ready(&mut self) -> Option<bool> {
        use std::sync::mpsc::TryRecvError::Empty;
        if self.jpeg.is_none() {
            match self.done.try_recv() { Ok(Some(j)) => self.jpeg = Some(j), Err(Empty) => {} _ => return Some(false) }
        }
        if let Some(search) = &self.search {
            match search.try_recv() {
                Err(Empty) if self.since.elapsed() < SEARCH => {}
                r => { self.spots = r.unwrap_or_default(); self.search = None; }
            }
        }
        (self.jpeg.is_some() && self.search.is_none()).then_some(true)
    }
}

/// The monitors they look at, and the window in front there. Pointing at something is always about `area`, the first one.
pub(super) struct Sight { area: RECT, window: HWND, front: String, shots: Vec<(String, RECT)>, about: String }

impl Sight {
    /// The finished pictures with their names.
    fn pictures(&self, jpegs: Vec<Vec<u8>>) -> Vec<code::Shot> { self.shots.iter().map(|s| s.0.clone()).zip(jpegs.into_iter().map(Arc::new)).collect() }
    /// How large the first picture is.
    fn size(&self) -> (i32, i32) { eyes::fit(self.area.right - self.area.left, self.area.bottom - self.area.top) }
}

/// Showing you how to do something, one step at a time.
pub(super) struct Walk { goal: String, said: Vec<String>, again: Option<f64> }

/// The thing you should click, with a frame around it. It moves along with its window.
struct Aim { mark: Mark, window: isize, corner: Option<(i32, i32)>, typing: bool, until: f64, checked: f64 }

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
    walk: Option<Walk>,
    aim: Option<Aim>,
    glance: Option<(Shot, code::Back)>,          // a picture that Claude Code asked for
    help: Option<Help>,                          // what could be pointed at in there
    seen: Option<(Vec<Spot>, RECT, isize)>,      // what could be clicked in the last picture, and where that was
    peek: Vec<(usize, bool, Mark)>,              // the frames around the screens they'd look at
    over: Option<(Vec<usize>, f64)>,                  // the pointer has been on its button since then
    held: bool,                                  // the mouse button was down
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
    pub(super) fn open_bar(&mut self, id: u32, everyone: bool) { self.open_bar_for(id, everyone, true); }

    fn open_bar_for(&mut self, id: u32, everyone: bool, type_there: bool) {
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
            if type_there { b.focus(); }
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
            self.end_walk();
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
        self.end_walk();
        self.talk.peek.clear();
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
        let taking = self.talk.glance.is_some();      // Claude Code's own window is getting one too
        if let Some(b) = &mut self.bar { b.waiting = None; if !taking { b.hide_from_pictures(false); } }
        for b in self.crew.brains.iter_mut().filter(|b| b.listening) { let _ = b.act("idle"); }
    }

    /// Everyone is hidden or back again. The talk bar goes with them and comes back just as it was, because it's often only
    /// for a moment: the screenshot tool fills the screen too. An answer that arrives meanwhile is said afterwards.
    pub(super) fn talk_hidden(&mut self, away: bool) {
        code::hidden(away);
        if away {
            if let Some((_, back)) = self.talk.glance.take() {
                if let Some(b) = &self.bar { b.hide_from_pictures(false); }
                code::show(back, Err("Their buddies were hidden just now, so there's no picture."));
            }
            self.deafen();
            self.talk.peek.clear();
        }
        if let Some(a) = &self.talk.aim { a.mark.tuck(away); }
        if let Some(b) = &mut self.bar { b.tuck(away); }
    }

    /// The monitors changed or everyone left, so nothing on the screen can be pointed at anymore.
    pub(super) fn unmark(&mut self) {
        self.talk.aim = None;
        self.talk.peek.clear();
        self.talk.seen = None;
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
        let called = who::spoken_to(&text, &self.labels()).map(|(to, rest)| (to, rest.to_string()));
        match called {
            Some((To::Everyone, _)) => if let Some(id) = self.bar.as_ref().map(|b| b.buddy) { self.turn_to(id, true); },
            Some((To::One(i), _)) => { let id = self.crew.brains[i].id; self.turn_to(id, false); }
            None => {}
        }
        if self.talk.walk.is_some() { self.walk_talk(&text); return; }
        let hand = if ai::asked_for(called.as_ref().map_or(text.as_str(), |c| c.1.as_str())).is_some() { Hand::No } else { who::wants_a_hand(&text) };
        let mut sight = None;
        if look || hand != Hand::No || who::wants_a_look(&text) {
            match self.sight(who::which_screen(&text), hand != Hand::No) {
                Ok(s) => sight = Some(s),
                Err(why) => { self.refuse(text, why); return; }
            }
            match self.may_look(&text, hand) { Some(true) => {} Some(false) => sight = None, None => return }
        }
        self.attend();
        self.show_card(None);
        self.talk.aim = None;
        self.talk.seen = None;
        self.talk.help = None;
        self.wait_for(Said { asked: text.clone(), looked: sight.is_some(), more: true, ..Said::default() });
        match sight {
            Some(s) => self.take(s, text, hand != Hand::No),
            None => self.question(text, None, None),
        }
    }

    /// Shows that they're thinking about this.
    fn wait_for(&mut self, said: Said) {
        let Some(b) = &mut self.bar else { return };
        b.show_people(Vec::new(), 0);
        b.show_views(Vec::new());
        b.waiting = Some(Instant::now());
        b.say(Some(said));
        for b in self.crew.brains.iter_mut().filter(|b| b.listening) { let _ = b.act("think"); }
    }

    /// Takes a picture, and finds what can be clicked if you want to be shown something.
    fn take(&mut self, sight: Sight, text: String, help: bool) {
        self.talk.peek.clear();
        self.talk.aim = None;
        if let Some(b) = &self.bar { b.hide_from_pictures(true); }
        let search = help.then(|| spots::find(sight.window, sight.area, &text));
        self.talk.shot = Some(Shot { text, done: eyes::look(sight.shots.iter().map(|s| s.1).collect()), sight, jpeg: None, search, spots: Vec::new(), since: Instant::now() });
    }

    /// They have an answer of their own, without asking a model.
    fn refuse(&mut self, asked: String, why: String) {
        let Some((id, i)) = self.bar.as_ref().and_then(|b| Some((b.buddy, self.index_of(b.buddy)?))) else { return };
        let (coat, walk) = (self.coat(i), self.talk.walk.is_some());
        self.attend();
        self.show_card(None);
        if let Some(b) = &mut self.bar { b.show_views(Vec::new()); b.say(Some(Said { asked, lines: vec![Line { coat, text: why.clone(), trick: String::new(), failed: false }], walk, ..Said::default() })); }
        if let Some(i) = self.index_of(id) { self.crew.brains[i].answer(&why); }
    }

    fn question(&mut self, text: String, picture: Option<Picture>, help: Option<Help>) {
        let Some((id, all)) = self.bar.as_ref().map(|b| (b.buddy, b.all)) else { return };
        let labels = self.labels();
        let order = if help.is_some() { None } else { ai::asked_for(who::spoken_to(&text, &labels).map_or(text.as_str(), |s| s.1)) };
        let fresh = help.as_ref().is_some_and(|h| h.walk.is_some());      // it has its own list of what was said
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
            Speaker { buddy: b.id, name: settings::clean_name(&b.name), called: labels[i].clone(), history: if fresh { Vec::new() } else { self.talk.history.get(&b.id).cloned().unwrap_or_default() } }
        }).collect();
        let crowd = if all { self.crew.brains.len() } else { 1 };
        self.ai.ask(Question { who: speakers, crowd, style: self.settings.ai_style.clone(), wish: self.wish(), text, order, picture, help });
    }

    // ---- looking at the screen --------------------------------------------------------------

    /// The monitor you're working on.
    fn here(&self) -> usize {
        let r = eyes::target(self.talk.before).0;
        self.monitors.iter().position(|m| m.area == (r.left, r.top, r.right, r.bottom)).unwrap_or(0)
    }

    /// The monitors this is about: the one you name, all of them, or else the one you're working on.
    fn places(&self, which: Option<Which>) -> Vec<usize> {
        let now = self.here();
        match which {
            Some(Which::All) => {
                let open: Vec<usize> = (0..self.monitors.len()).filter(|i| self.settings.may_see(&self.monitors[*i].id)).take(MOST_SCREENS).collect();
                if open.is_empty() { vec![now] } else { open }
            }
            Some(w) if self.monitors.len() > 1 => screens::find(&self.monitors, w, now).into_iter().collect(),
            _ => vec![now],
        }
    }

    /// Where they'd look, or why they may not. Nobody ever takes a picture of a screen that's switched off for them.
    /// `one` is for pointing at something, which only works on one screen at a time.
    fn sight(&self, which: Option<Which>, one: bool) -> Result<Sight, String> {
        let mut places = self.places(which);
        if one && places.len() > 1 { let now = self.here(); places = vec![if places.contains(&now) { now } else { places[0] }]; }
        let Some(first) = places.first() else { return Err(format!("I can't find that screen. You have {}.", self.monitors.len())) };
        if let Some(m) = self.monitors.get(*first) {
            if !self.settings.may_see(&m.id) { return Err(format!("I'm not allowed to look at your {}. The tiny arrow next to the eye changes that.", screens::call(&self.monitors, *first))); }
        }
        Ok(self.sight_of(&places, HWND::default()))
    }

    /// These monitors, and the window in front on the first one. `except` is never the one you mean.
    fn sight_of(&self, places: &[usize], except: HWND) -> Sight {
        let (area, front) = eyes::target(self.talk.before);
        let rect = |a: (i32, i32, i32, i32)| RECT { left: a.0, top: a.1, right: a.2, bottom: a.3 };
        let shots: Vec<(String, RECT)> = places.iter().filter_map(|i| Some((screens::call(&self.monitors, *i), rect(self.monitors.get(*i)?.area)))).collect();
        let about = self.about(places);
        let Some(first) = shots.first().map(|s| s.1) else { return Sight { area, window: self.talk.before, front, shots: vec![("screen".into(), area)], about } };
        let using = places.contains(&self.here());
        if using && (first == area || shots.len() > 1) && self.talk.before != except { return Sight { area: first, window: self.talk.before, front, shots, about }; }
        let window = win::top_window_on(first, except);
        Sight { area: first, window, front: if window.0.is_null() { String::new() } else { eyes::title(window) }, shots, about }
    }

    /// Which screens these are, and which others there are, so nobody claims to see something that isn't in the picture.
    fn about(&self, places: &[usize]) -> String {
        if self.monitors.len() < 2 { return String::new(); }
        let names = |list: Vec<usize>| list.into_iter().map(|i| screens::call(&self.monitors, i)).collect::<Vec<_>>().join(" and the ");
        let (open, shut): (Vec<usize>, Vec<usize>) = (0..self.monitors.len()).filter(|i| !places.contains(i)).partition(|i| self.settings.may_see(&self.monitors[*i].id));
        let mut t = format!("You're looking at my {}.", names(places.to_vec()));
        if !open.is_empty() { t += &format!(" You may also look at the {}, but I'd have to ask for that one, or for both screens.", names(open)); }
        if !shut.is_empty() { t += &format!(" You may not look at the {}. The tiny arrow next to the eye button changes that.", names(shut)); }
        t
    }

    fn show_views(&mut self, open: bool) {
        let views = if !open { Vec::new() } else {
            self.monitors.iter().enumerate().take(8).map(|(i, m)| {
                let name = screens::call(&self.monitors, i);
                let mut note = format!("{} × {}", m.area.2 - m.area.0, m.area.3 - m.area.1);
                if !m.name.is_empty() { note = format!("{}  •  {note}", m.name); }
                if self.settings.closed_screens.contains(&m.id) { note += "  •  Buddies stay off it"; }
                View { name: name.chars().take(1).flat_map(char::to_uppercase).chain(name.chars().skip(1)).collect(), note, on: self.settings.may_see(&m.id) }
            }).collect()
        };
        if open { self.show_card(None); }
        if let Some(b) = &mut self.bar { b.show_views(views); }
    }

    /// Puts a frame around each screen they'd look at, while the pointer is on the eye or on a screen in the list.
    fn peek_step(&mut self) {
        let Some(b) = &self.bar else { return };
        let mut wanted = if b.waiting.is_some() || self.monitors.len() < 2 { Vec::new() } else if b.on_eye() { self.places(who::which_screen(&b.text())) } else { b.on_view().into_iter().collect() };
        wanted.retain(|i| *i < self.monitors.len());
        if wanted.is_empty() { self.talk.over = None; self.talk.peek.clear(); return; }
        if self.talk.over.as_ref().map(|o| &o.0) != Some(&wanted) { self.talk.over = Some((wanted.clone(), self.now)); }
        if self.talk.over.as_ref().is_some_and(|o| self.now - o.1 < 0.12) { return; }       // only passing by
        let now: Vec<(usize, bool)> = wanted.into_iter().map(|i| (i, self.settings.may_see(&self.monitors[i].id))).collect();
        if self.talk.peek.iter().map(|p| (p.0, p.1)).eq(now.iter().copied()) { return; }
        self.talk.peek = now.into_iter().filter_map(|(i, open)| {
            let text = if open { "They'd look at this screen" } else { "They can't look at this screen" };
            let area = self.monitors[i].area;
            Mark::new(self.ui, What::Screen { text: text.into(), open }, area, area.1).ok().map(|m| (i, open, m))
        }).collect();
        if let Some(b) = &self.bar { b.raise(); }
    }

    // ---- showing where to click ----------------------------------------------------------------

    /// Starts showing you how to do it, once you've said that's fine.
    fn begin_walk(&mut self, goal: String) {
        self.talk.walk = Some(Walk { goal, said: Vec::new(), again: None });
        self.walk_on();
    }

    /// Looks at how it is now and asks for the next step.
    fn walk_on(&mut self) {
        let Some((goal, n)) = self.talk.walk.as_mut().map(|w| { w.again = None; (w.goal.clone(), w.said.iter().filter(|s| !s.starts_with('(')).count() + 1) }) else { return };
        if self.bar.as_ref().map_or(true, |b| b.waiting.is_some()) { return; }
        let asked = format!("Step {n}: {goal}");
        match self.sight(who::which_screen(&goal), true) {
            Ok(s) => {
                self.attend();
                self.show_card(None);
                self.wait_for(Said { asked, looked: true, more: true, walk: true, ..Said::default() });
                self.take(s, goal, true);
            }
            Err(why) => self.refuse(asked, why),
        }
    }

    /// Something you said in the middle of it.
    fn walk_talk(&mut self, text: &str) {
        let t = text.trim().trim_end_matches(['.', '!']).to_lowercase();
        if ["stop", "cancel", "quit", "never mind", "nevermind", "basta", "stop it"].contains(&t.as_str()) { self.stop_walk(); return; }
        if !["next", "next step", "done", "ok", "okay", "go on", "continue", "avanti", "fatto"].contains(&t.as_str()) {
            if let Some(w) = &mut self.talk.walk { w.said.push(format!("(They said: {})", text.trim())); }
        }
        self.walk_on();
    }

    fn end_walk(&mut self) {
        self.talk.walk = None;
        self.talk.aim = None;
        self.talk.seen = None;
    }

    /// The Stop button, or Esc.
    fn stop_walk(&mut self) {
        self.end_walk();
        self.stop_answer();
        if let Some(b) = &mut self.bar { b.say(None); }
    }

    /// Marks the thing to click. The buddy comes over and stands next to it, never on top of it.
    fn point(&mut self, p: Point, id: u32) {
        let Some((spots, screen, front)) = &self.talk.seen else { return };
        let (screen, front) = (*screen, *front);
        let (area, window, typing, round) = match p {
            Point::Spot(n) => { let Some(s) = n.checked_sub(1).and_then(|n| spots.get(n)) else { return }; (s.area, s.window, s.is_box(), false) }
            Point::Box { sides, pixels } => {
                let (w, h) = (screen.right - screen.left, screen.bottom - screen.top);
                let (pw, ph) = if pixels { eyes::fit(w, h) } else { (1, 1) };
                let across = |v: f32| screen.left + (v / pw as f32 * w as f32).round() as i32;
                let down = |v: f32| screen.top + (v / ph as f32 * h as f32).round() as i32;
                // Never thinner than a line of small text, and all of it on the screen.
                let part = |a: i32, b: i32, lo: i32, hi: i32| { let grow = ((14.0 * self.ui) as i32 - (b - a)).max(0) / 2; let a = (a - grow).clamp(lo, hi - 14); (a, (b + grow).clamp(a + 14, hi)) };
                let ((l, r), (t, b)) = (part(across(sides[0]), across(sides[2]), screen.left, screen.right), part(down(sides[1]), down(sides[3]), screen.top, screen.bottom));
                let window = win::window_at((l + r) / 2, (t + b) / 2);
                ((l, t, r, b), if window != 0 && !win::is_ours(window) { window } else { front }, false, false)
            }
            Point::At(x, y) => {
                let r = (28.0 * self.ui) as i32;
                let at = |lo: i32, hi: i32, t: f32| (lo + ((hi - lo) as f32 * t) as i32).clamp(lo + r, (hi - r).max(lo + r));
                let (x, y) = (at(screen.left, screen.right, x), at(screen.top, screen.bottom, y));
                ((x - r, y - r, x + r, y + r), front, false, true)
            }
        };
        let Ok(mark) = Mark::new(self.ui, What::Click { round }, area, screen.top) else { return };
        let until = if self.talk.walk.is_some() { f64::MAX } else { self.now + MARKED };
        self.talk.aim = Some(Aim { mark, window, corner: win::place_of(window), typing, until, checked: self.now });
        if let Some(b) = &mut self.bar { b.make_way(area); b.raise(); }
        let Some(i) = self.index_of(id) else { return };
        let away = crate::brain::HALF_W * self.crew.brains[i].unit + 34.0 * self.ui;
        let right = area.2 as f64 + away;
        let x = if right + away < screen.right as f64 { right } else { area.0 as f64 - away };
        let y = area.3 as f64;
        if self.rooms.iter().any(|r| room_gap(r, x, y) < 1.0) { let _ = self.crew.brains[i].command("leap", &json!({"x": x, "y": y}), &self.crew.world); }
    }

    /// Clicks on the marked thing should reach it, even with a buddy in front.
    pub(super) fn marked(&self, x: f64, y: f64) -> bool { self.talk.aim.as_ref().is_some_and(|a| a.mark.holds(x as i32, y as i32)) }

    /// Keeps the mark on its button, and notices when you click it.
    fn aim_step(&mut self) {
        let down = win::left_down();
        let before = std::mem::replace(&mut self.talk.held, down);
        let pressed = down && !before;
        if let Some(a) = &mut self.talk.aim {
            a.mark.step();
            let c = win::cursor();
            let clicked = pressed && a.mark.holds(c.0, c.1);
            let mut gone = self.now > a.until;
            if self.now - a.checked > 0.1 && a.window != 0 {
                a.checked = self.now;
                match (win::place_of(a.window), a.corner) {
                    (Some(p), Some(was)) => if p != was { a.mark.shift(p.0 - was.0, p.1 - was.1); a.corner = Some(p); },
                    (None, Some(_)) => gone = true,      // closed or minimized
                    _ => {}
                }
            }
            if clicked && !a.typing { if let Some(w) = &mut self.talk.walk { w.again = Some(self.now + AFTER_CLICK); } }
            if clicked || gone { self.talk.aim = None; }
        }
        let ready = !down && self.bar.as_ref().is_some_and(|b| b.waiting.is_none());
        if ready && self.talk.walk.as_ref().and_then(|w| w.again).is_some_and(|t| self.now >= t) { self.walk_on(); }
    }

    fn doer(&self, look: bool) -> Option<ai::Doer> { self.ai.known.doer(&self.wish(), look) }

    /// Whether a picture may go with this question. None means it has to wait: for a yes, or until it's clear who would see it.
    fn may_look(&mut self, text: &str, hand: Hand) -> Option<bool> {
        let w = self.wish();
        let mut notice = None;
        match self.doer(true) {
            _ if self.ai.code_shut(&w) => notice = Some(self.missing_code()),
            Some(_) if hand == Hand::Walk => notice = Some(Notice::MayWalk),      // asked every time, because it's more than one picture
            Some(d) if w.allows("screen", &d.source) => return Some(true),
            Some(_) => notice = Some(Notice::MayLook),
            None if w.online() && self.ai.known.account.is_none() => if !self.ai.connecting { return Some(false); },      // asking explains what's wrong
            None if self.ai.known.local.is_empty() && self.ai.looked.map_or(true, |t| t.elapsed() > LOOK_AGAIN) => self.ai.look(&w),
            None => notice = Some(self.missing_model()),
        }
        self.talk.resume = notice.is_none();
        self.talk.after = Some(if hand == Hand::Walk { Wanted::Walk(text.to_string()) } else { Wanted::Look(text.to_string()) });
        self.show_card(notice);
        None
    }

    fn missing_code(&self) -> Notice { if self.ai.has_code { Notice::OpenCode } else { Notice::GetCode } }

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
        let looking = matches!(self.talk.after, Some(Wanted::Look(_) | Wanted::Walk(_)));
        let what = match self.talk.after { Some(Wanted::Look(_) | Wanted::Walk(_)) => "look at your screen", Some(Wanted::Listen) => "hear you", _ => "answer you" };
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
            Notice::MayWalk => {
                let who = if doer.as_ref().is_some_and(|d| d.online) { format!("sent to {company}") } else { format!("read by {model} on your PC") };
                (format!("Want them to show you, step by step? They look at your screen again after every step, until it's done or you press Stop. The pictures and the names of the buttons are {who}. Deskling never saves them."), &["Start", "Not now"])
            }
            Notice::OpenCode => ("They talk through your Claude Code, but it isn't connected. Open it now? Keep its window open while you chat.".into(), &["Open Claude Code", "Not now"]),
            Notice::OpeningCode => ("Claude Code is opening in its own window. The first time, it asks you a few things there. After that it connects by itself.".into(), &["Never mind"]),
            Notice::GetCode => ("They talk through Claude Code, but it isn't on this PC yet. It's a free app from Anthropic that you sign in to with your Claude plan.".into(), &["Get Claude Code", "Not now"]),
            Notice::MayLook if doer.as_ref().is_some_and(|d| d.online) => (format!("Can they look at your screen? It's one picture, only when you ask. It's sent to {company} to be read, and Deskling never saves it."), &["Allow", "Not now"]),
            Notice::MayLook => (format!("Can they look at your screen? It's one picture, only when you ask. {model} reads it on your PC and it's never saved."), &["Allow", "Not now"]),
        };
        Card { text, buttons: buttons.iter().map(|b| b.to_string()).collect(), progress, busy: matches!(n, Notice::Opening | Notice::OpeningCode) }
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
            Notice::Opening | Notice::OpeningCode => self.never_mind(),
            Notice::OpenCode => {
                let w = self.wish();
                if self.ai.open_code(&w) { self.show_card(Some(Notice::OpeningCode)); } else {
                    let why = self.ai.last_problem.clone().unwrap_or_default();
                    self.never_mind();
                    self.refuse("Open Claude Code".into(), format!("That didn't work: {}.", why.trim_end_matches('.')));
                }
            }
            Notice::GetCode => { win::open_page(code::GET); self.never_mind(); }
            Notice::MayWalk => {
                self.show_card(None);
                if let Some(Wanted::Walk(goal)) = self.talk.after.take() { self.begin_walk(goal); }
            }
            Notice::NeedsOllama => { win::open_page("https://ollama.com/download"); self.never_mind(); }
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
        if let (Some(Wanted::Ask(text) | Wanted::Look(text) | Wanted::Walk(text)), Some(b)) = (self.talk.after.take(), &mut self.bar) { if b.text().is_empty() && text != WHAT_IS_THIS { b.set_text(&text); } }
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
            Some(Wanted::Ask(text) | Wanted::Walk(text)) => self.ask(text, false),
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
                    if up && matches!(self.talk.notice, Some(Notice::OpenCode | Notice::OpeningCode | Notice::GetCode)) { self.show_card(None); }
                    if up { self.go_on(); }
                }
                ai::Event::Typed(code::Typed::Say { asked, text }) => self.typed_answer(asked, text),
                ai::Event::Typed(code::Typed::Look { asked, screen, show, back }) => self.glance(asked, &screen, show, back),
            }
        }
        if std::mem::take(&mut self.ai.code_joined) { self.greet_code(); }
        self.glance_step();
        if self.bar.is_none() { if self.talk.aim.is_some() { self.aim_step(); } return; }
        self.note_front();
        self.shot_step();
        self.aim_step();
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
            if self.ai.code_shut(&w) && self.talk.notice.is_none() { let n = self.missing_code(); self.show_card(Some(n)); }
            if !w.online() && self.ai.known.local.is_empty() && self.ai.can_wake(&w) && self.talk.notice.is_none() {
                self.show_card(Some(if self.ai.waking { Notice::Opening } else { Notice::OpenOllama }));
            }
        }
        // Opened some other way, for example from the Start menu.
        if self.talk.notice == Some(Notice::OpenOllama) && self.ai.looked.map_or(true, |t| t.elapsed() > LOOK_AGAIN) { self.ai.look(&w); }
        if self.talk.notice == Some(Notice::OpenOllama) && self.ai.known.has_ollama() { self.show_card(None); self.go_on(); }
        if self.talk.notice == Some(Notice::Loading) { self.show_card(Some(Notice::Loading)); }      // it counts up
        if self.talk.resume && !self.ai.looking && !self.ai.connecting { self.talk.resume = false; self.go_on(); }
        self.peek_step();
        let (mic, level) = self.ear_step();
        self.show_bar(mic, level);
    }

    // ---- typing in Claude Code's own window ---------------------------------------------------

    /// It was opened from here and is ready now, so the talk bar comes up. The keyboard stays where it is.
    fn greet_code(&mut self) {
        if !self.settings.ai || self.bar.is_some() { return; }
        let c = self.last_cursor;
        let near = |b: &Brain| (b.x - c.0).hypot(b.y - c.1);
        let Some(id) = self.crew.brains.iter().min_by(|a, b| near(a).total_cmp(&near(b))).map(|b| b.id) else { return };
        self.open_bar_for(id, self.talk.everyone, false);
        self.refuse("Claude Code is connected".into(), "Hi! Type to me up here, or right in that window.".into());
    }

    /// Who answers there: the one you name, or else the one you're talking to, or the closest one. True means all of them.
    fn meant(&self, asked: &str) -> Option<(usize, bool)> {
        let c = self.last_cursor;
        let near = |b: &Brain| (b.x - c.0).hypot(b.y - c.1);
        let usual = self.bar.as_ref().and_then(|b| self.index_of(b.buddy))
            .or_else(|| (0..self.crew.brains.len()).min_by(|a, b| near(&self.crew.brains[*a]).total_cmp(&near(&self.crew.brains[*b]))))?;
        Some(match who::spoken_to(asked, &self.labels()) {
            Some((To::One(i), _)) => (i, false),
            Some((To::Everyone, _)) => (usual, true),
            None => (usual, self.bar.as_ref().is_some_and(|b| b.all)),
        })
    }

    fn typed_answer(&mut self, asked: String, text: String) {
        if !self.settings.ai { return; }
        let Some((i, all)) = self.meant(&asked) else { return };
        let words = who::spoken_to(&asked, &self.labels()).map_or(asked.as_str(), |s| s.1).to_string();
        // Only what was just looked at can be pointed at.
        let help = self.talk.help.take();
        let mut r = ai::typed_reply(&words, &text, help.as_ref().unwrap_or(&Help::default()));
        if help.is_none() { r.point = None; }
        let (id, coat) = (self.crew.brains[i].id, self.coat(i));
        if let Some(b) = self.bar.as_mut().filter(|b| b.waiting.is_none() && !asked.is_empty()) {
            if self.talk.walk.is_none() { b.say(Some(Said { asked, looked: help.is_some(), lines: vec![Line { coat, text: r.text.clone(), trick: r.trick.map(|t| t.label()).unwrap_or_default(), failed: false }], ..Said::default() })); }
        }
        let _ = self.crew.brains[i].act("idle");
        self.crew.brains[i].answer(&r.text);
        if self.talk.walk.is_none() { if let Some(p) = r.point { self.point(p, id); } }
        let Some(trick) = r.trick else { return };
        let together = all && matches!(trick, Trick::Act(_) | Trick::Come);
        let who: Vec<u32> = self.crew.brains.iter().filter(|b| b.id == id || together).map(|b| b.id).collect();
        for id in who { self.do_trick(trick, id); }
    }

    /// Claude Code wants to see your screen, because you asked it to. The same switches count.
    fn glance(&mut self, asked: String, screen: &str, show: bool, back: code::Back) {
        let no = |why: &str| code::show(back, Err(why));
        if !self.settings.ai || !self.wish().allows("screen", code::SOURCE) { return no("They haven't allowed this yet. Tell them to switch on \"May look at your screen\" in Studio, on the AI chat page."); }
        if self.talk.glance.is_some() || self.talk.shot.is_some() { return no("Another picture is being taken right now. Try again in a moment."); }
        self.note_front();
        let show = show || who::wants_a_hand(&asked) != Hand::No;
        let which = who::screen_called(screen).or_else(|| who::which_screen(&asked));
        // Claude's own window is never the one you mean, even if it's in front because you type there.
        let typing = if win::is_terminal(self.talk.before) { self.talk.before } else { HWND::default() };
        let mut sight = self.sight(which, show).map(|s| if s.window == typing { let p = self.places(which); self.sight_of(&if show { p.into_iter().filter(|i| self.is_at(*i, s.area)).collect() } else { p }, typing) } else { s });
        // The window you type in may be on a screen they can't look at. If there's just one other, that's the one you mean.
        if sight.is_err() && which.is_none() {
            let open: Vec<usize> = (0..self.monitors.len()).filter(|i| self.settings.may_see(&self.monitors[*i].id)).collect();
            if open.len() == 1 { sight = Ok(self.sight_of(&open, typing)); }
        }
        let sight = match sight { Ok(s) => s, Err(why) => return no(&format!("Not allowed. Tell them this: {why}")) };
        self.talk.aim = None;
        if let Some((i, _)) = self.meant(&asked) { let _ = self.crew.brains[i].act("think"); }
        if let Some(b) = &mut self.bar { b.hide_from_pictures(true); b.looked(); }
        let search = show.then(|| spots::find(sight.window, sight.area, &asked));
        self.talk.glance = Some((Shot { text: asked, done: eyes::look(sight.shots.iter().map(|s| s.1).collect()), sight, jpeg: None, search, spots: Vec::new(), since: Instant::now() }, back));
    }

    fn is_at(&self, i: usize, a: RECT) -> bool { self.monitors.get(i).is_some_and(|m| m.area == (a.left, a.top, a.right, a.bottom)) }

    fn glance_step(&mut self) {
        let Some((s, _)) = &mut self.talk.glance else { return };
        let had = s.jpeg.is_some();
        let Some(ok) = s.ready() else {
            if !had && s.jpeg.is_some() { if let Some(b) = &self.bar { b.hide_from_pictures(false); } }
            return;
        };
        let Some((mut s, back)) = self.talk.glance.take() else { return };
        if let Some(b) = &self.bar { b.hide_from_pictures(false); }
        let Some(jpeg) = s.jpeg.take().filter(|_| ok) else { return code::show(back, Err("The picture didn't work. Tell them to try again.")) };
        let pictures = s.sight.pictures(jpeg);
        let mut msg = format!("Their screen right now. {}", s.sight.about.replace(" my ", " their ").replace("but I'd have to ask for that one, or for both screens", "with screen set to its name or to \"both\", if that's what they mean"));
        if pictures.len() == 1 {
            let help = Help { size: Some(s.sight.size()), window: s.sight.front.clone(), spots: s.spots.iter().map(Spot::line).collect(), names: s.spots.iter().map(|x| x.name.clone()).collect(), walk: None };
            msg += &help.note();
            self.talk.seen = Some((s.spots, s.sight.area, s.sight.window.0 as isize));
            self.talk.help = Some(help);
        } else { msg += " To highlight something, look again at just that screen first."; }
        code::show(back, Ok((&msg, &pictures)));
    }

    /// Asks the question once the picture is there, and the list of buttons if it needs one.
    fn shot_step(&mut self) {
        let Some(s) = &mut self.talk.shot else { return };
        let had = s.jpeg.is_some();
        let ready = s.ready();
        if !had && (s.jpeg.is_some() || ready == Some(false)) { if let Some(b) = &self.bar { b.hide_from_pictures(false); } }
        if ready.is_none() { return; }
        let Some(s) = self.talk.shot.take() else { return };
        let Some(jpeg) = s.jpeg else {
            let buddy = self.bar.as_ref().map_or(0, |b| b.buddy);
            self.answered(Answer { buddy, asked: s.text, looked: true, result: Err("I couldn't take a picture of your screen.".into()), last: true, asleep: false });
            return;
        };
        let asked_where = who::wants_a_hand(&s.text) != Hand::No || self.talk.walk.is_some();
        let exact = self.wish().online();
        let help = asked_where.then(|| Help {
            size: exact.then(|| s.sight.size()),
            window: s.sight.front.clone(), spots: s.spots.iter().map(Spot::line).collect(), names: s.spots.iter().map(|x| x.name.clone()).collect(),
            walk: self.talk.walk.as_ref().map(|w| Steps { goal: w.goal.clone(), said: w.said.clone() }),
        });
        self.talk.seen = help.is_some().then_some((s.spots, s.sight.area, s.sight.window.0 as isize));
        let shots = s.sight.pictures(jpeg);
        self.question(s.text, Some(Picture { shots, front: s.sight.front, about: s.sight.about }), help);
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
                Input::Screens => {
                    let open = !b.picking();
                    b.focus();
                    self.show_views(open);
                }
                Input::Screen(i) => if let Some(id) = self.monitors.get(i).map(|m| m.id.clone()) {
                    let on = !self.settings.may_see(&id);
                    self.settings.ai_screens.insert(id, on);
                    self.save_at = Some(Instant::now());
                    self.show_views(true);
                },
                // These leave the keyboard with your app, so its menus stay open.
                Input::Next => self.walk_on(),
                Input::Stop => self.stop_walk(),
                Input::Idea(i) => if let Some(idea) = bar::IDEAS.get(i) { b.focus(); self.ask((*idea).into(), false); },
                // Esc backs out one step at a time.
                Input::Escape if b.choosing() => self.show_people(false),
                Input::Escape if b.picking() => self.show_views(false),
                Input::Escape if b.has_card() => self.never_mind(),
                Input::Escape if self.talk.walk.is_some() => self.stop_walk(),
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
        let arrow = self.monitors.len() > 1;
        if let Some(b) = &mut self.bar { b.arrow = arrow; }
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
            Mic::Off if self.talk.walk.is_some() => "Do it, or tell them what's wrong".into(),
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
        let shut = self.ai.code_shut(&self.wish());
        if a.asleep && (shut || self.ai.can_wake(&self.wish())) {      // one click fixes this, and then they answer after all
            if let Some(b) = &mut self.bar { b.waiting = None; b.say(None); }
            for b in self.crew.brains.iter_mut().filter(|b| b.listening) { let _ = b.act("idle"); }
            let walk = self.talk.walk.take().map(|w| w.goal);
            self.talk.after = Some(match walk { Some(goal) => Wanted::Walk(goal), None if a.looked => Wanted::Look(a.asked), None => Wanted::Ask(a.asked) });
            let n = if shut { self.missing_code() } else { self.missing_model() };
            self.show_card(Some(n));
            return;
        }
        let coat = self.index_of(a.buddy).map_or([1.0; 4], |i| self.coat(i));
        let mut all = false;
        let empty = matches!(&a.result, Ok(r) if r.text.is_empty());
        if let Some(b) = &mut self.bar {
            all = b.all;
            if a.last { b.waiting = None; }
            if a.result.is_err() && self.talk.walk.is_none() && self.talk.ear.is_none() && b.text().is_empty() && a.asked != WHAT_IS_THIS { b.set_text(&a.asked); }      // ready to try again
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
        if let Some(p) = reply.point { self.point(p, a.buddy); }
        if let Some(w) = &mut self.talk.walk {
            w.said.push(reply.text.clone());
            if reply.done || w.said.len() >= MOST_STEPS {
                self.end_walk();
                if let Some(b) = &mut self.bar { b.walk_over(); }
                if reply.done { if let Some(i) = self.index_of(a.buddy) { let _ = self.crew.brains[i].act("happy"); } }
            }
            return;
        }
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

