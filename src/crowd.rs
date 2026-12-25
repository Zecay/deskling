//! How buddies get along: standing on heads, crashing, keeping apart, piling up and hanging out.
use std::collections::{HashMap, HashSet};

use crate::brain::*;

pub const MAX_BUDDIES: usize = 200;
/// Unleashed mode: far beyond what any PC can run, only here so a typo can't exhaust memory at once.
pub const UNLEASHED_BUDDIES: usize = 1_000_000;
const SEPARATE_RATE: f64 = 10.0;
const SEPARATE_SPEED: f64 = 30.0;
const JAM_CLIMB: f64 = 0.6;       // s squeezed in a crowd before he climbs on someone
const MAX_CLIMBS: usize = 2;     // per frame, so a big crowd pours upward instead of jumping at once
const CHATS: [(&str, &str); 9] = [
    ("hi!", "hey :)"),
    ("nice weather on this screen", "it's always 60fps here"),
    ("did you see that window move?", "spooky"),
    ("i'm the original", "we're all clones, buddy"),
    ("what are we building?", "something cool i hope"),
    ("race you!", "you're on!"),
    ("do you ever feel like a sprite?", "every frame"),
    ("i drew a fire earlier", "that explains the smell"),
    ("the user is typing again", "shhh, look busy"),
];

pub struct Frame<'a> {
    pub ground: Vec<Platform>,
    pub cursor: (f64, f64),
    pub rooms: &'a [Room],
    pub key_presses: u32,
    pub idle_s: f64,
    pub hour: u32,
}

pub struct Crew {
    pub brains: Vec<Brain>,
    pub world: World,
    rng: Rng,
    next_social: f64,
    bumped: HashMap<(u32, u32), f64>,
}

fn pair(v: &mut [Brain], i: usize, j: usize) -> (&mut Brain, &mut Brain) {
    if i < j {
        let (a, b) = v.split_at_mut(j);
        (&mut a[i], &mut b[0])
    } else {
        let (a, b) = v.split_at_mut(i);
        (&mut b[0], &mut a[j])
    }
}

impl Crew {
    pub fn new(seed: u64) -> Self {
        Crew { brains: Vec::new(), world: World::new(Vec::new()), rng: Rng::new(seed), next_social: 0.0, bumped: HashMap::new() }
    }

    /// Rebuild the shared world: ground, every standing buddy's head, and the crew sorted by x.
    fn prepare(&mut self, f: Frame) {
        let w = &mut self.world;
        w.ground_len = f.ground.len();
        w.platforms.clear();
        w.platforms.extend_from_slice(&f.ground);
        w.riders.clear();
        w.snaps.clear();
        w.order.clear();
        w.xs.clear();
        let mut biggest: f64 = 1.0;
        for (slot, b) in self.brains.iter().enumerate() {
            biggest = biggest.max(b.unit);
            if let Some(p) = b.plat { if p.kind == Kind::Buddy { w.riders.insert(p.key, b.id); } }
            if b.mode.standing() && w.tune.collide && !b.on_ceiling() {
                let half = 6.0 * b.unit;
                w.platforms.push(Platform { key: -(b.id as i64 + 1), x1: b.x - half, x2: b.x + half, y: b.head_y(), kind: Kind::Buddy });
            }
            w.snaps.push(b.snap());
            w.order.push((b.x, slot));
        }
        w.order.sort_by(|a, b| a.0.total_cmp(&b.0));
        w.xs.extend(w.order.iter().map(|o| o.0));
        w.pad = (2.0 * BODY_SPACE + 16.0) * biggest;
        w.by_key.clear();
        for p in &w.platforms { w.by_key.insert(p.key, *p); }
        w.cursor = f.cursor;
        w.rooms.clear();
        w.rooms.extend_from_slice(f.rooms);
        w.key_presses = f.key_presses;
        w.idle_s = f.idle_s;
        w.hour = f.hour;
    }

    pub fn step(&mut self, now: f64, dt: f64, f: Frame) {
        self.prepare(f);
        for i in 0..self.brains.len() {
            self.brains[i].update(now, dt, &self.world);
            self.world.snaps[i] = self.brains[i].snap();
            self.deliver(i);
        }
        self.crashes(now);
        if now >= self.next_social {
            self.next_social = now + self.rng.range(8.0, 20.0) / self.world.tune.playful.max(0.1);
            if self.world.tune.social { self.socialise(); }
        }
        self.keep_apart(dt);
        self.climb();
        for b in &mut self.brains { b.stay_inside(&self.world); }
    }

