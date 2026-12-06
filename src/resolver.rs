//! Resolves YouTube video ids to direct audio stream URLs with yt-dlp, ahead of time,
//! so mpv can start (and continue gaplessly) without waiting for yt-dlp.

use crate::auth::{config_dir, cookie_path};
use crate::worker::{hide_console, ytdlp_path, Poster, UiMsg};
use std::collections::VecDeque;
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Clone, Debug)]
pub struct Stream {
    pub url: String,
    pub user_agent: Option<String>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<(String, u8)>,
}

/// yt-dlp format selectors for the quality setting (0 = high, 1 = standard, 2 = low).
fn format_for(quality: u8) -> &'static str {
    match quality {
        1 => "bestaudio[abr<=130]/bestaudio/best",
        2 => "worstaudio/bestaudio/best",
        _ => "bestaudio/best",
    }
}

pub struct Resolver {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Resolver {
    pub fn new(threads: usize, post: Poster) -> Self {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        for n in 0..threads {
            let (queue, post) = (queue.clone(), post.clone());
            std::thread::Builder::new()
                .name(format!("resolver-{n}"))
                .spawn(move || loop {
                    let (video_id, quality) = {
                        let (lock, cv) = &*queue;
                        let mut q = lock.lock().unwrap();
                        loop {
                            if let Some(j) = q.jobs.pop_front() {
                                break j;
                            }
                            q = cv.wait(q).unwrap();
                        }
                    };
                    let result = resolve(&video_id, quality, n);
                    post(UiMsg::Resolved { video_id, quality, result });
                })
                .expect("spawn resolver");
        }
        Resolver { queue }
    }

    /// `urgent` jobs jump the queue (the track the user wants to hear now).
    pub fn request(&self, video_id: &str, quality: u8, urgent: bool) {
        let (lock, cv) = &*self.queue;
        let mut q = lock.lock().unwrap();
        let job = (video_id.to_string(), quality);
        q.jobs.retain(|j| *j != job);
        if urgent {
            q.jobs.push_front(job);
        } else {
            q.jobs.push_back(job);
        }
        cv.notify_one();
    }
}

fn run_ytdlp(video_id: &str, quality: u8, cookies: Option<&std::path::Path>) -> Result<Stream, String> {
    let mut cmd = Command::new(ytdlp_path());
    cmd.args(["--ignore-config", "--no-warnings", "--no-playlist", "-f", format_for(quality)]);
    cmd.args(["--print", "urls", "--print", "%(http_headers.User-Agent)s"]);
    if let Some(c) = cookies {
        cmd.arg("--cookies").arg(c);
    }
    cmd.arg(format!("https://music.youtube.com/watch?v={video_id}"));
    hide_console(&mut cmd);
    let out = cmd.output().map_err(|e| format!("yt-dlp を起動できません: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut lines = stdout.lines().map(str::trim).filter(|l| !l.is_empty());
    match lines.next() {
        Some(url) if out.status.success() && url.starts_with("http") => {
            let ua = lines.next().filter(|u| *u != "NA").map(str::to_string);
            Ok(Stream { url: url.to_string(), user_agent: ua })
        }
        _ => {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("不明なエラー");
            Err(line.trim().to_string())
        }
    }
}

fn resolve(video_id: &str, quality: u8, worker: usize) -> Result<Stream, String> {
    // yt-dlp rewrites the cookie file on exit, so every worker uses its own copy
    // to avoid concurrent writes corrupting the saved login.
    let src = cookie_path();
    if src.exists() {
        let copy = config_dir().join(format!("cookies-resolver-{worker}.txt"));
        if std::fs::copy(&src, &copy).is_ok() {
            let r = run_ytdlp(video_id, quality, Some(&copy));
            let _ = std::fs::remove_file(&copy);
            if r.is_ok() {
                return r;
            }
        }
    }
    // Fall back to an anonymous request (works for most public tracks).
    run_ytdlp(video_id, quality, None)
}
