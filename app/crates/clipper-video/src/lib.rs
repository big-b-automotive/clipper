//! Window capture, H.264 encoding and video features. See docs/ARCHITECTURE.md.
//!
//! Pipeline (all on one worker thread plus the OS capture thread and the encoder's event thread):
//! WGC frame -> latest texture -> 60 fps absolute-deadline pacer -> VideoProcessor (NV12,
//! BT.709 limited) -> hardware MFT -> Annex B chunks -> SpillRing.

mod annexb;
mod capture;
mod encoder;
mod features;
mod gpu;
mod pacing;

use anyhow::Context;
use clipper_core::ring::SpillRing;
use clipper_core::{clock::now_us, ring::Chunk, types::VideoFeat};
use parking_lot::Mutex;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
    Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup},
    System::{
        Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
        Threading::{
            CREATE_EVENT_MANUAL_RESET, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventExW,
            CreateWaitableTimerExW, EVENT_ALL_ACCESS, INFINITE, SetEvent, SetWaitableTimer,
            TIMER_ALL_ACCESS, WaitForMultipleObjects,
        },
    },
    UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible},
};

/// What to capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// HWND of one window.
    Window(isize),
    /// HMONITOR of a whole display.
    Monitor(isize),
}

#[derive(Clone, Debug)]
pub struct VideoConfig {
    pub target: Target,
    pub bitrate: u32,
    pub spill_dir: PathBuf,
}

/// COM interface wrapper asserting free-threaded use. Justified per use: the D3D11 device has
/// multithread protection on, and the async MFT and its event queue are documented thread-safe.
pub(crate) struct Agile<T>(pub T);
// SAFETY: see type docs; every wrapped object is only used through thread-safe COM entry points.
unsafe impl<T> Send for Agile<T> {}
unsafe impl<T> Sync for Agile<T> {}
impl<T> std::ops::Deref for Agile<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// First failure wins; the message is what `failed()` reports.
pub(crate) struct Fail(Mutex<Option<String>>);

impl Fail {
    fn new() -> Self {
        Self(Mutex::new(None))
    }
    pub(crate) fn set(&self, msg: String) {
        let mut g = self.0.lock();
        if g.is_none() {
            tracing::warn!("video capture failed: {msg}");
            *g = Some(msg);
        }
    }
    fn get(&self) -> Option<String> {
        self.0.lock().clone()
    }
}

/// Win32 handle that is safe to share: event/timer handles are kernel objects.
struct Handle(HANDLE);
// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Stop {
    flag: AtomicBool,
    event: Handle,
}

