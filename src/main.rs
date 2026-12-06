#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod auth;
mod mpv;
mod resolver;
mod thumbs;
mod worker;
mod ytm;

use mpv::{Event, Mpv, PropValue};
use resolver::{Resolver, Stream};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thumbs::{Pool, ThumbTarget};
use worker::{ApiCmd, MpvMsg, Poster, UiMsg};
use ytm::{pick_thumb, Playlist, Track};

slint::include_modules!();

const TRACK_THUMB: u32 = 80;
const PLAYLIST_THUMB: u32 = 112;
const ART_SIZE: u32 = 544;
/// Maximum number of decoded track thumbnails kept in memory.
const MAX_TRACK_THUMBS: usize = 300;
/// googlevideo URLs expire after ~6h; re-resolve well before that.
const STREAM_TTL: Duration = Duration::from_secs(4 * 3600);

const PROP_TIME: u64 = 1;
const PROP_DURATION: u64 = 2;
const PROP_PAUSE: u64 = 3;
const PROP_PLAYLIST_POS: u64 = 4;
const PROP_IDLE: u64 = 5;

/// UI-thread state (only touched from the Slint event loop).
struct State {
    api: Sender<ApiCmd>,
    thumbs: Pool,
    resolver: Resolver,
    mpv: Option<Arc<Mpv>>,

    playlists_model: Rc<VecModel<PlaylistItem>>,
    lib_gen: u64,

    tracks: Vec<Track>,
    tracks_model: Rc<VecModel<TrackItem>>,
    tracks_gen: u64,
    req: u64,
    requested: HashSet<usize>,
    loaded: VecDeque<usize>,
    visible: (usize, usize),

    // playback
    queue: Vec<Track>,
    queue_gen: u64,
    /// Index in `queue` of the current track (-1 = none).
    now_pos: i64,
    /// Queue indices of the entries currently in mpv's playlist (current first, then the prefetched next).
    entries: Vec<usize>,
    /// Queue index we are waiting on yt-dlp for.
    waiting: Option<usize>,
    retried: Option<usize>,
    streams: HashMap<String, (Stream, Instant)>,
    pending: HashSet<String>,
    idle: bool,
    mpv_paused: bool,
    position: f64,
    art_token: u64,
    toast_token: u64,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(s.borrow_mut().as_mut().expect("state not initialised")))
}

fn fmt_time(sec: f64) -> SharedString {
    let s = if sec.is_finite() && sec > 0.0 { sec as u64 } else { 0 };
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60).into()
    } else {
        format!("{}:{:02}", s / 60, s % 60).into()
    }
}

fn track_item(t: &Track) -> TrackItem {
    TrackItem {
        title: t.title.as_str().into(),
        artist: t.artist.as_str().into(),
        duration: t.duration.as_str().into(),
        thumb: Image::default(),
    }
}

fn show_toast(ui: &AppWindow, msg: impl Into<SharedString>) {
    ui.global::<AppState>().set_toast(msg.into());
    let token = with(|s| {
        s.toast_token += 1;
        s.toast_token
    });
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_secs(5), move || {
        if let Some(ui) = weak.upgrade() {
            if with(|s| s.toast_token == token) {
                ui.global::<AppState>().set_toast("".into());
            }
        }
    });
}

// ------------------------------------------------------------------ thumbnails

/// Queue thumbnail downloads for the rows that are (nearly) visible.
fn request_visible_thumbs(s: &mut State) {
    if s.tracks.is_empty() {
        return;
    }
    let (first, last) = s.visible;
    let end = (last + 4).min(s.tracks.len() - 1);
    for i in first.min(end)..=end {
        if s.requested.insert(i) {
            if let Some(url) = pick_thumb(&s.tracks[i].thumbs, TRACK_THUMB) {
                s.thumbs.request(url, TRACK_THUMB, ThumbTarget::Track { gen: s.tracks_gen, index: i });
            }
        }
    }
}

