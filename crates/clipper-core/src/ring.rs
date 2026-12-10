use crate::types::SECOND;
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, Debug)]
pub struct Chunk {
    /// Start time.
    pub t: i64,
    /// Video keyframe. Always true for audio.
    pub key: bool,
    pub data: Arc<[u8]>,
}

/// Where a spilled chunk lives. Chunks are appended in time order, and segments
/// are numbered in creation order.
struct Spilled {
    t: i64,
    key: bool,
    seg: u64,
    off: u64,
    len: usize,
}

/// One temp file. Deleted as soon as every chunk in it has been pruned, so disk
/// use stays bounded without ever copying data.
struct Segment {
    id: u64,
    file: File,
    path: PathBuf,
    len: u64,
}

/// Time-ordered buffer. The newest `RAM_US` stays in memory; anything older,
/// up to the retention, is in a temp file that is deleted on drop.
pub struct SpillRing {
    spill_dir: PathBuf,
    retention: i64,
    ram: VecDeque<Chunk>,
    disk: VecDeque<Spilled>,
    segments: VecDeque<Segment>,
    next_seg: u64,
    newest: i64,
    /// Set after an I/O error so a full or missing disk cannot make every push fail.
    spill_failed: bool,
    /// A new segment starts once the newest one reaches this size.
    segment_bytes: u64,
}

pub const RAM_US: i64 = 60 * SECOND;
pub const MAX_RETENTION_US: i64 = 180 * SECOND;

static FILE_SEQ: AtomicU64 = AtomicU64::new(0);

impl SpillRing {
    /// `spill_dir` is only touched if retention exceeds `RAM_US`.
    pub fn new(spill_dir: PathBuf) -> Self {
        Self {
            spill_dir,
            retention: RAM_US,
            ram: VecDeque::new(),
            disk: VecDeque::new(),
            segments: VecDeque::new(),
            next_seg: 0,
            newest: i64::MIN,
            spill_failed: false,
            segment_bytes: 32 << 20,
        }
    }

    /// Clamped to RAM_US..=MAX_RETENTION_US.
    pub fn set_retention(&mut self, us: i64) {
        let us = us.clamp(RAM_US, MAX_RETENTION_US);
        if us == self.retention {
            return;
        }
        self.retention = us;
        self.spill_failed = false;
        self.prune();
        if us <= RAM_US {
            self.pull_back_from_disk();
        }
        self.maintain();
    }

    pub fn push(&mut self, chunk: Chunk) {
        self.newest = self.newest.max(chunk.t);
        self.ram.push_back(chunk);
        self.maintain();
    }

    /// Chunks covering start..=end, beginning at the last keyframe at or before `start`
    /// (or the earliest keyframe available).
    pub fn snapshot(&self, start: i64, end: i64) -> io::Result<Vec<Chunk>> {
        let meta = || {
            self.disk
                .iter()
                .map(|d| (d.t, d.key))
                .chain(self.ram.iter().map(|c| (c.t, c.key)))
        };
        let mut first_key = None;
        let mut from = None;
        for (i, (t, key)) in meta().enumerate() {
            if key {
                first_key.get_or_insert(i);
                if t <= start {
                    from = Some(i);
                }
            }
        }
        let Some(from) = from.or(first_key) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for i in from..self.disk.len() + self.ram.len() {
            if let Some(d) = self.disk.get(i) {
                if d.t > end {
                    break;
                }
                out.push(Chunk {
                    t: d.t,
                    key: d.key,
                    data: self.read_disk(d)?.into(),
                });
            } else if let Some(c) = self.ram.get(i - self.disk.len()) {
                if c.t > end {
                    break;
                }
                out.push(c.clone());
            }
        }
        Ok(out)
    }

    pub fn clear(&mut self) {
        self.ram.clear();
        self.drop_disk();
        self.newest = i64::MIN;
        self.spill_failed = false;
    }

    fn effective_retention(&self) -> i64 {
        if self.spill_failed {
            RAM_US
        } else {
            self.retention
        }
    }

    fn maintain(&mut self) {
        self.prune();
        self.spill();
        self.reap_segments();
    }

    /// Drops everything before the last keyframe at or before the retention
    /// cutoff: that keyframe is needed to decode the oldest retained instant.
    fn prune(&mut self) {
        if self.newest == i64::MIN {
            return;
        }
        let cutoff = self.newest - self.effective_retention();
        let ram_end = self.ram.partition_point(|c| c.t <= cutoff);
        if let Some(i) = self.ram.range(..ram_end).rposition(|c| c.key) {
            self.drop_disk();
            self.ram.drain(..i);
            return;
        }
        let disk_end = self.disk.partition_point(|d| d.t <= cutoff);
        if let Some(i) = self.disk.range(..disk_end).rposition(|d| d.key) {
            self.disk.drain(..i);
        }
    }

