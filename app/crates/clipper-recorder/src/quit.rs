//! `clipper-recorder --quit`, and the recorder's side of it.
//!
//! The recorder owns an auto-reset event named after its mutex. `--quit` sets it and waits for
//! the mutex to go away. The recorder turns the signal into the same `Event::Quit` as the tray
//! menu's Quit, so a clip being saved is finished first, exactly as with the menu.

use crate::shared::Event;
use clipper_core::paths;
use clipper_win::instance;
use std::{
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

/// Long enough for the last clip to be written, short enough that an installer never hangs.
const QUIT_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

/// Asks the recorder of this data folder to quit and waits until it is gone. Never starts one.
/// Returns the process exit code: 0 if none is left, 1 if one still runs after the wait.
pub fn quit_running() -> i32 {
    quit_with(
        &paths::recorder_mutex(),
        &paths::recorder_quit_event(),
        QUIT_WAIT,
    )
}

fn quit_with(mutex: &str, event: &str, wait: Duration) -> i32 {
    let start = Instant::now();
    let mut signalled = false;
    loop {
        if !instance::mutex_exists(mutex) {
            return 0;
        }
        // A recorder creates its event right after its mutex, so the first tries may miss it.
        // One signal is enough: the event stays set until the recorder takes it.
        if !signalled {
            signalled = instance::signal_event(event);
        }
        if start.elapsed() >= wait {
            return 1;
        }
        std::thread::sleep(POLL);
    }
}

/// Created before anything else of ours is visible, so `--quit` never finds a recorder
/// without its event for longer than a moment. `None` if the system refuses; the recorder
/// then just cannot be quit this way.
pub fn create_event() -> Option<instance::Event> {
    match instance::Event::create(&paths::recorder_quit_event(), false) {
        Ok(e) => Some(e),
        Err(e) => {
            tracing::warn!("{e:#}");
            None
        }
    }
}

/// Turns a signal on `event` into a quit request, once.
pub fn watch(event: instance::Event, tx: Sender<Event>) {
    let _ = std::thread::Builder::new()
        .name("clipper-quit".into())
        .spawn(move || {
            if event.wait() {
                tracing::info!("asked to quit");
                let _ = tx.send(Event::Quit);
            }
            // Kept so the name stays taken: a later `--quit` must still find it.
            event.leak();
        });
}

/// Called when the recorder starts to quit. Kept for the life of the process.
pub fn mark_quitting() {
    if let Ok(e) = instance::Event::create(&paths::recorder_quitting_event(), true) {
        e.set();
        e.leak();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{
        Win32::{Foundation::CloseHandle, System::Threading::CreateMutexW},
        core::HSTRING,
    };

    fn names(tag: &str) -> (String, String) {
        let m = format!("Local\\ClipperTest-{tag}-{}", std::process::id());
        let e = format!("{m}-quit");
        (m, e)
    }

    #[test]
    fn nothing_running_means_nothing_to_wait_for() {
        let (m, e) = names("none");
        let t = Instant::now();
        assert_eq!(quit_with(&m, &e, Duration::from_secs(5)), 0);
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn the_signal_reaches_the_owner_and_its_exit_ends_the_wait() {
        let (m, e) = names("owner");
        let (tx, rx) = std::sync::mpsc::channel();
        let (m2, e2) = (m.clone(), e.clone());
        // A stand-in recorder: mutex, event, quits when told.
        let owner = std::thread::spawn(move || {
            // SAFETY: our own handle, closed below.
            let h = unsafe { CreateMutexW(None, false, &HSTRING::from(m2.as_str())) }.unwrap();
            let ev = instance::Event::create(&e2, false).unwrap();
            tx.send(()).unwrap();
            assert!(ev.wait());
            std::thread::sleep(Duration::from_millis(300));
            unsafe { CloseHandle(h) }.unwrap();
        });
        rx.recv().unwrap();
        let t = Instant::now();
        assert_eq!(quit_with(&m, &e, Duration::from_secs(10)), 0);
        assert!(
            t.elapsed() >= Duration::from_millis(250),
            "waited for the exit"
        );
        owner.join().unwrap();
    }

    #[test]
    fn a_recorder_that_ignores_the_signal_gives_exit_code_1() {
        let (m, e) = names("stuck");
        // SAFETY: our own handle, closed below.
        let h = unsafe { CreateMutexW(None, false, &HSTRING::from(m.as_str())) }.unwrap();
        let _ev = instance::Event::create(&e, false).unwrap();
        assert_eq!(quit_with(&m, &e, Duration::from_millis(400)), 1);
        unsafe { CloseHandle(h) }.unwrap();
    }

    #[test]
    fn the_watcher_sends_the_same_quit_as_the_menu() {
        let (_, e) = names("watch");
        let (tx, rx) = std::sync::mpsc::channel();
        watch(instance::Event::create(&e, false).unwrap(), tx);
        assert!(instance::signal_event(&e));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Event::Quit)
        ));
    }
}
