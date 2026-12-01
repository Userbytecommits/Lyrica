//! Synced lyrics: LRC parsing, syllable weighting, LRCLIB lookup, cache and local .lrc files.

use crate::config;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug)]
#[allow(dead_code)] // end_ms/text kept for debugging and future use
pub struct Line {
    pub start_ms: i64,
    /// Start of the next entry (next line or an empty "break" line).
    pub end_ms: i64,
    pub text: String,
    pub utf16: Vec<u16>,
    /// Cumulative syllable weight per UTF-16 unit, len = utf16.len() + 1.
    pub cum: Vec<f32>,
    /// Estimated time the line is actually sung (sweep duration).
    pub sing_ms: i64,
    /// Time the sentence fades out on its own (long pause after it), if any.
    pub hide_at: Option<i64>,
    /// Word-exact stamps from enhanced LRC: (UTF-16 index, ms). Empty = estimate from syllables.
    pub word_ms: Vec<(u32, i64)>,
}

impl Line {
    /// Time (ms) at which the sweep reaches each UTF-16 position, `len + 1` entries.
    pub fn char_times(&self) -> Vec<f64> {
        let n = self.utf16.len();
        if self.word_ms.is_empty() {
            let total = (*self.cum.last().unwrap_or(&0.0)).max(1e-3) as f64;
            return self.cum.iter().map(|c| self.start_ms as f64 + self.sing_ms as f64 * (*c as f64 / total)).collect();
        }
        // Anchors: line start, every word stamp, and the end of singing.
        let mut anchors: Vec<(f64, f64)> = vec![(0.0, self.start_ms as f64)];
        for (i, t) in &self.word_ms {
            let i = (*i as usize).min(n) as f64;
            let t = *t as f64;
            if let Some(last) = anchors.last() {
                if i > last.0 || (i == last.0 && t > last.1) {
                    if i == last.0 {
                        anchors.pop();
                    }
                    anchors.push((i, t.max(anchors.last().map(|a| a.1).unwrap_or(t))));
                }
            }
        }
        let end_t = (self.start_ms + self.sing_ms) as f64;
        if anchors.last().map(|a| a.0 < n as f64).unwrap_or(true) {
            let lt = anchors.last().map(|a| a.1).unwrap_or(end_t);
            anchors.push((n as f64, end_t.max(lt)));
        }
        (0..=n)
            .map(|k| {
                let k = k as f64;
                let j = anchors.partition_point(|a| a.0 <= k).max(1) - 1;
                let (i0, t0) = anchors[j];
                match anchors.get(j + 1) {
                    Some(&(i1, t1)) if i1 > i0 => t0 + (t1 - t0) * (k - i0) / (i1 - i0),
                    _ => t0,
                }
            })
            .collect()
    }
}

/// Text of one LRC line with enhanced word stamps `<mm:ss.xx>` turned into (UTF-16 index, ms).
fn parse_words(rest: &str, offset: i64) -> (String, Vec<(u32, i64)>) {
    let mut out = String::new();
    let mut stamps = Vec::new();
    let mut pending_space = false;
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '<' {
            let tag: String = chars.by_ref().take_while(|c| *c != '>').collect();
            if let Some(t) = parse_ts(&tag) {
                // Points at the start of the next word.
                let idx = out.encode_utf16().count() + usize::from(pending_space && !out.is_empty());
                stamps.push((idx as u32, t - offset));
            }
            continue;
        }
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    let len = out.encode_utf16().count() as u32;
    for s in &mut stamps {
        s.0 = s.0.min(len);
    }
    (out, stamps)
}

#[derive(Clone, Debug)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    /// Median distance between line starts – a cheap tempo proxy.
    pub median_line_ms: i64,
}

impl Lyrics {
    /// Index of the line whose (start - lead) is <= t.
    pub fn index_at(&self, t: i64, lead: i64) -> Option<usize> {
        let n = self.lines.partition_point(|l| l.start_ms - lead <= t);
        if n == 0 { None } else { Some(n - 1) }
    }
}

