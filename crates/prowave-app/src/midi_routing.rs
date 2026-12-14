//! MIDI routing: which tracks hear a message from a MIDI device, and where an External MIDI
//! track's notes go.
//!
//! In: every input port is open at once (`midi_in.rs`), and a message is known by its device
//! (the port's name) and its channel. A track's input is All, or one device, and All channels
//! or one channel:
//!
//! 1. A track that names a device hears that device (on its channel, or all of them), whether
//!    it is selected or not.
//! 2. A message no track takes under rule 1 goes to the tracks whose input is All and that
//!    are in front: the selected track and every record-enabled instrument track (as in Logic),
//!    each through its channel filter. With a MIDI input chosen in the project settings, All
//!    means that port while it is connected.
//! 3. Musical Typing has no device: it always plays the tracks in front.
//!
//! A message goes to a track once, however many rules it matches, and a key goes up on the
//! tracks it went down on, whatever was selected in between.
//!
//! What a track hears is what it records: the app plays [`LiveRouter::route`]'s deliveries on
//! the engine ([`auditions`]) and hands the same deliveries to the recorder.
//!
//! Out: an External MIDI track sends to `Track::midi_port` on `Track::midi_channel` and to
//! every destination in [`TrackMidi::outs`] ([`destinations`]).

use crate::model::{Project, Track, TrackKind};
use crate::piano_roll::Audition;
use crate::recorder::LiveNote;

/// The destinations an External MIDI track can have, the first one included.
pub const MAX_OUTS: usize = 8;

/// One more destination of an External MIDI track: an output port (by name) and a channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiDest {
    pub port: String,
    /// 1-16.
    pub channel: u8,
}

/// A track's MIDI input, and its destinations after the first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackMidi {
    /// The device (an input port's name) the track listens to; `None`: All.
    pub in_port: Option<String>,
    /// The channel it listens to, 1-16; 0: All.
    pub in_channel: u8,
    /// External MIDI: the destinations after `Track::midi_port` and `Track::midi_channel`.
    pub outs: Vec<MidiDest>,
}

impl TrackMidi {
    /// Whether a message on `channel` (1-16) passes the channel filter.
    pub fn passes(&self, channel: u8) -> bool {
        self.in_channel == 0 || self.in_channel == channel
    }
}

/// Whether the track holds MIDI regions that are played in: an instrument or an External MIDI
/// track. These have a MIDI input and are recorded on.
pub fn holds_midi(t: &Track) -> bool {
    matches!(t.kind, TrackKind::Instrument | TrackKind::ExternalMidi)
}

/// Where an External MIDI track's notes go: its first port and channel, then the others. The
/// same port and channel twice counts once, so no note goes out doubled.
pub fn destinations(t: &Track) -> Vec<(String, u8)> {
    let mut out: Vec<(String, u8)> = Vec::new();
    let first = t
        .midi_port
        .iter()
        .map(|port| (port.clone(), t.midi_channel.clamp(1, 16)));
    let more = t
        .midi_io
        .outs
        .iter()
        .map(|d| (d.port.clone(), d.channel.clamp(1, 16)));
    for dest in first.chain(more) {
        if !dest.0.is_empty() && !out.contains(&dest) && out.len() < MAX_OUTS {
            out.push(dest);
        }
    }
    out
}

/// The tracks in front: the selected track (an audio track plays no notes) and every
/// record-enabled instrument or External MIDI track.
pub fn focus_tracks(p: &Project) -> Vec<usize> {
    let mut out = Vec::new();
    if p.tracks
        .get(p.selected_track)
        .is_some_and(|t| t.kind != TrackKind::Audio)
    {
        out.push(p.selected_track);
    }
    for (i, t) in p.tracks.iter().enumerate() {
        if t.rec && holds_midi(t) && !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

/// A message to route: the device it came from (`None`: Musical Typing), its channel (1-16)
/// and what was played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Incoming<'a> {
    pub device: Option<&'a str>,
    pub channel: u8,
    pub note: LiveNote,
}

/// The tracks that hear a message from `device` on `channel` (see the rules at the top), each
/// once. `default_port`: the project's MIDI input when it is set and connected.
pub fn receivers(
    p: &Project,
    default_port: Option<&str>,
    device: Option<&str>,
    channel: u8,
    out: &mut Vec<usize>,
) {
    out.clear();
    let focus = focus_tracks(p);
    let Some(device) = device else {
        out.extend(focus);
        return;
    };
    out.extend(
        p.tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                holds_midi(t)
                    && t.midi_io.in_port.as_deref() == Some(device)
                    && t.midi_io.passes(channel)
            })
            .map(|(i, _)| i),
    );
    if !out.is_empty() || default_port.is_some_and(|d| d != device) {
        return;
    }
    out.extend(focus.into_iter().filter(|&i| {
        let io = &p.tracks[i].midi_io;
        io.in_port.is_none() && io.passes(channel)
    }));
}

