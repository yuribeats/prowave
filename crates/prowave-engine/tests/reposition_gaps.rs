//! How much sound is missing after the playhead jumps: at a cycle wrap, at Play after a locate
//! and at a locate while playing. The engine plays real files through the real disk thread,
//! with the callback called at the pace a sound card would call it.

use prowave_engine::{
    ring_blocks_for, AudioFile, ClipEdit, Command, DiskThread, EngineCore, Shared, Song, TrackMix,
};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: u32 = 44_100;
/// Frames in one callback (11.6 ms).
const BLOCK: usize = 512;
const TRACKS: usize = 10;
const REGIONS: usize = 3;
/// 120 BPM: a region of 8 beats is 4 s.
const REGION_BEATS: f64 = 8.0;
const REGION_FRAMES: usize = 4 * RATE as usize;
/// What every sample of every file is: a hole in one region shows in the sum.
const LEVEL: i16 = 1600;

fn write_wav(path: &Path) -> std::io::Result<()> {
    write_wav_of(path, |_| LEVEL)
}

/// A file in which a sample says where in the file it is: a sawtooth 20 001 frames long.
fn place(frame: usize) -> i16 {
    (frame % 20_001) as i16 - 10_000
}

fn write_wav_of(path: &Path, sample: impl Fn(usize) -> i16) -> std::io::Result<()> {
    let data_len = (REGION_FRAMES * 4) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for frame in 0..REGION_FRAMES {
        let both = sample(frame).to_le_bytes();
        bytes.extend_from_slice(&both);
        bytes.extend_from_slice(&both);
    }
    std::fs::File::create(path)?.write_all(&bytes)
}

struct Rig {
    core: EngineCore,
    tx: rtrb::Producer<Command>,
    shared: Arc<Shared>,
    _garbage: rtrb::Consumer<prowave_engine::Garbage>,
    _disk: DiskThread,
    _dir: tempfile::TempDir,
    /// The left sample of a frame in which every track plays.
    full: f32,
}

/// What one part of a run sounded like.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Heard {
    /// Frames in which at least one region that should sound did not.
    holed: usize,
    /// Frames with no sound at all.
    silent: usize,
    /// What the "disk too slow" count rose by.
    underruns: u32,
}

impl Rig {
    /// Ten audio tracks with three regions each, one after the other, every file its own.
    fn new() -> Self {
        let mut rig = Self::of(TRACKS, ClipEdit::default(), write_wav);
        // The level of all tracks together, from a second of steady playback.
        rig.idle(0.5);
        rig.send(Command::Play);
        let out = rig.run(1.0);
        rig.send(Command::Pause);
        rig.idle(0.1);
        rig.full = out[out.len() / 2];
        assert!(rig.full.abs() > 0.1, "steady level {}", rig.full);
        assert!(
            out[RATE as usize / 4..]
                .iter()
                .all(|s| (s - rig.full).abs() < 1e-4),
            "steady playback is not steady"
        );
        rig
    }

    /// `tracks` audio tracks with three regions each, their files written by `write`.
    fn of(tracks: usize, edit: ClipEdit, write: impl Fn(&Path) -> std::io::Result<()>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let disk = DiskThread::spawn();
        let ring = ring_blocks_for(tracks * REGIONS);
        let mut clips = Vec::new();
        for track in 0..tracks {
            for region in 0..REGIONS {
                let path = dir.path().join(format!("t{track}-r{region}.wav"));
                write(&path).expect("wav written");
                let file = AudioFile::open(path).expect("wav opened");
                clips.push(disk.stream_with_ring(
                    &file,
                    RATE,
                    track as u16,
                    region as f64 * REGION_BEATS,
                    edit,
                    ring,
                ));
            }
        }
        let (mut tx, rx) = rtrb::RingBuffer::new(64);
        let (gtx, grx) = rtrb::RingBuffer::new(8);
        let shared = Arc::new(Shared::new());
        let core = EngineCore::new(RATE, rx, gtx, shared.clone());
        let song = Song::new(vec![], vec![TrackMix::default(); tracks]).with_clips(clips);
        assert!(tx.push(Command::SetSong(Box::new(song))).is_ok());
        assert!(tx.push(Command::SetMasterGain { linear: 1.0 }).is_ok());
        Self {
            core,
            tx,
            shared,
            _garbage: grx,
            _disk: disk,
            _dir: dir,
            full: 0.0,
        }
    }

    fn jump_gaps(&self) -> u32 {
        self.shared.jump_gaps.load(Ordering::Relaxed)
    }

    fn send(&mut self, command: Command) {
        assert!(self.tx.push(command).is_ok());
    }

