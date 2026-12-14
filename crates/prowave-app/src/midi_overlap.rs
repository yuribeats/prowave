//! No MIDI region ever lies on top of another MIDI region of its track. This file is the one
//! place that makes it so; everything that makes, moves, copies, resizes, loops, imports or
//! records MIDI regions goes through it, and so does every edit when it becomes an Undo step
//! (`History::record_followed`), so a way of making regions that calls nothing here is settled
//! all the same.
//!
//! The rules (audio regions are left alone: they may overlap and crossfade):
//!
//! - **An edit** ([`Project::settle_midi_overlaps`]): the regions just placed win, as with
//!   Logic's Drag mode No Overlap. A MIDI region under a placed one is shortened so that it ends
//!   where the placed one starts, starts where the placed one ends, is cut in two when the
//!   placed one lies inside it, or goes when it is covered. Its notes that start in the part cut
//!   away go with it, and a note that sounds into it ends at the cut.
//! - **Take folders, Pattern and Drummer regions** are never cut (their notes are made from
//!   takes or settings). A region placed on one of them moves to the next free place on the
//!   track instead; so does one of them placed on another. A region that was only lengthened
//!   into one of them (or is one of them, lengthened into any region it may not cut) stays
//!   where it is and ends where that region begins.
//! - **A recording, and a project being opened** ([`Project::merge_midi_overlaps`]): nothing is
//!   deleted. Overlapping MIDI regions become one region that holds the notes of all of them,
//!   each where it was (Logic's Merge recording mode). Where a take folder is one of them the
//!   others become takes of it; a Pattern or Drummer region becomes an ordinary MIDI region
//!   with the notes it had.
//! - **Loops** never win: a loop stops where the next MIDI region of its track begins.
//!
//! [`Project::midi_overlaps`] lists what breaks the rule (nothing, after any of the above).

use crate::model::{CompSegment, Control, Note, Project, Region, Take};
use crate::tracks_area::TracksView;

/// Regions closer than this (quarter notes) touch; they do not overlap.
const EPS: f64 = 1e-3;

/// What was done to a region to keep the rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Shortened at its end, its start or both.
    Trimmed,
    /// Cut in two around a region placed inside it.
    Split,
    /// Covered by a placed region, and gone.
    Removed,
    /// Joined with the regions it overlapped into one that holds the notes of all.
    Merged,
    /// Moved to the next free place on its track.
    Moved,
    /// Its loop now stops where the next region begins.
    LoopCut,
}

impl Kind {
    /// The name the control interface gives it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Trimmed => "trimmed",
            Kind::Split => "split",
            Kind::Removed => "removed",
            Kind::Merged => "merged",
            Kind::Moved => "moved",
            Kind::LoopCut => "loop_cut",
        }
    }
}

/// One thing done to one region.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub track: usize,
    pub kind: Kind,
    /// The region's name before.
    pub name: String,
    /// Where it started and ended before (quarter notes); for [`Kind::LoopCut`], where its loop
    /// ended.
    pub was: (f64, f64),
    /// The regions it is now, by their place on the track: none when removed, two when split.
    pub now: Vec<usize>,
    /// How many of its notes went with the part cut away.
    pub notes_removed: usize,
}

/// What a settling did, and where each region of the tracks it changed is now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settled {
    pub changes: Vec<Change>,
    /// Per changed track, in the order they were settled: for each region index before, the
    /// indexes it has now.
    maps: Vec<(usize, Vec<Vec<usize>>)>,
}

impl Settled {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Where region `r` of track `t` is now (its first piece when it was split), or `None`
    /// when it is gone.
    pub fn follow(&self, t: usize, r: usize) -> Option<usize> {
        let mut at = Some(r);
        for (track, map) in &self.maps {
            if *track == t {
                at = at.and_then(|r| map.get(r)?.first().copied());
            }
        }
        at
    }

    /// `regions` (track, region) as they are now, without the ones that are gone.
    pub fn follow_all(&self, regions: &[(usize, usize)]) -> Vec<(usize, usize)> {
        regions
            .iter()
            .filter_map(|&(t, r)| Some((t, self.follow(t, r)?)))
            .collect()
    }

    /// Adds what a later settling did.
    pub fn extend(&mut self, later: Settled) {
        self.changes.extend(later.changes);
        self.maps.extend(later.maps);
    }

    /// The selection of the Tracks area follows its regions to where they are now.
    pub fn follow_selection(&self, v: &mut TracksView) {
        if self.maps.is_empty() {
            return;
        }
        let all = self.follow_all(
            &v.selected
                .into_iter()
                .chain(v.extra.iter().copied())
                .collect::<Vec<_>>(),
        );
        if all.is_empty() {
            v.selected = None;
            v.extra.clear();
        } else {
            v.select_many(&all);
        }
    }
}

/// A region of the track being settled.
struct Item {
    /// Stays with the region through the settling (its index before, or a new number for a
    /// piece cut off).
    uid: usize,
    /// The indexes before of the regions this one holds.
    from: Vec<usize>,
    region: Region,
    /// Start and end, in quarter notes.
    s: f64,
    e: f64,
    /// Its rank among the placed regions (a higher one wins), or `None` when it was there.
    placed: Option<usize>,
    midi: bool,
}

impl Item {
    /// A take folder, a Pattern or a Drummer region: never cut.
    fn protected(&self) -> bool {
        self.region.folder.is_some() || self.region.generated.is_some()
    }

    fn overlaps(&self, s: f64, e: f64) -> bool {
        self.s < e - EPS && self.e > s + EPS
    }
}

/// A change before the regions have their final places: the regions it left are named by uid.
struct Pending {
    kind: Kind,
    name: String,
    was: (f64, f64),
    now: Vec<usize>,
    notes_removed: usize,
}

