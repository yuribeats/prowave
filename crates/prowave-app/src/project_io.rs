//! Converts the app's project model to and from the `.prowave` document (`prowave-project`).
//!
//! Audio regions point at files on disk; saving copies each distinct file into the archive
//! (`media/…`) and loading extracts them into a per-project folder under the temp directory,
//! where the disk-streaming engine reads them.
use crate::import::audio_region;
use crate::model::{
    CompSegment, Control, Generated, Generator, HeaderPart, Marker, Note, Project, Region,
    RegionParams, SendSlot, SigChange, Take, TakeFolder, TempoPoint, Track, TrackKind, TrackParams,
    DEFAULT_CLICK_DB, MAX_COUNT_IN_BARS, MAX_REGION_GAIN, MAX_TUNING_HZ, MIN_CLICK_DB,
    MIN_REGION_GAIN, MIN_TUNING_HZ,
};
use crate::pattern::{
    Direction, DrumStyle, DrummerParams, PatternParams, PatternRow, StepRate, MAX_ROWS, MAX_STEPS,
};
use egui::Color32;
use prowave_engine::InputSource;
use prowave_engine::{AudioFile, FadeCurve, SmpteRate};
use prowave_project::{
    media_path, CompDoc, ControlDoc, DrummerDoc, MarkerDoc, MediaFile, MidiFxDoc, NoteDoc,
    PatternDoc, PatternRowDoc, ProjectDoc, RegionDoc, SigChangeDoc, TakeDoc, TempoChangeDoc,
    TrackDoc, TrackKindDoc,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn kind_to_doc(k: TrackKind) -> TrackKindDoc {
    match k {
        TrackKind::Instrument => TrackKindDoc::Instrument,
        TrackKind::Audio => TrackKindDoc::Audio,
        TrackKind::Drummer => TrackKindDoc::Drummer,
        TrackKind::Bus => TrackKindDoc::Bus,
        TrackKind::Output => TrackKindDoc::Output,
        TrackKind::Aux => TrackKindDoc::Aux,
        TrackKind::Folder => TrackKindDoc::Folder,
        TrackKind::Vca => TrackKindDoc::Vca,
        TrackKind::ExternalMidi => TrackKindDoc::ExternalMidi,
    }
}

fn kind_from_doc(k: TrackKindDoc) -> TrackKind {
    match k {
        TrackKindDoc::Instrument => TrackKind::Instrument,
        TrackKindDoc::Audio => TrackKind::Audio,
        TrackKindDoc::Drummer => TrackKind::Drummer,
        TrackKindDoc::Bus => TrackKind::Bus,
        TrackKindDoc::Output => TrackKind::Output,
        TrackKindDoc::Aux => TrackKind::Aux,
        TrackKindDoc::Folder => TrackKind::Folder,
        TrackKindDoc::Vca => TrackKind::Vca,
        TrackKindDoc::ExternalMidi => TrackKind::ExternalMidi,
    }
}

/// Names the model keeps as `&'static str` (plug-ins, categories, keys). Known names map to
/// the built-in static strings; anything else (from a hand-edited file) is leaked once per
/// distinct name for the whole session, so reopening files never leaks more.
fn intern(s: &str) -> &'static str {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static OTHERS: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    if let Some(k) = builtin_name(s) {
        return k;
    }
    let mut others = match OTHERS.get_or_init(Default::default).lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(k) = others.get(s) {
        return k;
    }
    let k: &'static str = Box::leak(s.to_string().into_boxed_str());
    others.insert(k);
    k
}

/// Most Flex markers and pitch moves a region keeps from a file.
const MAX_FLEX_POINTS: usize = prowave_engine::MAX_FLEX_POINTS;

/// A region's Flex edit from the file: only finite times inside the limits, in order; the
/// sound is made again from it after the project opens.
fn flex_from_doc(d: &prowave_project::FlexDoc, original: AudioFile) -> crate::flex_edit::FlexEdit {
    use prowave_engine::{FlexMode, PitchShift};
    let mode = FlexMode::from_name(&d.mode).unwrap_or_default();
    let ok = |x: f64| x.is_finite() && (0.0..=2400.0).contains(&x);
    let markers = crate::flex_edit::markers_from(
        d.markers
            .iter()
            .take(MAX_FLEX_POINTS)
            .filter(|m| ok(m[0]) && ok(m[1]))
            .map(|m| (m[0], m[1])),
    );
    let pitch = d
        .pitch
        .iter()
        .take(MAX_FLEX_POINTS)
        .filter(|p| ok(p.start) && ok(p.end) && p.end > p.start && p.semitones.is_finite())
        .map(|p| PitchShift {
            start: p.start,
            end: p.end,
            semitones: p.semitones.clamp(-24.0, 24.0),
        })
        .collect();
    let follow = d.follow.as_ref().and_then(|f| {
        let beats: Vec<f64> = f.beats.iter().take(MAX_FLEX_POINTS).copied().collect();
        let follow = crate::flex_edit::TempoFollow {
            one_secs: f.one_secs,
            beats,
            first: f.first.clamp(-100_000, 100_000),
            bpm: f.bpm,
        };
        (follow.is_usable() && (1.0..=999.0).contains(&follow.bpm) && ok(follow.one_secs.abs()))
            .then_some(follow)
    });
    crate::flex_edit::FlexEdit {
        markers,
        pitch,
        melody: d.melody.as_ref().and_then(crate::pitch_editor::from_doc),
        follow,
        groove_onsets: d.groove_onsets.as_ref().map(|h| {
            let mut v: Vec<f64> = h
                .iter()
                .copied()
                .filter(|x| ok(*x))
                .take(MAX_FLEX_POINTS)
                .collect();
            v.sort_by(f64::total_cmp);
            v
        }),
        ..crate::flex_edit::FlexEdit::new(original, mode)
    }
}

pub(crate) fn builtin_name(s: &str) -> Option<&'static str> {
    if let Some((k, _)) = crate::score::KEYS.iter().find(|(k, _)| *k == s) {
        return Some(k);
    }
    const EXTRA: &[&str] = &["Cmaj", "Cmin", "Amin", "Gmaj", "Dmaj", "Fmaj", "Emin"];
    EXTRA.iter().find(|k| **k == s).copied()
}

/// Logic's longest project: 9999 bars.
const MAX_BARS: f32 = 9999.0;
/// Longest note / latest note start inside a region, in beats.
const MAX_BEATS: f32 = MAX_BARS * 99.0 * 4.0;

/// Values read from a file are untrusted: keep them in the ranges the editors and the engine
/// assume (a zero-length region or a 0 signature divides by zero, a pitch above 127 overflows
/// note arithmetic, a reversed key limit panics in `clamp`).
fn finite_in(x: f32, lo: f32, hi: f32, default: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        default
    }
}

fn ordered(range: (u8, u8), min: u8) -> (u8, u8) {
    let (a, b) = (range.0.clamp(min, 127), range.1.clamp(min, 127));
    (a.min(b), a.max(b))
}

fn signature(sig: (u8, u8)) -> (u8, u8) {
    let den = if matches!(sig.1, 1 | 2 | 4 | 8 | 16 | 32 | 64) {
        sig.1
    } else {
        4
    };
    (sig.0.clamp(1, 99), den)
}

/// The effects of a track in a file: the detailed list, else (older files) the names.
fn inserts_from_doc(t: &prowave_project::TrackDoc) -> Vec<crate::model::Insert> {
    if t.fx.is_empty() {
        let names: Vec<&str> = t.inserts.iter().map(String::as_str).collect();
        return crate::model::inserts_from_names(&names);
    }
    inserts_from_fx_docs(&t.fx)
}

/// The effects of a detailed list in a file (a track's or the master bus's).
fn inserts_from_fx_docs(fx: &[prowave_project::InsertDoc]) -> Vec<crate::model::Insert> {
    fx.iter()
        .filter_map(|d| {
            let kind = prowave_engine::FxKind::from_name(&d.kind)?;
            let mut params = [0.0; prowave_engine::MAX_FX_PARAMS];
            for (slot, v) in params.iter_mut().zip(&d.params) {
                *slot = *v;
            }
            // Fewer numbers than the effect has: the rest are its defaults.
            for (k, slot) in params.iter_mut().enumerate().skip(d.params.len()) {
                *slot = kind.defaults()[k];
            }
            // Space D of earlier versions was a four-setting reverb (Size, Damping, Width, Mix):
            // it opens as Space Designer with the same balance of dry and reverb.
            if kind == prowave_engine::FxKind::Reverb && d.params.len() <= 4 {
                params = kind.defaults();
                let mix = d.params.get(3).copied().unwrap_or(0.3).clamp(0.0, 1.0);
                let db = |x: f32| 20.0 * x.max(1e-4).log10();
                params[prowave_engine::sd::DRY] = db(1.0 - mix);
                params[prowave_engine::sd::WET] = db(mix);
            }
            Some(crate::model::Insert {
                kind,
                bypass: d.bypass,
                params: kind.clamp_params(params),
            })
        })
        .take(prowave_engine::MAX_INSERTS)
        .collect()
}

/// The sends of a track in a file: the list, else (older files) the single send.
fn sends_from_doc(t: &prowave_project::TrackDoc) -> Vec<SendSlot> {
    let valid = |bus: u8| (1..=8).contains(&bus).then_some(bus);
    let mut sends: Vec<SendSlot> = t
        .sends
        .iter()
        .filter_map(|s| {
            Some(SendSlot {
                bus: Some(valid(s.bus)?),
                level: if s.level.is_finite() {
                    s.level.clamp(0.0, 1.0)
                } else {
                    0.0
                },
                pre: s.pre,
            })
        })
        .take(crate::model::MAX_SENDS)
        .collect();
    if sends.is_empty() {
        if let Some(bus) = t.send_bus.and_then(valid) {
            sends.push(SendSlot {
                bus: Some(bus),
                level: if t.send_level.is_finite() {
                    t.send_level.clamp(0.0, 1.0)
                } else {
                    0.0
                },
                pre: t.send_pre,
            });
        }
    }
    sends
}

/// The automation of a track in a file, with every point made safe.
fn automation_from_doc(t: &prowave_project::TrackDoc) -> crate::model::Automation {
    use crate::model::{AutoTarget, Automation};
    // Envelopes always play (Ableton); the Read/Touch/Latch/Write mode older files keep is
    // not used any more.
    let mut a = Automation {
        volume: points_from_doc(AutoTarget::Volume, &t.auto_volume),
        pan: points_from_doc(AutoTarget::Pan, &t.auto_pan),
        mute: points_from_doc(AutoTarget::Mute, &t.auto_mute),
        ..Automation::default()
    };
    fx_lanes_from_doc(&mut a, &t.auto_fx);
    for l in t.auto_sends.iter().take(prowave_engine::MAX_SENDS) {
        let target = AutoTarget::Send { slot: l.slot };
        if usize::from(l.slot) < prowave_engine::MAX_SENDS && a.lane(target).is_empty() {
            let points = points_from_doc(target, &l.points);
            if !points.is_empty() {
                a.sends.push(crate::model::SendLane {
                    slot: l.slot,
                    points,
                });
            }
        }
    }
    plugin_lanes_from_doc(&mut a, &t.auto_plugins);
    a.shown = crate::automation::target_from_key(&t.auto_shown).unwrap_or_default();
    for k in t.auto_lanes.iter().take(64) {
        if let Some(x) = crate::automation::target_from_key(k) {
            if x != a.shown && !a.extra.contains(&x) {
                a.extra.push(x);
            }
        }
    }
    a
}

/// The plug-in lanes of a strip from a file.
pub(crate) fn plugin_lanes_from_doc(
    a: &mut crate::model::Automation,
    docs: &[prowave_project::AutoPluginDoc],
) {
    use crate::model::AutoTarget;
    for l in docs.iter().take(crate::automation::MAX_PARAM_LANES) {
        let target = AutoTarget::Plugin {
            slot: l.slot,
            param: l.param,
        };
        let range_ok = l.lo.is_finite() && l.hi.is_finite() && l.hi > l.lo;
        if usize::from(l.slot) <= prowave_engine::MAX_INSERTS + 64
            && range_ok
            && a.lane(target).is_empty()
        {
            let points = points_from_doc(target, &l.points);
            if !points.is_empty() {
                let mut lane = crate::model::PluginLane {
                    slot: l.slot,
                    param: l.param,
                    plugin: l.plugin.clone(),
                    lo: l.lo,
                    hi: l.hi,
                    stepped: l.stepped,
                    points,
                };
                crate::bass808::update_lane(&mut lane);
                a.plugins.push(lane);
            }
        }
    }
}

/// The effect lanes of a strip from a file.
fn fx_lanes_from_doc(a: &mut crate::model::Automation, docs: &[prowave_project::AutoFxDoc]) {
    use crate::model::AutoTarget;
    for l in docs.iter().take(MAX_FX_LANES) {
        let known = usize::from(l.slot) < prowave_engine::MAX_INSERTS
            && usize::from(l.param) < prowave_engine::MAX_FX_PARAMS;
        let target = AutoTarget::Fx {
            slot: l.slot,
            param: l.param,
        };
        if known && a.lane(target).is_empty() {
            let points = points_from_doc(target, &l.points);
            if !points.is_empty() {
                a.fx.push(crate::model::FxLane {
                    slot: l.slot,
                    param: l.param,
                    points,
                });
            }
        }
    }
}

/// The Stereo Out strip's automation from a file.
fn master_automation_from_doc(d: &ProjectDoc) -> crate::model::Automation {
    use crate::model::AutoTarget;
    let mut a = crate::model::Automation {
        volume: points_from_doc(AutoTarget::Volume, &d.master_auto_volume),
        ..Default::default()
    };
    fx_lanes_from_doc(&mut a, &d.master_auto_fx);
    plugin_lanes_from_doc(&mut a, &d.master_auto_plugins);
    a.shown = crate::automation::target_from_key(&d.master_auto_shown)
        .filter(|t| {
            matches!(
                t,
                AutoTarget::Volume | AutoTarget::Fx { .. } | AutoTarget::Plugin { .. }
            )
        })
        .unwrap_or_default();
    a
}

fn plugin_lanes_to_doc(a: &crate::model::Automation) -> Vec<prowave_project::AutoPluginDoc> {
    a.plugins
        .iter()
        .filter(|l| !l.points.is_empty())
        .map(|l| prowave_project::AutoPluginDoc {
            slot: l.slot,
            param: l.param,
            plugin: l.plugin.clone(),
            lo: l.lo,
            hi: l.hi,
            stepped: l.stepped,
            points: points_to_doc(&l.points),
        })
        .collect()
}

fn fx_lanes_to_doc(a: &crate::model::Automation) -> Vec<prowave_project::AutoFxDoc> {
    a.fx.iter()
        .map(|l| prowave_project::AutoFxDoc {
            slot: l.slot,
            param: l.param,
            points: points_to_doc(&l.points),
        })
        .collect()
}

/// Most effect lanes of one track a file may have (8 effects, 16 parameters each).
const MAX_FX_LANES: usize = prowave_engine::MAX_INSERTS * prowave_engine::MAX_FX_PARAMS;

/// Points as the file keeps them: [beat, value, curve].
fn points_to_doc(points: &[crate::model::AutoPoint]) -> Vec<[f64; 3]> {
    points
        .iter()
        .map(|p| [p.beat, f64::from(p.value), f64::from(p.curve)])
        .collect()
}