const VOWELS: &str = "aeiouyäöüàáâãåæèéêëìíîïòóôõøùúûüÿœ";

fn word_syllables(word: &str) -> f32 {
    let mut count = 0u32;
    let mut prev_vowel = false;
    let mut has_alnum = false;
    for c in word.chars().flat_map(|c| c.to_lowercase()) {
        if c.is_alphanumeric() {
            has_alnum = true;
        }
        let v = VOWELS.contains(c);
        if v && !prev_vowel {
            count += 1;
        }
        prev_vowel = v;
    }
    if !has_alnum {
        0.0
    } else {
        count.max(1) as f32
    }
}

/// Distributes syllable weight across UTF-16 units of a line.
fn weights(text: &str) -> (Vec<u16>, Vec<f32>, f32) {
    let mut utf16 = Vec::new();
    let mut per_unit: Vec<f32> = Vec::new();
    let mut total_syll = 0.0;
    let mut i = 0;
    let chars: Vec<char> = text.chars().collect();
    while i < chars.len() {
        if chars[i].is_whitespace() {
            let mut buf = [0u16; 2];
            for u in chars[i].encode_utf16(&mut buf) {
                utf16.push(*u);
                per_unit.push(0.06);
            }
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        let syl = word_syllables(&word);
        total_syll += syl;
        let units: usize = chars[start..i].iter().map(|c| c.len_utf16()).sum();
        let w = if units > 0 { syl.max(0.15) / units as f32 } else { 0.0 };
        for c in &chars[start..i] {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                utf16.push(*u);
                per_unit.push(w);
            }
        }
    }
    let mut cum = Vec::with_capacity(per_unit.len() + 1);
    let mut acc = 0.0;
    cum.push(0.0);
    for w in per_unit {
        acc += w;
        cum.push(acc);
    }
    (utf16, cum, total_syll)
}

fn parse_ts(s: &str) -> Option<i64> {
    // mm:ss(.xx|.xxx) or mm:ss:xx
    let s = s.trim();
    let (m, rest) = s.split_once(':')?;
    let m: i64 = m.trim().parse().ok()?;
    let (sec, frac) = match rest.find(['.', ':']) {
        Some(p) => (&rest[..p], &rest[p + 1..]),
        None => (rest, ""),
    };
    let sec: i64 = sec.trim().parse().ok()?;
    let frac_ms = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            0
        } else {
            let v: i64 = digits.parse().ok()?;
            match digits.len() {
                1 => v * 100,
                2 => v * 10,
                3 => v,
                n => v / 10i64.pow(n as u32 - 3),
            }
        }
    };
    Some(m * 60_000 + sec * 1000 + frac_ms)
}

