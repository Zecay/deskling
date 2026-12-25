//! Who you're talking to: what each buddy is called, and spotting a name in what you say.
use crate::sprites::TINTS;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum To { One(usize), Everyone }

/// What to call each buddy. Ones without a name go by their colour: "Pink", then "Pink 2".
/// With a colour of your own they all look the same, so they're just numbered.
pub fn labels<'a>(crew: impl Iterator<Item = (&'a str, &'a str)>, same_coat: bool) -> Vec<String> {
    let mut seen: Vec<(String, usize)> = Vec::new();
    crew.map(|(name, tint)| {
        if !name.is_empty() { return name.to_string(); }
        let word = if same_coat { "Buddy" } else { tint };
        let word: String = word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect();
        let n = match seen.iter_mut().find(|s| s.0 == word) { Some(s) => { s.1 += 1; s.1 } None => { seen.push((word.clone(), 1)); 1 } };
        if n == 1 { word } else { format!("{word} {n}") }
    }).collect()
}

const GREETINGS: [&str; 12] = ["hey", "hi", "hello", "ok", "okay", "yo", "ciao", "ehi", "hola", "hallo", "salut", "and"];
const EVERYONE: [&[&str]; 11] = [&["everyone"], &["everybody"], &["all", "of", "you"], &["you", "all"], &["yall"], &["you", "guys"], &["guys"], &["tutti"], &["ragazzi"], &["todos"], &["tout", "le", "monde"]];
/// "Bean dance" is for Bean, but "Bean is cute" is about him.
const ABOUT: [&str; 17] = ["is", "was", "are", "were", "has", "have", "had", "and", "or", "i", "the", "a", "does", "can", "gli", "le", "will"];

struct Word { start: usize, end: usize, text: String, stop: bool }

/// The words, in small letters, and whether a comma or something like it follows.
fn words(t: &str) -> Vec<Word> {
    let mut list: Vec<Word> = Vec::new();
    let mut open = false;
    for (i, c) in t.char_indices() {
        if c.is_alphanumeric() || (open && matches!(c, '\'' | '’')) {
            if !open { list.push(Word { start: i, end: i, text: String::new(), stop: false }); open = true; }
            if let Some(w) = list.last_mut() {
                w.end = i + c.len_utf8();
                if c.is_alphanumeric() { w.text.extend(c.to_lowercase()); }
            }
        } else {
            open = false;
            if ",.!?:;-…".contains(c) { if let Some(w) = list.last_mut() { w.stop = true; } }
        }
    }
    for w in &mut list {
        if let Some(n) = ["one", "two", "three", "four", "five", "six"].iter().position(|x| *x == w.text).filter(|n| *n > 0) { w.text = (n + 1).to_string(); }
    }
    list
}

/// Finds who a message is for when it says so, as in "Pink, dance", "hey Bean" or "good night everyone".
/// Also gives back the message without the name. None means it doesn't name anyone.
pub fn spoken_to<'a>(text: &'a str, names: &[String]) -> Option<(To, &'a str)> {
    let w = words(text);
    let lead = usize::from(w.len() > 1 && GREETINGS.contains(&w[0].text.as_str()));
    let is = |from: usize, name: &[String]| w.len() >= from + name.len() && w[from..].iter().zip(name).all(|(w, n)| w.text == *n);
    let mut calls: Vec<(To, Vec<String>, bool)> = EVERYONE.iter().map(|e| (To::Everyone, e.iter().map(|x| x.to_string()).collect(), true)).collect();
    if lead == 1 { calls.push((To::Everyone, vec!["all".into()], true)); }
    for (i, n) in names.iter().enumerate() {
        let n: Vec<String> = words(n).into_iter().map(|w| w.text).collect();
        if n.is_empty() { continue; }
        let color = TINTS.iter().any(|t| t.0 == n[0]);
        if color {
            for (before, after) in [(true, "one"), (true, "buddy"), (true, "clawd"), (true, "guy"), (false, "one"), (false, "buddy"), (false, "clawd")] {
                let mut long: Vec<String> = if before { vec!["the".into()] } else { Vec::new() };
                long.extend(n.iter().cloned());
                long.push(after.into());
                calls.push((To::One(i), long, true));
            }
        }
        calls.push((To::One(i), n, !color));
    }
    // The longest match wins, so "Pink 2" isn't taken for "Pink".
    calls.sort_by_key(|c| std::cmp::Reverse(c.1.len()));
    for (to, name, sure) in &calls {
        let end = lead + name.len();
        if is(lead, name) {
            let clear = w.len() == end || w[end - 1].stop || (lead == 1 && w[0].text != "and") || (*sure && !ABOUT.contains(&w[end].text.as_str()));
            if clear { return Some((*to, if w.len() == end { text } else { &text[w[end].start..] })); }
        }
        if w.len() > name.len() {
            let from = w.len() - name.len();
            if is(from, name) && (w[from - 1].stop || *to == To::Everyone) { return Some((*to, &text[..w[from - 1].end])); }
        }
    }
    None
}

