#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod auth;
mod mpv;
mod resolver;
mod store;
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
use store::{Saved, SavedPlaylist, EQ_BANDS};
use thumbs::{Pool, ThumbTarget, LISTS};
use worker::{ApiCmd, Comment, MpvMsg, Poster, UiMsg};
use ytm::{pick_thumb, HomeTarget, Thumb, Track};

slint::include_modules!();

const TRACK_THUMB: u32 = 80;
const PLAYLIST_THUMB: u32 = 112;
const HOME_THUMB: u32 = 160;
const HEADER_THUMB: u32 = 264;
const ART_SIZE: u32 = 544;
/// Maximum number of decoded row thumbnails kept per list.
const MAX_ROW_THUMBS: usize = 300;
const MAX_IMAGE_CACHE: usize = 400;
/// googlevideo URLs expire after ~6h; re-resolve well before that.
const STREAM_TTL: Duration = Duration::from_secs(4 * 3600);
/// Songs added from "similar songs" when the queue runs out.
const AUTOPLAY_ADD: usize = 25;

const LIST_TRACKS: usize = 0;
const LIST_RESULTS: usize = 1;
const LIST_QUEUE: usize = 2;
/// Menu "list" value for the song shown in the full player.
const LIST_NOW: i32 = 3;

const PROP_TIME: u64 = 1;
const PROP_DURATION: u64 = 2;
const PROP_PAUSE: u64 = 3;
const PROP_PLAYLIST_POS: u64 = 4;
const PROP_IDLE: u64 = 5;

/// A lazily thumbnailed list model.
struct LazyList {
    gen: u64,
    thumbs: Vec<Vec<Thumb>>,
    model: Rc<VecModel<TrackItem>>,
    requested: HashSet<usize>,
    loaded: VecDeque<usize>,
    visible: (usize, usize),
}

impl Default for LazyList {
    fn default() -> Self {
        LazyList {
            gen: 0,
            thumbs: Vec::new(),
            model: Rc::new(VecModel::default()),
            requested: HashSet::new(),
            loaded: VecDeque::new(),
            visible: (0, 15),
        }
    }
}

struct QItem {
    uid: u64,
    track: Track,
}

/// UI-thread state (only touched from the Slint event loop).
struct State {
    api: Sender<ApiCmd>,
    post: Poster,
    thumbs: Pool,
    resolver: Resolver,
    mpv: Option<Arc<Mpv>>,
    saved: Saved,
    save_scheduled: bool,
    images: HashMap<String, Image>,
    image_order: VecDeque<String>,

    playlists_model: Rc<VecModel<PlaylistItem>>,
    lib_gen: u64,
    recent_model: Rc<VecModel<PlaylistItem>>,
    recent_gen: u64,
    home: Vec<Vec<ytm::HomeItem>>,
    home_models: Vec<Rc<VecModel<HomeCard>>>,
    home_gen: u64,

    lists: [LazyList; LISTS],
    page_tracks: Vec<Track>,
    page_info: SavedPlaylist,
    page_req: u64,
    results: Vec<Track>,
    search_req: u64,

    // playback
    queue: Vec<QItem>,
    now: Option<usize>,
    next_uid: u64,
    /// uids of the entries in mpv's playlist (current first, then the prefetched next).
    entries: Vec<u64>,
    /// uid of the song we are waiting on yt-dlp for.
    waiting: Option<u64>,
    retried: Option<u64>,
    radio_seed: Option<u64>,
    radio_wait: bool,
    streams: HashMap<(String, u8), (Stream, Instant)>,
    pending: HashSet<(String, u8)>,
    loudness: HashMap<String, Option<f64>>,
    loudness_req: HashSet<String>,
    lyrics: HashMap<String, Option<(String, String)>>,
    lyrics_req: HashSet<String>,
    comments: HashMap<String, Result<Vec<Comment>, String>>,
    comments_req: HashSet<String>,
    devices: Vec<String>,
    idle: bool,
    mpv_paused: bool,
    position: f64,
    art_token: u64,
    toast_token: u64,
    rng: u64,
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
        vid: t.video_id.as_str().into(),
        title: t.title.as_str().into(),
        artist: t.artist.as_str().into(),
        album: t.album.as_str().into(),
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
    slint::Timer::single_shot(Duration::from_secs(4), move || {
        if let Some(ui) = weak.upgrade() {
            if with(|s| s.toast_token == token) {
                ui.global::<AppState>().set_toast("".into());
            }
        }
    });
}

fn shuffle<T>(s: &mut State, v: &mut [T]) {
    for i in (1..v.len()).rev() {
        // xorshift64
        s.rng ^= s.rng << 13;
        s.rng ^= s.rng >> 7;
        s.rng ^= s.rng << 17;
        v.swap(i, (s.rng % (i as u64 + 1)) as usize);
    }
}

fn schedule_save() {
    if with(|s| std::mem::replace(&mut s.save_scheduled, true)) {
        return;
    }
    slint::Timer::single_shot(Duration::from_secs(2), || {
        with(|s| {
            s.save_scheduled = false;
            s.saved.save();
        })
    });
}

// ------------------------------------------------------------------ thumbnails

fn cache_key(url: &str, size: u32) -> String {
    format!("{size}|{url}")
}

/// Cached image for `thumbs` at `size`, or request it for `target`.
fn thumb_or_request(s: &mut State, thumbs: &[Thumb], size: u32, target: ThumbTarget) -> Image {
    let Some(url) = pick_thumb(thumbs, size) else { return Image::default() };
    if let Some(img) = s.images.get(&cache_key(&url, size)) {
        return img.clone();
    }
    s.thumbs.request(url, size, target);
    Image::default()
}

fn remember_image(s: &mut State, key: String, img: &Image) {
    if s.images.insert(key.clone(), img.clone()).is_none() {
        s.image_order.push_back(key);
        while s.image_order.len() > MAX_IMAGE_CACHE {
            if let Some(old) = s.image_order.pop_front() {
                s.images.remove(&old);
            }
        }
    }
}

/// Replace the rows of a lazy list. Returns the new model.
fn set_list(s: &mut State, list: usize, items: Vec<TrackItem>, thumbs: Vec<Vec<Thumb>>, keep_scroll: bool) -> Rc<VecModel<TrackItem>> {
    let l = &mut s.lists[list];
    l.gen += 1;
    l.thumbs = thumbs;
    l.model = Rc::new(VecModel::from(items));
    l.requested.clear();
    l.loaded.clear();
    if !keep_scroll {
        l.visible = (0, 15);
    }
    let (gen, (first, last), model) = (l.gen, l.visible, l.model.clone());
    s.thumbs.set_gen(list, gen);
    s.thumbs.set_visible(list, first, last);
    request_visible_thumbs(s, list);
    model
}

