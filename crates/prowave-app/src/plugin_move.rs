//! A plug-in moved or copied from one Audio FX slot to another, on its own strip or on another
//! one (Logic: a plug-in dragged in the Mixer moves, with Option held it is copied).
//!
//! The plug-in arrives with its settings as they are at that moment. A running Audio Unit or
//! VST3 keeps them to itself until it is asked, so they are read from the instance when it is
//! dropped ([`drop_effect`]), not taken from what the project last read.
//!
//! A moved plug-in keeps its slot's `uid`. Its running instance belongs to the engine's
//! plug-ins of the strip it was on (`Command::SetPlugins` replaces a strip's plug-ins as a
//! whole), so it is not handed over: `PluginHost::sync` sees that both strips changed, closes
//! the window and retires the old instance (in that order), and opens a new one on the other
//! strip with the settings read here. A copy is a new slot with a new `uid`; the plug-in it
//! was copied from keeps running untouched.
use crate::mixer::MASTER_STRIP;
use crate::model::{Project, TrackKind};
use crate::plugins::{PluginHost, PluginSlot};

/// The most plug-in effects one strip takes: an automation lane names its plug-in by a slot
/// number that is one byte, with 0 the instrument.
pub const MAX_STRIP_PLUGINS: usize = 254;

/// Where a plug-in is after [`place_effect`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The strip it is on (a track, or [`MASTER_STRIP`]).
    pub strip: usize,
    /// Its place among that strip's plug-in effects.
    pub at: usize,
    /// Its slot's uid: the moved plug-in's own, or the new one of a copy.
    pub uid: u64,
    /// False when it was dropped where it already is: the project is as it was.
    pub changed: bool,
}

/// Whether strip `i` (a track, or [`MASTER_STRIP`]) has Audio FX slots: every strip but a VCA
/// fader and a folder.
pub fn takes_effects(p: &Project, i: usize) -> bool {
    i == MASTER_STRIP
        || p.tracks
            .get(i)
            .is_some_and(|t| !matches!(t.kind, TrackKind::Vca | TrackKind::Folder))
}

/// Moves the plug-in effect in slot `uid` to strip `to` (or puts a copy of it there, `copy`),
/// in front of the plug-in that is `at`-th among that strip's plug-in effects now (0 the
/// first; the count or more: after the last).
///
/// What goes with it: its settings as the project has them, Bypass, and its side-chain
/// source, unless the strip it lands on is that source or the Stereo Out (which takes no side
/// chain); then it has none. A moved plug-in takes its automation lanes along; a copy has
/// none, and the lanes stay with the plug-in it was copied from. The lanes of the plug-ins
/// around it on both strips keep pointing at their plug-ins.
pub fn place_effect(
    p: &mut Project,
    uid: u64,
    to: usize,
    at: usize,
    copy: bool,
) -> Result<Placed, &'static str> {
    let Some((from, j)) = p.find_au_effect(uid) else {
        return Err("that plug-in is not in an Audio FX slot");
    };
    if !takes_effects(p, to) {
        return Err("that strip has no Audio FX slots");
    }
    let len = p.strip_plugins(to).map_or(0, Vec::len);
    let at = at.min(len);
    if !copy && from == to {
        // Among its own strip's plug-ins: taking it out moves the ones after it up.
        let dest = if at > j { at - 1 } else { at };
        let changed = dest != j;
        if let Some((fx, auto)) = p.strip_plugins_mut(to) {
            let mut now = j;
            while now != dest {
                let next = if dest > now { now + 1 } else { now - 1 };
                fx.swap(now, next);
                auto.plugin_swapped(now, next);
                now = next;
            }
        }
        return Ok(Placed {
            strip: to,
            at: dest,
            uid,
            changed,
        });
    }
    if len >= MAX_STRIP_PLUGINS {
        return Err("that strip has no room for another plug-in");
    }
    let (mut slot, lanes): (PluginSlot, _) = if copy {
        let Some(mut slot) = p.strip_plugins(from).and_then(|fx| fx.get(j)).cloned() else {
            return Err("that plug-in is not in an Audio FX slot");
        };
        slot.uid = crate::plugins::new_uid();
        (slot, Vec::new())
    } else {
        let Some((fx, auto)) = p.strip_plugins_mut(from) else {
            return Err("that plug-in is not in an Audio FX slot");
        };
        let lanes = auto.take_plugin_lanes(j);
        (fx.remove(j), lanes)
    };
    // A strip does not feed its own side chain, and the Stereo Out's plug-ins take none.
    let own_key = p.tracks.get(to).map(|t| t.key_id).filter(|k| *k != 0);
    if to == MASTER_STRIP || (slot.sidechain.is_some() && slot.sidechain == own_key) {
        slot.sidechain = None;
    }
    let placed = Placed {
        strip: to,
        at,
        uid: slot.uid,
        changed: true,
    };
    let Some((fx, auto)) = p.strip_plugins_mut(to) else {
        return Err("that strip has no Audio FX slots");
    };
    fx.insert(at, slot);
    auto.plugin_inserted(at, lanes);
    Ok(placed)
}

