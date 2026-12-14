//! MIDI recording, as in Logic: while Record and Play are both on, the notes played on a
//! MIDI keyboard go into new regions on the tracks they sound on (the selected track, the
//! record-enabled ones and the tracks that listen to the device: `midi_routing.rs`). A region is
//! red and grows with the song position while it is recorded; the Event list shows the notes as
//! they arrive. When playback stops the region takes the track's colour and the song is rebuilt
//! so the new notes play back.
//!
//! What is played is not lost without Record either. With Record MIDI While Playing (on unless
//! turned off) what is played while the song plays is recorded the same way. Everything else
//! that is played, with the song stopped too, is kept as a performance: Capture Recording makes
//! regions of the last one, and asked again of the ones before it.

use crate::midi_routing::holds_midi;
use crate::model::{
    Control, Note, Project, Region, RegionParams, Take, TakeFolder, CHANNEL_PRESSURE, PITCH_BEND,
};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

/// A note played live, from a MIDI keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveNote {
    On {
        pitch: u8,
        vel: u8,
    },
    Off {
        pitch: u8,
    },
    /// The sustain pedal (controller 64).
    Sustain {
        val: u8,
    },
    /// Pitch bend, 0-16383 (centre 8192).
    Bend {
        val: u16,
    },
    /// Channel pressure, 0-127.
    Pressure {
        val: u8,
    },
    /// Any other Control Change message (CC 0-127 except 64 Sustain).
    Cc {
        cc: u8,
        val: u8,
    },
}

/// What [`update`] did, for the app to react to (selection, messages).
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    /// A new region started recording at (track, region).
    Started(usize, usize),
    /// Recording ended: the region that was kept, or none when nothing was played.
    Finished(Option<(usize, usize)>),
    /// Record was on but there is no instrument track to record on.
    NoTrack,
}

/// What the recorder is asked to do this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opts {
    /// Record is the MIDI recorder's: `false` while it means audio (an armed audio track).
    pub record: bool,
    /// Record > Record MIDI While Playing: what is played while the song plays becomes a region
    /// without Record.
    pub auto: bool,
}

/// One region being recorded.
struct Target {
    track: usize,
    region: usize,
    /// Song position, in beats, where the region starts.
    start_beat: f64,
    /// The region's name and first bar, to find it again when regions before it are deleted.
    name: String,
    start_bar: f32,
    /// Notes still held down: pitch to the index of the note in the region.
    open: HashMap<u8, usize>,
    /// The passes of a cycle recording that are already over.
    takes: Vec<Take>,
}

/// Which clock a performance's times are on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Clock {
    /// Song positions, in beats: played along with the song.
    Song,
    /// Seconds: played while the song was stopped.
    Real,
}

/// Something played that went into no region, kept for Capture Recording.
struct Performance {
    clock: Clock,
    /// (time, track, event), in the order played.
    events: Vec<(f64, usize, LiveNote)>,
    /// Keys down now.
    down: u32,
}

impl Performance {
    fn has_notes(&self) -> bool {
        self.events
            .iter()
            .any(|(_, _, note)| matches!(note, LiveNote::On { .. }))
    }
}

/// The recording in progress, and what was played outside one.
#[derive(Default)]
pub struct Recorder {
    /// The regions being recorded, one per track at most.
    targets: Vec<Target>,
    /// A recording runs: the song plays with Record on, or with Record MIDI While Playing.
    running: bool,
    /// The recording was started by Record (not by playing along).
    by_record: bool,
    /// Song position, in beats, where the recording started (the cycle start in a cycle).
    start_beat: f64,
    /// Where each track's sustain pedal is: a region starts with this, as Logic does.
    pedals: HashMap<usize, u8>,
    /// With the Cycle on: the length of one pass in beats. Every pass is a take.
    cycle_len: Option<f64>,
    /// Song position at the last frame, to see the cycle jump back.
    last_pos: f64,
    /// The playhead has jumped back to the cycle start but what is heard has not yet (it is
    /// `heard_us` behind): what is played until then still belongs to the pass that is ending.
    wrap_pending: bool,
    /// When something was last played into the recording, in seconds (see [`update_at`]).
    last_played_s: f64,
    /// What is being played outside a recording, and the performances before it (the newest
    /// last), for Capture Recording.
    current: Option<Performance>,
    kept: VecDeque<Performance>,
    /// The transport was running at the last frame.
    was_playing: bool,
    /// How long after the transport renders a beat it is heard, in microseconds (the device,
    /// the delay compensation and the Stereo Out's plug-ins, as audio takes are moved back by):
    /// what is played to what is heard is put that much earlier.
    heard_us: u32,
    /// What the seconds of [`update_routed`] count from.
    epoch: Option<Instant>,
}

impl Recorder {
    /// The first region being recorded now.
    pub fn target(&self) -> Option<(usize, usize)> {
        self.targets().next()
    }

    /// Every region being recorded now, as (track, region).
    pub fn targets(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.targets.iter().map(|t| (t.track, t.region))
    }

    /// A region is being recorded.
    pub fn active(&self) -> bool {
        !self.targets.is_empty()
    }

    /// A recording started by Record is running (it may have no region yet).
    pub fn by_record(&self) -> bool {
        self.running && self.by_record
    }

    /// Sets how late the song is heard after the transport renders it (see `heard_us`).
    pub fn set_heard_latency(&mut self, us: u32) {
        self.heard_us = us;
    }

    /// Ends the performance being played: it is kept if it has a note.
    fn close_performance(&mut self) {
        if let Some(perf) = self.current.take().filter(Performance::has_notes) {
            self.kept.push_back(perf);
            if self.kept.len() > KEPT_PERFORMANCES {
                self.kept.pop_front();
            }
        }
    }
}

/// The song position heard when the playhead reads `raw`: `us` microseconds earlier.
fn heard_beat(p: &Project, raw: f64, us: u32) -> f64 {
    if us == 0 {
        return raw;
    }
    let map = p.tempo_map();
    map.beat_at(map.seconds_at(raw) - f64::from(us) * 1e-6)
}

/// Events kept of one performance for Capture Recording.
const MAX_PLAYED: usize = 20_000;
/// Performances kept for Capture Recording, the one being played not counted.
const KEPT_PERFORMANCES: usize = 8;
/// With the song stopped: a pause this long with no key down ends a performance, in seconds.
const PAUSE_S: f64 = 10.0;
/// Record MIDI While Playing, outside a cycle: a pause this long with no key down ends the
/// region, in seconds (the next note starts another), so that the edits made while the song
/// plays on are not all one Undo step with it.
const IDLE_S: f64 = 5.0;

/// Call once per frame with what was played since the last one, as (track, event): the tracks
/// the events were routed to and sound on (`midi_routing.rs`).
pub fn update_routed(
    rec: &mut Recorder,
    p: &mut Project,
    opts: Opts,
    routed: &[(usize, LiveNote)],
) -> Outcome {
    let now_s = rec
        .epoch
        .get_or_insert_with(Instant::now)
        .elapsed()
        .as_secs_f64();
    update_at(rec, p, opts, routed, now_s)
}

