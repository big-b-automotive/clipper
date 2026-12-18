//! Records the audio tracks for a process and writes each as a WAV file.
//!
//!     cargo run -p clipper-audio --example record -- <pid> <seconds> [--out DIR] [--mic] [--chat]
//!
//! The microphone is never opened unless `--mic` is given, and voice chat is never captured
//! (nor written to disk) unless `--chat` is given. Prints features once per second
//! and the process CPU time, then writes game/chat/mic/other `.wav` files and, per file, the
//! dominant frequency and length so a test tone can be verified by eye.

use clipper_audio::{AudioConfig, AudioRecorder, process_cpu_seconds};
use clipper_core::{clock::now_us, config::Config, types::Track};
use realfft::RealFftPlanner;
use std::{path::PathBuf, time::Duration};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let pid: u32 = args.next().and_then(|s| s.parse().ok()).ok_or_else(|| {
        anyhow::anyhow!("usage: record <pid> <seconds> [--out DIR] [--mic] [--chat]")
    })?;
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);
    let (mut out, mut mic, mut chat) = (std::env::temp_dir(), false, false);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--mic" => mic = true,
            "--chat" => chat = true,
            "--out" => out = PathBuf::from(args.next().unwrap_or_default()),
            other => anyhow::bail!("unknown argument {other}"),
        }
    }
    std::fs::create_dir_all(&out)?;
    let cfg = Config::default();
    let rec = AudioRecorder::start(AudioConfig {
        game_pid: pid,
        record_mic: mic,
        mic_device: String::new(),
        record_chat: chat,
        chat_apps: cfg.chat_apps,
        phrases: cfg.phrases,
        kws_dir: clipper_core::paths::kws_dir(),
        spill_dir: std::env::temp_dir().join("Clipper"),
    })?;
    println!(
        "recording pid {pid} for {secs} s (mic={mic}, chat={chat}); phrases_active={}",
        rec.phrases_active()
    );
    let begin = now_us();
    let cpu0 = process_cpu_seconds();
    let wall0 = std::time::Instant::now();
    let mut cpu_prev = cpu0;
    for s in 1..=secs {
        std::thread::sleep(Duration::from_secs(1));
        let cpu = process_cpu_seconds();
        let line: Vec<String> = Track::ALL
            .iter()
            .map(|&t| {
                let f = rec.features(t);
                format!(
                    "{t:?} {:6.1}dB flux {:.2} voice {:.2}",
                    f.rms_db, f.flux, f.voice
                )
            })
            .collect();
        println!(
            "[{s:>3}s] {} | cpu +{:.0} ms | problem={:?}",
            line.join(" | "),
            (cpu - cpu_prev) * 1000.0,
            rec.problem()
        );
        cpu_prev = cpu;
    }
    let cpu_total = process_cpu_seconds() - cpu0;
    let wall = wall0.elapsed().as_secs_f64();
    println!(
        "process CPU {cpu_total:.3} s over {wall:.1} s wall = {:.2} % of one core",
        cpu_total / wall * 100.0
    );
    // Let the last chunk clear the mixer's latency before cutting.
    std::thread::sleep(Duration::from_millis(400));
    let end = begin + secs as i64 * 1_000_000;
    for t in Track::ALL {
        if (t == Track::Mic && !mic) || (t == Track::Chat && !chat) {
            continue;
        }
        let pcm = rec.snapshot(t, begin, end)?;
        let path = out.join(format!("{}.wav", format!("{t:?}").to_lowercase()));
        write_wav(&path, &pcm, t.channels())?;
        let (hz, db) = analyze(&pcm, t.channels());
        println!(
            "{:>5}: {} bytes = {:.3} s, {} ch, dominant {hz:.1} Hz, rms {db:.1} dBFS -> {}",
            format!("{t:?}"),
            pcm.len(),
            pcm.len() as f64 / (48_000.0 * 2.0 * f64::from(t.channels())),
            t.channels(),
            path.display()
        );
    }
    for h in rec.take_phrases() {
        println!("phrase hit: {h:?}");
    }
    let t = std::time::Instant::now();
    drop(rec);
    println!("drop took {:?}", t.elapsed());
    Ok(())
}

fn write_wav(path: &std::path::Path, pcm: &[u8], channels: u16) -> std::io::Result<()> {
    let mut v = Vec::with_capacity(44 + pcm.len());
    let (rate, bits) = (48_000u32, 16u16);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    v.extend_from_slice(&(channels * 2).to_le_bytes());
    v.extend_from_slice(&bits.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    v.extend_from_slice(pcm);
    std::fs::write(path, v)
}

/// Dominant frequency (loudest 2^16-sample span, mono mix) and overall RMS in dBFS.
fn analyze(pcm: &[u8], channels: u16) -> (f32, f32) {
    let ch = usize::from(channels);
    let mono: Vec<f32> = pcm
        .chunks_exact(2 * ch)
        .map(|f| {
            f.as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
                .sum::<f32>()
                / ch as f32
        })
        .collect();
    let rms = (mono.iter().map(|x| x * x).sum::<f32>() / mono.len().max(1) as f32).sqrt();
    let db = if rms > 1e-6 {
        20.0 * rms.log10()
    } else {
        -100.0
    };
    const N: usize = 1 << 16;
    if mono.len() < N {
        return (0.0, db);
    }
    // Loudest span, so silence at the edges does not hide the tone.
    let best = (0..=mono.len() - N)
        .step_by(N / 2)
        .max_by(|&a, &b| {
            let e = |s: usize| mono[s..s + N].iter().map(|x| x * x).sum::<f32>();
            e(a).total_cmp(&e(b))
        })
        .unwrap_or(0);
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
    let mut input: Vec<f32> = mono[best..best + N]
        .iter()
        .enumerate()
        .map(|(i, x)| x * (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()))
        .collect();
    let mut spec = fft.make_output_vec();
    if fft.process(&mut input, &mut spec).is_err() {
        return (0.0, db);
    }
    let peak = spec
        .iter()
        .enumerate()
        .skip(5)
        .max_by(|a, b| a.1.norm_sqr().total_cmp(&b.1.norm_sqr()))
        .map_or(0, |(k, _)| k);
    (peak as f32 * 48_000.0 / N as f32, db)
}
