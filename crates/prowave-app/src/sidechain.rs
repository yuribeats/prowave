//! Side chain (Logic: the Side Chain menu in a plug-in window's header): the sound of another
//! track feeds the side-chain input of an effect, so that a compressor on a bass ducks to the
//! kick.
//!
//! A slot names its source by the source track's `key_id`, a number the track is given when
//! it first feeds a side chain and that the project keeps, so the choice holds when tracks are
//! added, deleted or moved. The source's sound is taken after its effects and before its
//! fader (its level and pan do not change what the effect hears; Mute and Solo do).
//!
//! The engine carries the feeds (`Command::SetSidechain`); this file says what they are, and
//! `engine_sync.rs` plans their delays with the delay compensation.
use crate::model::{Project, TrackKind};

/// What the side-chain feeds of a track's plug-ins are planned from, as the plug-in host
/// gives it (`PluginHost::keyed`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keyed {
    /// How often the track's plug-ins were replaced (the engine drops a strip's feeds then).
    pub made: u64,
    /// Which of its running effects have a side-chain input, one bit per effect.
    pub inputs: u64,
    /// The delay of each running effect, in samples.
    pub fx_delay: Vec<usize>,
}

/// One feed as the delay compensation plans it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanFeed {
    /// The source track.
    pub source: usize,
    /// The effect, by its place among the track's running effects.
    pub effect: u8,
    /// The delay of the effects ahead of it in the chain, in samples: the track's own sound
    /// reaches the effect that much later than it enters the chain.
    pub pre: usize,
}

/// A track's side-chain feeds and the delay of its plug-in effects where they run now (their
/// own, and the block of running them), in samples.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackKeys {
    pub fx_part: usize,
    pub feeds: Vec<PlanFeed>,
}

/// A number for [`crate::model::Track::key_id`] no track of `p` has. It stays below 2^48, so
/// every JSON reader keeps it whole.
fn new_key_id(p: &Project) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let state = std::collections::hash_map::RandomState::new();
    let mut salt = 0u64;
    loop {
        let mut h = state.build_hasher();
        h.write_u64(salt);
        let id = h.finish() & 0xFFFF_FFFF_FFFF;
        if id != 0 && p.tracks.iter().all(|t| t.key_id != id) {
            return id;
        }
        salt += 1;
    }
}

/// The track a slot's side-chain source names, if it is still in the project.
pub fn track_of_key(p: &Project, key: u64) -> Option<usize> {
    (key != 0)
        .then(|| p.tracks.iter().position(|t| t.key_id == key))
        .flatten()
}

/// Whether track `i` can feed a side chain: it has sound of its own.
pub fn can_feed(p: &Project, i: usize) -> bool {
    p.tracks.get(i).is_some_and(|t| {
        !matches!(
            t.kind,
            TrackKind::Vca | TrackKind::Folder | TrackKind::ExternalMidi
        )
    })
}

/// The tracks the Side Chain menu of a plug-in on track `i` offers, in the project's order.
pub fn sources(p: &Project, i: usize) -> Vec<usize> {
    (0..p.tracks.len())
        .filter(|&s| s != i && can_feed(p, s))
        .collect()
}

/// The track (strip) and place among its Audio FX of effect slot `uid`.
fn effect_of(p: &Project, uid: u64) -> Option<(usize, usize)> {
    p.tracks.iter().enumerate().find_map(|(ti, t)| {
        t.au_effects
            .iter()
            .position(|s| s.uid == uid)
            .map(|k| (ti, k))
    })
}

/// The source track of effect slot `uid`, if it has one that is still there.
pub fn source_of(p: &Project, uid: u64) -> Option<usize> {
    let (ti, k) = effect_of(p, uid)?;
    let s = track_of_key(p, p.tracks[ti].au_effects[k].sidechain?)?;
    (s != ti && can_feed(p, s)).then_some(s)
}

/// Sets the side-chain source of effect slot `uid` to track `source` (`None`: no side
/// chain). Returns whether the project changed; a slot that is not a track's effect, and a
/// source that cannot feed one, change nothing.
pub fn set_source(p: &mut Project, uid: u64, source: Option<usize>) -> bool {
    let Some((ti, k)) = effect_of(p, uid) else {
        return false;
    };
    let want = match source {
        None => None,
        Some(s) if s != ti && can_feed(p, s) => {
            if p.tracks[s].key_id == 0 {
                p.tracks[s].key_id = new_key_id(p);
            }
            Some(p.tracks[s].key_id)
        }
        Some(_) => return false,
    };
    let slot = &mut p.tracks[ti].au_effects[k];
    if slot.sidechain == want {
        return false;
    }
    slot.sidechain = want;
    true
}

