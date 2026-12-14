//! Bus numbers that follow their Aux strips.
//!
//! A bus has no name of its own: Bus n is what the n-th Aux strip in the track list plays
//! (`Project::aux_bus_of`), and a track's output and its sends hold bus numbers. So when the
//! order or the number of the Aux strips changes (a track dragged or moved, an Aux strip
//! deleted, one added or duplicated between others, a track stack made), the same numbers
//! would reach other strips. Every such change calls [`Project::buses_follow`], which
//! rewrites the numbers so that each track still reaches the Aux strip it reached before.
//!
//! What holds a bus number and is rewritten: `Track::output` and every `SendSlot::bus` (the
//! project file's older `send_bus` is the first send, written from it on save). What does not
//! need it: send automation (kept by send slot; a send taken away takes its lane with it
//! here), the engine's routes (`engine_sync::route_of` makes them from the project each
//! time), an Aux strip's own input (it is its place, not stored), and the control interface's
//! ids (they name tracks, and its bus numbers are read from the project).
use crate::model::{Project, TrackKind};

/// The Aux strips that have a bus, as they stood before a change to the track list: the track
/// number of Bus 1's strip, Bus 2's, and so on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BusStrips(Vec<usize>);

impl Project {
    /// The Aux strips that have a bus now; taken before the track list changes.
    pub(crate) fn bus_strips(&self) -> BusStrips {
        BusStrips(
            (0..self.tracks.len())
                .filter(|&i| self.aux_bus_of(i) > 0)
                .collect(),
        )
    }

    /// After the track list changed: every output and send that reached an Aux strip in
    /// `before` reaches the same strip under the number it has now. `now(i)` is where the
    /// track that was number `i` is (`None`: it is gone). What reached a strip that is gone,
    /// or one that has no bus any more (the engine has eight), plays to Stereo Out, and a send
    /// to it is taken away with its automation. A number no Aux strip had stays as it is.
    /// Returns whether anything was rewritten.
    pub(crate) fn buses_follow(
        &mut self,
        before: &BusStrips,
        now: impl Fn(usize) -> Option<usize>,
    ) -> bool {
        // The bus each old bus is now; index 0 is unused.
        let map: Vec<Option<u8>> = std::iter::once(Some(0))
            .chain(before.0.iter().map(|&old| {
                now(old)
                    .filter(|&i| self.tracks.get(i).is_some_and(|t| t.kind == TrackKind::Aux))
                    .map(|i| self.aux_bus_of(i))
                    .filter(|&b| b > 0)
            }))
            .collect();
        if map.iter().enumerate().all(|(b, to)| *to == Some(b as u8)) {
            return false;
        }
        let mut changed = false;
        for t in &mut self.tracks {
            if let Some(to) = map.get(usize::from(t.output)).filter(|_| t.output > 0) {
                let to = to.unwrap_or(0);
                changed |= to != t.output;
                t.output = to;
            }
            for k in (0..t.sends.len()).rev() {
                let Some(bus) = t.sends[k].bus else {
                    continue;
                };
                match map.get(usize::from(bus)).filter(|_| bus > 0) {
                    Some(Some(to)) => {
                        changed |= *to != bus;
                        t.sends[k].bus = Some(*to);
                    }
                    Some(None) => {
                        t.sends.remove(k);
                        t.auto.send_removed(k);
                        changed = true;
                    }
                    None => {}
                }
            }
        }
        if changed {
            self.song_rev += 1;
        }
        changed
    }

    /// [`Project::buses_follow`] after a track was put in at `at`.
    pub(crate) fn buses_follow_insert(&mut self, before: &BusStrips, at: usize) -> bool {
        self.buses_follow(before, |i| Some(if i >= at { i + 1 } else { i }))
    }

    /// [`Project::buses_follow`] after track `gone` was taken out.
    pub(crate) fn buses_follow_remove(&mut self, before: &BusStrips, gone: usize) -> bool {
        self.buses_follow(before, |i| match i.cmp(&gone) {
            std::cmp::Ordering::Less => Some(i),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(i - 1),
        })
    }

