use crate::locale::tr;
use anyhow::{Result, ensure};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::mp4::{AudioEnds, Fragment};
const CLOCK: u64 = 90_000;
pub const MIN_REPLAY_SECONDS: f32 = 0.5;

#[derive(Clone)]
enum Block {
    Memory(Arc<Vec<u8>>),
    Disk(Arc<Mutex<File>>, usize),
}

impl Block {
    fn len(&self) -> usize {
        match self {
            Self::Memory(data) => data.len(),
            Self::Disk(_, len) => *len,
        }
    }
    fn open(&mut self) -> &mut Vec<u8> {
        let Self::Memory(bytes) = self else {
            unreachable!("open group is always in memory")
        };
        Arc::get_mut(bytes).expect("only completed groups are shared")
    }
    fn prefix(&self, len: usize) -> Self {
        match self {
            Self::Memory(bytes) => Self::Memory(Arc::new(bytes[..len].to_vec())),
            Self::Disk(file, _) => Self::Disk(file.clone(), len),
        }
    }
    fn seal(&mut self, dir: &Option<PathBuf>, spare: &mut Option<File>) -> Result<()> {
        let data = self.open();
        if let Some(dir) = dir {
            let mut file = match spare.take() {
                Some(mut file) => {
                    file.rewind()?;
                    file
                }
                None => tempfile::tempfile_in(dir)?,
            };
            file.write_all(data)?;
            file.set_len(data.len() as u64)?;
            *self = Self::Disk(Arc::new(Mutex::new(file)), data.len());
        } else {
            data.shrink_to_fit();
        }
        Ok(())
    }
}

struct Group {
    // A faster encoder may already have sealed the GOP containing the common end.
    fragments: Vec<(u64, usize)>,
    pts: u64,
    data: Block,
}

pub struct Clip(Vec<Block>, pub f32);

impl Clip {
    pub fn bytes(&self) -> u64 {
        self.0.iter().map(|b| b.len() as u64).sum()
    }
    pub fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        for block in &self.0 {
            match block {
                Block::Memory(bytes) => out.write_all(bytes)?,
                Block::Disk(file, len) => {
                    let mut reader = file.lock().unwrap();
                    reader.rewind()?;
                    let mut part = (&mut *reader).take(*len as u64);
                    if io::copy(&mut part, out)? != *len as u64 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
            }
        }
        Ok(())
    }
}

pub struct Buffer {
    dir: Option<PathBuf>,
    spare: Option<File>,
    window: u64,
    limit: usize,
    groups: VecDeque<Group>,
    bytes: usize,
    waiting_bytes: usize,
    init: Arc<Vec<u8>>,
    end: u64,
    audio: AudioEnds,
    pub recording: Option<crate::library::Recording>,
}

