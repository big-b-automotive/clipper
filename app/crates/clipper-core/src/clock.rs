use std::{sync::OnceLock, time::Instant};

/// Microseconds since the first call in this process. Monotonic.
pub fn now_us() -> i64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as i64
}