    /// [`Project::buses_follow`] after track `from` was moved to place `to`.
    pub(crate) fn buses_follow_move(&mut self, before: &BusStrips, from: usize, to: usize) -> bool {
        self.buses_follow(before, |i| {
            Some(if i == from {
                to
            } else {
                let without = if i > from { i - 1 } else { i };
                if without >= to {
                    without + 1
                } else {
                    without
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrange_select::tests::region;
    use crate::model::{SendSlot, Track};
    use crate::UiState;

    /// What a track reaches: (its name, the Aux strip its output plays into, the Aux strips
    /// of its sends in slot order). "" is Stereo Out or a bus without a strip.
    type Reach = (String, String, Vec<String>);

    /// The tracks of `project()` that play into the Aux strips.
    const ROUTED: [&str; 3] = ["Vox", "Gtr", "Kick"];

    /// Read from the project.
    fn reach(p: &Project) -> Vec<Reach> {
        let strip = |bus: u8| {
            p.aux_for_bus(bus)
                .map(|i| p.tracks[i].name.clone())
                .unwrap_or_default()
        };
        p.tracks
            .iter()
            .filter(|t| ROUTED.contains(&t.name.as_str()))
            .map(|t| {
                (
                    t.name.clone(),
                    strip(t.output),
                    t.sends.iter().filter_map(|s| s.bus).map(strip).collect(),
                )
            })
            .collect()
    }

    /// The same, read from the routes the engine is given.
    fn engine_reach(p: &Project) -> Vec<Reach> {
        let routes: Vec<_> = (0..p.tracks.len())
            .map(|i| crate::engine_sync::route_of(p, i))
            .collect();
        let strip = |bus: u8| {
            routes
                .iter()
                .position(|r| bus > 0 && r.bus_in == bus)
                .map(|i| p.tracks[i].name.clone())
                .unwrap_or_default()
        };
        (0..p.tracks.len())
            .filter(|&i| ROUTED.contains(&p.tracks[i].name.as_str()))
            .map(|i| {
                (
                    p.tracks[i].name.clone(),
                    strip(routes[i].output),
                    routes[i]
                        .sends
                        .iter()
                        .filter(|s| s.bus > 0)
                        .map(|s| strip(s.bus))
                        .collect(),
                )
            })
            .collect()
    }

    fn names(p: &Project) -> Vec<String> {
        p.tracks.iter().map(|t| t.name.clone()).collect()
    }

    fn at(p: &Project, name: &str) -> usize {
        p.tracks
            .iter()
            .position(|t| t.name == name)
            .unwrap_or_else(|| panic!("no track {name}"))
    }

    fn send(bus: u8) -> SendSlot {
        SendSlot {
            bus: Some(bus),
            level: 0.5,
            pre: false,
        }
    }

    /// Vox, Gtr and Kick (each with a region), then the Aux strips instruments (Bus 1), vocals
    /// (Bus 2) and Drums (Bus 3). Each track plays into one strip and sends to the others.
    fn project() -> Project {
        let mut p = Project::empty();
        p.tracks.clear();
        for (name, output, sends) in [
            ("Vox", 2, vec![3]),
            ("Gtr", 1, vec![2, 3]),
            ("Kick", 3, vec![1]),
        ] {
            let mut t = Track::new(name, TrackKind::Audio);
            t.regions = vec![region("R", 1.0, 1.0)];
            t.output = output;
            t.sends = sends.into_iter().map(send).collect();
            p.tracks.push(t);
        }
        for name in ["instruments", "vocals", "Drums"] {
            p.tracks.push(Track::new(name, TrackKind::Aux));
        }
        p.selected_track = 0;
        p
    }

    fn row(name: &str, out: &str, sends: &[&str]) -> Reach {
        (
            name.to_string(),
            out.to_string(),
            sends.iter().map(|s| s.to_string()).collect(),
        )
    }

    /// What `project()` reaches.
    fn wired() -> Vec<Reach> {
        vec![
            row("Vox", "vocals", &["Drums"]),
            row("Gtr", "instruments", &["vocals", "Drums"]),
            row("Kick", "Drums", &["instruments"]),
        ]
    }

    /// Every track reaches `want`, in the project and in the engine's routes.
    #[track_caller]
    fn assert_reach(p: &Project, want: &[Reach]) {
        let sorted = |mut v: Vec<Reach>| {
            v.sort();
            v
        };
        assert_eq!(sorted(reach(p)), sorted(want.to_vec()), "the project");
        assert_eq!(sorted(engine_reach(p)), sorted(want.to_vec()), "the engine");
    }

    #[test]
    fn the_test_project_is_wired_as_said() {
        assert_reach(&project(), &wired());
    }

    #[test]
    fn aux_strips_put_in_another_order_keep_their_tracks() {
        // The owner's case: instruments, vocals, Drums dragged into Drums, instruments, vocals.
        let mut p = project();
        let rev = p.song_rev;
        let (from, to) = (at(&p, "Drums"), at(&p, "instruments"));
        assert_eq!(p.move_track(from, to), Ok(true));
        assert_eq!(&names(&p)[3..], ["Drums", "instruments", "vocals"]);
        assert_reach(&p, &wired());
        assert_eq!(p.tracks[at(&p, "Kick")].output, 1, "Drums is Bus 1 now");
        assert!(p.song_rev > rev);
        // And on: the first strip to the end, the last to the top of the list.
        assert_eq!(p.move_track(3, 5), Ok(true));
        assert_reach(&p, &wired());
        assert_eq!(p.move_track(5, 0), Ok(true));
        assert_reach(&p, &wired());
        // A track that is no Aux strip moved between them changes no number.
        let before: Vec<u8> = p.tracks.iter().map(|t| t.output).collect();
        let vox = at(&p, "Vox");
        assert_eq!(p.move_track(vox, 4), Ok(true));
        assert_reach(&p, &wired());
        let mut after: Vec<u8> = p.tracks.iter().map(|t| t.output).collect();
        after.sort_unstable();
        let mut before = before;
        before.sort_unstable();
        assert_eq!(after, before);
    }

    #[test]
    fn a_dragged_header_keeps_the_buses_and_undo_puts_everything_back() {
        let mut p = project();
        let s = &mut UiState::new();
        let mut hist = crate::undo::History::new(&p);
        let start = p.clone();
        assert!(crate::track_reorder::drop_track(&mut p, s, 5, 3));
        assert_reach(&p, &wired());
        assert!(hist.record(&p));
        assert!(hist.undo(&mut p));
        assert_eq!(names(&p), names(&start));
        assert_reach(&p, &wired());
        assert!(hist.redo(&mut p));
        assert_eq!(&names(&p)[3..], ["Drums", "instruments", "vocals"]);
        assert_reach(&p, &wired());
    }

    #[test]
    fn a_deleted_aux_strip_frees_its_tracks_and_the_others_keep_theirs() {
        let mut p = project();
        // Gtr's second send (to Drums) has automation; its first (to vocals) will go.
        let gtr = at(&p, "Gtr");
        p.tracks[gtr].auto.shown = crate::model::AutoTarget::Send { slot: 1 };
        let vocals = at(&p, "vocals");
        assert!(p.delete_track(vocals));
        assert_reach(
            &p,
            &[
                row("Vox", "", &["Drums"]),
                row("Gtr", "instruments", &["Drums"]),
                row("Kick", "Drums", &["instruments"]),
            ],
        );
        let (vox, gtr) = (at(&p, "Vox"), at(&p, "Gtr"));
        assert_eq!(p.tracks[vox].output, 0, "Stereo Out");
        assert_eq!(p.tracks[gtr].sends.len(), 1);
        assert_eq!(
            p.tracks[gtr].auto.shown,
            crate::model::AutoTarget::Send { slot: 0 },
            "the lane follows its send"
        );
        // A track that is no Aux strip deleted: nothing else changes.
        let mut p = project();
        assert!(p.delete_track(0));
        assert_reach(&p, &wired()[1..]);
    }

    #[test]
    fn several_tracks_deleted_at_once_and_delete_unused_tracks_keep_the_buses() {
        let mut p = project();
        let s = &mut UiState::new();
        // Vox and the Aux strip instruments are selected and deleted.
        crate::track_selection::select(&mut p, &mut s.tracks, 0, &[0, 3]);
        assert_eq!(crate::track_selection::delete_tracks(&mut p, s), 2);
        assert_reach(
            &p,
            &[
                row("Gtr", "", &["vocals", "Drums"]),
                row("Kick", "Drums", &[]),
            ],
        );
        // Delete Unused Tracks takes an empty track between the Aux strips and leaves them.
        let mut p = project();
        p.tracks.insert(4, Track::new("Empty", TrackKind::Audio));
        assert_reach(&p, &wired());
        assert_eq!(crate::track_commands::delete_unused(&mut p, s), 1);
        assert_eq!(names(&p), names(&project()));
        assert_reach(&p, &wired());
    }

    #[test]
    fn an_aux_strip_added_or_duplicated_between_others_leaves_them_their_tracks() {
        // New Aux track below "instruments": it is Bus 2 now, vocals 3, Drums 4.
        let mut p = project();
        p.selected_track = at(&p, "instruments");
        let new = crate::track_commands::add_tracks_below(&mut p, TrackKind::Aux, 2);
        assert_eq!((new, p.aux_bus_of(new), p.aux_bus_of(new + 1)), (4, 2, 3));
        assert_eq!(p.aux_bus_of(at(&p, "Drums")), 5);
        assert_reach(&p, &wired());
        // New Track with Duplicate Settings on an Aux strip.
        let mut p = project();
        let i = at(&p, "instruments");
        let copy = crate::track_commands::duplicate_settings_of(&mut p, i).expect("a copy");
        assert_eq!(p.aux_bus_of(copy), 2);
        // The copy has the original's name: tell them apart for the check.
        p.tracks[copy].name = "copy".into();
        assert_reach(&p, &wired());
        // An Aux strip added at the end (a send to a bus without a strip, an import): as before.
        let mut p = project();
        assert_eq!(p.ensure_aux_for_bus(5), Some(7));
        assert_reach(&p, &wired());
    }

    #[test]
    fn track_stacks_made_and_released_keep_the_buses() {
        let mut p = project();
        let folder = p.create_track_stack(at(&p, "Gtr"));
        assert_reach(&p, &wired());
        assert!(p.release_track_stack(folder));
        assert_reach(&p, &wired());
        // A stack around an Aux strip and a track below another Aux strip would change the
        // order of the Aux strips: Create Track Stack does not offer it.
        let s = &mut UiState::new();
        let (a, b) = (at(&p, "instruments"), at(&p, "Drums"));
        crate::track_selection::select(&mut p, &mut s.tracks, b, &[b, 0]);
        assert!(!crate::track_selection::can_create_stack(&p, &s.tracks));
        // One that keeps their order is made, and nothing changes for the tracks.
        crate::track_selection::select(&mut p, &mut s.tracks, a, &[a, a + 1]);
        assert!(crate::track_selection::create_stack(&mut p, s).is_some());
        assert_reach(&p, &wired());
    }

    #[test]
    fn a_bus_without_a_strip_and_a_ninth_aux_strip_are_left_alone() {
        let mut p = project();
        // Vox also sends to Bus 6, which no strip plays.
        p.tracks[0].sends.push(send(6));
        assert_eq!(p.move_track(5, 3), Ok(true));
        assert_eq!(p.tracks[at(&p, "Vox")].sends[1].bus, Some(6));
        // Nine Aux strips: the ninth has no bus. Deleting the first gives it Bus 8, and what
        // played into Bus 8's strip follows that strip to Bus 7.
        let mut p = project();
        for _ in 0..6 {
            p.add_track(TrackKind::Aux);
        }
        let eighth = p.aux_for_bus(8).expect("eight buses");
        let name = p.tracks[eighth].name.clone();
        p.tracks[0].output = 8;
        assert_eq!(p.aux_bus_of(p.tracks.len() - 1), 0);
        let first = at(&p, "instruments");
        assert!(p.delete_track(first));
        assert_eq!(p.tracks[0].output, 7);
        assert_eq!(
            p.aux_for_bus(7).map(|i| p.tracks[i].name.clone()),
            Some(name)
        );
        assert_eq!(p.tracks[at(&p, "Gtr")].output, 0, "its strip is gone");
    }
}