fn evict_track_thumbs(s: &mut State) {
    let (first, last) = s.visible;
    let mut guard = s.loaded.len();
    while s.loaded.len() > MAX_TRACK_THUMBS && guard > 0 {
        guard -= 1;
        let Some(i) = s.loaded.pop_front() else { break };
        if i + 10 >= first && i <= last + 10 {
            s.loaded.push_back(i); // still on screen, keep it
            continue;
        }
        if let Some(mut row) = s.tracks_model.row_data(i) {
            row.thumb = Image::default();
            s.tracks_model.set_row_data(i, row);
        }
        s.requested.remove(&i);
    }
}

// ------------------------------------------------------------------ playback

fn current_index(s: &State) -> i32 {
    if s.queue_gen == s.tracks_gen && s.now_pos >= 0 {
        s.now_pos as i32
    } else {
        -1
    }
}

fn cached_stream(s: &State, idx: usize) -> Option<Stream> {
    let t = s.queue.get(idx)?;
    let (st, at) = s.streams.get(&t.video_id)?;
    (at.elapsed() < STREAM_TTL).then(|| st.clone())
}

fn ensure_resolving(s: &mut State, idx: usize, urgent: bool) {
    let Some(t) = s.queue.get(idx) else { return };
    if cached_stream(s, idx).is_some() {
        return;
    }
    let id = t.video_id.clone();
    if s.pending.insert(id.clone()) || urgent {
        s.resolver.request(&id, urgent);
    }
}

fn mpv_load(mpv: &Mpv, st: &Stream, mode: &str) -> Result<(), String> {
    match &st.user_agent {
        // %len% escapes the value, the user agent contains commas.
        Some(ua) => mpv.command(&["loadfile", &st.url, mode, "-1", &format!("user-agent=%{}%{ua}", ua.len())]),
        None => mpv.command(&["loadfile", &st.url, mode]),
    }
}

/// Put the next queue entry into mpv's playlist (gapless transition) once it is resolved.
fn append_next(s: &mut State) {
    if s.entries.len() != 1 || s.entries[0] as i64 != s.now_pos {
        return;
    }
    let next = s.now_pos as usize + 1;
    if let (Some(st), Some(m)) = (cached_stream(s, next), s.mpv.clone()) {
        if mpv_load(&m, &st, "append").is_ok() {
            s.entries.push(next);
        }
    }
}

/// Start playing queue index `idx`. Returns false when it is out of range.
fn start_index(s: &mut State, idx: usize) -> Result<bool, String> {
    if idx >= s.queue.len() {
        return Ok(false);
    }
    let mpv = s.mpv.clone().ok_or("libmpv を読み込めていないため再生できません")?;
    s.now_pos = idx as i64;
    match cached_stream(s, idx) {
        Some(st) => {
            mpv_load(&mpv, &st, "replace")?;
            mpv.set_property_string("pause", "no")?;
            s.entries = vec![idx];
            s.waiting = None;
            append_next(s);
        }
        None => {
            mpv.command(&["stop"])?;
            s.entries.clear();
            s.waiting = Some(idx);
            ensure_resolving(s, idx, true);
        }
    }
    ensure_resolving(s, idx + 1, false);
    Ok(true)
}

/// Returns what the "now playing" area should show, and requests the cover art.
fn now_info(s: &mut State) -> Option<(Track, i32, bool)> {
    let t = usize::try_from(s.now_pos).ok().and_then(|i| s.queue.get(i)).cloned()?;
    s.art_token += 1;
    if let Some(url) = pick_thumb(&t.thumbs, ART_SIZE) {
        s.thumbs.request(url, ART_SIZE, ThumbTarget::Art { token: s.art_token });
    }
    Some((t, current_index(s), s.waiting.is_some()))
}

