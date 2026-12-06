//! Background API thread: login, library, playlists and search.

use crate::auth::{config_dir, cookie_path, CookieJar};
use crate::resolver::Stream;
use crate::thumbs::ThumbTarget;
use crate::ytm::{Client, Playlist, Track};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

pub enum ApiCmd {
    Init,
    LoginCookie(String),
    LoginBrowser(String),
    Logout,
    LoadLibrary,
    LoadPlaylist { req: u64, browse_id: String, title: String },
    Search { req: u64, query: String },
}

pub enum MpvMsg {
    Pos(f64),
    Duration(f64),
    Pause(bool),
    Idle(bool),
    PlaylistPos(i64),
    Loading(bool),
    /// reason: 0=eof 2=stop 3=quit 4=error 5=redirect
    EndFile(i32),
}

pub enum UiMsg {
    NeedLogin(String),
    LoggedIn(String),
    Busy(bool),
    Status(String),
    Toast(String),
    Library(Vec<Playlist>),
    Tracks { req: u64, title: String, subtitle: String, tracks: Vec<Track> },
    TracksError { req: u64, msg: String },
    Thumb { target: ThumbTarget, buf: SharedPixelBuffer<Rgba8Pixel> },
    ThumbSkipped(ThumbTarget),
    Resolved { video_id: String, result: Result<Stream, String> },
    Mpv(MpvMsg),
}

pub type Poster = Arc<dyn Fn(UiMsg) + Send + Sync>;

/// Locate yt-dlp. A bundled "onedir" build (lib/yt-dlp/) is preferred because it starts
/// ~10x faster than the single-file executable; otherwise fall back to PATH.
pub fn ytdlp_path() -> PathBuf {
    static CACHE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
            let mut dirs = Vec::new();
            if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
                dirs.push(dir.join("lib").join("yt-dlp"));
                dirs.push(dir.join("yt-dlp"));
                dirs.push(dir.join("lib"));
                dirs.push(dir);
            }
            if cfg!(debug_assertions) {
                dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lib").join("yt-dlp"));
            }
            dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(name))
        })
        .clone()
}

pub fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

fn import_from_browser(browser: &str) -> Result<CookieJar, String> {
    std::fs::create_dir_all(config_dir()).map_err(|e| e.to_string())?;
    let tmp = config_dir().join("browser-import.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut cmd = Command::new(ytdlp_path());
    cmd.args(["--ignore-config", "--no-warnings", "--cookies-from-browser", browser, "--cookies"]).arg(&tmp);
    hide_console(&mut cmd);
    // yt-dlp exits with "no URL" but still writes the cookie jar it loaded from the browser.
    let out = cmd.output().map_err(|e| format!("yt-dlp を起動できません（インストールされていますか？）: {e}"))?;
    let text = std::fs::read_to_string(&tmp);
    let _ = std::fs::remove_file(&tmp); // contains every cookie of the browser – never keep it
    let mut jar = match text {
        Ok(t) => CookieJar::parse_netscape(&t),
        Err(_) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("").trim().to_string();
            return Err(format!("{browser} から Cookie を読み込めませんでした。{line}"));
        }
    };
    jar.retain_youtube();
    if jar.sapisid().is_none() {
        return Err(format!(
            "{browser} に YouTube のログイン情報が見つかりませんでした。ブラウザで music.youtube.com にログインしてから再試行してください。"
        ));
    }
    Ok(jar)
}

pub fn spawn(rx: Receiver<ApiCmd>, post: Poster) {
    std::thread::Builder::new()
        .name("api".into())
        .spawn(move || {
            let mut client: Option<Client> = None;

            let login = |jar: CookieJar, save: bool, client: &mut Option<Client>| -> Result<(), String> {
                let c = Client::new(&jar)?;
                let name = c.account_name()?;
                if save {
                    jar.save()?;
                }
                *client = Some(c);
                post(UiMsg::LoggedIn(name));
                Ok(())
            };

            let load_library = |client: &Option<Client>| {
                if let Some(c) = client {
                    match c.library_playlists() {
                        Ok(p) => post(UiMsg::Library(p)),
                        Err(e) => post(UiMsg::Toast(format!("ライブラリの取得に失敗: {e}"))),
                    }
                }
            };

            while let Ok(cmd) = rx.recv() {
                match cmd {
                    // Debug builds only: KTUNE_DEMO=1 skips login and shows public playlists.
                    ApiCmd::Init if cfg!(debug_assertions) && std::env::var_os("KTUNE_DEMO").is_some() => {
                        client = Some(Client::anonymous());
                        post(UiMsg::LoggedIn("デモモード（未ログイン）".into()));
                        let demo = |id: &str, title: &str| Playlist {
                            browse_id: id.into(),
                            title: title.into(),
                            subtitle: "公開プレイリスト".into(),
                            thumbs: vec![],
                        };
                        post(UiMsg::Library(vec![
                            demo("VLPLIyWtPwrYr7Yqqj0-n0Sc4tPlaYSfoeGS", "J-POP 名曲"),
                            demo("VLPLH8SlvExlZpHM8GWkHxZzC9ioEvwih4h_", "J-POP ヒット"),
                        ]));
                    }
                    ApiCmd::Init => match CookieJar::load_saved() {
                        Some(jar) => match login(jar, false, &mut client) {
                            Ok(()) => load_library(&client),
                            Err(e) => post(UiMsg::NeedLogin(e)),
                        },
                        None => post(UiMsg::NeedLogin(String::new())),
                    },
                    ApiCmd::LoginCookie(text) => {
                        post(UiMsg::Busy(true));
                        post(UiMsg::Status("確認中…".into()));
                        let mut jar = CookieJar::parse_any(&text);
                        jar.retain_youtube();
                        match login(jar, true, &mut client) {
                            Ok(()) => load_library(&client),
                            Err(e) => post(UiMsg::NeedLogin(e)),
                        }
                    }
                    ApiCmd::LoginBrowser(browser) => {
                        post(UiMsg::Busy(true));
                        post(UiMsg::Status(format!("{browser} から取り込み中…")));
                        match import_from_browser(&browser).and_then(|jar| login(jar, true, &mut client)) {
                            Ok(()) => load_library(&client),
                            Err(e) => post(UiMsg::NeedLogin(e)),
                        }
                    }
                    ApiCmd::Logout => {
                        client = None;
                        let _ = std::fs::remove_file(cookie_path());
                        post(UiMsg::NeedLogin(String::new()));
                    }
                    ApiCmd::LoadLibrary => load_library(&client),
                    ApiCmd::LoadPlaylist { req, browse_id, title } => {
                        let Some(c) = &client else { continue };
                        match c.playlist_tracks(&browse_id) {
                            Ok(tracks) => {
                                let subtitle = format!("{} 曲", tracks.len());
                                post(UiMsg::Tracks { req, title, subtitle, tracks });
                            }
                            Err(msg) => post(UiMsg::TracksError { req, msg }),
                        }
                    }
                    ApiCmd::Search { req, query } => {
                        let Some(c) = &client else { continue };
                        match c.search_songs(&query) {
                            Ok(tracks) => {
                                let subtitle = format!("{} 件", tracks.len());
                                post(UiMsg::Tracks { req, title: format!("「{query}」の検索結果"), subtitle, tracks });
                            }
                            Err(msg) => post(UiMsg::TracksError { req, msg }),
                        }
                    }
                }
            }
        })
        .expect("spawn api thread");
}
