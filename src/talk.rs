//! Talking to buddies: the talk bar's buttons, the microphone, looking at the screen, and what happens with the answers.
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use super::*;
use crate::accounts;
use crate::ai::{Answer, Deed, Help, Message, Need, Picture, Point, Pull, Question, Speaker, Steps, Trick, Wish};
use crate::bar::{Card, Go, Input, Line, Look, Mic, Person, Said, View};
use crate::code;
use crate::ear::{self, Ear, Heard};
use crate::eyes;
use crate::gpu::Color;
use crate::hands::{self, Act, End, Job, Watch};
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
/// After this long they ask whether to go on.
const MOST_TIME: f64 = 15.0 * 60.0;
/// After they did something, the app needs a moment too.
const AFTER_DOING: f64 = 0.7;
/// This many times in a row without getting anywhere, and they ask you.
const MOST_MISSES: usize = 4;
/// They only start when your own hand has been off the mouse and keyboard for this long.
const CALM: f32 = 0.7;
/// More pictures than this at once would only make it slow.
const MOST_SCREENS: usize = 4;

/// What the user was about to do when something was missing.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Wanted { Listen, Look(String), Ask(String), Walk(String), Do(String) }

/// A card in the talk bar that asks for something, or explains what's missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Notice { NeedsModel, NeedsOllama, OpenOllama, Opening, StayedShut, Loading, MicBlocked, NoMic, MayHear, MayLook, MayWalk, MayDo, /** Go ahead with this one thing? */ Sure, OpenCode, OpeningCode, GetCode }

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

/// The monitors they look at, and the window in front on each. `area`, `window` and `front` are about the first one, or
/// about the one you're using.
pub(super) struct Sight { area: RECT, window: HWND, front: String, shots: Vec<(String, RECT)>, fronts: Vec<(HWND, RECT)>, about: String,
    /// Each monitor with a taskbar in view, and where that is.
    bars: Vec<(RECT, RECT)> }

/// What was in the last pictures: everything that can be clicked, what part of the desktop each one shows, and the window in front.
struct Seen { spots: Vec<Spot>, shots: Vec<(String, RECT)>, front: isize, bars: Vec<(RECT, RECT)> }

impl Sight {
    /// The finished pictures with their names.
    fn pictures(&self, jpegs: Vec<Vec<u8>>) -> Vec<code::Shot> { self.shots.iter().map(|s| s.0.clone()).zip(jpegs.into_iter().map(Arc::new)).collect() }
    /// How large the first picture is.
    fn size(&self) -> (i32, i32) { fit(self.shots.first().map_or(self.area, |s| s.1)) }

    /// What a model gets to know about all of it. `exact` ones can say where something is in pixels.
    fn help(&self, spots: &[Spot], exact: bool, walk: Option<Steps>) -> Help {
        let many = self.shots.len() > 1;
        let on = |s: &Spot| self.shots.iter().find(|x| inside(&x.1, ((s.area.0 + s.area.2) / 2, (s.area.1 + s.area.3) / 2))).map_or("", |x| x.0.as_str());
        Help {
            size: exact.then(|| self.size()), screens: if many { self.shots.iter().map(|s| (s.0.clone(), fit(s.1))).collect() } else { Vec::new() },
            window: if many { String::new() } else { self.front.clone() },
            spots: spots.iter().map(|s| if many { format!("{} on the {}", s.line(), on(s)) } else { s.line() }).collect(),
            names: spots.iter().map(|s| s.name.clone()).collect(), walk,
        }
    }
}

fn fit(r: RECT) -> (i32, i32) { eyes::fit(r.right - r.left, r.bottom - r.top) }
fn inside(r: &RECT, p: (i32, i32)) -> bool { p.0 >= r.left && p.0 < r.right && p.1 >= r.top && p.1 < r.bottom }

/// Showing you how to do something, one step at a time. With a task they do it themselves.
pub(super) struct Walk { goal: String, said: Vec<String>, again: Option<f64>, task: Option<Task> }

/// Using your PC for you. The glowing edge, the watch over your own mouse and keyboard, and whatever is being done all end with it.
struct Task {
    job: Option<Job>,                    // first, so it lets go of everything before the rest is gone
    _watch: Watch,
    glow: Vec<(usize, Mark)>,
    next: Option<(Vec<Act>, usize)>,     // what to do as soon as your hand is off the mouse, and how much of it you said yes to
    ask: Option<(String, Vec<Act>, usize)>,     // waiting for your yes
    paused: bool,
    line: Option<Line>,                  // what they said last
    steps: usize,
    misses: usize,
    began: f64,
}

/// The thing you should click, with a frame around it. It moves along with its window.
struct Aim { mark: Mark, window: isize, corner: Option<(i32, i32)>, typing: bool, until: f64, checked: f64 }

