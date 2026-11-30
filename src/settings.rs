//! Impostazioni persistenti e posizioni di ripresa.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub volume: f64,
    pub hwdec: String,
    pub invert_drag: bool,
    pub inertia: bool,
    pub default_fov: f32,
    pub resume: HashMap<String, f64>,
    pub recent: Vec<String>,
    pub spatial_audio: bool,
    pub head_tracked_audio: bool,
    pub cache_mib: u32,
    pub video_sync_display: bool,
    pub ytdl: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            volume: 80.0,
            hwdec: default_hwdec().into(),
            invert_drag: false,
            inertia: true,
            default_fov: 90.0,
            resume: HashMap::new(),
            recent: vec![],
            spatial_audio: true,
            head_tracked_audio: true,
            cache_mib: 768,
            video_sync_display: false,
            ytdl: true,
        }
    }
}

pub fn default_hwdec() -> &'static str {
    if cfg!(target_os = "macos") {
        "videotoolbox,videotoolbox-copy"
    } else if cfg!(target_os = "windows") {
        "nvdec,d3d11va,d3d11va-copy,dxva2-copy"
    } else {
        "auto-safe"
    }
}

fn path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("pano360").join("settings.json"))
}

impl Settings {
    pub fn load() -> Settings {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            if let Ok(s) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(p, s);
            }
        }
    }

    pub fn push_recent(&mut self, p: &str) {
        self.recent.retain(|x| x != p);
        self.recent.insert(0, p.to_string());
        self.recent.truncate(12);
    }
}
