//! Replays a developer log through the detector and compares clips with "good moment" marks.
//! Usage: replay <session.jsonl> [sensitivity]

use clipper_core::{
    detector::{Action, Detector, Weights},
    devlog::Entry,
    types::{ClipRequest, Reason, SECOND},
};

/// A mark is pressed a moment after the play, so it may trail the clip's end.
const EARLY: i64 = 5 * SECOND;
const LATE: i64 = 15 * SECOND;

#[derive(Default)]
struct Totals {
    clips: Vec<ClipRequest>,
    marks: Vec<i64>,
    span_us: i64,
    bad_lines: usize,
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("usage: replay <session.jsonl> [sensitivity]"))?;
    let override_sens: Option<f32> = args.next().map(|s| s.parse()).transpose()?;
    let text = std::fs::read_to_string(&path)?;

    let mut totals = Totals::default();
    let mut det: Option<Detector> = None;
    let mut range: Option<(i64, i64)> = None;
    let mut sens = override_sens.unwrap_or(0.5);

    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(entry) = serde_json::from_str::<Entry>(line) else {
            totals.bad_lines += 1;
            continue;
        };
        let mut touch = |t: i64| {
            range = Some(range.map_or((t, t), |(a, b)| (a.min(t), b.max(t))));
        };
        match entry {
            Entry::Session { sensitivity, .. } => {
                finish(&mut det, &mut range, &mut totals);
                sens = override_sens.unwrap_or(sensitivity);
                det = Some(Detector::new(sens, Weights::default()));
            }
            Entry::Frame(f) => {
                touch(f.t);
                let d = det.get_or_insert_with(|| Detector::new(sens, Weights::default()));
                collect(d.push_frame(&f), &mut totals);
            }
            Entry::Phrase(h) => {
                touch(h.t);
                let d = det.get_or_insert_with(|| Detector::new(sens, Weights::default()));
                collect(d.push_phrase(&h), &mut totals);
            }
            Entry::Hotkey { t } => {
                touch(t);
                let d = det.get_or_insert_with(|| Detector::new(sens, Weights::default()));
                collect(d.push_hotkey(t), &mut totals);
            }
            Entry::Mark { t } => {
                touch(t);
                totals.marks.push(t);
            }
            // What the live recorder decided; replay produces its own.
            Entry::Clip(_) => {}
        }
    }
    finish(&mut det, &mut range, &mut totals);
    report(&totals, sens);
    Ok(())
}

fn collect(actions: Vec<Action>, totals: &mut Totals) {
    for a in actions {
        if let Action::Save(c) | Action::SaveManual(c) = a {
            totals.clips.push(c);
        }
    }
}

fn finish(det: &mut Option<Detector>, range: &mut Option<(i64, i64)>, totals: &mut Totals) {
    if let (Some(mut d), Some((a, b))) = (det.take(), range.take()) {
        collect(d.flush(b), totals);
        totals.span_us += b - a;
    }
}

fn caught(mark: i64, clip: &ClipRequest) -> bool {
    mark >= clip.start - EARLY && mark <= clip.end + LATE
}

fn report(t: &Totals, sens: f32) {
    let caught_n = t
        .marks
        .iter()
        .filter(|m| t.clips.iter().any(|c| caught(**m, c)))
        .count();
    // Hotkey clips are the player's own doing, not something the detector found.
    let auto: Vec<&ClipRequest> = t
        .clips
        .iter()
        .filter(|c| !c.reasons.contains(&Reason::Hotkey))
        .collect();
    let extra = auto
        .iter()
        .filter(|c| !t.marks.iter().any(|m| caught(*m, c)))
        .count();
    let hours = t.span_us as f64 / (3600.0 * SECOND as f64);

    println!("sensitivity: {sens}");
    println!("duration: {:.1} min", hours * 60.0);
    println!(
        "marks: {} (caught {caught_n}, missed {})",
        t.marks.len(),
        t.marks.len() - caught_n
    );
    for m in t
        .marks
        .iter()
        .filter(|m| !t.clips.iter().any(|c| caught(**m, c)))
    {
        println!("  missed mark at {:.1} s", *m as f64 / SECOND as f64);
    }
    println!("clips: {} ({} automatic)", t.clips.len(), auto.len());
    if hours > 0.0 {
        println!(
            "extra clips per hour: {:.1} ({extra} without a mark)",
            extra as f64 / hours
        );
    } else {
        println!("extra clips per hour: n/a ({extra} without a mark)");
    }
    if t.bad_lines > 0 {
        println!("skipped {} malformed lines", t.bad_lines);
    }
}
