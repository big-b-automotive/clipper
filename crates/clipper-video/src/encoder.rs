//! Hardware H.264 encoder via an asynchronous Media Foundation transform.
//!
//! Threading: the pacing thread calls `acquire`/`submit`; a dedicated event thread blocks on
//! the MFT's event queue and does `ProcessOutput`. `ProcessInput`/`ProcessOutput` never run
//! concurrently (one mutex), because async MFTs are only guaranteed for event-driven use.

use crate::{
    Agile, Fail, annexb,
    gpu::{Gpu, create_texture},
};
use anyhow::{Context, Result, bail};
use clipper_core::ring::{Chunk, SpillRing};
use parking_lot::{Condvar, Mutex};
use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};
use windows::{
    Win32::{
        Graphics::{Direct3D11::*, Dxgi::Common::DXGI_FORMAT_NV12},
        Media::MediaFoundation::*,
        System::{
            Com::CoTaskMemFree,
            Variant::{VARIANT, VARIANT_0_0, VARIANT_0_0_0, VT_UI4},
        },
    },
    core::{GUID, Interface},
};

pub const FPS: u32 = 60;
const POOL: usize = 8;

struct Slot {
    tex: Agile<ID3D11Texture2D>,
    sample: Agile<IMFSample>,
}

struct Job {
    slot: usize,
    n: u64,
    t: i64,
}

struct State {
    transform: Agile<IMFTransform>,
    queue: VecDeque<Job>,
    inflight: VecDeque<Job>,
    credits: u32,
    provides_samples: bool,
    out_size: u32,
}

struct Inner {
    st: Mutex<State>,
    free: Mutex<Vec<usize>>,
    cv: Condvar,
    slots: Vec<Slot>,
    ring: Arc<Mutex<SpillRing>>,
    fail: Arc<Fail>,
    stop: AtomicBool,
    /// Annex B SPS+PPS from the output type, prepended to keyframes that lack their own.
    header: Mutex<Vec<u8>>,
}

pub struct Encoder {
    /// The MFT only holds a weak use of the manager, so keep it alive for the encoder's life.
    _mgr: Agile<IMFDXGIDeviceManager>,
    inner: Arc<Inner>,
    activate: Agile<IMFActivate>,
    thread: Option<JoinHandle<()>>,
}

fn size_attr(w: u32, h: u32) -> u64 {
    ((w as u64) << 32) | h as u64
}

fn set_codec(codec: &ICodecAPI, key: &GUID, v: u32, what: &str) {
    // Non-fatal: encoders differ in which knobs they accept, and defaults are usable.
    // SAFETY: VARIANT lives across the call.
    let mut var = VARIANT::default();
    var.Anonymous.Anonymous = ManuallyDrop::new(VARIANT_0_0 {
        vt: VT_UI4,
        wReserved1: 0,
        wReserved2: 0,
        wReserved3: 0,
        Anonymous: VARIANT_0_0_0 { ulVal: v },
    });
    if let Err(e) = unsafe { codec.SetValue(key, &var) } {
        tracing::debug!("encoder setting {what} rejected: {e}");
    }
}

