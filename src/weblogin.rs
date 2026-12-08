//! "Log in with the browser": opens Chrome / Edge / Brave with a throwaway profile on the YouTube
//! Music sign-in page, waits until the user has signed in and reads the youtube.com cookies over
//! the DevTools protocol. The profile (and with it every cookie of that browser session) is
//! deleted afterwards; only the youtube.com cookies end up in K-tune's account file.

use crate::auth::{config_dir, Cookie, CookieJar};
use serde_json::{json, Value};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};


/// The sign-in link of music.youtube.com's own "Sign in" button.
const SIGN_IN: &str = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&passive=true&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F";
const GIVE_UP: Duration = Duration::from_secs(15 * 60);

static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

/// Asks a running login to stop (the browser window is closed).
pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

fn profile_dir() -> PathBuf {
    config_dir().join("login-browser")
}

/// Installed Chromium based browsers, preferred first.
fn find_browser() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let mut c = Vec::new();
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Ok(base) = std::env::var(var) {
                let b = PathBuf::from(base);
                c.push(b.join(r"Google\Chrome\Application\chrome.exe"));
                c.push(b.join(r"Microsoft\Edge\Application\msedge.exe"));
                c.push(b.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
            }
        }
        // Chrome anywhere, then Edge, then Brave.
        c.sort_by_key(|p| ["chrome.exe", "msedge.exe", "brave.exe"].iter().position(|n| p.ends_with(n)));
        c.into_iter().find(|p| p.is_file())
    }
    #[cfg(not(windows))]
    {
        let path = std::env::var_os("PATH")?;
        for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "brave-browser"] {
            for dir in std::env::split_paths(&path) {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }
}

