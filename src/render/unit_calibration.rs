//! Hot-reloaded 3D muzzle origin & unit-model first-person camera calibration.
//!
//! Reads `assets_3d/unit_3d_calibration.json` from the active 3D asset root
//! configured by the local game profile.
//! All coordinates use RA2 VXL local units `(vx, vy, vz)` where:
//! - `+vx` = forward along the unit / turret / barrel
//! - `+vy` = left
//! - `+vz` = up
//! matching [`crate::render::world_3d::vxl_to_world_basis`].

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const DEFAULT_VERSION: u32 = 1;

fn default_version() -> u32 {
    DEFAULT_VERSION
}

fn default_anchor() -> String {
    "body".to_string()
}

fn default_follow_pitch() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unit3dCalibrationFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub units: HashMap<String, UnitCalibrationEntry>,
}

impl Default for Unit3dCalibrationFile {
    fn default() -> Self {
        Self {
            version: DEFAULT_VERSION,
            units: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UnitCalibrationEntry {
    #[serde(default)]
    pub muzzle: Option<UnitMuzzleCalibration>,
    #[serde(default)]
    pub fp_camera: Option<UnitFpCameraCalibration>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitMuzzleCalibration {
    #[serde(default = "default_anchor")]
    pub anchor: String,
    pub primary: [f32; 3],
    #[serde(default)]
    pub alt: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub third: Option<[f32; 3]>,
    /// Deltas from the editable base points, in VXL model coordinates.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub pose_offsets: HashMap<String, [[f32; 3]; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitFpCameraCalibration {
    #[serde(default = "default_anchor")]
    pub anchor: String,
    pub eye: [f32; 3],
    #[serde(default)]
    pub ads_eye: Option<[f32; 3]>,
    #[serde(default)]
    pub clip_head_z: Option<f32>,
    #[serde(default)]
    pub near: Option<f32>,
    #[serde(default = "default_follow_pitch")]
    pub follow_pitch: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UnitCalibrationStore {
    candidates: Vec<PathBuf>,
    path: Option<PathBuf>,
    last_mtime: Option<SystemTime>,
    last_check_secs: f64,
    entries: HashMap<String, UnitCalibrationEntry>,
}

impl UnitCalibrationStore {
    pub fn load_from_root(root: Option<&Path>) -> Self {
        let candidates = candidate_calibration_paths(root);
        let mut store = Self {
            candidates,
            path: None,
            last_mtime: None,
            last_check_secs: -10.0,
            entries: HashMap::new(),
        };
        store.reload_if_needed(0.0, true);
        store
    }

    pub fn poll_hot_reload(&mut self, now_secs: f64) {
        if now_secs - self.last_check_secs < 1.0 && now_secs >= self.last_check_secs {
            return;
        }
        self.reload_if_needed(now_secs, false);
    }

    pub fn muzzle_for(&self, key: &str) -> Option<&UnitMuzzleCalibration> {
        self.entries
            .get(&key.to_ascii_uppercase())
            .and_then(|entry| entry.muzzle.as_ref())
    }

    pub fn fp_camera_for(&self, key: &str) -> Option<&UnitFpCameraCalibration> {
        self.entries
            .get(&key.to_ascii_uppercase())
            .and_then(|entry| entry.fp_camera.as_ref())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn reload_if_needed(&mut self, now_secs: f64, initial: bool) {
        self.last_check_secs = now_secs;
        let found = self
            .path
            .as_ref()
            .filter(|p| p.is_file())
            .cloned()
            .or_else(|| self.candidates.iter().find(|p| p.is_file()).cloned());

        let Some(path) = found else {
            if self.path.is_some() {
                self.path = None;
                self.last_mtime = None;
                self.entries.clear();
            }
            return;
        };

        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if !initial && self.path.as_ref() == Some(&path) && mtime == self.last_mtime && mtime.is_some()
        {
            return;
        }

        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Unit3dCalibrationFile>(&text) {
                Ok(parsed) => {
                    let mut normalized = HashMap::with_capacity(parsed.units.len());
                    for (k, v) in parsed.units {
                        normalized.insert(k.trim().to_ascii_uppercase(), v);
                    }
                    self.entries = normalized;
                    self.path = Some(path.clone());
                    self.last_mtime = mtime;
                    log::info!(
                        "Loaded {} 3D unit calibrations from {}",
                        self.entries.len(),
                        path.display()
                    );
                }
                Err(err) => {
                    self.path = Some(path.clone());
                    self.last_mtime = mtime;
                    log::warn!(
                        "Failed to parse 3D calibration JSON {}: {err}",
                        path.display()
                    );
                }
            },
            Err(err) => {
                if initial {
                    log::debug!("Unable to read {}: {err}", path.display());
                }
            }
        }
    }
}

fn candidate_calibration_paths(custom_root: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let rel = "assets_3d/unit_3d_calibration.json";
    if let Some(root) = custom_root {
        out.push(root.join(rel));
        if let Some(sub) = rel.strip_prefix("assets_3d/") {
            out.push(root.join(sub));
        }
    }
    out.push(PathBuf::from(rel));
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        out.push(dir.join(rel));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vera20k_unit_cal_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets_3d")).expect("create temp assets_3d dir");
        dir
    }

    #[test]
    fn missing_file_is_tolerated_and_returns_empty() {
        let dir = temp_test_dir("missing");
        let store = UnitCalibrationStore::load_from_root(Some(&dir));
        assert!(store.is_empty());
        assert!(store.muzzle_for("E1").is_none());
        assert!(store.fp_camera_for("E1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_defaults_case_insensitively_and_hot_reloads() {
        let dir = temp_test_dir("parse_reload");
        let file = dir.join("assets_3d/unit_3d_calibration.json");
        let json_v1 = r#"{
            "units": {
                "mtnk": {
                    "muzzle": { "primary": [12.5, 0.0, 5.2] },
                    "fp_camera": { "anchor": "turret", "eye": [-1.0, 0.0, 10.5] }
                }
            }
        }"#;
        std::fs::write(&file, json_v1).expect("write v1 json");

        let mut store = UnitCalibrationStore::load_from_root(Some(&dir));
        assert_eq!(store.len(), 1);
        let muz = store.muzzle_for("MTNK").expect("mtnk muzzle");
        assert_eq!(muz.anchor, "body");
        assert_eq!(muz.primary, [12.5, 0.0, 5.2]);
        assert!(muz.alt.is_none());
        let fp = store.fp_camera_for("Mtnk").expect("mtnk fp camera");
        assert_eq!(fp.anchor, "turret");
        assert!(fp.follow_pitch);

        // Throttled poll within < 1s keeps existing entries, then > 1s picks up edits.
        let json_v2 = r#"{
            "version": 1,
            "units": {
                "MTNK": {
                    "muzzle": { "anchor": "barrel", "primary": [15.0, -0.5, 6.0], "alt": [15.0, 0.5, 6.0] },
                    "fp_camera": { "anchor": "turret", "eye": [0.0, 0.0, 11.0], "follow_pitch": false, "clip_head_z": 18.5 }
                }
            }
        }"#;
        // Ensure filesystem timestamp advances across filesystems with coarse mtime.
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&file, json_v2).expect("write v2 json");

        store.poll_hot_reload(0.2);
        assert_eq!(store.muzzle_for("MTNK").unwrap().primary, [12.5, 0.0, 5.2]);

        // Force mtime check past throttle (and clear last_mtime if coarse FS mtime matched).
        store.last_mtime = None;
        store.poll_hot_reload(1.5);
        let muz2 = store.muzzle_for("MTNK").expect("mtnk v2 muzzle");
        assert_eq!(muz2.anchor, "barrel");
        assert_eq!(muz2.alt, Some([15.0, 0.5, 6.0]));
        let fp2 = store.fp_camera_for("MTNK").expect("mtnk v2 fp");
        assert!(!fp2.follow_pitch);
        assert_eq!(fp2.clip_head_z, Some(18.5));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