fn apply_now(ui: &AppWindow, info: Option<(Track, i32, bool)>) {
    let g = ui.global::<AppState>();
    match info {
        Some((t, current, loading)) => {
            g.set_has_media(true);
            g.set_now_title(t.title.into());
            g.set_now_artist(t.artist.into());
            g.set_now_art(Image::default());
            g.set_position(0.0);
            g.set_position_text("0:00".into());
            g.set_duration(0.0);
            g.set_duration_text(if t.duration.is_empty() { "0:00".into() } else { t.duration.into() });
            g.set_current_index(current);
            if loading {
                g.set_media_loading(true);
            }
        }
        None => g.set_current_index(-1),
    }
}

/// Jump to queue index `idx` and refresh the UI.
fn jump(ui: &AppWindow, idx: usize) {
    let res = with(|s| start_index(s, idx).map(|ok| if ok { now_info(s) } else { None }));
    match res {
        Ok(Some(info)) => apply_now(ui, Some(info)),
        Ok(None) => {}
        Err(e) => show_toast(ui, e),
    }
}

fn play_from_list(ui: &AppWindow, index: usize) {
    with(|s| {
        s.queue = s.tracks.clone();
        s.queue_gen = s.tracks_gen;
        s.retried = None;
    });
    jump(ui, index);
}

fn mpv_cmd(args: &[&str]) {
    if let Some(m) = with(|s| s.mpv.clone()) {
        let _ = m.command(args);
    }
}

// ------------------------------------------------------------------ message handling

fn handle(ui: &AppWindow, msg: UiMsg) {
    let g = ui.global::<AppState>();
    match msg {
        UiMsg::NeedLogin(m) => {
            g.set_checking(false);
            g.set_logged_in(false);
            g.set_busy(false);
            g.set_status(m.into());
        }
        UiMsg::LoggedIn(name) => {
            g.set_checking(false);
            g.set_busy(false);
            g.set_status("".into());
            g.set_account_name(name.into());
            g.set_logged_in(true);
        }
        UiMsg::Busy(b) => g.set_busy(b),
        UiMsg::Status(m) => g.set_status(m.into()),
        UiMsg::Toast(m) => show_toast(ui, m),
        UiMsg::Library(list) => {
            let model = Rc::new(VecModel::from(
                list.iter()
                    .map(|p: &Playlist| PlaylistItem {
                        id: p.browse_id.as_str().into(),
                        title: p.title.as_str().into(),
                        subtitle: p.subtitle.as_str().into(),
                        thumb: Image::default(),
                    })
                    .collect::<Vec<_>>(),
            ));
            with(|s| {
                s.lib_gen += 1;
                s.playlists_model = model.clone();
                for (i, p) in list.iter().enumerate() {
                    if let Some(url) = pick_thumb(&p.thumbs, PLAYLIST_THUMB) {
                        s.thumbs.request(url, PLAYLIST_THUMB, ThumbTarget::Playlist { gen: s.lib_gen, index: i });
                    }
                }
            });
            g.set_playlists(ModelRc::from(model));
        }
        UiMsg::Tracks { req, title, subtitle, tracks } => {
            if with(|s| s.req != req) {
                return;
            }
            let model = Rc::new(VecModel::from(tracks.iter().map(track_item).collect::<Vec<_>>()));
            let current = with(|s| {
                s.tracks_gen += 1;
                s.tracks = tracks;
                s.tracks_model = model.clone();
                s.requested.clear();
                s.loaded.clear();
                s.visible = (0, 15);
                s.thumbs.set_tracks_gen(s.tracks_gen);
                s.thumbs.set_visible(0, 15);
                request_visible_thumbs(s);
                current_index(s)
            });
            g.set_tracks(ModelRc::from(model));
            g.set_tracks_title(title.into());
            g.set_tracks_subtitle(subtitle.into());
            g.set_tracks_loading(false);
            g.set_current_index(current);
        }
        UiMsg::TracksError { req, msg } => {
            if with(|s| s.req == req) {
                g.set_tracks_loading(false);
                show_toast(ui, format!("読み込みに失敗しました: {msg}"));
            }
        }
        UiMsg::Thumb { target, buf } => {
            let img = Image::from_rgba8(buf);
            match target {
                ThumbTarget::Playlist { gen, index } => with(|s| {
                    if s.lib_gen == gen {
                        if let Some(mut row) = s.playlists_model.row_data(index) {
                            row.thumb = img;
                            s.playlists_model.set_row_data(index, row);
                        }
                    }
                }),
                ThumbTarget::Track { gen, index } => with(|s| {
                    if s.tracks_gen == gen {
                        if let Some(mut row) = s.tracks_model.row_data(index) {
                            row.thumb = img;
                            s.tracks_model.set_row_data(index, row);
                            s.loaded.push_back(index);
                            evict_track_thumbs(s);
                        }
                    }
                }),
                ThumbTarget::Art { token } => {
                    if with(|s| s.art_token == token) {
                        g.set_now_art(img);
                    }
                }
            }
        }
        UiMsg::ThumbSkipped(target) => {
            if let ThumbTarget::Track { gen, index } = target {
                with(|s| {
                    if s.tracks_gen == gen {
                        s.requested.remove(&index);
                    }
                });
            }
        }
        UiMsg::Resolved { video_id, result } => {
            let outcome = with(|s| -> Result<(), String> {
                s.pending.remove(&video_id);
                let waiting_here = s.waiting.filter(|&w| s.queue.get(w).is_some_and(|t| t.video_id == video_id));
                match result {
                    Ok(st) => {
                        if s.streams.len() > 500 {
                            s.streams.clear();
                        }
                        s.streams.insert(video_id, (st, Instant::now()));
                        match waiting_here {
                            Some(w) => start_index(s, w).map(|_| ()),
                            None => {
                                append_next(s);
                                Ok(())
                            }
                        }
                    }
                    Err(e) if waiting_here.is_some() => {
                        s.waiting = None;
                        Err(format!("再生できませんでした: {e}"))
                    }
                    Err(_) => Ok(()), // failed prefetch: retried when the track is reached
                }
            });
            if let Err(e) = outcome {
                g.set_media_loading(false);
                show_toast(ui, e);
            }
        }
        UiMsg::Mpv(m) => handle_mpv(ui, m),
    }
}