/// Queue thumbnail downloads for the rows that are (nearly) visible.
fn request_visible_thumbs(s: &mut State, list: usize) {
    let n = s.lists[list].thumbs.len();
    if n == 0 {
        return;
    }
    let (first, last) = s.lists[list].visible;
    let end = (last + 4).min(n - 1);
    for i in first.min(end)..=end {
        if !s.lists[list].requested.insert(i) {
            continue;
        }
        let target = ThumbTarget::Row { list, gen: s.lists[list].gen, index: i };
        let th = s.lists[list].thumbs[i].clone();
        let img = thumb_or_request(s, &th, TRACK_THUMB, target);
        if img.size().width > 0 {
            set_row_thumb(s, list, i, img);
        }
    }
}

fn set_row_thumb(s: &mut State, list: usize, index: usize, img: Image) {
    let l = &mut s.lists[list];
    if let Some(mut row) = l.model.row_data(index) {
        row.thumb = img;
        l.model.set_row_data(index, row);
        l.loaded.push_back(index);
    }
    // Drop thumbnails of rows far away from the visible range.
    let (first, last) = l.visible;
    let mut guard = l.loaded.len();
    while l.loaded.len() > MAX_ROW_THUMBS && guard > 0 {
        guard -= 1;
        let Some(i) = l.loaded.pop_front() else { break };
        if i + 10 >= first && i <= last + 10 {
            l.loaded.push_back(i);
            continue;
        }
        if let Some(mut row) = l.model.row_data(i) {
            row.thumb = Image::default();
            l.model.set_row_data(i, row);
        }
        l.requested.remove(&i);
    }
}

// ------------------------------------------------------------------ audio settings

fn audio_filter(st: &store::Settings) -> String {
    let mut graph: Vec<String> = Vec::new();
    if st.level {
        // Stronger = shorter smoothing window and more gain for quiet parts.
        // The window (g × f ms) is buffered, so keep it short: ≤ ~10 s of audio.
        let s = (st.level_strength / 100.0).clamp(0.0, 1.0);
        let mut g = (101.0 - s * 70.0) as i32;
        if g % 2 == 0 {
            g += 1;
        }
        graph.push(format!("dynaudnorm=f=100:g={g}:m={:.1}:p=0.9", 2.0 + s * 18.0));
    }
    if st.eq_enabled {
        for (f, g) in EQ_BANDS.iter().zip(&st.eq) {
            if g.abs() >= 0.5 {
                graph.push(format!("equalizer=f={f}:t=o:w=1:g={g:.0}"));
            }
        }
    }
    if st.normalize || st.eq_enabled {
        // Boosted songs / EQ must not clip.
        graph.push("alimiter=limit=0.97:level=0".into());
    }
    if graph.is_empty() {
        String::new()
    } else {
        format!("lavfi=[{}]", graph.join(","))
    }
}

/// Applies the audio settings; returns an error when mpv rejects the filter chain.
fn apply_audio(s: &State) -> Result<(), String> {
    let Some(m) = &s.mpv else { return Ok(()) };
    let st = &s.saved.settings;
    let af = m.set_property_string("af", &audio_filter(st));
    let _ = m.set_property_string("audio-channels", if st.mono { "mono" } else { "auto-safe" });
    let _ = m.set_property_string("loop-file", if st.repeat_one { "inf" } else { "no" });
    apply_gain(s);
    af
}

/// Per-song loudness normalisation through mpv's volume-gain (dB).
fn apply_gain(s: &State) {
    let Some(m) = &s.mpv else { return };
    let gain = if s.saved.settings.normalize {
        current_track(s)
            .and_then(|t| s.loudness.get(&t.video_id).copied().flatten())
            .map(|db| (-db).clamp(-15.0, 6.0))
            .unwrap_or(0.0)
    } else {
        0.0
    };
    let _ = m.set_property_f64("volume-gain", gain);
}

fn request_loudness(s: &mut State, idx: Option<usize>) {
    if !s.saved.settings.normalize {
        return;
    }
    let Some(t) = idx.and_then(|i| s.queue.get(i)) else { return };
    let id = t.track.video_id.clone();
    if !s.loudness.contains_key(&id) && s.loudness_req.insert(id.clone()) {
        let _ = s.api.send(ApiCmd::Loudness(id));
    }
}

fn refresh_devices(ui: &AppWindow) {
    let list = with(|s| s.mpv.as_ref().and_then(|m| m.get_property_string("audio-device-list")));
    let Some(json) = list else { return };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) else { return };
    let mut names = Vec::new();
    let mut labels: Vec<SharedString> = Vec::new();
    for d in v.as_array().into_iter().flatten() {
        let name = d["name"].as_str().unwrap_or_default().to_string();
        let label = if name == "auto" { "システムの既定".to_string() } else { d["description"].as_str().unwrap_or(&name).to_string() };
        names.push(name);
        labels.push(label.into());
    }
    let idx = with(|s| {
        let idx = names.iter().position(|n| *n == s.saved.settings.device).unwrap_or(0);
        s.devices = names;
        idx
    });
    let g = ui.global::<AppState>();
    g.set_devices(ModelRc::from(Rc::new(VecModel::from(labels))));
    g.set_device_index(idx as i32);
}

fn set_device(ui: &AppWindow, i: usize) {
    let ok = with(|s| {
        let Some(name) = s.devices.get(i).cloned() else { return false };
        if let Some(m) = &s.mpv {
            let _ = m.set_property_string("audio-device", &name);
        }
        s.saved.settings.device = name;
        true
    });
    if ok {
        ui.global::<AppState>().set_device_index(i as i32);
        schedule_save();
    }
}

fn read_settings(ui: &AppWindow) {
    let g = ui.global::<AppState>();
    with(|s| {
        let st = &mut s.saved.settings;
        st.normalize = g.get_normalize();
        st.level = g.get_level();
        st.level_strength = g.get_level_strength();
        st.quality = g.get_quality();
        st.eq_enabled = g.get_eq_enabled();
        st.eq = g.get_eq().iter().collect();
        st.mono = g.get_mono();
        let cur = s.now;
        request_loudness(s, cur);
        apply_audio(s)
    })
    .map_err(|e| show_toast(ui, format!("音声フィルターを適用できませんでした: {e}")))
    .ok();
    schedule_save();
}

fn push_settings(ui: &AppWindow) {
    let g = ui.global::<AppState>();
    let st = with(|s| s.saved.settings.clone());
    g.set_normalize(st.normalize);
    g.set_level(st.level);
    g.set_level_strength(st.level_strength);
    g.set_quality(st.quality);
    g.set_eq_enabled(st.eq_enabled);
    g.set_eq(ModelRc::from(Rc::new(VecModel::from(st.eq.clone()))));
    g.set_mono(st.mono);
    g.set_volume(st.volume);
    g.set_end_action(st.end_action);
    g.set_repeat_one(st.repeat_one);
    g.set_download_dir(worker::download_dir().display().to_string().into());
}

// ------------------------------------------------------------------ playback

fn quality(s: &State) -> u8 {
    s.saved.settings.quality.clamp(0, 2) as u8
}

fn current_track(s: &State) -> Option<&Track> {
    s.now.and_then(|i| s.queue.get(i)).map(|q| &q.track)
}