/// A key that is down: where it came from and the track it plays.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    device: Option<String>,
    channel: u8,
    pitch: u8,
    track: usize,
}

/// Routes what is played to tracks, and remembers where each key went down so that it goes up
/// there.
#[derive(Default)]
pub struct LiveRouter {
    held: Vec<Held>,
    scratch: Vec<usize>,
}

impl LiveRouter {
    /// Appends to `out` the tracks `ev` goes to, as (track, event).
    pub fn route(
        &mut self,
        p: &Project,
        default_port: Option<&str>,
        ev: Incoming,
        out: &mut Vec<(usize, LiveNote)>,
    ) {
        let same_key = |h: &Held, pitch: u8| {
            h.device.as_deref() == ev.device && h.channel == ev.channel && h.pitch == pitch
        };
        match ev.note {
            LiveNote::On { pitch, .. } => {
                receivers(p, default_port, ev.device, ev.channel, &mut self.scratch);
                // A key that goes down again without having gone up: it goes up first on the
                // tracks that no longer hear it.
                let scratch = &self.scratch;
                self.held.retain(|h| {
                    if !same_key(h, pitch) {
                        return true;
                    }
                    if !scratch.contains(&h.track) && h.track < p.tracks.len() {
                        out.push((h.track, LiveNote::Off { pitch }));
                    }
                    false
                });
                for &track in &self.scratch {
                    self.held.push(Held {
                        device: ev.device.map(str::to_string),
                        channel: ev.channel,
                        pitch,
                        track,
                    });
                    out.push((track, ev.note));
                }
            }
            LiveNote::Off { pitch } => {
                self.held.retain(|h| {
                    if !same_key(h, pitch) {
                        return true;
                    }
                    if h.track < p.tracks.len() {
                        out.push((h.track, ev.note));
                    }
                    false
                });
            }
            LiveNote::Sustain { .. }
            | LiveNote::Bend { .. }
            | LiveNote::Pressure { .. }
            | LiveNote::Cc { .. } => {
                receivers(p, default_port, ev.device, ev.channel, &mut self.scratch);
                out.extend(self.scratch.iter().map(|&track| (track, ev.note)));
            }
        }
    }
}

