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

/// Is the recorder process there? Unlike `live`, this notices at once when it exits or crashes.
pub fn is_running() -> bool {
    mutex_exists(&paths::recorder_mutex())
}

fn mutex_exists(name: &str) -> bool {
    use windows::{
        Win32::{
            Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND},
            System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE},
        },
        core::HSTRING,
    };
    // SAFETY: the handle is closed right away; keeping it would keep the mutex alive.
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            // Any other error, such as access denied by an elevated recorder, means it exists.
            Err(e) => e.code() != ERROR_FILE_NOT_FOUND.to_hresult(),
        }
    }
}

/// Tells the user why the window does not open.
pub fn explain_not_running() {
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW},
        core::w,
    };
    // SAFETY: static strings and no owner window.
    unsafe {
        MessageBoxW(
            None,
            w!(
                "Clipper isn't running. Start clipper-recorder first, then open this window from its tray icon."
            ),
            w!("Clipper"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_lives_only_as_long_as_its_owner() {
        use windows::{
            Win32::{Foundation::CloseHandle, System::Threading::CreateMutexW},
            core::HSTRING,
        };
        let name = format!("Local\\ClipperTest-{}", std::process::id());
        assert!(!mutex_exists(&name));
        // SAFETY: our own handle.
        let h = unsafe { CreateMutexW(None, false, &HSTRING::from(name.as_str())) }.unwrap();
        assert!(mutex_exists(&name));
        unsafe { CloseHandle(h) }.unwrap();
        assert!(!mutex_exists(&name));
    }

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