fn cached_stream(s: &State, video_id: &str) -> Option<Stream> {
    let (st, at) = s.streams.get(&(video_id.to_string(), quality(s)))?;
    (at.elapsed() < STREAM_TTL).then(|| st.clone())
}

fn ensure_resolving(s: &mut State, idx: usize, urgent: bool) {
    let Some(q) = s.queue.get(idx) else { return };
    let id = q.track.video_id.clone();
    if cached_stream(s, &id).is_some() {
        return;
    }
    let key = (id.clone(), quality(s));
    if s.pending.insert(key.clone()) || urgent {
        s.resolver.request(&id, key.1, urgent);
    }
}

fn mpv_load(mpv: &Mpv, st: &Stream, mode: &str) -> Result<(), String> {
    match &st.user_agent {
        // %len% escapes the value, the user agent contains commas.
        Some(ua) => mpv.command(&["loadfile", &st.url, mode, "-1", &format!("user-agent=%{}%{ua}", ua.len())]),
        None => mpv.command(&["loadfile", &st.url, mode]),
    }
}

/// Index of the song after the current one, honouring "repeat the queue".
fn next_index(s: &State) -> Option<usize> {
    let n = s.now?;
    if n + 1 < s.queue.len() {
        Some(n + 1)
    } else if s.saved.settings.end_action == 1 && !s.queue.is_empty() {
        Some(0)
    } else {
        None
    }
}

/// Keep mpv's prefetched next entry in line with the queue (gapless transitions).
fn sync_next(s: &mut State) {
    let Some(m) = s.mpv.clone() else { return };
    let next = next_index(s);
    let want = next.map(|i| s.queue[i].uid);
    if s.entries.len() >= 2 && Some(s.entries[1]) != want {
        while s.entries.len() > 1 {
            let _ = m.command(&["playlist-remove", "1"]);
            s.entries.pop();
        }
    }
    let Some(ni) = next else { return };
    ensure_resolving(s, ni, false);
    request_loudness(s, Some(ni));
    let now_uid = s.now.map(|i| s.queue[i].uid);
    if s.entries.len() == 1 && Some(s.entries[0]) == now_uid {
        let vid = s.queue[ni].track.video_id.clone();
        if let Some(st) = cached_stream(s, &vid) {
            if mpv_load(&m, &st, "append").is_ok() {
                s.entries.push(s.queue[ni].uid);
            }
        }
    }
}

/// Ask for similar songs when the last queued song starts (autoplay).
fn maybe_autoplay(s: &mut State) {
    if s.saved.settings.end_action != 2 {
        return;
    }
    let Some(n) = s.now else { return };
    if n + 1 < s.queue.len() {
        return;
    }
    let q = &s.queue[n];
    if s.radio_seed != Some(q.uid) {
        s.radio_seed = Some(q.uid);
        let _ = s.api.send(ApiCmd::Radio { seed: q.uid, video_id: q.track.video_id.clone() });
    }
}

/// Start playing queue index `idx`.
fn start(s: &mut State, idx: usize) -> Result<(), String> {
    let Some(q) = s.queue.get(idx) else { return Ok(()) };
    let (uid, vid) = (q.uid, q.track.video_id.clone());
    let mpv = s.mpv.clone().ok_or("libmpv を読み込めていないため再生できません")?;
    s.now = Some(idx);
    s.radio_wait = false;
    match cached_stream(s, &vid) {
        Some(st) => {
            mpv_load(&mpv, &st, "replace")?;
            mpv.set_property_string("pause", "no")?;
            s.entries = vec![uid];
            s.waiting = None;
        }
        None => {
            mpv.command(&["stop"])?;
            s.entries.clear();
            s.waiting = Some(uid);
            ensure_resolving(s, idx, true);
        }
    }
    request_loudness(s, Some(idx));
    apply_gain(s);
    sync_next(s);
    maybe_autoplay(s);
    Ok(())
}

/// Update everything that shows the current song.
fn refresh_now(ui: &AppWindow) {
    let g = ui.global::<AppState>();
    let info = with(|s| {
        let t = current_track(s).cloned()?;
        s.art_token += 1;
        let token = s.art_token;
        let art = thumb_or_request(s, &t.thumbs, ART_SIZE, ThumbTarget::Art { token });
        Some((t, art, s.waiting.is_some(), s.now.unwrap_or(0)))
    });
    match info {
        Some((t, art, loading, now)) => {
            let changed = g.get_now_vid() != t.video_id.as_str() || !g.get_has_media();
            g.set_has_media(true);
            g.set_queue_now(now as i32);
            if changed {
                g.set_now_vid(t.video_id.as_str().into());
                g.set_now_title(t.title.into());
                g.set_now_artist(t.artist.into());
                g.set_now_album(t.album.into());
                g.set_position(0.0);
                g.set_position_text("0:00".into());
                g.set_duration(0.0);
                g.set_duration_text(if t.duration.is_empty() { "0:00".into() } else { t.duration.into() });
            }
            g.set_now_art(art);
            if loading {
                g.set_media_loading(true);
            }
        }
        None => {
            g.set_has_media(false);
            g.set_queue_now(-1);
            g.set_now_vid("".into());
            g.set_np_open(false);
            g.set_full_player(false);
        }
    }
}

fn rebuild_queue_model(ui: &AppWindow) {
    let (model, now) = with(|s| {
        let items = s.queue.iter().map(|q| track_item(&q.track)).collect();
        let thumbs = s.queue.iter().map(|q| q.track.thumbs.clone()).collect();
        (set_list(s, LIST_QUEUE, items, thumbs, true), s.now)
    });
    let g = ui.global::<AppState>();
    g.set_queue(ModelRc::from(model));
    g.set_queue_now(now.map(|n| n as i32).unwrap_or(-1));
}

/// Call after any change of the queue contents or order.
fn queue_changed(ui: &AppWindow) {
    with(|s| {
        sync_next(s);
        maybe_autoplay(s);
    });
    rebuild_queue_model(ui);
}

fn jump(ui: &AppWindow, idx: usize) {
    let res = with(|s| {
        s.retried = None;
        start(s, idx)
    });
    if let Err(e) = res {
        show_toast(ui, e);
    }
    refresh_now(ui);
}

fn new_items(s: &mut State, tracks: Vec<Track>) -> Vec<QItem> {
    tracks
        .into_iter()
        .map(|track| {
            s.next_uid += 1;
            QItem { uid: s.next_uid, track }
        })
        .collect()
}

/// Reset the queue to `tracks` and play the first one.
fn play_tracks(ui: &AppWindow, tracks: Vec<Track>) {
    if tracks.is_empty() {
        return;
    }
    with(|s| {
        s.queue = new_items(s, tracks);
        s.now = None;
        s.entries.clear();
        s.radio_seed = None;
    });
    rebuild_queue_model(ui);
    jump(ui, 0);
    queue_changed(ui);
}