/// The points of a lane from a file: only finite ones, values and bends in range, in order of
/// beat, one at each beat, and no more than a lane keeps.
fn points_from_doc(
    target: crate::model::AutoTarget,
    doc: &[[f64; 3]],
) -> Vec<crate::model::AutoPoint> {
    let (lo, hi) = crate::model::Automation::range(target);
    let mut v: Vec<crate::model::AutoPoint> = doc
        .iter()
        .filter(|p| p[0].is_finite() && p[0] >= 0.0 && p[1].is_finite())
        .map(|p| crate::model::AutoPoint {
            beat: p[0],
            value: (p[1] as f32).clamp(lo, hi),
            curve: if p[2].is_finite() {
                (p[2] as f32).clamp(-1.0, 1.0)
            } else {
                0.0
            },
        })
        .collect();
    v.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    // Two points at one beat are a jump (a step drawn in Draw Mode); a repeated one goes.
    v.dedup_by(|b, a| (a.beat - b.beat).abs() < 1e-9 && a.value == b.value);
    if target == crate::model::AutoTarget::Mute {
        for p in v.iter_mut() {
            p.value = p.value.round();
        }
    }
    v.truncate(crate::model::Automation::MAX_POINTS);
    v
}

fn flex_to_doc(f: &crate::flex_edit::FlexEdit) -> prowave_project::FlexDoc {
    prowave_project::FlexDoc {
        mode: f.mode.name().into(),
        markers: f.markers.iter().map(|m| [m.src, m.dst]).collect(),
        pitch: f
            .pitch
            .iter()
            .map(|p| prowave_project::FlexPitchDoc {
                start: p.start,
                end: p.end,
                semitones: p.semitones,
            })
            .collect(),
        melody: f.melody.as_ref().map(crate::pitch_editor::to_doc),
        follow: f.follow.as_ref().map(|x| prowave_project::FollowDoc {
            one_secs: x.one_secs,
            beats: x.beats.clone(),
            first: x.first,
            bpm: x.bpm,
        }),
        groove_onsets: f.groove_onsets.clone(),
    }
}

/// The archive path of media file `source`, which is added to `media` the first time.
fn media_entry(
    media: &mut Vec<MediaFile>,
    by_source: &mut HashMap<PathBuf, String>,
    source: &Path,
) -> String {
    by_source
        .entry(source.to_path_buf())
        .or_insert_with(|| {
            let zip_path = media_path(media.len(), source);
            media.push(MediaFile::new(zip_path.clone(), source));
            zip_path
        })
        .clone()
}

/// The document for `p` plus the media files to embed (each distinct audio file once).
pub fn to_doc(p: &Project) -> (ProjectDoc, Vec<MediaFile>) {
    let mut media: Vec<MediaFile> = Vec::new();
    let mut by_source: HashMap<PathBuf, String> = HashMap::new();
    let tracks = p
        .tracks
        .iter()
        .map(|t| TrackDoc {
            name: t.name.clone(),
            kind: kind_to_doc(t.kind),
            color: [t.color.r(), t.color.g(), t.color.b()],
            mute: t.mute,
            solo: t.solo,
            volume_db: t.volume_db,
            pan: t.pan,
            inserts: t.inserts.iter().map(|s| s.name().to_string()).collect(),
            fx: t
                .inserts
                .iter()
                .map(|s| prowave_project::InsertDoc {
                    kind: s.name().into(),
                    bypass: s.bypass,
                    params: s.params[..s.kind.params().len()].to_vec(),
                })
                .collect(),
            sends: t
                .sends
                .iter()
                .filter_map(|s| {
                    Some(prowave_project::SendDoc {
                        bus: s.bus?,
                        level: s.level,
                        pre: s.pre,
                    })
                })
                .collect(),
            // Older versions read this; envelopes always play now, as Read did.
            auto_mode: "Read".into(),
            auto_volume: points_to_doc(&t.auto.volume),
            auto_pan: points_to_doc(&t.auto.pan),
            auto_fx: fx_lanes_to_doc(&t.auto),
            auto_mute: points_to_doc(&t.auto.mute),
            auto_sends: t
                .auto
                .sends
                .iter()
                .map(|l| prowave_project::AutoSendDoc {
                    slot: l.slot,
                    points: points_to_doc(&l.points),
                })
                .collect(),
            auto_plugins: plugin_lanes_to_doc(&t.auto),
            auto_shown: crate::automation::target_key(t.auto.shown),
            auto_lanes: t
                .auto
                .extra
                .iter()
                .map(|x| crate::automation::target_key(*x))
                .collect(),
            group: t.group,
            // Built-in instruments and Library patches are gone: nothing to save. (Older
            // projects' names are read and ignored.)
            instrument: None,
            category: None,
            transpose: t.params.transpose,
            velocity: t.params.velocity,
            key_limit: t.params.key_limit,
            vel_limit: t.params.vel_limit,
            send_bus: t.sends.first().and_then(|s| s.bus),
            send_level: t.sends.first().map_or(0.0, |s| s.level),
            send_pre: t.sends.first().is_some_and(|s| s.pre),
            height: t.height,
            indent: t.indent,
            folded: t.folded,
            hidden: t.hidden,
            vca: t.vca,
            key_id: t.key_id,
            midi_port: t.midi_port.clone(),
            midi_channel: t.midi_channel,
            midi_program: t.midi_program,
            midi_bank: t.midi_bank,
            midi_in_port: t.midi_io.in_port.clone(),
            midi_in_channel: t.midi_io.in_channel,
            midi_outs: t
                .midi_io
                .outs
                .iter()
                .map(|d| prowave_project::MidiOutDoc {
                    port: d.port.clone(),
                    channel: d.channel,
                })
                .collect(),
            soundfont: t.soundfont.as_ref().map(|s| s.path.clone()),
            soundfont_bank: t.soundfont.as_ref().map_or(0, |s| s.bank),
            soundfont_program: t.soundfont.as_ref().map_or(0, |s| s.program),
            au_instrument: t.au_instrument.as_ref().map(plugin_doc),
            au_effects: t.au_effects.iter().map(plugin_doc).collect(),
            icon: t.icon.map(|k| k.name().to_string()),
            vocal: t.vocal.as_ref().map(crate::vocal::to_doc),
            input: match t.input {
                InputSource::Mono(c) | InputSource::Stereo(c) => c,
            },
            input_stereo: matches!(t.input, InputSource::Stereo(_)),
            output: t.output,
            groove: t.params.groove,
            follow_groove: t.params.follow_groove,
            follow_rack: {
                let f = t.params.follow_rack;
                (f != crate::rack_follow::FollowRack::default()).then(|| {
                    prowave_project::FollowRackDoc {
                        on: f.on,
                        rack: f.rack,
                        class: crate::rack_follow::class_id(f.class).to_string(),
                        velocity: f.velocity,
                        groove_q: f.groove_q,
                        live: f.live,
                    }
                })
            },
            midi_fx: t
                .midi_fx
                .iter()
                .map(|s| MidiFxDoc {
                    kind: s.fx.name().into(),
                    on: s.on,
                    settings: s.fx.numbers(),
                    script: match &s.fx {
                        crate::midi_fx::MidiFx::Scripter { source } => source.clone(),
                        _ => String::new(),
                    },
                })
                .collect(),
            regions: t
                .regions
                .iter()
                .map(|r| RegionDoc {
                    name: r.name.clone(),
                    start_bar: r.start_bar,
                    len_bars: r.len_bars,
                    notes: r
                        .notes
                        .iter()
                        .map(|n| NoteDoc {
                            start: n.start,
                            len: n.len,
                            pitch: n.pitch,
                            vel: n.vel,
                            mute: n.mute,
                            lyric: n.lyric.as_str().to_string(),
                        })
                        .collect(),
                    controls: r
                        .controls
                        .iter()
                        .map(|c| ControlDoc {
                            start: c.start,
                            num: c.num,
                            val: c.val,
                        })
                        .collect(),
                    takes: r.folder.as_ref().map_or_else(Vec::new, |f| {
                        f.takes
                            .iter()
                            .map(|t| TakeDoc {
                                notes: t
                                    .notes
                                    .iter()
                                    .map(|n| NoteDoc {
                                        start: n.start,
                                        len: n.len,
                                        pitch: n.pitch,
                                        vel: n.vel,
                                        mute: n.mute,
                                        lyric: n.lyric.as_str().to_string(),
                                    })
                                    .collect(),
                                controls: t
                                    .controls
                                    .iter()
                                    .map(|c| ControlDoc {
                                        start: c.start,
                                        num: c.num,
                                        val: c.val,
                                    })
                                    .collect(),
                            })
                            .collect()
                    }),
                    comp: r.folder.as_ref().map_or_else(Vec::new, |f| {
                        f.comp
                            .iter()
                            .map(|s| CompDoc {
                                start: s.start,
                                end: s.end,
                                take: s.take as u32,
                            })
                            .collect()
                    }),
                    // A Flex edit is saved as the recording plus the edit, never the sound
                    // made from it.
                    // A region whose file is missing is saved as it was opened: its file
                    // stays among the media (see `prowave_project::save`), its edit unread.
                    audio: match (&r.audio, &r.missing) {
                        (Some(a), _) => {
                            let file = a.flex.as_ref().map_or(&a.file, |f| &f.original);
                            Some(media_entry(&mut media, &mut by_source, &file.path))
                        }
                        (None, Some(m)) => Some(media_entry(&mut media, &mut by_source, &m.source)),
                        (None, None) => None,
                    },
                    // Filled in by the save, for the files it could not read.
                    audio_source: String::new(),
                    flex: match (&r.audio, &r.missing) {
                        (None, Some(m)) => m.flex.clone(),
                        (a, _) => a.as_ref().and_then(|a| a.flex.as_ref()).map(flex_to_doc),
                    },
                    mute: r.params.mute,
                    quantize: r.params.quantize,
                    transpose: r.params.transpose,
                    velocity: r.params.velocity,
                    gain_db: r.params.gain_db,
                    fade_in: r.params.fade_in,
                    fade_out: r.params.fade_out,
                    fade_curve: curve_name(r.params.fade_curve).into(),
                    reverse: r.params.reverse,
                    // In the time of the edit's sound, which is what is made again on opening
                    // (the region may still play the sound before it).
                    offset_secs: r
                        .audio
                        .as_ref()
                        .and_then(|a| a.flex.as_ref())
                        .map_or(r.params.offset_secs, |f| {
                            f.target_offset(r.params.offset_secs)
                        }),
                    crossfade: r.params.crossfade,
                    loop_beats: r.params.loop_beats,
                    color: r.params.color.map(|c| [c.r(), c.g(), c.b()]),
                    groove_q: r.params.groove_q,
                    rack_source: r.params.rack_source,
                    pattern: match r.generated.as_ref().map(|g| &g.source) {
                        Some(Generator::Pattern(p)) => Some(pattern_to_doc(p)),
                        _ => None,
                    },
                    drummer: match r.generated.as_ref().map(|g| &g.source) {
                        Some(Generator::Drummer(d)) => Some(drummer_to_doc(d)),
                        _ => None,
                    },
                })
                .collect(),
        })
        .collect();
    let doc = ProjectDoc {
        name: p.name.clone(),
        tempo: p.tempo,
        sig: p.sig,
        key: p.key.to_string(),
        position_beats: p.position_beats,
        cycle: p.cycle,
        cycle_start: p.cycle_start,
        cycle_end: p.cycle_end,
        metronome: p.metronome,
        count_in: p.count_in,
        notes: p.notes.clone(),
        master_vol: p.master_vol,
        master_fx: p
            .master_inserts
            .iter()
            .map(|s| prowave_project::InsertDoc {
                kind: s.name().into(),
                bypass: s.bypass,
                params: s.params[..s.kind.params().len()].to_vec(),
            })
            .collect(),
        master_plugins: p.master_au_effects.iter().map(plugin_doc).collect(),
        master_auto_volume: points_to_doc(&p.master_auto.volume),
        master_auto_fx: fx_lanes_to_doc(&p.master_auto),
        master_auto_plugins: plugin_lanes_to_doc(&p.master_auto),
        master_auto_shown: crate::automation::target_key(p.master_auto.shown),
        selected_track: p.selected_track,
        tracks,
        groups: p
            .groups
            .iter()
            .map(|g| prowave_project::GroupDoc {
                name: g.name.clone(),
                volume: g.volume,
                pan: g.pan,
                mute: g.mute,
                solo: g.solo,
            })
            .collect(),
        tempo_changes: p
            .tempo_changes
            .iter()
            .map(|t| TempoChangeDoc {
                beat: t.beat,
                bpm: t.bpm,
                ramp: t.ramp,
            })
            .collect(),
        tempo_ramp: p.tempo_ramp,
        smpte_rate: smpte_rate_name(p.smpte_rate).into(),
        smpte_start: p.smpte_start,
        mtc_out: p.mtc_out.clone(),
        mtc_in: p.mtc_in.clone(),
        click_volume_db: Some(p.click_volume_db),
        click_accent: Some(p.click_accent),
        count_in_bars: p.count_in_bars,
        tuning_hz: Some(p.tuning_hz),
        midi_in_port: p.midi_in_port.clone(),
        midi_clock_in: p.midi_clock_in.clone(),
        show_master_track: p.show_master_track,
        pane_heights: p.pane_heights.clone(),
        last_bounce: p
            .last_bounce
            .as_ref()
            .map(crate::bounce_target::Target::to_doc),
        header_hidden: p
            .header_hidden
            .iter()
            .map(|h| h.name().to_string())
            .collect(),
        sig_changes: p
            .sig_changes
            .iter()
            .map(|c| SigChangeDoc {
                bar: c.bar,
                num: c.num,
                den: c.den,
            })
            .collect(),
        markers: p
            .markers
            .iter()
            .map(|m| MarkerDoc {
                beat: m.beat,
                name: m.name.clone(),
                color: [m.color.r(), m.color.g(), m.color.b()],
            })
            .collect(),
        ..ProjectDoc::default()
    };
    (doc, media)
}

/// A region's MIDI event from the file, kept in range: controllers and channel pressure are
/// 7 bits, pitch bend 14, a SysEx byte 8. An event of an unknown kind is dropped. (Loading
/// used to cap every kind at 127, which turned bends and pressure into controller 127.)
fn control_from_doc(c: &ControlDoc) -> Option<Control> {
    use crate::model::{CHANNEL_PRESSURE, PITCH_BEND, SYSEX_BYTE};
    let max = match c.num {
        0..=127 | CHANNEL_PRESSURE => 127,
        PITCH_BEND => 16383,
        SYSEX_BYTE => 255,
        _ => return None,
    };
    Some(Control {
        start: finite_in(c.start, 0.0, MAX_BEATS, 0.0),
        num: c.num,
        val: c.val.min(max),
    })
}