impl Buffer {
    pub fn new(seconds: u32, limit: usize, dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            spare: None,
            window: u64::from(seconds) * CLOCK,
            limit,
            groups: VecDeque::new(),
            bytes: 0,
            waiting_bytes: 0,
            init: Arc::default(),
            end: 0,
            audio: AudioEnds::default(),
            recording: None,
        }
    }

    fn advance(&mut self, info: Fragment) {
        self.end = info.end.unwrap_or(self.end);
        for (previous, current) in self.audio.iter_mut().zip(info.audio) {
            if current.is_some() {
                *previous = current;
            }
        }
    }

    pub fn push(&mut self, info: Option<Fragment>, bytes: &[u8]) -> Result<()> {
        if let Some(f) = &info {
            ensure!(
                match (f.start, f.end) {
                    (Some(start), Some(end)) => start >= self.end && end >= start,
                    (None, None) => !f.key,
                    _ => false,
                },
                tr("Invalid MP4 timestamps", "Неверные временные метки MP4")
            );
        }
        if let Some(record) = &mut self.recording {
            record.append(bytes)?;
            if let Some(info) = info {
                self.bytes = record.len as usize;
                self.advance(info);
            }
            return Ok(());
        }
        let Some(info) = info else {
            self.init = Arc::new(bytes.to_vec());
            return Ok(());
        };
        if info.key {
            if let Some(last) = self.groups.back_mut() {
                if let Some(dir) = &self.dir {
                    crate::config::check_space(dir, last.data.len() as u64 + 16 * 1024 * 1024)?;
                }
                last.data.seal(&self.dir, &mut self.spare)?;
            }
            self.groups.push_back(Group {
                pts: info.start.unwrap(),
                fragments: Vec::new(),
                data: Block::Memory(Arc::default()),
            });
        }
        self.advance(info);
        if let Some(group) = self.groups.back_mut() {
            group.data.open().extend_from_slice(bytes);
            group.fragments.push((self.end, group.data.len()));
            self.bytes += bytes.len();
        } else {
            self.waiting_bytes += bytes.len();
            ensure!(
                self.waiting_bytes <= self.limit,
                tr("No keyframes received", "Ключевые кадры отсутствуют")
            );
        }
        while self
            .groups
            .get(1)
            .is_some_and(|g| self.end.saturating_sub(g.pts) >= self.window)
            || self.bytes > self.limit
        {
            ensure!(
                self.groups.len() > 1,
                tr("No keyframes received", "Ключевые кадры отсутствуют")
            );
            self.evict();
        }
        Ok(())
    }

    fn evict(&mut self) {
        let group = self.groups.pop_front().unwrap();
        self.bytes -= group.data.len();
        if let Block::Disk(file, _) = group.data {
            self.spare = Arc::into_inner(file).and_then(|f| f.into_inner().ok());
        }
    }

    pub fn stats(&self) -> (f32, usize) {
        if self.recording.is_some() {
            return (self.end as f32 / CLOCK as f32, self.bytes);
        }
        let ticks = self
            .groups
            .front()
            .map_or(0, |g| self.end.saturating_sub(g.pts));
        (ticks as f32 / CLOCK as f32, self.bytes)
    }

    pub fn drift(&self) -> Option<i64> {
        self.audio
            .iter()
            .flatten()
            .max_by_key(|end| end.abs_diff(self.end))
            .map(|&end| ((i128::from(end) - i128::from(self.end)) / 90) as i64)
    }

    fn ready_start(&self) -> Result<u64> {
        ensure!(
            self.stats().0 >= MIN_REPLAY_SECONDS && !self.init.is_empty(),
            tr(
                "Waiting for the first keyframe",
                "Подождите первый ключевой кадр"
            )
        );
        Ok(self.groups[0].pts)
    }

    pub fn snapshot(&self, seconds: u32) -> Result<Clip> {
        self.ready_start()?;
        let target = self.end.saturating_sub(u64::from(seconds) * CLOCK);
        self.clip(self.keyframe(target), self.end)
    }

    pub fn shared_window(&self, other: &Self) -> Result<(u64, u64)> {
        let earliest = self.ready_start()?.max(other.ready_start()?);
        let end = self.end.min(other.end);
        // A fragment straddling the shared cut cannot be included in the clip.
        let complete = |ring: &Self| {
            ring.groups
                .iter()
                .rev()
                .flat_map(|group| group.fragments.iter().rev())
                .find(|&&(pts, _)| pts <= end)
                .is_some_and(|&(pts, _)| pts.saturating_sub(earliest) >= CLOCK / 2)
        };
        ensure!(
            complete(self) && complete(other),
            tr(
                "Waiting for synchronized frames",
                "Дождитесь синхронизации кадров"
            )
        );
        Ok((earliest, end))
    }

    pub fn snapshot_pair(&self, other: &Self, seconds: u32) -> Result<[Clip; 2]> {
        let (earliest, end) = self.shared_window(other)?;
        let target = end.saturating_sub(u64::from(seconds) * CLOCK).max(earliest);
        let left = self.keyframe(target);
        let right = other.keyframe(target);
        let anchor = self.groups[left].pts.max(other.groups[right].pts);
        Ok([
            self.clip(self.aligned_keyframe(left, anchor, end), end)?,
            other.clip(other.aligned_keyframe(right, anchor, end), end)?,
        ])
    }

    fn keyframe(&self, target: u64) -> usize {
        self.groups
            .iter()
            .rposition(|g| g.pts <= target)
            .unwrap_or(0)
    }

    fn aligned_keyframe(&self, index: usize, anchor: u64, end: u64) -> usize {
        // A variable-rate keyframe just beyond the cut is closer than an entire extra GOP.
        if self.groups.get(index + 1).is_some_and(|next| {
            end.saturating_sub(next.pts) >= CLOCK / 2
                && next.pts.abs_diff(anchor) < self.groups[index].pts.abs_diff(anchor)
        }) {
            index + 1
        } else {
            index
        }
    }

    fn clip(&self, start: usize, end: u64) -> Result<Clip> {
        let mut blocks = Vec::with_capacity(self.groups.len() - start + 1);
        blocks.push(Block::Memory(self.init.clone()));
        let mut stop = self.groups[start].pts;
        for (i, group) in self.groups.iter().enumerate().skip(start) {
            let Some(&(pts, len)) = group.fragments.iter().rev().find(|&&(pts, _)| pts <= end)
            else {
                break;
            };
            stop = pts;
            if i + 1 == self.groups.len() || len < group.data.len() {
                blocks.push(group.data.prefix(len));
                break;
            }
            blocks.push(group.data.clone());
        }
        let ticks = stop.saturating_sub(self.groups[start].pts);
        ensure!(
            ticks >= CLOCK / 2,
            tr(
                "Waiting for synchronized frames",
                "Дождитесь синхронизации кадров"
            )
        );
        Ok(Clip(blocks, ticks as f32 / CLOCK as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(start: u64, end: u64, key: bool) -> Fragment {
        Fragment {
            key,
            start: Some(start),
            end: Some(end),
            audio: AudioEnds::default(),
        }
    }

    #[test]
    fn truncated_disk_group_cannot_silently_shorten_a_clip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut ring = Buffer::new(15, 4096, Some(dir.path().into()));
        ring.push(None, b"init")?;
        ring.push(Some(video(0, CLOCK, true)), b"first")?;
        ring.push(Some(video(CLOCK, 2 * CLOCK, true)), b"next")?;
        let clip = ring.snapshot(2)?;
        let Block::Disk(file, _) = &ring.groups[0].data else {
            panic!("expected sealed group")
        };
        file.lock().unwrap().set_len(0)?;
        assert!(clip.write(&mut Vec::new()).is_err());
        Ok(())
    }

    #[test]
    fn all_shortcuts_use_the_preceding_keyframe_and_available_history() -> Result<()> {
        let mut ring = Buffer::new(600, 4096, None);
        ring.push(None, b"init")?;
        ring.push(Some(video(0, CLOCK / 2, true)), &[0])?;
        assert_eq!(ring.snapshot(300)?.1, 0.5);
        for i in 1..=601 {
            ring.push(
                Some(video(i * CLOCK, i * CLOCK + CLOCK / 2, true)),
                &[i as u8],
            )?;
        }
        for seconds in [15, 60, 300, 600] {
            let clip = ring.snapshot(seconds)?;
            assert_eq!(clip.1, seconds as f32 + 0.5);
            let mut out = vec![];
            clip.write(&mut out)?;
            assert_eq!(out.len(), seconds as usize + 5);
            assert_eq!(out[4], (601 - seconds) as u8);
        }
        Ok(())
    }

    #[test]
    fn shared_cut_survives_disk_rotation_and_release() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut fast = Buffer::new(2, 1024, Some(dir.path().into()));
        let mut slow = Buffer::new(2, 1024, None);
        for ring in [&mut fast, &mut slow] {
            ring.push(None, b"init")?;
            for i in 0..7 {
                ring.push(
                    Some(video(i * CLOCK / 2, (i + 1) * CLOCK / 2, i % 2 == 0)),
                    &[i as u8],
                )?;
            }
        }
        for i in 7..9 {
            fast.push(
                Some(video(i * CLOCK / 2, (i + 1) * CLOCK / 2, i % 2 == 0)),
                &[i as u8],
            )?;
        }
        let clips = slow.snapshot_pair(&fast, 2)?;
        for i in 5..12 {
            fast.push(Some(video(i * CLOCK, (i + 1) * CLOCK, true)), b"later")?;
        }
        assert!(slow.snapshot_pair(&fast, 2).is_err());
        drop((fast, slow));
        for clip in clips {
            assert_eq!(clip.1, 1.5);
            let mut out = vec![];
            clip.write(&mut out)?;
            assert_eq!(out, b"init\x04\x05\x06");
        }
        assert_eq!(dir.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn missing_keyframes_and_backward_timestamps_fail_cleanly() -> Result<()> {
        let mut ring = Buffer::new(15, 4, None);
        ring.push(None, b"init")?;
        ring.push(Some(video(0, CLOCK, false)), b"skip")?;
        assert!(
            ring.push(Some(video(CLOCK, 2 * CLOCK, false)), b"extra")
                .is_err()
        );
        let mut ring = Buffer::new(15, 10, None);
        ring.push(None, b"init")?;
        ring.push(Some(video(CLOCK, 2 * CLOCK, true)), b"ok")?;
        assert!(ring.push(Some(video(0, CLOCK / 2, true)), b"bad").is_err());
        assert_eq!(ring.stats(), (1., 2));
        Ok(())
    }

    #[test]
    fn short_snapshot_survives_ten_minute_eviction() -> Result<()> {
        for disk in [false, true] {
            let dir = tempfile::tempdir()?;
            let mut ring = Buffer::new(
                if disk { 4 } else { 600 },
                2_000_000_000,
                disk.then(|| dir.path().into()),
            );
            ring.push(None, b"init")?;
            assert!(ring.snapshot(2).is_err());
            let mut clip = None;
            for i in 0..700 {
                ring.push(
                    Some(Fragment {
                        key: true,
                        start: Some(i * CLOCK),
                        end: Some((i + 1) * CLOCK),
                        audio: [Some((i + 1) * CLOCK + 900), None, None, None],
                    }),
                    &[i as u8],
                )?;
                if i == 10 {
                    clip = Some(ring.snapshot(2)?);
                }
            }
            assert_eq!(ring.drift(), Some(10));
            assert_eq!(ring.stats().1, if disk { 4 } else { 600 });
            assert!(dir.path().read_dir()?.count() <= 6);
            drop(ring);
            let mut data = vec![];
            clip.unwrap().write(&mut data)?;
            assert_eq!(data, b"init\x09\x0a");
            assert_eq!(dir.path().read_dir()?.count(), 0);
        }
        Ok(())
    }
}
