use serde::{Deserialize, Serialize};
use std::{
    f32::consts::TAU,
    ptr::null_mut,
    sync::mpsc::{self, Sender},
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_MEMORY, SND_NODEFAULT, SND_SYNC},
    core::w,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Started,
    Stopped,
    Saved,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Filter {
    #[default]
    All,
    Saves,
    Replay,
}

impl Filter {
    pub fn allows(self, cue: Cue) -> bool {
        match self {
            Self::All => true,
            Self::Saves => cue == Cue::Saved,
            Self::Replay => cue != Cue::Saved,
        }
    }
}

const RATE: u32 = 48_000;

fn silence(wav: &mut Vec<u8>, ms: u32) {
    wav.resize(wav.len() + (RATE * ms / 1000) as usize * 2, 0);
}

fn sweep(wav: &mut Vec<u8>, ms: u32, from: f32, to: f32) {
    let count = RATE * ms / 1000;
    for i in 0..count {
        let t = i as f32 / RATE as f32;
        let progress = i as f32 / count as f32;
        let attack = (t / 0.008).min(1.0);
        let release = ((1.0 - progress) / 0.6).min(1.0);
        let phase = TAU * t * (from + (to - from) * progress * 0.5);
        let sample = (phase.sin() * attack * release * 9000.0) as i16;
        wav.extend(sample.to_le_bytes());
    }
}

fn effect(cue: Cue) -> Vec<u8> {
    let mut wav = Vec::with_capacity(32_000);
    wav.extend(b"RIFF");
    wav.extend(0u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]);
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend(0u32.to_le_bytes());
    // Give the output device time to wake up before the first transient.
    silence(&mut wav, 50);
    match cue {
        Cue::Started => sweep(&mut wav, 190, 480.0, 1040.0),
        Cue::Stopped => sweep(&mut wav, 190, 1040.0, 480.0),
        Cue::Saved => {
            sweep(&mut wav, 90, 900.0, 1080.0);
            silence(&mut wav, 32);
            sweep(&mut wav, 135, 1050.0, 1340.0);
        }
    }
    let size = wav.len() as u32;
    wav[4..8].copy_from_slice(&(size - 8).to_le_bytes());
    wav[40..44].copy_from_slice(&(size - 44).to_le_bytes());
    wav
}

fn play(cue: Cue) -> bool {
    let wav = effect(cue);
    unsafe {
        PlaySoundW(
            wav.as_ptr().cast(),
            null_mut(),
            SND_MEMORY | SND_SYNC | SND_NODEFAULT,
        ) != 0
    }
}

#[derive(Default)]
pub struct Player(Option<Worker>);

impl Player {
    pub fn enqueue(&mut self, cue: Cue) {
        let worker = self.0.get_or_insert_with(|| {
            Worker::start(play, || unsafe {
                PlaySoundW(w!("SystemAsterisk"), null_mut(), SND_ALIAS | SND_SYNC);
            })
        });
        let _ = worker.tx.send(cue);
    }
}

struct Worker {
    tx: Sender<Cue>,
    handle: thread::JoinHandle<()>,
}

impl Worker {
    fn start(
        mut play: impl FnMut(Cue) -> bool + Send + 'static,
        mut fallback: impl FnMut() + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            for cue in rx {
                if !play(cue) {
                    thread::sleep(Duration::from_millis(100));
                    if !play(cue) {
                        fallback();
                    }
                }
            }
        });
        Self { tx, handle }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(worker) = self.0.take() {
            drop(worker.tx);
            let _ = worker.handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cue::*, *};

    #[test]
    #[ignore = "plays three sounds on the default Windows output"]
    fn windows_output() {
        let (tx, rx) = mpsc::channel();
        let worker = Worker::start(
            move |cue| {
                let start = std::time::Instant::now();
                let ok = play(cue);
                println!("{cue:?}: {ok}, {:?}", start.elapsed());
                tx.send((cue, ok)).unwrap();
                true
            },
            || unreachable!(),
        );
        let mut player = Player(Some(worker));
        let cues = [Started, Saved, Stopped];
        for cue in cues {
            player.enqueue(cue);
        }
        drop(player);
        assert_eq!(
            rx.into_iter().collect::<Vec<_>>(),
            cues.map(|cue| (cue, true))
        );
    }

    #[test]
    fn retries_in_order_and_drains_on_exit() {
        let (tx, rx) = mpsc::channel();
        let fallback = tx.clone();
        let mut attempt = 0;
        let worker = Worker::start(
            move |cue| {
                tx.send(Some(cue)).unwrap();
                attempt += 1;
                cue != Stopped && attempt != 1
            },
            move || fallback.send(None).unwrap(),
        );
        let mut player = Player(Some(worker));
        for cue in [Saved, Started, Stopped, Saved] {
            player.enqueue(cue);
        }
        drop(player);
        assert_eq!(
            rx.into_iter().collect::<Vec<_>>(),
            [
                Some(Saved),
                Some(Saved),
                Some(Started),
                Some(Stopped),
                Some(Stopped),
                None,
                Some(Saved)
            ]
        );
    }

    #[test]
    fn filters_keep_saves_and_replay_independent() {
        for cue in [Started, Stopped, Saved] {
            assert!(Filter::default().allows(cue));
            assert_eq!(Filter::Saves.allows(cue), cue == Saved);
            assert_eq!(Filter::Replay.allows(cue), cue != Saved);
        }
    }

    #[test]
    fn effects_are_distinct_bounded_pcm() {
        let effects = [Started, Stopped, Saved].map(effect);
        for (i, wav) in effects.iter().enumerate() {
            assert!(!effects[..i].contains(wav));
            assert_eq!(&wav[..4], b"RIFF");
            assert_eq!(&wav[4..8], &(wav.len() as u32 - 8).to_le_bytes());
            assert_eq!(&wav[40..44], &(wav.len() as u32 - 44).to_le_bytes());
            let pcm: Vec<_> = wav[44..]
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            assert!(pcm.len() < RATE as usize / 3);
            assert!(pcm.iter().any(|v| *v > 8000));
            assert!(pcm.last().unwrap().abs() < 10);
        }
    }
}
