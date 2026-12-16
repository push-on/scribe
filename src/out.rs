//! Transcript format (same JSON shape as scribe 1.x) and the srt/vtt/txt/md writers.
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Seg {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// engine confidence, 0 when unknown; not written to the transcript
    #[serde(skip)]
    pub conf: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Transcript {
    pub file: String,
    pub model: String,
    pub mode: String,
    pub lang: Option<String>,
    pub duration: f64,
    pub from: f64,
    pub to: Option<f64>,
    pub size: u64,
    pub mtime: u64,
    pub elapsed: f64,
    pub speed_x: f64,
    pub errors: u32,
    pub segments: Vec<Seg>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Seg>,
}

pub fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn hms(t: f64) -> String {
    let s = t.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn stamp(t: f64, sep: char) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn text(t: &Transcript) -> String {
    t.segments.iter().map(|s| format!("[{}] {}\n", hms(s.start + t.from), s.text)).collect()
}

pub fn plain(t: &Transcript) -> String {
    t.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ") + "\n"
}

/// Captions: cues from the word times when there are any, else one per segment.
pub fn srt(t: &Transcript) -> String {
    cue_list(t)
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{}\n{} --> {}\n{}\n\n", i + 1, stamp(c.start, ','), stamp(c.end, ','), c.text()))
        .collect()
}

pub fn vtt(t: &Transcript) -> String {
    let mut o = String::from("WEBVTT\n\n");
    for c in cue_list(t) {
        o += &format!("{} --> {}\n{}\n\n", stamp(c.start, '.'), stamp(c.end, '.'), c.text());
    }
    o
}

/// The cues as JSON for a HyperFrames caption layer: [{t0, t1, lines: [[[word, onset], ...], ...]}], times in seconds.
pub fn caps(t: &Transcript) -> String {
    let v: Vec<serde_json::Value> = cue_list(t)
        .iter()
        .map(|c| {
            let lines: Vec<Vec<(String, f64)>> = c.lines.iter().map(|l| l.iter().map(|(w, s)| (w.clone(), r2(*s))).collect()).collect();
            serde_json::json!({ "t0": r2(c.start), "t1": r2(c.end), "lines": lines })
        })
        .collect();
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

fn cue_list(t: &Transcript) -> Vec<Cue> {
    let shift = |s: &Seg| Seg { start: s.start + t.from, end: s.end + t.from, ..s.clone() };
    if t.words.is_empty() {
        return t.segments.iter().map(shift).map(|s| Cue { start: s.start, end: s.end, lines: vec![vec![(s.text, s.start)]] }).collect();
    }
    cues(&t.words.iter().map(shift).collect::<Vec<_>>())
}

/// One caption: up to two lines of (word without punctuation, spoken onset).
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub lines: Vec<Vec<(String, f64)>>,
}

impl Cue {
    fn text(&self) -> String {
        self.lines.iter().map(|l| l.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n")
    }
}

/// Characters per caption line: two lines of this fill the 9:16 safe width at about 88 px.
const LINE: usize = 22;
/// Longest a caption stays on screen while words keep coming (s).
const LONGEST: f64 = 3.0;
/// The caption size readers take in best, in characters (a bit over one line).
const IDEAL: f64 = 26.0;

/// Groups timed words into captions the way the house style writes them: at most two lines of similar width, no
/// punctuation, each held until the next one starts. Breaks are chosen over the whole transcript at once: at sentence
/// ends, commas, Bangla clause-final verbs, switches between Bangla and English and pauses, keeping sizes even.
pub fn cues(words: &[Seg]) -> Vec<Cue> {
    let ws: Vec<(String, &Seg)> = words.iter().map(|w| (caption_word(&w.text), w)).filter(|x| !x.0.is_empty()).collect();
    let n = ws.len();
    let wid: Vec<usize> = ws.iter().map(|x| width(&x.0)).collect();
    // bc[k]: what a break before word k costs
    let bc: Vec<f64> = (0..n).map(|k| if k == 0 { 0.0 } else { break_cost(ws[k - 1].1, ws[k].1) }).collect();
    // best[j]: lowest cost of captioning words[..j]; from[j]: where the last caption starts
    let mut best = vec![f64::INFINITY; n + 1];
    let mut from = vec![0; n + 1];
    best[0] = 0.0;
    for i in 0..n {
        for j in i + 1..=n {
            let (first, last) = (ws[i].1, ws[j - 1].1);
            let too_much = split2(&wid[i..j], &bc[i..j]).is_none() || last.end - first.start > LONGEST || (j - i > 1 && last.start - ws[j - 2].1.end >= 1.0);
            if j > i + 1 && too_much {
                break;
            }
            let size = (wid[i..j].iter().sum::<usize>() + j - i - 1) as f64;
            let mut c = best[i] + 0.6 + 2.0 * ((size - IDEAL) / IDEAL).powi(2) + if j == i + 1 { 0.8 } else { 0.0 };
            if j < n {
                c += bc[j];
            }
            if c < best[j] {
                best[j] = c;
                from[j] = i;
            }
        }
    }
    let mut groups = Vec::new();
    let mut j = n;
    while j > 0 {
        groups.push(from[j]..j);
        j = from[j];
    }
    groups.reverse();
    let mut out: Vec<Cue> = groups
        .into_iter()
        .map(|r| {
            let at = split2(&wid[r.clone()], &bc[r.clone()]).unwrap_or(r.len());
            let g = &ws[r];
            let mut lines = vec![g[..at].iter().map(|(t, s)| (t.clone(), s.start)).collect::<Vec<_>>()];
            if at < g.len() {
                lines.push(g[at..].iter().map(|(t, s)| (t.clone(), s.start)).collect());
            }
            Cue { start: g[0].1.start, end: g[g.len() - 1].1.end + 0.5, lines }
        })
        .collect();
    // hold each caption until the next one starts, unless there is a long silence between them
    for i in 1..out.len() {
        let next = out[i].start;
        if next - (out[i - 1].end - 0.5) < 1.0 {
            out[i - 1].end = next;
        } else {
            out[i - 1].end = out[i - 1].end.min(next);
        }
    }
    out
}

/// Where to break words of widths `w` into two lines of at most LINE characters: Some(len) for one line,
/// Some(i) to start line two at word i, None if they don't fit. `bc[i]` is what breaking before word i costs:
/// lines of similar width, broken where the speech breaks ("Come down Come down / Go on anytime").
fn split2(w: &[usize], bc: &[f64]) -> Option<usize> {
    let total = |s: &[usize]| s.iter().sum::<usize>() + s.len().saturating_sub(1);
    if total(w) <= LINE {
        return Some(w.len());
    }
    let score = |i: usize| total(&w[..i]).max(total(&w[i..])) as f64 + 4.0 * bc[i] - 0.01 * total(&w[..i]) as f64;
    (1..w.len()).filter(|&i| total(&w[..i]) <= LINE && total(&w[i..]) <= LINE).min_by(|&a, &b| score(a).total_cmp(&score(b)))
}

/// Visible width in letters. Bangla া ি ী ে ৈ ো ৌ take room; marks above or below (ঁ ু ূ ৃ, nukta) don't,
/// and a hasant folds two letters into one conjunct.
fn width(s: &str) -> usize {
    s.chars().filter(|c| !matches!(*c, '\u{0981}' | '\u{09BC}' | '\u{09C1}'..='\u{09C4}' | '\u{09CD}' | '\u{200C}' | '\u{200D}')).count()
}

/// What a caption break between words a and b costs: cheap where the speech breaks, dear mid-phrase.
fn break_cost(a: &Seg, b: &Seg) -> f64 {
    let t = a.text.trim_end_matches(['"', '\'', '”', '’', ')']);
    let word = caption_word(&a.text);
    // a word is English when it starts in English letters ("online-এ" too)
    let bangla = |s: &str| s.chars().next().map_or(false, |c| ('\u{0980}'..='\u{09FF}').contains(&c));
    let mut c = 1.0;
    if t.ends_with(['.', '?', '!', '।']) {
        c -= 1.5;
    } else if t.ends_with([',', ';', ':']) {
        c -= 0.7;
    }
    // Bangla puts the verb last, so a clause usually ends on one (আছে, হচ্ছে, পারবেন, করবো, ছিল),
    // and a phrase on its postposition (থেকে, জন্য)
    if ["ছে", "ছেন", "ছি", "বেন", "বে", "বো", "লাম", "লেন", "ছিল", "ছিলো", "হবে", "নেই", "যায়", "করুন", "দেখুন"].iter().any(|s| word.ends_with(s)) {
        c -= 0.8;
    } else if ["থেকে", "জন্য", "দিয়ে", "নিয়ে", "মধ্যে", "পর্যন্ত", "সাথে"].contains(&word.as_str()) {
        c -= 0.4;
    }
    if bangla(&word) != bangla(&caption_word(&b.text)) {
        c -= 0.4;
    }
    c - 2.0 * (b.start - a.end).clamp(0.0, 1.0)
}

/// A word as captions show it: no punctuation around it (inside a word, like "online-এ" or "I'm", stays).
fn caption_word(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric() && !('\u{0980}'..='\u{09FF}').contains(&c)).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Workshop Ad words as Deepgram punctuates them, and where the hand-made v4 captions start.
    #[test]
    fn breaks_like_the_hand_made_captions() {
        let words = [
            ("Calm", 1.44), ("down.", 1.76), ("Calm", 2.00), ("down.", 2.08), ("Go", 2.32), ("one", 2.48), ("at", 2.56), ("a", 2.64), ("time.", 2.72),
            ("Online-এ", 2.96), ("নাকি", 3.36), ("workshopটা", 3.60), ("হচ্ছে?", 4.08), ("হ্যাঁ,", 4.48), ("rumours", 4.80), ("are", 5.14), ("true.", 5.28),
            ("আমাদের", 5.52), ("AI", 5.92), ("video", 6.24), ("workshopটা", 6.56), ("এখন", 7.12), ("online-এ", 7.28), ("available", 7.60), ("আছে", 8.00),
            ("So", 8.24), ("বাংলাদেশের", 8.40), ("যেকোনো", 8.72), ("প্রান্ত", 9.04), ("থেকে", 9.36), ("Online-এ", 9.89), ("live", 10.69), ("stream-এ", 11.01),
            ("join", 11.33), ("করতে", 11.49), ("পারবেন", 11.73), ("আর", 12.13), ("অন্য", 12.53), ("কোনো", 12.77), ("offer", 12.93), ("যা", 13.17), ("আছে", 13.33),
            ("সবই", 13.49), ("you", 13.85), ("can", 14.05), ("find", 14.21), ("down", 14.53), ("below.", 14.69), ("Yeah?", 15.07), ("thank", 15.17), ("you", 15.49),
            ("so", 15.65), ("much.", 15.81),
        ];
        // Deepgram's Bangla words run end to end
        let segs: Vec<Seg> = words
            .iter()
            .enumerate()
            .map(|(i, (t, s))| Seg { start: *s, end: words.get(i + 1).map_or(s + 0.3, |n| n.1), text: t.to_string(), conf: 0.0 })
            .collect();
        let got: Vec<f64> = cues(&segs).iter().map(|c| c.start).collect();
        let want = [1.44, 2.96, 4.48, 5.52, 7.28, 8.24, 9.89, 12.13, 13.85, 15.07];
        let hits = want.iter().filter(|w| got.contains(w)).count();
        let shown: Vec<String> = cues(&segs).iter().map(|c| c.text().replace('\n', " / ")).collect();
        eprintln!("{hits}/10 breaks match:\n{}", shown.join("\n"));
        assert!(hits >= 8 && got.len() <= 12, "{hits}/10 breaks match, {} cues:\n{}", got.len(), shown.join("\n"));
    }
}

pub fn md(t: &Transcript, name: &str) -> String {
    let mut o = format!("# {name}\n\n_{} | {} | {}_\n\n", t.model, hms(t.duration), t.mode);
    for s in &t.segments {
        o += &format!("**[{}]** {}\n\n", hms(s.start + t.from), s.text);
    }
    o
}

/// Groups timed words into caption-sized segments: break on sentence end, a pause over 0.8 s, or 12 s length.
pub fn segments_from_words(words: &[Seg]) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    let mut cur: Option<Seg> = None;
    for w in words {
        if let Some(c) = &mut cur {
            let gap = w.start - c.end;
            if gap > 0.8 || w.end - c.start > 12.0 {
                out.push(cur.take().unwrap());
            } else {
                c.text.push(' ');
                c.text += &w.text;
                c.end = w.end;
            }
        }
        if cur.is_none() {
            cur = Some(w.clone());
        }
        let ends = cur.as_ref().map_or(false, |c| c.text.ends_with(['.', '?', '!', '।']));
        if ends {
            out.push(cur.take().unwrap());
        }
    }
    out.extend(cur);
    out
}