impl Project {
    /// The pairs of MIDI regions that break the rule: (track, region, region), the second one
    /// starting inside the first or inside its loop. Empty when the rule holds.
    pub fn midi_overlaps(&self) -> Vec<(usize, usize, usize)> {
        let mut out = Vec::new();
        for (ti, t) in self.tracks.iter().enumerate() {
            let mut spans: Vec<(f64, f64, usize)> = t
                .regions
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.is_audio())
                .map(|(i, r)| (self.region_start_beats(r), self.region_loop_end_beats(r), i))
                .collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut reach: Option<(f64, usize)> = None;
            for &(s, e, i) in &spans {
                if let Some((end, by)) = reach {
                    if s < end - EPS {
                        out.push((ti, by, i));
                    }
                }
                if reach.is_none_or(|(end, _)| e > end) {
                    reach = Some((e, i));
                }
            }
        }
        out
    }

    /// Whether no MIDI region of track `ti` lies on another or on another's loop.
    fn midi_track_settled(&self, ti: usize) -> bool {
        let Some(t) = self.tracks.get(ti) else {
            return true;
        };
        let mut spans: Vec<(f64, f64)> = t
            .regions
            .iter()
            .filter(|r| !r.is_audio())
            .map(|r| (self.region_start_beats(r), self.region_loop_end_beats(r)))
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut reach = f64::NEG_INFINITY;
        for (s, e) in spans {
            if s < reach - EPS {
                return false;
            }
            reach = reach.max(e);
        }
        true
    }

    /// After an edit: makes the MIDI regions of track `ti` lie side by side again. The regions
    /// `placed` (the ones just made, moved or resized; a later one wins over an earlier one)
    /// win over the ones that were there, which are trimmed, cut in two or removed (see the
    /// module). Regions that were both there already and still overlap are merged, losing
    /// nothing. Loops stop at the next region.
    pub fn settle_midi_overlaps(&mut self, ti: usize, placed: &[usize]) -> Settled {
        self.settle_track(ti, placed, None, &[])
    }

    /// [`Project::settle_midi_overlaps`] for region `ri` of track `ti` after its end was moved
    /// (it was lengthened, or its notes made it grow): where it may not cut what it ran into
    /// (a take folder, a Pattern or a Drummer region), it ends where that region begins
    /// instead of moving behind it.
    pub fn settle_midi_resized(&mut self, ti: usize, ri: usize) -> Settled {
        self.settle_track(ti, &[ri], None, &[ri])
    }

    /// After a recording, and for a project being opened: the overlapping MIDI regions of
    /// track `ti` are merged, losing nothing (see the module). `top` is the region just
    /// recorded: in a take folder its take is the one that plays where it was recorded.
    pub fn merge_midi_overlaps(&mut self, ti: usize, top: Option<usize>) -> Settled {
        self.settle_track(ti, &[], top, &[])
    }

    /// [`Project::merge_midi_overlaps`] on every track (a project was opened).
    pub fn merge_all_midi_overlaps(&mut self) -> Settled {
        let mut out = Settled::default();
        for ti in 0..self.tracks.len() {
            out.extend(self.merge_midi_overlaps(ti, None));
        }
        out
    }

    /// Settles every track against `base`, the project as it was before the edit that is
    /// being finished: a region that is not in `base` at its place and length was placed by
    /// the edit and wins. With `merge` (a recording was part of the edit), or when tracks came
    /// or went, nothing wins and overlapping regions are merged.
    pub fn settle_midi_since(&mut self, base: &Project, merge: bool) -> Settled {
        let mut out = Settled::default();
        let same_tracks = base.tracks.len() == self.tracks.len();
        for ti in 0..self.tracks.len() {
            if self.midi_track_settled(ti) {
                continue;
            }
            let placed: Vec<usize> = if merge || !same_tracks {
                Vec::new()
            } else {
                // A region is as it was when the track had one of its name at its place and
                // length: first the one with its index, then any other not yet taken (regions
                // before it came or went). Each region that was there accounts for one.
                let was = &base.tracks[ti].regions;
                let now = &self.tracks[ti].regions;
                let same = |b: &Region, r: &Region| {
                    !b.is_audio()
                        && b.start_bar == r.start_bar
                        && b.len_bars == r.len_bars
                        && b.name == r.name
                };
                let mut taken = vec![false; was.len()];
                let mut kept = vec![false; now.len()];
                for (i, r) in now.iter().enumerate() {
                    if was.get(i).is_some_and(|b| same(b, r)) {
                        (taken[i], kept[i]) = (true, true);
                    }
                }
                for (i, r) in now.iter().enumerate() {
                    if kept[i] {
                        continue;
                    }
                    if let Some(k) = (0..was.len()).find(|&k| !taken[k] && same(&was[k], r)) {
                        (taken[k], kept[i]) = (true, true);
                    }
                }
                (0..now.len())
                    .filter(|&i| !kept[i] && !now[i].is_audio())
                    .collect()
            };
            // Of those, the ones that start where they did and only reach further.
            let grown: Vec<usize> = placed
                .iter()
                .copied()
                .filter(|&i| {
                    base.tracks[ti].regions.get(i).is_some_and(|b| {
                        let r = &self.tracks[ti].regions[i];
                        !b.is_audio() && b.start_bar == r.start_bar && b.len_bars < r.len_bars
                    })
                })
                .collect();
            out.extend(self.settle_track(ti, &placed, None, &grown));
        }
        out
    }

    /// Settles the tracks of `placed` (track, region) after an edit that placed them (see
    /// [`Project::settle_midi_overlaps`]). Returns what was done and where the placed regions
    /// are now.
    pub fn settle_midi_placed(
        &mut self,
        placed: &[(usize, usize)],
    ) -> (Settled, Vec<(usize, usize)>) {
        let mut tracks: Vec<usize> = placed.iter().map(|x| x.0).collect();
        tracks.sort_unstable();
        tracks.dedup();
        let mut out = Settled::default();
        for t in tracks {
            if t >= self.tracks.len() {
                continue;
            }
            let on_track: Vec<usize> = placed.iter().filter(|x| x.0 == t).map(|x| x.1).collect();
            out.extend(self.settle_midi_overlaps(t, &on_track));
        }
        let now = out.follow_all(placed);
        (out, now)
    }

    /// How far the loop of MIDI region `ri` of track `ti` may run after the region's end, in
    /// quarter notes: up to the next MIDI region of the track. Infinite with none after it,
    /// and for an audio region.
    pub fn midi_loop_room(&self, ti: usize, ri: usize) -> f64 {
        let Some(r) = self.tracks.get(ti).and_then(|t| t.regions.get(ri)) else {
            return f64::INFINITY;
        };
        if r.is_audio() {
            return f64::INFINITY;
        }
        let end = self.region_end_beats(r);
        self.tracks[ti]
            .regions
            .iter()
            .enumerate()
            .filter(|(j, o)| *j != ri && !o.is_audio())
            .map(|(_, o)| self.region_start_beats(o))
            .filter(|s| *s >= end - EPS)
            .fold(f64::INFINITY, f64::min)
            - end
    }

    fn bar_of(&self, beats: f64) -> f32 {
        self.beats_to_bar(beats.max(0.0)) as f32 + 1.0
    }

    fn settle_track(
        &mut self,
        ti: usize,
        placed: &[usize],
        top: Option<usize>,
        grown: &[usize],
    ) -> Settled {
        if self.midi_track_settled(ti) {
            return Settled::default();
        }
        let regions = std::mem::take(&mut self.tracks[ti].regions);
        let count = regions.len();
        let mut next_uid = count;
        let mut items: Vec<Item> = regions
            .into_iter()
            .enumerate()
            .map(|(i, region)| Item {
                uid: i,
                from: vec![i],
                s: self.region_start_beats(&region),
                e: self.region_end_beats(&region),
                placed: placed.iter().rposition(|&x| x == i),
                midi: !region.is_audio(),
                region,
            })
            .collect();
        let mut pending: Vec<Pending> = Vec::new();

        // The placed regions, the one placed last first. Each gives way only to the ones
        // settled before it and to the take folders, Pattern and Drummer regions that were
        // there.
        let mut order: Vec<(usize, usize)> = items
            .iter()
            .filter(|it| it.midi)
            .filter_map(|it| Some((it.placed?, it.uid)))
            .collect();
        order.sort_unstable();
        order.reverse();
        let mut fixed: Vec<usize> = items
            .iter()
            .filter(|it| it.midi && it.placed.is_none() && it.protected())
            .map(|it| it.uid)
            .collect();
        for (_, uid) in order {
            let Some(i) = items.iter().position(|it| it.uid == uid) else {
                continue;
            };
            let (s, e) = (items[i].s, items[i].e);
            let blockers: Vec<(f64, f64, bool)> = items
                .iter()
                .filter(|o| fixed.contains(&o.uid) && o.overlaps(s, e))
                .map(|o| (o.s, o.e, o.protected()))
                .collect();
            if blockers.is_empty() {
                fixed.push(uid);
                continue;
            }
            let hard = items[i].protected() || blockers.iter().any(|b| b.2);
            let first = blockers.iter().map(|b| b.0).fold(f64::INFINITY, f64::min);
            if hard && grown.contains(&uid) && first > s + EPS {
                // Lengthened into what it may not cut: it ends where that begins. Its start
                // stays, and so does everything it had before it was lengthened.
                let it = &mut items[i];
                let notes = it.region.notes.len();
                pending.push(Pending {
                    kind: Kind::Trimmed,
                    name: it.region.name.clone(),
                    was: (s, e),
                    now: vec![uid],
                    notes_removed: 0,
                });
                if it.protected() {
                    it.region.len_bars = (self.bar_of(first) - it.region.start_bar).max(1.0 / 64.0);
                } else if let Some(left) =
                    self.cut_out(it.region.clone(), first, e).into_iter().next()
                {
                    let looped = it.region.params.loop_beats;
                    it.region = left;
                    it.region.params.loop_beats = looped;
                }
                if let Some(c) = pending.last_mut() {
                    c.notes_removed = notes.saturating_sub(it.region.notes.len());
                }
                it.e = self.region_end_beats(&it.region);
                fixed.push(uid);
            } else if hard {
                // It cannot be cut, or what is under it cannot: the next free place.
                let len = e - s;
                let mut at = s;
                while let Some(end) = items
                    .iter()
                    .filter(|o| fixed.contains(&o.uid) && o.overlaps(at, at + len))
                    .map(|o| o.e)
                    .max_by(f64::total_cmp)
                {
                    at = end;
                }
                let it = &mut items[i];
                pending.push(Pending {
                    kind: Kind::Moved,
                    name: it.region.name.clone(),
                    was: (s, e),
                    now: vec![uid],
                    notes_removed: 0,
                });
                it.region.start_bar = self.bar_of(at);
                it.s = self.region_start_beats(&it.region);
                it.e = self.region_end_beats(&it.region);
                fixed.push(uid);
            } else {
                let spans: Vec<(f64, f64)> = blockers.iter().map(|b| (b.0, b.1)).collect();
                let pieces = self.carve(&mut items, i, &spans, &mut next_uid, &mut pending);
                fixed.extend(pieces);
            }
        }

        // The regions that were there give way to the placed ones.
        let winners: Vec<(f64, f64)> = items
            .iter()
            .filter(|it| it.midi && it.placed.is_some())
            .map(|it| (it.s, it.e))
            .collect();
        if !winners.is_empty() {
            let under: Vec<usize> = items
                .iter()
                .filter(|it| it.midi && it.placed.is_none() && !it.protected())
                .map(|it| it.uid)
                .collect();
            for uid in under {
                let Some(i) = items.iter().position(|it| it.uid == uid) else {
                    continue;
                };
                let spans: Vec<(f64, f64)> = winners
                    .iter()
                    .copied()
                    .filter(|&(s, e)| items[i].overlaps(s, e))
                    .collect();
                if !spans.is_empty() {
                    self.carve(&mut items, i, &spans, &mut next_uid, &mut pending);
                }
            }
        }

        // What still overlaps was there before, or was recorded: merged, losing nothing.
        self.merge_clusters(&mut items, top, &mut pending);

        // Loops stop where the next MIDI region begins.
        let starts: Vec<(usize, f64)> = items
            .iter()
            .filter(|it| it.midi)
            .map(|it| (it.uid, it.s))
            .collect();
        for it in items.iter_mut().filter(|it| it.midi) {
            let looped = f64::from(it.region.params.loop_beats.max(0.0));
            if looped <= 0.0 {
                continue;
            }
            let next = starts
                .iter()
                .filter(|&&(uid, s)| uid != it.uid && s >= it.e - EPS)
                .map(|x| x.1)
                .fold(f64::INFINITY, f64::min);
            let room = (next - it.e).max(0.0);
            if looped > room + EPS {
                pending.push(Pending {
                    kind: Kind::LoopCut,
                    name: it.region.name.clone(),
                    was: (it.e, it.e + looped),
                    now: vec![it.uid],
                    notes_removed: 0,
                });
                it.region.params.loop_beats = room as f32;
            }
        }

        // Back onto the track, each region in the place it had.
        let mut map: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (now, it) in items.iter().enumerate() {
            for &was in &it.from {
                if !map[was].contains(&now) {
                    map[was].push(now);
                }
            }
        }
        let place = |uids: &[usize]| -> Vec<usize> {
            let mut out: Vec<usize> = uids
                .iter()
                .filter_map(|u| items.iter().position(|it| it.uid == *u))
                .collect();
            out.sort_unstable();
            out.dedup();
            out
        };
        let changes: Vec<Change> = pending
            .iter()
            .map(|c| Change {
                track: ti,
                kind: c.kind,
                name: c.name.clone(),
                was: c.was,
                now: place(&c.now),
                notes_removed: c.notes_removed,
            })
            .collect();
        self.tracks[ti].regions = items.into_iter().map(|it| it.region).collect();
        if changes.is_empty() {
            return Settled::default();
        }
        self.song_rev += 1;
        Settled {
            changes,
            maps: vec![(ti, map)],
        }
    }

    /// Cuts the spans `spans` out of the plain MIDI region `items[i]`. What is left of it takes
    /// its place in `items`, in order. Returns the uids of the pieces.
    fn carve(
        &self,
        items: &mut Vec<Item>,
        i: usize,
        spans: &[(f64, f64)],
        next_uid: &mut usize,
        pending: &mut Vec<Pending>,
    ) -> Vec<usize> {
        let whole = items.remove(i);
        let (name, was, notes) = (
            whole.region.name.clone(),
            (whole.s, whole.e),
            whole.region.notes.len(),
        );
        let (uid, from, placed) = (whole.uid, whole.from.clone(), whole.placed);
        let mut pieces: Vec<Region> = vec![whole.region];
        for &(cs, ce) in spans {
            pieces = pieces
                .into_iter()
                .flat_map(|r| self.cut_out(r, cs, ce))
                .collect();
        }
        let kept: usize = pieces.iter().map(|r| r.notes.len()).sum();
        let mut uids = Vec::new();
        for (k, region) in pieces.into_iter().enumerate() {
            let id = if k == 0 {
                uid
            } else {
                *next_uid += 1;
                *next_uid - 1
            };
            uids.push(id);
            items.insert(
                i + k,
                Item {
                    uid: id,
                    from: from.clone(),
                    s: self.region_start_beats(&region),
                    e: self.region_end_beats(&region),
                    placed,
                    midi: true,
                    region,
                },
            );
        }
        pending.push(Pending {
            kind: match uids.len() {
                0 => Kind::Removed,
                1 => Kind::Trimmed,
                _ => Kind::Split,
            },
            name,
            was,
            now: uids.clone(),
            notes_removed: notes.saturating_sub(kept),
        });
        uids
    }

    /// The plain MIDI region `r` without the stretch `cs..ce` (quarter notes): what is left of
    /// it before and after. A note that starts in the stretch goes; one that sounds into it
    /// ends where it begins. The loop stays with the piece that ends where the region did.
    fn cut_out(&self, r: Region, cs: f64, ce: f64) -> Vec<Region> {
        let (s, e) = (self.region_start_beats(&r), self.region_end_beats(&r));
        if cs >= e - EPS || ce <= s + EPS {
            return vec![r];
        }
        let mut out = Vec::new();
        if cs > s + EPS {
            let rel = (cs - s) as f32;
            let mut left = r.clone();
            left.len_bars = (self.bar_of(cs) - r.start_bar).max(1.0 / 64.0);
            left.notes = r
                .notes
                .iter()
                .filter(|n| n.start < rel - 1e-4)
                .map(|n| Note {
                    len: n.len.min(rel - n.start),
                    ..*n
                })
                .collect();
            left.controls = r
                .controls
                .iter()
                .filter(|c| c.start < rel - 1e-4)
                .copied()
                .collect();
            left.params.loop_beats = 0.0;
            out.push(left);
        }
        if ce < e - EPS {
            let rel = (ce - s) as f32;
            let mut right = r.clone();
            right.start_bar = self.bar_of(ce);
            right.len_bars = (r.start_bar + r.len_bars - right.start_bar).max(1.0 / 64.0);
            right.notes = r
                .notes
                .iter()
                .filter(|n| n.start >= rel - 1e-4)
                .map(|n| Note {
                    start: (n.start - rel).max(0.0),
                    ..*n
                })
                .collect();
            right.controls = r
                .controls
                .iter()
                .filter(|c| c.start >= rel - 1e-4)
                .map(|c| Control {
                    start: (c.start - rel).max(0.0),
                    ..*c
                })
                .collect();
            out.push(right);
        }
        out
    }

    /// Merges every group of MIDI regions in `items` that still overlap into one region.
    fn merge_clusters(
        &self,
        items: &mut Vec<Item>,
        top: Option<usize>,
        pending: &mut Vec<Pending>,
    ) {
        let mut by_start: Vec<(f64, f64, usize)> = items
            .iter()
            .filter(|it| it.midi)
            .map(|it| (it.s, it.e, it.uid))
            .collect();
        by_start.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut clusters: Vec<Vec<usize>> = Vec::new();
        let mut reach = f64::NEG_INFINITY;
        for (s, e, uid) in by_start {
            match clusters.last_mut() {
                Some(c) if s < reach - EPS => {
                    c.push(uid);
                    reach = reach.max(e);
                }
                _ => {
                    clusters.push(vec![uid]);
                    reach = e;
                }
            }
        }
        for cluster in clusters.into_iter().filter(|c| c.len() > 1) {
            // Out of the list, in start order; the merged region goes where the first of
            // them on the track was.
            let at = cluster
                .iter()
                .filter_map(|u| items.iter().position(|it| it.uid == *u))
                .min()
                .unwrap_or(0);
            let mut group: Vec<Item> = Vec::new();
            for uid in &cluster {
                if let Some(i) = items.iter().position(|it| it.uid == *uid) {
                    group.push(items.remove(i));
                }
            }
            for it in &mut group {
                pending.push(Pending {
                    kind: Kind::Merged,
                    name: it.region.name.clone(),
                    was: (it.s, it.e),
                    now: Vec::new(),
                    notes_removed: 0,
                });
                // A Pattern or Drummer region keeps the notes it has, as an ordinary region.
                it.region.generated = None;
            }
            let first = pending.len() - group.len();
            let merged = self.merge_group(group, top);
            for c in &mut pending[first..] {
                c.now = vec![merged.uid];
            }
            items.insert(at, merged);
        }
    }

    /// One region of `group` (MIDI regions in start order, each overlapping one before it).
    fn merge_group(&self, mut group: Vec<Item>, top: Option<usize>) -> Item {
        let ns = group.iter().map(|it| it.s).fold(f64::INFINITY, f64::min);
        let ne = group
            .iter()
            .map(|it| it.e)
            .fold(f64::NEG_INFINITY, f64::max);
        // The loop of the region that reached furthest goes on after the merged one.
        let loop_beats = group
            .iter()
            .filter(|it| it.e >= ne - EPS)
            .map(|it| it.region.params.loop_beats)
            .fold(0.0, f32::max);
        let from: Vec<usize> = group.iter().flat_map(|it| it.from.clone()).collect();
        let is_top = |it: &Item| top.is_some_and(|t| it.from.contains(&t));
        // A take folder among them takes the others in as takes: the one that was there
        // rather than the one just recorded.
        let folder_at = group
            .iter()
            .position(|it| it.region.folder.is_some() && !is_top(it))
            .or_else(|| group.iter().position(|it| it.region.folder.is_some()));
        let mut base = group.remove(folder_at.unwrap_or(0));
        if folder_at.is_some() {
            // Each in turn one that touches what the folder spans by then.
            while !group.is_empty() {
                let k = group
                    .iter()
                    .position(|o| o.overlaps(base.s, base.e))
                    .unwrap_or(0);
                let other = group.remove(k);
                let on_top = is_top(&other);
                self.fold_in(&mut base, &other, on_top);
            }
        } else {
            // Plain regions: the notes of all, each where it was, with the earliest one's
            // name and settings.
            let mut notes: Vec<Note> = Vec::new();
            let mut controls: Vec<Control> = Vec::new();
            for it in std::iter::once(&base).chain(group.iter()) {
                let shift = (it.s - ns) as f32;
                notes.extend(it.region.notes.iter().map(|n| Note {
                    start: n.start + shift,
                    ..*n
                }));
                controls.extend(it.region.controls.iter().map(|c| Control {
                    start: c.start + shift,
                    ..*c
                }));
            }
            notes.sort_by(|a, b| a.start.total_cmp(&b.start));
            controls.sort_by(|a, b| a.start.total_cmp(&b.start));
            base.region.notes = notes;
            base.region.controls = controls;
            base.region.start_bar = self.bar_of(ns);
            base.region.len_bars = (self.bar_of(ne) - base.region.start_bar).max(1.0 / 64.0);
        }
        base.region.params.loop_beats = loop_beats;
        base.from = from;
        base.s = self.region_start_beats(&base.region);
        base.e = self.region_end_beats(&base.region);
        base
    }

    /// `other` becomes a take (or, a take folder itself, its takes become takes) of the take
    /// folder `base`, which grows to span both. With `on_top` its takes play where it lies;
    /// without, only where the folder did not reach.
    fn fold_in(&self, base: &mut Item, other: &Item, on_top: bool) {
        let Some(mut folder) = base.region.folder.take() else {
            return;
        };
        let (ns, ne) = (base.s.min(other.s), base.e.max(other.e));
        let (sb, so) = ((base.s - ns) as f32, (other.s - ns) as f32);
        let base_end = sb + (base.e - base.s) as f32;
        if sb > 0.0 {
            for take in &mut folder.takes {
                take.notes.iter_mut().for_each(|n| n.start += sb);
                take.controls.iter_mut().for_each(|c| c.start += sb);
            }
            for seg in &mut folder.comp {
                seg.start += sb;
                seg.end += sb;
            }
        }
        folder.len = (ne - ns) as f32;
        let first = folder.takes.len();
        let (takes, comp) = match &other.region.folder {
            Some(f) => (f.takes.clone(), f.comp.clone()),
            None => (
                vec![Take {
                    notes: other.region.notes.clone(),
                    controls: other.region.controls.clone(),
                }],
                vec![CompSegment {
                    start: 0.0,
                    end: (other.e - other.s) as f32,
                    take: 0,
                }],
            ),
        };
        for mut take in takes {
            take.notes.iter_mut().for_each(|n| n.start += so);
            take.controls.iter_mut().for_each(|c| c.start += so);
            folder.takes.push(take);
        }
        for seg in comp {
            let (a, b, take) = (seg.start + so, seg.end + so, first + seg.take);
            if on_top {
                folder.swipe(take, a, b);
            } else {
                if a < sb {
                    folder.swipe(take, a, b.min(sb));
                }
                if b > base_end {
                    folder.swipe(take, a.max(base_end), b);
                }
            }
        }
        base.region.start_bar = self.bar_of(ns);
        base.region.len_bars = (self.bar_of(ne) - base.region.start_bar).max(1.0 / 64.0);
        folder.apply(&mut base.region.notes, &mut base.region.controls);
        base.region.folder = Some(folder);
        base.s = ns;
        base.e = ne;
    }
}