/// Are they asking a buddy to look at the screen?
pub fn wants_a_look(text: &str) -> bool {
    let t = format!(" {} ", words(text).into_iter().map(|w| w.text).collect::<Vec<_>>().join(" "));
    let has = |list: &[&str]| list.iter().any(|p| t.contains(p));
    let screen = has(&[" screen ", " schermo ", " pantalla ", " écran ", " bildschirm ", " monitor "]);
    let see = has(&[" see ", " look ", " looking ", " read ", " what ", " whats ", " check ", " on my ", " show ", " vedi ", " guarda ", " leggi ", " cosa ", " ves ", " mira ", " lee ", " vois ", " regarde ", " siehst ", " schau "]);
    // "How do I clean my screen" is an ordinary question.
    (screen && see && !has(&[" clean ", " buy ", " screen time ", " new screen ", " new monitor "]))
        || has(&[" look at this ", " look at that ", " see this ", " what am i looking at ", " what do you see ", " what can you see ", " guarda questo ", " cosa vedi "])
}

/// Do they want to be shown where to click? Once, or all the way through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hand { No, Point, Walk }

pub fn wants_a_hand(text: &str) -> Hand {
    let t = format!(" {} ", words(text).into_iter().map(|w| w.text).collect::<Vec<_>>().join(" "));
    let has = |list: &[&str]| list.iter().any(|p| t.contains(p));
    if has(&[" walk me through ", " walk me thru ", " walkthrough ", " guide me ", " step by step ", " show me how to ", " show me how i ", " teach me how to ", " guidami ", " passo passo ", " passo per passo ", " mostrami come ", " paso a paso ", " pas à pas ", " schritt für schritt "]) { return Hand::Walk; }
    let place = has(&[" where ", " wheres ", " which ", " dove ", " dónde ", " où ", " wo "]);
    let thing = has(&[" button ", " menu ", " setting ", " settings ", " tab ", " icon ", " option ", " link ", " checkbox ", " click ", " press ", " pulsante ", " impostazioni ", " cliccare ", " clicco ", " botón ", " bouton ", " knopf "]);
    if (place && thing) || has(&[" what do i click ", " what should i click ", " what do i press ", " what to click ", " show me where ", " point at ", " point to the ", " point me to ", " highlight the ", " highlight it ", " highlight what ", " highlight where ", " cosa clicco ", " cosa devo cliccare "]) { return Hand::Point; }
    Hand::No
}

/// A monitor, the way people say it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Which { Left, Right, Middle, Top, Bottom, Main, Other, Number(usize) }