/// [`update_routed`] at `now_s` seconds on a clock that only has to run forward.
pub fn update_at(
    rec: &mut Recorder,
    p: &mut Project,
    opts: Opts,
    routed: &[(usize, LiveNote)],
    now_s: f64,
) -> Outcome {
    let rolling = p.playing && !p.counting_in;
    let record = opts.record && p.recording && rolling;
    let want = record || (opts.auto && rolling);
    remember_played(rec, p, routed, want, now_s);
    if !rec.running {
        if !want {
            note_pedals(rec, routed);
            return Outcome::Nothing;
        }
        begin(rec, p, record, now_s);
        let outcome = if record {
            start(rec, p)
        } else {
            Outcome::Nothing
        };
        if outcome == Outcome::NoTrack {
            rec.running = false;
            note_pedals(rec, routed);
            return outcome;
        }
        record_events(rec, p, routed, now_s);
        return outcome;
    }
    // Stop, Record pressed or let go: the recording ends (the next frame starts another if
    // there is one to make).
    if !want || record != rec.by_record {
        note_pedals(rec, routed);
        return finish(rec, p, false);
    }
    // The regions being recorded have names that start with `*`. One that is not there (the
    // track or the region was deleted or moved) is given up rather than written into another
    // region.
    let had = rec.targets.len();
    rec.targets.retain_mut(|t| locate(p, t));
    if rec.by_record && had > 0 && rec.targets.is_empty() {
        let heard_us = rec.heard_us;
        *rec = Recorder {
            heard_us,
            current: rec.current.take(),
            kept: std::mem::take(&mut rec.kept),
            epoch: rec.epoch,
            ..Recorder::default()
        };
        return Outcome::Finished(None);
    }
    record_events(rec, p, routed, now_s);
    // Playing along, outside a cycle: a long pause ends the region.
    let idle = !rec.by_record
        && rec.cycle_len.is_none()
        && !rec.targets.is_empty()
        && rec.targets.iter().all(|t| t.open.is_empty())
        && now_s - rec.last_played_s >= IDLE_S;
    if idle {
        return finish(rec, p, true);
    }
    Outcome::Nothing
}

/// As the app did before tracks had MIDI inputs: `input` goes to the tracks in front (the
/// selected one and the record-enabled ones), with Record the MIDI recorder's and without
/// Record MIDI While Playing.
#[cfg(test)]
pub fn update(rec: &mut Recorder, p: &mut Project, input: &[LiveNote]) -> Outcome {
    let focus = crate::midi_routing::focus_tracks(p);
    let routed: Vec<(usize, LiveNote)> = input
        .iter()
        .flat_map(|note| focus.iter().map(move |&t| (t, *note)))
        .collect();
    let opts = Opts {
        record: true,
        auto: false,
    };
    update_routed(rec, p, opts, &routed)
}

/// Where the pedals are, for the regions that start later.
fn note_pedals(rec: &mut Recorder, routed: &[(usize, LiveNote)]) {
    for &(track, ev) in routed {
        if let LiveNote::Sustain { val } = ev {
            rec.pedals.insert(track, val);
        }
    }
}

/// Keeps what is played and goes into no region (`recording`: it goes into one): along with
/// the song at its song position, with the song stopped at its real time. Starting or stopping
/// the song, the cycle jumping back and a long pause while stopped begin a new performance; the
/// ones before it are kept.
fn remember_played(
    rec: &mut Recorder,
    p: &Project,
    routed: &[(usize, LiveNote)],
    recording: bool,
    now_s: f64,
) {
    let (clock, at) = if p.playing {
        let at = if routed.is_empty() {
            p.position_beats
        } else {
            heard_beat(p, p.position_beats, rec.heard_us)
        };
        (Clock::Song, at)
    } else {
        (Clock::Real, now_s)
    };
    let over = rec.current.as_ref().is_some_and(|cur| {
        let last = cur.events.last().map_or(at, |e| e.0);
        cur.clock != clock
            || match clock {
                Clock::Song => last > at + 0.25,
                Clock::Real => cur.down == 0 && !routed.is_empty() && at - last > PAUSE_S,
            }
    });
    if over || rec.was_playing != p.playing || recording {
        rec.close_performance();
    }
    rec.was_playing = p.playing;
    if recording {
        return;
    }
    for &(track, note) in routed {
        if !p.tracks.get(track).is_some_and(holds_midi) {
            continue;
        }
        let perf = rec.current.get_or_insert_with(|| Performance {
            clock,
            events: Vec::new(),
            down: 0,
        });
        match note {
            LiveNote::On { .. } => perf.down += 1,
            LiveNote::Off { .. } => perf.down = perf.down.saturating_sub(1),
            _ => {}
        }
        if perf.events.len() < MAX_PLAYED {
            perf.events.push((at, track, note));
        }
    }
}

/// Capture Recording: makes regions of the last thing played that went into no region, on the
/// tracks it sounded on; asked again, of the performance before it. Played along with the song,
/// the notes go where they were played, in a region that starts at the bar of the first note;
/// played with the song stopped, the first note goes to the playhead and the others follow
/// with their real timing. Returns the first (track, region), or `None` if nothing is left.
pub fn capture(rec: &mut Recorder, p: &mut Project) -> Option<(usize, usize)> {
    loop {
        let perf = match rec.current.take().filter(Performance::has_notes) {
            Some(perf) => perf,
            None => rec.kept.pop_back()?,
        };
        if let Some(made) = capture_performance(p, perf) {
            return Some(made);
        }
    }
}

fn capture_performance(p: &mut Project, perf: Performance) -> Option<(usize, usize)> {
    // The events in beats.
    let first_on = perf.events.iter().find_map(|(at, _, note)| match note {
        LiveNote::On { .. } => Some(*at),
        _ => None,
    })?;
    let events: Vec<(f64, usize, LiveNote)> = match perf.clock {
        Clock::Song => perf.events,
        Clock::Real => {
            let map = p.tempo_map();
            let from = map.seconds_at(p.position_beats.max(0.0));
            perf.events
                .into_iter()
                .map(|(at, track, note)| (map.beat_at(from + at - first_on), track, note))
                .collect()
        }
    };
    let first = events.iter().find_map(|(at, _, note)| match note {
        LiveNote::On { .. } => Some(*at),
        _ => None,
    })?;
    let bar = p.beats_to_bar(first).floor();
    let start = p.bar_to_beats(bar);
    let last = events.last().map_or(first, |(at, _, _)| *at);
    let mut tracks: Vec<usize> = Vec::new();
    for (_, track, note) in &events {
        let played = matches!(note, LiveNote::On { .. });
        if played && !tracks.contains(track) && p.tracks.get(*track).is_some_and(holds_midi) {
            tracks.push(*track);
        }
    }
    let mut made = None;
    for t in tracks {
        let mut notes: Vec<Note> = Vec::new();
        let mut controls: Vec<Control> = Vec::new();
        let mut open: HashMap<u8, usize> = HashMap::new();
        for &(at, _, note) in events.iter().filter(|e| e.1 == t) {
            let now = (at - start).max(0.0);
            write_event(&mut notes, &mut controls, &mut open, note, now);
        }
        for i in open.into_values() {
            close(&mut notes[i], last - start);
        }
        let end = notes.iter().map(|n| n.start + n.len).fold(0.0, f32::max);
        let bars = (p.beats_to_bar(start + f64::from(end)) - bar)
            .ceil()
            .max(1.0);
        let track = &mut p.tracks[t];
        track.regions.push(Region {
            missing: None,
            name: track.name.clone(),
            start_bar: bar as f32 + 1.0,
            len_bars: bars as f32,
            notes,
            controls,
            folder: None,
            generated: None,
            audio: None,
            params: RegionParams::default(),
        });
        made.get_or_insert((t, track.regions.len() - 1));
    }
    let (t, _) = made?;
    p.selected_track = t;
    p.song_rev += 1;
    made
}