fn handle_mpv(ui: &AppWindow, m: MpvMsg) {
    let g = ui.global::<AppState>();
    match m {
        MpvMsg::Pos(t) => {
            with(|s| s.position = t);
            g.set_position(t as f32);
            g.set_position_text(fmt_time(t));
        }
        MpvMsg::Duration(d) => {
            if d > 0.0 {
                g.set_duration(d as f32);
                g.set_duration_text(fmt_time(d));
            }
        }
        MpvMsg::Pause(p) => {
            let idle = with(|s| {
                s.mpv_paused = p;
                s.idle
            });
            g.set_paused(p || idle);
        }
        MpvMsg::Idle(idle) => {
            // mpv's "pause" property does not change when a new file starts after idling,
            // so derive the shown state from both.
            let (waiting, paused) = with(|s| {
                s.idle = idle;
                (s.waiting.is_some(), s.mpv_paused)
            });
            g.set_paused(idle || paused);
            if idle {
                g.set_media_loading(waiting);
            }
        }
        MpvMsg::Loading(l) => g.set_media_loading(l),
        MpvMsg::PlaylistPos(pos) => {
            // mpv moved on to the prefetched entry: drop the finished one and prefetch the next.
            let info = with(|s| {
                let p = usize::try_from(pos).ok().filter(|&p| p > 0 && p < s.entries.len())?;
                let idx = s.entries[p];
                if let Some(m) = s.mpv.clone() {
                    for _ in 0..p {
                        let _ = m.command(&["playlist-remove", "0"]);
                    }
                }
                s.entries.drain(..p);
                s.now_pos = idx as i64;
                s.retried = None;
                ensure_resolving(s, idx + 1, false);
                append_next(s);
                now_info(s)
            });
            if info.is_some() {
                apply_now(ui, info);
            }
        }
        MpvMsg::EndFile(reason) => {
            // eof (0) or error (4) of the last entry in mpv's playlist: advance manually,
            // because the next track was not resolved in time.
            if reason != 0 && reason != 4 {
                return;
            }
            let (alone, now, retry) = with(|s| {
                let alone = s.entries.len() <= 1 && s.waiting.is_none();
                let now = s.now_pos;
                let mut retry = false;
                if reason == 4 && now >= 0 && s.retried != Some(now as usize) {
                    // The stream URL may have expired: resolve again once.
                    if let Some(t) = s.queue.get(now as usize) {
                        s.streams.remove(&t.video_id);
                    }
                    s.retried = Some(now as usize);
                    retry = true;
                }
                (alone, now, retry)
            });
            if !alone || now < 0 {
                return;
            }
            if retry {
                jump(ui, now as usize);
            } else {
                if reason == 4 {
                    show_toast(ui, "再生できなかったため次の曲へ進みます");
                }
                jump(ui, now as usize + 1);
            }
        }
    }
}