    fn spill(&mut self) {
        if self.effective_retention() <= RAM_US || self.newest == i64::MIN {
            return;
        }
        let ram_cutoff = self.newest - RAM_US;
        while self.ram.front().is_some_and(|c| c.t < ram_cutoff) {
            let Some(c) = self.ram.pop_front() else { break };
            if self.write_disk(&c).is_err() {
                self.fail();
                return;
            }
        }
    }

    fn fail(&mut self) {
        tracing::warn!("replay buffer spill failed; keeping only the newest 60 s");
        self.spill_failed = true;
        self.drop_disk();
        self.prune();
    }

    fn write_disk(&mut self, c: &Chunk) -> io::Result<()> {
        if self
            .segments
            .back()
            .is_none_or(|g| g.len >= self.segment_bytes)
        {
            std::fs::create_dir_all(&self.spill_dir)?;
            let id = self.next_seg;
            let path = self.spill_dir.join(format!(
                "ring-{}-{}.spill",
                std::process::id(),
                FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)?;
            self.next_seg += 1;
            self.segments.push_back(Segment {
                id,
                file,
                path,
                len: 0,
            });
        }
        let Some(seg) = self.segments.back_mut() else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let mut f = &seg.file;
        f.seek(SeekFrom::Start(seg.len))?;
        f.write_all(&c.data)?;
        self.disk.push_back(Spilled {
            t: c.t,
            key: c.key,
            seg: seg.id,
            off: seg.len,
            len: c.data.len(),
        });
        seg.len += c.data.len() as u64;
        Ok(())
    }

    fn read_disk(&self, d: &Spilled) -> io::Result<Vec<u8>> {
        let seg = self
            .segments
            .iter()
            .find(|g| g.id == d.seg)
            .ok_or(io::ErrorKind::NotFound)?;
        let mut f = &seg.file;
        f.seek(SeekFrom::Start(d.off))?;
        let mut buf = vec![0; d.len];
        f.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Deletes segments older than the oldest chunk still indexed.
    fn reap_segments(&mut self) {
        let oldest = self.disk.front().map(|d| d.seg);
        while self
            .segments
            .front()
            .is_some_and(|g| oldest.is_none_or(|o| g.id < o))
        {
            if let Some(g) = self.segments.pop_front() {
                drop(g.file);
                let _ = std::fs::remove_file(g.path);
            }
        }
    }

    /// Retention fell back to RAM-only: the keyframe that pruning kept may still be on disk.
    fn pull_back_from_disk(&mut self) {
        let mut restored = Vec::new();
        for d in &self.disk {
            match self.read_disk(d) {
                Ok(data) => restored.push(Chunk {
                    t: d.t,
                    key: d.key,
                    data: data.into(),
                }),
                Err(_) => {
                    restored.clear();
                    break;
                }
            }
        }
        for c in restored.into_iter().rev() {
            self.ram.push_front(c);
        }
        self.drop_disk();
    }

    fn drop_disk(&mut self) {
        self.disk.clear();
        self.reap_segments();
    }
}

impl Drop for SpillRing {
    fn drop(&mut self) {
        self.drop_disk();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(t_s: i64, key: bool) -> Chunk {
        Chunk {
            t: t_s * SECOND,
            key,
            data: t_s.to_le_bytes().to_vec().into(),
        }
    }

    fn files(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |d| d.count())
    }

    /// One chunk per second, keyframe every 2 s.
    fn fill(ring: &mut SpillRing, secs: i64) {
        for s in 0..secs {
            ring.push(chunk(s, s % 2 == 0));
        }
    }

    #[test]
    fn short_retention_never_touches_disk() {
        let dir = tempfile::tempdir().unwrap();
        let spill = dir.path().join("spill");
        let mut ring = SpillRing::new(spill.clone());
        fill(&mut ring, 300);
        assert!(!spill.exists());
        // Oldest kept is the keyframe at or before newest - 60 s.
        let all = ring.snapshot(0, 1000 * SECOND).unwrap();
        assert_eq!(all.first().map(|c| c.t), Some(238 * SECOND));
    }

    #[test]
    fn spill_roundtrip_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let mut ring = SpillRing::new(dir.path().to_path_buf());
        ring.set_retention(180 * SECOND);
        fill(&mut ring, 200);
        assert_eq!(files(dir.path()), 1);
        let snap = ring.snapshot(30 * SECOND, 100 * SECOND).unwrap();
        assert_eq!(snap.first().map(|c| c.t), Some(30 * SECOND));
        assert_eq!(snap.last().map(|c| c.t), Some(100 * SECOND));
        for c in &snap {
            assert_eq!(&c.data[..], &(c.t / SECOND).to_le_bytes());
        }
        // Retention drops: file goes, the decode keyframe stays reachable.
        ring.set_retention(60 * SECOND);
        assert_eq!(files(dir.path()), 0);
        let all = ring.snapshot(0, 1000 * SECOND).unwrap();
        assert_eq!(all.first().map(|c| c.t), Some(138 * SECOND));
        assert_eq!(&all[0].data[..], &138i64.to_le_bytes());
        // And drop / clear remove it again.
        ring.set_retention(180 * SECOND);
        fill_from(&mut ring, 200, 300);
        assert_eq!(files(dir.path()), 1);
        ring.clear();
        assert_eq!(files(dir.path()), 0);
        fill_from(&mut ring, 0, 150);
        assert_eq!(files(dir.path()), 1);
        drop(ring);
        assert_eq!(files(dir.path()), 0);
    }

    fn fill_from(ring: &mut SpillRing, from: i64, to: i64) {
        for s in from..to {
            ring.push(chunk(s, s % 2 == 0));
        }
    }

    #[test]
    fn two_rings_share_a_dir() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = SpillRing::new(dir.path().to_path_buf());
        let mut b = SpillRing::new(dir.path().to_path_buf());
        a.set_retention(180 * SECOND);
        b.set_retention(180 * SECOND);
        fill(&mut a, 150);
        fill(&mut b, 150);
        assert_eq!(files(dir.path()), 2);
        drop(a);
        assert_eq!(files(dir.path()), 1);
    }

