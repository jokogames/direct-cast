//! Output: composes the pictures at a fixed rate, mixes the sound, and streams both.
//! The work itself is in `direct`; here is what the rest of the app sees of it.

#[cfg(windows)]
mod direct;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::Result;

use crate::audio::Audio;
use crate::media::Media;
use crate::scene::{Canvas, Renderer, SceneCollection};
use crate::sync::lock;

const LOG_CAPACITY: usize = 200;
const MASKED_URL: &str = "rtmp://…/[clé masquée]";

pub struct StreamSettings {
    /// The encoder of Windows to use, by its name; empty for the best one that works.
    pub encoder: String,
    pub bitrate_kbps: u32,
    pub canvas: Canvas,
    pub fps: u32,
    /// Contains the stream key: never display it.
    pub url: String,
    /// Record there rather than stream.
    pub file: Option<PathBuf>,
    pub audio_kbps: u32,
    /// Record microphones and what the computer plays on tracks of their own too.
    pub tracks: bool,
}

#[derive(Default)]
pub struct StreamStats {
    pub frames: AtomicU64,
    /// What compresses the pictures, once known.
    pub encoder: Mutex<String>,
    /// Pictures left out because the computer could not keep up.
    pub skipped: AtomicU64,
    pub stopped: AtomicBool,
    pub log: Mutex<VecDeque<String>>,
    pub error: Mutex<Option<String>>,
    /// The last picture sent, for the preview: (frame number, RGBA).
    pub last_frame: Mutex<Option<(u64, Arc<Vec<u8>>)>>,
}

impl StreamStats {
    fn push_log(&self, line: String) {
        let mut log = lock(&self.log);
        if log.len() >= LOG_CAPACITY {
            log.pop_front();
        }
        log.push_back(line);
    }
}

fn mask_secret(line: &str, secret_url: &str) -> String {
    if secret_url.is_empty() {
        line.to_owned()
    } else {
        line.replace(secret_url, MASKED_URL)
    }
}

pub struct Stream {
    pub stats: Arc<StreamStats>,
    pub started: Instant,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn start(
        settings: StreamSettings,
        scenes: Arc<RwLock<SceneCollection>>,
        media: Arc<Media>,
        audio: Arc<Audio>,
    ) -> Result<Self> {
        Self::launch(settings, Renderer::new()?, scenes, media, audio)
    }

    #[cfg(windows)]
    fn launch(
        settings: StreamSettings,
        renderer: Renderer,
        scenes: Arc<RwLock<SceneCollection>>,
        media: Arc<Media>,
        audio: Arc<Audio>,
    ) -> Result<Self> {
        let stats = Arc::new(StreamStats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stats, stop) = (stats.clone(), stop.clone());
            std::thread::Builder::new()
                .name("stream".into())
                .spawn(move || {
                    let show = direct::Show {
                        renderer: &renderer,
                        scenes: &scenes,
                        media: &media,
                        audio: &audio,
                        stats: &stats,
                        stop: &stop,
                    };
                    let result = direct::run(&settings, &show);
                    if let Err(e) = result
                        && !stop.load(Ordering::Relaxed)
                    {
                        let e = mask_secret(&format!("{e:#}"), &settings.url);
                        stats.push_log(e.clone());
                        *lock(&stats.error) = Some(e);
                    }
                    stats.stopped.store(true, Ordering::Relaxed);
                })?
        };
        Ok(Self {
            stats,
            started: Instant::now(),
            stop,
            worker: Some(worker),
        })
    }

    #[cfg(not(windows))]
    fn launch(
        _: StreamSettings,
        _: Renderer,
        _: Arc<RwLock<SceneCollection>>,
        _: Arc<Media>,
        _: Arc<Audio>,
    ) -> Result<Self> {
        anyhow::bail!("seulement sous Windows")
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
            // Tests leave no trace on the computer they run on.
            if !cfg!(test)
                && let Ok(dir) = crate::config::data_dir()
            {
                // Only helps to understand a problem: without it, everything still works.
                let _ = std::fs::write(dir.join("last-stream.log"), self.report());
            }
        }
    }

    /// How it went, without the stream key: the lines were masked as they came.
    fn report(&self) -> String {
        let count = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let error = lock(&self.stats.error).clone();
        let mut lines = vec![
            format!("Direct Cast {}", env!("CARGO_PKG_VERSION")),
            format!("length: {} s", self.started.elapsed().as_secs()),
            format!("encoder: {}", lock(&self.stats.encoder)),
            format!("pictures: {}", count(&self.stats.frames)),
            format!("left out: {}", count(&self.stats.skipped)),
            format!("error: {}", error.as_deref().unwrap_or("none")),
            String::new(),
        ];
        lines.extend(lock(&self.stats.log).iter().cloned());
        lines.join("\n")
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_url_is_masked_in_logs() {
        let url = "rtmp://live.twitch.tv/app/live_secret";
        let masked = mask_secret(&format!("error writing to {url}"), url);
        assert!(!masked.contains("live_secret"));
        assert!(masked.contains(MASKED_URL));
        assert_eq!(mask_secret("plain", ""), "plain");
    }

    #[test]
    fn log_keeps_only_latest_lines() {
        let s = StreamStats::default();
        for i in 0..LOG_CAPACITY + 5 {
            s.push_log(i.to_string());
        }
        let log = lock(&s.log);
        assert_eq!(log.len(), LOG_CAPACITY);
        assert_eq!(log.front().map(String::as_str), Some("5"));
    }
}