pub fn parse_lrc(src: &str, duration_ms: i64) -> Option<Lyrics> {
    let mut entries: Vec<(i64, String, Vec<(u32, i64)>)> = Vec::new();
    let mut offset = 0i64;
    for raw in src.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else { break };
            let tag = &rest[1..close];
            if let Some(v) = tag.strip_prefix("offset:") {
                offset = v.trim().parse().unwrap_or(0);
            } else if let Some(t) = parse_ts(tag) {
                stamps.push(t);
            }
            rest = rest[close + 1..].trim_start();
        }
        if stamps.is_empty() {
            continue;
        }
        // Enhanced LRC: word stamps like <00:12.34> give exact word timing.
        let (text, words) = parse_words(rest, 0);
        for t in stamps {
            let shift = |w: &Vec<(u32, i64)>| w.iter().map(|(i, wt)| (*i, wt - offset)).collect::<Vec<_>>();
            entries.push((t - offset, text.clone(), shift(&words)));
        }
    }
    if entries.is_empty() {
        return None;
    }
    entries.sort_by_key(|e| e.0);

    let is_break = |t: &str| {
        let t = t.trim();
        t.is_empty() || t.chars().all(|c| !c.is_alphanumeric())
    };

    let mut lines = Vec::new();
    for (i, (start, text, words)) in entries.iter().enumerate() {
        if is_break(text) {
            continue;
        }
        let end = entries.get(i + 1).map(|e| e.0).unwrap_or(*start + 6000);
        let end = if duration_ms > 0 { end.min(duration_ms.max(*start + 500)) } else { end };
        let (utf16, cum, syl) = weights(text);
        let dur = (end - start).max(200);
        let natural = (syl * 420.0 + 300.0) as i64;
        let mut sing = ((dur as f32 * 0.92) as i64).min(natural).max(200);
        // Word stamps: singing lasts until the last stamp (an end stamp), or a bit after the last word starts.
        let words: Vec<(u32, i64)> = words.iter().copied().filter(|(_, t)| *t >= *start - 50).collect();
        if let Some(&(li, lt)) = words.last() {
            let tail = if li as usize >= utf16.len() { 0 } else { 450 };
            sing = (lt - start + tail).clamp(150, (end - start).max(150));
        }
        lines.push(Line {
            start_ms: *start,
            end_ms: end,
            text: text.clone(),
            utf16,
            cum,
            sing_ms: sing,
            hide_at: None,
            word_ms: words,
        });
    }
    if lines.is_empty() {
        return None;
    }
    // Long gaps: fade the sentence out on its own instead of holding it through the pause.
    for i in 0..lines.len() {
        let sung_end = lines[i].start_ms + lines[i].sing_ms;
        let next_start = lines.get(i + 1).map(|l| l.start_ms).unwrap_or(i64::MAX / 4);
        if next_start - sung_end > 3500 {
            lines[i].hide_at = Some(sung_end + 1500);
        }
    }
    let mut gaps: Vec<i64> = lines.windows(2).map(|w| w[1].start_ms - w[0].start_ms).collect();
    gaps.sort_unstable();
    let median = gaps.get(gaps.len() / 2).copied().unwrap_or(3000);
    Some(Lyrics { lines, median_line_ms: median })
}

// ---------------------------------------------------------------------------
// Lookup

#[derive(Clone, Debug)]
pub struct Request {
    pub key: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
}

/// Bump when the lookup logic improves, so old "not found" entries are retried.
const CACHE_VERSION: u32 = 3;

#[derive(Serialize, Deserialize)]
struct CacheEntry {
    synced: Option<String>,
    instrumental: bool,
    fetched: u64,
    /// Original duration / track duration (1.0 = same speed, >1 = track is sped up).
    #[serde(default = "one")]
    rate: f64,
    #[serde(default)]
    v: u32,
    /// Lyrics without timing (for syncing by hand).
    #[serde(default)]
    plain: Option<String>,
}