/// Fails the test when a MIDI region lies on another: for the test suites, after an operation
/// (`History::record` and the Tracks area's test rig call it).
#[cfg(test)]
#[track_caller]
pub fn assert_settled(p: &Project) {
    let found = p.midi_overlaps();
    if let Some(&(t, a, b)) = found.first() {
        let show = |r: usize| {
            let reg = &p.tracks[t].regions[r];
            format!(
                "\"{}\" bars {}..{} loop {} beats",
                reg.name,
                reg.start_bar,
                reg.start_bar + reg.len_bars,
                reg.params.loop_beats
            )
        };
        panic!(
            "MIDI regions overlap on track {t}: {} and {}",
            show(a),
            show(b)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Generated, Generator, RegionParams, TakeFolder};
    use crate::pattern::PatternParams;
    use crate::recorder::{self, LiveNote, Outcome, Recorder};
    use crate::undo::History;

    fn note(start: f32, len: f32, pitch: u8) -> Note {
        Note {
            start,
            len,
            pitch,
            vel: 100,
            mute: false,
            lyric: crate::lyrics::Lyric::NONE,
        }
    }

    /// A MIDI region of `len` bars at bar `start` with a quarter note on every beat (4/4),
    /// each at a pitch that says which beat of the region it is (60 up).
    fn region(name: &str, start: f32, len: f32) -> Region {
        let beats = (len * 4.0) as usize;
        Region {
            name: name.into(),
            start_bar: start,
            len_bars: len,
            notes: (0..beats)
                .map(|b| note(b as f32, 1.0, 60 + b as u8))
                .collect(),
            controls: Vec::new(),
            folder: None,
            audio: None,
            missing: None,
            params: RegionParams::default(),
            generated: None,
        }
    }

    /// One instrument track with `regions`.
    fn project(regions: Vec<Region>) -> Project {
        let mut p = Project::empty();
        p.tracks.truncate(1);
        p.tracks[0].regions = regions;
        p.selected_track = 0;
        p
    }

    /// The regions of track 0 as (name, start bar, end bar), earliest first.
    fn places(p: &Project) -> Vec<(String, f32, f32)> {
        let mut out: Vec<(String, f32, f32)> = p.tracks[0]
            .regions
            .iter()
            .map(|r| (r.name.clone(), r.start_bar, r.start_bar + r.len_bars))
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out
    }

    fn at(v: &[(&str, f32, f32)]) -> Vec<(String, f32, f32)> {
        v.iter().map(|&(n, s, e)| (n.to_string(), s, e)).collect()
    }

    /// Where every note of track 0 sounds in the song: (start in quarter notes, pitch),
    /// sorted.
    fn sounding(p: &Project) -> Vec<(f32, u8)> {
        let mut out: Vec<(f32, u8)> = p.tracks[0]
            .regions
            .iter()
            .flat_map(|r| {
                let s = p.region_start_beats(r) as f32;
                r.notes.iter().map(move |n| (s + n.start, n.pitch))
            })
            .collect();
        out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        out
    }

    /// No note of track 0 starts outside its region or sounds past its end.
    fn notes_inside(p: &Project) {
        for r in &p.tracks[0].regions {
            let len = p.region_len_beats(r) as f32;
            for n in &r.notes {
                assert!(
                    n.start >= 0.0 && n.start < len && n.start + n.len <= len + 1e-4,
                    "a note at {} for {} in \"{}\" of {len} beats",
                    n.start,
                    n.len,
                    r.name
                );
            }
        }
    }

    #[test]
    fn a_placed_region_shortens_the_one_it_lands_on_the_end_of() {
        // A bars 1-5, B placed at bars 4-6: A ends at bar 4.
        let mut p = project(vec![region("A", 1.0, 4.0), region("B", 4.0, 2.0)]);
        // A note of A that sounds across the cut: beat 11 for 3 beats.
        p.tracks[0].regions[0].notes[11].len = 3.0;
        let done = p.settle_midi_overlaps(0, &[1]);
        assert_eq!(places(&p), at(&[("A", 1.0, 4.0), ("B", 4.0, 6.0)]));
        assert_eq!(done.changes.len(), 1);
        assert_eq!(done.changes[0].kind, Kind::Trimmed);
        assert_eq!(done.changes[0].was, (0.0, 16.0));
        assert_eq!(done.changes[0].notes_removed, 4);
        let a = &p.tracks[0].regions[0];
        assert_eq!(a.notes.len(), 12);
        assert_eq!((a.notes[11].start, a.notes[11].len), (11.0, 1.0));
        assert_eq!(
            p.tracks[0].regions[1].notes.len(),
            8,
            "the placed one is whole"
        );
        notes_inside(&p);
        assert_settled(&p);
    }

    #[test]
    fn a_placed_region_shortens_the_one_it_lands_on_the_start_of() {
        // B bars 3-7 was there; A placed at bars 1-4: B starts at bar 4.
        let mut p = project(vec![region("B", 3.0, 4.0), region("A", 1.0, 3.0)]);
        let before = sounding(&p);
        let done = p.settle_midi_overlaps(0, &[1]);
        assert_eq!(places(&p), at(&[("A", 1.0, 4.0), ("B", 4.0, 7.0)]));
        assert_eq!(done.changes[0].kind, Kind::Trimmed);
        assert_eq!(done.changes[0].notes_removed, 4);
        // What is left of B plays where it did.
        let b = &p.tracks[0].regions[0];
        assert_eq!(b.notes.len(), 12);
        assert_eq!((b.notes[0].start, b.notes[0].pitch), (0.0, 64));
        for at in sounding(&p) {
            assert!(before.contains(&at), "{at:?} was not played before");
        }
        notes_inside(&p);
        assert_settled(&p);
    }

    #[test]
    fn a_region_placed_inside_another_cuts_it_in_two() {
        // A bars 1-9 with a loop; B placed at bars 3-5.
        let mut p = project(vec![region("A", 1.0, 8.0), region("B", 3.0, 2.0)]);
        p.tracks[0].regions[0].params.loop_beats = 32.0;
        p.tracks[0].regions[0].notes[7].len = 12.0;
        let done = p.settle_midi_overlaps(0, &[1]);
        assert_eq!(
            places(&p),
            at(&[("A", 1.0, 3.0), ("B", 3.0, 5.0), ("A", 5.0, 9.0)])
        );
        assert_eq!(done.changes[0].kind, Kind::Split);
        assert_eq!(done.changes[0].now, vec![0, 1]);
        assert_eq!(done.changes[0].notes_removed, 8);
        // The pieces sit where the region was in the list; the placed one comes after them.
        assert_eq!(done.follow(0, 0), Some(0));
        assert_eq!(done.follow(0, 1), Some(2));
        let regions = &p.tracks[0].regions;
        assert_eq!(regions[0].notes.len(), 8);
        assert_eq!(regions[0].notes[7].len, 1.0, "ends at the cut");
        assert_eq!(regions[0].params.loop_beats, 0.0);
        assert_eq!(regions[1].notes.len(), 16);
        assert_eq!(
            (regions[1].notes[0].start, regions[1].notes[0].pitch),
            (0.0, 76)
        );
        assert_eq!(
            regions[1].params.loop_beats, 32.0,
            "the loop goes on after the end"
        );
        notes_inside(&p);
        assert_settled(&p);
    }

    #[test]
    fn a_region_covered_by_a_placed_one_is_removed() {
        let mut p = project(vec![
            region("A", 2.0, 1.0),
            region("C", 6.0, 1.0),
            region("B", 1.0, 4.0),
        ]);
        let done = p.settle_midi_overlaps(0, &[2]);
        assert_eq!(places(&p), at(&[("B", 1.0, 5.0), ("C", 6.0, 7.0)]));
        assert_eq!(done.changes[0].kind, Kind::Removed);
        assert!(done.changes[0].now.is_empty());
        assert_eq!(done.changes[0].notes_removed, 4);
        assert_eq!(done.follow(0, 0), None);
        assert_eq!(done.follow(0, 1), Some(0));
        assert_eq!(done.follow(0, 2), Some(1));
        assert_settled(&p);
    }

    #[test]
    fn regions_that_only_touch_are_left_alone_and_so_are_audio_regions() {
        let mut p = project(vec![region("A", 1.0, 2.0), region("B", 3.0, 2.0)]);
        assert!(p.settle_midi_overlaps(0, &[1]).is_empty());
        assert!(p.merge_midi_overlaps(0, None).is_empty());
        assert_eq!(places(&p), at(&[("A", 1.0, 3.0), ("B", 3.0, 5.0)]));
        // Audio regions overlap as before (a region whose file is missing is audio too).
        let audio = |start: f32| Region {
            missing: Some(crate::model::MissingAudio {
                source: "gone.wav".into(),
                flex: None,
            }),
            notes: Vec::new(),
            ..region("Audio", start, 4.0)
        };
        let mut p = project(vec![audio(1.0), audio(3.0)]);
        p.tracks[0].kind = crate::model::TrackKind::Audio;
        let rev = p.song_rev;
        assert!(p.settle_midi_overlaps(0, &[1]).is_empty());
        assert!(p.merge_all_midi_overlaps().is_empty());
        assert_eq!(places(&p), at(&[("Audio", 1.0, 5.0), ("Audio", 3.0, 7.0)]));
        assert_eq!(p.song_rev, rev);
        assert!(p.midi_overlaps().is_empty());
    }

    #[test]
    fn a_loop_stops_where_the_next_region_begins() {
        // The owner's project: four bars at bar 6 looped for 44 quarter notes, with regions at
        // bars 10, 14 and 22 on the same track.
        let mut p = project(vec![
            region("Riff", 6.0, 4.0),
            region("B", 10.0, 4.0),
            region("C", 14.0, 4.0),
            region("D", 22.0, 4.0),
        ]);
        p.tracks[0].regions[0].params.loop_beats = 44.0;
        p.tracks[0].regions[2].params.loop_beats = 100.0;
        assert_eq!(p.midi_overlaps().len(), 3);
        let before = sounding(&p);
        let done = p.merge_all_midi_overlaps();
        assert_settled(&p);
        let loops: Vec<f32> = p.tracks[0]
            .regions
            .iter()
            .map(|r| r.params.loop_beats)
            .collect();
        // Riff ends where B begins; C's loop runs the four bars up to D; D has none.
        assert_eq!(loops, vec![0.0, 0.0, 16.0, 0.0]);
        assert_eq!(done.changes.len(), 2);
        assert!(done.changes.iter().all(|c| c.kind == Kind::LoopCut));
        assert_eq!(done.changes[0].was, (36.0, 80.0));
        // Not a note is lost, and no region moved.
        assert_eq!(sounding(&p), before);
        assert_eq!(
            places(&p),
            at(&[
                ("Riff", 6.0, 10.0),
                ("B", 10.0, 14.0),
                ("C", 14.0, 18.0),
                ("D", 22.0, 26.0)
            ])
        );
    }

    #[test]
    fn a_region_placed_inside_a_loop_cuts_the_loop_there() {
        let mut p = project(vec![region("A", 1.0, 2.0), region("B", 6.0, 1.0)]);
        p.tracks[0].regions[0].params.loop_beats = 40.0;
        let before = sounding(&p);
        let done = p.settle_midi_overlaps(0, &[1]);
        assert_eq!(p.tracks[0].regions[0].params.loop_beats, 12.0);
        assert_eq!(done.changes[0].kind, Kind::LoopCut);
        assert_eq!(sounding(&p), before, "a loop cut loses no note");
        assert_eq!(p.midi_loop_room(0, 0), 12.0);
        assert_eq!(p.midi_loop_room(0, 1), f64::INFINITY);
        assert_settled(&p);
        // The placed region's own loop gives way too.
        let mut p = project(vec![region("A", 5.0, 2.0), region("B", 1.0, 1.0)]);
        p.tracks[0].regions[1].params.loop_beats = 400.0;
        p.settle_midi_overlaps(0, &[1]);
        assert_eq!(p.tracks[0].regions[1].params.loop_beats, 12.0);
        assert_settled(&p);
    }

    #[test]
    fn a_project_opened_with_overlapping_regions_has_them_merged_with_every_note() {
        // A bars 1-5, B bars 4-8 and C bars 7-9 overlap in a chain; D at bar 12 is apart.
        let mut p = project(vec![
            region("A", 1.0, 4.0),
            region("D", 12.0, 1.0),
            region("C", 7.0, 2.0),
            region("B", 4.0, 4.0),
        ]);
        p.tracks[0].regions[2].params.loop_beats = 400.0;
        let before = sounding(&p);
        let done = p.merge_all_midi_overlaps();
        assert_settled(&p);
        assert_eq!(places(&p), at(&[("A", 1.0, 9.0), ("D", 12.0, 13.0)]));
        assert_eq!(sounding(&p), before, "every note plays where it did");
        assert_eq!(p.tracks[0].regions[0].notes.len(), 16 + 8 + 16);
        // The loop of the one that reached furthest goes on, up to D.
        assert_eq!(p.tracks[0].regions[0].params.loop_beats, 12.0);
        let merged: Vec<&Change> = done
            .changes
            .iter()
            .filter(|c| c.kind == Kind::Merged)
            .collect();
        assert_eq!(merged.len(), 3);
        assert!(merged
            .iter()
            .all(|c| c.now == vec![0] && c.notes_removed == 0));
        assert_eq!(done.follow(0, 3), Some(0));
        assert_eq!(done.follow(0, 1), Some(1));
        notes_inside(&p);
        // Opening it again changes nothing.
        let again = p.clone();
        assert!(p.merge_all_midi_overlaps().is_empty());
        assert_eq!(places(&p), places(&again));
    }

    #[test]
    fn regions_that_overlapped_before_an_edit_are_merged_not_cut() {
        // A and B overlapped already; C is placed far from them: nothing of A or B is lost.
        let mut p = project(vec![
            region("A", 1.0, 4.0),
            region("B", 3.0, 4.0),
            region("C", 20.0, 1.0),
        ]);
        let before = sounding(&p);
        p.settle_midi_overlaps(0, &[2]);
        assert_eq!(places(&p), at(&[("A", 1.0, 7.0), ("C", 20.0, 21.0)]));
        assert_eq!(sounding(&p), before);
    }

    fn pattern(start: f32) -> Region {
        Region {
            name: "Pattern".into(),
            generated: Some(Generated::new(Generator::Pattern(PatternParams::melodic()))),
            ..region("", start, 4.0)
        }
    }

    fn folder(start: f32, len: f32) -> Region {
        let beats = len * 4.0;
        let take = |pitch: u8| Take {
            notes: (0..beats as usize)
                .map(|b| note(b as f32, 1.0, pitch))
                .collect(),
            controls: Vec::new(),
        };
        let f = TakeFolder::new(vec![take(40), take(41)], beats);
        let mut r = region("Takes", start, len);
        f.apply(&mut r.notes, &mut r.controls);
        r.folder = Some(f);
        r
    }

    #[test]
    fn a_region_placed_on_a_take_folder_or_a_pattern_goes_to_the_next_free_place() {
        // A Pattern at bars 1-5, a take folder at bars 5-7, then C at bars 8-9. A plain
        // region of two bars placed at bar 4 cannot cut either: it goes after the folder,
        // where it wins over C.
        let mut p = project(vec![
            pattern(1.0),
            folder(5.0, 2.0),
            region("C", 8.0, 1.0),
            region("New", 4.0, 2.0),
        ]);
        let kept = (
            p.tracks[0].regions[0].clone(),
            p.tracks[0].regions[1].clone(),
        );
        let done = p.settle_midi_overlaps(0, &[3]);
        assert_settled(&p);
        assert_eq!(
            places(&p),
            at(&[
                ("Pattern", 1.0, 5.0),
                ("Takes", 5.0, 7.0),
                ("New", 7.0, 9.0)
            ])
        );
        assert_eq!(done.changes[0].kind, Kind::Moved);
        assert_eq!(done.changes[1].kind, Kind::Removed);
        let regions = &p.tracks[0].regions;
        assert!(regions[0].generated == kept.0.generated && regions[0].notes == kept.0.notes);
        assert!(regions[1].folder == kept.1.folder && regions[1].notes == kept.1.notes);
        assert_eq!(regions[2].notes.len(), 8, "the moved region is whole");
        // A Pattern placed on a plain region wins over it as any region does; placed on
        // another Pattern it goes after it.
        let mut p = project(vec![region("A", 1.0, 4.0), pattern(3.0)]);
        p.settle_midi_overlaps(0, &[1]);
        assert_eq!(places(&p), at(&[("A", 1.0, 3.0), ("Pattern", 3.0, 7.0)]));
        let mut p = project(vec![pattern(1.0), pattern(3.0)]);
        p.settle_midi_overlaps(0, &[1]);
        assert_eq!(
            places(&p),
            at(&[("Pattern", 1.0, 5.0), ("Pattern", 5.0, 9.0)])
        );
        assert!(p.tracks[0].regions.iter().all(|r| r.generated.is_some()));
    }

    #[test]
    fn a_region_lengthened_into_a_take_folder_or_a_pattern_ends_where_it_begins() {
        // A Drummer-like region lengthened over the next one (bars 5-9): it does not jump
        // behind it, it ends at bar 5.
        let mut p = project(vec![pattern(1.0), pattern(5.0)]);
        let mut hist = History::new(&p);
        p.tracks[0].regions[0].len_bars = 6.0;
        hist.settle(&mut p);
        assert_eq!(
            places(&p),
            at(&[("Pattern", 1.0, 5.0), ("Pattern", 5.0, 9.0)])
        );
        assert_eq!(hist.take_settled().changes[0].kind, Kind::Trimmed);
        // A plain region lengthened into a take folder keeps its start and its notes up to
        // the folder; the folder is untouched.
        let mut p = project(vec![region("A", 1.0, 2.0), folder(4.0, 2.0)]);
        let kept = p.tracks[0].regions[1].clone();
        p.tracks[0].regions[0].len_bars = 4.5;
        let done = p.settle_midi_resized(0, 0);
        assert_eq!(places(&p), at(&[("A", 1.0, 4.0), ("Takes", 4.0, 6.0)]));
        assert_eq!(done.changes[0].notes_removed, 0);
        assert_eq!(p.tracks[0].regions[0].notes.len(), 8);
        assert!(p.tracks[0].regions[1].folder == kept.folder);
        // Lengthened over a plain region, a plain region wins as any placed one does.
        let mut p = project(vec![region("A", 1.0, 2.0), region("B", 4.0, 2.0)]);
        p.tracks[0].regions[0].len_bars = 4.0;
        p.settle_midi_resized(0, 0);
        assert_eq!(places(&p), at(&[("A", 1.0, 5.0), ("B", 5.0, 6.0)]));
        assert_settled(&p);
    }

    #[test]
    fn a_take_folder_that_overlaps_takes_the_other_region_in_as_a_take() {
        // A take folder at bars 3-5 (takes at pitches 40 and 41; 41 plays) and a plain region
        // at bars 4-7 that was recorded over it.
        let mut p = project(vec![folder(3.0, 2.0), region("Rec", 4.0, 3.0)]);
        let done = p.merge_midi_overlaps(0, Some(1));
        assert_settled(&p);
        assert_eq!(places(&p), at(&[("Takes", 3.0, 7.0)]));
        assert!(done.changes.iter().all(|c| c.kind == Kind::Merged));
        let r = &p.tracks[0].regions[0];
        let f = r.folder.as_ref().unwrap();
        assert_eq!(f.takes.len(), 3, "the recording is a third take");
        assert_eq!(f.len, 16.0);
        assert_eq!(
            f.takes[0].notes.len(),
            8,
            "the takes that were there are whole"
        );
        assert_eq!(f.takes[2].notes.len(), 12);
        assert_eq!(f.takes[2].notes[0].start, 4.0, "where it was recorded");
        // The comp: the folder's take up to bar 4, the recording from there on.
        assert_eq!(
            f.comp
                .iter()
                .map(|s| (s.start, s.end, s.take))
                .collect::<Vec<_>>(),
            vec![(0.0, 4.0, 1), (4.0, 16.0, 2)]
        );
        assert_eq!(r.notes.len(), 4 + 12);
        assert!(r.notes[..4].iter().all(|n| n.pitch == 41));
        // Opened from a file instead (nothing was just recorded): the folder keeps playing
        // what it played, and the other region plays only where the folder did not reach.
        let mut p = project(vec![folder(3.0, 2.0), region("Old", 4.0, 3.0)]);
        p.merge_all_midi_overlaps();
        let f = p.tracks[0].regions[0].folder.clone().unwrap();
        assert_eq!(
            f.comp
                .iter()
                .map(|s| (s.start, s.end, s.take))
                .collect::<Vec<_>>(),
            vec![(0.0, 8.0, 1), (8.0, 16.0, 2)]
        );
        assert_eq!(f.takes[2].notes.len(), 12, "none of its notes is gone");
        // A folder that starts later than the region it takes in: its takes move along.
        let mut p = project(vec![region("Old", 1.0, 3.0), folder(3.0, 2.0)]);
        p.merge_all_midi_overlaps();
        assert_eq!(places(&p), at(&[("Takes", 1.0, 5.0)]));
        let f = p.tracks[0].regions[0].folder.clone().unwrap();
        assert_eq!(f.takes[1].notes[0].start, 8.0);
        assert_eq!(
            f.comp
                .iter()
                .map(|s| (s.start, s.end, s.take))
                .collect::<Vec<_>>(),
            vec![(0.0, 8.0, 2), (8.0, 16.0, 1)]
        );
    }

    #[test]
    fn a_drummer_region_that_overlaps_is_merged_as_an_ordinary_region_with_its_notes() {
        let mut p = project(vec![pattern(1.0), region("B", 4.0, 2.0)]);
        p.tracks[0].regions[0].generated = Some(Generated::new(Generator::Drummer(
            crate::pattern::DrummerParams::new(crate::pattern::DrumStyle::Rock),
        )));
        p.regenerate(0, 0);
        let made = p.tracks[0].regions[0].notes.len();
        assert!(made > 0);
        let before = sounding(&p);
        p.merge_all_midi_overlaps();
        assert_eq!(places(&p), at(&[("Pattern", 1.0, 6.0)]));
        let r = &p.tracks[0].regions[0];
        assert!(r.generated.is_none());
        assert_eq!(r.notes.len(), made + 8);
        assert_eq!(sounding(&p), before);
    }

    fn on(pitch: u8) -> LiveNote {
        LiveNote::On { pitch, vel: 100 }
    }

    fn off(pitch: u8) -> LiveNote {
        LiveNote::Off { pitch }
    }

    /// Records one note of `pitch` from beat `from` to beat `to` on track 0, as the app does
    /// (`App::midi_input`): the recorder, then the merge with what it was recorded over.
    fn record(p: &mut Project, from: f64, to: f64, pitch: u8) -> (Settled, Option<usize>) {
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        p.position_beats = from;
        assert!(matches!(
            recorder::update(&mut rec, p, &[]),
            Outcome::Started(0, _)
        ));
        p.position_beats = from + 0.5;
        recorder::update(&mut rec, p, &[on(pitch)]);
        p.position_beats = to - 0.5;
        recorder::update(&mut rec, p, &[off(pitch)]);
        p.position_beats = to;
        p.playing = false;
        let Outcome::Finished(Some((t, r))) = recorder::update(&mut rec, p, &[]) else {
            panic!("the recording was not kept");
        };
        let done = p.merge_midi_overlaps(t, Some(r));
        let now = done.follow(t, r);
        (done, now)
    }

    #[test]
    fn a_recording_over_regions_is_merged_into_them_and_one_undo_takes_it_back() {
        // A bars 1-3 and B bars 3-5; C at bars 9-10 with nothing recorded near it.
        let mut p = project(vec![
            region("A", 1.0, 2.0),
            region("B", 3.0, 2.0),
            region("C", 9.0, 1.0),
        ]);
        let start = p.clone();
        let mut hist = History::new(&p);
        let before = sounding(&p);
        // Recorded from bar 2 to bar 4 (beats 4 to 12): over the end of A and the start of B.
        let (done, now) = record(&mut p, 4.0, 12.0, 99);
        assert_settled(&p);
        assert_eq!(places(&p), at(&[("A", 1.0, 5.0), ("C", 9.0, 10.0)]));
        assert_eq!(now, Some(0), "the selection goes to the merged region");
        assert_eq!(done.changes.len(), 3);
        // Every note that was there is there, and the new one with them.
        let after = sounding(&p);
        for n in &before {
            assert!(after.contains(n), "{n:?} was lost");
        }
        assert_eq!(after.len(), before.len() + 1);
        assert!(after.contains(&(4.5, 99)));
        let played = p.tracks[0].regions[0]
            .notes
            .iter()
            .find(|n| n.pitch == 99)
            .unwrap();
        assert_eq!((played.start, played.len), (4.5, 7.0));
        assert!(!p.tracks[0].regions[0].name.starts_with('*'));
        // One step: Undo brings back A and B as they were.
        assert!(hist.record(&p) && !hist.record(&p));
        assert!(hist.undo(&mut p));
        assert!(!hist.can_undo());
        assert_eq!(places(&p), places(&start));
        assert_eq!(sounding(&p), before);
        // On an empty stretch a recording is a region of its own, as before.
        let (done, now) = record(&mut p, 24.0, 28.0, 98);
        assert!(done.is_empty());
        assert_eq!(now, Some(3));
        assert_eq!(p.tracks[0].regions[3].start_bar, 7.0);
    }

    #[test]
    fn a_recording_inside_a_loop_cuts_the_loop_and_keeps_the_looped_region() {
        let mut p = project(vec![region("A", 1.0, 1.0)]);
        p.tracks[0].regions[0].params.loop_beats = 60.0;
        let (done, now) = record(&mut p, 16.0, 20.0, 99);
        assert_settled(&p);
        assert_eq!(now, Some(1));
        assert_eq!(done.changes.len(), 1);
        assert_eq!(done.changes[0].kind, Kind::LoopCut);
        assert_eq!(p.tracks[0].regions[0].params.loop_beats, 12.0);
        assert_eq!(p.tracks[0].regions[0].notes.len(), 4);
    }

    #[test]
    fn capture_recording_onto_a_region_is_merged_into_it() {
        let mut p = project(vec![region("A", 1.0, 2.0)]);
        let before = sounding(&p);
        let mut rec = Recorder::default();
        // Played along with the song, not recording: a note at beat 6 for a beat.
        p.playing = true;
        p.position_beats = 6.0;
        recorder::update(&mut rec, &mut p, &[on(99)]);
        p.position_beats = 7.0;
        recorder::update(&mut rec, &mut p, &[off(99)]);
        let (t, r) = recorder::capture(&mut rec, &mut p).unwrap();
        assert_eq!(p.midi_overlaps(), vec![(0, 0, 1)], "captured onto A");
        let done = p.merge_midi_overlaps(t, Some(r));
        assert_settled(&p);
        assert_eq!(done.follow(t, r), Some(0));
        assert_eq!(places(&p), at(&[("A", 1.0, 3.0)]));
        let after = sounding(&p);
        assert_eq!(after.len(), before.len() + 1);
        assert!(after.contains(&(6.0, 99)));
        assert!(before.iter().all(|n| after.contains(n)));
    }

    #[test]
    fn a_cycle_recording_over_a_region_keeps_its_takes_and_takes_the_region_in() {
        // B at bars 2-4. The cycle is bars 1-3 (beats 0 to 8); two passes are played.
        let mut p = project(vec![region("B", 2.0, 2.0)]);
        p.cycle = true;
        p.cycle_start = 0.0;
        p.cycle_end = 8.0;
        let mut rec = Recorder::default();
        p.recording = true;
        p.playing = true;
        p.position_beats = 0.0;
        recorder::update(&mut rec, &mut p, &[]);
        p.position_beats = 1.0;
        recorder::update(&mut rec, &mut p, &[on(90)]);
        p.position_beats = 2.0;
        recorder::update(&mut rec, &mut p, &[off(90)]);
        p.position_beats = 7.9;
        recorder::update(&mut rec, &mut p, &[]);
        p.position_beats = 0.1;
        recorder::update(&mut rec, &mut p, &[]);
        p.position_beats = 3.0;
        recorder::update(&mut rec, &mut p, &[on(91)]);
        p.position_beats = 4.0;
        recorder::update(&mut rec, &mut p, &[off(91)]);
        p.playing = false;
        let Outcome::Finished(Some((t, r))) = recorder::update(&mut rec, &mut p, &[]) else {
            panic!("the recording was not kept");
        };
        assert_eq!(
            p.tracks[t].regions[r]
                .folder
                .as_ref()
                .map(|f| f.takes.len()),
            Some(2),
            "the take folder of the two passes, as before"
        );
        p.merge_midi_overlaps(t, Some(r));
        assert_settled(&p);
        // One take folder over bars 1-4: the two passes, and B as a take that plays where
        // the cycle did not reach (bar 3).
        assert_eq!(p.tracks[0].regions.len(), 1);
        let reg = &p.tracks[0].regions[0];
        assert_eq!((reg.start_bar, reg.len_bars), (1.0, 3.0));
        let f = reg.folder.as_ref().unwrap();
        assert_eq!(f.takes.len(), 3);
        assert_eq!(f.takes[2].notes.len(), 8, "every note of B is kept");
        assert_eq!(
            f.comp
                .iter()
                .map(|s| (s.start, s.end, s.take))
                .collect::<Vec<_>>(),
            vec![(0.0, 8.0, 1), (8.0, 12.0, 2)]
        );
    }

    #[test]
    fn an_edit_is_settled_when_it_becomes_an_undo_step_and_undo_restores_everything() {
        // The way of making an overlap that calls nothing here: a region moved by hand.
        let mut p = project(vec![region("A", 1.0, 4.0), region("B", 9.0, 2.0)]);
        let start = p.clone();
        let mut hist = History::new(&p);
        p.tracks[0].regions[1].start_bar = 2.0;
        p.song_rev += 1;
        hist.settle(&mut p);
        assert_settled(&p);
        // B was placed by the edit and wins: A is cut in two around it.
        assert_eq!(
            places(&p),
            at(&[("A", 1.0, 2.0), ("B", 2.0, 4.0), ("A", 4.0, 5.0)])
        );
        let done = hist.take_settled();
        assert_eq!(done.changes[0].kind, Kind::Split);
        assert_eq!(done.follow(0, 1), Some(2));
        assert!(hist.take_settled().is_empty());
        assert!(hist.record(&p) && !hist.record(&p), "one undo step");
        assert!(hist.undo(&mut p));
        assert!(!hist.can_undo());
        assert_eq!(places(&p), places(&start));
        assert_eq!(sounding(&p), sounding(&start));
        assert_eq!(
            p.tracks[0].regions[0].notes,
            start.tracks[0].regions[0].notes
        );
        // A region lengthened over the next one wins over it too.
        p.tracks[0].regions[0].len_bars = 9.0;
        hist.settle(&mut p);
        assert_eq!(places(&p), at(&[("A", 1.0, 10.0), ("B", 10.0, 11.0)]));
        // After a recording, nothing wins: what overlaps is merged.
        let mut p = start.clone();
        let mut hist = History::new(&p);
        hist.recording_seen();
        p.tracks[0].regions.push(region("Rec", 4.0, 6.0));
        hist.settle(&mut p);
        assert_eq!(places(&p), at(&[("A", 1.0, 11.0)]));
        assert_eq!(p.tracks[0].regions[0].notes.len(), 16 + 8 + 24);
        // The flag was for that edit only.
        p.tracks[0].regions.push(region("New", 2.0, 1.0));
        hist.settle(&mut p);
        assert_eq!(
            places(&p),
            at(&[("A", 1.0, 2.0), ("New", 2.0, 3.0), ("A", 3.0, 11.0)])
        );
    }

    #[test]
    fn the_projects_the_app_starts_with_have_no_overlaps() {
        assert_settled(&Project::empty());
        assert_settled(&Project::demo());
        for t in crate::start_screen::Template::ALL {
            assert_settled(&t.project());
        }
    }

    #[test]
    fn the_selection_follows_its_regions_through_a_settling() {
        let mut p = project(vec![
            region("A", 2.0, 1.0),
            region("C", 6.0, 1.0),
            region("B", 1.0, 4.0),
        ]);
        let mut v = TracksView::default();
        v.select_many(&[(0, 2), (0, 1), (0, 0)]);
        let done = p.settle_midi_overlaps(0, &[2]);
        done.follow_selection(&mut v);
        // A is gone; B and C are where they are now.
        assert_eq!(v.selected, Some((0, 1)));
        assert_eq!(v.selection(), vec![(0, 0), (0, 1)]);
    }
}