/// Puts one event into a region's notes and controls at `now` beats from its start.
fn write_event(
    notes: &mut Vec<Note>,
    controls: &mut Vec<Control>,
    open: &mut HashMap<u8, usize>,
    ev: LiveNote,
    now: f64,
) {
    match ev {
        LiveNote::On { pitch, vel } => {
            if let Some(i) = open.remove(&pitch) {
                close(&mut notes[i], now);
            }
            notes.push(Note {
                lyric: crate::lyrics::Lyric::NONE,
                mute: false,
                start: now as f32,
                len: MIN_LEN,
                pitch,
                vel,
            });
            open.insert(pitch, notes.len() - 1);
        }
        LiveNote::Off { pitch } => {
            if let Some(i) = open.remove(&pitch) {
                close(&mut notes[i], now);
            }
        }
        LiveNote::Sustain { val } => controls.push(Control {
            start: now as f32,
            num: SUSTAIN,
            val: u16::from(val),
        }),
        LiveNote::Bend { val } => controls.push(Control {
            start: now as f32,
            num: PITCH_BEND,
            val,
        }),
        LiveNote::Pressure { val } => controls.push(Control {
            start: now as f32,
            num: CHANNEL_PRESSURE,
            val: u16::from(val),
        }),
        LiveNote::Cc { cc, val } => controls.push(Control {
            start: now as f32,
            num: cc,
            val: u16::from(val),
        }),
    }
}

/// Whether region `r` of track `t` is one being recorded (its name starts with `*`).
fn is_recording_region(p: &Project, t: usize, r: usize) -> bool {
    p.tracks
        .get(t)
        .and_then(|t| t.regions.get(r))
        .is_some_and(|region| region.name.starts_with('*'))
}

/// Finds the target's region again: where it was, or (a region before it was deleted) the
/// track's region that is being recorded. `false`: it is gone.
fn locate(p: &Project, target: &mut Target) -> bool {
    if is_recording_region(p, target.track, target.region) {
        return true;
    }
    let found = p
        .tracks
        .get(target.track)
        .filter(|t| holds_midi(t))
        .and_then(|t| {
            (t.regions.iter())
                .position(|r| r.name == target.name && r.start_bar == target.start_bar)
        });
    match found {
        Some(r) => {
            target.region = r;
            true
        }
        None => false,
    }
}

/// A recording begins: by Record, or by playing along.
fn begin(rec: &mut Recorder, p: &Project, by_record: bool, now_s: f64) {
    // With the Cycle on, recording from inside it fills the cycle: each pass is a take.
    let cycle = (p.cycle
        && p.cycle_end > p.cycle_start
        && (p.cycle_start..p.cycle_end).contains(&p.position_beats))
    .then_some(p.cycle_end - p.cycle_start);
    rec.targets.clear();
    rec.running = true;
    rec.by_record = by_record;
    rec.start_beat = if cycle.is_some() {
        p.cycle_start
    } else {
        p.position_beats.max(0.0)
    };
    rec.cycle_len = cycle;
    rec.last_pos = p.position_beats;
    rec.wrap_pending = false;
    rec.last_played_s = now_s;
}

/// Record: the tracks in front get their regions at once, as Logic shows the red region from
/// the first moment. The other tracks get theirs when a note reaches them.
fn start(rec: &mut Recorder, p: &mut Project) -> Outcome {
    let tracks: Vec<usize> = crate::midi_routing::focus_tracks(p)
        .into_iter()
        .filter(|&t| holds_midi(&p.tracks[t]))
        .collect();
    let Some(&first) = tracks.first() else {
        if p.tracks.iter().any(holds_midi) {
            // Nothing in front plays notes: a track that names a device may still get some.
            return Outcome::Nothing;
        }
        p.recording = false;
        return Outcome::NoTrack;
    };
    let start = rec.start_beat;
    for t in tracks {
        add_target(rec, p, t, start);
    }
    p.selected_track = first;
    rec.target()
        .map_or(Outcome::Nothing, |(t, r)| Outcome::Started(t, r))
}

/// Starts a region on track `t` at `start` beats and records into it.
fn add_target(rec: &mut Recorder, p: &mut Project, t: usize, start: f64) -> usize {
    let name = format!("*{}", p.tracks[t].name);
    let (start_bar, len_bars) = (
        p.beats_to_bar(start) as f32 + 1.0,
        rec.cycle_len
            .map_or(0.01, |len| bars_between(p, start, len)),
    );
    p.tracks[t].regions.push(Region {
        missing: None,
        name: name.clone(),
        start_bar,
        len_bars,
        notes: Vec::new(),
        // Logic begins every recording with the pedal's state.
        controls: vec![Control {
            start: 0.0,
            num: SUSTAIN,
            val: u16::from(rec.pedals.get(&t).copied().unwrap_or(0)),
        }],
        folder: None,
        generated: None,
        audio: None,
        params: RegionParams::default(),
    });
    rec.targets.push(Target {
        track: t,
        region: p.tracks[t].regions.len() - 1,
        start_beat: start,
        name,
        start_bar,
        open: HashMap::new(),
        takes: Vec::new(),
    });
    rec.targets.len() - 1
}

/// How many bars `len` quarter notes are when they start at `start` (a bar can be longer or
/// shorter than the next when the signature changes).
fn bars_between(p: &Project, start: f64, len: f64) -> f32 {
    (p.beats_to_bar(start + len) - p.beats_to_bar(start)) as f32
}

