//! Validation of settings coming from the UI. The recorder reads the same file, so
//! out-of-range values must never reach disk.

use clipper_core::config::{Config, Hotkey};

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

/// Empty means the default folder. Anything else must be a full path, since the recorder and
/// the window may not share a working folder.
fn clean_dir(new: &str, old: &str) -> String {
    let new = new.trim();
    let ok = new.len() <= 512
        && !new.chars().any(char::is_control)
        && std::path::Path::new(new).is_absolute();
    if new.is_empty() {
        String::new()
    } else if ok {
        new.to_string()
    } else {
        old.to_string()
    }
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
    // A device path, not typed text: only refuse what could not be one.
    if c.capture_screen.len() > 512 || c.capture_screen.chars().any(char::is_control) {
        c.capture_screen = previous.capture_screen.clone();
    }
    // An endpoint id, not typed text: only refuse what could not be one.
    if c.mic_device.len() > 512 || c.mic_device.chars().any(char::is_control) {
        c.mic_device = previous.mic_device.clone();
    }
    c.clips_dir = clean_dir(&c.clips_dir, &previous.clips_dir);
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
    fn the_clip_folder_must_be_a_full_path_or_empty() {
        assert_eq!(clean_dir("", r"D:\Old"), "");
        assert_eq!(clean_dir(r"  D:\Clips  ", ""), r"D:\Clips");
        assert_eq!(clean_dir("clips", r"D:\Old"), r"D:\Old");
        assert_eq!(clean_dir("D:\\a\nb", r"D:\Old"), r"D:\Old");
    }

    #[test]
    fn clamps_and_cleans() {
        let prev = Config::default();
        let mut c = prev.clone();
        c.sensitivity = 7.0;
        c.library_cap_gb = f32::NAN;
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
        assert_eq!(s.save_hotkey, prev.save_hotkey);
        assert_eq!(s.ignored, ["foo.exe"]);
        assert_eq!(s.phrases.len(), 1);
        assert_eq!(s.phrases[0].text, "clip that");
    }
}