/// The take folder of a region document, if it has a sensible one: two or more takes and a
/// comp of ordered stretches that point at them.
fn folder_from_doc(r: &RegionDoc) -> Option<TakeFolder> {
    if r.takes.len() < 2 || r.comp.is_empty() {
        return None;
    }
    let takes: Vec<Take> = r
        .takes
        .iter()
        .map(|t| Take {
            notes: t
                .notes
                .iter()
                .map(|n| Note {
                    mute: n.mute,
                    start: finite_in(n.start, 0.0, MAX_BEATS, 0.0),
                    len: finite_in(n.len, 1.0 / 960.0, MAX_BEATS, 0.25),
                    pitch: n.pitch.min(127),
                    vel: n.vel.clamp(1, 127),
                    lyric: crate::lyrics::Lyric::new(&n.lyric),
                })
                .collect(),
            controls: t.controls.iter().filter_map(control_from_doc).collect(),
        })
        .collect();
    let mut comp: Vec<CompSegment> = Vec::new();
    for s in &r.comp {
        let (start, end) = (
            finite_in(s.start, 0.0, MAX_BEATS, 0.0),
            finite_in(s.end, 0.0, MAX_BEATS, 0.0),
        );
        if end > start && (s.take as usize) < takes.len() {
            comp.push(CompSegment {
                start,
                end,
                take: s.take as usize,
            });
        }
    }
    let len = comp.last()?.end;
    Some(TakeFolder {
        takes,
        comp,
        len,
        open: false,
    })
}

/// Builds a project from `doc`; audio regions open their files from `media_dir`. A region whose
/// file is missing or cannot be read is kept as a missing-audio region (it plays nothing and
/// is saved back as it was), and its file is named in the returned warnings. A file the project
/// was saved without (`audio_source`) is read from where it was, when it is there again.
pub fn from_doc(doc: &ProjectDoc, media_dir: &Path, ctx: &egui::Context) -> (Project, Vec<String>) {
    let mut warnings = Vec::new();
    let mut opened: HashMap<(&str, &str), Result<AudioFile, PathBuf>> = HashMap::new();
    let mut tracks = Vec::new();
    for t in &doc.tracks {
        let mut regions = Vec::new();
        for r in &t.regions {
            let mut missing = None;
            let audio = match &r.audio {
                None => None,
                Some(zip_path) if !prowave_project::is_media_path(zip_path) => {
                    // Never follow a path out of the project's media (e.g. `C:\…`, `../…`).
                    warnings.push(format!("{zip_path}: not a media path in the project"));
                    continue;
                }
                Some(zip_path) => {
                    let key = (zip_path.as_str(), r.audio_source.as_str());
                    let file = opened.entry(key).or_insert_with(|| {
                        let own = media_dir.join(zip_path);
                        let outside = Path::new(&r.audio_source);
                        let found = AudioFile::open(&own).or_else(|e| {
                            if !r.audio_source.is_empty() && crate::import::is_audio_path(outside) {
                                AudioFile::open(outside)
                            } else {
                                Err(e)
                            }
                        });
                        found.map_err(|_| {
                            // The project's own copy when it has one (it may be damaged),
                            // else where the file was.
                            let source = if r.audio_source.is_empty() || own.exists() {
                                own
                            } else {
                                outside.to_path_buf()
                            };
                            warnings.push(shown_media(&source));
                            source
                        })
                    });
                    match file {
                        Ok(f) => {
                            let mut a = audio_region(f.clone(), ctx);
                            a.flex = r.flex.as_ref().map(|d| flex_from_doc(d, f.clone()));
                            Some(a)
                        }
                        Err(source) => {
                            missing = Some(crate::model::MissingAudio {
                                source: source.clone(),
                                flex: r.flex.clone(),
                            });
                            None
                        }
                    }
                }
            };
            let folder = folder_from_doc(r);
            let mut region = Region {
                missing,
                name: r.name.clone(),
                start_bar: finite_in(r.start_bar, 1.0, MAX_BARS, 1.0),
                len_bars: finite_in(r.len_bars, 1.0 / 64.0, MAX_BARS, 1.0),
                notes: r
                    .notes
                    .iter()
                    .map(|n| Note {
                        mute: n.mute,
                        start: finite_in(n.start, 0.0, MAX_BEATS, 0.0),
                        len: finite_in(n.len, 1.0 / 960.0, MAX_BEATS, 0.25),
                        pitch: n.pitch.min(127),
                        vel: n.vel.clamp(1, 127),
                        lyric: crate::lyrics::Lyric::new(&n.lyric),
                    })
                    .collect(),
                controls: r.controls.iter().filter_map(control_from_doc).collect(),
                folder: None,
                generated: generated_from_doc(r),
                audio,
                params: RegionParams {
                    mute: r.mute,
                    quantize: r.quantize.filter(|q| q.is_finite() && *q > 0.0),
                    transpose: r.transpose,
                    velocity: r.velocity,
                    gain_db: finite_in(r.gain_db, MIN_REGION_GAIN, MAX_REGION_GAIN, 0.0),
                    fade_in: finite_in(r.fade_in, 0.0, MAX_FADE, 0.0),
                    fade_out: finite_in(r.fade_out, 0.0, MAX_FADE, 0.0),
                    fade_curve: curve_from_name(&r.fade_curve),
                    reverse: r.reverse,
                    offset_secs: if r.offset_secs.is_finite() {
                        r.offset_secs.max(0.0)
                    } else {
                        0.0
                    },
                    crossfade: r.crossfade,
                    loop_beats: finite_in(r.loop_beats, 0.0, MAX_BEATS, 0.0),
                    color: r.color.map(|[r, g, b]| Color32::from_rgb(r, g, b)),
                    groove_q: r.groove_q.map(|q| q.min(crate::rack_follow::MAX_GROOVE_Q)),
                    rack_source: r.rack_source.filter(|(_, beat)| beat.is_finite()),
                },
            };
            // A Flex edit plays its recording until its sound is made again: from the same
            // moment of it.
            if let Some(f) = region
                .audio
                .as_mut()
                .and_then(|a| a.flex.as_mut())
                .filter(|f| !f.markers.is_empty())
            {
                region.params.offset_secs = f.source_of(region.params.offset_secs).max(0.0);
                f.played = Some(Vec::new());
            }
            // A take folder's notes are what its comp plays.
            if let Some(folder) = folder {
                folder.apply(&mut region.notes, &mut region.controls);
                region.folder = Some(folder);
            }
            regions.push(region);
        }
        tracks.push(Track {
            name: t.name.clone(),
            kind: kind_from_doc(t.kind),
            color: Color32::from_rgb(t.color[0], t.color[1], t.color[2]),
            mute: t.mute,
            solo: t.solo,
            rec: false,
            monitor: false,
            volume_db: t.volume_db.clamp(-60.0, 6.0),
            pan: t.pan.clamp(-1.0, 1.0),
            inserts: inserts_from_doc(t),
            regions,
            params: TrackParams {
                transpose: t.transpose,
                velocity: t.velocity,
                key_limit: ordered(t.key_limit, 0),
                vel_limit: ordered(t.vel_limit, 1),
                groove: t.groove,
                follow_groove: t.follow_groove && !t.groove,
                follow_rack: t
                    .follow_rack
                    .as_ref()
                    .map(|f| crate::rack_follow::FollowRack {
                        on: f.on,
                        rack: f.rack,
                        class: crate::rack_follow::parse_class(&f.class).flatten(),
                        velocity: f.velocity,
                        groove_q: f.groove_q.min(crate::rack_follow::MAX_GROOVE_Q),
                        live: f.live,
                    })
                    .unwrap_or_default(),
            },
            sends: sends_from_doc(t),
            auto: automation_from_doc(t),
            group: t.group,
            height: finite_in(t.height, Track::MIN_HEIGHT, Track::MAX_HEIGHT, 1.0),
            indent: t.indent,
            folded: t.folded,
            hidden: t.hidden,
            vca: t.vca,
            key_id: t.key_id,
            midi_port: port_name(&t.midi_port),
            midi_channel: t.midi_channel.clamp(1, 16),
            midi_program: t.midi_program.map(|p| p.min(127)),
            midi_bank: t.midi_bank.map(|b| b.min(16383)),
            midi_io: crate::midi_routing::TrackMidi {
                in_port: port_name(&t.midi_in_port),
                in_channel: if t.midi_in_channel <= 16 {
                    t.midi_in_channel
                } else {
                    0
                },
                outs: t
                    .midi_outs
                    .iter()
                    .filter_map(|d| {
                        Some(crate::midi_routing::MidiDest {
                            port: port_name(&Some(d.port.clone()))?,
                            channel: d.channel.clamp(1, 16),
                        })
                    })
                    .take(crate::midi_routing::MAX_OUTS - 1)
                    .collect(),
            },
            soundfont: soundfont_of(t),
            au_instrument: t.au_instrument.as_ref().map(plugin_slot),
            au_effects: t.au_effects.iter().map(plugin_slot).collect(),
            icon: t
                .icon
                .as_deref()
                .and_then(crate::track_icons::IconKind::from_name),
            vocal: t.vocal.as_ref().and_then(crate::vocal::from_doc),
            input: input_source(t.input, t.input_stereo),
            output: if usize::from(t.output) <= prowave_engine::MAX_BUSES {
                t.output
            } else {
                0
            },
            midi_fx: t
                .midi_fx
                .iter()
                .take(crate::midi_fx::MAX_FX)
                .filter_map(|d| {
                    Some(crate::midi_fx::FxSlot {
                        fx: crate::midi_fx::MidiFx::from_parts(&d.kind, &d.settings, &d.script)?,
                        on: d.on,
                    })
                })
                .collect(),
        });
    }
    let mut p = Project::empty();
    p.name = doc.name.clone();
    p.tempo = doc.tempo.clamp(5.0, 990.0);
    p.tempo_changes = doc
        .tempo_changes
        .iter()
        .map(|t| TempoPoint {
            beat: t.beat,
            bpm: t.bpm,
            ramp: t.ramp,
        })
        .collect();
    p.tempo_ramp = doc.tempo_ramp;
    p.tidy_tempo();
    p.smpte_rate = smpte_rate_from_name(&doc.smpte_rate);
    p.smpte_start = valid_smpte_start(doc.smpte_start, p.smpte_rate);
    p.mtc_out = port_name(&doc.mtc_out);
    p.mtc_in = port_name(&doc.mtc_in);
    p.midi_in_port = port_name(&doc.midi_in_port);
    p.midi_clock_in = port_name(&doc.midi_clock_in);
    p.show_master_track = doc.show_master_track;
    p.pane_heights = doc
        .pane_heights
        .iter()
        .filter(|(_, h)| h.is_finite() && **h > 0.0)
        .map(|(k, h)| (k.clone(), h.min(10_000.0)))
        .collect();
    p.last_bounce = doc
        .last_bounce
        .as_ref()
        .and_then(crate::bounce_target::Target::from_doc);
    p.header_hidden = doc
        .header_hidden
        .iter()
        .filter_map(|n| HeaderPart::from_name(n))
        .collect();
    // A file is not trusted: out-of-range or non-finite values fall back or are held in range.
    p.click_volume_db = match doc.click_volume_db {
        Some(db) if db.is_finite() => db.clamp(MIN_CLICK_DB, 0.0),
        _ => DEFAULT_CLICK_DB,
    };
    p.click_accent = doc.click_accent.unwrap_or(true);
    p.count_in_bars = doc.count_in_bars.clamp(1, MAX_COUNT_IN_BARS);
    p.tuning_hz = match doc.tuning_hz {
        Some(hz) if hz.is_finite() => hz.clamp(MIN_TUNING_HZ, MAX_TUNING_HZ),
        _ => 440.0,
    };
    p.markers = doc
        .markers
        .iter()
        .map(|m| Marker {
            beat: m.beat,
            name: m.name.chars().take(64).collect(),
            color: Color32::from_rgb(m.color[0], m.color[1], m.color[2]),
        })
        .collect();
    p.tidy_markers();
    p.sig = signature(doc.sig);
    p.sig_changes = doc
        .sig_changes
        .iter()
        .map(|c| SigChange {
            bar: c.bar,
            num: c.num,
            den: c.den,
        })
        .collect();
    p.tidy_signatures();
    p.key = intern(&doc.key);
    p.position_beats = doc.position_beats.max(0.0);
    p.cycle = doc.cycle;
    p.cycle_start = doc.cycle_start.max(0.0);
    p.cycle_end = doc.cycle_end.max(p.cycle_start);
    p.metronome = doc.metronome;
    p.count_in = doc.count_in;
    p.notes = doc
        .notes
        .chars()
        .take(crate::side_panes::MAX_NOTES)
        .collect();
    p.master_vol = doc.master_vol.clamp(0.0, 2.0);
    p.master_inserts = inserts_from_fx_docs(&doc.master_fx);
    p.master_au_effects = doc.master_plugins.iter().map(plugin_slot).collect();
    p.master_auto = master_automation_from_doc(doc);
    p.groups = doc
        .groups
        .iter()
        .take(crate::model::MAX_GROUPS)
        .map(|g| crate::model::MixGroup {
            name: g.name.chars().take(64).collect(),
            volume: g.volume,
            pan: g.pan,
            mute: g.mute,
            solo: g.solo,
        })
        .collect();
    // A group number has to name a group, and a folder or VCA track has none.
    for t in tracks.iter_mut() {
        if t.group.is_some_and(|g| g >= p.groups.len())
            || matches!(t.kind, TrackKind::Folder | TrackKind::Vca)
        {
            t.group = None;
        }
    }
    p.selected_track = doc.selected_track.min(tracks.len().saturating_sub(1));
    // A VCA assignment has to point at a VCA track (never at the track itself), and a VCA
    // track cannot be assigned to another.
    let kinds: Vec<TrackKind> = tracks.iter().map(|t| t.kind).collect();
    for (i, t) in tracks.iter_mut().enumerate() {
        t.vca = t.vca.filter(|&v| {
            kinds.get(v) == Some(&TrackKind::Vca) && v != i && t.kind != TrackKind::Vca
        });
    }
    p.tracks = tracks;
    // A hand-edited file cannot nest tracks deeper than the folders above them allow.
    p.normalize_nesting();
    p.playing = false;
    p.recording = false;
    // The notes of Pattern and Drummer regions are the ones the file holds.
    p.stamp_generated();
    (p, warnings)
}

/// Longest fade a file may ask for, in beats.
const MAX_FADE: f32 = 4096.0;

fn curve_name(c: FadeCurve) -> &'static str {
    match c {
        FadeCurve::Linear => "linear",
        FadeCurve::EqualPower => "equal_power",
        FadeCurve::SCurve => "s_curve",
    }
}

fn curve_from_name(name: &str) -> FadeCurve {
    match name {
        "linear" => FadeCurve::Linear,
        "s_curve" => FadeCurve::SCurve,
        _ => FadeCurve::EqualPower,
    }
}

fn pattern_to_doc(p: &PatternParams) -> PatternDoc {
    PatternDoc {
        steps: p.steps,
        rate: p.rate.name().into(),
        swing: p.swing,
        gate: p.gate,
        rows: p
            .rows
            .iter()
            .map(|r| PatternRowDoc {
                pitch: r.pitch,
                // Trailing steps that are as a new step is are not written.
                steps: trimmed(&r.steps, 0),
                chance: trimmed(&r.chance, 100),
                tie: trimmed(&r.tie, false),
                repeat: trimmed(&r.repeat, 1),
            })
            .collect(),
        direction: p.direction.name().into(),
        seed: p.seed,
    }
}

/// `list` without the values at its end that are `default`.
fn trimmed<T: PartialEq + Copy>(list: &[T], default: T) -> Vec<T> {
    let end = list
        .iter()
        .rposition(|v| *v != default)
        .map_or(0, |i| i + 1);
    list[..end].to_vec()
}

fn drummer_to_doc(d: &DrummerParams) -> DrummerDoc {
    DrummerDoc {
        style: d.style.name().into(),
        complexity: d.complexity,
        loudness: d.loudness,
        swing: d.swing,
        fills: d.fills,
        parts: d.parts,
        seed: d.seed,
    }
}

