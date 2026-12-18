//! One WASAPI capture stream feeding one `Source`. Runs on its own thread and retries by
//! itself, so the supervisor only has to decide *what* to capture.

use crate::mixer::{SourceBuf, us_to_frames};
use crate::win;
use clipper_core::clock::now_us;
use parking_lot::Mutex;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Include-tree loopback of one process.
    ProcessTree(u32),
    /// Everything the system plays except this process tree.
    SystemExcluding(u32),
    /// Default capture endpoint.
    Mic,
}

/// A source shared between its capture thread and the mixer.
pub struct Source {
    pub buf: Mutex<SourceBuf>,
    /// Set when no capture thread feeds it any more; the mixer drops it once drained.
    pub closed: AtomicBool,
}

impl Source {
    pub fn new(channels: usize, start_frame: i64) -> Arc<Self> {
        Arc::new(Self {
            buf: Mutex::new(SourceBuf::new(channels, start_frame)),
            closed: AtomicBool::new(false),
        })
    }
}

#[derive(Default)]
pub struct WorkerStats {
    /// Consecutive failures to open or run the stream; reset once packets flow.
    pub failures: AtomicU32,
    pub last_error: Mutex<Option<String>>,
}

pub struct Ctx {
    pub source: Arc<Source>,
    pub channels_out: usize,
    pub t0_us: i64,
    pub stop: Arc<AtomicBool>,
    pub stats: Arc<WorkerStats>,
    /// While set, what was heard is replaced by silence before it is stored.
    pub muted: Arc<AtomicBool>,
    /// For `Kind::Mic`: the endpoint id to open. Empty means the default microphone.
    pub device: String,
}

fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let end = Instant::now() + total;
    while !stop.load(Ordering::Relaxed) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Thread body: open, capture until error, back off, repeat until stopped.
pub fn worker(kind: Kind, ctx: Ctx) {
    // COM errors here are not fatal: a failed init just makes every open below fail and be
    // reported, which is the degradation we want.
    let _ = wasapi::initialize_mta();
    while !ctx.stop.load(Ordering::Relaxed) {
        let result = run_once(kind, &ctx);
        if ctx.stop.load(Ordering::Relaxed) {
            break;
        }
        match result {
            Ok(()) => {} // default device changed: reopen immediately
            Err(e) => {
                // Only the first failure of a streak is logged: a missing microphone is retried
                // every second and a half for as long as it stays missing.
                if ctx.stats.failures.fetch_add(1, Ordering::Relaxed) == 0 {
                    tracing::warn!("capture {kind:?} failed: {e:#}");
                }
                *ctx.stats.last_error.lock() = Some(format!("{e:#}"));
                sleep_interruptible(&ctx.stop, Duration::from_millis(1500));
            }
        }
    }
    ctx.source.closed.store(true, Ordering::Relaxed);
}

fn open(kind: Kind, device: &str) -> anyhow::Result<(AudioClient, usize, Option<String>)> {
    match kind {
        Kind::ProcessTree(pid) | Kind::SystemExcluding(pid) => {
            let include = matches!(kind, Kind::ProcessTree(_));
            let mut client = AudioClient::new_application_loopback_client(pid, include)
                .map_err(|e| anyhow::anyhow!("process loopback activation: {e}"))?;
            let fmt = WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None);
            client
                .initialize_client(
                    &fmt,
                    Direction::Capture,
                    StreamMode::EventsShared {
                        autoconvert: true,
                        buffer_duration_hns: 0,
                    },
                    None,
                )
                .map_err(|e| anyhow::anyhow!("process loopback init: {e}"))?;
            Ok((client, 2, None))
        }
        Kind::Mic => {
            let enumerator = wasapi::DeviceEnumerator::new()?;
            let dev = if device.is_empty() {
                enumerator.get_default_device(Direction::Capture)?
            } else {
                enumerator
                    .get_device(device)
                    .map_err(|e| anyhow::anyhow!("the chosen microphone is not available: {e}"))?
            };
            let id = dev.get_id()?;
            let mut client = dev.get_iaudioclient()?;
            let fmt = WaveFormat::new(32, 32, SampleType::Float, 48_000, 1, None);
            client.initialize_client(
                &fmt,
                Direction::Capture,
                StreamMode::EventsShared {
                    autoconvert: true,
                    buffer_duration_hns: 200_000,
                },
                None,
            )?;
            // Only the default can change under us; a chosen device stays the one chosen.
            Ok((client, 1, device.is_empty().then_some(id)))
        }
    }
}

