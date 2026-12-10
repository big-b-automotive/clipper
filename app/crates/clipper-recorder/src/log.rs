//! File logging with a size cap. The release build has no console, so this is the only
//! place diagnostics go.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::Arc,
};
use tracing_subscriber::fmt::MakeWriter;

const MAX_BYTES: u64 = 1 << 20;

struct Inner {
    path: PathBuf,
    file: Option<File>,
    written: u64,
}

#[derive(Clone)]
pub struct CappedLog(Arc<parking_lot::Mutex<Inner>>);

impl CappedLog {
    pub fn open(path: PathBuf) -> Self {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let written = std::fs::metadata(&path).map_or(0, |m| m.len());
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();
        Self(Arc::new(parking_lot::Mutex::new(Inner {
            path,
            file,
            written,
        })))
    }
}

impl Inner {
    fn rotate(&mut self) {
        // One previous generation is enough to debug a crash and bounds disk use at 2 MB.
        self.file = None;
        let old = self.path.with_extension("log.old");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&self.path, &old);
        self.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .ok();
        self.written = 0;
    }
}

pub struct Writer(CappedLog);

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut g = (self.0).0.lock();
        if g.written > MAX_BYTES {
            g.rotate();
        }
        if let Some(f) = g.file.as_mut() {
            f.write_all(buf)?;
            g.written += buf.len() as u64;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(f) = (self.0).0.lock().file.as_mut() {
            f.flush()?;
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for CappedLog {
    type Writer = Writer;
    fn make_writer(&'a self) -> Writer {
        Writer(self.clone())
    }
}

pub fn init() {
    let log = CappedLog::open(clipper_core::paths::data_dir().join("recorder.log"));
    let filter = tracing_subscriber::EnvFilter::try_from_env("CLIPPER_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_writer(log)
        .with_ansi(false)
        .with_env_filter(filter)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_when_over_the_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = CappedLog::open(dir.path().join("x.log"));
        let mut w = Writer(log.clone());
        let chunk = vec![b'a'; 512 * 1024];
        for _ in 0..4 {
            w.write_all(&chunk).expect("write");
        }
        assert!(dir.path().join("x.log.old").exists());
        assert!(
            std::fs::metadata(dir.path().join("x.log"))
                .expect("meta")
                .len()
                <= MAX_BYTES + 1
        );
    }
}