/// The settings a region document holds for a Pattern or Drummer region, repaired. The key of
/// the notes is set once the whole project is built (`Project::stamp_generated`).
fn generated_from_doc(r: &RegionDoc) -> Option<Generated> {
    if let Some(d) = &r.pattern {
        let mut p = PatternParams {
            steps: d.steps,
            rate: StepRate::from_name(&d.rate),
            swing: d.swing,
            gate: d.gate,
            rows: d
                .rows
                .iter()
                .take(MAX_ROWS)
                .map(|row| PatternRow {
                    pitch: row.pitch,
                    steps: row.steps.iter().copied().take(MAX_STEPS).collect(),
                    chance: row.chance.iter().copied().take(MAX_STEPS).collect(),
                    tie: row.tie.iter().copied().take(MAX_STEPS).collect(),
                    repeat: row.repeat.iter().copied().take(MAX_STEPS).collect(),
                })
                .collect(),
            direction: Direction::from_name(&d.direction),
            seed: d.seed,
        };
        p.tidy();
        return Some(Generated::new(Generator::Pattern(p)));
    }
    r.drummer.as_ref().map(|d| {
        let mut p = DrummerParams {
            style: DrumStyle::from_name(&d.style),
            complexity: d.complexity,
            loudness: d.loudness,
            swing: d.swing,
            fills: d.fills,
            parts: d.parts,
            seed: d.seed,
        };
        p.tidy();
        Generated::new(Generator::Drummer(p))
    })
}

/// How a SMPTE frame rate is written in the project file.
pub fn smpte_rate_name(r: SmpteRate) -> &'static str {
    match r {
        SmpteRate::Fps24 => "24",
        SmpteRate::Fps25 => "25",
        SmpteRate::Fps29_97NonDrop => "29.97",
        SmpteRate::Fps29_97Drop => "29.97df",
        SmpteRate::Fps30 => "30",
    }
}

fn smpte_rate_from_name(name: &str) -> SmpteRate {
    SmpteRate::ALL
        .into_iter()
        .find(|r| smpte_rate_name(*r) == name)
        .unwrap_or(SmpteRate::Fps25)
}

/// A start time that exists at `rate`: hours under 24, minutes and seconds under 60, frames
/// under the rate's count, and no frame label that drop frame skips.
pub fn valid_smpte_start(start: [u8; 4], rate: SmpteRate) -> [u8; 4] {
    let [h, m, s, f] = start;
    let (h, m, s) = (h.min(23), m.min(59), s.min(59));
    let mut f = f.min(rate.nominal_fps() as u8 - 1);
    if rate.is_drop_frame() && s == 0 && m % 10 != 0 && f < 2 {
        f = 2;
    }
    [h, m, s, f]
}

/// A MIDI port name as stored: not too long, and not empty.
/// The SoundFont a saved track plays: its file path (empty means none) and the preset.
fn plugin_doc(s: &crate::plugins::PluginSlot) -> prowave_project::PluginDoc {
    prowave_project::PluginDoc {
        id: s.id.clone(),
        name: s.name.clone(),
        state: crate::plugins::encode_state(&s.state),
        bypass: s.bypass,
        format: crate::plugins::format_label(&s.id).to_lowercase(),
        sidechain: s.sidechain.unwrap_or(0),
    }
}

fn plugin_slot(d: &prowave_project::PluginDoc) -> crate::plugins::PluginSlot {
    // A VST3 saved with its bare class id is still found.
    let id = if d.format == "vst3" && !d.id.starts_with("vst3:") {
        format!("vst3:{}", d.id)
    } else {
        d.id.clone()
    };
    // A native effect shows this program's name for it, whatever the file was saved with.
    let name = prowave_engine::native_info(&id).map_or_else(|| d.name.clone(), |i| i.name.into());
    crate::plugins::PluginSlot {
        id,
        name,
        state: crate::plugins::decode_state(&d.state),
        bypass: d.bypass,
        uid: crate::plugins::new_uid(),
        sidechain: (d.sidechain != 0).then_some(d.sidechain),
    }
}

fn soundfont_of(t: &TrackDoc) -> Option<crate::model::SoundFontUse> {
    let path = t.soundfont.as_deref().filter(|p| !p.trim().is_empty())?;
    Some(crate::model::SoundFontUse {
        path: path.to_string(),
        bank: t.soundfont_bank.min(128),
        program: t.soundfont_program.min(127),
    })
}

fn port_name(name: &Option<String>) -> Option<String> {
    name.as_ref()
        .map(|n| n.chars().take(128).collect::<String>())
        .filter(|n| !n.is_empty())
}

/// Where the program kept its sessions' media before the recovery folder: the temp folder.
fn old_media_root() -> PathBuf {
    std::env::temp_dir().join("prowave-media")
}

/// Where this session's audio recordings go until the project is saved.
pub fn recordings_dir() -> PathBuf {
    crate::recovery::recordings_in(&session_media_dir())
}

/// A track's input from a project file, which can hold any number.
fn input_source(channel: u16, stereo: bool) -> InputSource {
    let channel = channel.min(prowave_engine::MAX_INPUT_CHANNELS as u16 - 2);
    if stereo {
        InputSource::Stereo(channel)
    } else {
        InputSource::Mono(channel)
    }
}

/// This run's media folder: its session folder in the recovery folder (see `recovery.rs`),
/// removed on exit unless a recovery copy needs it.
fn session_media_dir() -> PathBuf {
    crate::recovery::session_dir()
}

/// Folder the media of an opened project is extracted to (unique per open).
pub fn media_dir_for(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("project");
    let session = session_media_dir();
    // A session folder taken over with a recovered project has folders from the run before.
    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = session.join(format!("{stem}-{n}"));
        if !dir.exists() {
            return dir;
        }
    }
}

