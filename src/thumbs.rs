//! Small thread pool that downloads and downsizes thumbnails.

use crate::worker::{Poster, UiMsg};
use image::imageops::FilterType;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub enum ThumbTarget {
    Playlist { gen: u64, index: usize },
    Track { gen: u64, index: usize },
    Art { token: u64 },
}

struct Job {
    url: String,
    size: u32,
    target: ThumbTarget,
}

pub struct Pool {
    tx: Sender<Job>,
    tracks_gen: Arc<AtomicU64>,
    visible: Arc<Mutex<(usize, usize)>>,
}

impl Pool {
    pub fn new(threads: usize, post: Poster) -> Self {
        let (tx, rx) = channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let tracks_gen = Arc::new(AtomicU64::new(0));
        let visible = Arc::new(Mutex::new((0usize, 0usize)));
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build();
        for i in 0..threads {
            let (rx, post, agent) = (rx.clone(), post.clone(), agent.clone());
            let (tracks_gen, visible) = (tracks_gen.clone(), visible.clone());
            std::thread::Builder::new()
                .name(format!("thumb-{i}"))
                .spawn(move || loop {
                    let job = match rx.lock().unwrap().recv() {
                        Ok(j) => j,
                        Err(_) => break,
                    };
                    // Skip track thumbnails that scrolled far away or belong to an old list.
                    if let ThumbTarget::Track { gen, index } = job.target {
                        let (first, last) = *visible.lock().unwrap();
                        if gen != tracks_gen.load(Ordering::Relaxed) || index + 20 < first || index > last + 20 {
                            post(UiMsg::ThumbSkipped(job.target));
                            continue;
                        }
                    }
                    match fetch(&agent, &job.url, job.size) {
                        Ok(buf) => post(UiMsg::Thumb { target: job.target, buf }),
                        Err(_) => post(UiMsg::ThumbSkipped(job.target)),
                    }
                })
                .expect("spawn thumb thread");
        }
        Pool { tx, tracks_gen, visible }
    }

    pub fn request(&self, url: String, size: u32, target: ThumbTarget) {
        let _ = self.tx.send(Job { url, size, target });
    }

    pub fn set_tracks_gen(&self, gen: u64) {
        self.tracks_gen.store(gen, Ordering::Relaxed);
    }

    pub fn set_visible(&self, first: usize, last: usize) {
        *self.visible.lock().unwrap() = (first, last);
    }
}

fn fetch(agent: &ureq::Agent, url: &str, size: u32) -> Result<SharedPixelBuffer<Rgba8Pixel>, String> {
    let resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    resp.into_reader().take(4 << 20).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let mut img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    // Video thumbnails (4:3 with letterbox) -> keep the 16:9 area first.
    if url.contains("i.ytimg.com") && img.width() * 3 == img.height() * 4 {
        let h = img.width() * 9 / 16;
        img = img.crop_imm(0, (img.height() - h) / 2, img.width(), h);
    }
    let (w, h) = (img.width(), img.height());
    let s = w.min(h);
    let mut img = img.crop_imm((w - s) / 2, (h - s) / 2, s, s);
    if s > size {
        img = img.resize_exact(size, size, FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}
