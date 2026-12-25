//! Listening through the microphone. It's only open while the microphone button is on, and nothing is ever saved.
//!
//! A small detector waits for speech and hands over each phrase when you pause, so nobody has to press anything twice.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use windows::core::{w, PCWSTR, PSTR};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Registry::*;

pub const RATE: u32 = 16_000;
const FRAME: usize = 480;              // 30 ms
const BUFFERS: usize = 6;
const BEFORE: usize = 14 * FRAME;      // kept from just before you start, so the first sound isn't cut off
const PAUSE: usize = 30;               // this many quiet frames in a row end a phrase
const SHORTEST: usize = 7;             // loud frames in a phrase. Clicks and coughs have fewer
const VOICED: usize = 4;               // of those, frames that sound like a voice. Typing, taps and rustling have none
const LONGEST: usize = 900;            // frames: models listen to about 30 s at once

/// Finds the parts with speech in them. It learns how loud the room is, so a fan doesn't count.
pub struct Detector { floor: f32, before: VecDeque<i16>, phrase: Vec<i16>, recent: u8, loud: usize, quiet: usize, pub talking: bool }

fn loudness(frame: &[i16]) -> f32 {
    let mean = frame.iter().map(|s| *s as f32).sum::<f32>() / frame.len().max(1) as f32;
    (frame.iter().map(|s| (*s as f32 - mean).powi(2)).sum::<f32>() / frame.len().max(1) as f32).sqrt() / 32768.0
}

/// How much this sounds like a voice: 1 repeats perfectly at the pitch of one, near 0 is only noise.
fn pitch(frame: &[i16]) -> f32 {
    let (mut last, mut out) = (0.0, 0.0);
    // Half the samples are plenty. Rumble below any voice is taken out, because it would look like a very steady one.
    let x: Vec<f32> = frame.chunks_exact(2).map(|p| {
        let v = (p[0] as f32 + p[1] as f32) / 2.0;
        out = v - last + 0.92 * out;
        last = v;
        out
    }).collect();
    let rate = RATE as usize / 2;
    (rate / 400..=rate / 75).filter(|lag| lag * 2 < x.len()).map(|lag| {
        let (a, b) = (&x[..x.len() - lag], &x[lag..]);
        let (mut ab, mut aa, mut bb) = (0.0, 1.0, 1.0);
        for (p, q) in a.iter().zip(b) { ab += p * q; aa += p * p; bb += q * q; }
        ab / f32::sqrt(aa * bb)
    }).fold(0.0, f32::max)
}

impl Detector {
    pub fn new() -> Self { Detector { floor: 0.004, before: VecDeque::new(), phrase: Vec::new(), recent: 0, loud: 0, quiet: 0, talking: false } }

    /// Takes the next bit of sound. Gives back a whole phrase once you've paused after it.
    pub fn feed(&mut self, frame: &[i16]) -> Option<Vec<i16>> {
        let level = loudness(frame);
        // Drops to a quieter room at once, and rises slowly so your own voice doesn't count as the room.
        self.floor = if level < self.floor { self.floor * 0.8 + level * 0.2 } else { self.floor + (level - self.floor) * if self.talking { 0.0005 } else { 0.01 } }.clamp(0.0004, 0.05);
        let loud = level > self.floor * if self.talking { 2.0 } else { 3.0 } + 0.0025;
        if !self.talking {
            self.before.extend(frame);
            let extra = self.before.len().saturating_sub(BEFORE);
            self.before.drain(..extra);
            self.recent = self.recent << 1 | loud as u8;
            if (self.recent & 0b1_1111).count_ones() < 3 { return None; }
            self.talking = true;
            self.phrase = self.before.drain(..).collect();
            (self.loud, self.quiet) = (self.recent.count_ones() as usize, 0);
            return None;
        }
        self.phrase.extend_from_slice(frame);
        if loud { self.loud += 1; self.quiet = 0; } else { self.quiet += 1; }
        if self.quiet >= PAUSE || self.phrase.len() >= LONGEST * FRAME {
            let over = self.floor * 2.0 + 0.0025;
            return self.finish().filter(|p| p.chunks_exact(FRAME).filter(|f| loudness(f) > over && pitch(f) > 0.55).nth(VOICED - 1).is_some());
        }
        None
    }

    /// Ends the phrase now, without waiting for a pause.
    pub fn finish(&mut self) -> Option<Vec<i16>> {
        let phrase = std::mem::take(&mut self.phrase);
        let real = self.talking && self.loud >= SHORTEST;
        self.reset();
        real.then_some(phrase)
    }

    pub fn reset(&mut self) {
        self.before.clear();
        self.phrase.clear();
        (self.recent, self.loud, self.quiet, self.talking) = (0, 0, 0, false);
    }
}

