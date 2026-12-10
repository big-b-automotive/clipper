//! Starting the window starts the recorder if it is not running: the shortcut points at
//! clipper.exe, and the window only makes sense next to a recorder.

use std::{
    io,
    process::Child,
    time::{Duration, Instant},
};

/// How long a fresh recorder gets to take its mutex.
pub const START_WAIT: Duration = Duration::from_secs(8);
/// A recorder that is quitting finishes its saves first; this is a little over its own limit.
pub const QUIT_WAIT: Duration = Duration::from_secs(35);
const POLL: Duration = Duration::from_millis(50);

/// What the launcher needs to ask of the system; real in `main`, fake in tests.
pub struct Env<'a> {
    pub running: &'a dyn Fn() -> bool,
    /// The recorder has been told to quit and is saving first.
    pub quitting: &'a dyn Fn() -> bool,
    pub spawn: &'a dyn Fn() -> io::Result<Child>,
    pub sleep: &'a dyn Fn(Duration),
}

/// Makes sure a recorder is running, starting one if needed. The error is for the user.
pub fn ensure_recorder(env: &Env, start_wait: Duration, quit_wait: Duration) -> Result<(), String> {
    if (env.running)() && !(env.quitting)() {
        return Ok(());
    }
    // A recorder on its way out would take the new one's place in the user's eyes and then
    // vanish with our window: let it go first.
    let t = Instant::now();
    while (env.running)() {
        if t.elapsed() >= quit_wait {
            return Err(
                "The recorder is still finishing a clip before it quits. Try again in a moment."
                    .into(),
            );
        }
        (env.sleep)(POLL);
    }
    let mut child = (env.spawn)().map_err(|e| format!("Could not start the recorder: {e}."))?;
    let t = Instant::now();
    loop {
        if (env.running)() {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            // It may have lost a race to another launch that did start one.
            if (env.running)() {
                return Ok(());
            }
            return Err(format!(
                "The recorder stopped right after starting ({status}). Its log is in the Clipper data folder."
            ));
        }
        if t.elapsed() >= start_wait {
            return Err("The recorder did not start in time.".into());
        }
        (env.sleep)(POLL);
    }
}

/// Spawns the recorder next to this program. `--background` keeps it silent if it loses a
/// race to another recorder, instead of opening yet another window.
pub fn spawn_recorder() -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    let exe = clipper_win::autostart::sibling_recorder()
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "clipper-recorder.exe is missing from the Clipper folder",
            )
        })?;
    // DETACHED_PROCESS: it must outlive this process and never share our console. The
    // environment is inherited, so CLIPPER_HOME reaches it.
    std::process::Command::new(exe)
        .arg("--background")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0000_0008)
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A child that exits at once with `code`.
    fn exited(code: i32) -> io::Result<Child> {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/c", &format!("exit {code}")])
            .creation_flags(0x0800_0000)
            .spawn()
    }

    /// A child that stays alive for a few seconds, then ends by itself.
    fn lingering() -> io::Result<Child> {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("ping")
            .args(["-n", "4", "127.0.0.1"])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .spawn()
    }

    const SHORT: Duration = Duration::from_millis(300);

    #[test]
    fn a_running_recorder_is_left_alone() {
        let spawned = Cell::new(0);
        let env = Env {
            running: &|| true,
            quitting: &|| false,
            spawn: &|| {
                spawned.set(spawned.get() + 1);
                exited(0)
            },
            sleep: &|_| {},
        };
        assert_eq!(ensure_recorder(&env, SHORT, SHORT), Ok(()));
        assert_eq!(spawned.get(), 0);
    }

    #[test]
    fn a_missing_recorder_is_started_and_awaited() {
        let polls = Cell::new(0);
        let spawned = Cell::new(0);
        let env = Env {
            // Not running at first; appears after a few polls, as a real start would.
            running: &|| {
                polls.set(polls.get() + 1);
                spawned.get() > 0 && polls.get() > 4
            },
            quitting: &|| false,
            spawn: &|| {
                spawned.set(spawned.get() + 1);
                lingering()
            },
            sleep: &|_| std::thread::sleep(Duration::from_millis(5)),
        };
        let r = ensure_recorder(&env, Duration::from_secs(5), SHORT);
        assert_eq!(r, Ok(()));
        assert_eq!(spawned.get(), 1);
    }

    #[test]
    fn a_recorder_that_dies_at_once_is_reported() {
        let env = Env {
            running: &|| false,
            quitting: &|| false,
            spawn: &|| exited(3),
            sleep: &|_| std::thread::sleep(Duration::from_millis(10)),
        };
        let e = ensure_recorder(&env, Duration::from_secs(5), SHORT).unwrap_err();
        assert!(e.contains("stopped right after starting"), "{e}");
    }

    #[test]
    fn a_recorder_that_never_shows_up_times_out() {
        let env = Env {
            running: &|| false,
            quitting: &|| false,
            spawn: &lingering,
            sleep: &|_| std::thread::sleep(Duration::from_millis(10)),
        };
        let e = ensure_recorder(&env, SHORT, SHORT).unwrap_err();
        assert!(e.contains("did not start in time"), "{e}");
    }

    #[test]
    fn a_failed_spawn_says_why() {
        let env = Env {
            running: &|| false,
            quitting: &|| false,
            spawn: &|| Err(io::Error::new(io::ErrorKind::NotFound, "gone")),
            sleep: &|_| {},
        };
        let e = ensure_recorder(&env, SHORT, SHORT).unwrap_err();
        assert!(
            e.contains("Could not start the recorder") && e.contains("gone"),
            "{e}"
        );
    }

    #[test]
    fn a_quitting_recorder_is_waited_out_then_replaced() {
        let gone = Cell::new(false);
        let spawned = Cell::new(false);
        let ticks = Cell::new(0);
        let env = Env {
            running: &|| (!gone.get()) || spawned.get(),
            quitting: &|| !gone.get(),
            spawn: &|| {
                // The old one must be gone before a new one starts.
                assert!(gone.get());
                spawned.set(true);
                lingering()
            },
            sleep: &|_| {
                ticks.set(ticks.get() + 1);
                if ticks.get() > 3 {
                    gone.set(true);
                }
            },
        };
        let r = ensure_recorder(&env, Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(r, Ok(()));
        assert!(spawned.get());
    }

    #[test]
    fn a_recorder_that_will_not_finish_quitting_is_reported() {
        let env = Env {
            running: &|| true,
            quitting: &|| true,
            spawn: &|| unreachable!("must not start a second recorder"),
            sleep: &|_| std::thread::sleep(Duration::from_millis(10)),
        };
        let e = ensure_recorder(&env, SHORT, SHORT).unwrap_err();
        assert!(e.contains("still finishing"), "{e}");
    }
}
