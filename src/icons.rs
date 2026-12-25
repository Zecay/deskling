//! The icons on the menu wheel. Most come from the icon font that's part of Windows, like the ones in Studio.
//! What that font doesn't have, such as a bomb, is drawn here with lines of the same thickness.
use std::f32::consts::{PI, TAU};

use crate::gpu::{pt, Color, Gpu};

pub const PLAY: &str = "\u{E7FC}";
pub const PENCIL: &str = "\u{E70F}";
pub const BOLT: &str = "\u{E945}";
pub const PEOPLE: &str = "\u{E716}";
pub const GEAR: &str = "\u{E713}";
pub const CHAT: &str = "\u{E8BD}";
pub const MUSIC: &str = "\u{E8D6}";
pub const FLIP: &str = "\u{E7AD}";
pub const HEART_FULL: &str = "\u{EB52}";
pub const HEART: &str = "\u{EB51}";
pub const MOON: &str = "\u{E708}";
pub const TARGET: &str = "\u{E81D}";
pub const STAR: &str = "\u{E734}";
pub const ERASER: &str = "\u{E75C}";
pub const SELECT: &str = "\u{E8B3}";
pub const FLAME: &str = "\u{ECAD}";
pub const POINTER: &str = "\u{E8B0}";
pub const ADD: &str = "\u{E8FA}";
pub const GROUP: &str = "\u{E902}";
pub const REMOVE: &str = "\u{E8F8}";
pub const TRASH: &str = "\u{E74D}";
pub const GROW: &str = "\u{E740}";
pub const SHRINK: &str = "\u{E73F}";
pub const TAG: &str = "\u{E8EC}";
pub const PALETTE: &str = "\u{E790}";
pub const SMILE: &str = "\u{E76E}";
pub const GLOBE: &str = "\u{E774}";
pub const LINES: &str = "\u{E700}";
pub const HIDE: &str = "\u{ED1A}";
pub const POWER: &str = "\u{E7E8}";
pub const BACK: &str = "\u{E72B}";
pub const CLOSE: &str = "\u{E711}";

pub const PARTY: &str = "party";
pub const DOODLE: &str = "doodle";
pub const LEDGE: &str = "ledge";
pub const BURST: &str = "burst";
pub const RAIN: &str = "rain";
pub const BOMB: &str = "bomb";
pub const FIREWORKS: &str = "fireworks";
pub const SNOW: &str = "snow";

/// One stroke of a drawn icon, on a grid from 0 to 20.
#[derive(Clone, Debug, PartialEq)]
enum Part { Line(Vec<(f32, f32)>), Loop(Vec<(f32, f32)>), Dot(f32, f32, f32) }

fn arc(x: f32, y: f32, r: f32, from: f32, to: f32) -> Vec<(f32, f32)> {
    (0..=16).map(|n| (from + (to - from) * n as f32 / 16.0).to_radians()).map(|a| (x + a.cos() * r, y + a.sin() * r)).collect()
}

fn line(x1: f32, y1: f32, x2: f32, y2: f32) -> Part { Part::Line(vec![(x1, y1), (x2, y2)]) }

/// A line from the middle outwards. The angle is in degrees and starts at the top.
fn ray(x: f32, y: f32, deg: f32, from: f32, to: f32) -> Part {
    let (s, c) = (deg.to_radians() - PI / 2.0).sin_cos();
    line(x + c * from, y + s * from, x + c * to, y + s * to)
}

