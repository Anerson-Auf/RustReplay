use anyhow::{Result, ensure};
use std::{collections::VecDeque, io::Write, sync::Arc};

pub const PACKET: usize = 188;
const CLOCK: u64 = 90_000;
const MASK: u64 = (1 << 33) - 1;
const LIMIT: usize = 256 * 1024 * 1024;
type Block = Arc<Vec<u8>>;

struct Group {
    pts: u64,
    data: Block,
}

pub struct Clip(Vec<Block>);

impl Clip {
    pub fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        for block in &self.0 {
            out.write_all(block)?;
        }
        Ok(())
    }
}

pub struct Buffer {
    window: u64,
    groups: VecDeque<Group>,
    bytes: usize,
    tables: [[u8; PACKET]; 2],
    end: Option<u64>,
    complete: usize,
}

fn elapsed(start: u64, end: u64) -> u64 {
    end.wrapping_sub(start) & MASK
}

fn video_pts(packet: &[u8]) -> Result<u64> {
    let offset = if packet[3] & 0x20 == 0 {
        4
    } else {
        5 + packet[4] as usize
    };
    ensure!(offset + 14 <= PACKET, "Неполный заголовок PES");
    let pes = &packet[offset..];
    ensure!(
        pes[..3] == [0, 0, 1] && pes[7] & 128 != 0,
        "Нет времени кадра"
    );
    let p = &pes[9..];
    Ok(((p[0] as u64 & 14) << 29)
        | ((p[1] as u64) << 22)
        | ((p[2] as u64 & 254) << 14)
        | ((p[3] as u64) << 7)
        | (p[4] as u64 >> 1))
}

impl Buffer {
    pub fn new(seconds: u32) -> Self {
        Self {
            window: u64::from(seconds) * CLOCK,
            groups: VecDeque::new(),
            bytes: 0,
            tables: [[0; PACKET]; 2],
            end: None,
            complete: 0,
        }
    }

    pub fn push(&mut self, data: &[u8]) -> Result<()> {
        let (packets, rest) = data.as_chunks::<PACKET>();
        ensure!(rest.is_empty(), "Оборванный пакет MPEG-TS");
        for p in packets {
            ensure!(p[0] == 0x47, "Неверная сигнатура MPEG-TS");
            let pid = u16::from_be_bytes([p[1], p[2]]) & 0x1fff;
            if pid == 0 || pid == 4096 {
                self.tables[usize::from(pid != 0)].copy_from_slice(p);
            }
            if pid == 256 && p[1] & 0x40 != 0 {
                let pts = video_pts(p)?;
                self.end = Some(pts);
                self.complete = self.groups.back().map_or(0, |g| g.data.len());
                if p[3] & 0x20 != 0 && p[4] > 0 && p[5] & 0x40 != 0 {
                    if let Some(last) = self.groups.back_mut() {
                        Arc::get_mut(&mut last.data).unwrap().shrink_to_fit();
                    }
                    self.groups.push_back(Group {
                        pts,
                        data: Arc::default(),
                    });
                    self.complete = 0;
                }
                while self
                    .groups
                    .get(1)
                    .is_some_and(|g| elapsed(g.pts, pts) >= self.window)
                {
                    self.evict();
                }
            }
            if let Some(group) = self.groups.back_mut() {
                Arc::get_mut(&mut group.data).unwrap().extend_from_slice(p);
                self.bytes += PACKET;
                if self.bytes > LIMIT {
                    ensure!(self.groups.len() > 1, "Ключевые кадры отсутствуют");
                    self.evict();
                }
            }
        }
        Ok(())
    }

    fn evict(&mut self) {
        self.bytes -= self.groups.pop_front().unwrap().data.len();
    }

    pub fn stats(&self) -> (f32, usize) {
        let ticks = self
            .groups
            .front()
            .map_or(0, |g| elapsed(g.pts, self.end.unwrap()));
        (ticks as f32 / CLOCK as f32, self.bytes)
    }

    pub fn snapshot(&self) -> Result<Clip> {
        ensure!(
            self.stats().0 >= 0.5 && self.tables.iter().all(|t| t[0] == 0x47),
            "Подождите первый ключевой кадр"
        );
        let mut blocks = Vec::with_capacity(self.groups.len() + 1);
        blocks.push(Arc::new(self.tables.concat()));
        // Only the open GOP can still change. End it before the unfinished PES.
        for group in self.groups.iter().take(self.groups.len() - 1) {
            blocks.push(group.data.clone());
        }
        if self.complete > 0 {
            blocks.push(Arc::new(
                self.groups.back().unwrap().data[..self.complete].to_vec(),
            ));
        }
        Ok(Clip(blocks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(pid: u16, pts: u64, key: bool) -> [u8; PACKET] {
        let mut p = [0; PACKET];
        p[0] = 0x47;
        p[1] = 0x40 | (pid >> 8) as u8;
        p[2] = pid as u8;
        p[3] = 0x30;
        p[4] = 1;
        p[5] = if key { 64 } else { 0 };
        p[8] = 1;
        p[13] = 128;
        p[15..20].copy_from_slice(&[
            ((pts >> 29) as u8 & 14) | 33,
            (pts >> 22) as u8,
            (pts >> 14) as u8 | 1,
            (pts >> 7) as u8,
            (pts << 1) as u8 | 1,
        ]);
        p
    }
    #[test]
    fn snapshot_survives_eviction_and_pts_wrap() {
        let mut ring = Buffer::new(2);
        for pid in [0, 4096] {
            ring.push(&packet(pid, 0, false)).unwrap();
        }
        let start = MASK - CLOCK;
        for i in 0..=7 {
            ring.push(&packet(256, start + i * CLOCK / 2, i % 2 == 0))
                .unwrap();
        }
        assert_eq!(ring.stats(), (2.5, 6 * PACKET));
        let clip = ring.snapshot().unwrap();
        for i in 4..10 {
            ring.push(&packet(256, start + i * CLOCK, true)).unwrap();
        }
        let mut data = vec![];
        clip.write(&mut data).unwrap();
        assert_eq!(data.len(), 7 * PACKET);
        assert_eq!(&data[2 * PACKET..3 * PACKET], &packet(256, MASK, true));
        assert_eq!(ring.stats().0, 2.);
    }

    #[test]
    fn rejects_broken_packets_and_partial_start() {
        let mut ring = Buffer::new(15);
        assert!(ring.push(&[0; PACKET]).is_err());
        assert!(ring.push(&[0x47]).is_err());
        ring.push(&packet(256, 0, false)).unwrap();
        assert!(ring.snapshot().is_err());
        assert_eq!(ring.stats().1, 0);
    }
}
