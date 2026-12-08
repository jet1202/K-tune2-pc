//! Lyrics from several providers, tried in the user's order:
//! LRCLIB (lrclib.net), YouTube Music, lrc.red and KuGou. LRC (time-synced) lyrics are
//! parsed into timed lines so the panel can follow the song.

use crate::resolver::SongRef;
use crate::worker::{Poster, UiMsg};
use crate::ytm::{normalize, Client};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Seconds from the start; negative for unsynced lyrics.
    pub time: f64,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub synced: bool,
    /// Provider shown under the lyrics, e.g. "LRCLIB（同期）".
    pub source: String,
}

#[cfg(test)]
const KNOWN: [&str; 4] = ["lrclib", "ytm", "lrcred", "kugou"];

pub fn source_name(id: &str) -> &'static str {
    match id {
        "lrclib" => "LRCLIB",
        "ytm" => "YouTube Music",
        "lrcred" => "lrc.red",
        "kugou" => "KuGou",
        _ => "?",
    }
}

pub fn source_desc(id: &str) -> String {
    match id {
        "lrclib" => tr!("オープンな歌詞データベース。同期歌詞が多い", "Open lyrics database, many synced lyrics", "قاعدة بيانات مفتوحة للكلمات، فيها كثير من الكلمات المتزامنة", "Malfermita kantoteksta datumbazo, kun multaj sinkronigitaj tekstoj"),
        "ytm" => tr!("YouTube Music の歌詞（同期なし）", "Lyrics from YouTube Music (not synced)", "كلمات من YouTube Music (غير متزامنة)", "Kantotekstoj el YouTube Music (nesinkronigitaj)"),
        "lrc.red" | "lrcred" => tr!("同期歌詞の検索サービス", "Synced lyrics search service", "خدمة بحث عن الكلمات المتزامنة", "Serĉservo por sinkronigitaj kantotekstoj"),
        "kugou" => tr!("中国の音楽サービス。同期歌詞あり", "Chinese music service, with synced lyrics", "خدمة موسيقى صينية، مع كلمات متزامنة", "Ĉina muzikservo, kun sinkronigitaj kantotekstoj"),
        _ => String::new(),
    }
}

/// Fetches on a new thread and posts `UiMsg::Lyrics` (possibly twice: plain lyrics first,
/// then synced ones from a lower-priority provider when `prefer_synced`).
pub fn spawn(song: SongRef, ids: Vec<String>, prefer_synced: bool, post: Poster) {
    std::thread::spawn(move || {
        let mut posted = false;
        let last = fetch(&ids, &song, prefer_synced, &mut |l| {
            post(UiMsg::Lyrics { video_id: song.video_id.clone(), lyrics: Some(l.clone()) });
            posted = true;
        });
        if !posted {
            post(UiMsg::Lyrics { video_id: song.video_id.clone(), lyrics: last });
        }
    });
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout(Duration::from_secs(12))
        .user_agent(concat!("K-tune/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn from_provider(agent: &ureq::Agent, id: &str, song: &SongRef) -> Option<Lyrics> {
    let lines = match id {
        "lrclib" => lrclib(agent, song),
        "ytm" => youtube_music(song),
        "lrcred" => lrcred(agent, song),
        "kugou" => kugou(agent, song),
        _ => None,
    }?;
    let lines: Vec<Line> = trim_blank(lines);
    if lines.iter().all(|l| l.text.trim().is_empty()) {
        return None;
    }
    let synced = lines.iter().any(|l| l.time >= 0.0);
    let name = source_name(id);
    Some(Lyrics { lines, synced, source: if synced { tr!("{name}（同期）", "{name} (synced)", "{name} (متزامنة)", "{name} (sinkronigita)") } else { name.to_string() } })
}

/// Lyrics in `ids` order. Without `prefer_synced` the first provider that has any lyrics
/// wins; with it, the first synced lyrics win and plain lyrics are only the fallback.
/// `found` is called for each better result as soon as it is known.
pub fn fetch(ids: &[String], song: &SongRef, prefer_synced: bool, found: &mut dyn FnMut(&Lyrics)) -> Option<Lyrics> {
    let agent = agent();
    let mut best: Option<Lyrics> = None;
    for id in ids {
        // YouTube Music never has synced lyrics: no need to ask once plain ones are known.
        if best.is_some() && id == "ytm" {
            continue;
        }
        let Some(l) = from_provider(&agent, id, song) else { continue };
        let done = l.synced || !prefer_synced;
        if best.is_none() || l.synced {
            found(&l);
            best = Some(l);
        }
        if done {
            break;
        }
    }
    best
}

fn trim_blank(mut lines: Vec<Line>) -> Vec<Line> {
    while lines.first().is_some_and(|l| l.text.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.text.trim().is_empty()) {
        lines.pop();
    }
    lines
}

fn plain(text: &str) -> Vec<Line> {
    text.lines().map(|l| Line { time: -1.0, text: l.trim_end().to_string() }).collect()
}

fn duration_ok(song: &SongRef, secs: f64, tolerance: f64) -> bool {
    song.duration <= 0.0 || secs <= 0.0 || (song.duration - secs).abs() <= tolerance
}

fn title_ok(song: &SongRef, title: &str) -> bool {
    let (a, b) = (normalize(&song.title), normalize(title));
    !a.is_empty() && !b.is_empty() && (a.contains(&b) || b.contains(&a))
}

fn artist_ok(song: &SongRef, artist: &str) -> bool {
    let first = song.artist.split(['、', ',', '&', '×']).next().unwrap_or(&song.artist);
    let (a, b) = (normalize(first), normalize(artist));
    a.is_empty() || (!b.is_empty() && (a.contains(&b) || b.contains(&a)))
}

/// Best candidate: title and length must match; the artist should, but its spelling may
/// differ between services, so a different artist is accepted only with a near-exact length.
fn choose<'a>(song: &SongRef, items: impl Iterator<Item = &'a Value>, title: &str, artist: &str, secs: impl Fn(&Value) -> f64) -> Option<&'a Value> {
    let ok: Vec<&Value> = items.filter(|h| title_ok(song, h[title].as_str().unwrap_or_default()) && duration_ok(song, secs(h), 5.0)).collect();
    ok.iter()
        .find(|h| artist_ok(song, h[artist].as_str().unwrap_or_default()))
        .or_else(|| ok.iter().find(|h| song.duration > 0.0 && duration_ok(song, secs(h), 1.5) && secs(h) > 0.0))
        .copied()
}