/// [`place_effect`] for a plug-in the user drops (or a program moves) while the app runs: the
/// plug-in arrives with the settings its running instance has at this moment, so what was
/// changed in its window since the project last read it is not lost. A plug-in that is not
/// running (bypassed, or one of Pro Wave's own) has its settings in its slot already.
pub fn drop_effect(
    host: &PluginHost,
    p: &mut Project,
    uid: u64,
    to: usize,
    at: usize,
    copy: bool,
) -> Result<Placed, &'static str> {
    // Read before anything changes: the instance is still the one in slot `uid`.
    let live = host.settings_now(uid);
    let placed = place_effect(p, uid, to, at, copy)?;
    if let (true, Some(state)) = (placed.changed, live) {
        // A copy's original has them too: they are what it runs with, and the project would
        // read them from it the next time a strip's plug-ins change.
        for slot in crate::plugins::slots_mut(p).filter(|s| s.uid == placed.uid || s.uid == uid) {
            slot.state = Some(state.clone());
        }
    }
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::sync_with_history;
    use crate::plugins::tests::{FakeSink, NotingSink, Teardown, TeardownLog};
    use prowave_engine::AutoTarget;

    /// Three audio tracks; the first has the plug-ins `names` (stand-ins, each with its name
    /// as its settings).
    fn project(names: &[&str]) -> Project {
        let mut p = Project::empty();
        p.tracks.clear();
        for _ in 0..3 {
            p.add_track(TrackKind::Audio);
        }
        p.tracks[0].au_effects = names.iter().map(|n| fake(n)).collect();
        p
    }

    fn fake(name: &str) -> PluginSlot {
        let mut s = PluginSlot::new("fake:fx", name);
        s.state = Some(name.as_bytes().to_vec());
        s
    }

    fn names(p: &Project, strip: usize) -> Vec<String> {
        p.strip_plugins(strip)
            .map(|fx| fx.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default()
    }

    /// Whether the two projects hold the same (as Undo tells an edit from none).
    fn same(a: &Project, b: &Project) -> bool {
        !crate::undo::History::new(a).record(b)
    }

    fn lane(slot: u8) -> AutoTarget {
        AutoTarget::Plugin { slot, param: 7 }
    }

    #[test]
    fn a_move_within_a_strip_puts_the_plugin_in_front_of_the_one_it_is_dropped_on() {
        let mut p = project(&["a", "b", "c", "d"]);
        let uid = |p: &Project, n: &str| {
            let fx = p.strip_plugins(0).expect("the strip");
            fx.iter().find(|s| s.name == n).expect("there").uid
        };
        // Each plug-in's lane holds its place in the alphabet, to tell them apart.
        for k in 0..4u8 {
            p.tracks[0]
                .auto
                .set_point(lane(k + 1), 0.0, f32::from(k) / 10.0);
        }
        let a = uid(&p, "a");
        // In front of "d": after "c".
        let placed = place_effect(&mut p, a, 0, 3, false).expect("moved");
        assert_eq!(names(&p, 0), ["b", "c", "a", "d"]);
        assert_eq!((placed.at, placed.uid, placed.changed), (2, a, true));
        let values: Vec<f32> = (1..=4)
            .map(|s| p.tracks[0].auto.lane(lane(s))[0].value)
            .collect();
        assert_eq!(
            values,
            [0.1, 0.2, 0.0, 0.3],
            "each lane went with its plug-in"
        );
        // To the very end, and back to the front.
        place_effect(&mut p, a, 0, 99, false).expect("moved");
        assert_eq!(names(&p, 0), ["b", "c", "d", "a"]);
        place_effect(&mut p, a, 0, 0, false).expect("moved");
        assert_eq!(names(&p, 0), ["a", "b", "c", "d"]);
        // Dropped on either side of itself: nothing moves.
        let before = p.clone();
        for at in [0, 1] {
            let placed = place_effect(&mut p, a, 0, at, false).expect("stays");
            assert!(!placed.changed);
        }
        assert!(same(&p, &before));
    }

    #[test]
    fn a_move_to_another_strip_takes_settings_bypass_uid_and_lanes_along() {
        let mut p = project(&["eq", "comp", "verb"]);
        p.tracks[1].au_effects = vec![fake("x"), fake("y")];
        p.tracks[0].au_effects[1].bypass = true;
        let comp = p.tracks[0].au_effects[1].uid;
        p.tracks[0].auto.set_point(lane(2), 1.0, 0.25);
        p.tracks[0].auto.set_point(lane(3), 1.0, 0.75);
        p.tracks[0].auto.shown = lane(2);
        p.tracks[1].auto.set_point(lane(2), 1.0, 0.5);

        let placed = place_effect(&mut p, comp, 1, 1, false).expect("moved");
        assert_eq!(
            placed,
            Placed {
                strip: 1,
                at: 1,
                uid: comp,
                changed: true
            }
        );
        assert_eq!(names(&p, 0), ["eq", "verb"], "it left its strip");
        assert_eq!(names(&p, 1), ["x", "comp", "y"], "between the two");
        let moved = &p.tracks[1].au_effects[1];
        assert_eq!(moved.uid, comp, "a move keeps the slot's uid");
        assert_eq!(moved.state.as_deref(), Some(&b"comp"[..]));
        assert!(moved.bypass, "Bypass goes with it");
        // Its lane is on the new strip at its new slot; "y" and its lane moved down; "verb"
        // and its lane moved up; the old strip no longer shows the lane that left.
        assert_eq!(p.tracks[1].auto.lane(lane(2))[0].value, 0.25);
        assert_eq!(p.tracks[1].auto.lane(lane(3))[0].value, 0.5);
        assert_eq!(p.tracks[0].auto.lane(lane(2))[0].value, 0.75);
        assert!(p.tracks[0].auto.lane(lane(3)).is_empty());
        assert_eq!(p.tracks[0].auto.shown, AutoTarget::Volume);
    }

    #[test]
    fn a_copy_is_a_new_slot_with_the_same_settings_and_the_original_stays() {
        let mut p = project(&["eq", "comp"]);
        p.tracks[0].au_effects[1].bypass = true;
        let comp = p.tracks[0].au_effects[1].uid;
        p.tracks[0].auto.set_point(lane(2), 1.0, 0.25);

        let placed = place_effect(&mut p, comp, 2, 0, true).expect("copied");
        assert_eq!(names(&p, 0), ["eq", "comp"], "the original stays");
        assert_eq!(names(&p, 2), ["comp"]);
        let copy = &p.tracks[2].au_effects[0];
        assert_ne!(copy.uid, comp, "a copy is another instance");
        assert_eq!(copy.uid, placed.uid);
        assert_eq!(copy.state.as_deref(), Some(&b"comp"[..]));
        assert!(copy.bypass);
        assert_eq!(p.tracks[0].auto.lane(lane(2)).len(), 1, "its lane stays");
        assert!(p.tracks[2].auto.plugins.is_empty(), "a copy has no lanes");

        // A copy beside the original, on its own strip: the lanes after it move down.
        let eq = p.tracks[0].au_effects[0].uid;
        let placed = place_effect(&mut p, eq, 0, 1, true).expect("copied");
        assert_eq!(names(&p, 0), ["eq", "eq", "comp"]);
        assert_eq!(placed.at, 1);
        assert_ne!(p.tracks[0].au_effects[1].uid, eq);
        assert_eq!(p.tracks[0].auto.lane(lane(3))[0].value, 0.25);
        assert!(p.tracks[0].auto.lane(lane(2)).is_empty());
    }

    #[test]
    fn the_side_chain_goes_along_unless_the_plugin_lands_on_its_own_source() {
        let mut p = project(&["comp"]);
        let comp = p.tracks[0].au_effects[0].uid;
        // The compressor on track 1 listens to track 2.
        assert!(crate::sidechain::set_source(&mut p, comp, Some(1)));
        let key = p.tracks[1].key_id;
        assert_ne!(key, 0);

        // A copy on a third track listens to the same source.
        let third = place_effect(&mut p, comp, 2, 0, true).expect("copied");
        assert_eq!(p.tracks[2].au_effects[0].sidechain, Some(key));
        assert_eq!(crate::sidechain::source_of(&p, third.uid), Some(1));
        // A copy on the source itself has none: a strip does not feed its own side chain.
        place_effect(&mut p, comp, 1, 0, true).expect("copied");
        assert_eq!(p.tracks[1].au_effects[0].sidechain, None);
        // Nor has one on the Stereo Out.
        place_effect(&mut p, comp, MASTER_STRIP, 0, true).expect("copied");
        assert_eq!(p.master_au_effects[0].sidechain, None);
        // Moved to the third track it keeps its source; moved on to the source, it loses it.
        p.tracks[2].au_effects.clear();
        place_effect(&mut p, comp, 2, 0, false).expect("moved");
        assert_eq!(p.tracks[2].au_effects[0].sidechain, Some(key));
        p.tracks[1].au_effects.clear();
        place_effect(&mut p, comp, 1, 0, false).expect("moved");
        assert_eq!(p.tracks[1].au_effects[0].sidechain, None);
    }

    #[test]
    fn the_stereo_out_gives_and_takes_plugins_and_a_vca_or_a_folder_takes_none() {
        let mut p = project(&["eq"]);
        let eq = p.tracks[0].au_effects[0].uid;
        p.tracks[0].auto.set_point(lane(1), 0.0, 0.5);
        place_effect(&mut p, eq, MASTER_STRIP, 0, false).expect("moved");
        assert_eq!(names(&p, MASTER_STRIP), ["eq"]);
        assert_eq!(
            p.master_auto.lane(lane(1)).len(),
            1,
            "its lane is the master's"
        );
        place_effect(&mut p, eq, 1, 0, false).expect("moved back to a track");
        assert_eq!(p.tracks[1].auto.lane(lane(1)).len(), 1);
        assert!(p.master_auto.plugins.is_empty());

        let vca = p.add_track(TrackKind::Vca);
        let folder = p.add_track(TrackKind::Folder);
        let before = p.clone();
        for (to, copy) in [(vca, false), (vca, true), (folder, false), (99, true)] {
            assert!(place_effect(&mut p, eq, to, 0, copy).is_err());
        }
        assert!(place_effect(&mut p, 0xdead_beef, 0, 0, false).is_err());
        assert!(same(&p, &before), "a refused drop changes nothing");
        // An instrument is not an effect: it is not found in an Audio FX slot.
        let inst = p.add_track(TrackKind::Instrument);
        let synth = fake("synth");
        let synth_uid = synth.uid;
        p.tracks[inst].au_instrument = Some(synth);
        let before_inst = p.clone();
        assert!(place_effect(&mut p, synth_uid, 0, 0, false).is_err());
        assert!(same(&p, &before_inst));
    }

    #[test]
    fn a_moved_plugin_arrives_with_what_its_open_window_was_last_set_to() {
        let mut p = project(&["comp"]);
        let comp = p.tracks[0].au_effects[0].uid;
        let mut host = PluginHost::default();
        let mut history = crate::undo::History::new(&p);
        let log = TeardownLog::default();
        let mut sink = NotingSink {
            sink: FakeSink::default(),
            log: log.clone(),
        };
        assert!(sync_with_history(&mut host, &mut p, &mut history, &mut sink, 512).is_empty());
        log.lock().expect("the log").clear();
        // The user turns a knob in the plug-in's window; the project has not heard of it.
        host.fake(comp).expect("runs").turn_knob(b"comp, tweaked");
        host.open_fake_window(comp, &log);
        assert_eq!(
            p.tracks[0].au_effects[0].state.as_deref(),
            Some(&b"comp"[..])
        );

        let placed = drop_effect(&host, &mut p, comp, 2, 0, false).expect("moved");
        assert_eq!(placed.uid, comp);
        assert_eq!(
            p.tracks[2].au_effects[0].state.as_deref(),
            Some(&b"comp, tweaked"[..]),
            "read from the instance when it was dropped"
        );
        assert!(history.record(&p), "the drop is an edit");

        // The engine is brought in line: the window goes first, then both strips' plug-ins
        // are replaced, and the instance on the new strip starts with the tweaked settings.
        assert!(sync_with_history(&mut host, &mut p, &mut history, &mut sink, 512).is_empty());
        {
            let log = log.lock().expect("the log");
            assert_eq!(log.first(), Some(&Teardown::WindowClosed(comp)), "{log:?}");
            assert!(log.contains(&Teardown::Replaced(0)), "{log:?}");
            assert!(log.contains(&Teardown::Replaced(2)), "{log:?}");
        }
        let running = host.fake(comp).expect("runs on its new strip");
        assert_eq!(running.state(), b"comp, tweaked");
        assert!(!host.settings_changed());

        // One Undo step takes the whole move back, with the settings it was dropped with.
        running.turn_knob(b"comp, on track 3");
        assert!(history.undo(&mut p));
        assert_eq!(names(&p, 0), ["comp"]);
        assert!(p.tracks[2].au_effects.is_empty());
        assert!(!history.can_undo(), "it was one step");
        assert!(sync_with_history(&mut host, &mut p, &mut history, &mut sink, 512).is_empty());
        assert_eq!(p.tracks[0].au_effects[0].uid, comp);
        assert_eq!(
            host.fake(comp).expect("back on its strip").state(),
            b"comp, on track 3",
            "as the user last had it"
        );
        assert!(history.redo(&mut p));
        assert_eq!(names(&p, 2), ["comp"]);
    }

    #[test]
    fn a_copied_plugin_starts_with_the_originals_settings_of_that_moment() {
        let mut p = project(&["comp"]);
        let comp = p.tracks[0].au_effects[0].uid;
        let mut host = PluginHost::default();
        let mut history = crate::undo::History::new(&p);
        let log = TeardownLog::default();
        let mut sink = NotingSink {
            sink: FakeSink::default(),
            log: log.clone(),
        };
        assert!(sync_with_history(&mut host, &mut p, &mut history, &mut sink, 512).is_empty());
        log.lock().expect("the log").clear();
        let original = host.fake(comp).expect("runs");
        original.turn_knob(b"comp, tweaked");
        host.open_fake_window(comp, &log);

        let placed = drop_effect(&host, &mut p, comp, 1, 0, true).expect("copied");
        assert_ne!(placed.uid, comp);
        assert!(history.record(&p));
        assert!(sync_with_history(&mut host, &mut p, &mut history, &mut sink, 512).is_empty());
        let copy = host.fake(placed.uid).expect("the copy runs");
        assert_eq!(copy.state(), b"comp, tweaked");
        // The original was left alone: its strip was not replaced and its window is open.
        assert_eq!(*log.lock().expect("the log"), [Teardown::Replaced(1)]);
        assert_eq!(
            host.fake(comp).expect("still runs").state(),
            b"comp, tweaked"
        );
        // The two are apart from here on.
        copy.turn_knob(b"the copy's own");
        assert_eq!(original.state(), b"comp, tweaked");

        assert!(history.undo(&mut p));
        assert!(
            p.tracks[1].au_effects.is_empty(),
            "one step takes the copy away"
        );
        assert_eq!(names(&p, 0), ["comp"]);
        assert!(!history.can_undo());
    }
}
