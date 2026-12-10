//! Recorder status as the window shows it, and launching the recorder when it is not running.

use clipper_core::{paths, status::Status};
use serde::Serialize;
use std::path::PathBuf;

/// Documented in `Status`: stale after 6 s means not running.
const STALE_S: u64 = 6;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct StatusDto {
    pub running: bool,
    pub recording: Option<String>,
    pub recording_id: Option<String>,
    pub paused: bool,
    pub problem: Option<String>,
    pub phrases_active: bool,
    pub background: Option<String>,
    pub background_id: Option<String>,
}

pub fn dto(status: Option<Status>, now_unix: u64) -> StatusDto {
    match status {
        // A clock moved backwards still counts as fresh; only a long silence means dead.
        Some(s) if now_unix.saturating_sub(s.updated_unix) <= STALE_S => StatusDto {
            running: true,
            recording: s.recording,
            recording_id: s.recording_id,
            paused: s.paused,
            problem: s.problem,
            phrases_active: s.phrases_active,
            background: s.background,
            background_id: s.background_id,
        },
        _ => StatusDto {
            running: false,
            recording: None,
            recording_id: None,
            paused: false,
            problem: None,
            phrases_active: false,
            background: None,
            background_id: None,
        },
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The raw status, if the recorder is alive.
pub fn live() -> Option<Status> {
    paths::read_json(&paths::status_file())
        .filter(|s: &Status| now_unix().saturating_sub(s.updated_unix) <= STALE_S)
}

pub fn current() -> StatusDto {
    dto(paths::read_json(&paths::status_file()), now_unix())
}

/// The recorder ships next to the window, so never search PATH for it.
pub fn recorder_exe() -> Option<PathBuf> {
    let p = std::env::current_exe()
        .ok()?
        .parent()?
        .join("clipper-recorder.exe");
    p.is_file().then_some(p)
}

pub fn launch() -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    // DETACHED_PROCESS | CREATE_NO_WINDOW: the recorder must outlive this window.
    const FLAGS: u32 = 0x0000_0008 | 0x0800_0000;
    let exe = recorder_exe()
        .ok_or_else(|| anyhow::anyhow!("clipper-recorder.exe was not found next to the app"))?;
    std::process::Command::new(exe)
        .creation_flags(FLAGS)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_stale_and_missing() {
        let s = Status {
            updated_unix: 100,
            recording: Some("Halo".into()),
            recording_id: Some("Halo".into()),
            ..Status::default()
        };
        assert!(dto(Some(s.clone()), 105).running);
        assert_eq!(dto(Some(s.clone()), 105).recording.as_deref(), Some("Halo"));
        assert_eq!(
            dto(Some(s.clone()), 105).recording_id.as_deref(),
            Some("Halo")
        );
        assert!(!dto(Some(s.clone()), 107).running);
        assert!(dto(Some(s), 90).running);
        assert!(!dto(None, 1).running);
    }
}