fn get_json(req: ureq::Request) -> Option<Value> {
    req.call().ok()?.into_json::<Value>().ok()
}

// ---------------------------------------------------------------- providers

fn lrclib(agent: &ureq::Agent, song: &SongRef) -> Option<Vec<Line>> {
    let pick = |v: &Value| -> Option<Vec<Line>> {
        if let Some(s) = v["syncedLyrics"].as_str().filter(|s| !s.trim().is_empty()) {
            let lines = parse_lrc(s);
            if !lines.is_empty() {
                return Some(lines);
            }
        }
        v["plainLyrics"].as_str().filter(|s| !s.trim().is_empty()).map(plain)
    };
    // Exact lookup first (needs album and duration), then a search.
    if !song.album.is_empty() && song.duration > 0.0 {
        let req = agent
            .get("https://lrclib.net/api/get")
            .query("track_name", &song.title)
            .query("artist_name", &song.artist)
            .query("album_name", &song.album)
            .query("duration", &format!("{:.0}", song.duration));
        if let Some(lines) = get_json(req).and_then(|v| pick(&v)) {
            return Some(lines);
        }
    }
    let req = agent.get("https://lrclib.net/api/search").query("track_name", &song.title).query("artist_name", &song.artist);
    let list = get_json(req)?;
    let all = list.as_array()?;
    let secs = |h: &Value| h["duration"].as_f64().unwrap_or(0.0);
    // Prefer a match with synced lyrics.
    let synced = all.iter().filter(|h| h["syncedLyrics"].as_str().is_some_and(|s| !s.trim().is_empty()));
    choose(song, synced, "trackName", "artistName", secs)
        .or_else(|| choose(song, all.iter(), "trackName", "artistName", secs))
        .and_then(pick)
}

fn youtube_music(song: &SongRef) -> Option<Vec<Line>> {
    let (text, _) = Client::anonymous().lyrics(&song.video_id).ok()??;
    Some(plain(&text))
}

fn lrcred(agent: &ureq::Agent, song: &SongRef) -> Option<Vec<Line>> {
    let q = format!("{} {}", song.title, song.artist);
    let v = get_json(agent.get("https://lrc.red/search.json").query("q", &q))
        .filter(|v| v["hits"].as_array().is_some_and(|a| !a.is_empty()))
        .or_else(|| get_json(agent.get("https://lrc.red/search.json").query("q", &song.title)))?;
    let hit = choose(song, v["hits"].as_array()?.iter().take(10), "title", "artist", |h| h["duration"].as_f64().unwrap_or(0.0))?;
    let isrc = hit["isrc"].as_str()?;
    if !isrc.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let text = agent.get(&format!("https://lrc.red/s/{isrc}.lrc")).call().ok()?.into_string().ok()?;
    let lines = parse_lrc(&text);
    (!lines.is_empty()).then_some(lines)
}

