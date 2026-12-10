use crate::types::*;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// One JSONL line of a developer log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    Session { game_id: String, sensitivity: f32 },
    Frame(FeatureFrame),
    Phrase(PhraseHit),
    Mark { t: i64 },
    Hotkey { t: i64 },
    Clip(ClipRequest),
}

/// Buffered writer; write errors are logged once, never propagated.
pub struct DevLog {
    out: BufWriter<File>,
    failed: bool,
}

impl DevLog {
    pub fn create(game_id: &str, sensitivity: f32) -> std::io::Result<(Self, PathBuf)> {
        Self::create_in(&crate::paths::devlog_dir(), game_id, sensitivity)
    }

    /// Like `create`, in a chosen directory.
    pub fn create_in(
        dir: &Path,
        game_id: &str,
        sensitivity: f32,
    ) -> std::io::Result<(Self, PathBuf)> {
        std::fs::create_dir_all(dir)?;
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let safe: String = game_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        // Two sessions can start in the same millisecond; never overwrite a log.
        for n in 0u32.. {
            let name = if n == 0 {
                format!("{millis}-{safe}.jsonl")
            } else {
                format!("{millis}-{safe}-{n}.jsonl")
            };
            let path = dir.join(name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    let mut log = Self {
                        out: BufWriter::new(file),
                        failed: false,
                    };
                    log.write(&Entry::Session {
                        game_id: game_id.to_string(),
                        sensitivity,
                    });
                    return Ok((log, path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }

    pub fn write(&mut self, entry: &Entry) {
        let result = serde_json::to_writer(&mut self.out, entry)
            .map_err(std::io::Error::from)
            .and_then(|()| self.out.write_all(b"\n"))
            // Frames arrive 4 times a second and may be buffered; everything else is
            // rare and is what you want on disk if the process dies.
            .and_then(|()| match entry {
                Entry::Frame(_) => Ok(()),
                _ => self.out.flush(),
            });
        if let Err(e) = result
            && !self.failed
        {
            self.failed = true;
            tracing::warn!("developer log write failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_session_then_entries_as_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let (mut log, path) = DevLog::create_in(dir.path(), "My Game.exe", 0.5).unwrap();
        log.write(&Entry::Frame(FeatureFrame {
            t: 250_000,
            focused: true,
            ..Default::default()
        }));
        log.write(&Entry::Mark { t: 5 });
        drop(log);
        assert!(path.starts_with(dir.path()));
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("My_Game_exe")
        );
        let text = std::fs::read_to_string(path).unwrap();
        let entries: Vec<Entry> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(entries.len(), 3);
        assert!(matches!(&entries[0], Entry::Session { game_id, .. } if game_id == "My Game.exe"));
        assert_eq!(entries[2], Entry::Mark { t: 5 });
    }

    #[test]
    fn same_millisecond_sessions_do_not_collide() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..20)
            .map(|_| DevLog::create_in(dir.path(), "g", 0.5).unwrap().1)
            .collect();
        let unique: std::collections::BTreeSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), 20);
    }
}