impl Stop {
    fn new() -> anyhow::Result<Self> {
        // SAFETY: plain kernel object creation.
        let h =
            unsafe { CreateEventExW(None, None, CREATE_EVENT_MANUAL_RESET, EVENT_ALL_ACCESS.0) }?;
        Ok(Self {
            flag: AtomicBool::new(false),
            event: Handle(h),
        })
    }
    fn signal(&self) {
        self.flag.store(true, Ordering::Release);
        // SAFETY: valid event handle.
        unsafe {
            let _ = SetEvent(self.event.0);
        }
    }
    fn is_set(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

/// Settings the owner can change while capture runs.
struct Ctl {
    /// Show black instead of the target, and stop capturing it.
    away: AtomicBool,
    target: Mutex<Target>,
}

/// Running capture. Dropping it stops all threads.
pub struct VideoRecorder {
    ctl: Arc<Ctl>,
    ring: Arc<Mutex<SpillRing>>,
    feat: Arc<Mutex<VideoFeat>>,
    fail: Arc<Fail>,
    stop: Arc<Stop>,
    thread: Option<JoinHandle<()>>,
}

impl VideoRecorder {
    pub fn start(config: VideoConfig) -> anyhow::Result<Self> {
        let ring = Arc::new(Mutex::new(SpillRing::new(config.spill_dir.clone())));
        let feat = Arc::new(Mutex::new(VideoFeat::default()));
        let fail = Arc::new(Fail::new());
        let stop = Arc::new(Stop::new()?);
        let ctl = Arc::new(Ctl {
            away: AtomicBool::new(false),
            target: Mutex::new(config.target),
        });
        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        let ctx = Worker {
            cfg: config,
            ring: ring.clone(),
            feat: feat.clone(),
            fail: fail.clone(),
            stop: stop.clone(),
            ctl: ctl.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("clipper-video-pacer".into())
            .spawn(move || worker_main(ctx, tx))
            .context("spawn video thread")?;
        let mut rec = Self {
            ctl,
            ring,
            feat,
            fail,
            stop,
            thread: Some(thread),
        };
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(())) => Ok(rec),
            Ok(Err(e)) => {
                rec.shutdown();
                Err(anyhow::anyhow!(e))
            }
            Err(_) => {
                rec.shutdown();
                Err(anyhow::anyhow!("video capture did not start within 15 s"))
            }
        }
    }

    /// While away, nothing is captured and the recording shows black.
    pub fn set_away(&self, away: bool) {
        self.ctl.away.store(away, Ordering::Release);
    }

    /// Where to capture from. Takes effect at the next availability check.
    pub fn set_target(&self, target: Target) {
        *self.ctl.target.lock() = target;
    }

    pub fn features(&self) -> VideoFeat {
        *self.feat.lock()
    }

    pub fn set_retention(&self, us: i64) {
        self.ring.lock().set_retention(us);
    }

    /// Annex B chunks, one per frame, starting on a keyframe. The first chunk's `t` is the clip start.
    pub fn snapshot(&self, start: i64, end: i64) -> anyhow::Result<Vec<Chunk>> {
        Ok(self.ring.lock().snapshot(start, end)?)
    }

    /// The encoder or device failed: the caller must restart capture. A window that closed,
    /// changed size or went away is not a failure; it shows black until it is back.
    pub fn failed(&self) -> Option<String> {
        self.fail.get()
    }

    fn shutdown(&mut self) {
        self.stop.signal();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for VideoRecorder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Worker {
    cfg: VideoConfig,
    ring: Arc<Mutex<SpillRing>>,
    feat: Arc<Mutex<VideoFeat>>,
    fail: Arc<Fail>,
    stop: Arc<Stop>,
    ctl: Arc<Ctl>,
}

struct ComMf;
impl ComMf {
    fn init() -> anyhow::Result<Self> {
        // SAFETY: paired with Drop. MTA because WGC free-threaded callbacks and MF are MTA-friendly.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED).ok();
            MFStartup(MF_VERSION, MFSTARTUP_FULL).context("MFStartup")?;
        }
        Ok(Self)
    }
}
impl Drop for ComMf {
    fn drop(&mut self) {
        // SAFETY: balances init.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn worker_main(w: Worker, ready: mpsc::Sender<Result<(), String>>) {
    let fail = w.fail.clone();
    // Nothing on this thread may unwind into the host process.
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _com = match ComMf::init() {
            Ok(c) => c,
            Err(e) => {
                let _ = ready.send(Err(format!("{e:#}")));
                return;
            }
        };
        match Pipeline::setup(&w) {
            Ok(p) => {
                let _ = ready.send(Ok(()));
                p.run(&w);
            }
            Err(e) => {
                let _ = ready.send(Err(format!("{e:#}")));
            }
        }
    }));
    if r.is_err() {
        fail.set("internal panic in video thread".into());
        let _ = ready.send(Err("internal panic in video thread".into()));
    }
}

struct Pipeline {
    gpu: gpu::Gpu,
    cap: capture::Capture,
    enc: encoder::Encoder,
    out: (u32, u32),
    scaler: gpu::Scaler,
    views: Vec<gpu::OutView>,
    sampler: gpu::FeatureSampler,
    timer: Handle,
    /// Earliest time to look again for a target that is gone.
    retry_at: Instant,
    /// What the live capture was started on, and that display's size at the time.
    started: (Target, Option<(i32, i32)>),
}

/// Fit within 1920x1080, keep aspect, never upscale, even dimensions.
pub(crate) fn output_size(w: u32, h: u32) -> (u32, u32) {
    let scale = (1920.0 / w as f64).min(1080.0 / h as f64).min(1.0);
    let even = |v: f64| ((v.round() as u32).max(2)) & !1;
    (even(w as f64 * scale), even(h as f64 * scale))
}

const FEATURE_EVERY: u64 = 15;
/// How often the target is checked for availability, in frames.
const CHECK_EVERY: u64 = 15;
const RETRY_AFTER: Duration = Duration::from_millis(500);

type Chain = (gpu::Scaler, Vec<gpu::OutView>, gpu::FeatureSampler);