fn one() -> f64 {
    1.0
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn cache_file(req: &Request) -> PathBuf {
    let k = format!("{}\u{1}{}\u{1}{}", req.artist.to_lowercase(), req.title.to_lowercase(), req.duration_ms / 1000);
    config::cache_dir().join(format!("{:016x}.json", fnv(&k)))
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn local_lrc(req: &Request) -> Option<String> {
    let dir = config::lrc_dir();
    let want_full = norm(&format!("{} - {}", req.artist, req.title));
    let first_artist = req.artist.split([',', '&']).next().unwrap_or("").trim().to_string();
    let want_first = norm(&format!("{} - {}", first_artist, req.title));
    let want_title = norm(&req.title);
    let mut title_only = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if !p.extension().map(|x| x.eq_ignore_ascii_case("lrc")).unwrap_or(false) {
            continue;
        }
        let stem = norm(&p.file_stem()?.to_string_lossy());
        if stem == want_full || stem == want_first {
            return std::fs::read_to_string(&p).ok();
        }
        if stem == want_title {
            title_only = Some(p);
        }
    }
    title_only.and_then(|p| std::fs::read_to_string(p).ok())
}

fn url_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

fn http_get(url: &str) -> Option<(u16, String)> {
    use windows::core::HSTRING;
    use windows::Foundation::Uri;
    use windows::Web::Http::HttpClient;
    let client = HttpClient::new().ok()?;
    if let Ok(h) = client.DefaultRequestHeaders() {
        let _ = h.UserAgent().and_then(|ua| ua.TryParseAdd(&HSTRING::from("Lyrica/0.1 (lyrics overlay)")));
    }
    let uri = Uri::CreateUri(&HSTRING::from(url)).ok()?;
    let resp = client.GetAsync(&uri).ok()?.join().ok()?;
    let status = resp.StatusCode().ok()?.0 as u16;
    let body = resp.Content().ok()?.ReadAsStringAsync().ok()?.join().ok()?;
    Some((status, body.to_string()))
}

/// Strip Spotify-style suffixes: " - Remastered 2011", " (feat. X)", " - Radio Edit".
fn clean_title(t: &str) -> String {
    let mut s = t.to_string();
    if let Some(p) = s.find(" - ") {
        s.truncate(p);
    }
    for pat in ["(feat", "(Feat", "(with", "(With", "[feat", "(ft.", "(Ft."] {
        if let Some(p) = s.find(pat) {
            s.truncate(p);
        }
    }
    s.trim().to_string()
}

enum Found {
    /// Synced LRC plus playback-rate factor (see `CacheEntry::rate`).
    Synced(String, f64),
    Instrumental,
    Nothing,
}

fn remember_plain(v: &serde_json::Value, plain: &mut Option<String>) {
    if plain.is_none() {
        if let Some(p) = v.get("plainLyrics").and_then(|x| x.as_str()) {
            if !p.trim().is_empty() {
                *plain = Some(p.to_string());
            }
        }
    }
}

fn pick(v: &serde_json::Value) -> Found {
    if v.get("instrumental").and_then(|x| x.as_bool()).unwrap_or(false) {
        return Found::Instrumental;
    }
    match v.get("syncedLyrics").and_then(|x| x.as_str()) {
        Some(s) if !s.trim().is_empty() => Found::Synced(s.to_string(), 1.0),
        _ => Found::Nothing,
    }
}

fn lrclib(req: &Request, plain: &mut Option<String>) -> Option<Found> {
    let dur_s = (req.duration_ms as f64 / 1000.0).round() as i64;
    let base = "https://lrclib.net/api";
    let mut any_response = false;
    // 1) exact lookup (LRCLIB itself matches duration within ±2 s)
    let url = format!(
        "{base}/get?artist_name={}&track_name={}&album_name={}&duration={}",
        url_encode(&req.artist),
        url_encode(&req.title),
        url_encode(&req.album),
        dur_s
    );
    if let Some((status, body)) = http_get(&url) {
        any_response = true;
        if status == 200 {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                remember_plain(&v, plain);
                match pick(&v) {
                    Found::Nothing => {}
                    f => return Some(f),
                }
            }
        }
    }
    // 2) search, accept only duration within ±2 s
    let first_artist = req.artist.split([',', '&']).next().unwrap_or("").trim().to_string();
    for (title, artist) in [
        (req.title.clone(), req.artist.clone()),
        (clean_title(&req.title), first_artist.clone()),
    ] {
        let url = format!(
            "{base}/search?track_name={}&artist_name={}",
            url_encode(&title),
            url_encode(&artist)
        );
        let Some((status, body)) = http_get(&url) else { continue };
        any_response = true;
        if status != 200 {
            continue;
        }
        let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&body) else { continue };
        let mut instrumental = false;
        for it in &items {
            let d = it.get("duration").and_then(|x| x.as_f64()).unwrap_or(-100.0);
            if (d - req.duration_ms as f64 / 1000.0).abs() > 2.0 {
                continue;
            }
            remember_plain(it, plain);
            match pick(it) {
                Found::Synced(s, r) => return Some(Found::Synced(s, r)),
                Found::Instrumental => instrumental = true,
                Found::Nothing => {}
            }
        }
        if instrumental {
            return Some(Found::Instrumental);
        }
        // Same title and artist but a slightly different file (other outro, re-upload).
        for it in &items {
            let d = it.get("duration").and_then(|x| x.as_f64()).unwrap_or(-100.0);
            let same_title = norm(it.get("trackName").and_then(|x| x.as_str()).unwrap_or("")) == norm(&title);
            let same_artist = norm(it.get("artistName").and_then(|x| x.as_str()).unwrap_or("")) == norm(&artist);
            if same_title && same_artist && (d - req.duration_ms as f64 / 1000.0).abs() <= 8.0 {
                if let Found::Synced(s, _) = pick(it) {
                    return Some(Found::Synced(s, 1.0));
                }
            }
        }
    }
    // 3) Nightcore / sped up / slowed: find the original and rescale its timestamps.
    if let Some((clean, kind)) = variant(&req.title, &req.artist) {
        match variant_search(req, &clean, kind) {
            Some(f) => return Some(f),
            None => {}
        }
    }
    if any_response { Some(Found::Nothing) } else { None }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Variant {
    Fast,
    Slow,
}