    fn deliver(&mut self, i: usize) {
        let notes = std::mem::take(&mut self.brains[i].notes);
        for note in notes {
            match note {
                Note::SayLater { to, text, delay } => {
                    if let Some(v) = self.brains.iter_mut().find(|b| b.id == to) { v.say_later(text, delay); }
                }
                Note::TagBack { to, from, rounds } => {
                    if let Some(v) = self.brains.iter_mut().find(|b| b.id == to) { v.start_tag(from, rounds); }
                }
            }
        }
    }

    fn crashes(&mut self, now: f64) {
        if !self.world.tune.collide { return; }
        for i in 0..self.brains.len() {
            let a = &self.brains[i];
            if a.mode != Mode::Fall || !a.can_crash || a.vx.hypot(a.vy) / a.unit < 150.0 { continue; }
            let x = a.x;
            let near: Vec<usize> = self.world.between(x, x).iter().map(|o| o.1).collect();
            for j in near {
                if j == i || j >= self.brains.len() { continue; }
                let (a, b) = pair(&mut self.brains, i, j);
                if b.mode == Mode::Held { continue; }
                let key = (a.id.min(b.id), a.id.max(b.id));
                if now - self.bumped.get(&key).copied().unwrap_or(-9.0) < 0.6 { continue; }
                let reach = 8.0 * a.unit.max(b.unit);
                let (ay, by) = (a.y - HEIGHT / 2.0 * a.unit, b.y - HEIGHT / 2.0 * b.unit);
                if (a.x - b.x).abs() < reach * 1.4 && (ay - by).abs() < reach {
                    self.bumped.insert(key, now);
                    b.knock(a.vx * 0.7, (a.vy * 0.5).min(0.0) - 120.0 * b.unit, "bonk");
                    a.vx *= -0.35;
                    a.events.push(Event::Stars);
                }
            }
        }
        if self.bumped.len() > 2000 { self.bumped.retain(|_, t| now - *t < 1.0); }
    }

    fn socialise(&mut self) {
        let mut free: Vec<usize> = (0..self.brains.len())
            .filter(|&i| matches!(self.brains[i].mode, Mode::Idle | Mode::Sit) && self.brains[i].chatty && !self.brains[i].listening).collect();
        free.sort_by(|&a, &b| self.brains[a].x.total_cmp(&self.brains[b].x));
        let mut pairs = Vec::new();
        'outer: for (n, &i) in free.iter().enumerate() {
            let a = &self.brains[i];
            for &j in &free[n + 1..] {
                let b = &self.brains[j];
                if b.x - a.x >= 220.0 * a.unit { break; }
                if (a.y - b.y).abs() < 30.0 * a.unit {
                    pairs.push((i, j));
                    if pairs.len() >= 50 { break 'outer; }
                }
            }
        }
        if pairs.is_empty() { return; }
        let (i, j) = self.rng.pick(&pairs);
        let roll = self.rng.f();
        let chat = self.rng.pick(&CHATS);
        let (a, b) = pair(&mut self.brains, i, j);
        a.facing = if b.x > a.x { 1 } else { -1 };
        b.facing = -a.facing;
        if roll < 0.35 {
            a.speak(chat.0, 2.6);
            b.say_later(chat.1, 1.6);
            let _ = a.act("wave");
        } else if roll < 0.55 {
            a.speak("dance off!", 2.6);
            b.say_later("oh it's ON", 0.8);
            let _ = a.act("dance");
            let _ = b.act("dance");
        } else if roll < 0.75 {
            a.speak("high five!", 2.6);
            let _ = a.act("jump");
            let _ = b.act("jump");
            a.events.push(Event::Glyph("✦"));
        } else {
            a.speak("tag! you're it!", 2.6);
            b.say_later("hey!!", 0.5);
            b.start_tag(a.id, 3);
        }
    }