// ------------------------------------------------------------------ mpv setup

fn setup_mpv() -> Result<Arc<Mpv>, String> {
    let m = Mpv::new()?;
    // Audio only, small caches, no config files / UI scripts. Streams are resolved by us.
    let opts: &[(&str, &str)] = &[
        ("config", "no"),
        ("terminal", "no"),
        ("idle", "yes"),
        ("video", "no"),
        ("audio-display", "no"),
        ("ytdl", "no"),
        ("prefetch-playlist", "yes"),
        ("gapless-audio", "weak"),
        ("cache", "yes"),
        ("demuxer-max-bytes", "8MiB"),
        ("demuxer-max-back-bytes", "2MiB"),
        ("osc", "no"),
        ("load-stats-overlay", "no"),
        ("load-console", "no"),
        ("load-auto-profiles", "no"),
        ("load-select", "no"),
        ("load-commands", "no"),
        ("load-context-menu", "no"),
        ("load-positioning", "no"),
        ("input-default-bindings", "no"),
        ("volume", "80"),
    ];
    for (k, v) in opts {
        let _ = m.set_option(k, v); // options unknown to older mpv builds are fine
    }
    m.initialize()?;
    m.observe(PROP_TIME, "time-pos", mpv::FORMAT_DOUBLE)?;
    m.observe(PROP_DURATION, "duration", mpv::FORMAT_DOUBLE)?;
    m.observe(PROP_PAUSE, "pause", mpv::FORMAT_FLAG)?;
    m.observe(PROP_PLAYLIST_POS, "playlist-pos", mpv::FORMAT_INT64)?;
    m.observe(PROP_IDLE, "idle-active", mpv::FORMAT_FLAG)?;
    Ok(Arc::new(m))
}

fn spawn_mpv_events(m: Arc<Mpv>, post: Poster) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("mpv-events".into())
        .spawn(move || {
            let mut last_pos = -10.0f64;
            loop {
                let Some(ev) = m.wait_event(1.0) else { continue };
                let msg = match ev {
                    Event::Shutdown => break,
                    Event::StartFile => MpvMsg::Loading(true),
                    Event::FileLoaded => MpvMsg::Loading(false),
                    Event::EndFile { reason } => MpvMsg::EndFile(reason),
                    Event::Property { id, value } => match (id, value) {
                        (PROP_TIME, PropValue::Double(t)) => {
                            // Throttle UI updates to ~4 per second.
                            if (t - last_pos).abs() < 0.25 {
                                continue;
                            }
                            last_pos = t;
                            MpvMsg::Pos(t)
                        }
                        (PROP_TIME, PropValue::None) => {
                            last_pos = -10.0;
                            continue;
                        }
                        (PROP_DURATION, PropValue::Double(d)) => MpvMsg::Duration(d),
                        (PROP_PAUSE, PropValue::Flag(p)) => MpvMsg::Pause(p),
                        (PROP_IDLE, PropValue::Flag(i)) => MpvMsg::Idle(i),
                        (PROP_PLAYLIST_POS, PropValue::Int(p)) => MpvMsg::PlaylistPos(p),
                        _ => continue,
                    },
                    _ => continue,
                };
                post(UiMsg::Mpv(msg));
            }
        })
        .expect("spawn mpv thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end: yt-dlp resolves a public video, libmpv plays it.
    /// Needs network, yt-dlp and libmpv: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn resolve_and_play() {
        let (tx, rx) = std::sync::mpsc::channel::<UiMsg>();
        let tx = std::sync::Mutex::new(tx);
        let post: Poster = Arc::new(move |m| {
            let _ = tx.lock().unwrap().send(m);
        });
        let resolver = Resolver::new(1, post);
        let t0 = Instant::now();
        resolver.request("jNQXAC9IVRw", true);
        let stream = loop {
            if let UiMsg::Resolved { result, .. } = rx.recv_timeout(Duration::from_secs(60)).expect("timeout") {
                break result.expect("resolve failed");
            }
        };
        println!("resolved in {:?}", t0.elapsed());
        let m = setup_mpv().expect("mpv");
        m.set_property_f64("volume", 0.0).unwrap();
        mpv_load(&m, &stream, "replace").expect("loadfile");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut played = 0.0;
        while Instant::now() < deadline && played < 2.0 {
            if let Some(Event::Property { id: PROP_TIME, value: PropValue::Double(t) }) = m.wait_event(0.5) {
                played = t;
            }
        }
        println!("time-pos reached {played:.1}s");
        assert!(played >= 2.0, "playback did not progress");
    }
}

