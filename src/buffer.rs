use crate::locale::tr;
use anyhow::{Result, ensure};
use std::{
    collections::VecDeque,
    fs::File,
    io::{Seek, Write},
    path::PathBuf,
    sync::Arc,
};

use crate::mp4::Fragment;
const CLOCK: u64 = 90_000;

#[derive(Clone)]
enum Block {
    Memory(Arc<Vec<u8>>),
    Disk(Arc<File>, usize),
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
            *self = Self::Disk(Arc::new(file), data.len());
        } else {
            data.shrink_to_fit();
        }
        Ok(())
    }
}

struct Group {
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
                Block::Disk(file, _) => {
                    let mut reader = &**file;
                    reader.rewind()?;
                    std::io::copy(&mut reader, out)?;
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

    init: Arc<Vec<u8>>,
    end: u64,
    audio: Option<u64>,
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
            init: Arc::default(),
            end: 0,
            audio: None,
            recording: None,
        }
    }

    pub fn push(&mut self, info: Option<Fragment>, bytes: &[u8]) -> Result<()> {
        if let Some(record) = &mut self.recording {
            record.append(bytes)?;
            if let Some(info) = info {
                if let Some(end) = info.end {
                    self.end = end;
                }
                if info.audio.is_some() {
                    self.audio = info.audio;
                }
                self.bytes = record.len as usize;
            }
            return Ok(());
        }
        let Some(info) = info else {
            self.init = Arc::new(bytes.to_vec());
            return Ok(());
        };
        if let Some(end) = info.end {
            self.end = end;
        }
        if info.audio.is_some() {
            self.audio = info.audio;
        }
        if info.key {
            if let Some(last) = self.groups.back_mut() {
                if let Some(dir) = &self.dir {
                    crate::config::check_space(dir, last.data.len() as u64 + 16 * 1024 * 1024)?;
                }
                last.data.seal(&self.dir, &mut self.spare)?;
            }
            self.groups.push_back(Group {
                pts: info.start.unwrap(),
                data: Block::Memory(Arc::default()),
            });
        }
        if let Some(group) = self.groups.back_mut() {
            group.data.open().extend_from_slice(bytes);
            self.bytes += bytes.len();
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
            self.spare = Arc::into_inner(file);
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
        self.audio.map(|end| (end as i64 - self.end as i64) / 90)
    }

    pub fn snapshot(&self, seconds: u32) -> Result<Clip> {
        ensure!(
            self.stats().0 >= 0.5 && !self.init.is_empty(),
            tr(
                "Waiting for the first keyframe",
                "Подождите первый ключевой кадр"
            )
        );
        let target = self.end.saturating_sub(u64::from(seconds) * CLOCK);
        let start = self
            .groups
            .iter()
            .rposition(|g| g.pts <= target)
            .unwrap_or(0);
        let length = self.end.saturating_sub(self.groups[start].pts) as f32 / CLOCK as f32;
        let mut blocks = Vec::with_capacity(self.groups.len() - start + 1);
        blocks.push(Block::Memory(self.init.clone()));
        blocks.extend(
            self.groups
                .range(start..self.groups.len() - 1)
                .map(|g| g.data.clone()),
        );
        if let Block::Memory(open) = &self.groups.back().unwrap().data {
            blocks.push(Block::Memory(Arc::new((**open).clone())));
        }
        Ok(Clip(blocks, length))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                        audio: Some((i + 1) * CLOCK + 900),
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