fn default_mic_id() -> Option<String> {
    wasapi::DeviceEnumerator::new()
        .ok()?
        .get_default_device(Direction::Capture)
        .ok()?
        .get_id()
        .ok()
}

fn run_once(kind: Kind, ctx: &Ctx) -> anyhow::Result<()> {
    let (client, ch_in, mic_id) = open(kind, &ctx.device)?;
    let ev = client.set_get_eventhandle()?;
    let cap = client.get_audiocaptureclient()?;
    client.start_stream()?;
    // Opened and running: whatever failed before is over, even if the source stays silent.
    ctx.stats.failures.store(0, Ordering::Relaxed);
    *ctx.stats.last_error.lock() = None;
    let bpf = ch_in * 4;
    let mut raw: Vec<u8> = Vec::new();
    let mut converted: Vec<f32> = Vec::new();
    let mut last_device_check = Instant::now();
    let mut flowing = false;
    loop {
        if ctx.stop.load(Ordering::Relaxed) {
            let _ = client.stop_stream();
            return Ok(());
        }
        // Process loopback signals nothing while the process is silent, so a timeout is
        // normal; it only exists to notice `stop`.
        let _ = ev.wait_for_event(100);
        if let Some(id) = &mic_id
            && last_device_check.elapsed() > Duration::from_secs(1)
        {
            last_device_check = Instant::now();
            if default_mic_id().is_some_and(|cur| &cur != id) {
                let _ = client.stop_stream();
                return Ok(());
            }
        }
        loop {
            let frames = match cap.get_next_packet_size()? {
                Some(n) if n > 0 => n as usize,
                _ => break,
            };
            raw.resize(frames * bpf, 0);
            let (got, info) = cap.read_from_device(&mut raw)?;
            let got = got as usize;
            if got == 0 {
                break;
            }
            if !flowing {
                flowing = true;
                ctx.stats.failures.store(0, Ordering::Relaxed);
                *ctx.stats.last_error.lock() = None;
            }
            convert(&raw[..got * bpf], ch_in, ctx.channels_out, &mut converted);
            if ctx.muted.load(Ordering::Relaxed) {
                // Silence keeps the timeline continuous; the sound itself is never stored.
                converted.fill(0.0);
            }
            // Device QPC time of the first frame when it is trustworthy; otherwise assume the
            // packet just ended, which is accurate to within one wake-up.
            let ts_us = if info.timestamp != 0 && !info.flags.timestamp_error {
                win::qpc_100ns_to_clock_us(info.timestamp)
            } else {
                now_us() - got as i64 * 1_000_000 / 48_000
            };
            let frame = us_to_frames(ts_us - ctx.t0_us);
            ctx.source.buf.lock().push(frame, &converted);
        }
    }
}

/// f32le interleaved `ch_in` channels to f32 interleaved `ch_out` channels.
pub fn convert(raw: &[u8], ch_in: usize, ch_out: usize, out: &mut Vec<f32>) {
    out.clear();
    let samples = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b));
    if ch_in == ch_out {
        out.extend(samples);
        return;
    }
    let all: Vec<f32> = samples.collect();
    for frame in all.chunks_exact(ch_in) {
        if ch_out == 1 {
            out.push(frame.iter().sum::<f32>() / ch_in as f32);
        } else {
            // Mono source into a stereo track, or extra channels dropped.
            for c in 0..ch_out {
                out.push(frame[c.min(ch_in - 1)]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    #[test]
    fn stereo_to_mono_averages() {
        let mut out = Vec::new();
        convert(&bytes(&[1.0, 0.0, 0.5, 0.5]), 2, 1, &mut out);
        assert_eq!(out, vec![0.5, 0.5]);
    }

    #[test]
    fn mono_to_stereo_duplicates_and_same_is_passthrough() {
        let mut out = Vec::new();
        convert(&bytes(&[0.25, -0.5]), 1, 2, &mut out);
        assert_eq!(out, vec![0.25, 0.25, -0.5, -0.5]);
        convert(&bytes(&[0.1, 0.2]), 2, 2, &mut out);
        assert_eq!(out, vec![0.1, 0.2]);
    }
}
