//! Настройки (позиция, поведение) в %APPDATA%\MusicPlayer\settings.json

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// Центр острова по X и его верх по Y (физические пиксели экрана)
    pub center_x: Option<f64>,
    pub top: Option<f64>,
    pub expand_on_hover: bool,
    pub peek_on_track_change: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { center_x: None, top: None, expand_on_hover: true, peek_on_track_change: true }
    }
}

/// Папка с данными программы. Старая папка (когда программа называлась
/// Dynamic Island) переносится сюда автоматически.
pub fn data_dir() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("APPDATA")?);
    let dir = base.join("MusicPlayer");
    let old = base.join("DynamicIsland");
    if !dir.exists() && old.exists() {
        let _ = std::fs::rename(&old, &dir);
    }
    Some(dir)
}

fn path() -> Option<PathBuf> {
    Some(data_dir()?.join("settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(s) = serde_json::to_string_pretty(self) {
                if let Err(e) = std::fs::write(&p, s) {
                    log_warn!("Не удалось сохранить настройки в {}: {e}", p.display());
                }
            }
        }
    }
}
