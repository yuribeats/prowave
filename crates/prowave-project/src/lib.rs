//! ProWave project file (`.prowave`), Logic Pro equivalent: the `.logicx` project package.
//!
//! A `.prowave` file is a zip archive:
//!
//! ```text
//! project.json      the arrangement (tracks, regions, notes, mixer, transport), see ProjectDoc
//! media/…           audio files used by audio regions, copied in when the project is saved
//! ```
//!
//! The roadmap mentions rkyv for `project.json`; this first version uses plain JSON (serde) so
//! the file stays human-readable and diffable. Every struct uses `#[serde(default)]`, so older
//! files keep loading when fields are added; files from a newer format version are rejected.
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Bumped when the document changes in a way older readers cannot handle.
pub const FORMAT_VERSION: u32 = 1;
pub const PROJECT_JSON: &str = "project.json";
pub const MEDIA_DIR: &str = "media/";
pub const EXTENSION: &str = "prowave";
/// Largest `project.json` accepted when loading (guards against zip bombs).
pub const MAX_JSON_BYTES: u64 = 64 << 20;
/// Most media data extracted from one project (guards against zip bombs filling the disk).
pub const MAX_MEDIA_BYTES: u64 = 16 << 30;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TrackKindDoc {
    #[default]
    Instrument,
    Audio,
    Drummer,
    Bus,
    Output,
    /// Auxiliary channel strip: receives from a bus, has no regions.
    Aux,
    /// Folder (track stack): groups the tracks nested under it, has no sound of its own.
    Folder,
    /// VCA: a fader (with Mute and Solo) that moves the level of the tracks assigned to it.
    Vca,
    /// External MIDI: plays its notes on a MIDI port and channel instead of in the app.
    ExternalMidi,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct NoteDoc {
    /// Beats from the region start.
    pub start: f32,
    pub len: f32,
    pub pitch: u8,
    pub vel: u8,
    /// Muted (not played). Left out of the file when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mute: bool,
    /// The word or syllable sung on the note (its lyric). Left out when empty.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub lyric: String,
}

/// A Vocal Top Line track's part: `score` (its notes are sung, with these settings) or
/// `output` (the audio track holding what the score track with the same `link` sang).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct VocalDoc {
    pub role: String,
    pub link: u64,
    pub voice: String,
    pub color: String,
    pub language: String,
    pub gender: f32,
    pub breathiness: f32,
    pub tension: f32,
    pub voicing: f32,
    pub velocity: f32,
    pub vibrato_depth: f32,
    pub vibrato_rate: f32,
    pub transition_ms: f32,
    /// Where it is sung: `auto`, `mac` or `studio`.
    pub place: String,
    /// The singer: `diffsinger` (also when empty, in files from before CHIMERA) or `chimera`.
    pub singer: String,
    /// CHIMERA's body (0..100 toward the female and the child anatomies), breathiness,
    /// brightness and ring (0..100 each).
    pub body_female: f32,
    pub body_child: f32,
    pub chimera_breathiness: f32,
    pub brightness: f32,
    pub ring: f32,
    /// Novox The Robot's voice preset (empty in files from before Novox: its defaults) and the
    /// knobs over it, in the units shown: formant (% of an adult man's tract), breathiness and
    /// grit (0..100), brightness (-100..100), voices (1..8), vibrato depth (cents) and rate
    /// (Hz), scoop (cents) and portamento (ms).
    pub novox_preset: String,
    pub novox_formant: f32,
    pub novox_breathiness: f32,
    pub novox_grit: f32,
    pub novox_brightness: f32,
    pub novox_voices: f32,
    pub novox_vibrato_depth: f32,
    pub novox_vibrato_rate: f32,
    pub novox_scoop: f32,
    pub novox_portamento: f32,
}

/// One take of a take folder.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct TakeDoc {
    pub notes: Vec<NoteDoc>,
    pub controls: Vec<ControlDoc>,
}

/// A stretch of a take folder that plays one take.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct CompDoc {
    /// Beats from the region start.
    pub start: f32,
    pub end: f32,
    pub take: u32,
}

/// A MIDI controller event (the sustain pedal is controller 64).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct ControlDoc {
    /// Beats from the region start.
    pub start: f32,
    pub num: u8,
    /// 0-127, or 0-16383 for pitch bend (see `Control::val` in the app).
    pub val: u16,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct RegionDoc {
    pub name: String,
    pub start_bar: f32,
    pub len_bars: f32,
    pub notes: Vec<NoteDoc>,
    /// Controller events recorded with the notes (older files have none).
    pub controls: Vec<ControlDoc>,
    /// A take folder's takes and comp (empty for ordinary regions). `notes` and `controls`
    /// then hold what the comp plays.
    pub takes: Vec<TakeDoc>,
    pub comp: Vec<CompDoc>,
    /// Path inside the archive (`media/…`) for audio regions.
    pub audio: Option<String>,
    /// Set when the region's audio file could not be read as the project was saved, so the
    /// archive has no entry for `audio`: the file's path on disk then. The region is kept
    /// whole, and plays again once that file can be read. Left out otherwise (and by older
    /// versions).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_source: String,
    pub mute: bool,
    /// Playback quantize grid in beats.
    pub quantize: Option<f32>,
    pub transpose: i8,
    pub velocity: i8,
    /// Audio regions: gain in dB, fades in quarter-note beats, fade curve ("linear",
    /// "s_curve", anything else = equal power), reverse.
    pub gain_db: f32,
    pub fade_in: f32,
    pub fade_out: f32,
    pub fade_curve: String,
    pub reverse: bool,
    /// Audio regions: where in the file the region starts, in seconds (after a cut).
    pub offset_secs: f64,
    /// Crossfade with the audio region it overlaps (Drag: X-Fade): this region fades in over
    /// the overlap while the earlier one fades out.
    pub crossfade: bool,
    /// Loop (Logic: dragging the upper right corner): how far the region repeats after its
    /// end, in quarter notes; 0 = no loop (older files have none).
    pub loop_beats: f32,
    /// A Pattern region: the steps that make its `notes`.
    pub pattern: Option<PatternDoc>,
    /// A Drummer region: the settings that make its `notes`.
    pub drummer: Option<DrummerDoc>,
    /// Flex Time and Flex Pitch edits of an audio region (`audio` is then the recording).
    pub flex: Option<FlexDoc>,
    /// The region's own colour (Logic: the Colors window), RGB; left out when the region
    /// takes its track's colour (older files have none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    /// Groove Q (MIDI) or Groove Flex (audio) of this region, 0-100 %, when it has its own;
    /// left out when it takes its track's (older files have none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groove_q: Option<u8>,
    /// A rack pattern's identifier and the source beat at this region's left edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rack_source: Option<(u64, f64)>,
}