/// Removes the throwaway profile; the browser may hold its files for a moment after exiting.
fn remove_profile(dir: &Path) {
    for _ in 0..20 {
        if !dir.exists() || std::fs::remove_dir_all(dir).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

struct Session {
    child: Child,
    dir: PathBuf,
    ws: Option<WebSocket<TcpStream>>,
    next_id: u64,
}

impl Session {
    fn call(&mut self, method: &str) -> Result<Value, String> {
        let ws = self.ws.as_mut().ok_or("not connected")?;
        self.next_id += 1;
        let id = self.next_id;
        ws.send(Message::text(json!({ "id": id, "method": method }).to_string())).map_err(|e| e.to_string())?;
        loop {
            match ws.read().map_err(|e| e.to_string())? {
                Message::Text(t) => {
                    let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
                    if v["id"].as_u64() == Some(id) {
                        if let Some(e) = v.get("error") {
                            return Err(e.to_string());
                        }
                        return Ok(v["result"].clone());
                    }
                }
                Message::Close(_) => return Err("closed".into()),
                _ => {}
            }
        }
    }

    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.exited() {
            let _ = self.call("Browser.close");
            let t = Instant::now();
            while !self.exited() && t.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        self.ws = None;
        remove_profile(&self.dir);
    }
}

/// The DevTools endpoint the browser writes into its profile once it listens.
fn wait_endpoint(s: &mut Session) -> Result<String, String> {
    let file = s.dir.join("DevToolsActivePort");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(30) {
        if let Ok(text) = std::fs::read_to_string(&file) {
            let mut l = text.lines();
            if let (Some(port), Some(path)) = (l.next(), l.next()) {
                if !port.trim().is_empty() && path.starts_with('/') {
                    return Ok(format!("ws://127.0.0.1:{}{}", port.trim(), path.trim()));
                }
            }
        }
        if s.exited() {
            return Err("ブラウザがすぐに終了しました。ほかのウィンドウを閉じてから、もう一度試してください。".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err("ブラウザと接続できませんでした。".into())
}

fn to_jar(cookies: &Value) -> CookieJar {
    let mut jar = CookieJar::default();
    for c in cookies.as_array().into_iter().flatten() {
        let domain = c["domain"].as_str().unwrap_or_default().to_string();
        let expires = c["expires"].as_f64().unwrap_or(-1.0);
        jar.cookies.push(Cookie {
            include_sub: domain.starts_with('.'),
            domain,
            path: c["path"].as_str().unwrap_or("/").to_string(),
            secure: c["secure"].as_bool().unwrap_or(false),
            // Session cookies (-1) are kept for a year like a browser that is never closed.
            expires: if expires > 0.0 { expires as i64 } else { crate::auth::now_secs() + 365 * 86400 },
            name: c["name"].as_str().unwrap_or_default().to_string(),
            value: c["value"].as_str().unwrap_or_default().to_string(),
            http_only: c["httpOnly"].as_bool().unwrap_or(false),
        });
    }
    jar.retain_youtube();
    jar
}

/// Runs the whole login; blocks until the user signed in, closed the browser or cancelled.
/// `status` receives progress messages for the login screen.
pub fn login(status: &dyn Fn(&str)) -> Result<CookieJar, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("ブラウザでのログインはすでに進行中です。".into());
    }
    CANCEL.store(false, Ordering::SeqCst);
    let r = run(status);
    RUNNING.store(false, Ordering::SeqCst);
    r
}

fn run(status: &dyn Fn(&str)) -> Result<CookieJar, String> {
    let exe = find_browser().ok_or(
        "Chrome / Edge / Brave が見つかりませんでした。下の「Cookie を貼り付け」でログインしてください。",
    )?;
    let dir = profile_dir();
    remove_profile(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    cmd.arg(format!("--user-data-dir={}", dir.display()))
        .args([
            "--remote-debugging-port=0",
            "--remote-debugging-address=127.0.0.1",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--new-window",
            SIGN_IN,
        ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let child = cmd.spawn().map_err(|e| format!("ブラウザを起動できません: {e}"))?;
    let mut s = Session { child, dir, ws: None, next_id: 0 };

    let url = wait_endpoint(&mut s)?;
    let port = url.trim_start_matches("ws://127.0.0.1:").split('/').next().unwrap_or_default().to_string();
    let tcp = TcpStream::connect(format!("127.0.0.1:{port}")).map_err(|e| format!("ブラウザと接続できませんでした: {e}"))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
    let (ws, _) = tungstenite::client(url.as_str(), tcp).map_err(|e| format!("ブラウザと接続できませんでした: {e}"))?;
    s.ws = Some(ws);
    status("開いたブラウザで Google アカウントにログインしてください。ログインが終わると自動で取り込みます。");

    let t = Instant::now();
    let mut signed_in: Option<Instant> = None;
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        if CANCEL.load(Ordering::SeqCst) {
            return Err(String::new());
        }
        if s.exited() {
            return Err("ブラウザが閉じられたため、ログインを中止しました。".into());
        }
        if t.elapsed() > GIVE_UP {
            return Err("時間切れのため、ログインを中止しました。".into());
        }
        let cookies = match s.call("Storage.getCookies") {
            Ok(r) => r["cookies"].clone(),
            Err(_) if s.exited() => return Err("ブラウザが閉じられたため、ログインを中止しました。".into()),
            Err(e) => return Err(format!("ブラウザとの通信に失敗しました: {e}")),
        };
        let jar = to_jar(&cookies);
        if jar.sapisid().is_none() {
            continue;
        }
        // Signed in to Google; give youtube.com a moment to finish its own sign-in redirect
        // (LOGIN_INFO) before taking the cookies.
        let since = *signed_in.get_or_insert_with(|| {
            status("ログインを確認しました。取り込み中…");
            Instant::now()
        });
        if jar.get("LOGIN_INFO").is_some() || since.elapsed() > Duration::from_secs(10) {
            return Ok(jar);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens the browser, talks to it and cancels: `cargo test weblogin -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn launch_and_cancel() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(8));
            cancel();
        });
        let r = login(&|m| println!("status: {m}"));
        println!("browser: {:?}", find_browser());
        assert_eq!(r.err().as_deref(), Some(""));
        assert!(!profile_dir().exists());
    }
}