impl Encoder {
    pub fn new(
        gpu: &Gpu,
        (w, h): (u32, u32),
        bitrate: u32,
        ring: Arc<Mutex<SpillRing>>,
        fail: Arc<Fail>,
    ) -> Result<Self> {
        // SAFETY: Media Foundation calls below follow the documented async-MFT sequence.
        unsafe {
            let info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let mut arr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                None,
                Some(&info),
                &mut arr,
                &mut count,
            )?;
            let activates: Vec<IMFActivate> = (0..count as usize)
                .filter_map(|i| (*arr.add(i)).clone())
                .collect();
            // The array holds one ref per element; cloning above added ours, so release theirs.
            for i in 0..count as usize {
                std::ptr::drop_in_place(arr.add(i));
            }
            CoTaskMemFree(Some(arr as *const _));
            if activates.is_empty() {
                bail!("no hardware H.264 encoder MFT found (software fallback not implemented)");
            }

            let mut last_err = None;
            for act in activates {
                match Self::configure(gpu, &act, (w, h), bitrate, &ring, &fail) {
                    Ok(e) => return Ok(e),
                    Err(e) => {
                        tracing::warn!("encoder candidate failed: {e:#}");
                        let _ = act.ShutdownObject();
                        last_err = Some(e);
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no usable encoder")))
        }
    }

    unsafe fn configure(
        gpu: &Gpu,
        act: &IMFActivate,
        (w, h): (u32, u32),
        bitrate: u32,
        ring: &Arc<Mutex<SpillRing>>,
        fail: &Arc<Fail>,
    ) -> Result<Self> {
        unsafe {
            let transform: IMFTransform = act.ActivateObject()?;
            let attrs = transform.GetAttributes()?;
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            } else {
                bail!("encoder is not asynchronous");
            }
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

            let mut token = 0u32;
            let mut mgr = None;
            MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
            let mgr: IMFDXGIDeviceManager = mgr.context("no DXGI device manager")?;
            mgr.ResetDevice(&gpu.device, token)?;
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                .context("encoder rejected the D3D manager")?;

            let codec: ICodecAPI = transform.cast()?;
            // Peak-constrained VBR: CBR would pad static scenes up to the full bitrate and
            // blow the replay buffer's RAM budget.
            set_codec(
                &codec,
                &CODECAPI_AVEncCommonRateControlMode,
                2,
                "rate control",
            );
            set_codec(
                &codec,
                &CODECAPI_AVEncCommonMeanBitRate,
                bitrate,
                "mean bitrate",
            );
            set_codec(
                &codec,
                &CODECAPI_AVEncCommonMaxBitRate,
                bitrate.saturating_add(bitrate / 2),
                "max bitrate",
            );
            set_codec(&codec, &CODECAPI_AVEncMPVGOPSize, FPS, "gop size");
            set_codec(
                &codec,
                &CODECAPI_AVEncMPVDefaultBPictureCount,
                0,
                "b-frames",
            );
            set_codec(&codec, &CODECAPI_AVEncCommonLowLatency, 1, "low latency");

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size_attr(w, h))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, size_attr(FPS, 1))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, size_attr(1, 1))?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            out.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            out.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            out.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            out.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            transform
                .SetOutputType(0, &out, 0)
                .context("SetOutputType")?;

            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            inp.SetUINT64(&MF_MT_FRAME_SIZE, size_attr(w, h))?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, size_attr(FPS, 1))?;
            inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, size_attr(1, 1))?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            inp.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            inp.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            inp.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            inp.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            transform.SetInputType(0, &inp, 0).context("SetInputType")?;

            let sinfo = transform.GetOutputStreamInfo(0)?;
            let provides = sinfo.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32
                != 0;

            let header = transform
                .GetOutputCurrentType(0)
                .ok()
                .and_then(|t| blob(&t, &MF_MT_MPEG_SEQUENCE_HEADER))
                .unwrap_or_default();

            // Pool of NV12 textures the converter writes and the encoder reads. A slot is only
            // reused after its output has been produced, so the encoder never sees it change.
            let mut slots = Vec::new();
            for _ in 0..POOL {
                let tex = create_texture(
                    gpu,
                    w,
                    h,
                    DXGI_FORMAT_NV12,
                    D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
                    D3D11_USAGE_DEFAULT,
                    D3D11_CPU_ACCESS_FLAG(0),
                )?;
                let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &tex, 0, false)?;
                let _ = buf.SetCurrentLength(w * h * 3 / 2);
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buf)?;
                sample.SetSampleDuration(10_000_000 / FPS as i64)?;
                slots.push(Slot {
                    tex: Agile(tex),
                    sample: Agile(sample),
                });
            }

            let evgen = Agile(transform.cast::<IMFMediaEventGenerator>()?);
            let inner = Arc::new(Inner {
                st: Mutex::new(State {
                    transform: Agile(transform.clone()),
                    queue: VecDeque::new(),
                    inflight: VecDeque::new(),
                    credits: 0,
                    provides_samples: provides,
                    out_size: sinfo.cbSize.max(w * h),
                }),
                free: Mutex::new((0..POOL).rev().collect()),
                cv: Condvar::new(),
                slots,
                ring: ring.clone(),
                fail: fail.clone(),
                stop: AtomicBool::new(false),
                header: Mutex::new(header),
            });

            transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let i2 = inner.clone();
            let thread = std::thread::Builder::new()
                .name("clipper-encoder-events".into())
                .spawn(move || event_loop(i2, evgen))?;
            Ok(Self {
                _mgr: Agile(mgr),
                inner,
                activate: Agile(act.clone()),
                thread: Some(thread),
            })
        }
    }

    pub fn texture(&self, slot: usize) -> &ID3D11Texture2D {
        &self.inner.slots[slot].tex
    }

    pub fn slot_count(&self) -> usize {
        self.inner.slots.len()
    }

    /// A free NV12 slot, waiting briefly if the encoder is behind.
    pub fn acquire(&self, wait: Duration) -> Option<usize> {
        let mut free = self.inner.free.lock();
        if free.is_empty() {
            self.inner.cv.wait_for(&mut free, wait);
        }
        free.pop()
    }

    pub fn release(&self, slot: usize) {
        self.inner.free.lock().push(slot);
        self.inner.cv.notify_one();
    }

    /// Hand a converted frame to the encoder. Tick `n` is also the MFT timestamp.
    pub fn submit(&self, slot: usize, n: u64, t: i64) {
        let mut st = self.inner.st.lock();
        st.queue.push_back(Job { slot, n, t });
        self.inner.feed(&mut st);
    }

    pub fn shutdown(mut self) {
        self.inner.stop.store(true, Ordering::Release);
        // Shutting the MFT down unblocks the event thread's GetEvent.
        // SAFETY: plain COM call.
        unsafe {
            let _ = self.activate.ShutdownObject();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

unsafe fn blob(t: &IMFMediaType, key: &GUID) -> Option<Vec<u8>> {
    // SAFETY: buffer is sized from GetBlobSize.
    unsafe {
        let n = t.GetBlobSize(key).ok()?;
        let mut v = vec![0u8; n as usize];
        t.GetBlob(key, &mut v, None).ok()?;
        Some(v)
    }
}

impl Inner {
    fn feed(&self, st: &mut State) {
        while st.credits > 0 {
            let Some(job) = st.queue.pop_front() else {
                break;
            };
            let s = &self.slots[job.slot].sample.0;
            // SAFETY: the sample is exclusively ours until its output arrives.
            let r = unsafe {
                let _ = s.SetSampleTime(job.n as i64 * 10_000_000 / FPS as i64);
                st.transform.ProcessInput(0, s, 0)
            };
            st.credits -= 1;
            match r {
                Ok(()) => st.inflight.push_back(job),
                Err(e) => {
                    self.fail.set(format!("encoder ProcessInput failed: {e}"));
                    return;
                }
            }
        }
    }

    fn release(&self, slot: usize) {
        self.free.lock().push(slot);
        self.cv.notify_one();
    }

    /// Returns the finished chunk, if any.
    fn pull_output(&self) -> Result<Option<Chunk>> {
        let mut st = self.st.lock();
        // SAFETY: standard ProcessOutput usage; ownership of any returned sample is taken below.
        let (bytes, sample_time) = unsafe {
            let mut buf = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                ..Default::default()
            };
            if !st.provides_samples {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(st.out_size)?)?;
                buf.pSample = ManuallyDrop::new(Some(s));
            }
            let mut status = 0u32;
            let r = st
                .transform
                .ProcessOutput(0, std::slice::from_mut(&mut buf), &mut status);
            let sample = ManuallyDrop::take(&mut buf.pSample);
            drop(ManuallyDrop::take(&mut buf.pEvents));
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = st.transform.GetOutputAvailableType(0, 0)?;
                    st.transform.SetOutputType(0, &t, 0)?;
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            }
            let sample = sample.context("encoder produced no sample")?;
            let b = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            b.Lock(&mut p, None, Some(&mut len))?;
            let bytes = std::slice::from_raw_parts(p, len as usize).to_vec();
            b.Unlock()?;
            (bytes, sample.GetSampleTime().unwrap_or(-1))
        };

        // Match the output to its input by timestamp so a skipped frame cannot mislabel later ones.
        let n = (sample_time * FPS as i64 + 5_000_000) / 10_000_000;
        let mut job = None;
        while let Some(j) = st.inflight.pop_front() {
            let hit = j.n as i64 == n;
            if hit {
                job = Some(j);
                break;
            }
            if (j.n as i64) > n {
                st.inflight.push_front(j);
                break;
            }
            self.release(j.slot); // encoder dropped this input
        }
        drop(st);
        let Some(job) = job else {
            tracing::warn!("encoder output {n} has no matching input");
            return Ok(None);
        };
        self.release(job.slot);

        let info = annexb::inspect(&bytes);
        let header = self.header.lock();
        let data = if info.key && !info.has_sps && !header.is_empty() {
            annexb::with_headers(&bytes, &header)
        } else {
            bytes
        };
        Ok(Some(Chunk {
            t: job.t,
            key: info.key,
            data: data.into(),
        }))
    }
}

