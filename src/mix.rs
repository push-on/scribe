//! Bangla mixed with English, written the way captions are: English words in English letters with a Bangla ending
//! kept ("workshopটা", "online-এ"), Bangla in Bangla. Deepgram's Bangla model hears the Bangla well but writes English
//! words in Bangla script and drops English-only stretches; its English model writes English words properly and
//! mostly skips Bangla. mix() keeps the Bangla pass, respells a word in English where the English pass has a word on
//! the same spot that sounds the same, and adds the English words that fall where the Bangla pass heard nothing.
use crate::out::Seg;

/// How alike the consonant skeletons must be (1 = same).
const MATCH: f64 = 0.7;
/// Bangla endings that stay on a respelled word, longest first.
const SUFFIXES: &[&str] = &[
    "টাকে", "টাতে", "টার", "টাই", "টাও", "টা", "টির", "টি", "গুলোর", "গুলো", "দের", "কে", "তে", "রা", "র", "েরা", "ের", "েই", "ে",
];

pub fn mix(bn: &[Seg], en: &[Seg]) -> Vec<Seg> {
    let mut out: Vec<Seg> = bn.iter().map(|b| respell(b, en).unwrap_or_else(|| b.clone())).collect();
    for e in en {
        // the Bangla model's words run end to end, so only a real overlap counts as covered
        if bn.iter().map(|b| overlap(b, e)).sum::<f64>() <= 0.5 * (e.end - e.start) {
            out.push(e.clone());
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

fn overlap(a: &Seg, b: &Seg) -> f64 {
    (a.end.min(b.end) - a.start.max(b.start)).max(0.0)
}

fn respell(b: &Seg, en: &[Seg]) -> Option<Seg> {
    let (word, punct) = split_punct(&b.text);
    if !word.chars().any(is_bangla) {
        return None;
    }
    let mut best: Option<(f64, String)> = None;
    // English words starting about when this one does, or lying mostly inside it (not ones stretched over a phrase)
    for e in en.iter().filter(|e| (b.start - e.start).abs() <= 0.35 || overlap(b, e) > 0.5 * (e.end - e.start)) {
        let (eword, epunct) = split_punct(&e.text);
        if !eword.chars().any(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        if let Some((score, text)) = english(word, eword, (b.start - e.start).abs()) {
            // the Bangla model's punctuation, or the English model's where it is sure of the word ("true.")
            let p = if punct.is_empty() && e.conf >= 0.95 { epunct } else { punct };
            if best.as_ref().map_or(true, |x| score > x.0) {
                best = Some((score, format!("{text}{p}")));
            }
        }
    }
    if let Some((_, text)) = best {
        return Some(Seg { text, ..b.clone() });
    }
    // the Bangla model guessed (low confidence) where the English one is sure of an English word on the same span:
    // English speech it misheard ("দিলো" for "below")
    let sure = en.iter().find(|e| {
        let o = overlap(b, e);
        b.conf < 0.5 && e.conf >= 0.9 && o >= 0.6 * (b.end - b.start) && o >= 0.6 * (e.end - e.start)
    })?;
    Some(Seg { text: sure.text.clone(), ..b.clone() })
}

/// The English spelling of Bangla-script `bn` if it is the English word `en`, with any Bangla ending kept.
fn english(bn: &str, en: &str, dt: f64) -> Option<(f64, String)> {
    let target = en_skeleton(en);
    let whole = bn_skeleton(bn);
    if whole.is_empty() && target.is_empty() {
        // all vowels ("এআই" / "AI", "ইউ" / "you"): only the timing can tell; not for "a" / "I" against "এই"
        return (dt <= 0.3 && en.len() >= 2).then(|| (MATCH, en.to_string()));
    }
    let full = sim(&whole, &target);
    let mut best = (full, "");
    for s in SUFFIXES {
        let Some(stem) = bn.strip_suffix(s).filter(|x| !x.is_empty()) else { continue };
        let sc = sim(&bn_skeleton(stem), &target);
        // a vowel-sign ending (ে) is invisible in the skeleton, so it may only tie; and "okay" (ওকে) has none
        let ok = if s.starts_with('ে') { sc >= full && ends_in_consonant_sound(en) } else { sc > full };
        if ok && (sc > best.0 || (sc == best.0 && s.len() > best.1.len())) {
            best = (sc, s);
        }
    }
    if best.0 < MATCH {
        return None;
    }
    let s = best.1;
    let text = if s.is_empty() {
        en.to_string()
    } else if let Some(rest) = s.strip_prefix('ে') {
        format!("{en}-এ{rest}")
    } else if s.starts_with("টা") || s.starts_with("টি") {
        format!("{en}{s}")
    } else {
        format!("{en}-{s}")
    };
    Some((best.0, text))
}

fn ends_in_consonant_sound(w: &str) -> bool {
    let w = w.to_ascii_lowercase();
    let vowel = |c: &u8| b"aeiouyw".contains(c);
    match w.as_bytes() {
        [.., c, b'e'] => !vowel(c), // silent e: online, live, time
        [.., x] => !vowel(x),
        [] => false,
    }
}

pub fn is_bangla(c: char) -> bool {
    ('\u{0980}'..='\u{09FF}').contains(&c)
}

/// Splits trailing punctuation off a word: "হচ্ছে?" -> ("হচ্ছে", "?").
fn split_punct(w: &str) -> (&str, &str) {
    let core = w.trim_end_matches(|c: char| !c.is_alphanumeric() && !is_bangla(c));
    (core, &w[core.len()..])
}

/// Consonant skeleton of a Bangla word, in the same letters as en_skeleton.
fn bn_skeleton(s: &str) -> String {
    let mut out = String::new();
    let mut prev = ' ';
    for c in s.chars() {
        let m = match c {
            'ক' | 'খ' => "k",
            'গ' | 'ঘ' => "g",
            'ঙ' | 'ঞ' | 'ণ' | 'ন' | 'ং' => "n",
            'চ' | 'ছ' => "c",
            'জ' | 'ঝ' => "j",
            'য' if prev != '্' => "j", // after a hasant it is the ya-phala vowel (ক্যান = can)
            'ট' | 'ঠ' | 'ত' | 'থ' | 'ৎ' => "t",
            'ড' | 'ঢ' | 'দ' | 'ধ' => "d",
            'প' => "p",
            'ফ' => "f",
            'ব' | 'ভ' => "b",
            'ম' => "m",
            'র' | '\u{09DC}' | '\u{09DD}' => "r", // র ড় ঢ়
            'ল' => "l",
            'শ' | 'ষ' | 'স' => "s",
            '\u{09BC}' => {
                // nukta: য় is a vowel glide, ড় is r
                match (prev, out.pop()) {
                    ('য', Some('j')) => "",
                    ('ড' | 'ঢ', Some('d')) => "r",
                    (_, Some(x)) => {
                        out.push(x);
                        ""
                    }
                    (_, None) => "",
                }
            }
            _ => "",
        };
        out.push_str(m);
        prev = c;
    }
    dedup(&out)
}

fn en_skeleton(w: &str) -> String {
    let w: String = w.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphabetic()).collect();
    // "ch" becomes C so the c -> k/s rule below leaves it alone (চ = c)
    let w = [("ph", "f"), ("sh", "s"), ("ch", "C"), ("th", "t"), ("ck", "k"), ("gh", "g"), ("ng", "n"), ("qu", "k"), ("x", "ks")]
        .iter()
        .fold(w, |w, (a, b)| w.replace(a, b));
    let b: Vec<char> = w.chars().collect();
    let mut out = String::new();
    for (i, &c) in b.iter().enumerate() {
        match c {
            'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'w' | 'h' => {}
            'C' => out.push('c'),
            'c' => out.push(if matches!(b.get(i + 1), Some('e' | 'i' | 'y')) { 's' } else { 'k' }),
            'q' => out.push('k'),
            'v' => out.push('b'),
            'z' => out.push('j'),
            other => out.push(other),
        }
    }
    dedup(&out)
}

/// "ffr" -> "fr": doubled letters sound like one.
fn dedup(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if !out.ends_with(c) {
            out.push(c);
        }
    }
    out
}

/// 1 - edit distance / longer length.
fn sim(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let n = a.len().max(b.len());
    if n == 0 {
        return 1.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut diag = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let up = row[j];
            row[j] = (row[j] + 1).min(row[j - 1] + 1).min(diag + (a[i - 1] != b[j - 1]) as usize);
            diag = up;
        }
    }
    1.0 - row[b.len()] as f64 / n as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eng(bn: &str, en: &str) -> Option<String> {
        english(bn, en, 0.0).map(|x| x.1)
    }

    #[test]
    fn respells_with_bangla_endings() {
        assert_eq!(eng("ওয়ার্কশপটা", "workshop").as_deref(), Some("workshopটা"));
        assert_eq!(eng("অনলাইনে", "Online").as_deref(), Some("Online-এ"));
        assert_eq!(eng("স্ট্রিমে", "stream").as_deref(), Some("stream-এ"));
        assert_eq!(eng("অ্যাভেলেবেল", "available").as_deref(), Some("available"));
        assert_eq!(eng("ভিডিও", "video").as_deref(), Some("video"));
        assert_eq!(eng("ভিডিওর", "video").as_deref(), Some("video-র"));
        assert_eq!(eng("এআই", "AI").as_deref(), Some("AI"));
        assert_eq!(eng("থ্যাংক", "thank").as_deref(), Some("thank"));
        assert_eq!(eng("মাচ", "much").as_deref(), Some("much"));
        assert_eq!(eng("অফার", "offer").as_deref(), Some("offer"));
        assert_eq!(eng("আর", "are").as_deref(), Some("are"));
        assert_eq!(eng("কম্পিউটার", "computer").as_deref(), Some("computer"));
        assert_eq!(eng("ওকে", "okay").as_deref(), Some("okay"));
    }

    #[test]
    fn leaves_other_words() {
        assert_eq!(eng("ছিলো", "below"), None);
        assert_eq!(eng("হচ্ছে", "the"), None);
        assert_eq!(eng("বাংলাদেশের", "online"), None);
    }

    #[test]
    fn adds_english_only_where_bangla_is_silent() {
        let s = |t: &str, a: f64, b: f64| Seg { start: a, end: b, text: t.into(), conf: 0.0 };
        let bn = [s("অনলাইনে", 2.96, 3.3), s("হচ্ছে?", 4.0, 4.3)];
        let en = [s("Come", 1.44, 1.7), s("Online", 3.0, 3.3), s("workshop.", 3.4, 3.9)];
        let m: Vec<String> = mix(&bn, &en).into_iter().map(|x| x.text).collect();
        assert_eq!(m, ["Come", "Online-এ", "workshop.", "হচ্ছে?"]);
    }

    #[test]
    fn trusts_a_sure_english_word_over_a_bangla_guess() {
        let s = |t: &str, a: f64, b: f64, c: f64| Seg { start: a, end: b, text: t.into(), conf: c };
        let bn = [s("আছে", 7.6, 10.62, 0.81), s("লাইভস", 10.62, 11.1, 0.46), s("জমে", 11.1, 13.8, 0.26), s("ডাউন", 14.54, 14.7, 0.67), s("দিলো", 14.7, 15.02, 0.14)];
        let en = [s("down", 14.46, 14.7, 1.0), s("below.", 14.7, 15.1, 1.0), s("available", 7.6, 13.76, 0.99)];
        let m: Vec<String> = mix(&bn, &en).into_iter().map(|x| x.text).collect();
        assert_eq!(m, ["আছে", "লাইভস", "জমে", "down", "below."]);
    }
}