/// Which screen a message is about, if it says so: "my left monitor", "the screen on the right" or "screen 2".
pub fn which_screen(text: &str) -> Option<Which> {
    const SCREEN: [&str; 8] = ["screen", "monitor", "display", "schermo", "pantalla", "écran", "bildschirm", "desktop"];
    let w = words(text);
    let word = |i: usize| w.get(i).map_or("", |w| w.text.as_str());
    if !w.iter().any(|w| SCREEN.contains(&w.text.as_str())) { return None; }
    w.iter().enumerate().find_map(|(i, x)| {
        let which = match x.text.as_str() {
            "left" | "sinistra" | "sinistro" | "izquierda" | "linken" | "links" | "gauche" => Which::Left,
            "right" | "destra" | "destro" | "derecha" | "rechten" | "rechts" | "droite" => Which::Right,
            "middle" | "center" | "centre" | "centrale" => Which::Middle,
            "top" | "upper" => Which::Top,
            "bottom" | "lower" => Which::Bottom,
            "main" | "primary" | "principale" | "principal" => Which::Main,
            "other" | "altro" | "otra" | "anderen" | "autre" => Which::Other,
            "first" | "1st" | "primo" => Which::Number(1),
            "second" | "2nd" | "secondo" => Which::Number(2),
            "third" | "3rd" | "terzo" => Which::Number(3),
            n => { if i > 0 && SCREEN.contains(&word(i - 1)) { if let Ok(n) = n.parse::<usize>() { if (1..=9).contains(&n) { return Some(Which::Number(n)); } } } return None }
        };
        // "My left screen", "screen on the right" or "schermo sinistro", but not "what's on my screen right now".
        let before = SCREEN.contains(&word(i + 1)) || (["one", "hand", "side"].contains(&word(i + 1)));
        let after = i > 0 && SCREEN.contains(&word(i - 1)) && !["left", "right"].contains(&x.text.as_str());
        let side = i > 1 && word(i - 1) == "the" && word(i - 2) == "on" && (x.stop || i + 1 == w.len() || ["please", "and", "what", "for"].contains(&word(i + 1)));
        let side = side || (i > 0 && ["a", "à", "la"].contains(&word(i - 1)) && i + 1 == w.len());
        (before || after || side).then_some(which)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> { ["Pink", "Bean", "Blue", "Pink 2", "Sir Hops"].map(String::from).to_vec() }

    #[test]
    fn buddies_without_a_name_go_by_their_colour() {
        let l = |same| labels([("", "pink"), ("Bean", "blue"), ("", "pink"), ("", "teal")].into_iter(), same);
        assert_eq!(l(false), ["Pink", "Bean", "Pink 2", "Teal"]);
        assert_eq!(l(true), ["Buddy", "Bean", "Buddy 2", "Buddy 3"]);
    }

    #[test]
    fn a_name_at_the_start_or_end_picks_who_answers() {
        let n = names();
        for (text, who, rest) in [
            ("Pink, dance!", 0, "dance!"), ("hey pink come here", 0, "come here"), ("The pink one, do a flip", 0, "do a flip"), ("pink two, sleep", 3, "sleep"), ("Pink 2: jump", 3, "jump"),
            ("Bean dance", 1, "dance"), ("Good night, Bean", 1, "Good night"), ("sir hops what is 2+2?", 4, "what is 2+2?"), ("blue buddy wave", 2, "wave"), ("Pink", 0, "Pink"), ("Hey Bean!", 1, "Hey Bean!"),
        ] { assert_eq!(spoken_to(text, &n), Some((To::One(who), rest)), "{text}"); }
    }

    #[test]
    fn everyone_can_be_called_at_once() {
        let n = names();
        for (text, rest) in [("Everyone dance!", "dance!"), ("dance everybody", "dance"), ("hi all, how are you?", "how are you?"), ("y'all jump", "jump"), ("Hey guys", "Hey guys"), ("all of you, sleep", "sleep"), ("Ciao tutti!", "Ciao tutti!")] {
            assert_eq!(spoken_to(text, &n), Some((To::Everyone, rest)), "{text}");
        }
    }

    #[test]
    fn talking_about_someone_is_not_talking_to_them() {
        let n = names();
        for text in ["blue is my favourite colour", "Bean is cute", "why is the sky blue?", "what does everyone think of it?", "I like pink", "everyone is asleep", "", "?!", "pink floyd is a band", "can you all of sudden stop"] {
            assert_eq!(spoken_to(text, &n), None, "{text}");
        }
        assert_eq!(spoken_to("hello", &[]), None);
    }

    #[test]
    fn asking_for_a_hand_is_noticed() {
        for text in ["Walk me through changing my wallpaper", "guide me please", "show me how to export this", "explain it step by step", "guidami passo passo"] { assert_eq!(wants_a_hand(text), Hand::Walk, "{text}"); }
        for text in ["Where do I click to save?", "where's the export button?", "which button makes it bold?", "what should I click", "show me where", "point at the save button", "highlight the settings", "dove devo cliccare?"] { assert_eq!(wants_a_hand(text), Hand::Point, "{text}"); }
        for text in ["what do you see on my screen?", "where is Paris?", "what's the point to all this?", "do a backflip", "how do I cook rice?", "the highlight of my day", ""] { assert_eq!(wants_a_hand(text), Hand::No, "{text}"); }
    }

    #[test]
    fn screens_can_be_named_in_many_ways() {
        for (text, want) in [
            ("look at my left screen", Some(Which::Left)), ("what's on the right monitor?", Some(Which::Right)), ("look at the screen on the left", Some(Which::Left)), ("look at my other monitor", Some(Which::Other)),
            ("check my main screen", Some(Which::Main)), ("look at my second screen", Some(Which::Number(2))), ("what's on screen 2?", Some(Which::Number(2))), ("read monitor one", None), ("cosa vedi sullo schermo sinistro?", Some(Which::Left)),
            ("look at the screen on the right, please", Some(Which::Right)), ("what do you see on my top screen", Some(Which::Top)),
            ("what's on my screen right now?", None), ("how much time is left on my screen?", None), ("look at my screen", None), ("turn left", None), ("which button on the right of my screen?", None), ("is there anything else on my screen at 5", None),
        ] { assert_eq!(which_screen(text), want, "{text}"); }
    }

    #[test]
    fn asking_about_the_screen_is_noticed() {
        for text in ["What do you see on my screen?", "can you see my screen", "Look at this!", "read the text on my screen", "cosa vedi sullo schermo?", "what's on my screen", "check my monitor please"] { assert!(wants_a_look(text), "{text}"); }
        for text in ["how do I clean my screen?", "which monitor should I buy?", "look, a bird", "do a backflip", "I see", ""] { assert!(!wants_a_look(text), "{text}"); }
    }
}
