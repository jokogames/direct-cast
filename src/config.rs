//! Persistent settings in the per-user config directory (config.toml).

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::hotkeys::Shortcuts;
use crate::scene::SceneCollection;
use crate::theme::Accent;

const CLIENT_ID_ENV: &str = "DIRECT_CAST_TWITCH_CLIENT_ID";

/// Client ID of the Joko Games "Direct Cast" Twitch application (public client, no secret).
const JOKOGAMES_CLIENT_ID: &str = "nioc7337sgm3azlx5xsvmmiz818ani";

/// Built-in Client ID: the one given at compile time, else the Joko Games one.
fn builtin_client_id() -> &'static str {
    match option_env!("DIRECT_CAST_TWITCH_CLIENT_ID") {
        Some(id) if !id.trim().is_empty() => id.trim(),
        _ => JOKOGAMES_CLIENT_ID,
    }
}

/// The frame rates offered.
pub const FPS_CHOICES: [u32; 2] = [30, 60];

/// The bitrates of sound that Windows encodes, in kb/s: Twitch takes no more than 160.
pub const AUDIO_CHOICES: [u32; 3] = [96, 128, 160];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoder {
    Nvenc,
    X264,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Not a secret: public clients have no secret at all.
    pub twitch_client_id: String,
    /// Stream through ffmpeg, as before Direct Cast did it all by itself.
    pub use_ffmpeg: bool,
    /// The encoder of Windows to use without ffmpeg, by its name; empty for the best one.
    pub windows_encoder: String,
    /// What ffmpeg encodes with.
    pub encoder: Encoder,
    pub video_bitrate_kbps: u32,
    /// The bitrate of recordings: the disk takes much more than the network.
    pub record_kbps: u32,
    /// The bitrate of the sound, in kb/s.
    pub audio_kbps: u32,
    /// Recordings also hold microphones and what the computer plays, each on its own track.
    pub separate_tracks: bool,
    /// Frames per second of the stream (30 or 60).
    pub fps: u32,
    /// Show the infos of the stream before it starts.
    pub check_infos: bool,
    /// Empty means auto-detect.
    pub ffmpeg_path: String,
    /// The color of the interface.
    pub accent: Accent,
    /// Keys that act whatever program is in front.
    pub shortcuts: Shortcuts,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            twitch_client_id: builtin_client_id().to_owned(),
            use_ffmpeg: false,
            windows_encoder: String::new(),
            encoder: Encoder::Nvenc,
            video_bitrate_kbps: 3000,
            record_kbps: 12_000,
            audio_kbps: 160,
            separate_tracks: false,
            fps: 30,
            check_infos: true,
            ffmpeg_path: String::new(),
            accent: Accent::default(),
            shortcuts: Shortcuts::default(),
        }
    }
}

pub fn data_dir() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("com", "Joko Games", "DirectCast")
        .context("impossible de déterminer le dossier de données")?;
    let dir = dirs.config_dir().to_path_buf();
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn config_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("config.toml"))
}

impl Config {
    /// Missing or invalid file falls back to defaults; the env var overrides the client ID.
    pub fn parse(toml_text: Option<&str>, env_client_id: Option<&str>) -> Self {
        let mut cfg: Config = toml_text
            .and_then(|s| toml::from_str(s).ok())
            .unwrap_or_default();
        if !FPS_CHOICES.contains(&cfg.fps) {
            cfg.fps = 30;
        }
        if !AUDIO_CHOICES.contains(&cfg.audio_kbps) {
            cfg.audio_kbps = 160;
        }
        if let Some(id) = env_client_id.map(str::trim).filter(|id| !id.is_empty()) {
            cfg.twitch_client_id = id.to_owned();
        }
        if cfg.twitch_client_id.trim().is_empty() {
            cfg.twitch_client_id = builtin_client_id().to_owned();
        }
        cfg
    }

    pub fn load() -> Self {
        let text = config_path()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let env = std::env::var(CLIENT_ID_ENV).ok();
        Self::parse(text.as_deref(), env.as_deref())
    }