const FAST_WORDS: &[&str] = &["nightcore", "sped up", "sped-up", "spedup", "speed up", "speedup", "speed-up", "sped"];
const SLOW_WORDS: &[&str] = &["slowed", "reverb", "slow+reverb"];

/// Detects tempo-edited versions and returns the title without the edit markers.
fn variant(title: &str, artist: &str) -> Option<(String, Variant)> {
    let lt = title.to_lowercase();
    let la = artist.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lt.contains(w) || la.contains(w));
    let kind = if has(FAST_WORDS) {
        Variant::Fast
    } else if lt.contains("slowed") || la.contains("slowed") {
        Variant::Slow
    } else {
        return None;
    };
    // Drop bracket groups and " - " segments that carry a marker, then the markers themselves.
    let mut out = String::new();
    let mut depth = 0;
    let mut group = String::new();
    for c in title.chars() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                group.clear();
            }
            ')' | ']' | '}' if depth > 0 => {
                depth -= 1;
                let g = group.to_lowercase();
                if !FAST_WORDS.iter().chain(SLOW_WORDS).any(|w| g.contains(w)) && !g.contains("feat") && !g.contains("ft.") {
                    out.push_str(&format!(" ({group})"));
                }
                group.clear();
            }
            _ if depth > 0 => group.push(c),
            _ => out.push(c),
        }
    }
    let parts: Vec<&str> = out.split(" - ").collect();
    let kept: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|p| {
            let l = p.to_lowercase();
            !FAST_WORDS.iter().chain(SLOW_WORDS).any(|w| l.contains(w)) && !l.contains("version") && !l.contains("remix")
        })
        .collect();
    let mut clean = kept.first().copied().unwrap_or("").to_string();
    for w in FAST_WORDS.iter().chain(SLOW_WORDS) {
        let lc = clean.to_lowercase();
        if let Some(p) = lc.find(w) {
            clean.replace_range(p..p + w.len(), "");
        }
    }
    let clean = clean.trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '+' || c == '&').to_string();
    if clean.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return None;
    }
    Some((clean, kind))
}