/// The Flex edit of an audio region.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FlexDoc {
    /// "Slicing", "Rhythmic", "Monophonic", "Polyphonic", "Speed" or "Tempophone".
    pub mode: String,
    /// Flex markers: [seconds into the recording, seconds from the region's start].
    pub markers: Vec<[f64; 2]>,
    /// Flex Pitch: [start, end] (seconds from the region's start) and semitones.
    pub pitch: Vec<FlexPitchDoc>,
    /// The Pitch Editor's note edits (Melodyne-style), when the region has any.
    pub melody: Option<MelodyDoc>,
    /// Follow Tempo: the recording's own beats, from which its markers are made again when
    /// the project's tempo changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow: Option<FollowDoc>,
    /// Groove Flex: the hits found in the recording (seconds into it), from which its markers
    /// are made again whenever the groove, the strength or the tempo changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groove_onsets: Option<Vec<f64>>,
}

/// The beats of a recording that follows the project's tempo.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FollowDoc {
    /// Seconds into the recording of its beat 1 (may be before the file's start).
    pub one_secs: f64,
    /// Seconds into the recording of whole beats in a row.
    pub beats: Vec<f64>,
    /// The quarter note of the first of `beats`, counted from beat 1 (0).
    pub first: i64,
    /// The tempo before the first beat and after the last.
    pub bpm: f64,
}

/// The notes of an audio region as the Pitch Editor edits them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct MelodyDoc {
    /// "Melodic", "Percussive" or "Universal".
    pub algorithm: String,
    pub notes: Vec<NoteEditDoc>,
}

/// One note: where it is in the recording (seconds), as found, and what was changed.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct NoteEditDoc {
    pub start: f64,
    pub end: f64,
    /// The pitch centre found (MIDI note with fraction; 0 for an unpitched note).
    pub pitch: f32,
    /// Where its pitch begins (its musical start).
    pub onset: f64,
    /// Where it now plays (seconds into the recording's timeline).
    pub new_start: f64,
    pub new_end: f64,
    /// Semitones added to the pitch centre.
    pub shift: f32,
    /// Drift and modulation kept, 0 to 2 (1 = as recorded).
    pub drift: f32,
    pub modulation: f32,
    /// Formant shift in semitones.
    pub formant: f32,
    pub gain_db: f32,
}

impl Default for NoteEditDoc {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 0.0,
            pitch: 0.0,
            onset: 0.0,
            new_start: 0.0,
            new_end: 0.0,
            shift: 0.0,
            drift: 1.0,
            modulation: 1.0,
            formant: 0.0,
            gain_db: 0.0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FlexPitchDoc {
    pub start: f64,
    pub end: f64,
    pub semitones: f32,
}

/// The steps of a Pattern region.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct PatternDoc {
    /// Steps in one run of the pattern (1-64).
    pub steps: usize,
    /// Length of a step: "1/4", "1/8", "1/16", "1/32", "1/8T" or "1/16T".
    pub rate: String,
    /// Fraction of a step every second step is pushed back (0-0.5).
    pub swing: f32,
    /// Fraction of a step a note lasts (0.05-1).
    pub gate: f32,
    pub rows: Vec<PatternRowDoc>,
    /// "forward", "backward", "ping_pong" or "random".
    pub direction: String,
    pub seed: u32,
}

impl Default for PatternDoc {
    fn default() -> Self {
        Self {
            steps: 16,
            rate: "1/16".into(),
            swing: 0.0,
            gate: 0.9,
            rows: Vec::new(),
            direction: "forward".into(),
            seed: 1,
        }
    }
}

/// A pitch of a pattern and the velocity of each of its steps (0 = off).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct PatternRowDoc {
    pub pitch: u8,
    pub steps: Vec<u8>,
    /// Chance (percent) each step plays; empty when every step always plays.
    pub chance: Vec<u8>,
    /// Which steps are tied to the one before; empty when none is.
    pub tie: Vec<bool>,
    /// How many times each step repeats; empty when none does.
    pub repeat: Vec<u8>,
}

/// The settings of a Drummer region.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct DrummerDoc {
    /// "rock", "pop", "funk", "jazz", "hip_hop" or "electronic".
    pub style: String,
    pub complexity: u8,
    pub loudness: u8,
    pub swing: u8,
    pub fills: u8,
    /// The kit pieces that play, one bit each: kick, snare, hi-hat, toms, cymbals, percussion.
    pub parts: u8,
    pub seed: u32,
}

impl Default for DrummerDoc {
    fn default() -> Self {
        Self {
            style: "rock".into(),
            complexity: 50,
            loudness: 60,
            swing: 0,
            fills: 30,
            parts: 63,
            seed: 1,
        }
    }
}

/// A plug-in in a track's slot: an Audio Unit, a VST3, or one of Pro Wave's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginDoc {
    /// An Audio Unit's `type:subtype:manufacturer` (e.g. `aufx:DEC :SToy`), a VST3's
    /// `vst3:` and class id in hex, or a built-in plug-in's id.
    pub id: String,
    /// "Manufacturer: Name", shown when the plug-in is not installed.
    pub name: String,
    /// The plug-in's settings, base64: an Audio Unit's class info property list, a VST3's
    /// component and controller state.
    pub state: String,
    pub bypass: bool,
    /// `au` or `vst3`; empty for built-in plug-ins and in projects saved before VST3 support
    /// (those slots are Audio Units or built-in).
    pub format: String,
    /// An effect's side-chain source: the `TrackDoc::key_id` of the track whose sound feeds
    /// its side-chain input; 0 for none.
    pub sidechain: u64,
}

/// One more destination of an External MIDI track: an output port (by name) and a channel, 1-16.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct MidiOutDoc {
    pub port: String,
    pub channel: u8,
}

impl Default for MidiOutDoc {
    fn default() -> Self {
        Self {
            port: String::new(),
            channel: 1,
        }
    }
}

