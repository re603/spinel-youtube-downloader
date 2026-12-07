//! The few settings the app has, kept as a small JSON file in its data folder.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::tools::data_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    /// YouTube's own audio stream, untouched (Opus or AAC).
    #[default]
    Original,
    Mp3,
    Wav,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DefaultResolution {
    #[default]
    Highest,
    /// Whatever was chosen for the previous download.
    Last,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    /// Where files are saved; the Windows Downloads folder when unset.
    pub download_dir: Option<String>,
    pub default_resolution: DefaultResolution,
    pub last_resolution: Option<u32>,
    /// Allow HDR streams.
    pub hdr: bool,
    pub audio_format: AudioFormat,
    /// Editor-friendly mode produces ProRes instead of H.264.
    pub prores: bool,
    // Toggles next to the Download button; they remember their last state.
    pub editor: bool,
    pub audio_only: bool,
    pub save_thumbnail: bool,
    /// The one-time note about downloading while signed in has been shown.
    pub account_note_seen: bool,
}

fn path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("settings.json"))
}

pub fn load(app: &AppHandle) -> Settings {
    path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = path(app)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}
