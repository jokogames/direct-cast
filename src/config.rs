//! Persistent settings in the per-user config directory (config.toml).

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const CLIENT_ID_ENV: &str = "DIRECT_CAST_TWITCH_CLIENT_ID";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoder {
    Nvenc,
    X264,
}

impl Encoder {
    pub fn label(self) -> &'static str {
        match self {
            Encoder::Nvenc => "NVIDIA NVENC (GPU)",
            Encoder::X264 => "x264 (CPU)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Not a secret: public clients have no secret at all.
    pub twitch_client_id: String,
    pub encoder: Encoder,
    pub video_bitrate_kbps: u32,
    /// Empty means auto-detect.
    pub ffmpeg_path: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            twitch_client_id: option_env!("DIRECT_CAST_TWITCH_CLIENT_ID")
                .unwrap_or_default()
                .to_owned(),
            encoder: Encoder::Nvenc,
            video_bitrate_kbps: 3000,
            ffmpeg_path: String::new(),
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
        if let Some(id) = env_client_id.map(str::trim).filter(|id| !id.is_empty()) {
            cfg.twitch_client_id = id.to_owned();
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
    fn invalid_file_falls_back_to_defaults() {
        assert_eq!(Config::parse(Some("not = [toml"), None), Config::default());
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
            twitch_client_id: "abc".into(),
            encoder: Encoder::X264,
            video_bitrate_kbps: 4500,
            ffmpeg_path: r"C:\ffmpeg\ffmpeg.exe".into(),
        };
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(Config::parse(Some(&text), None), c);
    }
}
