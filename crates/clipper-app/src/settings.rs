//! Validation of settings coming from the UI. The recorder reads the same file, so
//! out-of-range values must never reach disk.

use clipper_core::config::{Config, Hotkey};

/// The keyword model needs an ONNX file and its token list; any other file is not a usable model.
/// Looks one folder deep because model archives usually unpack into a subfolder.
pub fn kws_installed(dir: &std::path::Path) -> bool {
    fn has(dir: &std::path::Path) -> (bool, bool) {
        let mut onnx = false;
        let mut tokens = false;
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                onnx |= name.ends_with(".onnx");
                tokens |= name == "tokens.txt";
            }
        }
        (onnx, tokens)
    }
    let (mut onnx, mut tokens) = has(dir);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten().filter(|e| e.path().is_dir()) {
            let (o, t) = has(&e.path());
            if o && t {
                return true;
            }
            onnx |= o;
            tokens |= t;
        }
    }
    onnx && tokens
}

const MAX_LIST: usize = 64;
const MAX_TEXT: usize = 80;

fn clean_list(v: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in v {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        let s = s.trim().to_lowercase();
        if !s.is_empty() && s.len() <= MAX_TEXT && !out.contains(&s) {
            out.push(s);
        }
        if out.len() >= MAX_LIST {
            break;
        }
    }
    out
}

fn clean_hotkey(new: Hotkey, old: Hotkey) -> Hotkey {
    // vk 0 or a bare modifier-only chord could never fire; keep what worked.
    if new.vk == 0 || new.vk > 0xFE {
        old
    } else {
        new
    }
}

pub fn sanitize(mut c: Config, previous: &Config) -> Config {
    c.sensitivity = if c.sensitivity.is_finite() {
        c.sensitivity.clamp(0.0, 1.0)
    } else {
        previous.sensitivity
    };
    c.library_cap_gb = if c.library_cap_gb.is_finite() {
        c.library_cap_gb.clamp(0.0, 10_000.0)
    } else {
        previous.library_cap_gb
    };
    c.expire_days = c.expire_days.min(3650);
    c.save_hotkey = clean_hotkey(c.save_hotkey, previous.save_hotkey);
    c.mark_hotkey = clean_hotkey(c.mark_hotkey, previous.mark_hotkey);
    c.chat_apps = clean_list(&c.chat_apps);
    c.games = clean_list(&c.games);
    c.ignored = clean_list(&c.ignored);
    let mut seen: Vec<String> = Vec::new();
    c.phrases.retain_mut(|p| {
        p.text = p
            .text
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .to_lowercase();
        let ok = !p.text.is_empty() && p.text.len() <= MAX_TEXT && !seen.contains(&p.text);
        if ok {
            seen.push(p.text.clone());
        }
        ok
    });
    c.phrases.truncate(MAX_LIST);
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipper_core::{config::Phrase, types::PhraseRole};

    #[test]
    fn kws_needs_onnx_and_tokens() {
        let d = tempfile::tempdir().unwrap();
        assert!(!kws_installed(d.path()));
        std::fs::write(d.path().join("readme.txt"), b"x").unwrap();
        std::fs::write(d.path().join("encoder.onnx"), b"x").unwrap();
        assert!(!kws_installed(d.path()));
        std::fs::write(d.path().join("tokens.txt"), b"x").unwrap();
        assert!(kws_installed(d.path()));
        assert!(!kws_installed(&d.path().join("missing")));
    }

    #[test]
    fn clamps_and_cleans() {
        let prev = Config::default();
        let mut c = prev.clone();
        c.sensitivity = 7.0;
        c.library_cap_gb = f32::NAN;
        c.expire_days = 999_999;
        c.save_hotkey.vk = 0;
        c.ignored = vec![" Foo.EXE ".into(), "foo.exe".into(), "".into()];
        c.phrases = vec![
            Phrase {
                text: " Clip That ".into(),
                role: PhraseRole::ClipIt,
            },
            Phrase {
                text: "clip that".into(),
                role: PhraseRole::HeadsUp,
            },
            Phrase {
                text: "  ".into(),
                role: PhraseRole::HeadsUp,
            },
        ];
        let s = sanitize(c, &prev);
        assert_eq!(s.sensitivity, 1.0);
        assert_eq!(s.library_cap_gb, prev.library_cap_gb);
        assert_eq!(s.expire_days, 3650);
        assert_eq!(s.save_hotkey, prev.save_hotkey);
        assert_eq!(s.ignored, ["foo.exe"]);
        assert_eq!(s.phrases.len(), 1);
        assert_eq!(s.phrases[0].text, "clip that");
    }
}