#[derive(Default)]
pub(super) struct Talk {
    pub draft: String,               // what was typed when the talk bar was closed
    pub before: HWND,                // the last window of another app you used
    pub everyone: bool,              // you were talking to all of them last time
    attention: f64,                  // until when the buddies being talked to stand still
    history: HashMap<u32, Vec<Message>>,
    /// The last things they did on your PC: what you asked for, how it ended and when. Because then you say "try again".
    last: Vec<(String, String, f64)>,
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
    seen: Option<Seen>,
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
        if let Some(b) = &mut self.bar { b.waiting = None; }
        if !taking { self.hide_from_pictures(false); }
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
        if away && self.tasking() { self.stop_walk(); }
        if let Some(a) = &self.talk.aim { a.mark.tuck(away); }
        if let Some(b) = &mut self.bar { b.tuck(away); }
    }

    /// The monitors changed or everyone left, so nothing on the screen can be pointed at anymore.
    pub(super) fn unmark(&mut self) {
        self.talk.aim = None;
        self.talk.peek.clear();
        self.talk.seen = None;
        if self.tasking() {      // where they wanted to click may be somewhere else now
            let again = self.now + 1.0;
            let idle = self.bar.as_ref().is_some_and(|b| b.waiting.is_none());
            if let Some(w) = &mut self.talk.walk {
                if let Some(t) = &mut w.task { t.job = None; t.glow.clear(); if t.next.take().is_some() || idle && t.ask.is_none() && !t.paused { w.again = Some(again); } }
            }
            self.light_up();
        }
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
        if hand == Hand::Do && !look { self.start_task(text); return; }
        let hand = if hand == Hand::Do { Hand::No } else { hand };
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
        self.hide_from_pictures(true);
        let search = help.then(|| spots::find(&sight.fronts, &text));
        self.talk.shot = Some(Shot { text, done: eyes::look(sight.shots.iter().map(|s| s.1).collect()), sight, jpeg: None, search, spots: Vec::new(), since: Instant::now() });
    }

    /// They have an answer of their own, without asking a model.
    fn refuse(&mut self, asked: String, why: String) {
        let Some((id, i)) = self.bar.as_ref().and_then(|b| Some((b.buddy, self.index_of(b.buddy)?))) else { return };
        let (coat, walk) = (self.coat(i), self.talk.walk.is_some());
        self.attend();
        self.show_card(None);
        if let Some(b) = &mut self.bar { b.show_views(Vec::new()); b.say(Some(Said { asked, lines: vec![Line { coat, text: why.clone(), trick: String::new(), failed: false }], go: if walk { Go::Step } else { Go::No }, ..Said::default() })); }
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

    /// Every screen they may look at, because what you need can be on any of them.
    fn sight_all(&self) -> Result<Sight, String> {
        // What you type in is never what it's about.
        let typing = if win::is_terminal(self.talk.before) { self.talk.before } else { HWND::default() };
        self.sight(Some(Which::All), false).map(|s| if typing.0.is_null() { s } else { self.sight_of(&self.places(Some(Which::All)), typing) })
    }

    /// These monitors, and the window in front on each. `except` is never the one you mean.
    fn sight_of(&self, places: &[usize], except: HWND) -> Sight {
        let (area, front) = eyes::target(self.talk.before);
        let rect = |a: (i32, i32, i32, i32)| RECT { left: a.0, top: a.1, right: a.2, bottom: a.3 };
        let shots: Vec<(String, RECT)> = places.iter().filter_map(|i| Some((screens::call(&self.monitors, *i), rect(self.monitors.get(*i)?.area)))).collect();
        let mut about = self.about(places);
        let Some(first) = shots.first().map(|s| s.1) else { return Sight { area, window: self.talk.before, front, shots: vec![("screen".into(), area)], fronts: vec![(self.talk.before, area)], about, bars: Vec::new() } };
        let here = self.here();
        let fronts: Vec<(HWND, RECT)> = places.iter().zip(&shots).map(|(i, s)| (if *i == here && self.talk.before != except { self.talk.before } else { win::top_window_on(s.1, except) }, s.1)).collect();
        let name = |w: HWND| if w == self.talk.before { front.clone() } else if w.0.is_null() { String::new() } else { eyes::title(w) };
        if shots.len() > 1 {
            for (f, s) in fronts.iter().zip(&shots) { let n = name(f.0); if !n.is_empty() { about += &format!(" In front on the {}: \"{n}\".", s.0); } }
        }
        // With several of them, the one you're using says the most.
        let window = if places.contains(&here) && self.talk.before != except { self.talk.before } else { fronts[0].0 };
        let bars = shots.iter().filter_map(|s| Some((s.1, win::taskbar_shown(s.1)?))).collect();
        Sight { area: first, window, front: name(window), shots, fronts, about, bars }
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
        self.talk.walk = Some(Walk { goal, said: Vec::new(), again: None, task: None });
        self.walk_on();
    }

    /// Whether they're using your PC right now.
    pub(super) fn tasking(&self) -> bool { self.talk.walk.as_ref().is_some_and(|w| w.task.is_some()) }
    fn task(&mut self) -> Option<&mut Task> { self.talk.walk.as_mut()?.task.as_mut() }

    /// Does it for you, if that's switched on. If not, a card explains what it means and offers it.
    fn start_task(&mut self, goal: String) {
        match self.may_look(&goal, Hand::Do) {
            None => {}
            Some(false) => { self.wait_for(Said { asked: goal.clone(), more: true, ..Said::default() }); self.question(goal, None, None); }      // asking explains what's wrong
            Some(true) => {
                self.show_card(None);
                self.end_walk();
                // Nobody touches anything unless Esc works.
                let Some(watch) = Watch::new() else { self.refuse(goal, "Windows won't let me notice your Esc key right now, so I'd rather not touch anything.".into()); return };
                let now = self.now;
                self.talk.last.retain(|l| now - l.2 < 600.0);
                let said = self.talk.last.iter().map(|l| format!("(Before this they asked: \"{}\". It ended with: \"{}\")", l.0, l.1)).collect();
                self.talk.walk = Some(Walk { goal, said, again: None, task: Some(Task { job: None, _watch: watch, glow: Vec::new(), next: None, ask: None, paused: false, line: None, steps: 0, misses: 0, began: self.now }) });
                self.light_up();
                self.walk_on();
            }
        }
    }

    /// The glowing edge around every monitor, with who it is.
    fn light_up(&mut self) {
        let what = self.using();
        let glow: Vec<(usize, Mark)> = self.monitors.iter().enumerate().zip(what).filter_map(|((i, m), what)| Some((i, Mark::new(self.ui, what, m.area, m.area.1).ok()?))).collect();
        if let Some(t) = self.task() { t.glow = glow; }
        if let Some(b) = &self.bar { b.raise(); }
    }

    /// What the edge says on each monitor. The talk bar never covers it.
    fn using(&self) -> Vec<What> {
        let w = self.wish();
        let model = match self.doer(true) {
            Some(_) if w.source == code::SOURCE => { let m = code::MODELS.iter().find(|m| **m == w.model).unwrap_or(&code::MODELS[0]); format!("Claude {}{}", m[..1].to_uppercase(), &m[1..]) }
            Some(d) => d.model,
            None => "AI".into(),
        };
        let model = if model.chars().count() > 40 { format!("{}…", model.chars().take(39).collect::<String>()) } else { model };
        let bar = self.bar.as_ref().map(|b| b.line());
        self.monitors.iter().map(|m| {
            let low = bar.is_some_and(|(x, y)| x >= m.area.0 && x < m.area.2 && y >= m.area.1 && y < (m.area.1 + m.area.3) / 2);
            What::Using { text: format!("Deskling ({model}) is using your computer"), note: "Press Esc to stop".into(), low, foot: m.area.3 - m.work.3 }
        }).collect()
    }

    fn hide_from_pictures(&self, hide: bool) {
        if let Some(b) = &self.bar { b.hide_from_pictures(hide); }
        for (_, m) in self.talk.walk.iter().filter_map(|w| w.task.as_ref()).flat_map(|t| &t.glow) { m.hide_from_pictures(hide); }
    }

    /// The place on the desktop that a model means, and what it's called if it's in the list.
    fn place_of(&self, p: Point) -> Result<((i32, i32), String), String> {
        let seen = self.talk.seen.as_ref().ok_or("There's no picture anymore")?;
        if let Point::Spot(n) = p {
            let s = n.checked_sub(1).and_then(|n| seen.spots.get(n)).ok_or(format!("There's no number {n} in the list"))?;
            return Ok((((s.area.0 + s.area.2) / 2, (s.area.1 + s.area.3) / 2), s.line()));
        }
        let (Point::At(_, _, screen) | Point::Box { screen, .. }) = p else { return Err(String::new()) };
        if screen.is_none() && seen.shots.len() > 1 { return Err(format!("Say which screen you mean, such as [click {} 640 380]", seen.shots[0].0.trim_end_matches(" screen"))); }
        let a = self.shot_at(screen).ok_or("That screen isn't in the pictures")?;
        let (x, y) = match p {
            Point::At(x, y, _) => (x, y),
            Point::Box { sides: [l, t, r, b], pixels, .. } => { let (w, h) = if pixels { fit(a) } else { (1, 1) }; ((l + r) / 2.0 / w as f32, (t + b) / 2.0 / h as f32) }
            Point::Spot(_) => return Err(String::new()),
        };
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) { return Err("That place isn't in the picture".into()); }
        let at = |lo: i32, hi: i32, v: f32| (lo + ((hi - lo) as f32 * v) as i32).clamp(lo, hi - 1);
        Ok(((at(a.left, a.right, x), at(a.top, a.bottom, y)), String::new()))
    }

    /// The part of the desktop on this picture. Without a name it's the first one.
    fn shot_at(&self, screen: Option<Which>) -> Option<RECT> {
        let shots = &self.talk.seen.as_ref()?.shots;
        let Some(w) = screen else { return Some(shots.first()?.1) };
        let a = self.monitors.get(screens::find(&self.monitors, w, self.here())?)?.area;
        shots.iter().map(|s| s.1).find(|r| (r.left, r.top, r.right, r.bottom) == a)
    }

    /// Turns what a model asked for into what's really done, with a short note about it for the next step.
    fn acts(&self, deeds: &[Deed]) -> Result<(Vec<Act>, String), String> {
        let (mut acts, mut notes) = (Vec::new(), Vec::new());
        for d in deeds.iter().take(hands::AT_ONCE) {
            let called = |p: &Point, n: String, at: (i32, i32)| if n.is_empty() { match p { Point::Box { .. } | Point::At(..) => "a place in the picture".to_string(), Point::Spot(_) => format!("{at:?}") } } else { n };
            let (act, note) = match d {
                Deed::Click { at, right, twice } => {
                    let (p, name) = self.place_of(*at)?;
                    let n = format!("{} {}", if *right { "right clicked" } else if *twice { "double clicked" } else { "clicked" }, called(at, name.clone(), p));
                    let bar = self.talk.seen.as_ref().and_then(|s| s.bars.iter().find(|b| inside(&b.1, p))).map(|b| b.0);
                    (Act::Click { at: p, right: *right, twice: *twice, name, bar }, n)
                }
                Deed::Drag { from, to } => (Act::Drag { from: self.place_of(*from)?.0, to: self.place_of(*to)?.0 }, "dragged something".into()),
                Deed::Scroll { at, up } => (Act::Scroll { at: match at { Some(p) => Some(self.place_of(*p)?.0), None => self.talk.seen.as_ref().and_then(|s| win::place_of(s.front)).map(|c| (c.0 + 200, c.1 + 200)).filter(|c| self.monitors.iter().any(|m| c.0 > m.area.0 && c.0 < m.area.2 && c.1 > m.area.1 && c.1 < m.area.3)) }, up: *up }, format!("scrolled {}", if *up { "up" } else { "down" })),
                Deed::Type(t) => (Act::Type(t.clone()), format!("typed \"{}\"", t.chars().take(80).collect::<String>())),
                Deed::Keys { keys, secs } => (Act::Keys { keys: hands::keys(keys)?, secs: *secs }, if *secs > 0.2 { format!("held {keys} for {secs} seconds") } else { format!("pressed {keys}") }),
                Deed::Open(t) => (Act::Open(t.clone()), format!("opened \"{t}\"")),
                Deed::Wait(s) => (Act::Wait(*s), format!("waited {s} seconds")),
            };
            acts.push(act);
            notes.push(note);
        }
        Ok((acts, notes.join(", ")))
    }

    /// One step of a task came back: do it, ask you first, or stop.
    fn task_answer(&mut self, a: Answer) {
        let coat = self.index_of(a.buddy).map_or([1.0; 4], |i| self.coat(i));
        if let Some(b) = &mut self.bar { b.waiting = None; }
        let reply = match a.result { Ok(r) => r, Err(problem) => return self.pause_task(problem, true) };
        self.attend();
        if let Some(i) = self.index_of(a.buddy) { let _ = self.crew.brains[i].act("idle"); self.crew.brains[i].answer(&reply.text); }
        let line = Line { coat, text: reply.text.clone(), trick: String::new(), failed: false };
        if reply.done || reply.doing.stuck {
            let Some(goal) = self.talk.walk.as_ref().map(|w| w.goal.clone()) else { return };
            if let Some(t) = self.task() { t.line = Some(line.clone()); }
            self.end_walk();
            if let Some(b) = &mut self.bar { b.say(Some(Said { asked: goal.clone(), lines: vec![line], ..Said::default() })); }
            if reply.done { if let Some(i) = self.index_of(a.buddy) { let _ = self.crew.brains[i].act("happy"); } }
            self.keep_in_mind(a.buddy, format!("(I asked you to do this on my PC.) {goal}"), reply.text);
            return;
        }
        let made = if reply.doing.deeds.is_empty() && !reply.doing.ask { Err("You didn't use a tag, so nothing happened. Start with one, such as [click 7], or with [done]".to_string()) } else { self.acts(&reply.doing.deeds) };
        let now = self.now;
        let (acts, note) = match made {
            Ok(m) => m,
            Err(why) => return self.miss(&why),
        };
        let Some(w) = &mut self.talk.walk else { return };
        w.said.push(if note.is_empty() { reply.text.clone() } else { format!("You {note}. (\"{}\")", reply.text) });
        let Some(t) = &mut w.task else { return };
        t.line = Some(line);
        t.steps += 1;
        if reply.doing.ask {
            let all = acts.len();
            t.ask = Some((if note.is_empty() { reply.text } else { format!("{} (Next: they {})", reply.text, note.replace("clicked", "click").replace("opened", "open").replace("pressed", "press").replace("typed", "type").replace("dragged", "drag").replace("scrolled", "scroll").replace("waited", "wait")) }, acts, all));
            self.show_task(false);
            self.show_card(Some(Notice::Sure));
            return;
        }
        if t.steps >= MOST_STEPS || now - t.began > MOST_TIME {
            t.next = None;
            return self.pause_task("I've been at this for a while. Should I go on?".into(), false);
        }
        t.next = Some((acts, 0));
        self.show_task(false);
    }

    /// That didn't lead anywhere, so they look again and know why.
    fn miss(&mut self, why: &str) {
        let again = self.now + 0.3;
        let Some(w) = &mut self.talk.walk else { return };
        w.said.push(format!("(That didn't work: {}.)", why.trim_end_matches('.')));
        let Some(t) = &mut w.task else { return };
        t.misses += 1;
        if t.misses >= MOST_MISSES { let why = format!("I'm not getting any further: {}.", why.trim_end_matches('.')); return self.pause_task(why, false); }
        w.again = Some(again);
        self.show_task(true);
    }

    /// They wait until you press Go on.
    fn pause_task(&mut self, why: String, failed: bool) {
        let Some((id, coat)) = self.bar.as_ref().and_then(|b| Some((b.buddy, self.coat(self.index_of(b.buddy)?)))) else { return };
        let Some(w) = &mut self.talk.walk else { return };
        w.again = None;
        let Some(t) = &mut w.task else { return };
        t.job = None;
        t.next = None;
        t.paused = true;
        t.line = Some(Line { coat, text: why.clone(), trick: String::new(), failed });
        self.show_task(false);
        if let Some(i) = self.index_of(id) { let _ = self.crew.brains[i].act("idle"); self.crew.brains[i].answer(&why); }
    }

    /// Shows in the talk bar where they are with it.
    fn show_task(&mut self, more: bool) {
        let Some(w) = &self.talk.walk else { return };
        let Some(t) = &w.task else { return };
        let said = Said { asked: format!("Step {}: {}", t.steps.max(1), w.goal), looked: true, lines: t.line.iter().cloned().collect(), more, go: if t.paused { Go::Paused } else { Go::Busy } };
        if let Some(b) = &mut self.bar { b.say(Some(said)); }
    }

    /// Runs while they use your PC: stops when you say so, and does what comes next.
    fn task_step(&mut self) {
        if !self.tasking() { return; }
        if hands::escaped() { self.stop_walk(); return; }
        let w = self.wish();
        if !self.doer(true).is_some_and(|d| w.allows("hands", &d.source) && w.allows("screen", &d.source)) { self.stop_walk(); return; }      // switched off meanwhile
        if let Some((x, y)) = hands::in_the_way() { let r = (30.0 * self.ui) as i32; if let Some(b) = &mut self.bar { b.make_way((x - r, y - r, x + r, y + r)); } }
        let what = self.using();
        let (now, back) = (self.now, self.talk.before.0 as isize);
        let asking = self.talk.notice == Some(Notice::Sure);
        let Some(t) = self.task() else { return };
        for ((_, m), what) in t.glow.iter_mut().zip(what) { m.say(what); m.step(); }
        if t.ask.is_some() && !asking { self.show_card(Some(Notice::Sure)); return; }
        if t.job.is_none() && hands::calm() > CALM { if let Some((acts, sure)) = t.next.take() { t.job = Some(Job::new(acts, sure, back)); } }
        let Some(end) = t.job.as_ref().and_then(Job::poll) else { return };
        t.job = None;
        match end {
            End::Done => {
                t.misses = 0;
                if let Some(w) = &mut self.talk.walk { w.again = Some(now + AFTER_DOING); }
                self.show_task(true);
            }
            End::Interrupted if hands::escaped() => self.stop_walk(),
            End::Interrupted => self.pause_task("You took over, so I'm waiting.".into(), false),
            End::Refused(why, 0) => self.miss(&format!("{why}. So nothing of that step happened")),
            End::Refused(why, n) => self.miss(&format!("{why}. Only the first {n} of that step happened")),
            End::Yours(what) => self.pause_task(what, false),
            End::Ask { what, left } => { t.ask = Some((format!("They want to {what}. Is that okay?"), left, 1)); self.show_card(Some(Notice::Sure)); }
        }
    }

    /// Your yes to one thing.
    fn sure(&mut self) {
        self.show_card(None);
        let now = self.now;
        let Some(w) = &mut self.talk.walk else { return };
        let Some(t) = &mut w.task else { return };
        let Some((_, acts, sure)) = t.ask.take() else { return };
        if acts.is_empty() { w.said.push("(They said yes.)".into()); w.again = Some(now); } else { t.next = Some((acts, sure)); }
    }

    /// Looks at how it is now and asks for the next step.
    fn walk_on(&mut self) {
        if self.bar.as_ref().map_or(true, |b| b.waiting.is_some()) { return; }
        let Some(w) = &mut self.talk.walk else { return };
        w.again = None;
        let goal = w.goal.clone();
        if let Some(t) = &mut w.task {
            if t.job.is_some() || t.next.is_some() || t.ask.is_some() { return; }
            if std::mem::take(&mut t.paused) { t.misses = 0; t.steps = t.steps.min(1); t.began = self.now; }
            return match self.sight_all() {
                Ok(s) => {
                    self.attend();
                    self.show_task(true);
                    if let Some(b) = &mut self.bar { b.waiting = Some(Instant::now()); }
                    self.take(s, goal, true);
                }
                Err(why) => self.pause_task(why, false),
            };
        }
        let n = w.said.iter().filter(|s| !s.starts_with('(')).count() + 1;
        let asked = format!("Step {n}: {goal}");
        // Without a name it can be on any screen, so they look at all of them.
        match if who::which_screen(&goal).is_some() { self.sight(who::which_screen(&goal), false) } else { self.sight_all() } {
            Ok(s) => {
                self.attend();
                self.show_card(None);
                self.wait_for(Said { asked, looked: true, more: true, go: Go::Step, ..Said::default() });
                self.take(s, goal, true);
            }
            Err(why) => self.refuse(asked, why),
        }
    }

    /// Something you said in the middle of it.
    fn walk_talk(&mut self, text: &str) {
        let t = text.trim().trim_end_matches(['.', '!']).to_lowercase();
        if ["stop", "cancel", "quit", "never mind", "nevermind", "basta", "stop it", "ferma", "fermati"].contains(&t.as_str()) { self.stop_walk(); return; }
        if let Some(t) = self.task() { t.job = None; t.next = None; if t.ask.take().is_some() { self.show_card(None); } }
        if !["next", "next step", "done", "ok", "okay", "go on", "continue", "avanti", "fatto"].contains(&t.as_str()) {
            if let Some(w) = &mut self.talk.walk { w.said.push(format!("(They said: {})", text.trim())); }
        }
        self.walk_on();
    }

    fn end_walk(&mut self) {
        if let Some(Walk { goal, task: Some(t), .. }) = self.talk.walk.take() {
            self.talk.last.push((goal, t.line.as_ref().map_or("They stopped it.".into(), |l| l.text.clone()), self.now));
            if self.talk.last.len() > 3 { self.talk.last.remove(0); }
        }
        self.talk.aim = None;
        self.talk.seen = None;
    }

    /// The Stop button, or Esc.
    fn stop_walk(&mut self) {
        let task = self.talk.walk.as_ref().filter(|w| w.task.is_some()).map(|w| w.goal.clone());
        self.end_walk();
        self.stop_answer();
        if self.talk.notice == Some(Notice::Sure) { self.show_card(None); }
        if let Some(b) = &mut self.bar { b.say(None); }
        if let Some(goal) = task { self.refuse(goal, "Okay, I stopped.".into()); }
    }

    /// Marks the thing to click. The buddy comes over and stands next to it, never on top of it.
    fn point(&mut self, p: Point, id: u32) {
        let Some(seen) = &self.talk.seen else { return };
        let front = seen.front;
        let which = match p { Point::Spot(_) => None, Point::At(_, _, w) | Point::Box { screen: w, .. } => w };
        let screen = match p {
            Point::Spot(n) => n.checked_sub(1).and_then(|n| seen.spots.get(n)).and_then(|s| seen.shots.iter().find(|x| inside(&x.1, ((s.area.0 + s.area.2) / 2, (s.area.1 + s.area.3) / 2)))).map(|x| x.1),
            _ => self.shot_at(which),
        };
        let Some(screen) = screen.or(seen.shots.first().map(|s| s.1)) else { return };
        let (area, window, typing, round) = match p {
            Point::Spot(n) => { let Some(s) = n.checked_sub(1).and_then(|n| seen.spots.get(n)) else { return }; (s.area, s.window, s.is_box(), false) }
            Point::Box { sides, pixels, .. } => {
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
            Point::At(x, y, _) => {
                let r = (28.0 * self.ui) as i32;
                let at = |lo: i32, hi: i32, t: f32| (lo + ((hi - lo) as f32 * t) as i32).clamp(lo + r, (hi - r).max(lo + r));
                let (x, y) = (at(screen.left, screen.right, x), at(screen.top, screen.bottom, y));
                let window = win::window_at(x, y);
                ((x - r, y - r, x + r, y + r), if window != 0 && !win::is_ours(window) { window } else { front }, false, true)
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
            if clicked && !a.typing { if let Some(w) = self.talk.walk.as_mut().filter(|w| w.task.is_none()) { w.again = Some(self.now + AFTER_CLICK); } }
            if clicked || gone { self.talk.aim = None; }
        }
        let ready = (!down || self.tasking()) && self.bar.as_ref().is_some_and(|b| b.waiting.is_none());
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
            Some(d) if hand == Hand::Do && !(w.allows("hands", &d.source) && w.allows("screen", &d.source)) => notice = Some(Notice::MayDo),
            Some(d) if w.allows("screen", &d.source) => return Some(true),
            Some(_) => notice = Some(Notice::MayLook),
            None if w.online() && self.ai.known.account.is_none() => if !self.ai.connecting { return Some(false); },      // asking explains what's wrong
            None if self.ai.known.local.is_empty() && self.ai.looked.map_or(true, |t| t.elapsed() > LOOK_AGAIN) => self.ai.look(&w),
            None => notice = Some(self.missing_model()),
        }
        self.talk.resume = notice.is_none();
        self.talk.after = Some(match hand { Hand::Walk => Wanted::Walk(text.to_string()), Hand::Do => Wanted::Do(text.to_string()), _ => Wanted::Look(text.to_string()) });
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
        let looking = matches!(self.talk.after, Some(Wanted::Look(_) | Wanted::Walk(_) | Wanted::Do(_)));
        let what = match self.talk.after { Some(Wanted::Look(_) | Wanted::Walk(_) | Wanted::Do(_)) => "look at your screen", Some(Wanted::Listen) => "hear you", _ => "answer you" };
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
            Notice::MayDo => {
                let who = if doer.as_ref().is_some_and(|d| d.online) { format!("sent to {company}") } else { format!("read by {model} on your PC") };
                (format!("Let them click and type for you? They move your mouse and look at your screens after every step. The pictures are {who}.\n\nAI makes mistakes, so stay and watch. The edge of your screens glows while they're busy, and Esc stops them right away. You can switch this off again in Studio."), &["Allow it", "Not now"])
            }
            Notice::Sure => (self.talk.walk.as_ref().and_then(|w| w.task.as_ref()?.ask.as_ref()).map(|a| a.0.clone()).unwrap_or_default(), &["Go on", "Stop"]),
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
        if n == Notice::Sure { if button == 0 { self.sure(); } else { self.stop_walk(); } return; }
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
            Notice::MayDo => {
                if let Some(d) = self.doer(true) { for what in ["hands", "screen"] { self.settings.allow(what, &d.source, true); } }
                self.save_at = Some(Instant::now());
                self.show_card(None);
                self.go_on();
            }
            Notice::Sure => {}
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
        if self.talk.notice == Some(Notice::Sure) { self.stop_walk(); return; }
        if let (Some(Wanted::Ask(text) | Wanted::Look(text) | Wanted::Walk(text) | Wanted::Do(text)), Some(b)) = (self.talk.after.take(), &mut self.bar) { if b.text().is_empty() && text != WHAT_IS_THIS { b.set_text(&text); } }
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
            Some(Wanted::Do(text)) => self.start_task(text),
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
        self.task_step();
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
        if r.need == Some(Need::Hands) && !asked.is_empty() {
            self.crew.brains[i].answer(&r.text);
            if self.tasking() || self.bar.as_ref().is_some_and(|b| b.waiting.is_some()) { return; }
            self.open_bar_for(id, all, false);
            self.start_task(asked);
            return;
        }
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
        if !self.settings.ai { return no("They haven't switched this on."); }
        if !self.wish().allows("screen", code::SOURCE) {
            // One click is easier than looking for the switch in Studio.
            let busy = self.bar.as_ref().is_some_and(|b| b.waiting.is_some());
            if let Some((i, all)) = self.meant(&asked).filter(|_| !busy && self.wish().source == code::SOURCE && !asked.is_empty()) {
                let id = self.crew.brains[i].id;
                self.open_bar_for(id, all, false);
                self.talk.after = Some(Wanted::Look(asked));
                self.show_card(Some(Notice::MayLook));
                return no("They haven't allowed this yet. A card in the talk bar asks them right now. Say that they can press Allow there, and that you'll look then.");
            }
            return no("They haven't allowed this yet. Tell them to switch on \"May look at your screen\" in Studio, on the AI chat page.");
        }
        if self.tasking() { return no("You already got a picture of every screen. Call look with only the question number."); }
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
        let search = show.then(|| spots::find(&sight.fronts, &asked));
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
        let help = s.sight.help(&s.spots, true, None);
        msg += &help.note();
        self.talk.seen = Some(Seen { spots: s.spots, shots: s.sight.shots.clone(), front: s.sight.window.0 as isize, bars: s.sight.bars.clone() });
        self.talk.help = Some(help);
        code::show(back, Ok((&msg, &pictures)));
    }

    /// Asks the question once the picture is there, and the list of buttons if it needs one.
    fn shot_step(&mut self) {
        let Some(s) = &mut self.talk.shot else { return };
        let had = s.jpeg.is_some();
        let ready = s.ready();
        if !had && (s.jpeg.is_some() || ready == Some(false)) { self.hide_from_pictures(false); }
        if ready.is_none() { return; }
        let Some(s) = self.talk.shot.take() else { return };
        let Some(jpeg) = s.jpeg else {
            let buddy = self.bar.as_ref().map_or(0, |b| b.buddy);
            self.answered(Answer { buddy, asked: s.text, looked: true, result: Err("I couldn't take a picture of your screen.".into()), last: true, asleep: false });
            return;
        };
        let asked_where = who::wants_a_hand(&s.text) != Hand::No || self.talk.walk.is_some();
        let exact = self.wish().online();
        let steps = self.talk.walk.as_ref().map(|w| Steps { goal: w.goal.clone(), said: w.said.clone(), hands: w.task.is_some() });
        let help = asked_where.then(|| s.sight.help(&s.spots, exact, steps));
        self.talk.seen = help.is_some().then(|| Seen { spots: s.spots, shots: s.sight.shots.clone(), front: s.sight.window.0 as isize, bars: s.sight.bars.clone() });
        let shots = s.sight.pictures(jpeg);
        let front = if shots.len() > 1 { String::new() } else { s.sight.front };
        self.question(s.text, Some(Picture { shots, front, about: s.sight.about }), help);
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
            Mic::Off if self.tasking() => "Tell them something, or press Esc to stop".into(),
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
            let walk = self.talk.walk.take().map(|w| (w.goal, w.task.is_some()));
            self.talk.after = Some(match walk { Some((goal, true)) => Wanted::Do(goal), Some((goal, false)) => Wanted::Walk(goal), None if a.looked => Wanted::Look(a.asked), None => Wanted::Ask(a.asked) });
            let n = if shut { self.missing_code() } else { self.missing_model() };
            self.show_card(Some(n));
            return;
        }
        if self.tasking() { self.task_answer(a); return; }
        // They need to see your screen for this, or you want something done. Either way it needs your permission first.
        if let Some(need) = a.result.as_ref().ok().and_then(|r| r.need).filter(|n| *n == Need::Hands || !a.looked) {
            if let Some(b) = &mut self.bar { b.say(None); }
            self.stop_answer();
            match need { Need::Look => self.ask(a.asked, true), Need::Hands => self.start_task(a.asked) }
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
        self.keep_in_mind(a.buddy, if a.looked { format!("(I showed you a picture of my screen.) {}", a.asked) } else { a.asked }, reply.tagged());
        let Some(trick) = reply.trick else { return };
        // Told to everyone at once, they all do it. One drawing or firework is enough though.
        let together = all && a.last && matches!(trick, Trick::Act(_) | Trick::Come);
        let who: Vec<u32> = self.crew.brains.iter().filter(|b| b.id == a.buddy || (together && b.listening)).map(|b| b.id).collect();
        for id in who { self.do_trick(trick, id); }
    }

    fn keep_in_mind(&mut self, id: u32, asked: String, said: String) {
        let talk = self.talk.history.entry(id).or_default();
        talk.push(Message { mine: false, text: asked });
        talk.push(Message { mine: true, text: said });
        let extra = talk.len().saturating_sub(ai::REMEMBER);
        talk.drain(..extra);
        let brains = &self.crew.brains;
        self.talk.history.retain(|id, _| brains.iter().any(|b| b.id == *id));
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