fn is_zero_u8(n: &u8) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct TrackDoc {
    pub name: String,
    pub kind: TrackKindDoc,
    pub color: [u8; 3],
    pub mute: bool,
    pub solo: bool,
    pub volume_db: f32,
    pub pan: f32,
    pub inserts: Vec<String>,
    pub instrument: Option<String>,
    /// Library category of the loaded patch.
    pub category: Option<String>,
    pub transpose: i8,
    pub velocity: i8,
    pub key_limit: (u8, u8),
    pub vel_limit: (u8, u8),
    pub send_bus: Option<u8>,
    pub send_level: f32,
    pub send_pre: bool,
    /// The effects of the channel strip, first to last (`inserts` has their names for older
    /// versions of the program).
    pub fx: Vec<InsertDoc>,
    /// All sends of the strip (the first is also in `send_bus`, `send_level` and `send_pre`).
    pub sends: Vec<SendDoc>,
    /// Automation: "Off", "Read", "Touch", "Latch" or "Write", and the points (beat, value)
    /// of the fader (dB) and pan lanes.
    pub auto_mode: String,
    /// Points as [beat, value, curve].
    pub auto_volume: Vec<[f64; 3]>,
    pub auto_pan: Vec<[f64; 3]>,
    /// The lanes of the effect parameters; a point's value is a position 0..=1 along the
    /// parameter's range.
    pub auto_fx: Vec<AutoFxDoc>,
    /// Mute's lane (1 muted, 0 playing), the lanes of the sends' levels and of plug-in
    /// parameters.
    pub auto_mute: Vec<[f64; 3]>,
    pub auto_sends: Vec<AutoSendDoc>,
    pub auto_plugins: Vec<AutoPluginDoc>,
    /// Automation Mode's view of the track: the parameter its own lane shows and the lanes
    /// under it ("volume", "pan", "mute", "send:1", "fx:0:3", "plugin:1:42").
    pub auto_shown: String,
    pub auto_lanes: Vec<String>,
    /// The mix group of the track (index into `ProjectDoc::groups`).
    pub group: Option<usize>,
    /// Individual track height (factor of the global track zoom).
    pub height: f32,
    /// Folder nesting level, 0 at the top. A track belongs to the closest `Folder` track above
    /// it that has a lower level (files from before folders load with 0, i.e. no nesting).
    pub indent: u8,
    /// A `Folder` track whose tracks are hidden in the Tracks area.
    pub folded: bool,
    /// Hidden in the Tracks area (Logic: the track header's Hide key, Control-H); it still
    /// plays. Shown again while Track > Show Hidden Tracks (H) is on.
    pub hidden: bool,
    /// The `Vca` track (its index in `tracks`) that controls this track's level.
    pub vca: Option<usize>,
    /// The number plug-ins on other tracks name this track by as their side-chain source
    /// (`PluginDoc::sidechain`); 0 for a track that feeds none.
    pub key_id: u64,
    /// External MIDI tracks: the MIDI output port (by name) and the channel, 1-16.
    pub midi_port: Option<String>,
    pub midi_channel: u8,
    /// External MIDI: the program and bank sent when the track is routed (absent: none).
    pub midi_program: Option<u8>,
    pub midi_bank: Option<u16>,
    /// The MIDI input the track listens to: the input port (by name; absent: all of them) and
    /// the channel, 1-16 (0 or absent: all). Older files have neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_in_port: Option<String>,
    #[serde(skip_serializing_if = "is_zero_u8")]
    pub midi_in_channel: u8,
    /// External MIDI tracks: the destinations after `midi_port` and `midi_channel`, which
    /// stay the first one (older versions of the program send to that one only).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub midi_outs: Vec<MidiOutDoc>,
    /// SoundFont instrument: the `.sf2` file (its path) and the preset's bank and program.
    pub soundfont: Option<String>,
    pub soundfont_bank: u16,
    pub soundfont_program: u8,
    /// Audio Units (macOS): the instrument, and the Audio FX in order.
    pub au_instrument: Option<PluginDoc>,
    pub au_effects: Vec<PluginDoc>,
    /// The icon the user picked (`IconKind::name`); absent or unknown names give the automatic one.
    pub icon: Option<String>,
    /// Audio tracks: the first input channel they record (0 is Input 1), and whether they
    /// record it and the next one as a stereo pair.
    pub input: u16,
    pub input_stereo: bool,
    /// The bus the track plays into; 0 is Stereo Out.
    pub output: u8,
    /// MIDI FX, first to last.
    pub midi_fx: Vec<MidiFxDoc>,
    /// The Groove Track, and the tracks that follow it.
    pub groove: bool,
    pub follow_groove: bool,
    /// Follow Rack Groove: the notes play with the feel of a drum class of a Channel Rack
    /// (older files have none: off).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_rack: Option<FollowRackDoc>,
    /// Vocal Top Line (older files have none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vocal: Option<VocalDoc>,
    pub regions: Vec<RegionDoc>,
}

/// A track's Follow Rack Groove setting.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FollowRackDoc {
    pub on: bool,
    /// Which rack: 0 the first track playing a Channel Rack, 1 the second…
    pub rack: u8,
    /// "auto" (or empty) or a drum class id ("closed_hat", "snare", "kick"…).
    pub class: String,
    /// The groove's velocities accent the notes.
    pub velocity: bool,
    /// Groove Q (MIDI tracks) or Groove Flex (audio tracks): how far, 0-100 %, the track's
    /// notes or hits are pulled to where the rack plays the class's steps (older files: 0).
    pub groove_q: u8,
    /// Groove Live: keys played live wait for a step the groove plays late.
    pub live: bool,
}

/// One effect of a channel strip: its kind ("Channel EQ", "Compressor", "Space D", "Tape Delay",
/// "Chorus", "Phaser", "Overdrive" or "Filter"), whether it is bypassed and its settings.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct InsertDoc {
    pub kind: String,
    pub bypass: bool,
    pub params: Vec<f32>,
}

/// The automation lane of one effect parameter.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct AutoFxDoc {
    pub slot: u8,
    pub param: u8,
    pub points: Vec<[f64; 3]>,
}

/// The automation lane of one send's level (0..=1).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct AutoSendDoc {
    pub slot: u8,
    pub points: Vec<[f64; 3]>,
}

/// The automation lane of one plug-in parameter: the slot (0 the instrument, `k + 1` Audio
/// FX `k`), the parameter, the plug-in it was made for, its range, and the points as
/// positions 0..=1 along that range.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct AutoPluginDoc {
    pub slot: u8,
    pub param: u32,
    pub plugin: String,
    pub lo: f32,
    pub hi: f32,
    pub stepped: bool,
    pub points: Vec<[f64; 3]>,
}