/// On launch: delete media that versions before the recovery folder left in the temp folder
/// more than `max_age` ago.
pub fn remove_stale_media(max_age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(old_media_root()) else {
        return;
    };
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// How a media file is told to the user: its name when it is one of a project's own copies
/// (they are unpacked to a session folder nobody knows), else its whole path.
pub fn shown_media(source: &Path) -> String {
    if source.starts_with(crate::recovery::root()) || source.starts_with(old_media_root()) {
        source
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    } else {
        source.display().to_string()
    }
}

/// A project archive as it was when media was last seen in it: its path, size and time.
#[derive(Clone, PartialEq, Debug)]
struct ArchiveStamp {
    path: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

impl ArchiveStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            path: path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// By the path of a file on disk: the project archive that also holds its audio, and the entry.
type Archived = HashMap<PathBuf, (ArchiveStamp, String)>;

/// Where audio that was saved or opened once is kept in a project archive. A save takes the
/// audio from there when the file itself cannot be read any more (an imported file was moved,
/// a temporary copy was cleaned away or is damaged), so a later save never drops it.
static ARCHIVED: std::sync::Mutex<Option<Archived>> = std::sync::Mutex::new(None);

/// Notes that the archive at `path` holds `files` (file on disk, entry), and forgets what it
/// held before.
fn note_archived(path: &Path, files: impl Iterator<Item = (PathBuf, String)>) {
    let (Some(stamp), Ok(mut map)) = (ArchiveStamp::of(path), ARCHIVED.lock()) else {
        return;
    };
    let map = map.get_or_insert_with(HashMap::new);
    map.retain(|_, (s, _)| s.path != path);
    for (source, entry) in files {
        map.insert(source, (stamp.clone(), entry));
    }
}

/// The archive and entry that hold the audio of `source`, if that archive is still the file
/// it was.
pub(crate) fn archived(source: &Path) -> Option<(PathBuf, String)> {
    let map = ARCHIVED.lock().ok()?;
    let (stamp, entry) = map.as_ref()?.get(source)?;
    (ArchiveStamp::of(&stamp.path).as_ref() == Some(stamp))
        .then(|| (stamp.path.clone(), entry.clone()))
}

/// A project that was written: its file, and the media files that could not be read and are
/// not in it (their regions are saved as missing audio).
pub struct Saved {
    pub path: PathBuf,
    pub missing: Vec<PathBuf>,
}

/// Saves `p` to `path` (adds the `.prowave` extension if missing). A media file that cannot be
/// read does not stop the save (see [`prowave_project::save`]). `current`: the file becomes
/// the project's own (Save, Save As), as opposed to a copy on the side.
pub fn write_project(
    p: &Project,
    path: &Path,
    current: bool,
) -> Result<Saved, prowave_project::ProjectError> {
    let mut path = path.to_path_buf();
    if path.extension().and_then(|e| e.to_str()) != Some(prowave_project::EXTENSION) {
        path.set_extension(prowave_project::EXTENSION);
    }
    let (doc, mut media) = to_doc(p);
    for m in &mut media {
        m.carry = archived(&m.source);
    }
    let missing = prowave_project::save(&path, &doc, &media)?;
    if current {
        let held = media
            .iter()
            .filter(|m| !missing.contains(m))
            .map(|m| (m.source.clone(), m.zip_path.clone()));
        note_archived(&path, held);
    }
    Ok(Saved {
        path,
        missing: missing.into_iter().map(|m| m.source).collect(),
    })
}

/// Saves `p` to `path` as its own file (adds the `.prowave` extension if missing). Returns the
/// final path.
#[cfg(test)]
pub fn save_project(p: &Project, path: &Path) -> Result<PathBuf, prowave_project::ProjectError> {
    write_project(p, path, true).map(|s| s.path)
}

/// Opens a project file; returns the project and the media files that could not be read
/// (their regions are there, as missing audio).
pub fn open_project(
    path: &Path,
    ctx: &egui::Context,
) -> Result<(Project, Vec<String>), prowave_project::ProjectError> {
    let media_dir = media_dir_for(path);
    let doc = prowave_project::load(path, &media_dir)?;
    // Where each unpacked file came from, so a save can take it from the archive again.
    if let Ok(names) = prowave_project::media_names(path) {
        note_archived(path, names.into_iter().map(|n| (media_dir.join(&n), n)));
    }
    let (mut p, warnings) = from_doc(&doc, &media_dir, ctx);
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        p.name = stem.to_string();
    }
    Ok((p, warnings))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;

    /// 0.5 s, mono, 16-bit, 44.1 kHz silence.
    pub(crate) fn write_wav(path: &Path) {
        let n = 22_050u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&44_100u32.to_le_bytes());
        b.extend_from_slice(&88_200u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n * 2).to_le_bytes());
        b.resize(b.len() + (n * 2) as usize, 0);
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn midi_outputs_are_saved_and_a_bad_file_is_repaired() {
        let mut p = Project::demo();
        p.tracks[0].midi_program = Some(40);
        p.tracks[0].midi_bank = Some(3);
        let (doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(
            (q.tracks[0].midi_program, q.tracks[0].midi_bank),
            (Some(40), Some(3))
        );
        // Out-of-range values in a hand-edited file are held in range.
        let mut bad = doc.clone();
        bad.tracks[0].midi_program = Some(200);
        bad.tracks[0].midi_bank = Some(60000);
        bad.midi_clock_in = Some(String::new());
        let (r, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        assert_eq!(
            (r.tracks[0].midi_program, r.tracks[0].midi_bank),
            (Some(127), Some(16383))
        );
        assert_eq!(r.midi_clock_in, None, "an empty port name is no port");
        p.midi_clock_in = Some("Clock Source".into());
        let (doc2, _) = to_doc(&p);
        let (q2, _) = from_doc(&doc2, Path::new("."), &egui::Context::default());
        assert_eq!(q2.midi_clock_in.as_deref(), Some("Clock Source"));
    }

    #[test]
    fn track_icons_the_master_strip_and_hidden_header_parts_are_saved() {
        use crate::model::HeaderPart;
        use crate::track_icons::IconKind;
        let mut p = Project::demo();
        p.tracks[0].icon = Some(IconKind::Guitar);
        p.show_master_track = true;
        p.header_hidden = vec![HeaderPart::Pan, HeaderPart::Volume];
        let (doc, _) = to_doc(&p);
        assert_eq!(doc.tracks[0].icon.as_deref(), Some("guitar"));
        assert_eq!(
            doc.header_hidden,
            vec!["pan".to_string(), "volume".to_string()]
        );
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.tracks[0].icon, Some(IconKind::Guitar));
        assert!(q.show_master_track);
        assert_eq!(q.header_hidden, vec![HeaderPart::Pan, HeaderPart::Volume]);
        assert_eq!(
            q.tracks[1].icon, None,
            "tracks without an icon stay automatic"
        );

        // A file from before these settings, or with names this version does not know.
        let mut odd = doc.clone();
        odd.tracks[0].icon = Some("spaceship".into());
        odd.header_hidden = vec!["volume".into(), "nonsense".into()];
        odd.show_master_track = false;
        let (r, _) = from_doc(&odd, Path::new("."), &egui::Context::default());
        assert_eq!(r.tracks[0].icon, None);
        assert_eq!(r.header_hidden, vec![HeaderPart::Volume]);
        assert!(!r.show_master_track);
        let (old, _) = from_doc(
            &ProjectDoc::default(),
            Path::new("."),
            &egui::Context::default(),
        );
        assert!(!old.show_master_track && old.header_hidden.is_empty());
    }

    /// A VST3 slot keeps its id, settings and format through a save; an Audio Unit is marked
    /// `au`; a slot written before the format field existed opens as it was.
    #[test]
    fn plugin_formats_are_saved_and_old_slots_still_open() {
        use crate::plugins::PluginSlot;
        let mut p = Project::demo();
        let vst3 = format!("vst3:{}", "5A".repeat(16));
        let mut inst = PluginSlot::new(&vst3, "vubeatz: VU202");
        inst.state = Some(vec![b'P', b'W', b'V', b'3', 0, 0, 0, 0, 0, 0, 0, 0]);
        p.tracks[0].au_instrument = Some(inst);
        p.tracks[0].au_effects = vec![PluginSlot::new("aufx:DEC :SToy", "Soundtoys: Decapitator")];
        let (doc, _) = to_doc(&p);
        let t = &doc.tracks[0];
        assert_eq!(
            t.au_instrument.as_ref().map(|d| d.format.as_str()),
            Some("vst3")
        );
        assert_eq!(t.au_effects[0].format, "au");
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        let back = q.tracks[0].au_instrument.as_ref().expect("the VST3");
        assert_eq!(
            (back.id.as_str(), back.name.as_str()),
            (vst3.as_str(), "vubeatz: VU202")
        );
        assert_eq!(
            back.state,
            p.tracks[0]
                .au_instrument
                .as_ref()
                .and_then(|s| s.state.clone())
        );
        assert_eq!(q.tracks[0].au_effects[0].id, "aufx:DEC :SToy");

        // As stored: an old slot (no format) reads as before; a bare class id with the
        // vst3 format is found again.
        let old: prowave_project::PluginDoc = serde_json::from_str(
            r#"{"id":"aufx:DEC :SToy","name":"Soundtoys: Decapitator","state":"","bypass":true}"#,
        )
        .unwrap();
        assert_eq!(old.format, "");
        assert_eq!(plugin_slot(&old).id, "aufx:DEC :SToy");
        assert!(plugin_slot(&old).bypass);
        let bare = prowave_project::PluginDoc {
            id: "5A".repeat(16),
            format: "vst3".into(),
            ..old
        };
        assert_eq!(plugin_slot(&bare).id, vst3);
    }

    #[test]
    fn the_effects_of_stereo_out_are_saved_and_an_old_file_has_none() {
        use prowave_engine::{sd, FxKind};
        let mut p = Project::empty();
        let mut glue = crate::model::Insert::new(FxKind::Reverb);
        glue.params[sd::WET] = -20.0;
        glue.params[sd::LO_SPREAD] = 60.0;
        let mut comp = crate::model::Insert::new(FxKind::Compressor);
        comp.bypass = true;
        p.master_inserts = vec![glue, comp];
        let (doc, _) = to_doc(&p);
        assert_eq!(doc.master_fx.len(), 2);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.master_inserts, p.master_inserts);
        // They count as a change to save.
        assert_ne!(
            crate::file_commands::content(&p),
            crate::file_commands::content(&Project::empty())
        );
        // A file from before has none.
        let (old, _) = from_doc(
            &ProjectDoc::default(),
            Path::new("."),
            &egui::Context::default(),
        );
        assert!(old.master_inserts.is_empty());
    }

    #[test]
    fn stereo_out_plugins_and_their_lanes_are_saved_and_older_files_still_open() {
        use crate::model::AutoTarget;
        use crate::plugins::PluginSlot;
        let mut p = Project::empty();
        p.master_inserts = vec![crate::model::Insert::new(prowave_engine::FxKind::Reverb)];
        let mut delay = PluginSlot::new("aufx:dely:appl", "Apple: AUDelay");
        delay.state = Some(vec![1, 2, 3]);
        let mut limiter = PluginSlot::new("aufx:lmtr:appl", "Apple: AUPeakLimiter");
        limiter.bypass = true;
        p.master_au_effects = vec![delay, limiter];
        let target = AutoTarget::Plugin { slot: 1, param: 2 };
        p.master_auto.plugin_lane(
            &crate::automation::ParamDesc {
                target,
                name: "Dry Wet Mix".into(),
                lo: 0.0,
                hi: 100.0,
                stepped: false,
                unit: String::new(),
                choices: Vec::new(),
            },
            "aufx:dely:appl",
        );
        p.master_auto.set_point(target, 4.0, 0.25);
        p.master_auto.shown = target;
        let (doc, _) = to_doc(&p);
        // Through the file's JSON and back.
        let json = serde_json::to_string(&doc).expect("json");
        let doc: ProjectDoc = serde_json::from_str(&json).expect("parsed");
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.master_inserts, p.master_inserts);
        assert_eq!(q.master_au_effects.len(), 2);
        for (a, b) in q.master_au_effects.iter().zip(&p.master_au_effects) {
            assert_eq!(
                (&a.id, &a.name, &a.state, a.bypass),
                (&b.id, &b.name, &b.state, b.bypass)
            );
        }
        assert_eq!(q.master_auto.plugins, p.master_auto.plugins);
        assert_eq!(q.master_auto.shown, target);
        // A file with the built-in-only master chain (no plug-in fields) still opens.
        let mut old: serde_json::Value = serde_json::from_str(&json).expect("value");
        let obj = old.as_object_mut().expect("an object");
        obj.remove("master_plugins");
        obj.remove("master_auto_plugins");
        let old: ProjectDoc = serde_json::from_value(old).expect("an older file");
        let (q, _) = from_doc(&old, Path::new("."), &egui::Context::default());
        assert_eq!(q.master_inserts, p.master_inserts);
        assert!(q.master_au_effects.is_empty() && q.master_auto.plugins.is_empty());
    }

    #[test]
    fn project_settings_are_saved_and_a_hostile_file_is_held_in_range() {
        let mut p = Project::empty();
        p.click_volume_db = -20.0;
        p.click_accent = false;
        p.count_in_bars = 3;
        p.tuning_hz = 432.0;
        p.midi_in_port = Some("Keys".into());
        let (doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.click_volume_db, -20.0);
        assert!(!q.click_accent);
        assert_eq!(q.count_in_bars, 3);
        assert_eq!(q.tuning_hz, 432.0);
        assert_eq!(q.midi_in_port.as_deref(), Some("Keys"));

        // A file from before these settings has the old behaviour.
        let (old, _) = from_doc(
            &ProjectDoc {
                count_in_bars: 0,
                ..ProjectDoc::default()
            },
            Path::new("."),
            &egui::Context::default(),
        );
        assert_eq!(old.click_volume_db, DEFAULT_CLICK_DB);
        assert!(old.click_accent);
        assert_eq!((old.count_in_bars, old.tuning_hz), (1, 440.0));

        // Hand-edited values are held in range; not-a-number falls back.
        let mut bad = doc.clone();
        bad.click_volume_db = Some(f32::NAN);
        bad.tuning_hz = Some(9000.0);
        bad.count_in_bars = 200;
        let (r, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        assert_eq!(r.click_volume_db, DEFAULT_CLICK_DB);
        assert_eq!(r.tuning_hz, MAX_TUNING_HZ);
        assert_eq!(r.count_in_bars, MAX_COUNT_IN_BARS);
        bad.click_volume_db = Some(50.0);
        bad.tuning_hz = Some(f32::INFINITY);
        let (r, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        assert_eq!((r.click_volume_db, r.tuning_hz), (0.0, 440.0));
    }

    #[test]
    fn vca_assignments_are_saved_and_hand_edits_cannot_break_them() {
        let mut p = Project::empty();
        p.tracks.clear();
        p.tracks.push(Track::new("Inst", TrackKind::Instrument));
        p.tracks.push(Track::new("VCA 1", TrackKind::Vca));
        p.tracks.push(Track::new("Inst 2", TrackKind::Instrument));
        assert!(p.assign_vca(0, Some(1)));
        p.tracks[1].volume_db = -4.0;
        let (doc, media) = to_doc(&p);
        assert_eq!(doc.tracks[0].vca, Some(1));
        let _ = media;
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.tracks[1].kind, TrackKind::Vca);
        assert_eq!(q.tracks[0].vca, Some(1));
        assert_eq!(q.tracks[1].volume_db, -4.0);
        // Pointing at a track that is not a VCA, at itself, at nothing, or a VCA at a VCA.
        let mut bad = doc.clone();
        bad.tracks[0].vca = Some(2);
        bad.tracks[2].vca = Some(2);
        bad.tracks[1].vca = Some(1);
        let (r, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        assert!(r.tracks.iter().all(|t| t.vca.is_none()));
        bad.tracks[0].vca = Some(99);
        let (r, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        assert_eq!(r.tracks[0].vca, None);
    }

    #[test]
    fn audio_tracks_keep_their_input() {
        let mut p = Project::empty();
        p.tracks.clear();
        p.tracks.push(Track::new("Vox", TrackKind::Audio));
        p.tracks.push(Track::new("Guitar", TrackKind::Audio));
        p.tracks[0].input = InputSource::Mono(3);
        p.tracks[1].input = InputSource::Stereo(2);
        let (mut doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.tracks[0].input, InputSource::Mono(3));
        assert_eq!(q.tracks[1].input, InputSource::Stereo(2));
        // A damaged or hand-edited file cannot ask for a channel that cannot exist.
        doc.tracks[1].input = u16::MAX;
        let (r, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        let top = prowave_engine::MAX_INPUT_CHANNELS as u16 - 2;
        assert_eq!(r.tracks[1].input, InputSource::Stereo(top));
    }

    #[test]
    fn a_soundfont_instrument_keeps_its_file_and_preset() {
        use crate::model::SoundFontUse;
        let mut p = Project::empty();
        p.tracks.clear();
        let mut t = Track::new("Organ", TrackKind::Instrument);
        t.soundfont = Some(SoundFontUse {
            path: "/sf/GM.sf2".into(),
            bank: 0,
            program: 19,
        });
        p.tracks.push(t);
        p.tracks.push(Track::new("Drums", TrackKind::Instrument));
        let (mut doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(
            q.tracks[0].soundfont,
            Some(SoundFontUse {
                path: "/sf/GM.sf2".into(),
                bank: 0,
                program: 19
            })
        );
        assert_eq!(q.tracks[1].soundfont, None);
        // An empty path is no SoundFont, and a hand-edited program cannot leave the MIDI range.
        doc.tracks[0].soundfont = Some("  ".into());
        let (r, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(r.tracks[0].soundfont, None);
        doc.tracks[0].soundfont = Some("/sf/GM.sf2".into());
        doc.tracks[0].soundfont_program = 200;
        let (r, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(r.tracks[0].soundfont.as_ref().map(|s| s.program), Some(127));
    }

    #[test]
    fn external_midi_tracks_keep_their_port_and_channel() {
        let mut p = Project::empty();
        p.tracks.clear();
        let mut t = Track::new("Synth", TrackKind::ExternalMidi);
        t.midi_port = Some("USB MIDI Interface".into());
        t.midi_channel = 10;
        p.tracks.push(t);
        p.tracks.push(Track::new("Piano", TrackKind::Instrument));
        let (doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.tracks[0].kind, TrackKind::ExternalMidi);
        assert_eq!(q.tracks[0].midi_port.as_deref(), Some("USB MIDI Interface"));
        assert_eq!(q.tracks[0].midi_channel, 10);
        assert!(q.tracks[0].kind.has_regions());
        assert_eq!(
            (q.tracks[1].midi_port.clone(), q.tracks[1].midi_channel),
            (None, 1)
        );
        // A hand-edited file cannot give a channel the MIDI cable does not have.
        let mut bad = doc.clone();
        bad.tracks[0].midi_channel = 99;
        bad.tracks[1].midi_channel = 0;
        bad.tracks[0].midi_port = Some(String::new());
        let (r, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        assert_eq!(
            (r.tracks[0].midi_channel, r.tracks[1].midi_channel),
            (16, 1)
        );
        assert_eq!(r.tracks[0].midi_port, None);
    }

    #[test]
    fn tracks_keep_their_midi_input_and_their_other_destinations() {
        use crate::midi_routing::{MidiDest, TrackMidi};
        let mut p = Project::empty();
        p.tracks.clear();
        let mut ext = Track::new("Synth", TrackKind::ExternalMidi);
        ext.midi_port = Some("Moog Muse".into());
        ext.midi_channel = 1;
        ext.midi_io = TrackMidi {
            in_port: Some("OP-1".into()),
            in_channel: 3,
            outs: vec![
                MidiDest {
                    port: "Subsequent 25".into(),
                    channel: 1,
                },
                MidiDest {
                    port: "Moog Muse".into(),
                    channel: 2,
                },
            ],
        };
        p.tracks.push(ext);
        p.tracks.push(Track::new("Piano", TrackKind::Instrument));
        let (doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.tracks[0].midi_io, p.tracks[0].midi_io);
        assert_eq!(
            q.tracks[1].midi_io,
            TrackMidi::default(),
            "All, no more outs"
        );
        // The device is kept by name whether or not it is connected.
        assert_eq!(doc.tracks[0].midi_in_port.as_deref(), Some("OP-1"));
        // A track on its defaults writes none of the new fields: the file is as it was
        // before them, and an older version of the program reads the first port and channel.
        let text = serde_json::to_string(&doc).unwrap();
        let piano = serde_json::to_string(&doc.tracks[1]).unwrap();
        assert!(text.contains("\"midi_outs\"") && text.contains("\"midi_in_port\""));
        for field in ["midi_in_port", "midi_in_channel", "midi_outs"] {
            assert!(!piano.contains(field), "{field}");
        }
        assert_eq!(doc.tracks[0].midi_port.as_deref(), Some("Moog Muse"));
        assert_eq!(doc.tracks[0].midi_channel, 1);
        // A file from before the fields opens with every input on All and one destination.
        let mut old: serde_json::Value = serde_json::to_value(&doc).unwrap();
        for t in old["tracks"].as_array_mut().unwrap() {
            let t = t.as_object_mut().unwrap();
            for field in ["midi_in_port", "midi_in_channel", "midi_outs"] {
                t.remove(field);
            }
        }
        let old: prowave_project::ProjectDoc = serde_json::from_value(old).unwrap();
        let (r, _) = from_doc(&old, Path::new("."), &egui::Context::default());
        assert_eq!(r.tracks[0].midi_io, TrackMidi::default());
        assert_eq!(r.tracks[0].midi_port.as_deref(), Some("Moog Muse"));
        // A hand-edited file cannot give a channel the MIDI cable does not have, a nameless
        // port or more destinations than a track has.
        let mut bad = doc.clone();
        bad.tracks[0].midi_in_channel = 99;
        bad.tracks[0].midi_in_port = Some(String::new());
        bad.tracks[0].midi_outs = (0..20)
            .map(|n| prowave_project::MidiOutDoc {
                port: if n == 0 {
                    String::new()
                } else {
                    format!("P{n}")
                },
                channel: 40,
            })
            .collect();
        let (r, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        let io = &r.tracks[0].midi_io;
        assert_eq!((io.in_port.clone(), io.in_channel), (None, 0));
        assert_eq!(io.outs.len(), crate::midi_routing::MAX_OUTS - 1);
        assert!(io
            .outs
            .iter()
            .all(|d| d.channel == 16 && !d.port.is_empty()));
    }

    #[test]
    fn hand_edited_signature_changes_are_sorted_and_cleaned() {
        let mut doc = to_doc(&Project::empty()).0;
        doc.sig_changes = [(9, 7, 8), (1, 5, 4), (3, 0, 3), (3, 6, 8), (100_000, 2, 4)]
            .into_iter()
            .map(|(bar, num, den)| SigChangeDoc { bar, num, den })
            .collect();
        let (p, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        let got: Vec<(u32, u8, u8)> = p
            .sig_changes
            .iter()
            .map(|c| (c.bar, c.num, c.den))
            .collect();
        // Bar 1 and bars past the limit are dropped, a bad signature is repaired, and two
        // changes on one bar leave one.
        assert_eq!(got, vec![(3, 1, 4), (9, 7, 8)]);
    }

    #[test]
    fn hand_edited_tempo_changes_are_sorted_and_cleaned() {
        let mut doc = to_doc(&Project::empty()).0;
        doc.tempo_changes = [(64.0, 90.0), (0.0, 50.0), (16.0, f32::NAN), (8.0, 2000.0)]
            .into_iter()
            .map(|(beat, bpm)| TempoChangeDoc {
                beat,
                bpm,
                ramp: true,
            })
            .collect();
        let (p, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        let got: Vec<(f64, f32)> = p.tempo_changes.iter().map(|t| (t.beat, t.bpm)).collect();
        assert_eq!(got, vec![(8.0, 990.0), (64.0, 90.0)]);
        assert!(
            !p.tempo_changes.last().is_some_and(|t| t.ramp),
            "the last change has nothing to ramp to"
        );
    }

    #[test]
    fn pattern_and_drummer_regions_are_saved_with_their_settings_and_notes() {
        use crate::model::Generator;
        use crate::pattern::{parts, DrumStyle, StepRate};
        let mut p = Project::empty();
        let drums = p.add_track(TrackKind::Drummer);
        let d = p.add_generated_region(drums, true, 2.0).unwrap();
        let q = p.add_generated_region(drums, false, 8.0).unwrap();
        if let Some(Generator::Drummer(params)) = p.tracks[drums].regions[d]
            .generated
            .as_mut()
            .map(|g| &mut g.source)
        {
            params.style = DrumStyle::Funk;
            params.complexity = 77;
            params.seed = 12345;
            params.parts = parts::ALL & !parts::TOMS;
        }
        p.regenerate(drums, d);
        if let Some(Generator::Pattern(pattern)) = p.tracks[drums].regions[q]
            .generated
            .as_mut()
            .map(|g| &mut g.source)
        {
            pattern.steps = 12;
            pattern.rate = StepRate::EighthTriplet;
            pattern.rows[0].steps[11] = 64;
            pattern.rows[0].chance[3] = 40;
            pattern.rows[0].tie[5] = true;
            pattern.rows[1].repeat[2] = 3;
            pattern.direction = crate::pattern::Direction::PingPong;
            pattern.seed = 99;
        }
        p.regenerate(drums, q);

        let (doc, _) = to_doc(&p);
        let r = &doc.tracks[drums].regions;
        assert_eq!(
            r[d].drummer.as_ref().map(|x| x.style.as_str()),
            Some("funk")
        );
        assert!(r[d].pattern.is_none() && r[q].drummer.is_none());
        assert_eq!(r[q].pattern.as_ref().map(|x| x.rate.as_str()), Some("1/8T"));
        let (back, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        for ri in [d, q] {
            let (a, b) = (
                &p.tracks[drums].regions[ri],
                &back.tracks[drums].regions[ri],
            );
            assert_eq!(
                a.generated.as_ref().map(|g| &g.source),
                b.generated.as_ref().map(|g| &g.source)
            );
            assert_eq!(a.notes, b.notes, "the notes are the ones that were saved");
        }
        // Opening does not remake the notes, and a different length does.
        let mut back = back;
        assert!(!back.refresh_generated());
        back.tracks[drums].regions[d].len_bars = 6.0;
        assert!(back.refresh_generated());
        // Hand-edited files: nothing breaks.
        let mut bad = doc.clone();
        bad.tracks[drums].regions[q].pattern = Some(prowave_project::PatternDoc {
            steps: 9999,
            rate: "weird".into(),
            swing: f32::NAN,
            gate: -4.0,
            direction: "sideways".into(),
            seed: 3,
            rows: (0..40)
                .map(|_| prowave_project::PatternRowDoc {
                    pitch: 200,
                    steps: vec![255; 500],
                    chance: vec![255; 500],
                    tie: vec![true; 500],
                    repeat: vec![0; 500],
                })
                .collect(),
        });
        bad.tracks[drums].regions[d].drummer = Some(prowave_project::DrummerDoc {
            style: "polka".into(),
            complexity: 255,
            parts: 255,
            ..Default::default()
        });
        let (fixed, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        match fixed.tracks[drums].regions[q]
            .generated
            .as_ref()
            .map(|g| &g.source)
        {
            Some(Generator::Pattern(x)) => {
                assert_eq!((x.steps, x.rows.len()), (64, 16));
                assert_eq!(x.rate, StepRate::Sixteenth);
                assert!(x.rows.iter().all(|r| r.pitch == 127 && r.steps.len() == 64));
                assert!(x.rows.iter().all(
                    |r| r.chance.iter().all(|c| *c == 100) && r.repeat.iter().all(|c| *c == 1)
                ));
                assert_eq!(x.direction, crate::pattern::Direction::Forward);
            }
            other => panic!("{other:?}"),
        }
        match fixed.tracks[drums].regions[d]
            .generated
            .as_ref()
            .map(|g| &g.source)
        {
            Some(Generator::Drummer(x)) => {
                assert_eq!((x.complexity, x.parts), (100, 63));
                assert_eq!(x.style, DrumStyle::Rock);
            }
            other => panic!("{other:?}"),
        }
        // A file from before these regions has neither.
        assert!(RegionDoc::default().pattern.is_none() && RegionDoc::default().drummer.is_none());
    }

    #[test]
    fn midi_fx_are_saved_in_order_and_unknown_ones_are_dropped() {
        use crate::midi_fx::{FxSlot, MidiFx};
        use prowave_engine::{ArpMode, ArpRate, ArpSettings};
        let mut p = Project::demo();
        let mut arp = ArpSettings {
            rate: ArpRate::Eighth,
            mode: ArpMode::UpDown,
            octaves: 2,
            gate: 60,
            swing: 20,
            latch: true,
            length: 12,
            ..ArpSettings::default()
        };
        arp.steps[3].on = false;
        arp.steps[4].tie = true;
        arp.steps[11].transpose = 12;
        p.tracks[0].midi_fx = vec![
            FxSlot {
                fx: MidiFx::Arpeggiator(arp),
                on: true,
            },
            FxSlot {
                fx: MidiFx::Transposer { semitones: -5 },
                on: false,
            },
        ];
        let (mut doc, _) = to_doc(&p);
        assert_eq!(doc.tracks[0].midi_fx[0].kind, "step_arpeggiator");
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.tracks[0].midi_fx, p.tracks[0].midi_fx);
        assert!(q.tracks[1].midi_fx.is_empty(), "older files have none");
        doc.tracks[0].midi_fx.insert(
            1,
            prowave_project::MidiFxDoc {
                kind: "from the future".into(),
                ..Default::default()
            },
        );
        let (r, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(r.tracks[0].midi_fx, p.tracks[0].midi_fx);
        // A project saved before the step pattern: its Arpeggiator opens as the same notes.
        doc.tracks[0].midi_fx = vec![prowave_project::MidiFxDoc {
            kind: "arpeggiator".into(),
            settings: vec![1.0, 2.0, 2.0, 60.0],
            ..Default::default()
        }];
        let (old, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(
            old.tracks[0].midi_fx[0].fx,
            MidiFx::Arpeggiator(ArpSettings {
                rate: ArpRate::Eighth,
                mode: ArpMode::UpDown,
                octaves: 2,
                gate: 60,
                step_velocity: 0,
                ..ArpSettings::default()
            })
        );
    }

    #[test]
    fn tempo_curves_and_smpte_settings_are_saved() {
        let mut p = Project::empty();
        p.tempo = 100.0;
        p.add_tempo_change(16.0, 140.0);
        p.add_tempo_change(32.0, 90.0);
        p.set_tempo_ramp(0, true);
        p.set_tempo_ramp(1, true);
        let (doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert!(q.tempo_ramp && q.tempo_changes[0].ramp && !q.tempo_changes[1].ramp);
        assert_eq!(q.tempo_points(), p.tempo_points());
        assert_eq!(q.tempo_at(8.0), 120.0, "halfway up the first curve");
        // A file from before tempo curves has none.
        let old = ProjectDoc::default();
        assert!(!old.tempo_ramp);

        // SMPTE and MIDI Time Code settings.
        p.smpte_rate = SmpteRate::Fps29_97Drop;
        p.smpte_start = [10, 5, 3, 7];
        p.mtc_out = Some("Out Port".into());
        p.mtc_in = Some("In Port".into());
        let (doc, _) = to_doc(&p);
        assert_eq!(doc.smpte_rate, "29.97df");
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.smpte_rate, SmpteRate::Fps29_97Drop);
        assert_eq!(q.smpte_start, [10, 5, 3, 7]);
        assert_eq!(q.mtc_out.as_deref(), Some("Out Port"));
        assert_eq!(q.mtc_in.as_deref(), Some("In Port"));
        for rate in SmpteRate::ALL {
            assert_eq!(smpte_rate_from_name(smpte_rate_name(rate)), rate);
        }
        // Hand-edited values are repaired: a rate that does not exist, a start that does not
        // exist, a drop-frame label that is skipped.
        let mut bad = doc.clone();
        bad.smpte_rate = "48".into();
        bad.smpte_start = [99, 99, 99, 99];
        bad.mtc_out = Some(String::new());
        let (q, _) = from_doc(&bad, Path::new("."), &egui::Context::default());
        assert_eq!(q.smpte_rate, SmpteRate::Fps25);
        assert_eq!(q.smpte_start, [23, 59, 59, 24]);
        assert_eq!(q.mtc_out, None);
        assert_eq!(
            valid_smpte_start([0, 1, 0, 0], SmpteRate::Fps29_97Drop),
            [0, 1, 0, 2]
        );
        assert_eq!(
            valid_smpte_start([0, 10, 0, 0], SmpteRate::Fps29_97Drop),
            [0, 10, 0, 0]
        );
    }

    #[test]
    fn flex_edits_and_the_groove_track_are_saved_and_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut p = Project::empty();
        let wav = dir.path().join("take.wav");
        write_wav(&wav);
        crate::import::import_audio(&mut p, &wav, &ctx).unwrap();
        let t = p.tracks.len() - 1;
        crate::flex_edit::set_mode(&mut p, t, 0, prowave_engine::FlexMode::Slicing);
        {
            let f = p.tracks[t].regions[0]
                .audio
                .as_mut()
                .unwrap()
                .flex
                .as_mut()
                .unwrap();
            f.markers = crate::flex_edit::markers_from([(0.1, 0.15), (0.3, 0.32)]);
            f.pitch = vec![prowave_engine::PitchShift {
                start: 0.0,
                end: 0.2,
                semitones: -1.5,
            }];
            // The region plays a made file that is not the recording.
            f.rendered = 7;
            f.follow = Some(crate::flex_edit::TempoFollow {
                one_secs: -0.25,
                beats: vec![0.25, 0.75, 1.25],
                first: 1,
                bpm: 120.0,
            });
        }
        p.tracks[t].regions[0].audio.as_mut().unwrap().file.path = dir.path().join("made.wav");
        crate::groove::set_groove_track(&mut p, Some(t));
        p.tracks[0].params.follow_groove = true;
        let path = save_project(&p, &dir.path().join("flex")).unwrap();
        let (q, warnings) = open_project(&path, &ctx).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let a = q.tracks[t].regions[0].audio.as_ref().unwrap();
        let f = a.flex.as_ref().unwrap();
        assert_eq!(f.mode, prowave_engine::FlexMode::Slicing);
        assert_eq!(f.markers.len(), 2);
        assert_eq!((f.markers[1].src, f.markers[1].dst), (0.3, 0.32));
        assert_eq!(f.pitch.len(), 1);
        assert_eq!(f.pitch[0].semitones, -1.5);
        let fol = f.follow.as_ref().unwrap();
        assert_eq!((fol.one_secs, fol.first, fol.bpm), (-0.25, 1, 120.0));
        assert_eq!(fol.beats, vec![0.25, 0.75, 1.25]);
        // The recording was saved (not the made file), and the sound is made again.
        assert_eq!(a.file.path, f.original.path);
        assert_eq!(f.rendered, 0);
        assert!(q.tracks[t].params.groove);
        assert!(q.tracks[0].params.follow_groove);
    }

    /// Pro Wave Texture's settings (every knob, FREEZE and QUALITY) come back from a saved
    /// project, and the effect opens with them.
    #[test]
    fn texture_settings_are_saved_and_opened_again() {
        use prowave_engine::texture as tx;
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut p = Project::demo();
        let info = prowave_engine::native_info(tx::ID).unwrap();
        let mut slot = crate::native_fx_ui::new_slot(info);
        let mut v = crate::native_fx_ui::values(&slot, info);
        for (k, x) in [
            (tx::TIME, 812.0),
            (tx::SIZE, 150.0),
            (tx::SHAPE, 33.0),
            (tx::PITCH, -850.0),
            (tx::TIME_RANDOM, -420.0),
            (tx::PITCH_RANDOM, 999.0),
            (tx::DENSITY, 777.0),
            (tx::FEEDBACK, 640.0),
            (tx::DRY_WET, 1000.0),
            (tx::REVERB, 5.0),
            (tx::FREEZE, 1.0),
            (tx::QUALITY, 3.0),
        ] {
            v[k] = x;
        }
        slot.state = Some(crate::native_fx_ui::encode(&v));
        p.tracks[1].au_effects = vec![slot];
        let path = save_project(&p, &dir.path().join("texture")).unwrap();
        let (q, warnings) = open_project(&path, &ctx).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let s = &q.tracks[1].au_effects[0];
        assert_eq!(s.id, tx::ID);
        assert_eq!(s.name, tx::NAME);
        let back = crate::native_fx_ui::values(s, info);
        assert_eq!(back, v);
        let fx = prowave_engine::open_native(tx::ID, 44100, &back).unwrap();
        for (k, x) in back.iter().enumerate() {
            assert_eq!(fx.param(k), *x, "{}", info.params[k].name);
        }
    }

    #[test]
    fn ableton_automation_is_saved_and_opened_again() {
        use crate::model::{AutoPoint, AutoTarget, Insert};
        use prowave_engine::FxKind;
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut p = Project::demo();
        p.tracks[1].sends = vec![SendSlot {
            bus: Some(1),
            level: 0.5,
            pre: false,
        }];
        let info = &prowave_engine::native_effects()[0];
        p.tracks[1].au_effects = vec![crate::native_fx_ui::new_slot(info)];
        let a = &mut p.tracks[1].auto;
        // A step (a jump at beat 2), Mute, a send, a plug-in parameter.
        a.volume = vec![
            AutoPoint::new(0.0, -6.0),
            AutoPoint::new(2.0, -6.0),
            AutoPoint::new(2.0, 0.0),
        ];
        a.set_point(AutoTarget::Mute, 4.0, 1.0);
        a.set_point(AutoTarget::Send { slot: 0 }, 1.0, 0.25);
        a.plugins.push(crate::model::PluginLane {
            slot: 1,
            param: 2,
            plugin: info.id.to_string(),
            lo: -10.0,
            hi: 10.0,
            stepped: true,
            points: vec![AutoPoint::new(0.5, 0.75)],
        });
        a.shown = AutoTarget::Plugin { slot: 1, param: 2 };
        a.extra = vec![AutoTarget::Mute, AutoTarget::Send { slot: 0 }];
        // Overriding is not saved: the file plays every envelope.
        a.overridden = vec![AutoTarget::Volume];
        p.master_inserts = vec![Insert::new(FxKind::Compressor)];
        p.master_auto.set_point(AutoTarget::Volume, 8.0, -3.0);
        p.master_auto
            .set_point(AutoTarget::Fx { slot: 0, param: 0 }, 0.0, 0.5);
        p.master_auto.shown = AutoTarget::Fx { slot: 0, param: 0 };
        let path = save_project(&p, &dir.path().join("auto")).unwrap();
        let (q, warnings) = open_project(&path, &ctx).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let (a, b) = (&p.tracks[1].auto, &q.tracks[1].auto);
        assert_eq!(b.volume, a.volume);
        assert_eq!(b.mute, a.mute);
        assert_eq!(b.sends, a.sends);
        assert_eq!(b.plugins, a.plugins);
        assert_eq!((b.shown, &b.extra), (a.shown, &a.extra));
        assert!(b.overridden.is_empty());
        assert_eq!(q.master_auto.volume, p.master_auto.volume);
        assert_eq!(q.master_auto.fx, p.master_auto.fx);
        assert_eq!(q.master_auto.shown, p.master_auto.shown);
        // A file from before Pro Wave had these opens with none of them.
        let mut doc = to_doc(&p).0;
        doc.tracks[1].auto_mute.clear();
        doc.tracks[1].auto_sends.clear();
        doc.tracks[1].auto_plugins.clear();
        doc.tracks[1].auto_shown = "nonsense:9".into();
        doc.tracks[1].auto_lanes = vec!["send:200".into(), "pan".into()];
        doc.master_auto_volume.clear();
        let old = from_doc(&doc, dir.path(), &ctx).0;
        let o = &old.tracks[1].auto;
        assert!(o.mute.is_empty() && o.sends.is_empty() && o.plugins.is_empty());
        assert_eq!(
            (o.shown, &o.extra),
            (AutoTarget::Volume, &vec![AutoTarget::Pan])
        );
        assert!(old.master_auto.volume.is_empty());
    }

    #[test]
    fn effects_sends_and_automation_are_saved_and_damaged_ones_are_tamed() {
        use crate::model::{AutoTarget, Insert};
        use prowave_engine::FxKind;
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut p = Project::demo();
        let mut eq = Insert::new(FxKind::ChannelEq);
        eq.params[1] = 7.5;
        let mut delay = Insert::new(FxKind::Delay);
        delay.bypass = true;
        delay.params[0] = 250.0;
        let mut amp = Insert::new(FxKind::Amp);
        amp.params[0] = 3.0; // Plexi Lead
        amp.params[1] = 28.0;
        amp.params[7] = 1.0; // 4x12 British
        amp.params[8] = 0.8;
        p.tracks[1].inserts = vec![eq, delay, amp];
        p.tracks[1].sends = vec![
            SendSlot {
                bus: Some(2),
                level: 0.6,
                pre: true,
            },
            SendSlot {
                bus: Some(5),
                level: 0.2,
                pre: false,
            },
        ];
        p.tracks[1].auto.set_point(AutoTarget::Volume, 4.0, -12.0);
        p.tracks[1].auto.set_point(AutoTarget::Volume, 1.0, -3.0);
        p.tracks[1].auto.set_point(AutoTarget::Pan, 2.0, 0.5);
        p.tracks[1].auto.volume[0].curve = -0.4;
        let delay_time = AutoTarget::Fx { slot: 1, param: 0 };
        p.tracks[1].auto.set_point(delay_time, 2.0, 0.25);
        p.tracks[1].auto.set_point(delay_time, 6.0, 0.75);
        p.tracks[1].auto.fx[0].points[1].curve = 0.5;
        let g = p.add_group("Keys").unwrap();
        p.groups[g].pan = false;
        assert!(p.assign_group(1, Some(g)));
        assert!(p.assign_group(2, Some(g)));
        let path = save_project(&p, &dir.path().join("fx")).unwrap();
        let (q, warnings) = open_project(&path, &ctx).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let t = &q.tracks[1];
        assert_eq!(t.inserts, p.tracks[1].inserts);
        assert_eq!(t.sends, p.tracks[1].sends);
        assert_eq!(t.auto.volume.len(), 2);
        assert_eq!(
            (
                t.auto.volume[0].beat,
                t.auto.volume[0].value,
                t.auto.volume[0].curve
            ),
            (1.0, -3.0, -0.4)
        );
        assert_eq!(t.auto.volume[1], crate::model::AutoPoint::new(4.0, -12.0));
        assert_eq!(t.auto.pan, [crate::model::AutoPoint::new(2.0, 0.5)]);
        assert_eq!(t.auto.fx, p.tracks[1].auto.fx);
        assert_eq!(t.auto.lane(delay_time)[1].curve, 0.5);
        assert_eq!(q.groups, p.groups);
        assert_eq!(
            (q.tracks[1].group, q.tracks[2].group, q.tracks[0].group),
            (Some(g), Some(g), None)
        );
        // Runtime state is not saved.
        assert_eq!(t.auto.held, None);

        // Files from before: names only and one send.
        let mut doc = to_doc(&p).0;
        doc.tracks[1].fx.clear();
        doc.tracks[1].sends.clear();
        doc.tracks[1].send_bus = Some(4);
        doc.tracks[1].send_level = 0.9;
        let old = from_doc(&doc, dir.path(), &ctx).0;
        assert_eq!(
            old.tracks[1].inserts.len(),
            3,
            "{:?}",
            doc.tracks[1].inserts
        );
        assert_eq!(old.tracks[1].inserts[0], Insert::new(FxKind::ChannelEq));
        assert_eq!(old.tracks[1].inserts[2], Insert::new(FxKind::Amp));
        assert_eq!(old.tracks[1].sends.len(), 1);
        assert_eq!(old.tracks[1].sends[0].bus, Some(4));

        // Damaged: unknown effects, wild numbers, too many of everything.
        let mut doc = to_doc(&p).0;
        let wild = prowave_project::InsertDoc {
            kind: "Delay".into(),
            bypass: false,
            params: vec![f32::NAN, 1e30, -5.0],
        };
        doc.tracks[1].fx = vec![
            prowave_project::InsertDoc {
                kind: "Mystery Plug-in".into(),
                ..Default::default()
            },
            wild,
        ];
        doc.tracks[1]
            .fx
            .extend((0..40).map(|_| prowave_project::InsertDoc {
                kind: "Chorus".into(),
                ..Default::default()
            }));
        doc.tracks[1].sends = (0..30)
            .map(|k| prowave_project::SendDoc {
                bus: k as u8,
                level: 9.0,
                pre: false,
            })
            .collect();
        doc.tracks[1].auto_mode = "Nonsense".into();
        doc.tracks[1].auto_volume = vec![
            [f64::NAN, 1.0, 0.0],
            [1.0, 1e9, 9.0],
            [-4.0, 0.0, 0.0],
            [2.0, -1e9, f64::NAN],
            [2.0, 3.0, 0.0],
        ];
        doc.tracks[1].auto_fx = (0..300)
            .map(|k| prowave_project::AutoFxDoc {
                slot: (k % 40) as u8,
                param: (k % 90) as u8,
                points: vec![[1.0, 7.0, 0.0]],
            })
            .collect();
        doc.groups = (0..100)
            .map(|k| prowave_project::GroupDoc {
                name: "g".repeat(200 + k),
                ..Default::default()
            })
            .collect();
        doc.tracks[1].group = Some(500);
        doc.tracks[2].group = Some(3);
        let q = from_doc(&doc, dir.path(), &ctx).0;
        let t = &q.tracks[1];
        assert!(t.inserts.len() <= prowave_engine::MAX_INSERTS);
        assert_eq!(
            t.inserts[0].kind,
            FxKind::Delay,
            "the unknown one is left out"
        );
        for (v, info) in t.inserts[0].params.iter().zip(t.inserts[0].kind.params()) {
            assert!((info.min..=info.max).contains(v), "{v}");
        }
        assert!(t.sends.len() <= crate::model::MAX_SENDS);
        assert!(t
            .sends
            .iter()
            .all(|s| s.bus.is_some_and(|b| (1..=8).contains(&b))));
        assert!(t.sends.iter().all(|s| s.level <= 1.0));
        // Two points at one beat are a jump: both stay.
        assert_eq!(
            t.auto.volume,
            [
                crate::model::AutoPoint {
                    beat: 1.0,
                    value: 6.0,
                    curve: 1.0
                },
                crate::model::AutoPoint::new(2.0, -60.0),
                crate::model::AutoPoint::new(2.0, 3.0)
            ]
        );
        assert!(t.auto.fx.len() <= 128);
        for l in &t.auto.fx {
            assert!(usize::from(l.slot) < prowave_engine::MAX_INSERTS);
            assert!(usize::from(l.param) < prowave_engine::MAX_FX_PARAMS);
            assert!(l.points.iter().all(|p| p.value == 1.0));
        }
        assert_eq!(q.groups.len(), crate::model::MAX_GROUPS);
        assert!(q.groups.iter().all(|g| g.name.chars().count() <= 64));
        assert_eq!(q.tracks[1].group, None, "no such group");
        assert_eq!(q.tracks[2].group, Some(3));
    }

    #[test]
    fn wild_flex_data_in_a_file_is_tamed() {
        let original = AudioFile {
            path: "x.wav".into(),
            sample_rate: 44_100,
            frames: 1,
            channels: 2,
        };
        let doc = prowave_project::FlexDoc {
            groove_onsets: None,
            mode: "Nonsense".into(),
            markers: vec![
                [f64::NAN, 1.0],
                [1.0, 1e300],
                [2.0, 1.0],
                [1.0, 2.0],
                [-1.0, 3.0],
            ],
            pitch: vec![
                prowave_project::FlexPitchDoc {
                    start: 0.0,
                    end: 1.0,
                    semitones: 500.0,
                },
                prowave_project::FlexPitchDoc {
                    start: 2.0,
                    end: 1.0,
                    semitones: 1.0,
                },
            ],
            melody: None,
            follow: Some(prowave_project::FollowDoc {
                one_secs: 0.0,
                beats: vec![1.0, 0.5, f64::NAN],
                first: 0,
                bpm: 120.0,
            }),
        };
        let f = flex_from_doc(&doc, original);
        assert!(f.follow.is_none(), "beats out of order are not followed");
        assert_eq!(f.mode, prowave_engine::FlexMode::default());
        assert_eq!(f.markers.len(), 1);
        assert_eq!(f.pitch.len(), 1);
        assert_eq!(f.pitch[0].semitones, 24.0);
    }

    #[test]
    fn save_and_open_round_trip_the_demo_with_edits() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut p = Project::demo();
        p.tempo = 101.0;
        p.add_tempo_change(32.0, 140.0);
        let m = p.add_marker(16.0);
        p.markers[m].name = "Chorus".into();
        p.set_signature_from(9, (3, 4));
        p.set_signature_from(17, (7, 8));
        p.cycle = true;
        p.tracks[0].regions[0].params.transpose = 5;
        // Piano Roll edits: a muted note and MIDI Draw lanes (a controller, a bend, pressure).
        p.tracks[0].regions[0].notes[1].mute = true;
        {
            use crate::model::{Control, CHANNEL_PRESSURE, PITCH_BEND};
            let controls = &mut p.tracks[0].regions[0].controls;
            for (start, num, val) in [
                (0.5, 1, 90),
                (1.0, 11, 64),
                (1.5, PITCH_BEND, 16383),
                (2.0, PITCH_BEND, 0),
                (2.5, CHANNEL_PRESSURE, 127),
            ] {
                controls.push(Control { start, num, val });
            }
        }
        p.tracks[4].regions[0].params.gain_db = -3.5;
        p.tracks[4].regions[0].params.fade_in = 2.0;
        p.tracks[4].regions[0].params.fade_curve = FadeCurve::SCurve;
        p.tracks[4].regions[0].params.reverse = true;
        p.tracks[4].regions[0].params.crossfade = true;
        p.tracks[0].params.key_limit = (40, 90);
        p.tracks[2].sends[0].pre = true;
        p.tracks[3].height = 2.5;
        let wav = dir.path().join("loop.wav");
        write_wav(&wav);
        crate::import::import_audio(&mut p, &wav, &ctx).unwrap();
        // The same file used twice is embedded once.
        let dup = p.tracks.last().unwrap().regions[0].clone();
        p.tracks.last_mut().unwrap().regions.push(Region {
            start_bar: 9.0,
            ..dup
        });

        let file = save_project(&p, &dir.path().join("song")).unwrap();
        assert_eq!(file.extension().unwrap(), "prowave");
        assert_eq!(to_doc(&p).1.len(), 1);

        let (q, warnings) = open_project(&file, &ctx).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(q.name, "song");
        assert_eq!((q.tempo, q.cycle), (101.0, true));
        assert_eq!(q.tempo_changes, p.tempo_changes, "the Tempo track is saved");
        assert_eq!(q.markers, p.markers, "and the Marker track");
        assert_eq!(
            (q.sig, q.sig_changes.clone()),
            (p.sig, p.sig_changes.clone()),
            "and the Signature track"
        );
        assert_eq!(q.tracks.len(), p.tracks.len());
        assert_eq!(
            q.tracks[0].regions[0].notes.len(),
            p.tracks[0].regions[0].notes.len()
        );
        assert_eq!(q.tracks[0].regions[0].params.transpose, 5);
        assert_eq!(
            q.tracks[0].regions[0].notes, p.tracks[0].regions[0].notes,
            "notes with their mute are saved"
        );
        assert!(q.tracks[0].regions[0].notes[1].mute);
        assert_eq!(
            q.tracks[0].regions[0].controls, p.tracks[0].regions[0].controls,
            "MIDI Draw lanes are saved, bends with their 14 bits"
        );
        assert!(
            q.tracks[4].regions[0].params == p.tracks[4].regions[0].params,
            "region gain, fade and reverse are saved"
        );
        assert_eq!(q.tracks[0].params.key_limit, (40, 90));
        assert!(q.tracks[2].sends[0].pre);
        assert_eq!(q.tracks[3].height, 2.5);
        assert_eq!(q.tracks[0].inserts, p.tracks[0].inserts);
        let audio = q.tracks.last().unwrap();
        assert_eq!(audio.regions.len(), 2);
        assert!(audio.regions.iter().all(|r| r.audio.is_some()));
        assert_eq!(audio.regions[1].start_bar, 9.0);
    }

    #[test]
    fn aux_and_folder_tracks_and_their_nesting_survive_a_save() {
        let mut p = Project::demo();
        let (kinds, extra): (Vec<_>, Vec<_>) = (
            vec![TrackKind::Folder, TrackKind::Instrument, TrackKind::Aux],
            vec![(0u8, true), (1, false), (0, false)],
        );
        for ((kind, (indent, folded)), name) in
            kinds.into_iter().zip(extra).zip(["Stack", "In", "Rev"])
        {
            let mut t = Track::new(name, kind);
            (t.indent, t.folded) = (indent, folded);
            p.tracks.push(t);
        }
        let first_new = p.tracks.len() - 3;
        let (doc, _) = to_doc(&p);
        let (back, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        let got: Vec<_> = back.tracks[first_new..]
            .iter()
            .map(|t| (t.name.as_str(), t.kind, t.indent, t.folded))
            .collect();
        assert_eq!(
            got,
            [
                ("Stack", TrackKind::Folder, 0, true),
                ("In", TrackKind::Instrument, 1, false),
                ("Rev", TrackKind::Aux, 0, false),
            ]
        );
    }

    #[test]
    fn missing_media_keeps_the_region_and_warns() {
        let dir = tempfile::tempdir().unwrap();
        let doc = ProjectDoc {
            tracks: vec![TrackDoc {
                name: "Vox".into(),
                kind: TrackKindDoc::Audio,
                regions: vec![RegionDoc {
                    name: "gone".into(),
                    audio: Some("media/0_gone.wav".into()),
                    ..RegionDoc::default()
                }],
                ..TrackDoc::default()
            }],
            ..ProjectDoc::default()
        };
        let (p, warnings) = from_doc(&doc, dir.path(), &egui::Context::default());
        assert_eq!(p.tracks.len(), 1);
        let r = &p.tracks[0].regions[0];
        assert_eq!(r.name, "gone");
        assert!(r.audio.is_none() && r.is_audio());
        assert_eq!(
            r.missing.as_ref().unwrap().source,
            dir.path().join("media/0_gone.wav")
        );
        assert_eq!(warnings.len(), 1);
    }

    /// The audio regions of the project's last track.
    fn last_regions(p: &Project) -> &[Region] {
        &p.tracks.last().unwrap().regions
    }

    #[test]
    fn saving_with_a_deleted_audio_file_succeeds_and_the_region_plays_again_when_the_file_is_back()
    {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let usb = dir.path().join("usb");
        std::fs::create_dir(&usb).unwrap();
        let wav = usb.join("loop.wav");
        write_wav(&wav);
        let mut p = Project::empty();
        p.position_beats = 8.0;
        crate::import::import_audio(&mut p, &wav, &ctx).unwrap();
        let t = p.tracks.len() - 1;
        p.tracks[t].regions[0].params.gain_db = -4.5;
        p.tracks[t].regions[0].params.fade_in = 0.5;
        p.tracks[t].regions[0].params.offset_secs = 0.125;
        p.tracks[t].regions[0].name = "Loop".into();
        let (start, len) = (
            p.tracks[t].regions[0].start_bar,
            p.tracks[t].regions[0].len_bars,
        );
        // The drive is ejected.
        std::fs::remove_file(&wav).unwrap();

        let saved = write_project(&p, &dir.path().join("song"), true).unwrap();
        assert_eq!(saved.missing, vec![wav.clone()], "the user is told which");
        assert!(saved.path.is_file());

        let same = |r: &Region| {
            assert_eq!(
                (r.name.as_str(), r.start_bar, r.len_bars),
                ("Loop", start, len)
            );
            assert_eq!(
                (r.params.gain_db, r.params.fade_in, r.params.offset_secs),
                (-4.5, 0.5, 0.125)
            );
        };
        let (q, warnings) = open_project(&saved.path, &ctx).unwrap();
        assert_eq!(q.tracks.len(), p.tracks.len());
        assert_eq!(warnings, vec![wav.display().to_string()]);
        let r = &last_regions(&q)[0];
        same(r);
        assert!(r.audio.is_none());
        assert_eq!(r.missing.as_ref().unwrap().source, wav);

        // Saved and opened once more with the file still away: nothing is lost on the way.
        let again = write_project(&q, &dir.path().join("again"), true).unwrap();
        assert_eq!(again.missing, vec![wav.clone()]);
        let (q, _) = open_project(&again.path, &ctx).unwrap();
        same(&last_regions(&q)[0]);
        assert!(last_regions(&q)[0].missing.is_some());

        // The drive is back: the region plays its file again, from where it was.
        write_wav(&wav);
        let (q, warnings) = open_project(&again.path, &ctx).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let r = &last_regions(&q)[0];
        same(r);
        assert!(r.missing.is_none());
        assert_eq!(r.audio.as_ref().unwrap().file.path, wav);
        // And the next save puts the audio in the project, for good.
        let whole = write_project(&q, &dir.path().join("whole"), true).unwrap();
        assert!(whole.missing.is_empty());
        std::fs::remove_file(&wav).unwrap();
        let (q, warnings) = open_project(&whole.path, &ctx).unwrap();
        assert!(warnings.is_empty());
        assert!(last_regions(&q)[0].audio.is_some());
    }

    #[test]
    fn audio_that_was_saved_once_is_kept_when_its_file_goes_away_later() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let wav = dir.path().join("downloads.wav");
        write_wav(&wav);
        let bytes = std::fs::read(&wav).unwrap();
        let mut p = Project::empty();
        crate::import::import_audio(&mut p, &wav, &ctx).unwrap();
        let file = save_project(&p, &dir.path().join("song")).unwrap();
        // The imported file is moved away while the project is open; Save, twice.
        std::fs::remove_file(&wav).unwrap();
        for _ in 0..2 {
            let saved = write_project(&p, &file, true).unwrap();
            assert!(saved.missing.is_empty(), "the audio is in the project file");
        }
        // Save A Copy and Save As take it from there too.
        let copy = write_project(&p, &dir.path().join("copy"), false).unwrap();
        assert!(copy.missing.is_empty());
        let other = write_project(&p, &dir.path().join("other"), true).unwrap();
        assert!(other.missing.is_empty());
        for f in [&file, &copy.path, &other.path] {
            let out = tempfile::tempdir().unwrap();
            let doc = prowave_project::load(f, out.path()).unwrap();
            let entry = doc.tracks.last().unwrap().regions[0].audio.clone().unwrap();
            assert_eq!(std::fs::read(out.path().join(entry)).unwrap(), bytes);
            let (q, warnings) = open_project(f, &ctx).unwrap();
            assert!(warnings.is_empty());
            assert!(last_regions(&q)[0].audio.is_some());
        }
    }

    #[test]
    fn opening_with_unreadable_audio_keeps_the_region_and_saving_keeps_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        // A project whose embedded audio is not audio any more (damaged on disk).
        let damaged: Vec<u8> = (0..3000u32).map(|i| (i * 31 % 253) as u8).collect();
        let take = dir.path().join("take.wav");
        std::fs::write(&take, &damaged).unwrap();
        let flex = prowave_project::FlexDoc {
            mode: "Slicing".into(),
            markers: vec![[0.0, 0.0], [1.0, 1.5]],
            ..Default::default()
        };
        let doc = ProjectDoc {
            tracks: vec![
                TrackDoc {
                    name: "Keys".into(),
                    ..TrackDoc::default()
                },
                TrackDoc {
                    name: "Vox".into(),
                    kind: TrackKindDoc::Audio,
                    regions: vec![RegionDoc {
                        name: "Take 3".into(),
                        start_bar: 5.0,
                        len_bars: 4.0,
                        audio: Some("media/0_take.wav".into()),
                        gain_db: -6.0,
                        fade_out: 1.0,
                        offset_secs: 0.75,
                        loop_beats: 8.0,
                        flex: Some(flex.clone()),
                        ..RegionDoc::default()
                    }],
                    ..TrackDoc::default()
                },
            ],
            ..ProjectDoc::default()
        };
        let file = dir.path().join("song.prowave");
        let media = [MediaFile::new("media/0_take.wav", &take)];
        assert!(prowave_project::save(&file, &doc, &media)
            .unwrap()
            .is_empty());

        let (mut p, warnings) = open_project(&file, &ctx).unwrap();
        assert_eq!(
            warnings,
            vec!["0_take.wav".to_string()],
            "named to the user"
        );
        assert_eq!(p.tracks[1].regions.len(), 1, "the region is not dropped");
        let first = p.tracks[1].regions[0].clone();
        let r = &first;
        assert!(r.audio.is_none() && r.is_audio());
        assert_eq!(r.missing.as_ref().unwrap().flex, Some(flex.clone()));
        assert_eq!(
            (r.name.as_str(), r.start_bar, r.len_bars),
            ("Take 3", 5.0, 4.0)
        );

        // What is saved for it is what was opened.
        let embedded = |f: &Path| {
            let out = tempfile::tempdir().unwrap();
            let doc = prowave_project::load(f, out.path()).unwrap();
            let r = doc.tracks[1].regions[0].clone();
            let bytes = std::fs::read(out.path().join(r.audio.as_ref().unwrap())).unwrap();
            (r, bytes)
        };
        let as_opened = |r: &RegionDoc| {
            assert_eq!(
                (r.name.as_str(), r.start_bar, r.len_bars, r.gain_db),
                ("Take 3", 5.0, 4.0, -6.0)
            );
            assert_eq!((r.fade_out, r.offset_secs, r.loop_beats), (1.0, 0.75, 8.0));
            assert_eq!(r.flex, Some(flex.clone()));
            assert_eq!(r.audio_source, "", "its audio is in the file");
        };
        let saved = write_project(&p, &dir.path().join("as"), true).unwrap();
        assert!(saved.missing.is_empty());
        let (r, bytes) = embedded(&saved.path);
        as_opened(&r);
        assert_eq!(bytes, damaged, "the bytes are carried through untouched");

        // Opened again it is still there, still missing; and saved again, still whole.
        let (q, warnings) = open_project(&saved.path, &ctx).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(q.tracks[1].regions[0].missing.is_some());
        let twice = write_project(&q, &saved.path, true).unwrap();
        assert!(twice.missing.is_empty());
        let (r, bytes) = embedded(&twice.path);
        as_opened(&r);
        assert_eq!(bytes, damaged);

        // The unpacked copy is cleaned away by the system: the bytes come from the old file.
        std::fs::remove_file(&q.tracks[1].regions[0].missing.as_ref().unwrap().source).unwrap();
        let over = write_project(&q, &twice.path, true).unwrap();
        assert!(over.missing.is_empty());
        let (r_over, bytes) = embedded(&twice.path);
        as_opened(&r_over);
        assert_eq!(bytes, damaged);

        // Copy, paste, cut, split, move, delete and Undo on it: no panic, and it stays what
        // it is.
        let mut v = crate::tracks_area::TracksView::default();
        let mut clip = Vec::new();
        let mut history = crate::undo::History::new(&p);
        p.selected_track = 1;
        v.select_only(1, 0);
        assert!(crate::region_edit::copy_selected(&p, &v, &mut clip));
        assert!(
            crate::region_edit::can_paste(&p, &clip),
            "it goes on audio tracks"
        );
        p.position_beats = 64.0;
        crate::region_edit::paste_at_playhead(&mut p, &mut v, &clip);
        assert_eq!(p.tracks[1].regions.len(), 2);
        assert!(p.tracks[1].regions[1].missing.is_some());
        p.selected_track = 0;
        assert!(
            !crate::region_edit::can_paste(&p, &clip),
            "not on a MIDI track"
        );
        p.selected_track = 1;
        let at = p.region_start_beats(&p.tracks[1].regions[0]) + 4.0;
        assert!(p.split_region(1, 0, at));
        assert_eq!(p.tracks[1].regions.len(), 3);
        let (left, right) = (&p.tracks[1].regions[0], &p.tracks[1].regions[1]);
        assert!(left.missing.is_some() && right.missing.is_some());
        assert!(
            right.params.offset_secs > left.params.offset_secs,
            "the right half starts later in the file"
        );
        assert!(!p.join_regions(1, 0), "not joined: its edit cannot be read");
        p.tracks[1].regions[1].start_bar += 2.0;
        history.record(&p);
        v.select_only(1, 0);
        crate::region_edit::cut_selected(&mut p, &mut v, &mut clip);
        assert_eq!(p.tracks[1].regions.len(), 2);
        v.select_only(1, 0);
        crate::tracks_area::delete_selected(&mut p, &mut v);
        assert!(history.undo(&mut p));
        assert_eq!(p.tracks[1].regions.len(), 3);
        assert!(history.undo(&mut p));
        assert_eq!(p.tracks[1].regions.len(), 1);
        assert_eq!(p.tracks[1].regions[0].missing, first.missing);
        assert!(history.redo(&mut p));
        // The edited arrangement saves and opens with every piece.
        let saved = write_project(&p, &dir.path().join("edited"), true).unwrap();
        assert!(saved.missing.is_empty());
        let (q, _) = open_project(&saved.path, &ctx).unwrap();
        assert_eq!(q.tracks[1].regions.len(), 3);
        assert!(q.tracks[1].regions.iter().all(|r| r.missing.is_some()));
    }

    #[test]
    fn hostile_values_are_brought_into_range() {
        let dir = tempfile::tempdir().unwrap();
        // A real audio file outside the media folder that a crafted project points at.
        let outside = dir.path().join("private.wav");
        write_wav(&outside);
        let doc = ProjectDoc {
            sig: (0, 3),
            cycle_start: -8.0,
            cycle_end: -16.0,
            tracks: vec![TrackDoc {
                key_limit: (200, 10),
                vel_limit: (0, 0),
                height: 1000.0,
                regions: vec![
                    RegionDoc {
                        start_bar: f32::INFINITY,
                        len_bars: 0.0,
                        quantize: Some(0.0),
                        notes: vec![NoteDoc {
                            lyric: String::new(),
                            start: -4.0,
                            len: 0.0,
                            pitch: 255,
                            vel: 0,
                            mute: false,
                        }],
                        ..RegionDoc::default()
                    },
                    RegionDoc {
                        audio: Some(outside.to_string_lossy().into_owned()),
                        ..RegionDoc::default()
                    },
                    RegionDoc {
                        audio: Some("media/../../private.wav".into()),
                        ..RegionDoc::default()
                    },
                ],
                ..TrackDoc::default()
            }],
            ..ProjectDoc::default()
        };
        let media = dir.path().join("media_root");
        let (p, warnings) = from_doc(&doc, &media, &egui::Context::default());
        assert_eq!(p.sig, (1, 4));
        assert_eq!((p.cycle_start, p.cycle_end), (0.0, 0.0));
        let t = &p.tracks[0];
        assert_eq!(t.height, Track::MAX_HEIGHT);
        assert_eq!(
            (t.params.key_limit, t.params.vel_limit),
            ((10, 127), (1, 1))
        );
        assert_eq!(t.regions.len(), 1, "both escaping audio paths are dropped");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let r = &t.regions[0];
        assert_eq!(
            (r.start_bar, r.len_bars, r.params.quantize),
            (1.0, 1.0 / 64.0, None)
        );
        let n = &r.notes[0];
        assert_eq!((n.start, n.pitch, n.vel), (0.0, 127, 1));
        assert!(n.len > 0.0);
    }

    #[test]
    fn unknown_names_are_leaked_once_per_session() {
        let a = intern("Hostile Plug-in Name");
        let b = intern(&String::from("Hostile Plug-in Name"));
        assert!(std::ptr::eq(a, b));
    }

    #[test]
    fn known_names_intern_to_static_strings() {
        assert!(std::ptr::eq(intern("Cmaj"), builtin_name("Cmaj").unwrap()));
        assert_eq!(
            intern("Some Third-Party Plug-in"),
            "Some Third-Party Plug-in"
        );
    }

    #[test]
    fn a_take_folder_and_its_sustain_events_survive_saving() {
        use crate::model::{Control, Take, TakeFolder};
        let mut p = Project::demo();
        let note = |start: f32, pitch: u8| Note {
            lyric: crate::lyrics::Lyric::NONE,
            mute: false,
            start,
            len: 0.5,
            pitch,
            vel: 90,
        };
        let pedal = |val: u8| Control {
            start: 0.0,
            num: 64,
            val: u16::from(val),
        };
        let takes = vec![
            Take {
                notes: vec![note(0.0, 60), note(2.0, 62)],
                controls: vec![pedal(127)],
            },
            Take {
                notes: vec![note(1.0, 64)],
                controls: vec![pedal(0)],
            },
        ];
        let mut folder = TakeFolder::new(takes, 8.0);
        folder.swipe(0, 0.0, 1.5);
        let r = &mut p.tracks[0].regions[0];
        folder.apply(&mut r.notes, &mut r.controls);
        r.folder = Some(folder.clone());

        let (doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        let got = &q.tracks[0].regions[0];
        let f = got.folder.as_ref().expect("the folder is back");
        assert_eq!(f.takes, folder.takes);
        assert_eq!(f.comp, folder.comp);
        assert_eq!(f.len, 8.0);
        assert!(!f.open, "opened or closed is not saved");
        assert_eq!(got.notes, p.tracks[0].regions[0].notes);
        assert_eq!(got.controls, p.tracks[0].regions[0].controls);
        // An ordinary region stays ordinary.
        assert!(q.tracks[1].regions[0].folder.is_none());
    }

    #[test]
    fn notes_and_outputs_are_saved() {
        let mut p = Project::empty();
        p.notes = "Second verse: double the vocal".into();
        p.tracks[0].output = 2;
        let (mut doc, _) = to_doc(&p);
        let (q, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(q.notes, p.notes);
        assert_eq!(q.tracks[0].output, 2);
        doc.tracks[0].output = 200;
        doc.notes = "x".repeat(crate::side_panes::MAX_NOTES + 10);
        let (r, _) = from_doc(&doc, Path::new("."), &egui::Context::default());
        assert_eq!(r.tracks[0].output, 0, "no such bus");
        assert_eq!(r.notes.len(), crate::side_panes::MAX_NOTES);
    }
}