fn record_events(rec: &mut Recorder, p: &mut Project, routed: &[(usize, LiveNote)], now_s: f64) {
    let raw = p.position_beats;
    let heard = heard_beat(p, raw, rec.heard_us);
    // The cycle jumped back: the pass is over and the next one is a new take. The playhead
    // jumps first; the pass ends when what is heard jumps, `heard_us` later, so the notes
    // played on the last beats of a pass (heard before the jump) stay in that pass.
    if let Some(len) = rec.cycle_len {
        if raw + 0.25 < rec.last_pos {
            if rec.wrap_pending {
                // A second jump before the first was heard (a cycle shorter than the latency).
                end_pass(rec, p, len);
            }
            rec.wrap_pending = true;
        }
        if rec.wrap_pending && heard >= rec.start_beat {
            end_pass(rec, p, len);
        }
    }
    rec.last_pos = raw;
    for &(t, ev) in routed {
        if let LiveNote::Sustain { val } = ev {
            rec.pedals.insert(t, val);
        }
        if !p.tracks.get(t).is_some_and(holds_midi) {
            continue;
        }
        rec.last_played_s = now_s;
        let i = match rec.targets.iter().position(|target| target.track == t) {
            Some(i) => i,
            // A track that had no region yet gets one at its first note: from the cycle start
            // in a cycle, else from the bar the note is in.
            None if matches!(ev, LiveNote::On { .. }) => {
                let start = if rec.cycle_len.is_some() {
                    rec.start_beat
                } else {
                    p.bar_to_beats(p.beats_to_bar(heard.max(0.0)).floor())
                };
                add_target(rec, p, t, start)
            }
            None => continue,
        };
        // What is played goes where the song was heard when it was played. The playhead can be
        // before the start (the cycle), or past the end of the cycle.
        let target = &mut rec.targets[i];
        let now = pass_offset(heard - target.start_beat, rec.cycle_len, rec.wrap_pending);
        let region = &mut p.tracks[t].regions[target.region];
        write_event(
            &mut region.notes,
            &mut region.controls,
            &mut target.open,
            ev,
            now,
        );
    }
    // Held notes keep growing, and so do the regions.
    for target in &rec.targets {
        let now = pass_offset(heard - target.start_beat, rec.cycle_len, rec.wrap_pending);
        let region = &mut p.tracks[target.track].regions[target.region];
        for &i in target.open.values() {
            close(&mut region.notes[i], now);
        }
        if rec.cycle_len.is_none() {
            let bars = bars_between(p, target.start_beat, now).max(0.01);
            p.tracks[target.track].regions[target.region].len_bars = bars;
        }
    }
}

/// Where a position `now` beats from the start of a region falls in the pass being recorded.
/// While a cycle jump is still to be heard, a position before the cycle start is the end of
/// the pass that is ending.
fn pass_offset(mut now: f64, cycle_len: Option<f64>, wrap_pending: bool) -> f64 {
    if let Some(len) = cycle_len {
        if wrap_pending && now < 0.0 {
            now += len;
        }
        now = now.min(len);
    }
    now.max(0.0)
}

/// Ends a cycle pass of `len` beats: in every region its held notes stop at its end, it becomes
/// a take and the region starts over with the pedal's state.
fn end_pass(rec: &mut Recorder, p: &mut Project, len: f64) {
    for target in &mut rec.targets {
        let region = &mut p.tracks[target.track].regions[target.region];
        for &i in target.open.values() {
            close(&mut region.notes[i], len);
        }
        target.open.clear();
        target.takes.push(Take {
            notes: std::mem::take(&mut region.notes),
            controls: std::mem::take(&mut region.controls),
        });
        region.controls.push(Control {
            start: 0.0,
            num: SUSTAIN,
            val: u16::from(rec.pedals.get(&target.track).copied().unwrap_or(0)),
        });
    }
    rec.wrap_pending = false;
}

/// The sustain pedal's controller number.
pub const SUSTAIN: u8 = 64;

/// The shortest note, in beats (a 64th note).
const MIN_LEN: f32 = 0.0625;

fn close(note: &mut Note, now: f64) {
    note.len = ((now as f32) - note.start).max(MIN_LEN);
}

/// Ends the recording: every region is closed and kept if something was played into it.
/// `trim`: the regions end at the bar line after what was played, not at the playhead.
fn finish(rec: &mut Recorder, p: &mut Project, trim: bool) -> Outcome {
    let targets = std::mem::take(&mut rec.targets);
    let cycle_len = rec.cycle_len.take();
    let by_record = rec.by_record;
    let wrap_pending = rec.wrap_pending;
    rec.running = false;
    rec.by_record = false;
    rec.wrap_pending = false;
    if by_record {
        p.recording = false;
    }
    let heard = heard_beat(p, p.position_beats, rec.heard_us);
    let mut kept = None;
    for mut target in targets {
        if !locate(p, &mut target) {
            continue;
        }
        let now = pass_offset(heard - target.start_beat, cycle_len, wrap_pending);
        if let Some(region) = finish_target(p, target, cycle_len, now, trim) {
            kept.get_or_insert(region);
        }
    }
    if kept.is_some() {
        p.song_rev += 1;
    }
    if by_record {
        Outcome::Finished(kept)
    } else {
        // Played along: the selection stays as it is.
        Outcome::Nothing
    }
}