    /// Bodies don't stay inside each other: any that touch slide apart over a few frames.
    fn keep_apart(&mut self, dt: f64) {
        if !self.world.tune.collide {
            for b in &mut self.brains { b.jam = 0.0; }
            return;
        }
        let n = self.brains.len();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| self.brains[a].x.total_cmp(&self.brains[b].x));
        let reach = 2.0 * BODY_SPACE * self.brains.iter().map(|b| b.unit).fold(1.0, f64::max);
        let mut squeezed = vec![false; n];
        for s in 0..n {
            let i = order[s];
            for &j in &order[s + 1..] {
                if self.brains[j].x - self.brains[i].x >= reach { break; }
                if !self.brains[i].collides(&self.brains[j]) { continue; }
                let world = &self.world;
                let (a, b) = pair(&mut self.brains, i, j);
                let gap = a.keep_out(b.unit) - (b.x - a.x).abs();
                let step = gap.min((gap * SEPARATE_RATE + SEPARATE_SPEED * a.unit.min(b.unit)) * dt);
                if gap > 0.2 * a.keep_out(b.unit) {
                    squeezed[i] = true;
                    squeezed[j] = true;
                }
                if step <= 0.0 { continue; }
                let side = if b.x >= a.x { 1.0 } else { -1.0 };
                let mut rest = step - a.nudge(-side * step / 2.0, world) - b.nudge(side * step / 2.0, world);
                if rest > 1e-9 {
                    rest -= a.nudge(-side * rest, world);
                    b.nudge(side * rest, world);
                }
            }
        }
        for (b, s) in self.brains.iter_mut().zip(squeezed) {
            b.jam = if s { b.jam + dt } else { (b.jam - dt * 2.0).max(0.0) };
        }
    }

    /// A crowd too big for the floor piles up: anyone squeezed for a while hops onto the nearest free head.
    fn climb(&mut self) {
        let mut claimed: HashSet<i64> = self.brains.iter().filter_map(|b| b.hop.map(|h| h.target.key)).collect();
        let mut climbs = 0;
        for i in 0..self.brains.len() {
            if climbs >= MAX_CLIMBS { break; }
            let b = &self.brains[i];
            if b.jam < JAM_CLIMB || b.listening || b.on_ceiling() || !matches!(b.mode, Mode::Idle | Mode::Walk | Mode::Sit) { continue; }
            let head = -(b.id as i64 + 1);
            if self.world.riders.contains_key(&head) || claimed.contains(&head) { continue; }  // someone is on him or landing on him
            let mut best: Option<Platform> = None;
            for p in &self.world.platforms[self.world.ground_len..] {
                if claimed.contains(&p.key) || !b.may_land(p, &self.world) || p.y >= b.y { continue; }
                let score = |q: &Platform| ((q.x1 + q.x2) / 2.0 - b.x).abs() + (b.y - q.y) * 2.0;
                if best.map_or(true, |q| score(p) < score(&q)) { best = Some(*p); }
            }
            // Nobody higher yet: step up onto the closest neighbour on his own level.
            if best.is_none() {
                for p in &self.world.platforms[self.world.ground_len..] {
                    if claimed.contains(&p.key) || !b.may_land(p, &self.world) { continue; }
                    let d = |q: &Platform| ((q.x1 + q.x2) / 2.0 - b.x).abs();
                    if best.map_or(true, |q| d(p) < d(&q)) { best = Some(*p); }
                }
            }
            let Some(p) = best else { continue };
            claimed.insert(p.key);
            let unit = b.unit;
            let b = &mut self.brains[i];
            b.jam = 0.0;
            b.goal = None;
            b.start_hop((p.x1 + p.x2) / 2.0, p.y, 22.0 * unit, 0.5, p, 0.0);
            climbs += 1;
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const DT: f64 = 1.0 / 30.0;
    const FLOOR: Platform = Platform { key: 0, x1: 0.0, x2: 1920.0, y: 1040.0, kind: Kind::Floor };

    pub struct Town { pub crew: Crew, pub t: f64, pub ground: Vec<Platform>, pub rooms: Vec<Room> }
    impl Town {
        pub fn new(xs: &[f64]) -> Self {
            let mut crew = Crew::new(1);
            crew.next_social = 1e9;
            let t = 100.0;
            for (i, &x) in xs.iter().enumerate() {
                let mut b = Brain::new(4.0, i as u64 + 1, i as u32, "orange", 1.0);
                b.x = x;
                b.y = 1040.0;
                b.started = true;
                b.now = t;
                b.last_input = t;
                b.last_cmd = t;
                b.plat = Some(FLOOR);
                b.mode = Mode::Idle;
                b.timer = 50.0;
                b.next_chat = 1e9;
                crew.brains.push(b);
            }
            Town { crew, t, ground: vec![FLOOR], rooms: vec![(0.0, 0.0, 1920.0, 1080.0)] }
        }
        pub fn run(&mut self, seconds: f64) {
            for _ in 0..(seconds / DT).round() as usize {
                self.t += DT;
                let f = Frame { ground: self.ground.clone(), cursor: (0.0, 0.0), rooms: &self.rooms, key_presses: 0,
                                idle_s: 0.0, hour: 12 };
                self.crew.step(self.t, DT, f);
                for b in &mut self.crew.brains { b.events.clear(); }
            }
        }
    }

    fn fall_from(b: &mut Brain, x: f64, y: f64) {
        b.x = x;
        b.y = y;
        b.drop_off();
    }

    #[test]
    fn a_huge_crowd_never_spills_onto_a_closed_monitor() {
        // The monitor in the middle is closed.
        let mut t = Town::new(&(0..600).map(|i| if i % 2 == 0 { 40.0 + i as f64 * 3.0 } else { 3880.0 + i as f64 * 3.0 }).collect::<Vec<_>>());
        t.rooms = vec![(0.0, 0.0, 1920.0, 1080.0), (3840.0, 0.0, 5760.0, 1080.0)];
        t.ground = vec![FLOOR, Platform { key: 1, x1: 3840.0, x2: 5760.0, ..FLOOR }];
        for (i, b) in t.crew.brains.iter_mut().enumerate() {
            if i % 2 == 1 { b.plat = Some(t.ground[1]); }
            if i % 5 == 0 { b.knock(if i % 2 == 0 { 9000.0 } else { -9000.0 }, -2500.0, ""); }     // straight at the closed one
        }
        for _ in 0..40 {
            t.run(0.5);
            for b in &t.crew.brains {
                let half = crate::brain::HALF_W * b.unit;
                assert!(t.rooms.iter().any(|r| b.x - half >= r.0 - 0.01 && b.x + half <= r.2 + 0.01), "buddy {} is at {} ({:?})", b.id, b.x, b.mode);
            }
        }
    }

    #[test]
    fn dropped_buddy_lands_on_a_head_and_rides_along() {
        let mut t = Town::new(&[800.0, 300.0]);
        fall_from(&mut t.crew.brains[1], 800.0, 700.0);
        t.run(1.5);
        assert_eq!(t.crew.brains[1].plat.unwrap().kind, Kind::Buddy);
        t.crew.brains[0].goal = None;
        let w = World::new(vec![FLOOR]);
        t.crew.brains[0].command("walk", &serde_json::json!({"to": 900}), &w).unwrap();
        t.run(2.0);
        assert!(t.crew.brains[1].x > 830.0);
    }

    #[test]
    fn taken_head_sends_the_next_one_to_the_top() {
        let mut t = Town::new(&[800.0, 300.0, 200.0]);
        fall_from(&mut t.crew.brains[1], 800.0, 700.0);
        t.run(1.5);
        fall_from(&mut t.crew.brains[2], 800.0, 500.0);
        t.run(1.5);
        assert_eq!(t.crew.brains[1].plat.unwrap().key, -1);
        assert_eq!(t.crew.brains[2].plat.unwrap().key, -2);
    }

    #[test]
    fn thrown_buddy_knocks_another_over() {
        let mut t = Town::new(&[1000.0, 400.0]);
        let b = &mut t.crew.brains[1];
        b.x = 900.0;
        b.y = 1035.0;
        b.knock(1200.0, -40.0, "bonk");
        b.can_crash = true;
        t.run(0.3);
        assert_eq!(t.crew.brains[0].mode, Mode::Fall);
        assert!(t.crew.brains[0].vx > 0.0);
    }

    #[test]
    fn tag_passes_back_and_forth() {
        let mut t = Town::new(&[600.0, 700.0]);
        t.crew.brains[1].start_tag(0, 2);
        for _ in 0..300 {
            t.run(DT);
            if t.crew.brains[0].chase_who == Some(1) { return; }
        }
        panic!("after being caught, a should chase b");
    }

    #[test]
    fn overlapping_buddies_slide_apart() {
        let mut t = Town::new(&[600.0, 610.0]);
        t.run(DT);
        let gap = (t.crew.brains[1].x - t.crew.brains[0].x).abs();
        assert!(gap > 10.0 && gap < 72.0);
        t.run(1.0);
        assert!((t.crew.brains[1].x - t.crew.brains[0].x).abs() >= 71.5);
    }

    #[test]
    fn held_buddy_stays_put_and_the_other_makes_room() {
        let mut t = Town::new(&[800.0, 300.0]);
        t.crew.brains[1].grab(300.0, 1040.0);
        t.crew.brains[1].x = 810.0;
        t.run(1.0);
        assert_eq!(t.crew.brains[1].x, 810.0);
        assert!((t.crew.brains[0].x - 810.0).abs() >= 71.5);
    }

    #[test]
    fn two_hundred_popping_out_of_one_buddy_all_settle() {
        let mut t = Town::new(&[960.0]);
        for i in 1..200u32 {
            let mut b = Brain::new(4.0, i as u64 * 7 + 3, i, "blue", 1.0);
            b.started = true;
            b.now = t.t;
            b.last_input = t.t;
            b.last_cmd = t.t;
            b.next_chat = 1e9;
            b.pop_out(960.0, 1020.0);
            t.crew.brains.push(b);
        }
        t.run(25.0);
        let flying = t.crew.brains.iter().filter(|b| b.plat.is_none()).count();
        assert!(flying <= 10, "{flying} still in the air");
    }

    #[test]
    fn a_crowd_too_big_for_the_floor_piles_up() {
        let xs: Vec<f64> = (0..60).map(|i| 300.0 + i as f64 * 20.0).collect();
        let mut t = Town::new(&xs);
        t.run(10.0);
        let riders = t.crew.brains.iter().filter(|b| b.plat.is_some_and(|p| p.kind == Kind::Buddy)).count();
        assert!(riders >= 30, "only {riders} climbed");
        let mut floor: Vec<f64> = t.crew.brains.iter().filter(|b| b.plat.is_some_and(|p| p.kind == Kind::Floor)).map(|b| b.x).collect();
        floor.sort_by(f64::total_cmp);
        assert!(floor.windows(2).all(|w| w[1] - w[0] >= 60.0), "the floor row should not overlap");
    }

    fn speech(mode: u8, phrases: &[&str]) -> std::sync::Arc<Speech> {
        std::sync::Arc::new(Speech { mode, phrases: phrases.iter().map(|p| p.to_string()).collect(), ..Speech::default() })
    }

    #[test]
    fn a_forced_nap_survives_the_click_and_a_poke_ends_it() {
        let mut t = Town::new(&[600.0]);      // the test world reports input just now, like the menu click
        let w = World::new(vec![FLOOR]);
        t.crew.brains[0].command("act", &serde_json::json!({"action": "sleep"}), &w).unwrap();
        t.run(5.0);
        assert_eq!(t.crew.brains[0].mode, Mode::Sleep);
        assert_eq!(crate::sprites::pose(Mode::Sleep, "", 1.0, false), crate::sprites::pose(t.crew.brains[0].mode, "", 2.0, false));
        t.crew.brains[0].poke();
        t.run(DT);
        assert_ne!(t.crew.brains[0].mode, Mode::Sleep);
    }

    #[test]
    fn a_natural_nap_still_wakes_on_input() {
        let mut t = Town::new(&[600.0]);
        t.crew.brains[0].mode = Mode::Sleep;
        t.run(DT);
        assert_ne!(t.crew.brains[0].mode, Mode::Sleep);
    }

    #[test]
    fn very_sleepy_buddies_nap_during_use_and_wake_up_again() {
        let mut t = Town::new(&[600.0]);       // the test world reports constant mouse input
        t.crew.world.tune.sleepy = 12.0;
        t.crew.brains[0].timer = 0.1;
        let (mut napped, mut woke) = (false, false);
        for _ in 0..3000 {
            t.run(DT * 2.0);
            let asleep = t.crew.brains[0].mode == Mode::Sleep;
            if asleep { napped = true; }
            if napped && !asleep { woke = true; break; }
        }
        assert!(napped && woke);
    }

    #[test]
    fn normal_sleepiness_never_naps_while_in_use() {
        let mut t = Town::new(&[600.0]);
        t.crew.brains[0].timer = 0.1;
        for _ in 0..1800 {
            t.run(DT);
            assert_ne!(t.crew.brains[0].mode, Mode::Sleep);
        }
    }

    #[test]
    fn negative_friction_speeds_a_slide_up_and_it_still_ends() {
        let mut t = Town::new(&[300.0]);
        t.crew.world.tune.friction = -0.5;
        let b = &mut t.crew.brains[0];
        b.mode = Mode::Slide;
        b.vx = 200.0;
        t.run(0.2);
        assert!(t.crew.brains[0].vx.abs() > 200.0);
        t.run(12.0);
        assert_ne!(t.crew.brains[0].mode, Mode::Slide);
    }

    /// Throws one buddy with these physics and lets 20 seconds pass.
    fn thrown_with(set: impl Fn(&mut Tune)) -> Town {
        let mut t = Town::new(&[600.0]);
        t.crew.world.tune.energy = 0.25;
        set(&mut t.crew.world.tune);
        t.crew.brains[0].pop_out(600.0, 500.0);
        t.run(20.0);
        t
    }

    #[test]
    fn extreme_gravity_lets_them_settle() {
        for g in [12.0, 50.0, 500.0, 1e9] {
            let t = thrown_with(|n| n.gravity = g);
            assert_ne!(t.crew.brains[0].mode, Mode::Fall, "gravity {g}");
            let t = thrown_with(|n| n.gravity = -g);
            assert!(t.crew.brains[0].on_ceiling(), "gravity -{g}");
        }
    }

    #[test]
    fn no_typed_number_can_lose_a_buddy() {
        let extremes: [fn(&mut Tune, f64); 6] = [|n, v| n.friction = -v, |n, v| n.friction = v, |n, v| n.speed = v, |n, v| n.bounce = v,
            |n, v| { n.max_speed = v; n.friction = -v; n.gravity = v; }, |n, v| { n.max_speed = v; n.friction = -v; n.gravity = -v; }];
        for v in [1e9, 1e5, 50.0] {
            for sets in extremes {
                let mut t = thrown_with(|n| sets(n, v));
                let b = &t.crew.brains[0];
                assert!((0.0..=1920.0).contains(&b.x) && (0.0..=1080.0).contains(&b.y), "at {} {} with {v}", b.x, b.y);
                t.crew.world.tune = Tune::default();
                t.run(20.0);
                assert_eq!(t.crew.brains[0].y, 1040.0, "Reset brings him back to the floor");
            }
        }
    }

    #[test]
    fn a_broken_position_repairs_itself() {
        let mut t = Town::new(&[600.0]);
        t.crew.brains[0].x = f64::NAN;
        t.crew.brains[0].vy = f64::INFINITY;
        t.run(10.0);
        assert_eq!(t.crew.brains[0].y, 1040.0);
    }

    #[test]
    fn with_collision_off_they_pass_through_and_ignore_heads() {
        let mut t = Town::new(&[600.0, 610.0]);
        t.crew.world.tune.collide = false;
        t.run(1.0);
        assert_eq!((t.crew.brains[1].x - t.crew.brains[0].x).abs(), 10.0);
        fall_from(&mut t.crew.brains[1], 600.0, 700.0);
        t.run(2.0);
        assert_eq!(t.crew.brains[1].plat.unwrap().kind, Kind::Floor);
    }

    #[test]
    fn only_my_lines_replaces_every_built_in_remark() {
        let mut t = Town::new(&[600.0]);
        t.crew.world.speech = speech(SPEECH_ONLY_MINE, &["Nice coding"]);
        t.run(DT);
        t.crew.brains[0].quip("poke", 1.0);
        assert_eq!(t.crew.brains[0].bubble_text, "Nice coding");
    }

    #[test]
    fn an_action_line_is_always_said() {
        let mut t = Town::new(&[600.0]);
        let mut s = Speech::default();
        s.lines[0] = "zzzz".into();
        t.crew.world.speech = std::sync::Arc::new(s);
        t.run(DT);
        let w = World::new(vec![FLOOR]);
        t.crew.brains[0].command("act", &serde_json::json!({"action": "sleep"}), &w).unwrap();
        assert_eq!(t.crew.brains[0].bubble_text, "zzzz");
    }

    #[test]
    fn a_closed_monitor_in_the_middle_stops_them_from_both_sides() {
        let (left, right) = ((0.0, 0.0, 1920.0, 1080.0), (3840.0, 0.0, 5760.0, 1080.0));
        let mut t = Town::new(&[1700.0, 4000.0]);
        t.rooms = vec![left, right];
        t.ground = vec![FLOOR, Platform { key: 1, x1: 3840.0, x2: 5760.0, ..FLOOR }];
        t.crew.brains[1].plat = Some(t.ground[1]);
        let w = World { rooms: t.rooms.clone(), ..World::new(t.ground.clone()) };
        let inside = |t: &Town| t.crew.brains[0].x < 1920.0 && t.crew.brains[1].x > 3840.0;
        for (i, vx) in [(0, 9e6), (1, -9e6)] {      // thrown hard enough to cross the gap in a single step
            t.crew.brains[i].tune.max_speed = 1e9;
            t.crew.brains[i].launch(vx, -600.0, 0.0, true);
        }
        for _ in 0..240 { t.run(DT); assert!(inside(&t), "{} {}", t.crew.brains[0].x, t.crew.brains[1].x); }
        t.crew.brains[0].command("walk", &serde_json::json!({"to": 5000}), &w).unwrap();
        for _ in 0..240 { t.run(DT); assert!(inside(&t)); }
        t.crew.brains[0].command("leap", &serde_json::json!({"x": 2900, "y": 900}), &w).unwrap();
        t.run(4.0);
        assert!(w.rooms.iter().any(|r| room_gap(r, t.crew.brains[0].x, 1000.0) == 0.0), "asked to go to the closed one, he picks the nearest open one");
        t.crew.brains[0].drop_in(&[right]);
        t.run(4.0);
        let b = &t.crew.brains[0];
        assert!(b.x > 3840.0 && b.y > 1000.0, "moved over and came down, on the floor or on a head: {} {}", b.x, b.y);
    }

    #[test]
    fn negative_gravity_lifts_them_to_the_top_and_they_come_back() {
        let mut t = Town::new(&[600.0]);
        t.crew.world.tune.gravity = -1.0;
        t.run(6.0);
        let b = &t.crew.brains[0];
        assert_eq!(b.y, 10.0 * b.unit, "standing on the top of the screen");
        assert!(b.on_ceiling());
        let w = World::new(vec![FLOOR]);
        let start = t.crew.brains[0].x;       // he may already have wandered
        let goal = if start < 900.0 { start + 300.0 } else { start - 300.0 };
        t.crew.brains[0].command("walk", &serde_json::json!({"to": goal}), &w).unwrap();
        t.run(1.0);
        assert!(t.crew.brains[0].on_ceiling(), "still upside down while walking");
        assert!((t.crew.brains[0].x - goal).abs() < 300.0, "walked toward the goal");
        t.crew.brains[0].command("act", &serde_json::json!({"action": "jump"}), &w).unwrap();
        t.run(1.0);
        assert!(t.crew.brains[0].on_ceiling(), "a jump comes back to the ceiling");
        t.crew.world.tune.gravity = 1.0;
        t.run(6.0);
        assert_eq!(t.crew.brains[0].y, 1040.0);
        assert_eq!(t.crew.brains[0].angle, 0.0);
    }

    #[test]
    fn negative_friction_speeds_up_in_the_air_but_not_past_max_speed() {
        let mut t = Town::new(&[300.0]);
        t.crew.world.tune.friction = -1.0;
        t.crew.world.tune.max_speed = 100.0;
        t.crew.world.tune.gravity = 0.2;
        let b = &mut t.crew.brains[0];
        b.y = 200.0;
        b.knock(120.0, -40.0, "bonk");
        let before = b.vx.abs();
        t.run(0.1);
        let b = &t.crew.brains[0];
        assert!(b.vx.abs() > before);
        assert!(b.vx.hypot(b.vy) <= 100.0 * b.unit + 1e-6);
    }

    #[test]
    fn dropped_below_the_taskbar_line_lands_on_the_floor() {
        let mut t = Town::new(&[600.0]);
        fall_from(&mut t.crew.brains[0], 600.0, 1070.0);
        t.run(1.0);
        assert_eq!(t.crew.brains[0].y, 1040.0);
        assert!(t.crew.brains[0].plat.is_some());
    }
}
