//! Minimal YouTube Music InnerTube client (WEB_REMIX) using cookie authentication.

use crate::auth::{now_secs, CookieJar};
use serde_json::{json, Value};
use std::time::Duration;

const BASE: &str = "https://music.youtube.com/youtubei/v1/";
const ORIGIN: &str = "https://music.youtube.com";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0";
/// "Songs" filter for search (same value ytmusicapi uses).
const SEARCH_SONGS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";

#[derive(Clone, Debug)]
pub struct Thumb {
    pub url: String,
    pub width: u32,
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub browse_id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbs: Vec<Thumb>,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration: String,
    pub thumbs: Vec<Thumb>,
}

pub struct Client {
    agent: ureq::Agent,
    cookie: String,
    sapisid: String,
}

enum Cont {
    /// Legacy `nextContinuationData` – sent as query parameters.
    Next(String),
    /// `continuationCommand` – sent in the request body.
    Command(String),
}

impl Client {
    pub fn new(jar: &CookieJar) -> Result<Self, String> {
        let sapisid = jar.sapisid().ok_or(
            "Cookie に SAPISID（__Secure-3PAPISID）がありません。music.youtube.com にログインした状態のブラウザから取得してください。",
        )?;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(UA)
            .build();
        Ok(Client { agent, cookie: jar.header(), sapisid })
    }