    /// Calls the callback for `secs` of sound, each call when a sound card would make it.
    /// Returns the left channel.
    fn run(&mut self, secs: f64) -> Vec<f32> {
        let mut buf = [0f32; BLOCK * 2];
        let mut left = Vec::new();
        let began = Instant::now();
        let frames = (secs * f64::from(RATE)) as usize;
        while left.len() < frames {
            assert_no_alloc::assert_no_alloc(|| self.core.process(&mut buf));
            left.extend(buf.iter().step_by(2));
            let deadline = began + Duration::from_secs_f64(left.len() as f64 / f64::from(RATE));
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
        left
    }

    /// The transport stands still for `secs`; the callbacks go on.
    fn idle(&mut self, secs: f64) {
        self.run(secs);
    }

    fn underruns(&self) -> u32 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    /// Plays `secs` and says what was missing. `skip` frames at the start are not judged.
    fn hear(&mut self, secs: f64, skip: usize) -> Heard {
        let before = self.underruns();
        let out = self.run(secs);
        let judged = &out[skip..];
        Heard {
            holed: judged
                .iter()
                .filter(|s| (**s - self.full).abs() > 1e-4)
                .count(),
            silent: judged.iter().filter(|s| s.abs() < 1e-6).count(),
            underruns: self.underruns() - before,
        }
    }
}

const GAPLESS: Heard = Heard {
    holed: 0,
    silent: 0,
    underruns: 0,
};

/// A cycle inside one region of every track: four wraps.
#[test]
fn a_cycle_wrap_leaves_no_hole() {
    let mut rig = Rig::new();
    rig.send(Command::SetCycle {
        on: true,
        start_beat: 2.0,
        end_beat: 4.0,
    });
    rig.send(Command::SetPosition { beat: 2.0 });
    rig.idle(0.3);
    rig.send(Command::Play);
    let heard = rig.hear(4.3, 0);
    println!("cycle wrap, 4 wraps of a 1 s cycle: {heard:?}");
    assert_eq!(heard, GAPLESS);
}

/// A cycle that starts in the first region and ends in the second: at the wrap the first
/// region jumps back and the second waits for its start again.
#[test]
fn a_cycle_wrap_across_two_regions_leaves_no_hole() {
    let mut rig = Rig::new();
    rig.send(Command::SetCycle {
        on: true,
        start_beat: 7.0,
        end_beat: 9.0,
    });
    rig.send(Command::SetPosition { beat: 7.0 });
    rig.idle(0.3);
    rig.send(Command::Play);
    let heard = rig.hear(4.3, 0);
    println!("cycle wrap across a region boundary, 4 wraps: {heard:?}");
    assert_eq!(heard, GAPLESS);
}

/// A cycle shorter than what is kept ready of its start (a sixteenth note: 5512 frames).
#[test]
fn a_very_short_cycle_leaves_no_hole() {
    let mut rig = Rig::new();
    rig.send(Command::SetCycle {
        on: true,
        start_beat: 2.0,
        end_beat: 2.25,
    });
    rig.send(Command::SetPosition { beat: 2.0 });
    rig.idle(0.3);
    rig.send(Command::Play);
    let heard = rig.hear(2.0, 0);
    println!("a sixteenth-note cycle, 16 wraps: {heard:?}");
    assert_eq!(heard, GAPLESS);
}

/// What is heard after a wrap is the file from the cycle start on, frame for frame, and it
/// goes on without a seam where the disk thread's blocks take over from the ones kept ready
/// (8192 frames after each wrap).
#[test]
fn after_a_cycle_wrap_the_right_frames_play() {
    the_right_frames_play(ClipEdit::default(), |frame| frame);
}

/// The same for a region played backwards.
#[test]
fn after_a_cycle_wrap_the_right_frames_of_a_reversed_region_play() {
    let edit = ClipEdit {
        reverse: true,
        ..ClipEdit::default()
    };
    the_right_frames_play(edit, |frame| REGION_FRAMES - 1 - frame);
}

/// Plays a one-second cycle four times over. `source` says which frame of the file is heard
/// at a frame of the region.
fn the_right_frames_play(edit: ClipEdit, source: impl Fn(usize) -> usize) {
    let mut rig = Rig::of(1, edit, |path| write_wav_of(path, place));
    rig.send(Command::SetCycle {
        on: true,
        start_beat: 2.0,
        end_beat: 4.0,
    });
    rig.send(Command::SetPosition { beat: 2.0 });
    rig.idle(0.3);
    rig.send(Command::Play);
    let before = rig.underruns();
    let out = rig.run(4.3);
    let (start, cycle) = (RATE as usize, RATE as usize);
    let file = |n: usize| f32::from(place(source(start + n % cycle)));
    // The gain of the mix, from a frame of the first pass.
    let gain = out[20_000] / file(20_000);
    let wrong = (20_000..out.len())
        .filter(|n| (out[*n] - gain * file(*n)).abs() > 1e-4)
        .count();
    println!("frames after the wraps that are not the file's: {wrong}");
    assert_eq!(wrong, 0);
    assert_eq!(rig.underruns() - before, 0);
}

/// Play from the cycle start, the locate and Play in one callback (the Play key with Cycle
/// on): what is kept ready for the wrap is there for this too.
#[test]
fn play_from_the_cycle_start_in_the_callback_of_the_locate_leaves_no_hole() {
    let mut rig = Rig::new();
    rig.send(Command::SetCycle {
        on: true,
        start_beat: 2.0,
        end_beat: 6.0,
    });
    rig.send(Command::SetPosition { beat: 5.0 });
    rig.idle(0.3);
    rig.send(Command::SetPosition { beat: 2.0 });
    rig.send(Command::Play);
    let heard = rig.hear(0.5, 0);
    println!("play from the cycle start, locate in the same callback: {heard:?}");
    assert_eq!(heard, GAPLESS);
}

/// The cycle is set while the song plays, one second before its end is reached.
#[test]
fn a_cycle_set_while_playing_leaves_no_hole_at_its_first_wrap() {
    let mut rig = Rig::new();
    rig.send(Command::SetPosition { beat: 2.0 });
    rig.idle(0.3);
    rig.send(Command::Play);
    let before = rig.hear(0.5, 0);
    rig.send(Command::SetCycle {
        on: true,
        start_beat: 1.0,
        end_beat: 5.0,
    });
    let heard = rig.hear(3.0, 0);
    println!("cycle set while playing, 1 wrap: {heard:?}");
    assert_eq!(before, GAPLESS);
    assert_eq!(heard, GAPLESS);
}

/// The playhead is moved while the transport stands still; Play comes two callbacks later
/// (the interface draws a frame in about 16 ms).
#[test]
fn play_after_a_locate_while_stopped_leaves_no_hole() {
    let mut rig = Rig::new();
    rig.send(Command::SetPosition { beat: 5.0 });
    rig.idle(0.024);
    rig.send(Command::Play);
    let heard = rig.hear(0.5, 0);
    println!("play 24 ms after a locate while stopped: {heard:?}");
    assert_eq!(heard, GAPLESS);
}

/// The same after the song stood still long enough for the disk thread to let its files go.
#[test]
fn play_after_a_locate_in_a_song_that_stood_still_leaves_no_hole() {
    let mut rig = Rig::new();
    rig.idle(1.5);
    rig.send(Command::SetPosition { beat: 5.0 });
    rig.idle(0.024);
    rig.send(Command::Play);
    let heard = rig.hear(0.5, 0);
    println!("play 24 ms after a locate, files let go: {heard:?}");
    assert_eq!(heard, GAPLESS);
}

/// Play after standing still at one place for a long time, with no locate at all.
#[test]
fn play_where_the_song_stood_leaves_no_hole() {
    let mut rig = Rig::new();
    rig.idle(1.5);
    rig.send(Command::Play);
    let heard = rig.hear(0.5, 0);
    println!("play where the song stood: {heard:?}");
    assert_eq!(heard, GAPLESS);
}

/// The locate and Play reach the engine in the same callback: the disk thread has had no
/// time at all, so there is a hole; it must not be reported as a slow disk.
#[test]
fn a_locate_and_play_in_one_callback_is_not_a_slow_disk() {
    let mut rig = Rig::new();
    rig.send(Command::SetPosition { beat: 5.0 });
    rig.send(Command::Play);
    let heard = rig.hear(0.5, 0);
    println!(
        "locate and play in one callback: {heard:?}, jump gaps {}",
        rig.jump_gaps()
    );
    assert_eq!(heard.underruns, 0);
    // The disk thread answers within a few callbacks.
    assert!(heard.holed <= 8 * BLOCK, "{heard:?}");
    let later = rig.hear(0.5, 0);
    assert_eq!(later, GAPLESS);
}

/// A locate while the song plays: a short hole, not reported as a slow disk.
#[test]
fn a_locate_while_playing_is_not_a_slow_disk() {
    let mut rig = Rig::new();
    rig.send(Command::Play);
    let before = rig.hear(0.5, RATE as usize / 4);
    assert_eq!(before, GAPLESS);
    rig.send(Command::SetPosition { beat: 5.0 });
    let gaps = rig.jump_gaps();
    let heard = rig.hear(0.5, 0);
    println!(
        "locate while playing: {heard:?}, jump gaps {}",
        rig.jump_gaps() - gaps
    );
    assert_eq!(heard.underruns, 0);
    // A hole is counted as what it is.
    assert_eq!(heard.holed == 0, rig.jump_gaps() == gaps);
    assert!(heard.holed <= 8 * BLOCK, "{heard:?}");
    let later = rig.hear(0.5, 0);
    assert_eq!(later, GAPLESS);
}
