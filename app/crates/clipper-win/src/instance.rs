//! Named kernel objects that tie the recorder and the window together: the recorder's mutex
//! (exists while it runs), the event that asks it to quit, and the marker that it is quitting.

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HANDLE, WAIT_OBJECT_0},
        System::Threading::{
            CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenMutexW,
            SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
        },
    },
    core::HSTRING,
};

/// Does a mutex of this name exist? An access error counts as yes (an elevated owner).
pub fn mutex_exists(name: &str) -> bool {
    // SAFETY: the handle is closed at once; holding it would keep the mutex alive.
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(e) => e.code() != ERROR_FILE_NOT_FOUND.to_hresult(),
        }
    }
}

/// Does an event of this name exist?
pub fn event_exists(name: &str) -> bool {
    // SAFETY: the handle is closed at once.
    unsafe {
        match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(e) => e.code() != ERROR_FILE_NOT_FOUND.to_hresult(),
        }
    }
}

/// Sets the named event. False if it does not exist (yet) or cannot be opened.
pub fn signal_event(name: &str) -> bool {
    // SAFETY: the handle is closed before returning.
    unsafe {
        let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)) else {
            return false;
        };
        let ok = SetEvent(h).is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

/// A named event this process owns. The name exists as long as this value (or the process).
pub struct Event(HANDLE);

// SAFETY: a kernel event handle may be used from any thread.
unsafe impl Send for Event {}

impl Event {
    /// `manual_reset` events stay set once signalled; the others release one waiter per signal.
    pub fn create(name: &str, manual_reset: bool) -> anyhow::Result<Self> {
        // SAFETY: plain creation; the handle is owned by the returned value.
        unsafe {
            CreateEventW(None, manual_reset, false, &HSTRING::from(name))
                .map(Self)
                .map_err(|e| anyhow::anyhow!("create event {name}: {e}"))
        }
    }

    /// Blocks until signalled.
    pub fn wait(&self) -> bool {
        // SAFETY: our own handle.
        unsafe { WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0 }
    }

    pub fn set(&self) {
        // SAFETY: our own handle.
        unsafe {
            let _ = SetEvent(self.0);
        }
    }

    /// Keeps the event alive until the process ends.
    pub fn leak(self) {
        std::mem::forget(self);
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: our own handle.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::CreateMutexW;

    fn name(tag: &str) -> String {
        format!("Local\\ClipperTest-{tag}-{}", std::process::id())
    }

    #[test]
    fn mutex_lives_only_as_long_as_its_owner() {
        let n = name("mutex");
        assert!(!mutex_exists(&n));
        // SAFETY: our own handle.
        let h = unsafe { CreateMutexW(None, false, &HSTRING::from(n.as_str())) }.unwrap();
        assert!(mutex_exists(&n));
        unsafe { CloseHandle(h) }.unwrap();
        assert!(!mutex_exists(&n));
    }

    #[test]
    fn a_signal_wakes_the_owner_once() {
        let n = name("event");
        assert!(!signal_event(&n), "nothing to signal yet");
        let e = Event::create(&n, false).unwrap();
        assert!(event_exists(&n));
        assert!(signal_event(&n));
        assert!(e.wait());
        drop(e);
        assert!(!event_exists(&n));
    }
}
