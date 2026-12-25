//! Lightweight inter-process snapshot/command bridge between the ultra-low-RAM
//! tray daemon (`--tray`) and the on-demand egui dashboard (`--ui`).

use crate::config::{app_data_dir, OptimizationMode};
use crate::sensors::PowerSnapshot;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub fn live_snapshot_path() -> PathBuf {
    app_data_dir().join("live.json")
}

pub fn command_path() -> PathBuf {
    app_data_dir().join("command.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd")]
pub enum DaemonCommand {
    ReloadConfig,
    SetMode { mode: OptimizationMode },
    Quit,
}

pub fn write_live_snapshot(snap: &PowerSnapshot) {
    let dir = app_data_dir();
    let _ = fs::create_dir_all(&dir);
    let tmp = dir.join("live.json.tmp");
    if let Ok(json) = serde_json::to_string(snap) {
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, live_snapshot_path());
        }
    }
}

pub fn read_live_snapshot() -> Option<PowerSnapshot> {
    let raw = fs::read_to_string(live_snapshot_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn send_command(cmd: &DaemonCommand) {
    let dir = app_data_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string(cmd) {
        let _ = fs::write(command_path(), json);
    }
}

pub fn take_command() -> Option<DaemonCommand> {
    let path = command_path();
    if !path.exists() {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    serde_json::from_str(&raw).ok()
}