fn kugou(agent: &ureq::Agent, song: &SongRef) -> Option<Vec<Line>> {
    let keyword = format!("{} - {}", song.artist, song.title);
    let mut req = agent
        .get("http://lyrics.kugou.com/search")
        .query("ver", "1")
        .query("man", "yes")
        .query("client", "pc")
        .query("keyword", &keyword);
    if song.duration > 0.0 {
        req = req.query("duration", &format!("{:.0}", song.duration * 1000.0));
    }
    let v = get_json(req)?;
    let c = choose(song, v["candidates"].as_array()?.iter(), "song", "singer", |c| c["duration"].as_f64().unwrap_or(0.0) / 1000.0)?;
    let id = c["id"].as_str().map(String::from).or_else(|| c["id"].as_u64().map(|n| n.to_string()))?;
    let key = c["accesskey"].as_str()?;
    let d = get_json(
        agent
            .get("http://lyrics.kugou.com/download")
            .query("ver", "1")
            .query("client", "pc")
            .query("id", &id)
            .query("accesskey", key)
            .query("fmt", "lrc")
            .query("charset", "utf8"),
    )?;
    let text = String::from_utf8(base64_decode(d["content"].as_str()?)?).ok()?;
    let lines: Vec<Line> = parse_lrc(&text)
        .into_iter()
        // KuGou starts with "Title - Artist" and credit lines (词：/曲：).
        .filter(|l| !(l.time < 10.0 && (l.text.contains(" - ") || l.text.contains('：') || l.text.contains(':'))))
        .collect();
    (!lines.is_empty()).then_some(lines)
}

// ---------------------------------------------------------------- formats

/// Parses LRC: `[mm:ss.xx]text`, several time tags per line, `[offset:±ms]`, and strips
/// word timings (`<mm:ss.xx>`). Returns lines sorted by time; empty if nothing is timed.
pub fn parse_lrc(text: &str) -> Vec<Line> {
    let mut offset = 0.0;
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            let tag = &stripped[..end];
            if let Some(t) = parse_time(tag) {
                times.push(t);
            } else if let Some(o) = tag.strip_prefix("offset:") {
                offset = o.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            }
            rest = stripped[end + 1..].trim_start();
        }
        if times.is_empty() {
            continue;
        }
        let text = strip_word_times(rest);
        for t in times {
            out.push(Line { time: (t - offset).max(0.0), text: text.clone() });
        }
    }
    out.sort_by(|a, b| a.time.total_cmp(&b.time));
    out
}

/// "mm:ss", "mm:ss.xx" or "mm:ss:xx" → seconds.
fn parse_time(tag: &str) -> Option<f64> {
    let (m, s) = tag.split_once(':')?;
    let m: f64 = m.trim().parse().ok()?;
    let s = s.trim();
    let secs: f64 = match s.split_once(':') {
        Some((a, b)) => format!("{a}.{b}").parse().ok()?,
        None => s.parse().ok()?,
    };
    (m >= 0.0 && (0.0..60.0).contains(&secs)).then_some(m * 60.0 + secs)
}

fn strip_word_times(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        match rest[i..].find('>') {
            Some(j) if parse_time(&rest[i + 1..i + j]).is_some() => {
                out.push_str(&rest[..i]);
                rest = &rest[i + j + 1..];
            }
            _ => {
                out.push_str(&rest[..=i]);
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc() {
        let l = parse_lrc("[ti:x]\n[offset:500]\n[00:01.55]<00:01.55>終わりが <00:03.00>来たら\n[00:10.00][00:20.5]繰り返し\n[01:02:50]b\nnot timed");
        assert_eq!(l.len(), 4);
        assert_eq!(l[0].text, "終わりが 来たら");
        assert!((l[0].time - 1.05).abs() < 1e-6);
        assert_eq!(l[1].text, "繰り返し");
        assert!((l[3].time - 62.0).abs() < 1e-6);
        assert!(parse_lrc("just text\nno tags").is_empty());
    }

    #[test]
    fn b64() {
        assert_eq!(base64_decode("44GC44GE").unwrap(), "あい".as_bytes());
        assert_eq!(base64_decode("aGk=").unwrap(), b"hi");
    }

    #[test]
    #[ignore]
    fn live_providers() {
        let song = SongRef {
            video_id: "x8VYWazR5mE".into(),
            title: "ライラック".into(),
            artist: "Mrs. GREEN APPLE".into(),
            album: "ライラック".into(),
            duration: 288.0,
            audio: None,
        };
        for id in KNOWN {
            let t = std::time::Instant::now();
            let r = fetch(&[id.to_string()], &song, true, &mut |_| {});
            println!("{id}: {:?} in {:?} -> {:?}", r.as_ref().map(|l| (l.lines.len(), l.synced, l.source.clone())), t.elapsed(), r.as_ref().and_then(|l| l.lines.get(3)));
        }
    }
}