    #[test]
    fn retention_is_clamped_and_prunes_to_keyframe() {
        let dir = tempfile::tempdir().unwrap();
        let mut ring = SpillRing::new(dir.path().to_path_buf());
        ring.set_retention(1000 * SECOND);
        fill(&mut ring, 400);
        let all = ring.snapshot(0, 1000 * SECOND).unwrap();
        assert_eq!(all.first().map(|c| c.t), Some(218 * SECOND));
    }

    #[test]
    fn snapshot_starts_at_keyframe_before_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut ring = SpillRing::new(dir.path().to_path_buf());
        fill(&mut ring, 20);
        let s = ring.snapshot(7 * SECOND, 10 * SECOND).unwrap();
        assert_eq!(s.first().map(|c| c.t), Some(6 * SECOND));
        assert_eq!(s.last().map(|c| c.t), Some(10 * SECOND));
        // Before everything: earliest keyframe.
        let s = ring.snapshot(-5 * SECOND, SECOND).unwrap();
        assert_eq!(s.first().map(|c| c.t), Some(0));
    }

    fn spill_bytes(dir: &std::path::Path) -> u64 {
        std::fs::read_dir(dir)
            .map(|d| {
                d.flatten()
                    .filter_map(|e| e.metadata().ok())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0)
    }

    #[test]
    fn long_armed_ring_keeps_spill_bounded_and_snapshots_span_segments() {
        let dir = tempfile::tempdir().unwrap();
        let mut ring = SpillRing::new(dir.path().to_path_buf());
        ring.segment_bytes = 200;
        ring.set_retention(180 * SECOND);
        let mut max_bytes = 0;
        let mut max_files = 0;
        for s in 0..3000 {
            ring.push(chunk(s, s % 2 == 0));
            max_bytes = max_bytes.max(spill_bytes(dir.path()));
            max_files = max_files.max(files(dir.path()));
        }
        // About 120 spilled chunks of 8 bytes, plus a keyframe and up to two part segments.
        assert!(max_bytes <= 120 * 8 + 3 * 208, "spill grew to {max_bytes}");
        assert!(max_files >= 3, "test should span several segments");
        let snap = ring.snapshot(2880 * SECOND, 2900 * SECOND).unwrap();
        assert_eq!(snap.len(), 21);
        for c in &snap {
            assert_eq!(&c.data[..], &(c.t / SECOND).to_le_bytes());
        }
        ring.set_retention(60 * SECOND);
        assert_eq!(files(dir.path()), 0);
    }

    #[test]
    fn unwritable_spill_dir_degrades_to_ram() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the directory should be makes create_dir_all fail.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let mut ring = SpillRing::new(blocker.join("sub"));
        ring.set_retention(180 * SECOND);
        fill(&mut ring, 200);
        let all = ring.snapshot(0, 1000 * SECOND).unwrap();
        assert_eq!(all.first().map(|c| c.t), Some(138 * SECOND));
    }
}
