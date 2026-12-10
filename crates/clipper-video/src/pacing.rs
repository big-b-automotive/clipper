//! Pure pacing decision. The saver treats the raw stream as gapless 60 fps, so ticks are
//! never skipped: when late we emit duplicates (bounded per round) until caught up.

pub const MAX_BURST: u64 = 4;
/// Further behind than this means sleep or a device hang; the caller must restart capture.
pub const MAX_LAG_NS: u64 = 5_000_000_000;

#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Sleep until this many ns after the epoch.
    Sleep {
        until_ns: u64,
    },
    /// Emit this many consecutive ticks starting at `next`.
    Emit(u64),
    Fail,
}

pub fn deadline_ns(n: u64) -> u64 {
    n * 1_000_000_000 / 60
}

/// `elapsed_ns` since the epoch, `next` = index of the next tick to emit.
pub fn plan(elapsed_ns: u64, next: u64) -> Plan {
    let deadline = deadline_ns(next);
    if elapsed_ns < deadline {
        return Plan::Sleep { until_ns: deadline };
    }
    if elapsed_ns - deadline > MAX_LAG_NS {
        return Plan::Fail;
    }
    let due = (elapsed_ns * 60 / 1_000_000_000 + 1).saturating_sub(next);
    Plan::Emit(due.clamp(1, MAX_BURST))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeps_until_the_absolute_deadline() {
        assert_eq!(
            plan(0, 1),
            Plan::Sleep {
                until_ns: 16_666_666
            }
        );
        assert_eq!(plan(10, 0), Plan::Emit(1));
    }

    #[test]
    fn stall_of_two_seconds_emits_every_tick_once_and_catches_up() {
        let (mut next, mut now) = (0u64, 0u64);
        let mut seen = Vec::new();
        // Normal for 1 s, then the process freezes for 2 s, then runs again.
        let mut stalled = false;
        while seen.len() < 300 {
            match plan(now, next) {
                Plan::Sleep { until_ns } => now = until_ns,
                Plan::Emit(c) => {
                    assert!(c <= MAX_BURST);
                    for _ in 0..c {
                        seen.push(next);
                        next += 1;
                    }
                    now += 1_000_000; // each round costs 1 ms
                }
                Plan::Fail => panic!("must not fail on a 2 s stall"),
            }
            if !stalled && next == 60 {
                stalled = true;
                now += 2_000_000_000;
            }
        }
        assert!(seen.iter().enumerate().all(|(i, &n)| n == i as u64));
        // Caught up: the next deadline is in the future again.
        assert!(matches!(
            plan(now, next),
            Plan::Sleep { .. } | Plan::Emit(1)
        ));
        assert!(now.saturating_sub(deadline_ns(next)) < 50_000_000);
    }

    #[test]
    fn burst_is_bounded() {
        assert_eq!(plan(1_000_000_000, 0), Plan::Emit(MAX_BURST));
    }

    #[test]
    fn more_than_five_seconds_behind_fails() {
        assert_eq!(plan(5_100_000_000, 0), Plan::Fail);
        assert_eq!(plan(4_900_000_000, 0), Plan::Emit(MAX_BURST));
    }
}