// ------------------------------------------------------------------ main

fn main() {
    #[cfg(unix)]
    unsafe {
        // libmpv refuses to start with a non-C numeric locale.
        libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
    }

    // Slint's software renderer needs ~100MB less memory than the OpenGL one (no GPU
    // driver context) and is plenty fast for this UI. SLINT_BACKEND overrides it.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        std::env::set_var("SLINT_BACKEND", "winit-software");
    }

    let ui = AppWindow::new().expect("failed to create window");
    let weak = ui.as_weak();
    let post: Poster = Arc::new(move |msg: UiMsg| {
        let _ = weak.upgrade_in_event_loop(move |ui| handle(&ui, msg));
    });

    let (mpv, mpv_error) = match setup_mpv() {
        Ok(m) => (Some(m), None),
        Err(e) => (None, Some(e)),
    };
    let mpv_thread = mpv.clone().map(|m| spawn_mpv_events(m, post.clone()));

    let (api_tx, api_rx) = channel();
    worker::spawn(api_rx, post.clone());

    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            api: api_tx,
            thumbs: Pool::new(3, post.clone()),
            resolver: Resolver::new(2, post.clone()),
            mpv: mpv.clone(),
            playlists_model: Rc::new(VecModel::default()),
            lib_gen: 0,
            tracks: Vec::new(),
            tracks_model: Rc::new(VecModel::default()),
            tracks_gen: 0,
            req: 0,
            requested: HashSet::new(),
            loaded: VecDeque::new(),
            visible: (0, 15),
            queue: Vec::new(),
            queue_gen: u64::MAX,
            now_pos: -1,
            entries: Vec::new(),
            waiting: None,
            retried: None,
            streams: HashMap::new(),
            pending: HashSet::new(),
            idle: true,
            mpv_paused: false,
            position: 0.0,
            art_token: 0,
            toast_token: 0,
        })
    });

    let g = ui.global::<AppState>();
    let send = |cmd: ApiCmd| with(|s| { let _ = s.api.send(cmd); });

    g.on_login_cookie(move |text| send(ApiCmd::LoginCookie(text.to_string())));
    g.on_login_browser(move |b| send(ApiCmd::LoginBrowser(b.to_string())));
    g.on_refresh_library(move || send(ApiCmd::LoadLibrary));

    let w = ui.as_weak();
    g.on_logout(move || {
        let ui = w.unwrap();
        mpv_cmd(&["stop"]);
        with(|s| {
            s.queue.clear();
            s.entries.clear();
            s.waiting = None;
            s.streams.clear();
            s.tracks.clear();
            s.req += 1;
            s.tracks_gen += 1;
            s.now_pos = -1;
            s.tracks_model = Rc::new(VecModel::default());
            s.playlists_model = Rc::new(VecModel::default());
        });
        let g = ui.global::<AppState>();
        g.set_tracks(ModelRc::default());
        g.set_playlists(ModelRc::default());
        g.set_has_media(false);
        g.set_full_player(false);
        g.set_mobile_page(0);
        g.set_selected_id("".into());
        g.set_tracks_title("ライブラリ".into());
        g.set_tracks_subtitle("".into());
        send(ApiCmd::Logout);
    });

    let w = ui.as_weak();
    g.on_open_playlist(move |id, title| {
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        g.set_selected_id(id.clone());
        g.set_tracks_title(title.clone());
        g.set_tracks_subtitle("".into());
        g.set_tracks_loading(true);
        g.set_tracks(ModelRc::default());
        with(|s| {
            s.req += 1;
            s.tracks_gen += 1;
            s.tracks.clear();
            let _ = s.api.send(ApiCmd::LoadPlaylist { req: s.req, browse_id: id.to_string(), title: title.to_string() });
        });
    });

    let w = ui.as_weak();
    g.on_search(move |q| {
        let q = q.trim().to_string();
        if q.is_empty() {
            return;
        }
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        g.set_selected_id("".into());
        g.set_tracks_title(format!("「{q}」を検索中").into());
        g.set_tracks_subtitle("".into());
        g.set_tracks_loading(true);
        g.set_tracks(ModelRc::default());
        with(|s| {
            s.req += 1;
            s.tracks_gen += 1;
            s.tracks.clear();
            let _ = s.api.send(ApiCmd::Search { req: s.req, query: q });
        });
    });

    let w = ui.as_weak();
    g.on_play_track(move |i| {
        if i >= 0 {
            play_from_list(&w.unwrap(), i as usize);
        }
    });

    let w = ui.as_weak();
    g.on_toggle_pause(move || {
        let (stopped, pos) = with(|s| (s.idle && s.entries.is_empty() && s.waiting.is_none(), s.now_pos));
        if stopped && pos >= 0 {
            jump(&w.unwrap(), pos as usize);
        } else {
            mpv_cmd(&["cycle", "pause"]);
        }
    });

    let w = ui.as_weak();
    g.on_next(move || {
        let pos = with(|s| s.now_pos);
        if pos >= 0 {
            jump(&w.unwrap(), pos as usize + 1);
        }
    });

    let w = ui.as_weak();
    g.on_prev(move || {
        let (pos, t) = with(|s| (s.now_pos, s.position));
        if t > 3.0 || pos <= 0 {
            mpv_cmd(&["seek", "0", "absolute"]);
        } else {
            jump(&w.unwrap(), pos as usize - 1);
        }
    });

    g.on_seek(move |sec| mpv_cmd(&["seek", &format!("{sec:.2}"), "absolute"]));

    let w = ui.as_weak();
    g.on_set_volume(move |v| {
        let v = v.clamp(0.0, 100.0);
        w.unwrap().global::<AppState>().set_volume(v);
        if let Some(m) = with(|s| s.mpv.clone()) {
            let _ = m.set_property_f64("volume", v as f64);
        }
    });

    g.on_visible_range(move |first, last| {
        with(|s| {
            let first = first.max(0) as usize;
            let last = (last.max(0) as usize).max(first);
            s.visible = (first, last);
            s.thumbs.set_visible(first, last);
            request_visible_thumbs(s);
        });
    });

    if let Some(e) = mpv_error {
        let w = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(500), move || {
            if let Some(ui) = w.upgrade() {
                show_toast(&ui, format!("{e}（再生は無効です）"));
            }
        });
    }

    send(ApiCmd::Init);
    ui.run().expect("event loop failed");

    // Shut mpv down cleanly.
    if let Some(m) = &mpv {
        let _ = m.command(&["quit"]);
    }
    if let Some(t) = mpv_thread {
        let _ = t.join();
    }
}