/// A mix group: tracks whose faders, pans, Mute and Solo move together as the flags say.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct GroupDoc {
    pub name: String,
    pub volume: bool,
    pub pan: bool,
    pub mute: bool,
    pub solo: bool,
}

impl Default for GroupDoc {
    fn default() -> Self {
        Self {
            name: String::new(),
            volume: true,
            pan: true,
            mute: true,
            solo: true,
        }
    }
}

/// One send of a channel strip.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct SendDoc {
    pub bus: u8,
    pub level: f32,
    pub pre: bool,
}

/// One MIDI FX of a track: its kind ("transposer", "velocity", "scale", "chord", "repeater",
/// "step_arpeggiator", "randomizer", "modulator" or "scripter"; "arpeggiator" is the
/// Arpeggiator of files from before its step pattern), whether it is on and its settings as
/// numbers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct MidiFxDoc {
    pub kind: String,
    pub on: bool,
    pub settings: Vec<f32>,
    /// The program of a "scripter".
    pub script: String,
}

impl Default for MidiFxDoc {
    fn default() -> Self {
        Self {
            kind: String::new(),
            on: true,
            settings: Vec::new(),
            script: String::new(),
        }
    }
}

impl Default for TrackDoc {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: TrackKindDoc::Instrument,
            color: [0x4e, 0xb0, 0x4a],
            mute: false,
            solo: false,
            volume_db: 0.0,
            pan: 0.0,
            inserts: Vec::new(),
            instrument: None,
            category: None,
            transpose: 0,
            velocity: 0,
            key_limit: (0, 127),
            vel_limit: (1, 127),
            send_bus: None,
            send_level: 0.0,
            send_pre: false,
            fx: Vec::new(),
            sends: Vec::new(),
            auto_mode: "Read".into(),
            auto_volume: Vec::new(),
            auto_pan: Vec::new(),
            auto_fx: Vec::new(),
            auto_mute: Vec::new(),
            auto_sends: Vec::new(),
            auto_plugins: Vec::new(),
            auto_shown: String::new(),
            auto_lanes: Vec::new(),
            group: None,
            height: 1.0,
            indent: 0,
            folded: false,
            hidden: false,
            vca: None,
            key_id: 0,
            midi_port: None,
            midi_channel: 1,
            midi_program: None,
            midi_bank: None,
            midi_in_port: None,
            midi_in_channel: 0,
            midi_outs: Vec::new(),
            soundfont: None,
            soundfont_bank: 0,
            soundfont_program: 0,
            au_instrument: None,
            au_effects: Vec::new(),
            icon: None,
            input: 0,
            input_stereo: false,
            output: 0,
            midi_fx: Vec::new(),
            groove: false,
            follow_groove: false,
            follow_rack: None,
            vocal: None,
            regions: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ProjectDoc {
    pub format_version: u32,
    pub name: String,
    pub tempo: f32,
    pub sig: (u8, u8),
    pub key: String,
    pub position_beats: f64,
    pub cycle: bool,
    pub cycle_start: f64,
    pub cycle_end: f64,
    pub metronome: bool,
    pub count_in: bool,
    /// The Note Pad's text.
    pub notes: String,
    pub master_vol: f32,
    /// The effects on the Stereo Out strip (the master bus), in order.
    pub master_fx: Vec<InsertDoc>,
    /// The plug-in effects on the Stereo Out strip (Audio Units, VST3s, Pro Wave's own), in
    /// order, after `master_fx`. Absent in projects from before they could go there.
    pub master_plugins: Vec<PluginDoc>,
    /// The Stereo Out strip's automation: its fader (dB) and its effects' parameters, and the
    /// parameter its lane shows.
    pub master_auto_volume: Vec<[f64; 3]>,
    pub master_auto_fx: Vec<AutoFxDoc>,
    /// Lanes of the Stereo Out's plug-in parameters (slot `k + 1`: plug-in `k`).
    pub master_auto_plugins: Vec<AutoPluginDoc>,
    pub master_auto_shown: String,
    pub selected_track: usize,
    pub tracks: Vec<TrackDoc>,
    /// Mix groups.
    pub groups: Vec<GroupDoc>,
    /// Tempo changes after the start (Tempo track); `tempo` is the tempo at the start.
    pub tempo_changes: Vec<TempoChangeDoc>,
    /// Whether the start tempo ramps to the first tempo change (a tempo curve).
    pub tempo_ramp: bool,
    /// Marker track.
    pub markers: Vec<MarkerDoc>,
    /// Signature track: time-signature changes after bar 1 (`sig` is the first bar's).
    pub sig_changes: Vec<SigChangeDoc>,
    /// SMPTE frame rate: "24", "25", "29.97" (non-drop), "29.97df" (drop frame) or "30".
    pub smpte_rate: String,
    /// SMPTE time of the project start: hours, minutes, seconds, frames.
    pub smpte_start: [u8; 4],
    /// MIDI output port (by name) that sends MIDI Time Code, if any.
    pub mtc_out: Option<String>,
    /// MIDI input port (by name) that Pro Wave chases MIDI Time Code from, if any.
    pub mtc_in: Option<String>,
    /// Metronome click level in dB (Project Settings > Metronome); `None` keeps the default.
    pub click_volume_db: Option<f32>,
    /// Whether the first beat of a bar has the higher click; `None` keeps the default (yes).
    pub click_accent: Option<bool>,
    /// Bars of count-in before recording, 1 to 4. Files from before this setting have 0: one.
    pub count_in_bars: u8,
    /// Frequency of A4 in Hz (Project Settings > Tuning); `None` is 440.
    pub tuning_hz: Option<f32>,
    /// MIDI input port (by name) that plays live notes; `None` picks the first keyboard.
    pub midi_in_port: Option<String>,
    /// MIDI input port (by name) whose clock the song follows (start, stop, position, tempo).
    pub midi_clock_in: Option<String>,
    /// Track > Show Master Track: the master strip under the tracks.
    pub show_master_track: bool,
    /// Names of the track-header parts that are hidden (Track > Configure Track Header).
    pub header_hidden: Vec<String>,
    /// The heights (points) the panes under the Tracks area were dragged to, by pane
    /// ("mixer", "piano_roll", "channel_rack", "pitch_editor"); a pane not listed opens at
    /// its own height.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub pane_heights: std::collections::BTreeMap<String, f32>,
    /// Where the project was last bounced to, for the file panel of the next bounce. Absent
    /// until the project is bounced, and in files from before it was kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_bounce: Option<BounceTargetDoc>,
}

/// The file a bounce was written to: its folder, and its name without the extension.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct BounceTargetDoc {
    pub folder: String,
    pub name: String,
}