fn parts(name: &str) -> Vec<Part> {
    use Part::*;
    match name {
        PARTY => vec![Loop(vec![(2.0, 18.0), (6.6, 7.2), (12.8, 13.4)]), line(4.3, 12.8, 7.2, 15.7), Line(arc(8.6, 1.6, 4.2, 20.0, 80.0)),
                      line(12.4, 8.0, 15.0, 5.2), Line(arc(18.4, 11.6, 4.0, 190.0, 260.0)), Dot(12.8, 2.2, 1.0), Dot(17.8, 3.2, 1.0), Dot(18.0, 13.6, 1.0)],
        DOODLE => {
            let wave = (0..=36).map(|n| n as f32 / 36.0).map(|t| (1.8 + t * 14.4 + (t * TAU * 2.5).sin() * 2.6, 10.2 - (t * TAU * 2.5).cos() * (6.6 - 2.6 * t))).collect();
            vec![Line(wave), Dot(18.2, 14.4, 1.0)]
        }
        LEDGE => vec![Loop(vec![(1.6, 14.0), (18.4, 14.0), (18.4, 17.0), (1.6, 17.0)]), Loop(vec![(6.2, 3.6), (13.8, 3.6), (13.8, 9.6), (6.2, 9.6)]),
                      line(8.0, 9.6, 8.0, 11.6), line(12.0, 9.6, 12.0, 11.6), Dot(8.6, 6.2, 0.75), Dot(11.4, 6.2, 0.75)],
        BURST => vec![Loop((0..16).map(|n| (n as f32 / 16.0 * TAU - PI / 2.0, if n % 2 == 1 { 4.6 } else if n % 4 == 0 { 9.0 } else { 7.4 })).map(|(a, r)| (10.0 + a.cos() * r, 10.0 + a.sin() * r)).collect())],
        RAIN => {
            let mut cloud = arc(5.4, 8.6, 3.2, 90.0, 262.0);
            cloud.extend(arc(9.6, 6.4, 4.4, 200.0, 345.0));
            cloud.extend(arc(14.8, 8.8, 3.0, 285.0, 450.0));
            vec![Loop(cloud), line(6.2, 14.4, 5.2, 17.6), line(10.4, 14.4, 9.4, 17.6), line(14.6, 14.4, 13.6, 17.6)]
        }
        BOMB => vec![Loop(arc(8.0, 12.2, 6.2, 0.0, 360.0)), line(12.2, 7.4, 13.8, 5.8), Line(arc(15.6, 7.0, 2.2, 215.0, 330.0)),
                     Line(arc(8.0, 12.2, 3.4, 185.0, 255.0)), line(18.4, 4.6, 19.2, 3.6), line(18.8, 7.0, 19.6, 7.4), line(16.4, 3.2, 16.3, 1.8)],
        FIREWORKS => {
            let mut p: Vec<Part> = (0..8).map(|n| ray(10.0, 10.0, n as f32 * 45.0, 3.2, if n % 2 == 0 { 6.6 } else { 5.6 })).collect();
            p.extend((0..8).map(|n| (n as f32 * 45.0f32).to_radians()).enumerate().map(|(n, a)| { let r = if n % 2 == 0 { 9.0 } else { 8.2 }; Dot(10.0 + a.sin() * r, 10.0 - a.cos() * r, 0.8) }));
            p
        }
        SNOW => (0..6).flat_map(|n| {
            let a = n as f32 * 60.0;
            let (s, c) = (a.to_radians() - PI / 2.0).sin_cos();
            let (x, y) = (10.0 + c * 5.4, 10.0 + s * 5.4);
            [ray(10.0, 10.0, a, 0.0, 8.8), ray(x, y, a - 50.0, 0.0, 2.8), ray(x, y, a + 50.0, 0.0, 2.8)]
        }).collect(),
        _ => Vec::new(),
    }
}

/// Draws an icon centred on a point. At size 1 it's 20 pixels.
pub fn draw(gpu: &Gpu, name: &str, x: f32, y: f32, k: f32, c: Color) -> windows::core::Result<()> {
    if name.chars().all(|c| ('\u{E000}'..='\u{F8FF}').contains(&c)) {
        gpu.text(name, &gpu.icon_font, x, y, c);
        return Ok(());
    }
    let at = |p: &(f32, f32)| pt(x + (p.0 - 10.0) * k, y + (p.1 - 10.0) * k);
    for part in parts(name) {
        match part {
            Part::Line(p) => gpu.stroke(&gpu.path(&p.iter().map(at).collect::<Vec<_>>(), false)?, 1.3 * k, c),
            Part::Loop(p) => gpu.stroke(&gpu.path(&p.iter().map(at).collect::<Vec<_>>(), true)?, 1.3 * k, c),
            Part::Dot(px, py, r) => { let p = at(&(px, py)); gpu.oval(p.x, p.y, r * k, r * k, c); }
        }
    }
    Ok(())
}

/// Whether this can be drawn at all.
#[cfg(test)]
pub fn known(name: &str) -> bool { !parts(name).is_empty() || (name.chars().count() == 1 && name.chars().all(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawn_icons_stay_on_their_grid() {
        for name in [PARTY, DOODLE, LEDGE, BURST, RAIN, BOMB, FIREWORKS, SNOW] {
            let all = parts(name);
            assert!(!all.is_empty(), "{name} is empty");
            for (x, y) in all.into_iter().flat_map(|p| match p { Part::Line(p) | Part::Loop(p) => p, Part::Dot(x, y, r) => vec![(x - r, y - r), (x + r, y + r)] }) {
                assert!((0.0..=20.0).contains(&x) && (0.0..=20.0).contains(&y), "{name} reaches {x} {y}");
            }
        }
    }
}
