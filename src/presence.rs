//! Discord Rich Presence ("Listening to K-tune") over Discord's local IPC.
//!
//! Runs on its own thread: connecting blocks and Discord may start or quit at any time.

use discord_rich_presence::activity::{Activity, ActivityType, Assets, Button, StatusDisplayType, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const APP_ID: &str = "1578699567506002021";
const RETRY: Duration = Duration::from_secs(20);

#[derive(Clone, PartialEq, Debug)]
pub struct Playing {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: String,
    pub paused: bool,
    /// Unix ms when the song (virtually) started, i.e. now - position.
    pub start_ms: i64,
    /// Unix ms when it ends (0 = unknown).
    pub end_ms: i64,
}

/// Paused longer than this: the activity is removed from Discord until playback resumes.
const HIDE_AFTER_PAUSE: Duration = Duration::from_secs(5 * 60);

pub struct Presence {
    tx: Sender<Option<Playing>>,
    last: Option<Playing>,
    paused_since: Option<Instant>,
}

impl Presence {
    pub fn spawn() -> Self {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("discord".into())
            .spawn(move || run(rx))
            .expect("spawn discord thread");
        Presence { tx, last: None, paused_since: None }
    }

    /// Sends the state when it changed meaningfully (timestamps drift by < 2 s are ignored).
    /// Called regularly, so a long pause is noticed here.
    pub fn update(&mut self, p: Option<Playing>) {
        let paused = p.as_ref().is_some_and(|p| p.paused);
        if !paused {
            self.paused_since = None;
        } else if self.paused_since.is_none() {
            self.paused_since = Some(Instant::now());
        }
        let p = if self.paused_since.is_some_and(|t| t.elapsed() >= HIDE_AFTER_PAUSE) { None } else { p };
        let same = match (&self.last, &p) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.video_id == b.video_id
                    && a.paused == b.paused
                    && a.title == b.title
                    && a.art_url == b.art_url
                    && (a.start_ms - b.start_ms).abs() < 2000
                    && (a.end_ms - b.end_ms).abs() < 2000
            }
            _ => false,
        };
        if !same {
            self.last = p.clone();
            let _ = self.tx.send(p);
        }
    }
}

fn activity(p: &Playing) -> Activity<'_> {
    // Discord needs at least 2 characters per field.
    let pad = |s: &str| if s.chars().count() < 2 { format!("{s}  ") } else { s.to_string() };
    let url = format!("https://music.youtube.com/watch?v={}", p.video_id);
    let mut assets = Assets::new();
    if p.art_url.starts_with("https://") {
        assets = assets.large_image(p.art_url.clone());
    }
    // Music videos are often titled "Artist「Song」Official Music Video": show just the song.
    let title = crate::ytm::song_title(&p.title, &p.artist);
    let large_text = if p.album.is_empty() { title.clone() } else { p.album.clone() };
    assets = assets.large_text(pad(&large_text));
    let mut a = Activity::new()
        .activity_type(ActivityType::Listening)
        .status_display_type(StatusDisplayType::Details)
        .details(pad(&title))
        .state(pad(&if p.paused { tr!("{}（一時停止中）", "{} (paused)", "{} (متوقف مؤقتًا)", "{} (paŭzita)", p.artist) } else { p.artist.clone() }))
        .assets(assets)
        .buttons(vec![
            Button::new(tr!("YouTube Music で聴く", "Listen on YouTube Music", "استمع على YouTube Music", "Aŭskulti en YouTube Music"), url),
            Button::new("GitHub", env!("CARGO_PKG_REPOSITORY")),
        ]);
    if !p.paused {
        let mut ts = Timestamps::new().start(p.start_ms);
        if p.end_ms > p.start_ms {
            ts = ts.end(p.end_ms);
        }
        a = a.timestamps(ts);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_shows_the_song_and_links() {
        let p = Playing {
            video_id: "abc".into(),
            title: "YOASOBI「アイドル」Official Music Video".into(),
            artist: "YOASOBI".into(),
            album: String::new(),
            art_url: String::new(),
            paused: false,
            start_ms: 1,
            end_ms: 2,
        };
        let v = serde_json::to_value(activity(&p)).unwrap();
        assert!(v.get("name").is_none()); // Discord shows the app name, "K-tune"
        assert_eq!(v["details"], "アイドル");
        assert_eq!(v["state"], "YOASOBI");
        assert_eq!(v["status_display_type"], 2); // Details
        let buttons = v["buttons"].as_array().unwrap();
        assert_eq!(buttons[0]["url"], "https://music.youtube.com/watch?v=abc");
        assert_eq!(buttons[1]["label"], "GitHub");
        assert_eq!(buttons[1]["url"], "https://github.com/virtual-ict-lab/K-tune2-pc");
    }

    /// Needs a running Discord: prints what Discord answers to SET_ACTIVITY.
    #[test]
    #[ignore]
    fn live_discord_reply() {
        let p = Playing {
            video_id: "ZRtdQ81jPUQ".into(),
            title: "YOASOBI「アイドル」Official Music Video".into(),
            artist: "YOASOBI".into(),
            album: "アイドル".into(),
            art_url: String::new(),
            paused: false,
            start_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64,
            end_ms: 0,
        };
        let mut c = DiscordIpcClient::new(APP_ID);
        c.connect().expect("connect");
        c.set_activity(activity(&p)).expect("set");
        let (op, v) = c.recv().expect("recv");
        println!("op={op} reply={}", serde_json::to_string_pretty(&v).unwrap());
        std::thread::sleep(Duration::from_secs(
            std::env::var("HOLD").ok().and_then(|s| s.parse().ok()).unwrap_or(2),
        ));
        let _ = c.clear_activity();
        let _ = c.close();
    }
}

fn run(rx: Receiver<Option<Playing>>) {
    let mut client: Option<DiscordIpcClient> = None;
    let mut want: Option<Playing> = None;
    let mut dirty = false;
    let mut next_try = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(p) => {
                want = p;
                dirty = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if !dirty {
            continue;
        }
        if client.is_none() {
            // Nothing to show and not connected: nothing to clear either.
            if want.is_none() {
                dirty = false;
                continue;
            }
            if Instant::now() < next_try {
                continue;
            }
            let mut c = DiscordIpcClient::new(APP_ID);
            if c.connect().is_ok() {
                client = Some(c);
            } else {
                next_try = Instant::now() + RETRY;
                continue;
            }
        }
        let c = client.as_mut().unwrap();
        let r = match &want {
            Some(p) => c.set_activity(activity(p)),
            None => c.clear_activity(),
        };
        if r.is_ok() {
            dirty = false;
        } else {
            // Discord was closed; reconnect later.
            let _ = c.close();
            client = None;
            next_try = Instant::now() + RETRY;
        }
    }
    if let Some(mut c) = client {
        let _ = c.clear_activity();
        let _ = c.close();
    }
}