/// A time-signature change: `num/den` from the start of the 1-based `bar` on.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct SigChangeDoc {
    pub bar: u32,
    pub num: u8,
    pub den: u8,
}

/// A marker from `beat` (quarter notes from the start) on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct MarkerDoc {
    pub beat: f64,
    pub name: String,
    pub color: [u8; 3],
}

/// A tempo change: `bpm` from `beat` (quarter notes from the start) on.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct TempoChangeDoc {
    pub beat: f64,
    pub bpm: f32,
    /// Moves in a straight line to the next change's tempo instead of holding (a tempo curve).
    pub ramp: bool,
}

impl Default for ProjectDoc {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            name: "Untitled".into(),
            tempo: 120.0,
            sig: (4, 4),
            key: "Cmaj".into(),
            position_beats: 0.0,
            cycle: false,
            cycle_start: 0.0,
            cycle_end: 16.0,
            metronome: false,
            count_in: true,
            notes: String::new(),
            master_vol: 0.8,
            master_fx: Vec::new(),
            master_plugins: Vec::new(),
            master_auto_volume: Vec::new(),
            master_auto_fx: Vec::new(),
            master_auto_plugins: Vec::new(),
            master_auto_shown: String::new(),
            selected_track: 0,
            tracks: Vec::new(),
            groups: Vec::new(),
            tempo_changes: Vec::new(),
            tempo_ramp: false,
            markers: Vec::new(),
            sig_changes: Vec::new(),
            smpte_rate: "25".into(),
            smpte_start: [1, 0, 0, 0],
            mtc_out: None,
            mtc_in: None,
            click_volume_db: None,
            click_accent: None,
            count_in_bars: 1,
            tuning_hz: None,
            midi_in_port: None,
            midi_clock_in: None,
            show_master_track: false,
            header_hidden: Vec::new(),
            pane_heights: std::collections::BTreeMap::new(),
            last_bounce: None,
        }
    }
}

#[derive(Debug)]
pub enum ProjectError {
    Io(std::io::Error),
    Zip(String),
    Json(String),
    /// The file was written by a newer ProWave.
    NewerVersion(u32),
    /// Not a ProWave project (no `project.json`).
    NotAProject,
    /// The archive unpacks to more than the limit (bytes).
    TooLarge(u64),
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "i/o error: {e}"),
            Self::Zip(e) => write!(f, "invalid project archive: {e}"),
            Self::Json(e) => write!(f, "invalid project.json: {e}"),
            Self::NewerVersion(v) => write!(
                f,
                "project format {v} is newer than this ProWave (supports {FORMAT_VERSION})"
            ),
            Self::NotAProject => write!(f, "not a ProWave project (project.json missing)"),
            Self::TooLarge(limit) => write!(f, "project unpacks to more than {limit} bytes"),
        }
    }
}

impl std::error::Error for ProjectError {}

impl From<std::io::Error> for ProjectError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<zip::result::ZipError> for ProjectError {
    fn from(e: zip::result::ZipError) -> Self {
        Self::Zip(e.to_string())
    }
}

/// An audio file to embed: `source` on disk is stored at `zip_path` (`media/…`) in the archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaFile {
    pub zip_path: String,
    pub source: PathBuf,
    /// A project archive that already holds this audio, and its entry there. When `source`
    /// cannot be read, the entry's bytes are copied over as they are (not unpacked, so an
    /// entry that is damaged is kept too).
    pub carry: Option<(PathBuf, String)>,
}

impl MediaFile {
    pub fn new(zip_path: impl Into<String>, source: impl Into<PathBuf>) -> Self {
        Self {
            zip_path: zip_path.into(),
            source: source.into(),
            carry: None,
        }
    }
}

/// True if `p` is a safe archive-relative media path: `media/<name>` with no `..`, root,
/// drive letter or backslash, so `media_dir.join(p)` stays inside `media_dir`. Paths read from
/// `project.json` must pass this before they are opened.
pub fn is_media_path(p: &str) -> bool {
    let Some(rest) = p.strip_prefix(MEDIA_DIR) else {
        return false;
    };
    !rest.is_empty()
        && !p.contains(['\\', ':', '\0'])
        && rest
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Archive path for the `index`-th media file: `media/<index>_<file name>`, with any character
/// that is not safe in a file name replaced by `_`.
pub fn media_path(index: usize, source: &Path) -> String {
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio");
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{MEDIA_DIR}{index}_{clean}")
}

/// Writes the project to `path`. The archive is written next to it first and then renamed, so
/// a failed save never destroys the previous file.
///
/// A media file that cannot be read does not stop the save: its bytes are taken from
/// [`MediaFile::carry`] when that is there, and otherwise the file is left out, the audio
/// regions that use it are saved with [`RegionDoc::audio_source`] set, and it is returned (the
/// caller tells the user). Everything else is saved.
pub fn save(
    path: &Path,
    doc: &ProjectDoc,
    media: &[MediaFile],
) -> Result<Vec<MediaFile>, ProjectError> {
    let tmp = path.with_extension(format!("{EXTENSION}.tmp"));
    let written = write_archive(&tmp, doc, media);
    if written.is_err() {
        // Do not leave a half-written archive behind.
        let _ = std::fs::remove_file(&tmp);
    }
    let missing = written?;
    std::fs::rename(&tmp, path)?;
    Ok(missing)
}

/// Copies `m.source` into the archive. `Ok(false)` when the file cannot be read (nothing of it
/// is left in the archive); an error only when the archive cannot be written.
fn embed_source(
    zip: &mut ZipWriter<File>,
    m: &MediaFile,
    options: SimpleFileOptions,
) -> Result<bool, ProjectError> {
    let Ok(mut f) = File::open(&m.source) else {
        return Ok(false);
    };
    zip.start_file(m.zip_path.as_str(), options)?;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match f.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => zip.write_all(&buf[..n])?,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => {
                // The file went away half read (a drive pulled out): no part of it stays.
                zip.abort_file()?;
                return Ok(false);
            }
        }
    }
}

/// The archives media is carried over from, each opened once (`None`: it cannot be opened).
type Archives = Vec<(PathBuf, Option<ZipArchive<File>>)>;