fn event_loop(inner: Arc<Inner>, evgen: Agile<IMFMediaEventGenerator>) {
    loop {
        // SAFETY: blocking GetEvent on the MFT's own queue.
        let ev = match unsafe { evgen.GetEvent(MF_EVENT_FLAG_NONE) } {
            Ok(e) => e,
            Err(e) => {
                if !inner.stop.load(Ordering::Acquire) {
                    inner.fail.set(format!("encoder event queue failed: {e}"));
                }
                return;
            }
        };
        // SAFETY: plain getter.
        let kind = unsafe { ev.GetType() }.unwrap_or(0);
        if kind == METransformNeedInput.0 as u32 {
            let mut st = inner.st.lock();
            st.credits += 1;
            inner.feed(&mut st);
        } else if kind == METransformHaveOutput.0 as u32 {
            match inner.pull_output() {
                Ok(Some(chunk)) => inner.ring.lock().push(chunk),
                Ok(None) => {}
                Err(e) => {
                    inner
                        .fail
                        .set(format!("encoder ProcessOutput failed: {e:#}"));
                    return;
                }
            }
        } else if kind == MEError.0 as u32 {
            inner.fail.set("encoder reported an error event".into());
            return;
        }
        if inner.stop.load(Ordering::Acquire) {
            return;
        }
    }
}
