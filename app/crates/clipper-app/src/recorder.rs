//! Recorder status as the window shows it, and whether the recorder is running at all.

use clipper_core::{paths, status::Status};
use serde::Serialize;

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
    pub mic_missing: bool,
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
            mic_missing: s.mic_missing,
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
            mic_missing: false,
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

/// Is the recorder process there? Unlike `live`, this notices at once when it exits or crashes.
pub fn is_running() -> bool {
    clipper_win::instance::mutex_exists(&paths::recorder_mutex())
}

/// The recorder has been told to quit and is finishing its saves.
pub fn is_quitting() -> bool {
    clipper_win::instance::event_exists(&paths::recorder_quitting_event())
}

/// Tells the user why the window does not open.
pub fn show_error(reason: &str) {
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::{HSTRING, w},
    };
    // SAFETY: plain strings and no owner window.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(format!("Clipper could not start.\n\n{reason}")),
            w!("Clipper"),
            MB_OK | MB_ICONERROR,
        );
    }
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