/// Copies the entry [`MediaFile::carry`] names into the archive, byte for byte. `Ok(false)`
/// when there is none or that archive does not have it.
fn embed_carried(
    zip: &mut ZipWriter<File>,
    m: &MediaFile,
    archives: &mut Archives,
) -> Result<bool, ProjectError> {
    let Some((archive, entry)) = &m.carry else {
        return Ok(false);
    };
    let at = match archives.iter().position(|(p, _)| p == archive) {
        Some(at) => at,
        None => {
            let opened = File::open(archive)
                .ok()
                .and_then(|f| ZipArchive::new(f).ok());
            archives.push((archive.clone(), opened));
            archives.len() - 1
        }
    };
    let Some(old) = archives[at].1.as_mut() else {
        return Ok(false);
    };
    let Some(index) = old.index_for_name(entry) else {
        return Ok(false);
    };
    let Ok(file) = old.by_index_raw(index) else {
        return Ok(false);
    };
    zip.raw_copy_file_rename(file, m.zip_path.as_str())?;
    Ok(true)
}

fn write_archive(
    tmp: &Path,
    doc: &ProjectDoc,
    media: &[MediaFile],
) -> Result<Vec<MediaFile>, ProjectError> {
    let mut missing = Vec::new();
    {
        let mut zip = ZipWriter::new(File::create(tmp)?);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        // Audio barely compresses: store it as-is (also faster to save and load).
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(true);
        let mut archives = Archives::new();
        for m in media {
            if !is_media_path(&m.zip_path) {
                return Err(ProjectError::Zip(format!("bad media path {}", m.zip_path)));
            }
            if !embed_source(&mut zip, m, stored)? && !embed_carried(&mut zip, m, &mut archives)? {
                missing.push(m.clone());
            }
        }
        // The document last: it says which of the media could not be put in.
        let mut doc = doc.clone();
        doc.format_version = FORMAT_VERSION;
        for r in doc.tracks.iter_mut().flat_map(|t| t.regions.iter_mut()) {
            let lost = r
                .audio
                .as_ref()
                .and_then(|a| missing.iter().find(|m| &m.zip_path == a));
            if let Some(m) = lost {
                r.audio_source = m.source.to_string_lossy().into_owned();
            }
        }
        let json =
            serde_json::to_vec_pretty(&doc).map_err(|e| ProjectError::Json(e.to_string()))?;
        zip.start_file(PROJECT_JSON, deflated)?;
        zip.write_all(&json)?;
        zip.finish()?;
    }
    Ok(missing)
}

/// The media entries (`media/…`) of the project archive at `path`.
pub fn media_names(path: &Path) -> Result<Vec<String>, ProjectError> {
    let zip = ZipArchive::new(File::open(path)?)?;
    Ok(zip
        .file_names()
        .filter_map(|n| n.ok())
        .filter(|n| is_media_path(n))
        .map(|n| n.into_owned())
        .collect())
}

/// Reads `path`. Media files are extracted into `media_dir` (keeping their `media/…` names);
/// the returned document's audio paths stay archive-relative, so resolve them with
/// `media_dir.join(path)`. Entries outside `media/` or escaping the folder are ignored. A media
/// entry that cannot be unpacked (damaged) is left out, and the rest of the project loads.
pub fn load(path: &Path, media_dir: &Path) -> Result<ProjectDoc, ProjectError> {
    load_with_limits(path, media_dir, MAX_JSON_BYTES, MAX_MEDIA_BYTES)
}