/// "Play next" (`next == true`) or "add to queue".
fn enqueue(ui: &AppWindow, tracks: Vec<Track>, next: bool) {
    if tracks.is_empty() {
        return;
    }
    let n = tracks.len();
    let first = tracks[0].title.clone();
    let idle = with(|s| s.now.is_none() || s.queue.is_empty());
    if idle {
        play_tracks(ui, tracks);
        return;
    }
    with(|s| {
        let items = new_items(s, tracks);
        let at = if next { s.now.map(|i| i + 1).unwrap_or(0) } else { s.queue.len() };
        s.queue.splice(at..at, items);
    });
    queue_changed(ui);
    let what = if n == 1 { format!("「{first}」") } else { format!("{n} 曲") };
    show_toast(ui, if next { format!("{what}を次に再生します") } else { format!("{what}を再生キューに追加しました") });
}

fn stop_playback(ui: &AppWindow) {
    with(|s| {
        if let Some(m) = &s.mpv {
            let _ = m.command(&["stop"]);
        }
        s.queue.clear();
        s.now = None;
        s.entries.clear();
        s.waiting = None;
    });
    rebuild_queue_model(ui);
    refresh_now(ui);
}

fn queue_move(ui: &AppWindow, from: usize, to: usize) {
    with(|s| {
        if from >= s.queue.len() || to >= s.queue.len() || from == to {
            return;
        }
        let cur = s.now.map(|i| s.queue[i].uid);
        let item = s.queue.remove(from);
        s.queue.insert(to, item);
        s.now = cur.and_then(|u| s.queue.iter().position(|q| q.uid == u));
    });
    queue_changed(ui);
}

fn queue_remove(ui: &AppWindow, i: usize) {
    let (removed_current, empty) = with(|s| {
        if i >= s.queue.len() {
            return (false, false);
        }
        let cur = s.now.map(|n| s.queue[n].uid);
        let removed = s.queue.remove(i);
        let removed_current = cur == Some(removed.uid);
        if !removed_current {
            s.now = cur.and_then(|u| s.queue.iter().position(|q| q.uid == u));
        }
        (removed_current, s.queue.is_empty())
    });
    if empty {
        stop_playback(ui);
        return;
    }
    if removed_current {
        let idx = with(|s| i.min(s.queue.len() - 1));
        with(|s| s.entries.clear());
        jump(ui, idx);
    }
    queue_changed(ui);
}

fn queue_shuffle(ui: &AppWindow) {
    with(|s| {
        let mut q = std::mem::take(&mut s.queue);
        match s.now {
            Some(n) if n < q.len() => {
                let cur = q.remove(n);
                shuffle(s, &mut q);
                q.insert(0, cur);
                s.now = Some(0);
            }
            _ => shuffle(s, &mut q),
        }
        s.queue = q;
    });
    queue_changed(ui);
}

fn queue_clear(ui: &AppWindow) {
    let playing = with(|s| match s.now {
        Some(n) if n < s.queue.len() => {
            let cur = s.queue.remove(n);
            s.queue = vec![cur];
            s.now = Some(0);
            true
        }
        _ => false,
    });
    if playing {
        queue_changed(ui);
    } else {
        stop_playback(ui);
    }
}

fn play_next(ui: &AppWindow) {
    let (next, autoplay_pending) = with(|s| {
        let pending = s.saved.settings.end_action == 2 && s.radio_seed.is_some() && s.now.is_some_and(|n| n + 1 >= s.queue.len());
        (next_index(s), pending)
    });
    match next {
        Some(i) => jump(ui, i),
        None if autoplay_pending => with(|s| s.radio_wait = true),
        None => {}
    }
}

fn mpv_cmd(args: &[&str]) {
    if let Some(m) = with(|s| s.mpv.clone()) {
        let _ = m.command(args);
    }
}

fn list_track(list: i32, index: i32) -> Option<Track> {
    let i = usize::try_from(index).ok()?;
    with(|s| match list {
        0 => s.page_tracks.get(i).cloned(),
        1 => s.results.get(i).cloned(),
        _ => s.queue.get(i).map(|q| q.track.clone()),
    })
}

// ------------------------------------------------------------------ pages

fn sidebar_items(s: &mut State) -> Vec<PlaylistItem> {
    s.recent_gen += 1;
    let gen = s.recent_gen;
    s.saved
        .sidebar()
        .into_iter()
        .enumerate()
        .map(|(i, (p, pinned))| {
            let thumbs = if p.thumb.is_empty() { vec![] } else { vec![Thumb { url: p.thumb.clone(), width: PLAYLIST_THUMB }] };
            let thumb = thumb_or_request(s, &thumbs, PLAYLIST_THUMB, ThumbTarget::Recent { gen, index: i });
            PlaylistItem { id: p.id.into(), title: p.title.into(), subtitle: p.subtitle.into(), thumb, pinned }
        })
        .collect()
}

fn refresh_sidebar(ui: &AppWindow) {
    let model = with(|s| {
        let items = sidebar_items(s);
        s.recent_model = Rc::new(VecModel::from(items));
        s.recent_model.clone()
    });
    ui.global::<AppState>().set_recent(ModelRc::from(model));
}

fn open_playlist(ui: &AppWindow, id: &str, title: &str) {
    let g = ui.global::<AppState>();
    if g.get_page() != 3 {
        g.set_back_page(g.get_page());
    }
    g.set_np_open(false);
    g.set_page(3);
    g.set_pl_id(id.into());
    g.set_pl_title(title.into());
    g.set_pl_subtitle("".into());
    g.set_pl_thumb(Image::default());
    g.set_tracks_loading(true);
    let pinned = with(|s| {
        s.page_req += 1;
        s.page_tracks.clear();
        s.page_info = SavedPlaylist { id: id.into(), title: title.into(), ..Default::default() };
        let model = set_list(s, LIST_TRACKS, vec![], vec![], false);
        let _ = s.api.send(ApiCmd::LoadPlaylist { req: s.page_req, browse_id: id.to_string() });
        (s.saved.is_pinned(id), model)
    });
    g.set_pl_pinned(pinned.0);
    g.set_tracks(ModelRc::from(pinned.1));
}

// ------------------------------------------------------------------ message handling

fn set_accounts(ui: &AppWindow, accounts: &store::Accounts) {
    let items: Vec<AccountItem> = accounts
        .accounts
        .iter()
        .map(|a| AccountItem { id: a.id.as_str().into(), name: a.name.as_str().into(), active: a.id == accounts.active })
        .collect();
    ui.global::<AppState>().set_accounts(ModelRc::from(Rc::new(VecModel::from(items))));
}

