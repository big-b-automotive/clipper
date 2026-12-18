//! Runs the real recorder with the mic and chat off. Works on machines without audio
//! devices: capture then simply produces silence.

use clipper_audio::{AudioConfig, AudioRecorder};
use clipper_core::{
    clock::now_us,
    types::{SECOND, Track},
};
use std::time::{Duration, Instant};

fn config(dir: &std::path::Path) -> AudioConfig {
    AudioConfig {
        game_pid: 0,
        record_mic: false,
        mic_device: String::new(),
        record_chat: false,
        chat_apps: vec!["discord.exe".into()],
        phrases: vec![],
        kws_dir: dir.join("no-model"),
        spill_dir: dir.join("spill"),
    }
}

#[test]
fn timeline_is_continuous_and_exact_and_drop_is_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let rec = AudioRecorder::start(config(dir.path())).unwrap();
    let begin = now_us();
    std::thread::sleep(Duration::from_millis(2200));

    for t in Track::ALL {
        let pcm = rec.snapshot(t, begin, begin + 2 * SECOND).unwrap();
        assert_eq!(
            pcm.len(),
            48_000 * 2 * 2 * usize::from(t.channels()),
            "{t:?}"
        );
        // An odd, unaligned window is exact too.
        let pcm = rec.snapshot(t, begin + 123_456, begin + 1_234_567).unwrap();
        let frames = ((1_234_567i64 - 123_456) * 48_000 + 500_000) / 1_000_000;
        assert_eq!(pcm.len(), frames as usize * 2 * usize::from(t.channels()));
    }
    // Inverted ranges are an error, empty ones are empty.
    assert!(rec.snapshot(Track::Game, begin + 10, begin).is_err());
    assert!(rec.snapshot(Track::Game, begin, begin).unwrap().is_empty());
    // Before anything was recorded: pure silence of the right length.
    let early = rec.snapshot(Track::Mic, -5 * SECOND, -4 * SECOND).unwrap();
    assert_eq!(early.len(), 96_000);
    assert!(early.iter().all(|&b| b == 0));

    assert!(!rec.phrases_active());
    assert!(rec.take_phrases().is_empty());
    rec.set_retention(120 * SECOND);
    let f = rec.features(Track::Mic);
    assert_eq!((f.flux, f.voice), (0.0, 0.0));
    assert!(rec.problem().is_none() || rec.problem().is_some_and(|p| !p.contains("microphone")));

    let t = Instant::now();
    drop(rec);
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "drop took {:?}",
        t.elapsed()
    );
}

#[test]
fn mic_and_chat_stay_closed_when_disabled() {
    // With both off and no game, nothing may report a mic problem, because the mic is never
    // opened (a failure to open would set one).
    let dir = tempfile::tempdir().unwrap();
    let rec = AudioRecorder::start(config(dir.path())).unwrap();
    std::thread::sleep(Duration::from_millis(3500));
    let p = rec.problem();
    assert!(
        p.as_deref().is_none_or(|p| !p.contains("microphone")),
        "{p:?}"
    );
    let f = rec.features(Track::Chat);
    assert_eq!(f.rms_db, -100.0);
}
