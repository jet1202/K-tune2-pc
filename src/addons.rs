//! Stream add-ons: programs the user installs to turn a song into a playable audio URL.
//!
//! An add-on is a JSON manifest in `<config>/addons/` (for example `myaddon.json`):
//!
//! ```json
//! { "name": "My add-on", "command": "myaddon.exe", "args": ["--resolve"] }
//! ```
//!
//! `command` may be relative to the addons folder. For every song K-tune starts the command,
//! writes one JSON request to its stdin and reads one JSON answer from its stdout:
//!
//! ```text
//! request : {"videoId": "...", "title": "...", "artist": "...", "album": "...",
//!            "duration": 296.0, "quality": "high" | "standard" | "low"}
//! answer  : {"url": "https://...", "userAgent": "optional"}   or   {"error": "message"}
//! ```
//!
//! Anything mpv can open works as `url` (http(s), local files, ...). The add-on gets 30 s.

use crate::auth::config_dir;
use crate::worker::hide_console;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct Addon {
    /// "addon:<file name without .json>"
    pub id: String,
    pub name: String,
    command: PathBuf,
    args: Vec<String>,
}

pub fn addons_dir() -> PathBuf {
    config_dir().join("addons")
}

/// Installed add-ons, sorted by file name. Broken manifests are skipped.
pub fn list() -> Vec<Addon> {
    let dir = addons_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut out: Vec<Addon> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .filter_map(|p| {
            let stem = p.file_stem()?.to_string_lossy().to_string();
            let text = std::fs::read_to_string(&p).ok()?;
            // Editors on Windows may save UTF-8 with a BOM.
            let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
            let cmd = v["command"].as_str().filter(|c| !c.trim().is_empty())?;
            let mut command = PathBuf::from(cmd);
            if command.is_relative() && dir.join(&command).exists() {
                command = dir.join(command);
            }
            Some(Addon {
                id: format!("addon:{stem}"),
                name: v["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&stem).to_string(),
                command,
                args: v["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Song details sent to the add-on.
pub struct Request<'a> {
    pub video_id: &'a str,
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub duration: f64,
    pub quality: u8,
}

/// Runs the add-on; returns (url, user agent).
pub fn resolve(addon: &Addon, req: &Request) -> Result<(String, Option<String>), String> {
    let body = json!({
        "videoId": req.video_id,
        "title": req.title,
        "artist": req.artist,
        "album": req.album,
        "duration": req.duration,
        "quality": match req.quality { 1 => "standard", 2 => "low", _ => "high" },
    });
    let mut cmd = Command::new(&addon.command);
    cmd.args(&addon.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(dir) = addon.command.parent().filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    hide_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| tr!("起動できません: {e}", "Cannot start: {e}", "تعذّر التشغيل: {e}", "Ne eblas lanĉi: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.to_string().as_bytes());
        let _ = stdin.write_all(b"\n");
    }
    // Read stdout on another thread so a chatty add-on can't block on a full pipe.
    let mut stdout = child.stdout.take().ok_or(tr!("stdout がありません", "No stdout", "لا يوجد stdout", "Mankas stdout"))?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.by_ref().take(1 << 20).read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr!("時間切れ（30 秒）", "Timed out (30 s)", "انتهت المهلة (30 ثانية)", "Tempo elĉerpiĝis (30 s)").into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = reader.join().unwrap_or_default();
    let line = out.lines().rev().find(|l| l.trim_start().starts_with('{')).ok_or(tr!("応答がありません", "No response", "لا توجد استجابة", "Neniu respondo"))?;
    let v: Value = serde_json::from_str(line).map_err(|e| tr!("応答を解析できません: {e}", "Could not parse the response: {e}", "تعذّر تحليل الاستجابة: {e}", "Ne eblas analizi la respondon: {e}"))?;
    if let Some(e) = v["error"].as_str() {
        return Err(e.to_string());
    }
    let url = v["url"].as_str().filter(|u| !u.is_empty()).ok_or(tr!("URL が返されませんでした", "No URL was returned", "لم يُرجَع أي رابط", "Neniu URL estis redonita"))?;
    Ok((url.to_string(), v["userAgent"].as_str().map(String::from)))
}