fn load_with_limits(
    path: &Path,
    media_dir: &Path,
    max_json: u64,
    max_media: u64,
) -> Result<ProjectDoc, ProjectError> {
    let mut zip = ZipArchive::new(File::open(path)?)?;
    let doc: ProjectDoc = {
        let mut entry = zip
            .by_name(PROJECT_JSON)
            .map_err(|_| ProjectError::NotAProject)?;
        let mut json = String::new();
        // Read at most one byte past the limit, so a bomb is detected without unpacking it.
        (&mut entry).take(max_json + 1).read_to_string(&mut json)?;
        if json.len() as u64 > max_json {
            return Err(ProjectError::TooLarge(max_json));
        }
        serde_json::from_str(&json).map_err(|e| ProjectError::Json(e.to_string()))?
    };
    if doc.format_version > FORMAT_VERSION {
        return Err(ProjectError::NewerVersion(doc.format_version));
    }
    let mut budget = max_media;
    for i in 0..zip.len() {
        let Ok(mut entry) = zip.by_index(i) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        // `enclosed_name` refuses absolute paths and `..` (zip-slip).
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        if !rel.starts_with("media") {
            continue;
        }
        let out = media_dir.join(&rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = File::create(&out)?;
        let Ok(copied) = std::io::copy(&mut (&mut entry).take(budget + 1), &mut f) else {
            // A damaged entry: no half-unpacked file is left to be taken for the audio.
            drop(f);
            let _ = std::fs::remove_file(&out);
            continue;
        };
        if copied > budget {
            drop(f);
            let _ = std::fs::remove_dir_all(media_dir);
            return Err(ProjectError::TooLarge(max_media));
        }
        budget -= copied;
    }
    Ok(doc)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample_doc() -> ProjectDoc {
        ProjectDoc {
            name: "Song".into(),
            tempo: 98.5,
            cycle: true,
            tracks: vec![
                TrackDoc {
                    name: "Keys".into(),
                    inserts: vec!["Channel EQ".into()],
                    instrument: Some("E-Piano".into()),
                    category: Some("Keyboards".into()),
                    key_limit: (36, 96),
                    send_bus: Some(3),
                    regions: vec![RegionDoc {
                        name: "Keys".into(),
                        start_bar: 1.0,
                        len_bars: 4.0,
                        notes: vec![
                            NoteDoc {
                                start: 0.5,
                                len: 1.0,
                                pitch: 60,
                                vel: 90,
                                mute: false,
                                lyric: "row".into(),
                            },
                            NoteDoc {
                                start: 2.0,
                                len: 0.5,
                                pitch: 62,
                                vel: 80,
                                mute: true,
                                lyric: String::new(),
                            },
                        ],
                        quantize: Some(0.25),
                        ..RegionDoc::default()
                    }],
                    ..TrackDoc::default()
                },
                TrackDoc {
                    name: "Vox".into(),
                    kind: TrackKindDoc::Audio,
                    regions: vec![RegionDoc {
                        name: "take".into(),
                        audio: Some("media/0_take 1.wav".into()),
                        ..RegionDoc::default()
                    }],
                    ..TrackDoc::default()
                },
            ],
            ..ProjectDoc::default()
        }
    }

    #[test]
    fn round_trip_keeps_document_and_media() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("take 1.wav");
        std::fs::write(&audio, b"RIFF fake audio bytes").unwrap();
        let file = dir.path().join("song.prowave");
        let media = vec![MediaFile::new(media_path(0, &audio), &audio)];
        assert_eq!(media[0].zip_path, "media/0_take 1.wav");
        save(&file, &sample_doc(), &media).unwrap();

        let out = dir.path().join("extracted");
        let doc = load(&file, &out).unwrap();
        assert_eq!(doc, sample_doc());
        let bytes = std::fs::read(out.join("media/0_take 1.wav")).unwrap();
        assert_eq!(bytes, b"RIFF fake audio bytes");
        assert!(!file.with_extension("prowave.tmp").exists());
    }

    #[test]
    fn aux_and_folder_tracks_round_trip_with_their_nesting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stack.prowave");
        let track = |name: &str, kind, indent, folded| TrackDoc {
            name: name.into(),
            kind,
            indent,
            folded,
            ..TrackDoc::default()
        };
        let doc = ProjectDoc {
            tracks: vec![
                track("Drums", TrackKindDoc::Folder, 0, true),
                track("Kick", TrackKindDoc::Instrument, 1, false),
                track("Sub", TrackKindDoc::Folder, 1, false),
                track("Rev", TrackKindDoc::Aux, 0, false),
            ],
            ..ProjectDoc::default()
        };
        save(&file, &doc, &[]).unwrap();
        let back = load(&file, &dir.path().join("m")).unwrap();
        assert_eq!(back, doc);
        assert_eq!(back.tracks[0].kind, TrackKindDoc::Folder);
        assert!(back.tracks[0].folded && back.tracks[2].indent == 1);
        assert_eq!(back.tracks[3].kind, TrackKindDoc::Aux);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("old.prowave");
        let mut zip = ZipWriter::new(File::create(&file).unwrap());
        zip.start_file(PROJECT_JSON, SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"format_version":1,"name":"Old","tracks":[{"name":"A"}]}"#)
            .unwrap();
        zip.finish().unwrap();
        let doc = load(&file, &dir.path().join("m")).unwrap();
        assert_eq!(doc.name, "Old");
        assert_eq!(doc.tempo, 120.0);
        assert_eq!(doc.tracks[0].vel_limit, (1, 127));
        assert_eq!((doc.tracks[0].indent, doc.tracks[0].folded), (0, false));
    }

    #[test]
    fn rejects_newer_versions_and_non_projects() {
        let dir = tempfile::tempdir().unwrap();
        let newer = dir.path().join("new.prowave");
        let mut zip = ZipWriter::new(File::create(&newer).unwrap());
        zip.start_file(PROJECT_JSON, SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"format_version":99}"#).unwrap();
        zip.finish().unwrap();
        assert!(matches!(
            load(&newer, dir.path()),
            Err(ProjectError::NewerVersion(99))
        ));

        let other = dir.path().join("other.zip");
        let mut zip = ZipWriter::new(File::create(&other).unwrap());
        zip.start_file("readme.txt", SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();
        assert!(matches!(
            load(&other, dir.path()),
            Err(ProjectError::NotAProject)
        ));

        let junk = dir.path().join("junk.prowave");
        std::fs::write(&junk, b"not a zip").unwrap();
        assert!(matches!(load(&junk, dir.path()), Err(ProjectError::Zip(_))));
    }

    #[test]
    fn entries_outside_media_or_escaping_are_not_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("evil.prowave");
        let mut zip = ZipWriter::new(File::create(&file).unwrap());
        zip.start_file(PROJECT_JSON, SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"{}").unwrap();
        zip.start_file("../escape.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"x").unwrap();
        zip.start_file("other/file.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
        let out = dir.path().join("out");
        load(&file, &out).unwrap();
        assert!(!dir.path().join("escape.txt").exists());
        assert!(!out.join("other").exists());
    }

    #[test]
    fn save_refuses_media_paths_outside_media() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        std::fs::write(&src, b"x").unwrap();
        let bad = [MediaFile::new("../a.wav", src)];
        assert!(save(&dir.path().join("p.prowave"), &ProjectDoc::default(), &bad).is_err());
        assert!(
            !dir.path().join("p.prowave.tmp").exists(),
            "temp file cleaned up"
        );
    }

    #[test]
    fn only_plain_media_paths_are_accepted() {
        assert!(is_media_path("media/0_kick.wav"));
        assert!(is_media_path("media/sub/1_vox.aif"));
        for bad in [
            "media/",
            "media/../secret.wav",
            "media/a/../../x.wav",
            "media//x.wav",
            "media/./x.wav",
            "media\\..\\x.wav",
            "media/C:/Windows/x.wav",
            "/etc/passwd",
            "C:\\Users\\me\\private.wav",
            "other/x.wav",
        ] {
            assert!(!is_media_path(bad), "{bad}");
        }
    }

    fn archive_with(dir: &Path, entries: &[(&str, &[u8])]) -> PathBuf {
        let file = dir.join("bomb.prowave");
        let mut zip = ZipWriter::new(File::create(&file).unwrap());
        for (name, data) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        file
    }

    #[test]
    fn oversized_project_json_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let json = format!("{{\"name\": \"{}\"}}", "x".repeat(200));
        let file = archive_with(dir.path(), &[(PROJECT_JSON, json.as_bytes())]);
        let out = dir.path().join("out");
        assert!(matches!(
            load_with_limits(&file, &out, 100, 1000),
            Err(ProjectError::TooLarge(100))
        ));
        assert!(load_with_limits(&file, &out, 1000, 1000).is_ok());
    }

    #[test]
    fn media_beyond_the_budget_is_rejected_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![0u8; 600];
        let file = archive_with(
            dir.path(),
            &[
                (PROJECT_JSON, b"{}"),
                ("media/0_a.wav", &big),
                ("media/1_b.wav", &big),
            ],
        );
        let out = dir.path().join("out");
        assert!(matches!(
            load_with_limits(&file, &out, 1000, 1000),
            Err(ProjectError::TooLarge(1000))
        ));
        assert!(!out.exists(), "partial extraction removed");
        assert!(load_with_limits(&file, &out, 1000, 1200).is_ok());
    }
    fn audio_doc(zip_path: &str) -> ProjectDoc {
        ProjectDoc {
            tracks: vec![TrackDoc {
                name: "Vox".into(),
                kind: TrackKindDoc::Audio,
                regions: vec![RegionDoc {
                    name: "take".into(),
                    start_bar: 5.0,
                    len_bars: 2.5,
                    audio: Some(zip_path.into()),
                    gain_db: -3.0,
                    offset_secs: 1.25,
                    ..RegionDoc::default()
                }],
                ..TrackDoc::default()
            }],
            ..ProjectDoc::default()
        }
    }

    #[test]
    fn a_missing_media_file_does_not_stop_the_save_and_the_region_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().join("here.wav");
        std::fs::write(&here, b"here").unwrap();
        let gone = dir.path().join("usb").join("gone.wav");
        let mut doc = audio_doc("media/1_gone.wav");
        doc.tracks[0].regions.push(RegionDoc {
            audio: Some("media/0_here.wav".into()),
            ..RegionDoc::default()
        });
        let media = [
            MediaFile::new("media/0_here.wav", &here),
            MediaFile::new("media/1_gone.wav", &gone),
        ];
        let file = dir.path().join("song.prowave");
        let missing = save(&file, &doc, &media).unwrap();
        assert_eq!(missing, vec![media[1].clone()], "the caller hears which");

        let out = dir.path().join("out");
        let back = load(&file, &out).unwrap();
        // Everything about the region is there, and where its file was.
        let mut expected = doc.clone();
        expected.tracks[0].regions[0].audio_source = gone.to_string_lossy().into_owned();
        assert_eq!(back, expected);
        assert_eq!(
            std::fs::read(out.join("media/0_here.wav")).unwrap(),
            b"here"
        );
        assert!(!out.join("media/1_gone.wav").exists());
        assert_eq!(media_names(&file).unwrap(), ["media/0_here.wav"]);

        // Saved again as loaded (the file still away): the same document comes back.
        let again = dir.path().join("again.prowave");
        let media = [
            MediaFile::new("media/0_here.wav", out.join("media/0_here.wav")),
            MediaFile::new("media/1_gone.wav", &gone),
        ];
        assert_eq!(save(&again, &back, &media).unwrap().len(), 1);
        assert_eq!(load(&again, &dir.path().join("out2")).unwrap(), expected);
    }

    #[test]
    fn a_file_without_the_missing_audio_field_loads_and_a_whole_one_does_not_write_it() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("a.wav");
        std::fs::write(&audio, b"a").unwrap();
        let file = dir.path().join("p.prowave");
        let media = [MediaFile::new("media/0_a.wav", &audio)];
        assert!(save(&file, &audio_doc("media/0_a.wav"), &media)
            .unwrap()
            .is_empty());
        let mut zip = ZipArchive::new(File::open(&file).unwrap()).unwrap();
        let mut json = String::new();
        zip.by_name(PROJECT_JSON)
            .unwrap()
            .read_to_string(&mut json)
            .unwrap();
        assert!(
            !json.contains("audio_source"),
            "older versions see no change"
        );
        let back = load(&file, &dir.path().join("m")).unwrap();
        assert_eq!(back.tracks[0].regions[0].audio_source, "");
    }

    #[test]
    fn unreadable_media_is_carried_over_from_the_previous_archive_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("take.wav");
        let bytes: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(&audio, &bytes).unwrap();
        let file = dir.path().join("song.prowave");
        let doc = audio_doc("media/0_take.wav");
        save(&file, &doc, &[MediaFile::new("media/0_take.wav", &audio)]).unwrap();
        std::fs::remove_file(&audio).unwrap();

        // Saved over itself and under a new entry name, with the source gone.
        let media = [MediaFile {
            carry: Some((file.clone(), "media/0_take.wav".into())),
            ..MediaFile::new("media/0_0_take.wav", &audio)
        }];
        let doc = audio_doc("media/0_0_take.wav");
        assert!(save(&file, &doc, &media).unwrap().is_empty());
        let out = dir.path().join("out");
        let back = load(&file, &out).unwrap();
        assert_eq!(back, doc, "not marked missing: the audio is in the file");
        assert_eq!(
            std::fs::read(out.join("media/0_0_take.wav")).unwrap(),
            bytes
        );

        // An archive that does not have the entry: reported, not an error.
        let media = [MediaFile {
            carry: Some((file.clone(), "media/nope.wav".into())),
            ..MediaFile::new("media/0_take.wav", &audio)
        }];
        let other = dir.path().join("other.prowave");
        assert_eq!(save(&other, &doc, &media).unwrap().len(), 1);
    }

    /// Flips one byte of the stored media entry `name` in the archive at `file`, so its
    /// checksum no longer matches. Returns the entry's bytes as they now are in the archive.
    fn damage_entry(file: &Path, name: &str, original: &[u8]) -> Vec<u8> {
        let mut raw = std::fs::read(file).unwrap();
        let at = raw
            .windows(original.len())
            .position(|w| w == original)
            .unwrap();
        raw[at + original.len() / 2] ^= 0xff;
        let damaged = raw[at..at + original.len()].to_vec();
        std::fs::write(file, &raw).unwrap();
        let mut zip = ZipArchive::new(File::open(file).unwrap()).unwrap();
        let mut sink = Vec::new();
        assert!(
            zip.by_name(name).unwrap().read_to_end(&mut sink).is_err(),
            "the entry no longer unpacks"
        );
        damaged
    }

    #[test]
    fn a_damaged_media_entry_does_not_stop_loading_and_is_carried_through_a_save_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("take.wav");
        let bytes: Vec<u8> = (0..4000u32).map(|i| (i * 13 % 241) as u8).collect();
        std::fs::write(&audio, &bytes).unwrap();
        let file = dir.path().join("song.prowave");
        let doc = audio_doc("media/0_take.wav");
        save(&file, &doc, &[MediaFile::new("media/0_take.wav", &audio)]).unwrap();
        let damaged = damage_entry(&file, "media/0_take.wav", &bytes);

        let out = dir.path().join("out");
        let back = load(&file, &out).unwrap();
        assert_eq!(back, doc, "the project loads, the region with it");
        assert!(!out.join("media/0_take.wav").exists(), "no half file");

        // The next save has nothing to read the audio from but the archive itself.
        let media = [MediaFile {
            carry: Some((file.clone(), "media/0_take.wav".into())),
            ..MediaFile::new("media/0_take.wav", out.join("media/0_take.wav"))
        }];
        assert!(save(&file, &back, &media).unwrap().is_empty());
        let raw = std::fs::read(&file).unwrap();
        assert!(
            raw.windows(damaged.len()).any(|w| w == damaged.as_slice()),
            "the entry's bytes are in the new archive as they were"
        );
        assert_eq!(load(&file, &dir.path().join("out2")).unwrap(), doc);
    }
}