/// Closes one region at `now` beats from its start. Returns it, or `None` when nothing was
/// played into it (it is removed).
fn finish_target(
    p: &mut Project,
    target: Target,
    cycle_len: Option<f64>,
    now: f64,
    trim: bool,
) -> Option<(usize, usize)> {
    let (t, r) = (target.track, target.region);
    let bars_between_len = cycle_len.map_or(0.0, |len| bars_between(p, target.start_beat, len));
    let region = &mut p.tracks[t].regions[r];
    for i in target.open.into_values() {
        close(&mut region.notes[i], now);
    }
    if let Some(len) = cycle_len {
        // Every pass is a take; the passes where nothing was played are dropped.
        let mut takes = target.takes;
        takes.push(Take {
            notes: std::mem::take(&mut region.notes),
            controls: std::mem::take(&mut region.controls),
        });
        takes.retain(|t| !t.notes.is_empty());
        region.len_bars = bars_between_len;
        region.name = region.name.trim_start_matches('*').to_string();
        match takes.len() {
            0 => {
                p.tracks[t].regions.remove(r);
                return None;
            }
            1 => {
                let take = takes.remove(0);
                region.notes = take.notes;
                region.controls = take.controls;
            }
            _ => {
                let folder = TakeFolder::new(takes, len as f32);
                folder.apply(&mut region.notes, &mut region.controls);
                region.folder = Some(folder);
            }
        }
        return Some((t, r));
    }
    if region.notes.is_empty() {
        p.tracks[t].regions.remove(r);
        return None;
    }
    // The region ends on a bar line, covering everything that was played.
    let end = region
        .notes
        .iter()
        .map(|n| (n.start + n.len) as f64)
        .chain(region.controls.iter().map(|c| c.start as f64))
        .fold(if trim { 0.0 } else { now }, f64::max);
    let end_bars = bars_between(p, target.start_beat, end);
    let region = &mut p.tracks[t].regions[r];
    region.len_bars = end_bars.ceil().max(1.0);
    region.name = region.name.trim_start_matches('*').to_string();
    Some((t, r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Track, TrackKind};

    fn project() -> Project {
        let mut p = Project::empty();
        p.tracks.truncate(1);
        p.tracks[0].regions.clear();
        p
    }

    fn on(pitch: u8) -> LiveNote {
        LiveNote::On { pitch, vel: 100 }
    }

    fn off(pitch: u8) -> LiveNote {
        LiveNote::Off { pitch }
    }

    #[test]
    fn nothing_happens_unless_record_and_play_are_both_on() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.recording = true;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Nothing);
        p.recording = false;
        p.playing = true;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Nothing);
        assert!(p.tracks[0].regions.is_empty());
    }

    #[test]
    fn recording_makes_a_red_region_that_grows_and_keeps_the_notes() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        p.position_beats = 8.0;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Started(0, 0));
        assert_eq!(rec.target(), Some((0, 0)));
        assert!(p.tracks[0].regions[0].name.starts_with('*'));
        assert_eq!(p.tracks[0].regions[0].start_bar, 3.0);

        p.position_beats = 9.0;
        update(&mut rec, &mut p, &[on(60)]);
        p.position_beats = 10.0;
        update(&mut rec, &mut p, &[on(64), off(60)]);
        p.position_beats = 11.5;
        update(&mut rec, &mut p, &[off(64)]);
        let r = &p.tracks[0].regions[0];
        assert_eq!(r.notes.len(), 2);
        assert_eq!((r.notes[0].start, r.notes[0].len), (1.0, 1.0));
        assert_eq!((r.notes[1].start, r.notes[1].len), (2.0, 1.5));
        assert!((r.len_bars - 3.5 / 4.0).abs() < 1e-6, "{}", r.len_bars);

        // Stop: the region turns into a normal one, ending on a bar line.
        p.playing = false;
        let rev = p.song_rev;
        assert_eq!(
            update(&mut rec, &mut p, &[]),
            Outcome::Finished(Some((0, 0)))
        );
        assert!(!rec.active());
        assert!(!p.recording);
        let r = &p.tracks[0].regions[0];
        assert!(!r.name.starts_with('*'));
        assert_eq!(r.len_bars, 1.0);
        assert_eq!(p.song_rev, rev + 1, "the engine song is rebuilt");
    }

    #[test]
    fn held_notes_are_closed_when_recording_stops() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        update(&mut rec, &mut p, &[]);
        p.position_beats = 1.0;
        update(&mut rec, &mut p, &[on(60)]);
        p.position_beats = 3.0;
        p.playing = false;
        update(&mut rec, &mut p, &[]);
        let n = &p.tracks[0].regions[0].notes[0];
        assert_eq!((n.start, n.len), (1.0, 2.0));
    }

    #[test]
    fn an_empty_recording_leaves_no_region() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        update(&mut rec, &mut p, &[]);
        p.playing = false;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Finished(None));
        assert!(p.tracks[0].regions.is_empty());
    }

    #[test]
    fn record_needs_an_instrument_track() {
        let mut p = Project::empty();
        p.tracks.clear();
        p.recording = true;
        p.playing = true;
        let mut rec = Recorder::default();
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::NoTrack);
        assert!(!p.recording);
    }

    #[test]
    fn a_deleted_region_ends_the_recording_without_a_panic() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        update(&mut rec, &mut p, &[]);
        p.tracks[0].regions.clear();
        assert_eq!(update(&mut rec, &mut p, &[on(60)]), Outcome::Finished(None));
        assert!(!rec.active());
    }

    #[test]
    fn the_sustain_pedal_is_recorded_and_a_recording_starts_with_its_state() {
        let mut p = project();
        let mut rec = Recorder::default();
        // The pedal is down before recording starts.
        update(&mut rec, &mut p, &[LiveNote::Sustain { val: 127 }]);
        p.recording = true;
        p.playing = true;
        p.position_beats = 4.0;
        update(&mut rec, &mut p, &[]);
        assert_eq!(
            p.tracks[0].regions[0].controls,
            vec![Control {
                start: 0.0,
                num: SUSTAIN,
                val: 127
            }]
        );
        p.position_beats = 5.0;
        update(&mut rec, &mut p, &[on(60), LiveNote::Sustain { val: 0 }]);
        let r = &p.tracks[0].regions[0];
        assert_eq!(r.controls.len(), 2);
        assert_eq!((r.controls[1].start, r.controls[1].val), (1.0, 0));
        p.playing = false;
        update(&mut rec, &mut p, &[]);
        assert_eq!(p.tracks[0].regions[0].controls.len(), 2);
    }

    #[test]
    fn cycle_recording_makes_a_take_per_pass_and_a_take_folder() {
        let mut p = project();
        p.cycle = true;
        p.cycle_start = 8.0;
        p.cycle_end = 16.0;
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        p.position_beats = 8.0;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Started(0, 0));
        let r = &p.tracks[0].regions[0];
        assert_eq!(r.start_bar, 3.0, "the region fills the cycle");
        assert_eq!(r.len_bars, 2.0);

        // First pass: notes at beats 1 and 3 of the cycle.
        p.position_beats = 9.0;
        update(&mut rec, &mut p, &[on(60)]);
        p.position_beats = 11.0;
        update(&mut rec, &mut p, &[off(60), on(62)]);
        p.position_beats = 15.5;
        update(&mut rec, &mut p, &[off(62)]);
        // The cycle jumps back: second pass with one note at beat 2.
        p.position_beats = 8.1;
        update(&mut rec, &mut p, &[]);
        p.position_beats = 10.0;
        update(&mut rec, &mut p, &[on(64)]);
        p.position_beats = 12.0;
        update(&mut rec, &mut p, &[off(64)]);

        p.playing = false;
        assert_eq!(
            update(&mut rec, &mut p, &[]),
            Outcome::Finished(Some((0, 0)))
        );
        let r = &p.tracks[0].regions[0];
        let f = r.folder.as_ref().expect("two passes make a take folder");
        assert_eq!(f.takes.len(), 2);
        assert_eq!(f.takes[0].notes.len(), 2);
        assert_eq!(f.takes[1].notes.len(), 1);
        assert_eq!(f.comp.len(), 1);
        assert_eq!(f.comp[0].take, 1, "the last take plays to begin with");
        assert_eq!(r.notes.len(), 1);
        assert_eq!(r.len_bars, 2.0);
        assert!(!r.name.starts_with('*'));
    }

    /// A cycle recording 8 beats long at 120 BPM, heard 40 ms (0.08 beats) after the playhead.
    fn late_heard_cycle() -> (Project, Recorder) {
        let mut p = project();
        p.cycle = true;
        p.cycle_start = 8.0;
        p.cycle_end = 16.0;
        let mut rec = Recorder::default();
        rec.set_heard_latency(40_000);
        p.recording = true;
        p.playing = true;
        p.position_beats = 8.0;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Started(0, 0));
        p.position_beats = 9.0;
        update(&mut rec, &mut p, &[on(60)]);
        p.position_beats = 11.0;
        update(&mut rec, &mut p, &[off(60)]);
        p.position_beats = 15.5;
        update(&mut rec, &mut p, &[]);
        // The playhead has jumped back; what is heard is still 20 ms before the cycle end.
        p.position_beats = 8.04;
        update(&mut rec, &mut p, &[on(62)]);
        (p, rec)
    }

    #[test]
    fn notes_heard_at_the_end_of_a_pass_stay_in_that_take() {
        let (mut p, mut rec) = late_heard_cycle();
        p.position_beats = 8.07;
        update(&mut rec, &mut p, &[off(62)]);
        // What is heard has jumped too: the next pass.
        p.position_beats = 8.2;
        update(&mut rec, &mut p, &[on(64)]);
        p.position_beats = 10.0;
        update(&mut rec, &mut p, &[off(64)]);
        p.playing = false;
        update(&mut rec, &mut p, &[]);
        let f = p.tracks[0].regions[0]
            .folder
            .as_ref()
            .expect("two passes make a take folder");
        assert_eq!(f.takes.len(), 2);
        let first: Vec<_> = f.takes[0].notes.iter().map(|n| n.pitch).collect();
        assert_eq!(
            first,
            vec![60, 62],
            "the late hit belongs to the first pass"
        );
        let hit = f.takes[0].notes[1];
        // 20 ms before the end of the 8 beats: 8 - 0.04.
        assert!((hit.start - 7.96).abs() < 1e-3, "{}", hit.start);
        let second: Vec<_> = f.takes[1].notes.iter().map(|n| n.pitch).collect();
        assert_eq!(second, vec![64]);
        assert!((f.takes[1].notes[0].start - 0.12).abs() < 1e-3);
    }

    #[test]
    fn stopping_before_the_jump_is_heard_keeps_the_late_notes_in_the_pass() {
        let (mut p, mut rec) = late_heard_cycle();
        p.position_beats = 8.06;
        p.playing = false;
        update(&mut rec, &mut p, &[]);
        let r = &p.tracks[0].regions[0];
        assert!(r.folder.is_none(), "one pass was played");
        let pitches: Vec<_> = r.notes.iter().map(|n| n.pitch).collect();
        assert_eq!(pitches, vec![60, 62]);
        assert!(
            (r.notes[1].start - 7.96).abs() < 1e-3,
            "{}",
            r.notes[1].start
        );
    }

    #[test]
    fn one_cycle_pass_is_an_ordinary_region_and_empty_passes_are_dropped() {
        let mut p = project();
        p.cycle = true;
        p.cycle_start = 0.0;
        p.cycle_end = 8.0;
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        update(&mut rec, &mut p, &[]);
        p.position_beats = 2.0;
        update(&mut rec, &mut p, &[on(60)]);
        p.position_beats = 3.0;
        update(&mut rec, &mut p, &[off(60)]);
        // An empty second pass, then stop.
        p.position_beats = 0.2;
        update(&mut rec, &mut p, &[]);
        p.position_beats = 1.0;
        p.playing = false;
        update(&mut rec, &mut p, &[]);
        let r = &p.tracks[0].regions[0];
        assert!(r.folder.is_none());
        assert_eq!(r.notes.len(), 1);
    }

    #[test]
    fn a_region_that_moved_is_never_written_into() {
        let mut p = Project::empty();
        p.tracks.truncate(1);
        p.tracks[0].regions.clear();
        let mut other = Track::new("Other", TrackKind::Instrument);
        other.regions.push(Region {
            missing: None,
            name: "Mine".into(),
            start_bar: 1.0,
            len_bars: 1.0,
            notes: Vec::new(),
            controls: Vec::new(),
            folder: None,
            generated: None,
            audio: None,
            params: RegionParams::default(),
        });
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        update(&mut rec, &mut p, &[]);
        // The track with the recording is deleted and another one takes its place.
        p.tracks.remove(0);
        p.tracks.insert(0, other);
        p.position_beats = 2.0;
        assert_eq!(
            update(&mut rec, &mut p, &[on(60)]),
            Outcome::Finished(None),
            "the recording is given up"
        );
        assert!(
            p.tracks[0].regions[0].notes.is_empty(),
            "the note went nowhere"
        );
        assert_eq!(p.tracks[0].regions[0].name, "Mine");
        assert!(!rec.active());
    }

    /// The owner's rule: MIDI is recorded on the tracks that sound it. Before, an armed track
    /// was recorded on in place of the selected one, which was the one heard.
    #[test]
    fn the_selected_track_and_the_armed_ones_all_record() {
        let mut p = project();
        p.tracks.push(Track::new("Keys", TrackKind::Instrument));
        p.tracks[1].rec = true;
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Started(0, 0));
        assert_eq!(rec.targets().collect::<Vec<_>>(), [(0, 0), (1, 0)]);
        p.position_beats = 1.0;
        update(&mut rec, &mut p, &[on(60)]);
        p.position_beats = 2.0;
        update(&mut rec, &mut p, &[off(60)]);
        p.playing = false;
        assert_eq!(
            update(&mut rec, &mut p, &[]),
            Outcome::Finished(Some((0, 0)))
        );
        for t in 0..2 {
            assert_eq!(p.tracks[t].regions[0].notes.len(), 1, "track {t}");
        }
        assert_eq!(p.selected_track, 0, "the selection stays");
    }

    /// Nothing in front holds MIDI: no region is made on some other track (before, the first
    /// instrument got one, though nothing sounded on it).
    #[test]
    fn record_with_an_audio_track_in_front_makes_no_region_elsewhere() {
        let mut p = project();
        p.tracks.push(Track::new("Vox", TrackKind::Audio));
        p.selected_track = 1;
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        assert_eq!(update(&mut rec, &mut p, &[on(60)]), Outcome::Nothing);
        assert!(p.tracks[0].regions.is_empty() && !rec.active());
        assert!(p.recording, "Record stays on");
        // Without any MIDI track there is nothing to record on at all.
        p.tracks.remove(0);
        p.selected_track = 0;
        let mut rec = Recorder::default();
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::NoTrack);
        assert!(!p.recording);
    }

    const AUTO: Opts = Opts {
        record: true,
        auto: true,
    };

    /// Two instrument tracks, the first selected.
    fn two_tracks() -> Project {
        let mut p = project();
        p.tracks.push(Track::new("Bass", TrackKind::Instrument));
        p.selected_track = 0;
        p
    }

    #[test]
    fn a_track_gets_its_region_when_a_note_is_routed_to_it() {
        // Record is on with track 0 in front; track 1 listens to a device of its own.
        let mut p = two_tracks();
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        p.position_beats = 4.0;
        assert_eq!(
            update_at(&mut rec, &mut p, AUTO, &[], 0.0),
            Outcome::Started(0, 0)
        );
        assert!(p.tracks[1].regions.is_empty());
        p.position_beats = 9.0;
        update_at(&mut rec, &mut p, AUTO, &[(1, on(40)), (0, on(60))], 0.1);
        p.position_beats = 10.0;
        update_at(&mut rec, &mut p, AUTO, &[(1, off(40)), (0, off(60))], 0.2);
        assert_eq!(rec.targets().collect::<Vec<_>>(), [(0, 0), (1, 0)]);
        p.playing = false;
        assert_eq!(
            update_at(&mut rec, &mut p, AUTO, &[], 0.3),
            Outcome::Finished(Some((0, 0)))
        );
        // Each track has only what was routed to it, at the same song position.
        let (a, b) = (&p.tracks[0].regions[0], &p.tracks[1].regions[0]);
        assert_eq!((a.notes.len(), a.notes[0].pitch), (1, 60));
        assert_eq!((b.notes.len(), b.notes[0].pitch), (1, 40));
        assert_eq!((a.start_bar, a.notes[0].start), (2.0, 5.0));
        assert_eq!((b.start_bar, b.notes[0].start), (3.0, 1.0), "from its bar");
        assert!(!a.name.starts_with('*') && !b.name.starts_with('*'));
    }

    #[test]
    fn what_is_played_while_the_song_plays_is_recorded_without_record() {
        let mut p = two_tracks();
        let mut rec = Recorder::default();
        p.playing = true;
        p.position_beats = 2.0;
        assert_eq!(
            update_at(&mut rec, &mut p, AUTO, &[], 0.0),
            Outcome::Nothing
        );
        assert!(
            !rec.active() && p.tracks[0].regions.is_empty(),
            "no note yet"
        );
        p.position_beats = 5.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, on(60))], 1.0);
        assert!(rec.active() && p.tracks[0].regions[0].name.starts_with('*'));
        p.position_beats = 6.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, off(60))], 2.0);
        let rev = p.song_rev;
        p.playing = false;
        assert_eq!(
            update_at(&mut rec, &mut p, AUTO, &[], 3.0),
            Outcome::Nothing,
            "the selection is left alone"
        );
        let r = &p.tracks[0].regions[0];
        assert_eq!((r.start_bar, r.len_bars), (2.0, 1.0), "bar 2, one bar");
        assert_eq!((r.notes[0].start, r.notes[0].len), (1.0, 1.0));
        assert_eq!(r.name, p.tracks[0].name);
        assert_eq!(p.song_rev, rev + 1);
        assert!(!rec.active() && !p.recording);
        assert_eq!(capture(&mut rec, &mut p), None, "it is in a region already");
        // Turned off: nothing is recorded without Record (it is kept for Capture Recording).
        let off_opts = Opts {
            record: true,
            auto: false,
        };
        p.playing = true;
        update_at(&mut rec, &mut p, off_opts, &[(0, on(62))], 4.0);
        assert_eq!(p.tracks[0].regions.len(), 1);
    }

    #[test]
    fn playing_along_in_a_cycle_makes_takes() {
        let mut p = two_tracks();
        p.cycle = true;
        p.cycle_start = 0.0;
        p.cycle_end = 4.0;
        let mut rec = Recorder::default();
        p.playing = true;
        p.position_beats = 1.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, on(60))], 0.0);
        p.position_beats = 2.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, off(60))], 1.0);
        p.position_beats = 0.5;
        update_at(&mut rec, &mut p, AUTO, &[], 2.0);
        p.position_beats = 1.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, on(64))], 3.0);
        p.position_beats = 3.0;
        // A long pause in a cycle does not end the region: the takes stay together.
        update_at(&mut rec, &mut p, AUTO, &[(0, off(64))], 60.0);
        assert!(rec.active());
        p.playing = false;
        update_at(&mut rec, &mut p, AUTO, &[], 61.0);
        let r = &p.tracks[0].regions[0];
        assert_eq!(r.folder.as_ref().map(|f| f.takes.len()), Some(2));
        assert_eq!(r.start_bar, 1.0);
    }

    #[test]
    fn a_long_pause_ends_the_region_that_playing_along_made() {
        let mut p = two_tracks();
        let mut rec = Recorder::default();
        p.playing = true;
        p.position_beats = 1.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, on(60))], 0.0);
        p.position_beats = 2.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, off(60))], 1.0);
        p.position_beats = 6.0;
        update_at(&mut rec, &mut p, AUTO, &[], 1.0 + IDLE_S - 0.1);
        assert!(rec.active(), "not yet");
        p.position_beats = 13.0;
        update_at(&mut rec, &mut p, AUTO, &[], 1.0 + IDLE_S);
        assert!(!rec.active());
        let r = &p.tracks[0].regions[0];
        assert!(!r.name.starts_with('*'));
        assert_eq!(
            r.len_bars, 1.0,
            "to the bar line after the note, not the playhead"
        );
        // A key held is not a pause.
        p.position_beats = 16.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, on(62))], 20.0);
        p.position_beats = 40.0;
        update_at(&mut rec, &mut p, AUTO, &[], 50.0);
        assert!(rec.active());
        // The next note after a pause starts another region.
        assert_eq!(p.tracks[0].regions.len(), 2);
    }

    #[test]
    fn pressing_record_while_playing_along_starts_a_recording_of_its_own() {
        let mut p = two_tracks();
        let mut rec = Recorder::default();
        p.playing = true;
        p.position_beats = 1.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, on(60))], 0.0);
        p.position_beats = 2.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, off(60))], 0.5);
        p.recording = true;
        p.position_beats = 3.0;
        assert_eq!(
            update_at(&mut rec, &mut p, AUTO, &[], 1.0),
            Outcome::Nothing
        );
        assert!(!p.tracks[0].regions[0].name.starts_with('*'), "kept");
        assert!(p.recording, "playing along does not put Record out");
        p.position_beats = 3.1;
        assert_eq!(
            update_at(&mut rec, &mut p, AUTO, &[], 1.1),
            Outcome::Started(0, 1)
        );
        assert!(rec.by_record());
        // Record let go while the song plays on: the recording ends.
        p.recording = false;
        assert_eq!(
            update_at(&mut rec, &mut p, AUTO, &[], 1.2),
            Outcome::Finished(None)
        );
        assert_eq!(p.tracks[0].regions.len(), 1);
    }

    #[test]
    fn while_audio_is_recorded_what_is_played_is_still_kept() {
        // Record means audio (an armed audio track): the MIDI recorder makes no region of its
        // own for Record, leaves Record alone, and still records what is played along.
        let audio = Opts {
            record: false,
            auto: true,
        };
        let mut p = two_tracks();
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        assert_eq!(
            update_at(&mut rec, &mut p, audio, &[], 0.0),
            Outcome::Nothing
        );
        assert!(p.tracks[0].regions.is_empty());
        p.position_beats = 1.0;
        update_at(&mut rec, &mut p, audio, &[(0, on(60))], 0.1);
        p.position_beats = 2.0;
        update_at(&mut rec, &mut p, audio, &[(0, off(60))], 0.2);
        assert!(!rec.by_record());
        p.playing = false;
        update_at(&mut rec, &mut p, audio, &[], 0.3);
        assert_eq!(p.tracks[0].regions[0].notes.len(), 1);
        assert!(p.recording, "Record is the audio recorder's to put out");
    }

    #[test]
    fn a_region_deleted_before_the_one_being_recorded_does_not_end_it() {
        let mut p = two_tracks();
        let mut earlier = p.tracks[0].regions.clone();
        earlier.push(Region {
            missing: None,
            name: "Earlier".into(),
            start_bar: 1.0,
            len_bars: 1.0,
            notes: Vec::new(),
            controls: Vec::new(),
            folder: None,
            generated: None,
            audio: None,
            params: RegionParams::default(),
        });
        p.tracks[0].regions = earlier;
        let mut rec = Recorder::default();
        p.playing = true;
        p.position_beats = 1.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, on(60))], 0.0);
        assert_eq!(rec.target(), Some((0, 1)));
        p.tracks[0].regions.remove(0);
        p.position_beats = 2.0;
        update_at(&mut rec, &mut p, AUTO, &[(0, off(60))], 0.1);
        assert_eq!(rec.target(), Some((0, 0)), "found again");
        p.playing = false;
        update_at(&mut rec, &mut p, AUTO, &[], 0.2);
        assert_eq!(p.tracks[0].regions[0].notes[0].len, 1.0);
        assert_eq!(p.tracks[0].regions[0].name, p.tracks[0].name);
    }

    #[test]
    fn recording_waits_for_the_count_in() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        p.counting_in = true;
        assert_eq!(update(&mut rec, &mut p, &[]), Outcome::Nothing);
        assert!(!rec.active());
        p.counting_in = false;
        assert!(matches!(
            update(&mut rec, &mut p, &[]),
            Outcome::Started(..)
        ));
    }

    #[test]
    fn capture_makes_a_region_of_what_was_played_along_with_the_song() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.playing = true;
        p.position_beats = 5.0;
        update(&mut rec, &mut p, &[LiveNote::On { pitch: 60, vel: 90 }]);
        p.position_beats = 6.0;
        update(&mut rec, &mut p, &[LiveNote::Off { pitch: 60 }]);
        p.playing = false;
        update(&mut rec, &mut p, &[]);
        let rev = p.song_rev;

        assert_eq!(capture(&mut rec, &mut p), Some((0, 0)));
        let region = &p.tracks[0].regions[0];
        assert_eq!(
            (region.start_bar, region.len_bars),
            (2.0, 1.0),
            "bar 2 of 4/4"
        );
        assert_eq!(region.notes.len(), 1);
        assert_eq!((region.notes[0].start, region.notes[0].len), (1.0, 1.0));
        assert_eq!(region.notes[0].pitch, 60);
        assert_eq!(p.song_rev, rev + 1);
        assert_eq!(capture(&mut rec, &mut p), None, "captured once");
    }

    /// Before, starting the song again threw away what had been played and not captured.
    #[test]
    fn playing_the_song_again_keeps_the_performance_before_it() {
        let mut p = project();
        let mut rec = Recorder::default();
        p.playing = true;
        update(&mut rec, &mut p, &[LiveNote::On { pitch: 60, vel: 90 }]);
        p.playing = false;
        update(&mut rec, &mut p, &[]);
        p.playing = true;
        update(&mut rec, &mut p, &[]);
        assert_eq!(capture(&mut rec, &mut p), Some((0, 0)));
        assert_eq!(p.tracks[0].regions[0].notes[0].pitch, 60);
        assert_eq!(capture(&mut rec, &mut p), None, "captured once");
    }

    const KEEP: Opts = Opts {
        record: true,
        auto: false,
    };

    #[test]
    fn what_is_played_with_the_song_stopped_is_captured_at_the_playhead() {
        let mut p = two_tracks();
        p.tempo = 120.0;
        let mut rec = Recorder::default();
        // Half a second apart at 120: one beat.
        update_at(&mut rec, &mut p, KEEP, &[(1, on(40))], 100.0);
        update_at(&mut rec, &mut p, KEEP, &[(1, off(40)), (1, on(43))], 100.5);
        update_at(&mut rec, &mut p, KEEP, &[(1, off(43))], 101.5);
        assert!(p.tracks[1].regions.is_empty(), "nothing is made by itself");
        // Another track is selected, and the playhead is put at bar 3, beat 2.
        p.selected_track = 0;
        p.position_beats = 9.0;
        assert_eq!(capture(&mut rec, &mut p), Some((1, 0)), "where it sounded");
        let r = &p.tracks[1].regions[0];
        assert_eq!((r.start_bar, r.len_bars), (3.0, 1.0));
        let at: Vec<(u8, f32, f32)> = r.notes.iter().map(|n| (n.pitch, n.start, n.len)).collect();
        assert_eq!(at, [(40, 1.0, 1.0), (43, 2.0, 2.0)]);
        assert_eq!(p.selected_track, 1);
        assert_eq!(capture(&mut rec, &mut p), None);
    }

    #[test]
    fn capture_brings_back_the_performances_newest_first() {
        let mut p = two_tracks();
        let mut rec = Recorder::default();
        // Stopped: two phrases with a long pause between them.
        update_at(&mut rec, &mut p, KEEP, &[(0, on(60))], 0.0);
        update_at(&mut rec, &mut p, KEEP, &[(0, off(60))], 1.0);
        update_at(&mut rec, &mut p, KEEP, &[(0, on(62))], 1.0 + PAUSE_S + 0.5);
        update_at(&mut rec, &mut p, KEEP, &[(0, off(62))], 13.0);
        // The song is started and played along with, then the cycle jumps back.
        p.playing = true;
        p.position_beats = 8.0;
        update_at(&mut rec, &mut p, KEEP, &[(1, on(64))], 14.0);
        p.position_beats = 9.0;
        update_at(&mut rec, &mut p, KEEP, &[(1, off(64))], 15.0);
        p.position_beats = 0.0;
        update_at(&mut rec, &mut p, KEEP, &[], 16.0);
        p.position_beats = 1.0;
        update_at(&mut rec, &mut p, KEEP, &[(1, on(65)), (1, off(65))], 17.0);
        p.playing = false;
        update_at(&mut rec, &mut p, KEEP, &[], 18.0);
        // Nothing was thrown away: the newest comes first.
        let mut got = Vec::new();
        while let Some((t, r)) = capture(&mut rec, &mut p) {
            got.push((t, p.tracks[t].regions[r].notes[0].pitch));
        }
        assert_eq!(got, [(1, 65), (1, 64), (0, 62), (0, 60)]);
    }

    #[test]
    fn only_the_last_performances_are_kept() {
        let mut p = two_tracks();
        let mut rec = Recorder::default();
        for n in 0..(KEPT_PERFORMANCES as u8 + 4) {
            let at = f64::from(n) * (PAUSE_S + 1.0);
            update_at(&mut rec, &mut p, KEEP, &[(0, on(40 + n))], at);
            update_at(&mut rec, &mut p, KEEP, &[(0, off(40 + n))], at + 0.1);
        }
        let mut count = 0;
        while capture(&mut rec, &mut p).is_some() {
            count += 1;
        }
        assert_eq!(
            count,
            KEPT_PERFORMANCES + 1,
            "the current one and those kept"
        );
        assert_eq!(
            p.tracks[0].regions[0].notes[0].pitch,
            40 + 11,
            "the newest first"
        );
    }
}