/// The feeds of track `i` as the engine can carry them: its running effects (the ones not
/// bypassed, in order) that have a side-chain input and a source, the first
/// [`prowave_engine::SC_SLOTS`] of them. None while the running plug-ins are not the
/// project's (one did not open, or they are being replaced).
pub fn feeds_of(p: &Project, i: usize, keyed: &Keyed) -> Vec<PlanFeed> {
    let Some(t) = p.tracks.get(i) else {
        return Vec::new();
    };
    let running: Vec<_> = t.au_effects.iter().filter(|s| !s.bypass).collect();
    if running.len() != keyed.fx_delay.len() {
        return Vec::new();
    }
    let mut feeds = Vec::new();
    let mut pre = 0usize;
    for (j, slot) in running.iter().enumerate() {
        let source = slot
            .sidechain
            .and_then(|key| track_of_key(p, key))
            .filter(|&s| s != i && can_feed(p, s) && s < prowave_engine::MAX_TRACKS);
        if let Some(source) = source {
            if j < 64 && keyed.inputs & (1 << j) != 0 && feeds.len() < prowave_engine::SC_SLOTS {
                feeds.push(PlanFeed {
                    source,
                    effect: j as u8,
                    pre,
                });
            }
        }
        pre += keyed.fx_delay[j];
    }
    feeds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::PluginSlot;

    fn project() -> Project {
        let mut p = Project::empty();
        p.tracks.clear();
        p.add_track(TrackKind::Instrument);
        p.add_track(TrackKind::Instrument);
        p.add_track(TrackKind::Aux);
        p.add_track(TrackKind::Vca);
        p
    }

    #[test]
    fn a_source_is_named_by_a_number_that_follows_the_track() {
        let mut p = project();
        let comp = PluginSlot::new("aufx:test:test", "Test: Compressor");
        let uid = comp.uid;
        p.tracks[1].au_effects.push(comp);
        assert_eq!(sources(&p, 1), vec![0, 2], "not itself, not the VCA");
        assert!(set_source(&mut p, uid, Some(0)));
        assert!(
            !set_source(&mut p, uid, Some(0)),
            "no change the second time"
        );
        assert_ne!(p.tracks[0].key_id, 0);
        assert_eq!(source_of(&p, uid), Some(0));
        // A track put in ahead of the source moves it; the slot still names it.
        let kick = p.tracks.remove(0);
        p.tracks.insert(2, kick);
        assert_eq!(source_of(&p, uid), Some(2));
        // The source deleted: the slot has none.
        p.tracks.remove(2);
        assert_eq!(source_of(&p, uid), None);
    }

    #[test]
    fn a_track_cannot_feed_itself_and_a_vca_feeds_nothing() {
        let mut p = project();
        let comp = PluginSlot::new("aufx:test:test", "Test: Compressor");
        let uid = comp.uid;
        p.tracks[1].au_effects.push(comp);
        assert!(!set_source(&mut p, uid, Some(1)));
        assert!(!set_source(&mut p, uid, Some(3)));
        assert!(!set_source(&mut p, 0xdead, Some(0)), "no such slot");
        assert!(set_source(&mut p, uid, Some(2)), "an Aux strip can feed");
        assert!(set_source(&mut p, uid, None));
        assert_eq!(p.tracks[1].au_effects[0].sidechain, None);
    }

    #[test]
    fn feeds_are_the_running_effects_with_an_input_and_a_source() {
        let mut p = project();
        let mut off = PluginSlot::new("aufx:off :test", "Test: Bypassed");
        off.bypass = true;
        let eq = PluginSlot::new("aufx:eq  :test", "Test: EQ");
        let comp = PluginSlot::new("aufx:comp:test", "Test: Compressor");
        let (eq_uid, comp_uid) = (eq.uid, comp.uid);
        p.tracks[1].au_effects = vec![off, eq, comp];
        assert!(set_source(&mut p, comp_uid, Some(0)));
        assert!(set_source(&mut p, eq_uid, Some(0)));
        // Running: the EQ (no side-chain input, 64 samples of delay) and the compressor.
        let keyed = Keyed {
            made: 1,
            inputs: 0b10,
            fx_delay: vec![64, 0],
        };
        assert_eq!(
            feeds_of(&p, 1, &keyed),
            vec![PlanFeed {
                source: 0,
                effect: 1,
                pre: 64
            }]
        );
        // The running plug-ins are not the project's (one did not open): no feed.
        let fewer = Keyed {
            fx_delay: vec![0],
            ..keyed
        };
        assert!(feeds_of(&p, 1, &fewer).is_empty());
    }
}