    /// Client without login (public search / playlists only). Used by tests and demo mode.
    pub fn anonymous() -> Self {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).user_agent(UA).build();
        Client { agent, cookie: String::new(), sapisid: String::new() }
    }

    fn post(&self, endpoint: &str, mut body: Value, extra_query: &str) -> Result<Value, String> {
        body["context"] = context();
        let url = format!("{BASE}{endpoint}?alt=json&prettyPrint=false{extra_query}");
        let mut req = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Accept", "*/*")
            .set("Accept-Language", "ja,en;q=0.8")
            .set("Origin", ORIGIN)
            .set("X-Origin", ORIGIN)
            .set("Referer", "https://music.youtube.com/");
        if !self.sapisid.is_empty() {
            req = req
                .set("X-Goog-AuthUser", "0")
                .set("Cookie", &self.cookie)
                .set("Authorization", &auth_header(&self.sapisid));
        }
        let res = req.send_json(body);
        match res {
            Ok(r) => r.into_json::<Value>().map_err(|e| format!("応答を解析できません: {e}")),
            Err(ureq::Error::Status(401 | 403, _)) => {
                Err("認証に失敗しました。Cookie が無効か期限切れです。再ログインしてください。".into())
            }
            Err(ureq::Error::Status(code, r)) => {
                let body: String = r.into_string().unwrap_or_default().chars().take(160).collect();
                Err(format!("HTTP {code}: {body}"))
            }
            Err(e) => Err(format!("通信エラー: {e}")),
        }
    }

    /// Returns the account display name; fails when the cookies are not logged in.
    pub fn account_name(&self) -> Result<String, String> {
        let v = self.post("account/account_menu", json!({}), "")?;
        let hdr = find_key(&v, "activeAccountHeaderRenderer")
            .ok_or("ログインできませんでした（Cookie が無効か期限切れです）。")?;
        let name = runs_text(&hdr["accountName"]);
        Ok(if name.is_empty() { "YouTube Music".into() } else { name })
    }

    pub fn library_playlists(&self) -> Result<Vec<Playlist>, String> {
        let mut v = self.post("browse", json!({ "browseId": "FEmusic_liked_playlists" }), "")?;
        let mut out: Vec<Playlist> = Vec::new();
        for _ in 0..20 {
            let before = out.len();
            let mut nodes = Vec::new();
            collect_key(&v, "musicTwoRowItemRenderer", &mut nodes);
            for n in nodes {
                if let Some(p) = parse_playlist(n) {
                    if !out.iter().any(|o| o.browse_id == p.browse_id) {
                        out.push(p);
                    }
                }
            }
            if out.len() == before && before > 0 {
                break;
            }
            v = match self.next_page(&v)? {
                Some(next) => next,
                None => break,
            };
        }
        if !out.iter().any(|p| p.browse_id == "VLLM") {
            out.insert(
                0,
                Playlist { browse_id: "VLLM".into(), title: "高く評価した曲".into(), subtitle: "自動プレイリスト".into(), thumbs: vec![] },
            );
        }
        Ok(out)
    }

    pub fn playlist_tracks(&self, browse_id: &str) -> Result<Vec<Track>, String> {
        let first = self.post("browse", json!({ "browseId": browse_id }), "")?;
        let shelf = find_key(&first, "musicPlaylistShelfRenderer")
            .or_else(|| find_key(&first, "musicShelfRenderer"))
            .unwrap_or(&first);
        let mut tracks = Vec::new();
        collect_tracks(shelf, &mut tracks);
        let mut page = self.next_page(shelf)?;
        // Up to ~5000 tracks; each page has ~100 items.
        for _ in 0..50 {
            let Some(v) = page else { break };
            let before = tracks.len();
            collect_tracks(&v, &mut tracks);
            if tracks.len() == before {
                break;
            }
            page = self.next_page(&v)?;
        }
        Ok(tracks)
    }

    pub fn search_songs(&self, query: &str) -> Result<Vec<Track>, String> {
        let v = self.post("search", json!({ "query": query, "params": SEARCH_SONGS }), "")?;
        let mut tracks = Vec::new();
        collect_tracks(&v, &mut tracks);
        Ok(tracks)
    }

    fn next_page(&self, v: &Value) -> Result<Option<Value>, String> {
        match find_continuation(v) {
            Some(Cont::Next(t)) => {
                let q = format!("&ctoken={t}&continuation={t}&type=next");
                self.post("browse", json!({}), &q).map(Some)
            }
            Some(Cont::Command(t)) => self.post("browse", json!({ "continuation": t }), "").map(Some),
            None => Ok(None),
        }
    }
}

fn context() -> Value {
    let (y, m, d) = civil_from_days(now_secs().div_euclid(86400));
    json!({
        "client": {
            "clientName": "WEB_REMIX",
            "clientVersion": format!("1.{y:04}{m:02}{d:02}.01.00"),
            "hl": "ja",
            "gl": "JP"
        },
        "user": {}
    })
}

fn auth_header(sapisid: &str) -> String {
    let ts = now_secs();
    let mut h = sha1_smol::Sha1::new();
    h.update(format!("{ts} {sapisid} {ORIGIN}").as_bytes());
    format!("SAPISIDHASH {ts}_{}", h.digest())
}

/// Days since 1970-01-01 -> (year, month, day). (H. Hinnant's algorithm)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe as i64 + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

// ---------------------------------------------------------------- JSON helpers

fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|c| find_key(c, key))),
        Value::Array(a) => a.iter().find_map(|c| find_key(c, key)),
        _ => None,
    }
}

fn collect_key<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(m) => {
            for (k, c) in m {
                if k == key {
                    out.push(c);
                } else {
                    collect_key(c, key, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|c| collect_key(c, key, out)),
        _ => {}
    }
}

fn find_continuation(v: &Value) -> Option<Cont> {
    if let Some(t) = find_key(v, "nextContinuationData").and_then(|n| n["continuation"].as_str()) {
        return Some(Cont::Next(t.to_string()));
    }
    let mut cmds = Vec::new();
    collect_key(v, "continuationItemRenderer", &mut cmds);
    cmds.iter()
        .find_map(|c| find_key(c, "continuationCommand").and_then(|n| n["token"].as_str()))
        .map(|t| Cont::Command(t.to_string()))
}

fn runs_text(v: &Value) -> String {
    if let Some(runs) = v["runs"].as_array() {
        runs.iter().filter_map(|r| r["text"].as_str()).collect()
    } else {
        v["simpleText"].as_str().unwrap_or_default().to_string()
    }
}

fn thumbs_of(v: &Value) -> Vec<Thumb> {
    let list = find_key(v, "musicThumbnailRenderer")
        .map(|t| &t["thumbnail"]["thumbnails"])
        .and_then(Value::as_array);
    list.map(|a| {
        a.iter()
            .filter_map(|t| {
                let url = t["url"].as_str()?;
                let url = if url.starts_with("//") { format!("https:{url}") } else { url.to_string() };
                Some(Thumb { url, width: t["width"].as_u64().unwrap_or(0) as u32 })
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Choose a thumbnail URL suitable for `size` px. Google image URLs are resized server side.
pub fn pick_thumb(thumbs: &[Thumb], size: u32) -> Option<String> {
    let best = thumbs
        .iter()
        .filter(|t| t.width >= size)
        .min_by_key(|t| t.width)
        .or_else(|| thumbs.iter().max_by_key(|t| t.width))?;
    let url = &best.url;
    if url.contains("googleusercontent.com") || url.contains("ggpht.com") {
        if let Some(pos) = url.rfind('=') {
            let tail = &url[pos + 1..];
            if tail.starts_with('w') || tail.starts_with('s') {
                return Some(format!("{}=w{size}-h{size}-l90-rj", &url[..pos]));
            }
        }
    }
    Some(url.clone())
}

fn parse_playlist(n: &Value) -> Option<Playlist> {
    let browse_id = n["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str()?;
    if !browse_id.starts_with("VL") {
        return None;
    }
    Some(Playlist {
        browse_id: browse_id.to_string(),
        title: runs_text(&n["title"]),
        subtitle: runs_text(&n["subtitle"]),
        thumbs: thumbs_of(&n["thumbnailRenderer"]),
    })
}

fn collect_tracks(v: &Value, out: &mut Vec<Track>) {
    let mut nodes = Vec::new();
    collect_key(v, "musicResponsiveListItemRenderer", &mut nodes);
    out.extend(nodes.into_iter().filter_map(parse_track));
}

fn is_duration(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && s.contains(':') && s.chars().all(|c| c.is_ascii_digit() || c == ':')
}

fn parse_track(r: &Value) -> Option<Track> {
    let flex = |i: usize| &r["flexColumns"][i]["musicResponsiveListItemFlexColumnRenderer"]["text"];
    let video_id = r["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| find_key(&r["overlay"], "watchEndpoint").and_then(|w| w["videoId"].as_str()))
        .or_else(|| find_key(flex(0), "watchEndpoint").and_then(|w| w["videoId"].as_str()))?;
    let title = runs_text(flex(0));
    if title.is_empty() {
        return None;
    }
    // Second column: "Artist" (playlists) or "Artist • Album • 3:25" (search).
    let meta = runs_text(flex(1));
    let mut parts: Vec<&str> = meta.split(" • ").map(str::trim).filter(|s| !s.is_empty()).collect();
    let mut duration = runs_text(&r["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"]);
    if let Some(pos) = parts.iter().rposition(|p| is_duration(p)) {
        let d = parts.remove(pos);
        if duration.is_empty() {
            duration = d.to_string();
        }
    }
    let artist = parts.first().map(|s| s.to_string()).unwrap_or_default();
    Some(Track { video_id: video_id.to_string(), title, artist, duration, thumbs: thumbs_of(&r["thumbnail"]) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_428), (2025, 12, 6));
    }

    #[test]
    fn thumb_resize() {
        let t = vec![Thumb { url: "https://lh3.googleusercontent.com/abc=w60-h60-l90-rj".into(), width: 60 }];
        assert_eq!(pick_thumb(&t, 120).unwrap(), "https://lh3.googleusercontent.com/abc=w120-h120-l90-rj");
    }

    fn anonymous() -> Client {
        Client::anonymous()
    }

    /// Live API check without login: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_search_and_playlist() {
        let c = anonymous();
        let songs = c.search_songs("YOASOBI").expect("search");
        println!("search: {} songs, first = {:?}", songs.len(), songs.first().map(|t| (&t.title, &t.artist, &t.duration)));
        assert!(songs.len() >= 5 && songs.iter().all(|t| !t.video_id.is_empty()));
        assert!(songs.iter().filter(|t| !t.duration.is_empty() && !t.artist.is_empty()).count() >= 5);
        let id = std::env::var("KTUNE_TEST_PLAYLIST").unwrap_or_else(|_| "VLPLIyWtPwrYr7Yqqj0-n0Sc4tPlaYSfoeGS".into());
        let tracks = c.playlist_tracks(&id).expect("playlist");
        println!("playlist {id}: {} tracks, first = {:?}", tracks.len(), tracks.first().map(|t| (&t.title, &t.artist, &t.duration)));
        assert!(!tracks.is_empty());
    }

    #[test]
    fn track_parse() {
        let v = json!({
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Song", "navigationEndpoint": {"watchEndpoint": {"videoId": "abc"}}}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist"}, {"text": " • "}, {"text": "Album"}, {"text": " • "}, {"text": "3:25"}]}}}
            ]
        });
        let t = parse_track(&v).unwrap();
        assert_eq!((t.video_id.as_str(), t.artist.as_str(), t.duration.as_str()), ("abc", "Artist", "3:25"));
    }
}
