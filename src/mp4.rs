use crate::locale::tr;
use anyhow::{Context, Result, ensure};
use std::io::{BufReader, Read};

const MAX_BOX: usize = 32 * 1024 * 1024;
const VIDEO_HZ: u64 = 90_000;
const AUDIO_HZ: u64 = 48_000;
// FFmpeg maps video to track 1, then the mix and up to three isolated sources.
pub type AudioEnds = [Option<u64>; 4];

fn invalid() -> &'static str {
    tr("Invalid MP4 fragment", "Повреждён фрагмент MP4")
}

fn word(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(
        data.get(at..at + 4).context(invalid())?.try_into()?,
    ))
}

fn boxes(mut data: &[u8]) -> impl Iterator<Item = Result<(&[u8], &[u8])>> {
    std::iter::from_fn(move || {
        if data.is_empty() {
            return None;
        }
        let size = word(data, 0).unwrap_or(0) as usize;
        if !(8..=data.len()).contains(&size) {
            data = &[];
            return Some(Err(anyhow::anyhow!(invalid())));
        }
        let (current, rest) = data.split_at(size);
        data = rest;
        Some(Ok((&current[4..8], &current[8..])))
    })
}

#[derive(Default, Debug)]
pub struct Fragment {
    pub key: bool,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub audio: AudioEnds,
}

fn track(data: &[u8], info: &mut Fragment) -> Result<()> {
    let (mut id, mut duration, mut flags) = (0, 0, 0);
    let mut time = None;
    for item in boxes(data) {
        let (kind, body) = item?;
        let bits = word(body, 0)?;
        match kind {
            b"tfhd" => {
                id = word(body, 4)?;
                let mut pos = 8 + 8 * (bits & 1) as usize + 4 * usize::from(bits & 2 != 0);
                if bits & 8 != 0 {
                    duration = word(body, pos)?;
                    pos += 4;
                }
                if bits & 16 != 0 {
                    pos += 4;
                }
                if bits & 32 != 0 {
                    flags = word(body, pos)?;
                }
            }
            b"tfdt" => {
                time = Some(if bits >> 24 == 1 {
                    u64::from_be_bytes(body.get(4..12).context(invalid())?.try_into()?)
                } else {
                    u64::from(word(body, 4)?)
                })
            }
            b"trun" => {
                let start = time.context(invalid())?;
                let count = word(body, 4)? as usize;
                ensure!(id > 0 && count <= 65536, invalid());
                if count == 0 {
                    continue;
                }
                let mut pos = 8 + 4 * (bits & 1) as usize;
                let mut first = flags;
                if bits & 4 != 0 {
                    first = word(body, pos)?;
                    pos += 4;
                }
                if bits & 0x400 != 0 {
                    first = word(body, pos + 4 * (bits & 0x300).count_ones() as usize)?;
                }
                let stride = 4 * (bits & 0xf00).count_ones() as usize;
                ensure!(pos + count * stride <= body.len(), invalid());
                let mut ticks = duration as u64 * count as u64;
                if bits & 256 != 0 {
                    ticks = 0;
                    for i in 0..count {
                        ticks += word(body, pos + i * stride)? as u64;
                    }
                }
                let end = start.checked_add(ticks).context(invalid())?;
                time = Some(end);
                if id == 1 {
                    if info.start.is_none() {
                        info.key = first & 0x10000 == 0;
                        info.start = Some(start);
                    }
                    info.end = Some(end);
                } else {
                    let slot = info.audio.get_mut((id - 2) as usize).context(invalid())?;
                    *slot = Some(end.saturating_mul(VIDEO_HZ) / AUDIO_HZ);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn read(
    input: impl Read,
    mut consume: impl FnMut(Option<Fragment>, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut reader = BufReader::with_capacity(64 * 1024, input);
    let mut bytes = Vec::new();
    let mut fragment = None;
    let mut ready = false;
    let mut header = [0; 8];
    while reader.read(&mut header[..1])? != 0 {
        reader.read_exact(&mut header[1..])?;
        let size = word(&header, 0)? as usize;
        ensure!(
            (8..=MAX_BOX).contains(&size) && bytes.len() + size <= MAX_BOX,
            invalid()
        );
        bytes.extend_from_slice(&header);
        let pos = bytes.len();
        bytes.resize(pos + size - 8, 0);
        reader.read_exact(&mut bytes[pos..])?;
        match &header[4..] {
            b"ftyp" if !ready => continue,
            b"moov" if !ready => {
                ready = true;
                consume(None, &bytes)?;
            }
            b"moof" if ready && fragment.is_none() => {
                let mut info = Fragment::default();
                for item in boxes(&bytes[pos..]) {
                    let (kind, body) = item?;
                    if kind == b"traf" {
                        track(body, &mut info)?;
                    }
                }
                fragment = Some(info);
                continue;
            }
            b"mdat" if fragment.is_some() => consume(fragment.take(), &bytes)?,
            _ => anyhow::bail!(invalid()),
        }
        bytes.clear();
    }
    ensure!(ready && bytes.is_empty(), invalid());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio_track(id: u32, end: u32) -> Vec<u8> {
        let mut data = vec![];
        for (kind, words) in [
            (b"tfhd", &[8, id, 1024][..]),
            (b"tfdt", &[0, end - 1024][..]),
            (b"trun", &[0, 1][..]),
        ] {
            data.extend_from_slice(&(8 + words.len() as u32 * 4).to_be_bytes());
            data.extend_from_slice(kind);
            for word in words {
                data.extend_from_slice(&word.to_be_bytes());
            }
        }
        data
    }

    #[test]
    fn an_aligned_last_track_cannot_hide_a_lagging_mix() -> Result<()> {
        let mut ring = crate::buffer::Buffer::new(15, 4096, None);
        let mut fragment = Fragment {
            key: true,
            start: Some(0),
            end: Some(VIDEO_HZ),
            ..Default::default()
        };
        track(&audio_track(2, 38_400), &mut fragment)?;
        for id in 3..=5 {
            track(&audio_track(id, 48_000), &mut fragment)?;
        }
        ring.push(Some(fragment), b"first")?;
        assert_eq!(ring.drift(), Some(-200));
        let mut next = Fragment {
            start: Some(VIDEO_HZ),
            end: Some(2 * VIDEO_HZ),
            ..Default::default()
        };
        for id in 3..=5 {
            track(&audio_track(id, 96_000), &mut next)?;
        }
        ring.push(Some(next), b"next")?;
        assert_eq!(ring.drift(), Some(-1200));
        Ok(())
    }

    #[test]
    fn rejects_truncated_and_oversized_boxes() {
        for data in [
            b"\x7f\0\0\0mdat".as_slice(),
            b"\0\0\0\x10moov",
            b"\0\0\0\x08ftyp",
            b"\0\0",
        ] {
            assert!(super::read(data, |_, _| Ok(())).is_err());
        }
    }
}