/// A sound file in memory, for the model. Quiet speech is made louder.
pub fn wav(samples: &[i16]) -> Vec<u8> {
    let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0).max(1) as f32;
    let gain = (0.7 * 32767.0 / peak).clamp(1.0, 10.0);
    let size = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    for part in [16u32.to_le_bytes(), [1, 0, 1, 0], RATE.to_le_bytes(), (RATE * 2).to_le_bytes(), [2, 0, 16, 0]] { out.extend_from_slice(&part); }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    for s in samples { out.extend_from_slice(&((*s as f32 * gain).clamp(-32768.0, 32767.0) as i16).to_le_bytes()); }
    out
}

/// Has the user switched the microphone off for apps in Windows' privacy settings?
pub fn blocked() -> bool {
    let denied = |key: PCWSTR| {
        let (mut text, mut size) = ([0u16; 16], 32u32);
        unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("Value"), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) }.is_ok() && String::from_utf16_lossy(&text).starts_with("Deny")
    };
    denied(w!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone"))
        || denied(w!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone\\NonPackaged"))
}

pub enum Heard { Phrase(Vec<i16>), NoMicrophone }

#[derive(Default)]
struct Shared { level: AtomicU32, talking: AtomicBool, mute: AtomicBool, finish: AtomicBool, off: AtomicBool }

/// The open microphone. Dropping it closes the microphone.
pub struct Ear { shared: Arc<Shared>, heard: Receiver<Heard> }

impl Ear {
    pub fn open() -> Self {
        let (tell, heard) = channel();
        let shared = Arc::new(Shared::default());
        let mine = shared.clone();
        std::thread::spawn(move || if unsafe { record(&mine, &tell) }.is_none() { let _ = tell.send(Heard::NoMicrophone); });
        Ear { shared, heard }
    }

    pub fn poll(&self) -> Option<Heard> { self.heard.try_recv().ok() }
    /// How loud it is right now, from 0 to 1.
    pub fn level(&self) -> f32 { f32::from_bits(self.shared.level.load(Ordering::Relaxed)) }
    pub fn talking(&self) -> bool { self.shared.talking.load(Ordering::Relaxed) }
    /// Ignores everything for now, for example while a buddy is speaking himself.
    pub fn mute(&self, on: bool) { self.shared.mute.store(on, Ordering::Relaxed); }
    /// Hands over what was said so far, without waiting for a pause.
    pub fn finish(&self) { self.shared.finish.store(true, Ordering::Relaxed); }
}

impl Drop for Ear {
    fn drop(&mut self) { self.shared.off.store(true, Ordering::Relaxed); }
}

/// Runs until the microphone is switched off. None means there isn't one, or it went away.
unsafe fn record(s: &Shared, tell: &Sender<Heard>) -> Option<()> {
    let format = WAVEFORMATEX { wFormatTag: 1, nChannels: 1, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 2, nBlockAlign: 2, wBitsPerSample: 16, cbSize: 0 };
    let head = std::mem::size_of::<WAVEHDR>() as u32;
    let mut mic = HWAVEIN::default();
    if waveInOpen(Some(&mut mic), WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) != 0 { return None; }
    let mut data = vec![[0i16; FRAME]; BUFFERS];
    let mut heads: Box<[WAVEHDR; BUFFERS]> = Box::new(std::mem::zeroed());
    for (h, d) in heads.iter_mut().zip(data.iter_mut()) {
        h.lpData = PSTR(d.as_mut_ptr().cast());
        h.dwBufferLength = (FRAME * 2) as u32;
        waveInPrepareHeader(mic, h, head);
        waveInAddBuffer(mic, h, head);
    }
    let mut ok = waveInStart(mic) == 0;
    let mut detector = Detector::new();
    let (mut next, mut waited) = (0, 0);
    while ok && !s.off.load(Ordering::Relaxed) {
        if s.finish.swap(false, Ordering::Relaxed) { if let Some(p) = detector.finish() { let _ = tell.send(Heard::Phrase(p)); } }
        let flags = std::ptr::read_volatile(std::ptr::addr_of!(heads[next].dwFlags));
        if flags & 1 == 0 {           // 1 is WHDR_DONE
            waited += 1;
            ok = waited < 200;        // two seconds of nothing: it was unplugged
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        waited = 0;
        let frame = std::ptr::read_volatile(std::ptr::addr_of!(data[next]));
        waveInAddBuffer(mic, &mut heads[next], head);
        next = (next + 1) % BUFFERS;
        let level = if s.mute.load(Ordering::Relaxed) {
            detector.reset();
            0.0
        } else {
            if let Some(p) = detector.feed(&frame) { let _ = tell.send(Heard::Phrase(p)); }
            (loudness(&frame) * 5.0).sqrt().min(1.0)
        };
        s.level.store(level.to_bits(), Ordering::Relaxed);
        s.talking.store(detector.talking, Ordering::Relaxed);
    }
    waveInReset(mic);
    for h in heads.iter_mut() { waveInUnprepareHeader(mic, h, head); }
    waveInClose(mic);
    ok.then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` of a tone this loud, over a little hiss.
    fn sound(seconds: f32, loud: f32, hiss: f32) -> Vec<i16> {
        let mut seed = 7u32;
        (0..(seconds * RATE as f32) as usize).map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 16) as f32 / 32768.0 - 1.0;
            ((i as f32 * 0.09).sin() * loud + noise * hiss) * 32767.0
        }).map(|v| v as i16).collect()
    }

    fn phrases(d: &mut Detector, parts: &[Vec<i16>]) -> Vec<f32> {
        parts.concat().chunks_exact(FRAME).filter_map(|f| d.feed(f)).map(|p| p.len() as f32 / RATE as f32).collect()
    }

    #[test]
    fn each_phrase_is_handed_over_after_a_pause() {
        let quiet = |s| sound(s, 0.0, 0.002);
        let got = phrases(&mut Detector::new(), &[quiet(1.0), sound(1.5, 0.1, 0.002), quiet(1.5), sound(0.6, 0.1, 0.002), quiet(1.5)]);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!((2.4..3.0).contains(&got[0]) && (1.5..2.1).contains(&got[1]), "with the moment before it and the pause: {got:?}");
    }

    #[test]
    fn short_gaps_between_words_do_not_end_it() {
        let word = || sound(0.3, 0.08, 0.002);
        let gap = || sound(0.5, 0.0, 0.002);
        assert_eq!(phrases(&mut Detector::new(), &[gap(), word(), gap(), word(), gap(), word(), gap(), gap(), gap()]).len(), 1);
    }

    #[test]
    fn clicks_silence_and_a_noisy_fan_are_ignored() {
        let mut d = Detector::new();
        assert!(phrases(&mut d, &[vec![0; 32_000], sound(0.06, 0.5, 0.0), vec![0; 32_000]]).is_empty(), "a click");
        let mut d = Detector::new();
        assert!(phrases(&mut d, &[sound(12.0, 0.0, 0.02)]).len() <= 1, "a fan may fool it once, until it knows the room");
        assert!(phrases(&mut d, &[sound(12.0, 0.0, 0.02)]).is_empty());
        assert_eq!(phrases(&mut d, &[sound(1.0, 0.3, 0.02), sound(2.0, 0.0, 0.02)]).len(), 1, "and it still hears you over it");
    }

    #[test]
    fn typing_and_rustling_are_not_a_voice() {
        // Long enough and loud enough, but only noise.
        let rustle = || sound(0.9, 0.0, 0.2);
        let mut d = Detector::new();
        assert!(phrases(&mut d, &[sound(1.0, 0.0, 0.002), rustle(), sound(1.5, 0.0, 0.002)]).is_empty());
        let keys: Vec<Vec<i16>> = (0..12).flat_map(|_| [sound(0.09, 0.0, 0.25), sound(0.12, 0.0, 0.002)]).collect();
        assert!(phrases(&mut d, &[keys, vec![sound(1.5, 0.0, 0.002)]].concat()).is_empty());
        // A voice over the same noise still counts, and so does anything you hand over yourself with the button.
        assert_eq!(phrases(&mut d, &[sound(0.9, 0.3, 0.1), sound(1.5, 0.0, 0.002)]).len(), 1);
        phrases(&mut d, &[rustle()]);
        assert!(d.finish().is_some());
    }

    #[test]
    fn it_never_grows_past_what_a_model_can_take_and_can_be_cut_short() {
        let mut d = Detector::new();
        let speech: Vec<Vec<i16>> = (0..120).flat_map(|_| [sound(0.4, 0.1, 0.002), sound(0.2, 0.0, 0.002)]).collect();
        let long = phrases(&mut d, &[vec![sound(1.0, 0.0, 0.002)], speech].concat());
        assert!(long.len() >= 2 && long.iter().all(|s| *s <= 27.1), "{long:?}");
        let mut d = Detector::new();
        assert!(phrases(&mut d, &[sound(1.0, 0.0, 0.002), sound(0.8, 0.1, 0.002)]).is_empty());
        assert!(d.talking && d.finish().is_some() && !d.talking);
        assert!(d.finish().is_none());
    }

    #[test]
    fn the_sound_file_is_a_normal_wav() {
        let w = wav(&[1000, -1000, 0]);
        assert_eq!((&w[..4], &w[8..16], w.len()), (&b"RIFF"[..], &b"WAVEfmt "[..], 50));
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), RATE);
        assert_eq!(i16::from_le_bytes(w[44..46].try_into().unwrap()), 10_000, "quiet speech is louder, but not endlessly");
        assert_eq!(wav(&[]).len(), 44);
    }
}