    pub fn save(&self) -> Result<()> {
        let path = config_path()?;
        std::fs::write(&path, toml::to_string_pretty(self)?)
            .with_context(|| format!("écriture de {}", path.display()))
    }
}

/// Where recordings go, in the Videos of the person.
pub fn recordings_dir() -> Result<PathBuf> {
    let dirs = directories::UserDirs::new().context("dossier personnel introuvable")?;
    let videos = dirs.video_dir().unwrap_or(dirs.home_dir());
    let dir = videos.join("Direct Cast");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn scenes_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("scenes.json"))
}

/// The saved scenes, or the test scene when there are none (or the file cannot be read).
pub fn load_scenes() -> SceneCollection {
    parse_scenes(
        scenes_path()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .as_deref(),
    )
}

pub fn parse_scenes(text: Option<&str>) -> SceneCollection {
    text.and_then(|t| serde_json::from_str::<SceneCollection>(t).ok())
        .map(SceneCollection::sanitize)
        .unwrap_or_else(SceneCollection::with_test_scene)
}

pub fn save_scenes(scenes: &SceneCollection) -> Result<()> {
    let path = scenes_path()?;
    // Written aside then renamed, so a crash never leaves half a file.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(scenes)?)
        .with_context(|| format!("écriture de {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("écriture de {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let c = Config::parse(None, None);
        assert_eq!(c.encoder, Encoder::Nvenc);
        assert_eq!(c.video_bitrate_kbps, 3000);
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c = Config::parse(Some("encoder = \"X264\""), None);
        assert_eq!(c.encoder, Encoder::X264);
        assert_eq!(c.video_bitrate_kbps, 3000);
    }

    #[test]
    fn unknown_fps_falls_back_to_30() {
        assert_eq!(Config::parse(Some("fps = 25"), None).fps, 30);
        assert_eq!(Config::parse(Some("fps = 60"), None).fps, 60);
    }

    #[test]
    fn scenes_fall_back_to_the_test_scene() {
        let test = SceneCollection::with_test_scene();
        assert_eq!(parse_scenes(None).scenes, test.scenes);
        assert_eq!(parse_scenes(Some("{not json")).scenes, test.scenes);
    }

    #[test]
    fn invalid_file_falls_back_to_defaults() {
        assert_eq!(Config::parse(Some("not = [toml"), None), Config::default());
    }

    #[test]
    fn blank_saved_client_id_falls_back_to_builtin() {
        let cfg = Config::parse(Some("twitch_client_id = \"\""), None);
        assert_eq!(cfg.twitch_client_id, builtin_client_id());
        assert!(!cfg.twitch_client_id.is_empty());
        assert_eq!(
            Config::parse(None, None).twitch_client_id,
            builtin_client_id()
        );
    }

    #[test]
    fn env_overrides_client_id_unless_blank() {
        let file = Some("twitch_client_id = \"from_file\"");
        assert_eq!(
            Config::parse(file, Some(" env_id ")).twitch_client_id,
            "env_id"
        );
        assert_eq!(
            Config::parse(file, Some("  ")).twitch_client_id,
            "from_file"
        );
    }

    #[test]
    fn roundtrips_through_toml() {
        let c = Config {
            accent: Accent::Green,
            twitch_client_id: "abc".into(),
            use_ffmpeg: true,
            encoder: Encoder::X264,
            video_bitrate_kbps: 4500,
            record_kbps: 20_000,
            audio_kbps: 96,
            separate_tracks: true,
            windows_encoder: "NVIDIA H.264 Encoder MFT".into(),
            fps: 60,
            check_infos: false,
            ffmpeg_path: r"C:\ffmpeg\ffmpeg.exe".into(),
            shortcuts: Shortcuts {
                record: "Ctrl+Shift+F9".parse().ok(),
                ..Default::default()
            },
        };
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(Config::parse(Some(&text), None), c);
    }
}