fn variant_search(req: &Request, clean: &str, kind: Variant) -> Option<Found> {
    let url = format!("https://lrclib.net/api/search?track_name={}", url_encode(clean));
    let (status, body) = http_get(&url)?;
    if status != 200 {
        return None;
    }
    let serde_json::Value::Array(items) = serde_json::from_str::<serde_json::Value>(&body).ok()? else { return None };
    let track_s = req.duration_ms as f64 / 1000.0;
    if track_s < 30.0 {
        return None;
    }
    let (lo, hi, typical) = match kind {
        Variant::Fast => (1.05, 1.6, 1.25),
        Variant::Slow => (0.55, 0.96, 0.8),
    };
    let context = norm(&format!("{} {} {}", req.title, req.artist, req.album));
    // (artist, rate, lyrics, named_in_context)
    let mut cands: Vec<(String, f64, String, bool)> = Vec::new();
    for it in &items {
        if norm(it.get("trackName").and_then(|x| x.as_str()).unwrap_or("")) != norm(clean) {
            continue;
        }
        let d = it.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let rate = d / track_s;
        if !(lo..=hi).contains(&rate) {
            continue;
        }
        let Found::Synced(lrc, _) = pick(it) else { continue };
        let artist = norm(it.get("artistName").and_then(|x| x.as_str()).unwrap_or(""));
        if artist.is_empty() {
            continue;
        }
        let named = artist.len() >= 3 && context.contains(&artist);
        cands.push((artist, rate, lrc, named));
    }
    let best_of = |v: Vec<&(String, f64, String, bool)>| -> Option<Found> {
        let b = v.into_iter().min_by(|a, b| (a.1 - typical).abs().partial_cmp(&(b.1 - typical).abs()).unwrap())?;
        crate::log(&format!("lyrics: tempo variant -> original by {} at rate {:.3}", b.0, b.1));
        Some(Found::Synced(b.2.clone(), b.1))
    };
    // Original artist mentioned in title/artist/album: trust it.
    let named: Vec<_> = cands.iter().filter(|c| c.3).collect();
    if !named.is_empty() {
        return best_of(named);
    }
    // Otherwise only if exactly one artist fits – never guess between different songs.
    let mut artists: Vec<&str> = cands.iter().map(|c| c.0.as_str()).collect();
    artists.sort_unstable();
    artists.dedup();
    if artists.len() == 1 {
        return best_of(cands.iter().collect());
    }
    None
}

/// Blocking lookup: local .lrc > cache > LRCLIB. Returns None if nothing usable.
pub const DEMO_LRC: &str = "[00:01.00]Lyrica zeigt dir jeden Satz genau im Takt
[00:04.20]Und das was gerade klingt wird langsam hell
[00:07.60]Verteilt auf deinem Bildschirm, mal hier mal dort
[00:11.00]
[00:15.50]Nach der Pause kommt der nächste Satz zurück
[00:19.00]Ein ganz besonders langer Satz der zeigt wie Lyrica umbricht wenn der Platz in einer Zeile nicht mehr reicht
[00:25.00]Kurz
[00:27.00]Ende der Demo
";

/// Parses LRC written for a song `rate` times as long as this track and maps it to track time.
fn parse_scaled(src: &str, duration_ms: i64, rate: f64) -> Option<Lyrics> {
    let rate = if rate.is_finite() && rate > 0.1 { rate } else { 1.0 };
    let mut ly = parse_lrc(src, (duration_ms as f64 * rate) as i64)?;
    if (rate - 1.0).abs() > 1e-3 {
        let f = |v: i64| (v as f64 / rate).round() as i64;
        for l in &mut ly.lines {
            l.start_ms = f(l.start_ms);
            l.end_ms = f(l.end_ms);
            l.sing_ms = f(l.sing_ms).max(150);
            l.hide_at = l.hide_at.map(f);
            for w in &mut l.word_ms {
                w.1 = f(w.1);
            }
        }
        ly.median_line_ms = f(ly.median_line_ms);
    }
    Some(ly)
}

/// Result of a lookup: timed lyrics if any, and the plain lines (for syncing by hand).
pub struct Lookup {
    pub lyrics: Option<Lyrics>,
    pub plain: Vec<String>,
}

pub fn plain_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| {
            // Drop LRC tags if a timed text is used as plain text.
            let mut r = l.trim();
            while r.starts_with('[') {
                match r.find(']') {
                    Some(c) => r = r[c + 1..].trim_start(),
                    None => break,
                }
            }
            parse_words(r, 0).0
        })
        .filter(|l| l.chars().any(|c| c.is_alphanumeric()))
        .collect()
}