fn handle(ui: &AppWindow, msg: UiMsg) {
    let g = ui.global::<AppState>();
    match msg {
        UiMsg::NeedLogin { msg, accounts } => {
            set_accounts(ui, &accounts);
            if g.get_logged_in() {
                stop_playback(ui);
            }
            g.set_checking(false);
            g.set_logged_in(false);
            g.set_adding_account(false);
            g.set_busy(false);
            g.set_status(msg.into());
            g.set_playlists(ModelRc::default());
            g.set_home(ModelRc::default());
            g.set_page(0);
        }
        UiMsg::LoginFailed(msg) => {
            g.set_busy(false);
            g.set_status(msg.into());
        }
        UiMsg::LoggedIn { name, accounts } => {
            set_accounts(ui, &accounts);
            let switched = g.get_account_name() != name.as_str();
            g.set_checking(false);
            g.set_busy(false);
            g.set_status("".into());
            g.set_account_name(name.into());
            g.set_logged_in(true);
            if g.get_adding_account() || switched {
                g.set_adding_account(false);
                g.set_home(ModelRc::default());
                g.set_home_loading(true);
                g.set_page(0);
                g.set_back_page(0);
            }
        }
        UiMsg::Busy(b) => g.set_busy(b),
        UiMsg::Status(m) => g.set_status(m.into()),
        UiMsg::Toast(m) => show_toast(ui, m),
        UiMsg::Library(list) => {
            let model = with(|s| {
                s.lib_gen += 1;
                let gen = s.lib_gen;
                let items: Vec<PlaylistItem> = list
                    .iter()
                    .enumerate()
                    .map(|(i, p)| PlaylistItem {
                        id: p.browse_id.as_str().into(),
                        title: p.title.as_str().into(),
                        subtitle: p.subtitle.as_str().into(),
                        thumb: thumb_or_request(s, &p.thumbs, PLAYLIST_THUMB, ThumbTarget::Playlist { gen, index: i }),
                        pinned: false,
                    })
                    .collect();
                s.playlists_model = Rc::new(VecModel::from(items));
                s.playlists_model.clone()
            });
            g.set_playlists(ModelRc::from(model));
        }
        UiMsg::Home(shelves) => {
            let models = with(|s| {
                s.home_gen += 1;
                let gen = s.home_gen;
                s.home_models = shelves
                    .iter()
                    .enumerate()
                    .map(|(si, sh)| {
                        let cards: Vec<HomeCard> = sh
                            .items
                            .iter()
                            .enumerate()
                            .map(|(ci, it)| HomeCard {
                                title: it.title.as_str().into(),
                                subtitle: it.subtitle.as_str().into(),
                                thumb: thumb_or_request(s, &it.thumbs, HOME_THUMB, ThumbTarget::Home { gen, shelf: si, index: ci }),
                                song: matches!(it.target, HomeTarget::Song(_)),
                            })
                            .collect();
                        Rc::new(VecModel::from(cards))
                    })
                    .collect();
                s.home = shelves.iter().map(|sh| sh.items.clone()).collect();
                s.home_models.clone()
            });
            let rows: Vec<HomeShelf> = shelves
                .iter()
                .zip(models)
                .map(|(sh, m)| HomeShelf { title: sh.title.as_str().into(), items: ModelRc::from(m) })
                .collect();
            g.set_home(ModelRc::from(Rc::new(VecModel::from(rows))));
            g.set_home_loading(false);
        }
        UiMsg::Page { req, browse_id, page } => {
            if with(|s| s.page_req != req) {
                return;
            }
            let title = if page.title.is_empty() { g.get_pl_title().to_string() } else { page.title.clone() };
            let count = format!("{} 曲", page.tracks.len());
            let subtitle = if page.subtitle.is_empty() {
                count
            } else if page.subtitle.contains(" 曲") {
                page.subtitle.clone()
            } else {
                format!("{} · {count}", page.subtitle)
            };
            let (model, header) = with(|s| {
                let items = page.tracks.iter().map(track_item).collect();
                let thumbs = page.tracks.iter().map(|t| t.thumbs.clone()).collect();
                s.page_tracks = page.tracks.clone();
                let model = set_list(s, LIST_TRACKS, items, thumbs, false);
                let header = thumb_or_request(s, &page.thumbs, HEADER_THUMB, ThumbTarget::Header { gen: req });
                // Remember it in "recently played playlists".
                let thumb = pick_thumb(&page.thumbs, PLAYLIST_THUMB)
                    .or_else(|| page.tracks.first().and_then(|t| pick_thumb(&t.thumbs, PLAYLIST_THUMB)))
                    .unwrap_or_default();
                s.page_info = SavedPlaylist { id: browse_id.clone(), title: title.clone(), subtitle: subtitle.clone(), thumb };
                (model, header)
            });
            g.set_tracks(ModelRc::from(model));
            g.set_pl_title(title.into());
            g.set_pl_subtitle(subtitle.into());
            g.set_pl_thumb(header);
            g.set_tracks_loading(false);
            with(|s| {
                let info = s.page_info.clone();
                s.saved.add_recent(info);
            });
            schedule_save();
            refresh_sidebar(ui);
        }
        UiMsg::PageError { req, msg } => {
            if with(|s| s.page_req == req) {
                g.set_tracks_loading(false);
                show_toast(ui, format!("読み込みに失敗しました: {msg}"));
            }
        }
        UiMsg::Results { req, tracks } => {
            if with(|s| s.search_req != req) {
                return;
            }
            let model = with(|s| {
                let items = tracks.iter().map(track_item).collect();
                let thumbs = tracks.iter().map(|t| t.thumbs.clone()).collect();
                s.results = tracks;
                set_list(s, LIST_RESULTS, items, thumbs, false)
            });
            g.set_results(ModelRc::from(model));
            g.set_results_loading(false);
        }
        UiMsg::Radio { seed, tracks } => {
            let (added, wait) = with(|s| {
                if s.radio_seed != Some(seed) {
                    return (0, false);
                }
                let have: HashSet<String> = s.queue.iter().map(|q| q.track.video_id.clone()).collect();
                let fresh: Vec<Track> = tracks.into_iter().filter(|t| !have.contains(&t.video_id)).take(AUTOPLAY_ADD).collect();
                let n = fresh.len();
                let items = new_items(s, fresh);
                s.queue.extend(items);
                (n, std::mem::replace(&mut s.radio_wait, false))
            });
            if added > 0 {
                queue_changed(ui);
                if wait {
                    play_next(ui);
                }
            }
        }
        UiMsg::Lyrics { video_id, lyrics } => {
            let is_now = g.get_now_vid() == video_id.as_str();
            with(|s| {
                s.lyrics_req.remove(&video_id);
                s.lyrics.insert(video_id, lyrics.clone());
            });
            if is_now {
                let (text, src) = lyrics.unwrap_or_default();
                g.set_lyrics_text(text.into());
                g.set_lyrics_source(src.into());
                g.set_lyrics_loading(false);
            }
        }
        UiMsg::Loudness { video_id, db } => {
            with(|s| {
                s.loudness_req.remove(&video_id);
                s.loudness.insert(video_id.clone(), db);
                if current_track(s).is_some_and(|t| t.video_id == video_id) {
                    apply_gain(s);
                }
            });
        }
        UiMsg::Comments { video_id, result } => {
            let is_now = g.get_now_vid() == video_id.as_str();
            with(|s| {
                s.comments_req.remove(&video_id);
                if s.comments.len() > 30 {
                    s.comments.clear();
                }
                s.comments.insert(video_id, result.clone());
            });
            if is_now {
                show_comments(ui, &result);
            }
        }
        UiMsg::Thumb { target, url, buf } => {
            let img = Image::from_rgba8(buf);
            let size = match target {
                ThumbTarget::Playlist { .. } | ThumbTarget::Recent { .. } => PLAYLIST_THUMB,
                ThumbTarget::Home { .. } => HOME_THUMB,
                ThumbTarget::Row { .. } => TRACK_THUMB,
                ThumbTarget::Art { .. } => ART_SIZE,
                ThumbTarget::Header { .. } => HEADER_THUMB,
            };
            with(|s| remember_image(s, cache_key(&url, size), &img));
            match target {
                ThumbTarget::Playlist { gen, index } => with(|s| {
                    if s.lib_gen == gen {
                        if let Some(mut row) = s.playlists_model.row_data(index) {
                            row.thumb = img;
                            s.playlists_model.set_row_data(index, row);
                        }
                    }
                }),
                ThumbTarget::Recent { gen, index } => with(|s| {
                    if s.recent_gen == gen {
                        if let Some(mut row) = s.recent_model.row_data(index) {
                            row.thumb = img;
                            s.recent_model.set_row_data(index, row);
                        }
                    }
                }),
                ThumbTarget::Home { gen, shelf, index } => with(|s| {
                    if s.home_gen == gen {
                        if let Some(m) = s.home_models.get(shelf) {
                            if let Some(mut row) = m.row_data(index) {
                                row.thumb = img;
                                m.set_row_data(index, row);
                            }
                        }
                    }
                }),
                ThumbTarget::Row { list, gen, index } => with(|s| {
                    if s.lists[list].gen == gen {
                        set_row_thumb(s, list, index, img);
                    }
                }),
                ThumbTarget::Art { token } => {
                    if with(|s| s.art_token == token) {
                        g.set_now_art(img);
                    }
                }
                ThumbTarget::Header { gen } => {
                    if with(|s| s.page_req == gen) {
                        g.set_pl_thumb(img);
                    }
                }
            }
        }
        UiMsg::ThumbSkipped(target) => {
            if let ThumbTarget::Row { list, gen, index } = target {
                with(|s| {
                    if s.lists[list].gen == gen {
                        s.lists[list].requested.remove(&index);
                    }
                });
            }
        }
        UiMsg::Resolved { video_id, quality: q, result } => {
            let outcome = with(|s| -> Result<(), String> {
                s.pending.remove(&(video_id.clone(), q));
                let waiting_idx = s
                    .waiting
                    .and_then(|u| s.queue.iter().position(|x| x.uid == u))
                    .filter(|&i| s.queue[i].track.video_id == video_id);
                match result {
                    Ok(st) => {
                        if s.streams.len() > 500 {
                            s.streams.clear();
                        }
                        s.streams.insert((video_id, q), (st, Instant::now()));
                        match waiting_idx {
                            Some(i) if q == quality(s) => start(s, i),
                            _ => {
                                sync_next(s);
                                Ok(())
                            }
                        }
                    }
                    Err(e) if waiting_idx.is_some() => {
                        s.waiting = None;
                        Err(format!("再生できませんでした: {e}"))
                    }
                    Err(_) => Ok(()), // failed prefetch: retried when the song is reached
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

fn show_comments(ui: &AppWindow, result: &Result<Vec<Comment>, String>) {
    let g = ui.global::<AppState>();
    g.set_comments_loading(false);
    match result {
        Ok(list) => {
            let items: Vec<CommentItem> = list
                .iter()
                .map(|c| CommentItem {
                    author: c.author.as_str().into(),
                    text: c.text.as_str().into(),
                    likes: c.likes.as_str().into(),
                    time: c.time.as_str().into(),
                })
                .collect();
            g.set_comments(ModelRc::from(Rc::new(VecModel::from(items))));
            g.set_comments_error("".into());
        }
        Err(e) => {
            g.set_comments(ModelRc::default());
            g.set_comments_error(format!("コメントを取得できませんでした: {e}").into());
        }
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
            let moved = with(|s| {
                let Some(p) = usize::try_from(pos).ok().filter(|&p| p > 0 && p < s.entries.len()) else { return false };
                let uid = s.entries[p];
                if let Some(m) = s.mpv.clone() {
                    for _ in 0..p {
                        let _ = m.command(&["playlist-remove", "0"]);
                    }
                }
                s.entries.drain(..p);
                let Some(idx) = s.queue.iter().position(|q| q.uid == uid) else { return false };
                s.now = Some(idx);
                s.retried = None;
                request_loudness(s, Some(idx));
                apply_gain(s);
                sync_next(s);
                maybe_autoplay(s);
                true
            });
            if moved {
                refresh_now(ui);
            }
        }
        MpvMsg::EndFile(reason) => {
            // eof (0) or error (4) of the last entry in mpv's playlist: advance manually,
            // because the next song was not resolved in time (or there is none).
            if reason != 0 && reason != 4 {
                return;
            }
            let (alone, now, retry) = with(|s| {
                let alone = s.entries.len() <= 1 && s.waiting.is_none();
                let mut retry = false;
                if let Some(n) = s.now {
                    let q = &s.queue[n];
                    if reason == 4 && s.retried != Some(q.uid) {
                        // The stream URL may have expired: resolve again once.
                        let key = (q.track.video_id.clone(), quality(s));
                        s.streams.remove(&key);
                        s.retried = Some(q.uid);
                        retry = true;
                    }
                }
                (alone, s.now, retry)
            });
            let Some(now) = now.filter(|_| alone) else { return };
            if retry {
                jump(ui, now);
            } else {
                if reason == 4 {
                    show_toast(ui, "再生できなかったため次の曲へ進みます");
                }
                play_next(ui);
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
    let _ = m.request_log_messages("error");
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
                    // Report broken audio filter chains (settings) to the user.
                    Event::Log { prefix, text } if prefix == "cplayer" && text.contains("filter") => {
                        post(UiMsg::Toast("音声フィルターを初期化できませんでした（設定を確認してください）".into()));
                        continue;
                    }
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

    #[test]
    fn filter_chain() {
        let mut st = store::Settings::default();
        st.normalize = false;
        assert_eq!(audio_filter(&st), "");
        st.level = true;
        st.level_strength = 100.0;
        st.eq_enabled = true;
        st.eq[0] = 3.0;
        let f = audio_filter(&st);
        assert!(f.starts_with("lavfi=[dynaudnorm=f=100:g=31:m=20.0"), "{f}");
        assert!(f.contains("equalizer=f=31:t=o:w=1:g=3,alimiter"), "{f}");
    }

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
        resolver.request("jNQXAC9IVRw", 0, true);
        let stream = loop {
            if let UiMsg::Resolved { result, .. } = rx.recv_timeout(Duration::from_secs(60)).expect("timeout") {
                break result.expect("resolve failed");
            }
        };
        println!("resolved in {:?}", t0.elapsed());
        let m = setup_mpv().expect("mpv");
        m.set_property_f64("volume", 0.0).unwrap();
        m.request_log_messages("error").unwrap();
        let af = audio_filter(&store::Settings { level: true, eq_enabled: true, ..Default::default() });
        m.set_property_string("af", &af).expect("af accepted");
        m.set_property_f64("volume-gain", -3.0).expect("volume-gain");
        mpv_load(&m, &stream, "replace").expect("loadfile");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut played = 0.0;
        while Instant::now() < deadline && played < 2.0 {
            if let Some(Event::Property { id: PROP_TIME, value: PropValue::Double(t) }) = m.wait_event(0.5) {
                played = t;
            }
        }
        // Re-applying the chain while audio is running must succeed (filters are initialised now).
        let errors = |m: &Mpv, af: &str| -> Vec<String> {
            m.set_property_string("af", af).expect("af");
            let mut errs = Vec::new();
            let until = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < until {
                if let Some(Event::Log { prefix, text }) = m.wait_event(0.1) {
                    errs.push(format!("{prefix}: {text}"));
                }
            }
            errs
        };
        let mut eq = store::Settings { level: true, eq_enabled: true, ..Default::default() };
        eq.eq = vec![6.0, 3.0, 0.0, 0.0, -2.0, 0.0, 0.0, 2.0, 4.0, 6.0];
        let good = errors(&m, &audio_filter(&eq));
        let bad = errors(&m, "lavfi=[bogus_filter]");
        println!("good chain errors: {good:?}
bogus chain errors: {bad:?}");
        assert!(good.is_empty(), "filter chain failed: {good:?}");
        assert!(!bad.is_empty(), "errors are not reported");
        println!("time-pos reached {played:.1}s; devices: {:?}", m.get_property_string("audio-device-list").map(|s| s.len()));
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

    let saved = Saved::load();
    if let Some(m) = &mpv {
        let _ = m.set_property_f64("volume", saved.settings.volume as f64);
        if saved.settings.device != "auto" && !saved.settings.device.is_empty() {
            let _ = m.set_property_string("audio-device", &saved.settings.device);
        }
    }
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);

    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            api: api_tx,
            post: post.clone(),
            thumbs: Pool::new(3, post.clone()),
            resolver: Resolver::new(2, post.clone()),
            mpv: mpv.clone(),
            saved,
            save_scheduled: false,
            images: HashMap::new(),
            image_order: VecDeque::new(),
            playlists_model: Rc::new(VecModel::default()),
            lib_gen: 0,
            recent_model: Rc::new(VecModel::default()),
            recent_gen: 0,
            home: Vec::new(),
            home_models: Vec::new(),
            home_gen: 0,
            lists: Default::default(),
            page_tracks: Vec::new(),
            page_info: SavedPlaylist::default(),
            page_req: 0,
            results: Vec::new(),
            search_req: 0,
            queue: Vec::new(),
            now: None,
            next_uid: 0,
            entries: Vec::new(),
            waiting: None,
            retried: None,
            radio_seed: None,
            radio_wait: false,
            streams: HashMap::new(),
            pending: HashSet::new(),
            loudness: HashMap::new(),
            loudness_req: HashSet::new(),
            lyrics: HashMap::new(),
            lyrics_req: HashSet::new(),
            comments: HashMap::new(),
            comments_req: HashSet::new(),
            devices: Vec::new(),
            idle: true,
            mpv_paused: false,
            position: 0.0,
            art_token: 0,
            toast_token: 0,
            rng: seed | 1,
        })
    });
    let _ = with(|s| apply_audio(s));
    push_settings(&ui);
    refresh_sidebar(&ui);

    let g = ui.global::<AppState>();
    let send = |cmd: ApiCmd| with(|s| { let _ = s.api.send(cmd); });

    g.on_login_cookie(move |text| send(ApiCmd::LoginCookie(text.to_string())));
    g.on_login_browser(move |b| send(ApiCmd::LoginBrowser(b.to_string())));
    let w = ui.as_weak();
    g.on_cancel_login(move || {
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        g.set_adding_account(false);
        g.set_status("".into());
    });
    g.on_switch_account(move |id| send(ApiCmd::SwitchAccount(id.to_string())));
    g.on_remove_account(move |id| send(ApiCmd::RemoveAccount(id.to_string())));
    let w = ui.as_weak();
    g.on_refresh(move || {
        w.unwrap().global::<AppState>().set_home_loading(true);
        send(ApiCmd::LoadLibrary);
        send(ApiCmd::LoadHome);
    });

    let w = ui.as_weak();
    g.on_open_playlist(move |id, title| open_playlist(&w.unwrap(), &id, &title));

    let w = ui.as_weak();
    g.on_open_home_item(move |si, ci| {
        let ui = w.unwrap();
        let item = with(|s| s.home.get(si as usize).and_then(|sh| sh.get(ci as usize)).cloned());
        match item.map(|i| (i.title, i.target)) {
            Some((title, HomeTarget::Browse(id))) => open_playlist(&ui, &id, &title),
            Some((_, HomeTarget::Song(t))) => play_tracks(&ui, vec![t]),
            None => {}
        }
    });

    let w = ui.as_weak();
    g.on_search(move |q| {
        let q = q.trim().to_string();
        if q.is_empty() {
            return;
        }
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        g.set_query(q.as_str().into());
        g.set_results_loading(true);
        let model = with(|s| {
            s.search_req += 1;
            s.results.clear();
            let _ = s.api.send(ApiCmd::Search { req: s.search_req, query: q });
            set_list(s, LIST_RESULTS, vec![], vec![], false)
        });
        g.set_results(ModelRc::from(model));
    });

    let w = ui.as_weak();
    g.on_play_track(move |list, i| {
        let ui = w.unwrap();
        let Ok(i) = usize::try_from(i) else { return };
        // A song picked from a list: the queue becomes that song and the rest of the list.
        let tracks = with(|s| match list as usize {
            LIST_TRACKS => s.page_tracks.get(i..).map(<[Track]>::to_vec),
            LIST_RESULTS => s.results.get(i..).map(<[Track]>::to_vec),
            _ => None,
        });
        match tracks {
            Some(t) => play_tracks(&ui, t),
            None => jump(&ui, i),
        }
    });

    let w = ui.as_weak();
    g.on_play_playlist(move |shuf| {
        let ui = w.unwrap();
        let tracks = with(|s| {
            let mut t = s.page_tracks.clone();
            if shuf {
                shuffle(s, &mut t);
            }
            t
        });
        play_tracks(&ui, tracks);
    });

    let w = ui.as_weak();
    g.on_toggle_pin(move || {
        let ui = w.unwrap();
        let pinned = with(|s| {
            let info = s.page_info.clone();
            let pinned = s.saved.toggle_pin(info);
            s.saved.save();
            pinned
        });
        ui.global::<AppState>().set_pl_pinned(pinned);
        refresh_sidebar(&ui);
        show_toast(&ui, if pinned { "ピン留めしました" } else { "ピン留めを解除しました" });
    });

    let w = ui.as_weak();
    g.on_menu_action(move |kind, list, index, action| {
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        match kind {
            0 => {
                let list = if list == LIST_NOW { LIST_QUEUE as i32 } else { list };
                let Some(t) = list_track(list, index) else { return };
                match action {
                    0 => enqueue(&ui, vec![t], true),
                    1 => enqueue(&ui, vec![t], false),
                    2 => {
                        show_toast(&ui, format!("ダウンロードを開始しました: {}", t.title));
                        worker::spawn_download(t, with(|s| s.post.clone()));
                    }
                    3 => {
                        g.set_info_title(t.title.as_str().into());
                        g.set_info_artist(t.artist.as_str().into());
                        g.set_info_album(t.album.as_str().into());
                        g.set_info_duration(t.duration.as_str().into());
                        g.set_info_url(format!("https://music.youtube.com/watch?v={}", t.video_id).into());
                        g.set_info_open(true);
                    }
                    4 => queue_remove(&ui, index as usize),
                    _ => {}
                }
            }
            1 => {
                let mut tracks = with(|s| s.page_tracks.clone());
                match action {
                    0 => enqueue(&ui, tracks, true),
                    1 => enqueue(&ui, tracks, false),
                    2 => {
                        with(|s| shuffle(s, &mut tracks));
                        enqueue(&ui, tracks, false);
                    }
                    _ => {}
                }
            }
            2 => match action {
                0 => {
                    g.set_status("".into());
                    g.set_adding_account(true);
                }
                1 => g.invoke_go(5),
                _ => g.invoke_go(4),
            },
            3 => set_device(&ui, action as usize),
            _ => {}
        }
    });

    let w = ui.as_weak();
    g.on_toggle_pause(move || {
        let (stopped, now) = with(|s| (s.idle && s.entries.is_empty() && s.waiting.is_none(), s.now));
        match now {
            Some(n) if stopped => jump(&w.unwrap(), n),
            _ => mpv_cmd(&["cycle", "pause"]),
        }
    });

    let w = ui.as_weak();
    g.on_next(move || play_next(&w.unwrap()));

    let w = ui.as_weak();
    g.on_prev(move || {
        let (now, t) = with(|s| (s.now, s.position));
        match now {
            Some(n) if t <= 3.0 && n > 0 => jump(&w.unwrap(), n - 1),
            _ => mpv_cmd(&["seek", "0", "absolute"]),
        }
    });

    g.on_seek(move |sec| mpv_cmd(&["seek", &format!("{sec:.2}"), "absolute"]));

    let w = ui.as_weak();
    g.on_set_volume(move |v| {
        let v = v.clamp(0.0, 100.0);
        w.unwrap().global::<AppState>().set_volume(v);
        with(|s| {
            s.saved.settings.volume = v;
            if let Some(m) = &s.mpv {
                let _ = m.set_property_f64("volume", v as f64);
            }
        });
        schedule_save();
    });

    g.on_visible_range(move |list, first, last| {
        let Ok(list) = usize::try_from(list) else { return };
        if list >= LISTS {
            return;
        }
        with(|s| {
            let first = first.max(0) as usize;
            let last = (last.max(0) as usize).max(first);
            s.lists[list].visible = (first, last);
            s.thumbs.set_visible(list, first, last);
            request_visible_thumbs(s, list);
        });
    });

    let w = ui.as_weak();
    g.on_queue_move(move |from, to| queue_move(&w.unwrap(), from.max(0) as usize, to.max(0) as usize));
    let w = ui.as_weak();
    g.on_queue_remove(move |i| queue_remove(&w.unwrap(), i.max(0) as usize));
    let w = ui.as_weak();
    g.on_queue_shuffle(move || queue_shuffle(&w.unwrap()));
    let w = ui.as_weak();
    g.on_queue_clear(move || queue_clear(&w.unwrap()));

    let w = ui.as_weak();
    g.on_set_repeat_one(move |on| {
        w.unwrap().global::<AppState>().set_repeat_one(on);
        with(|s| {
            s.saved.settings.repeat_one = on;
            let _ = apply_audio(s);
        });
        schedule_save();
    });

    let w = ui.as_weak();
    g.on_set_end_action(move |a| {
        let ui = w.unwrap();
        ui.global::<AppState>().set_end_action(a);
        with(|s| {
            s.saved.settings.end_action = a.clamp(0, 2);
            s.radio_seed = None;
            sync_next(s);
            maybe_autoplay(s);
        });
        schedule_save();
    });

    let w = ui.as_weak();
    g.on_want_lyrics(move || {
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        let vid = g.get_now_vid().to_string();
        if vid.is_empty() {
            return;
        }
        match with(|s| s.lyrics.get(&vid).cloned()) {
            Some(l) => {
                let (text, src) = l.unwrap_or_default();
                g.set_lyrics_text(text.into());
                g.set_lyrics_source(src.into());
                g.set_lyrics_loading(false);
            }
            None => {
                g.set_lyrics_text("".into());
                g.set_lyrics_source("".into());
                g.set_lyrics_loading(true);
                with(|s| {
                    if s.lyrics_req.insert(vid.clone()) {
                        let _ = s.api.send(ApiCmd::Lyrics(vid));
                    }
                });
            }
        }
    });

    let w = ui.as_weak();
    g.on_want_comments(move || {
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        let vid = g.get_now_vid().to_string();
        if vid.is_empty() {
            return;
        }
        match with(|s| s.comments.get(&vid).cloned()) {
            Some(r) => show_comments(&ui, &r),
            None => {
                g.set_comments(ModelRc::default());
                g.set_comments_error("".into());
                g.set_comments_loading(true);
                with(|s| {
                    if s.comments_req.insert(vid.clone()) {
                        worker::spawn_comments(vid, s.post.clone());
                    }
                });
            }
        }
    });

    let w = ui.as_weak();
    g.on_settings_changed(move || read_settings(&w.unwrap()));

    let w = ui.as_weak();
    g.on_set_eq(move |i, v| {
        let ui = w.unwrap();
        let g = ui.global::<AppState>();
        let eq = g.get_eq();
        if let Ok(i) = usize::try_from(i) {
            if i < eq.row_count() {
                eq.set_row_data(i, v.round());
            }
        }
        read_settings(&ui);
    });

    let w = ui.as_weak();
    g.on_eq_reset(move || {
        let ui = w.unwrap();
        ui.global::<AppState>().set_eq(ModelRc::from(Rc::new(VecModel::from(vec![0.0f32; EQ_BANDS.len()]))));
        read_settings(&ui);
    });

    let w = ui.as_weak();
    g.on_refresh_devices(move || refresh_devices(&w.unwrap()));
    let w = ui.as_weak();
    g.on_set_device(move |i| set_device(&w.unwrap(), i.max(0) as usize));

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

    with(|s| s.saved.save());
    // Shut mpv down cleanly.
    if let Some(m) = &mpv {
        let _ = m.command(&["quit"]);
    }
    if let Some(t) = mpv_thread {
        let _ = t.join();
    }
}