/// What the engine plays of the deliveries: each key and live controller (sustain, pitch
/// bend, channel pressure, mod wheel / CC) on the track it was routed to.
pub fn auditions(p: &Project, deliveries: &[(usize, LiveNote)], out: &mut Vec<Audition>) {
    for &(track, note) in deliveries {
        if p.tracks
            .get(track)
            .is_none_or(|t| t.kind == TrackKind::Audio)
        {
            continue;
        }
        let track = track.min(usize::from(u16::MAX)) as u16;
        match note {
            LiveNote::On { pitch, vel } => out.push(Audition::On { pitch, vel, track }),
            LiveNote::Off { pitch } => out.push(Audition::OffTrack { pitch, track }),
            LiveNote::Sustain { val } => out.push(Audition::Control {
                track,
                status: 0xb0,
                data1: crate::recorder::SUSTAIN,
                data2: val.min(127),
            }),
            LiveNote::Bend { val } => out.push(Audition::Control {
                track,
                status: 0xe0,
                data1: (val & 0x7f) as u8,
                data2: ((val >> 7) & 0x7f) as u8,
            }),
            LiveNote::Pressure { val } => out.push(Audition::Control {
                track,
                status: 0xd0,
                data1: val.min(127),
                data2: 0,
            }),
            LiveNote::Cc { cc, val } => out.push(Audition::Control {
                track,
                status: 0xb0,
                data1: cc.min(127),
                data2: val.min(127),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::{self, Opts, Recorder};

    const A49: &str = "KOMPLETE KONTROL A49";
    const OP1: &str = "OP-1";

    /// Three instrument tracks and an External MIDI track, the first selected.
    fn project() -> Project {
        let mut p = Project::empty();
        p.tracks.clear();
        for name in ["Keys", "Bass", "Lead"] {
            p.tracks.push(Track::new(name, TrackKind::Instrument));
        }
        p.tracks.push(Track::new("Muse", TrackKind::ExternalMidi));
        p.selected_track = 0;
        p
    }

    fn on(device: Option<&str>, channel: u8, pitch: u8) -> Incoming<'_> {
        Incoming {
            device,
            channel,
            note: LiveNote::On { pitch, vel: 100 },
        }
    }

    fn off(device: Option<&str>, channel: u8, pitch: u8) -> Incoming<'_> {
        Incoming {
            device,
            channel,
            note: LiveNote::Off { pitch },
        }
    }

    fn heard(p: &Project, device: Option<&str>, channel: u8) -> Vec<usize> {
        let mut out = Vec::new();
        receivers(p, None, device, channel, &mut out);
        out
    }

    fn claim(p: &mut Project, track: usize, device: &str, channel: u8) {
        p.tracks[track].midi_io.in_port = Some(device.into());
        p.tracks[track].midi_io.in_channel = channel;
    }

    #[test]
    fn with_every_input_on_all_the_selected_track_hears_every_device() {
        let mut p = project();
        assert_eq!(heard(&p, Some(A49), 1), [0]);
        assert_eq!(heard(&p, Some(OP1), 1), [0], "the second keyboard too");
        assert_eq!(heard(&p, Some(OP1), 10), [0], "on any channel");
        assert_eq!(heard(&p, None, 1), [0], "Musical Typing");
        p.selected_track = 2;
        assert_eq!(heard(&p, Some(A49), 1), [2]);
    }

    #[test]
    fn a_track_that_names_a_device_hears_it_without_being_selected() {
        let mut p = project();
        claim(&mut p, 1, OP1, 0);
        assert_eq!(
            heard(&p, Some(OP1), 1),
            [1],
            "not the selected track as well"
        );
        assert_eq!(heard(&p, Some(OP1), 7), [1]);
        assert_eq!(heard(&p, Some(A49), 1), [0], "the other keyboard: selected");
        // Selected itself, it hears only its device.
        p.selected_track = 1;
        assert_eq!(heard(&p, Some(OP1), 1), [1], "once");
        assert_eq!(heard(&p, Some(A49), 1), [] as [usize; 0]);
        assert_eq!(
            heard(&p, None, 1),
            [1],
            "Musical Typing plays what is in front"
        );
    }

    #[test]
    fn two_devices_on_the_same_channel_play_different_tracks_at_once() {
        let mut p = project();
        claim(&mut p, 1, OP1, 1);
        claim(&mut p, 2, A49, 1);
        assert_eq!(heard(&p, Some(OP1), 1), [1]);
        assert_eq!(heard(&p, Some(A49), 1), [2]);
        // Or the same track: an input on All takes both.
        let p = project();
        assert_eq!(heard(&p, Some(OP1), 1), heard(&p, Some(A49), 1));
    }

    #[test]
    fn the_channels_of_one_device_go_to_different_tracks() {
        // Orchid: chords on channel 1, the performance on 2, the bass on 3.
        let mut p = project();
        claim(&mut p, 1, "Orchid", 3);
        claim(&mut p, 2, "Orchid", 2);
        assert_eq!(heard(&p, Some("Orchid"), 3), [1]);
        assert_eq!(heard(&p, Some("Orchid"), 2), [2]);
        assert_eq!(
            heard(&p, Some("Orchid"), 1),
            [0],
            "not taken: the selected track"
        );
        // Two tracks that ask for the same device and channel both get it: that was asked for.
        claim(&mut p, 3, "Orchid", 2);
        assert_eq!(heard(&p, Some("Orchid"), 2), [2, 3]);
    }

    #[test]
    fn a_channel_filter_on_all_devices_lets_one_channel_through() {
        let mut p = project();
        p.tracks[0].midi_io.in_channel = 10;
        assert_eq!(heard(&p, Some(A49), 10), [0]);
        assert_eq!(heard(&p, Some(A49), 1), [] as [usize; 0]);
        assert_eq!(heard(&p, None, 1), [0], "Musical Typing has no channel");
    }

    #[test]
    fn record_enabled_instruments_are_in_front_with_the_selected_track() {
        let mut p = project();
        p.tracks[2].rec = true;
        assert_eq!(heard(&p, Some(A49), 1), [0, 2]);
        p.selected_track = 2;
        assert_eq!(heard(&p, Some(A49), 1), [2], "once");
        // An audio track in front plays no notes.
        p.tracks.push(Track::new("Vox", TrackKind::Audio));
        p.tracks[2].rec = false;
        p.tracks[4].rec = true;
        p.selected_track = 4;
        assert_eq!(heard(&p, Some(A49), 1), [] as [usize; 0]);
    }

    #[test]
    fn the_projects_midi_input_is_what_all_means_while_it_is_set() {
        let mut p = project();
        claim(&mut p, 1, OP1, 0);
        let mut out = Vec::new();
        receivers(&p, Some(A49), Some(A49), 1, &mut out);
        assert_eq!(out, [0]);
        receivers(&p, Some(A49), Some("Poly D"), 1, &mut out);
        assert!(out.is_empty(), "another port is not All's");
        receivers(&p, Some(A49), Some(OP1), 1, &mut out);
        assert_eq!(out, [1], "a track that names a device still hears it");
        receivers(&p, Some(A49), None, 1, &mut out);
        assert_eq!(out, [0], "Musical Typing");
    }

    #[test]
    fn a_key_goes_up_on_the_track_it_went_down_on() {
        let mut p = project();
        let mut router = LiveRouter::default();
        let mut out = Vec::new();
        router.route(&p, None, on(Some(A49), 1, 60), &mut out);
        // Another track is selected while the key is held.
        p.selected_track = 2;
        router.route(&p, None, off(Some(A49), 1, 60), &mut out);
        assert_eq!(
            out,
            [
                (
                    0,
                    LiveNote::On {
                        pitch: 60,
                        vel: 100
                    }
                ),
                (0, LiveNote::Off { pitch: 60 })
            ]
        );
        // The same pitch on two devices: each release ends its own note.
        out.clear();
        claim(&mut p, 1, OP1, 0);
        router.route(&p, None, on(Some(A49), 1, 64), &mut out);
        router.route(&p, None, on(Some(OP1), 1, 64), &mut out);
        router.route(&p, None, off(Some(OP1), 1, 64), &mut out);
        assert_eq!(out.last(), Some(&(1, LiveNote::Off { pitch: 64 })));
        assert_eq!(out.len(), 3, "the other keyboard's note is still held");
        router.route(&p, None, off(Some(A49), 1, 64), &mut out);
        assert_eq!(out.last(), Some(&(2, LiveNote::Off { pitch: 64 })));
        // A release without a press goes nowhere.
        out.clear();
        router.route(&p, None, off(Some(A49), 1, 20), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn no_event_reaches_a_track_twice() {
        let mut p = project();
        // Selected, record-enabled and naming the device: still once.
        claim(&mut p, 0, OP1, 1);
        p.tracks[0].rec = true;
        let mut router = LiveRouter::default();
        let mut out = Vec::new();
        router.route(&p, None, on(Some(OP1), 1, 60), &mut out);
        assert_eq!(out.len(), 1);
        router.route(&p, None, off(Some(OP1), 1, 60), &mut out);
        assert_eq!(out.len(), 2);
    }

    /// The owner's rule: MIDI is recorded on the tracks that sound it. Whatever the routing,
    /// the tracks the engine is told to play and the tracks that get the notes are the same.
    #[test]
    fn what_a_track_sounds_is_what_it_records() {
        let setups: [fn(&mut Project); 6] = [
            |_| {},
            |p| p.selected_track = 2,
            |p| p.tracks[1].rec = true,
            |p| claim(p, 1, OP1, 0),
            |p| {
                claim(p, 1, OP1, 1);
                claim(p, 3, A49, 0);
                p.tracks[2].rec = true;
            },
            |p| {
                p.tracks[0].midi_io.in_channel = 5;
                claim(p, 2, OP1, 2);
            },
        ];
        for (n, setup) in setups.iter().enumerate() {
            for record in [true, false] {
                let mut p = project();
                setup(&mut p);
                p.playing = true;
                p.recording = record;
                let opts = Opts {
                    record: true,
                    auto: true,
                };
                let mut rec = Recorder::default();
                let mut router = LiveRouter::default();
                let mut sounded: Vec<(u16, u8)> = Vec::new();
                let keys = [
                    (Some(A49), 1, 60),
                    (Some(OP1), 1, 62),
                    (Some(OP1), 2, 64),
                    (Some(A49), 5, 65),
                    (None, 1, 67),
                ];
                for down in [true, false] {
                    p.position_beats += 1.0;
                    let mut deliveries = Vec::new();
                    for (device, channel, pitch) in keys {
                        let ev = if down {
                            on(device, channel, pitch)
                        } else {
                            off(device, channel, pitch)
                        };
                        router.route(&p, None, ev, &mut deliveries);
                    }
                    let mut played = Vec::new();
                    auditions(&p, &deliveries, &mut played);
                    sounded.extend(played.iter().filter_map(|a| match *a {
                        Audition::On { pitch, track, .. } => Some((track, pitch)),
                        _ => None,
                    }));
                    recorder::update_routed(&mut rec, &mut p, opts, &deliveries);
                }
                p.playing = false;
                recorder::update_routed(&mut rec, &mut p, opts, &[]);
                let mut recorded: Vec<(u16, u8)> = p
                    .tracks
                    .iter()
                    .enumerate()
                    .flat_map(|(t, track)| {
                        track
                            .regions
                            .iter()
                            .flat_map(move |r| r.notes.iter().map(move |n| (t as u16, n.pitch)))
                    })
                    .collect();
                sounded.sort_unstable();
                recorded.sort_unstable();
                assert!(!sounded.is_empty(), "setup {n}");
                assert_eq!(sounded, recorded, "setup {n}, Record {record}");
            }
        }
    }

    #[test]
    fn an_external_track_sends_to_each_destination_once() {
        let mut t = Track::new("Muse", TrackKind::ExternalMidi);
        assert!(destinations(&t).is_empty(), "no port");
        t.midi_port = Some("Moog Muse".into());
        t.midi_channel = 1;
        assert_eq!(destinations(&t), [("Moog Muse".to_string(), 1)]);
        t.midi_io.outs = vec![
            MidiDest {
                port: "Subsequent 25".into(),
                channel: 1,
            },
            MidiDest {
                port: "Moog Muse".into(),
                channel: 1,
            },
            MidiDest {
                port: "Moog Muse".into(),
                channel: 2,
            },
        ];
        assert_eq!(
            destinations(&t),
            [
                ("Moog Muse".to_string(), 1),
                ("Subsequent 25".to_string(), 1),
                ("Moog Muse".to_string(), 2)
            ],
            "two devices on one channel, one device on two; the repeat is left out"
        );
        // Without a first port the others still play.
        t.midi_port = None;
        assert_eq!(destinations(&t).len(), 3);
    }

    #[test]
    fn live_controls_are_forwarded_as_audition_controls() {
        let p = project();
        let deliveries = vec![
            (0, LiveNote::Bend { val: 16383 }),
            (0, LiveNote::Sustain { val: 127 }),
            (0, LiveNote::Pressure { val: 64 }),
            (0, LiveNote::Cc { cc: 1, val: 110 }),
        ];
        let mut played = Vec::new();
        auditions(&p, &deliveries, &mut played);
        assert_eq!(
            played,
            vec![
                Audition::Control {
                    track: 0,
                    status: 0xe0,
                    data1: 0x7f,
                    data2: 0x7f,
                },
                Audition::Control {
                    track: 0,
                    status: 0xb0,
                    data1: 64,
                    data2: 127,
                },
                Audition::Control {
                    track: 0,
                    status: 0xd0,
                    data1: 64,
                    data2: 0,
                },
                Audition::Control {
                    track: 0,
                    status: 0xb0,
                    data1: 1,
                    data2: 110,
                },
            ]
        );
    }
}