/// Everything between the capture texture and the encoder, which depends on its size.
fn build_chain(
    gpu: &gpu::Gpu,
    cap: &capture::Capture,
    out: (u32, u32),
    enc: &encoder::Encoder,
    feat: &Arc<Mutex<VideoFeat>>,
) -> anyhow::Result<Chain> {
    let scaler = gpu::Scaler::new(gpu, &cap.latest, cap.size, out, true).context("nv12 scaler")?;
    let views = (0..enc.slot_count())
        .map(|i| {
            scaler
                .output_view(enc.texture(i))
                .context("nv12 output view")
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let sampler = gpu::FeatureSampler::new(gpu, &cap.latest, cap.size, feat.clone())
        .context("feature sampler")?;
    Ok((scaler, views, sampler))
}

/// The display's resolution now. `None` for windows and displays that are gone.
fn display_size(target: Target) -> Option<(i32, i32)> {
    let Target::Monitor(m) = target else {
        return None;
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: sized out-param; an invalid handle only fails.
    let ok = unsafe { GetMonitorInfoW(HMONITOR(m as *mut _), &mut info) }.as_bool();
    let r = info.rcMonitor;
    ok.then(|| (r.right - r.left, r.bottom - r.top))
}

/// A window we can expect frames from.
fn window_usable(hwnd: isize) -> bool {
    let h = windows::Win32::Foundation::HWND(hwnd as *mut _);
    // SAFETY: these accept any handle value.
    unsafe { IsWindow(Some(h)).as_bool() && !IsIconic(h).as_bool() && IsWindowVisible(h).as_bool() }
}

impl Pipeline {
    fn setup(w: &Worker) -> anyhow::Result<Self> {
        let gpu = gpu::create_device().context("create device")?;
        let target = *w.ctl.target.lock();
        let cap = capture::Capture::start(&gpu, target).context("start capture")?;
        tracing::info!("capturing {}x{}", cap.size.0, cap.size.1);
        // From here on `cap` must be stopped on error.
        let out = output_size(cap.size.0, cap.size.1);
        let built = (|| {
            let enc =
                encoder::Encoder::new(&gpu, out, w.cfg.bitrate, w.ring.clone(), w.fail.clone())
                    .context("create encoder")?;
            match build_chain(&gpu, &cap, out, &enc, &w.feat) {
                Ok(chain) => Ok((enc, chain)),
                Err(e) => {
                    enc.shutdown();
                    Err(e)
                }
            }
        })();
        let (enc, (scaler, views, sampler)) = match built {
            Ok(v) => v,
            Err(e) => {
                cap.stop();
                return Err(e);
            }
        };
        // SAFETY: plain kernel object creation.
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        };
        let timer = match timer {
            Ok(t) => Handle(t),
            Err(e) => {
                enc.shutdown();
                cap.stop();
                return Err(e.into());
            }
        };
        // Wait for the first frame so the CFR timeline starts with real content.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cap.has_frame.load(Ordering::Acquire) {
            if Instant::now() > deadline || w.fail.get().is_some() || w.stop.is_set() {
                enc.shutdown();
                cap.stop();
                anyhow::bail!(
                    "{}",
                    w.fail
                        .get()
                        .unwrap_or_else(|| "no frame received from the window within 5 s".into())
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Self {
            gpu,
            cap,
            enc,
            out,
            scaler,
            views,
            sampler,
            timer,
            retry_at: Instant::now(),
            started: (target, display_size(target)),
        })
    }

    /// Pauses capture to black when the target is away or gone, and brings it back when it
    /// returns, all without breaking the timeline.
    fn maintain(&mut self, w: &Worker) {
        let away = w.ctl.away.load(Ordering::Acquire);
        let target = *w.ctl.target.lock();
        let usable = match target {
            Target::Window(h) => window_usable(h),
            Target::Monitor(_) => true,
        };
        if self.cap.is_live() {
            // Another screen was chosen, or this one changed resolution. The capture does not
            // report the latter reliably, and would fill only a corner of the picture.
            if (target, display_size(target)) != self.started {
                tracing::info!("capture target changed; restarting it");
                self.cap.pause(&self.gpu);
                self.retry_at = Instant::now();
            } else if away || !usable || self.cap.lost.load(Ordering::Acquire) {
                self.cap.pause(&self.gpu);
                *w.feat.lock() = VideoFeat::default();
                self.retry_at = Instant::now() + RETRY_AFTER;
                tracing::info!("capture target unavailable; recording black");
                return;
            } else {
                return;
            }
        }
        if away || !usable || Instant::now() < self.retry_at {
            return;
        }
        self.retry_at = Instant::now() + RETRY_AFTER;
        match self.cap.resume(&self.gpu, target) {
            Ok(capture::Resume::Live) => {
                self.started = (target, display_size(target));
                // Do not compare the first real frame with the black one.
                match gpu::FeatureSampler::new(
                    &self.gpu,
                    &self.cap.latest,
                    self.cap.size,
                    w.feat.clone(),
                ) {
                    Ok(s) => self.sampler = s,
                    Err(e) => tracing::warn!("feature sampler: {e:#}"),
                }
                tracing::info!("capture target is back");
            }
            Ok(capture::Resume::SizeChanged) => match self.rebuild(w, target) {
                Ok(()) => self.started = (target, display_size(target)),
                Err(e) => tracing::warn!("cannot follow the new size yet: {e:#}"),
            },
            Err(e) => tracing::debug!("capture target still unavailable: {e:#}"),
        }
    }

    /// The target came back at another size: build a new capture and the chain around it.
    fn rebuild(&mut self, w: &Worker, target: Target) -> anyhow::Result<()> {
        let cap = capture::Capture::start(&self.gpu, target)?;
        match build_chain(&self.gpu, &cap, self.out, &self.enc, &w.feat) {
            Ok((scaler, views, sampler)) => {
                self.scaler = scaler;
                self.views = views;
                self.sampler = sampler;
                std::mem::replace(&mut self.cap, cap).stop();
                tracing::info!(
                    "capture target is back at {}x{}",
                    self.cap.size.0,
                    self.cap.size.1
                );
                Ok(())
            }
            Err(e) => {
                cap.stop();
                Err(e)
            }
        }
    }

    /// Sleep until `deadline` or stop. Returns false when stopping.
    fn wait_until(&self, deadline: Instant, stop: &Stop) -> bool {
        let now = Instant::now();
        if deadline > now {
            let ticks = -((deadline - now).as_nanos() as i64 / 100);
            // SAFETY: valid handles; relative due time in 100 ns units.
            unsafe {
                if SetWaitableTimer(self.timer.0, &ticks, 0, None, None, false).is_ok() {
                    WaitForMultipleObjects(&[self.timer.0, stop.event.0], false, INFINITE);
                } else {
                    std::thread::sleep(deadline - now);
                }
            }
        }
        !stop.is_set()
    }

    fn run(mut self, w: &Worker) {
        let epoch = Instant::now();
        let epoch_us = now_us();
        // Tick index; also the encoder timestamp. Never skipped, never rewound.
        let mut n: u64 = 0;
        while !w.stop.is_set() && w.fail.get().is_none() {
            let elapsed = epoch.elapsed().as_nanos() as u64;
            let burst = match pacing::plan(elapsed, n) {
                pacing::Plan::Sleep { until_ns } => {
                    // Absolute deadlines from a fixed epoch: sleep jitter never accumulates.
                    if !self.wait_until(epoch + Duration::from_nanos(until_ns), &w.stop) {
                        break;
                    }
                    continue;
                }
                pacing::Plan::Fail => {
                    w.fail.set("video pacer fell more than 5 s behind".into());
                    break;
                }
                pacing::Plan::Emit(c) => c,
            };
            if n.is_multiple_of(CHECK_EVERY) {
                self.maintain(w);
            }
            for i in 0..burst {
                // Backpressure: if the encoder has no free slot, do not advance. The tick stays
                // due, so it is emitted later (duplicates catch up) or the 5 s limit trips.
                let Some(slot) = self.enc.acquire(Duration::from_millis(20)) else {
                    break;
                };
                if let Err(e) = self.scaler.blt(&self.views[slot]) {
                    self.enc.release(slot);
                    w.fail.set(format!("video conversion failed: {e:#}"));
                    break;
                }
                let t = epoch_us + (n * 1_000_000 / 60) as i64;
                self.enc.submit(slot, n, t);
                // Duplicates in a catch-up burst skip feature work.
                if i == 0 && self.cap.is_live() {
                    self.sampler
                        .tick(&self.gpu, n.is_multiple_of(FEATURE_EVERY));
                }
                n += 1;
            }
        }
        self.cap.stop();
        self.enc.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::output_size;

    #[test]
    fn never_upscales_and_stays_even() {
        assert_eq!(output_size(1280, 720), (1280, 720));
        assert_eq!(output_size(801, 601), (800, 600));
    }

    #[test]
    fn fits_and_keeps_aspect() {
        assert_eq!(output_size(3840, 2160), (1920, 1080));
        assert_eq!(output_size(2560, 1600), (1728, 1080));
        assert_eq!(output_size(1920, 2000), (1036, 1080));
    }
}