/// Blocking lookup: local .lrc > cache > LRCLIB.
pub fn lookup(req: &Request) -> Lookup {
    let done = |lyrics: Option<Lyrics>, plain: Option<&str>| {
        let plain = match (&lyrics, plain) {
            (Some(l), _) => l.lines.iter().map(|x| x.text.clone()).collect(),
            (None, Some(p)) => plain_lines(p),
            _ => Vec::new(),
        };
        Lookup { lyrics, plain }
    };
    if req.artist == "Lyrica" && req.title == "Demo" {
        return done(parse_lrc(DEMO_LRC, req.duration_ms), None);
    }
    if let Some(src) = local_lrc(req) {
        crate::log(&format!("lyrics: local lrc for {}", req.key));
        return done(parse_lrc(&src, req.duration_ms), Some(&src));
    }
    let cf = cache_file(req);
    if let Ok(s) = std::fs::read_to_string(&cf) {
        if let Ok(e) = serde_json::from_str::<CacheEntry>(&s) {
            let fresh_negative = e.synced.is_none()
                && !e.instrumental
                && e.v >= CACHE_VERSION
                && unix_now().saturating_sub(e.fetched) < 3 * 86400;
            if e.synced.is_some() || e.instrumental || fresh_negative {
                crate::log(&format!("lyrics: cache hit for {}", req.key));
                let ly = e.synced.as_ref().and_then(|s| parse_scaled(s, req.duration_ms, e.rate));
                return done(ly, e.plain.as_deref());
            }
        }
    }
    let mut plain: Option<String> = None;
    let found = lrclib(req, &mut plain);
    let now = unix_now();
    let entry = match &found {
        Some(Found::Synced(s, r)) => Some(CacheEntry { synced: Some(s.clone()), instrumental: false, fetched: now, rate: *r, v: CACHE_VERSION, plain: plain.clone() }),
        Some(Found::Instrumental) => Some(CacheEntry { synced: None, instrumental: true, fetched: now, rate: 1.0, v: CACHE_VERSION, plain: None }),
        Some(Found::Nothing) => Some(CacheEntry { synced: None, instrumental: false, fetched: now, rate: 1.0, v: CACHE_VERSION, plain: plain.clone() }),
        None => None, // offline: do not poison the cache
    };
    if let Some(e) = entry {
        if let Ok(j) = serde_json::to_string(&e) {
            let _ = std::fs::write(&cf, j);
        }
    }
    crate::log(&format!(
        "lyrics: lrclib for {} -> {}{}",
        req.key,
        match &found {
            Some(Found::Synced(_, r)) if (*r - 1.0).abs() > 1e-3 => "synced (tempo variant)",
            Some(Found::Synced(_, _)) => "synced",
            Some(Found::Instrumental) => "instrumental",
            Some(Found::Nothing) => "none",
            None => "offline",
        },
        if plain.is_some() { ", plain text available" } else { "" }
    ));
    match found {
        Some(Found::Synced(s, r)) => done(parse_scaled(&s, req.duration_ms, r), plain.as_deref()),
        _ => done(None, plain.as_deref()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_lrc() {
        let l = parse_lrc("[ar:x]\n[00:01.00]Hallo Welt\n[00:03.50]\n[00:10.00]Zweite Zeile hier\n", 20_000).unwrap();
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].start_ms, 1000);
        assert_eq!(l.lines[0].end_ms, 3500);
        assert_eq!(l.lines[1].start_ms, 10_000);
        assert!(l.lines[0].sing_ms <= 2500);
        assert_eq!(l.index_at(500, 300), None);
        assert_eq!(l.index_at(800, 300), Some(0));
        assert_eq!(l.index_at(9800, 300), Some(1));
    }

    #[test]
    fn syllables() {
        assert_eq!(word_syllables("Hallo"), 2.0);
        assert_eq!(word_syllables("Strength"), 1.0);
        assert_eq!(word_syllables("Schönheit"), 2.0);
        assert_eq!(word_syllables("..."), 0.0);
    }

    /// Network test against LRCLIB: `cargo test -- --ignored`
    #[test]
    #[ignore]
    fn lrclib_live() {
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
        }
        let req = Request {
            key: "test".into(),
            title: "Bohemian Rhapsody - Remastered 2011".into(),
            artist: "Queen".into(),
            album: "A Night At The Opera (2011 Remaster)".into(),
            duration_ms: 354_320,
        };
        let found = lrclib(&req, &mut None);
        match found {
            Some(Found::Synced(s, _)) => {
                let l = parse_lrc(&s, req.duration_ms).unwrap();
                assert!(l.lines.len() > 20, "lines: {}", l.lines.len());
            }
            _ => panic!("no synced lyrics"),
        }
    }

    #[test]
    fn detects_tempo_variants() {
        assert_eq!(variant("eigtheen (nightcore)", "PAYWALL"), Some(("eigtheen".into(), Variant::Fast)));
        assert_eq!(
            variant("all the things she said - nightcore - sped up", "velours"),
            Some(("all the things she said".into(), Variant::Fast))
        );
        assert_eq!(variant("Snowfall (slowed + reverb)", "x"), Some(("Snowfall".into(), Variant::Slow)));
        assert_eq!(variant("Bohemian Rhapsody - Remastered 2011", "Queen"), None);
        assert_eq!(variant("Monster (feat. X) [Sped Up]", "Y"), Some(("Monster".into(), Variant::Fast)));
    }

    #[test]
    fn scales_timestamps() {
        // Original 100 s song, track sped up to 80 s -> rate 1.25.
        let l = parse_scaled("[00:10.00]Eins zwei\n[00:50.00]Drei\n", 80_000, 1.25).unwrap();
        assert_eq!(l.lines[0].start_ms, 8_000);
        assert_eq!(l.lines[1].start_ms, 40_000);
    }

    /// Network: the nightcore track from the log.
    #[test]
    #[ignore]
    fn lrclib_nightcore_live() {
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
        }
        let req = Request { key: "t".into(), title: "eigtheen (nightcore)".into(), artist: "PAYWALL".into(), album: String::new(), duration_ms: 179_563 };
        assert!(matches!(lrclib(&req, &mut None), Some(Found::Synced(_, _))));
    }

    /// Network: a sped-up version whose original artist is known.
    #[test]
    #[ignore]
    fn lrclib_sped_up_live() {
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
        }
        let req = Request { key: "t".into(), title: "bad guy (sped up)".into(), artist: "Billie Eilish".into(), album: String::new(), duration_ms: 155_000 };
        match lrclib(&req, &mut None) {
            Some(Found::Synced(_, r)) => assert!(r > 1.15 && r < 1.35, "rate {r}"),
            _ => panic!("not found"),
        }
    }

    #[test]
    fn uses_word_stamps() {
        let l = parse_lrc("[00:10.00]<00:10.00>Eins <00:11.00>zwei <00:13.00>drei <00:14.00>
[00:20.00]x
", 30_000).unwrap();
        let line = &l.lines[0];
        assert_eq!(line.text, "Eins zwei drei");
        assert_eq!(line.word_ms, vec![(0, 10_000), (5, 11_000), (10, 13_000), (14, 14_000)]);
        let t = line.char_times();
        assert_eq!(t.len(), 15);
        assert_eq!(t[0] as i64, 10_000);
        assert_eq!(t[5] as i64, 11_000);
        assert_eq!(t[10] as i64, 13_000);
        assert_eq!(t[14] as i64, 14_000);
        assert_eq!(line.sing_ms, 4_000);
    }

    #[test]
    fn long_gap_hides() {
        let l = parse_lrc("[00:01.00]Eins\n[00:20.00]Zwei\n", 30_000).unwrap();
        assert!(l.lines[0].hide_at.is_some());
    }
}
