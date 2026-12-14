//! The order of the tracks: putting a track at another place in the list.
//!
//! Two things do it, with the same code ([`Project::move_track`]): a drag of a track header up
//! or down in the Tracks area (Logic Pro: drag a track header to reorder the tracks), and the
//! control interface's `track.move`.
//!
//! The drag: a press on a header that moves past egui's click distance picks the track up
//! ([`TrackDrag`]); a line between the headers shows where it would land ([`drop_target`]);
//! letting go puts it there ([`drop_track`]), which the app records as one undo step, as it does
//! after every gesture (`undo.rs`). Escape, or letting go where the track already is, leaves
//! the list as it was.
use crate::model::{Project, TrackKind};
use crate::UiState;

/// Why a track cannot be moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Folder and VCA tracks stay where they are: other tracks point at their place.
    FolderOrVca,
    /// The project has track stacks (folders), whose tracks are told by their place.
    Stacks,
}

impl Project {
    /// Whether track `from` can be put at another place in the list, and if not, why.
    pub(crate) fn can_move_track(&self, from: usize) -> Result<(), Refusal> {
        if self
            .tracks
            .get(from)
            .is_none_or(|t| matches!(t.kind, TrackKind::Folder | TrackKind::Vca))
        {
            return Err(Refusal::FolderOrVca);
        }
        if self.tracks.iter().any(|t| t.kind == TrackKind::Folder) {
            return Err(Refusal::Stacks);
        }
        Ok(())
    }

    /// Puts track `from` at place `to` in the list (both from 0; `to` is its place afterwards)
    /// and selects it. The tracks are renumbered with the model's own helpers, so VCA
    /// assignments keep pointing at the same tracks, and outputs and sends at the same Aux
    /// strips. Returns whether the list changed (`from`
    /// and `to` the same: nothing is done).
    pub(crate) fn move_track(&mut self, from: usize, to: usize) -> Result<bool, Refusal> {
        self.can_move_track(from)?;
        let to = to.min(self.tracks.len() - 1);
        if from == to {
            return Ok(false);
        }
        let own_vca = self.tracks[from].vca;
        let vca_name = own_vca
            .and_then(|v| self.tracks.get(v))
            .map(|t| t.name.clone());
        let buses = self.bus_strips();
        let mut track = self.tracks.remove(from);
        self.vca_removed(from);
        track.vca = None;
        track.indent = 0;
        self.tracks.insert(to, track);
        self.vca_inserted(to);
        if let Some(name) = vca_name {
            let v = self
                .tracks
                .iter()
                .position(|t| t.kind == TrackKind::Vca && t.name == name);
            self.assign_vca(to, v);
        }
        // An Aux strip that changed places with another keeps its tracks (`bus_order.rs`).
        self.buses_follow_move(&buses, from, to);
        self.normalize_nesting();
        self.selected_track = to;
        self.song_rev += 1;
        Ok(true)
    }
}

/// A track header being dragged to another place in the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrackDrag {
    /// The track picked up.
    pub from: usize,
    /// Where it would land if let go now; `None` where it already is.
    pub target: Option<Target>,
    /// Escape was pressed: the track stays where it was, whatever the pointer does until the
    /// button is let go.
    pub put_back: bool,
}

/// Where a dragged track would land.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Target {
    /// Its place in the list afterwards, from 0 (as [`Project::move_track`] takes it).
    pub to: usize,
    /// Where the line between the rows is drawn: points down from the top of the first row.
    pub line_y: f32,
}

/// Where track `from` would land with the pointer at `y` (points down from the top of the
/// first row): between the two rows whose middles `y` lies between. `rows` is every track's
/// `(top, height)`; a row without height (a hidden track) is not a place to drop on. `None`
/// when that is where the track already is.
pub(crate) fn drop_target(rows: &[(f32, f32)], from: usize, y: f32) -> Option<Target> {
    let shown: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].1 > 0.0).collect();
    let from_place = shown.iter().position(|&i| i == from)?;
    // The gap: before the first row shown whose middle is below the pointer.
    let gap = shown
        .iter()
        .filter(|&&i| rows[i].0 + rows[i].1 / 2.0 < y)
        .count();
    if gap == from_place || gap == from_place + 1 {
        return None;
    }
    let (before, line_y) = match shown.get(gap) {
        Some(&i) => (i, rows[i].0),
        None => {
            let last = *shown.last()?;
            (last + 1, rows[last].0 + rows[last].1)
        }
    };
    Some(Target {
        to: if before > from { before - 1 } else { before },
        line_y,
    })
}

/// A dragged track header let go: puts track `from` at place `to`. The moved track is the one
/// selected track afterwards, and what the view remembered by track number (selected regions
/// and notes, a range on a lane) is forgotten. Returns whether the list changed.
pub(crate) fn drop_track(p: &mut Project, s: &mut UiState, from: usize, to: usize) -> bool {
    if p.move_track(from, to) != Ok(true) {
        return false;
    }
    let now = p.selected_track;
    crate::track_selection::select(p, &mut s.tracks, now, &[now]);
    crate::tracks_area::forget_track_indexes(s);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(p: &Project) -> Vec<String> {
        p.tracks.iter().map(|t| t.name.clone()).collect()
    }

    /// Five plain tracks named A to E.
    fn project() -> Project {
        let mut p = Project::demo();
        p.tracks
            .retain(|t| !matches!(t.kind, TrackKind::Folder | TrackKind::Vca));
        while p.tracks.len() < 5 {
            p.add_track(TrackKind::Instrument);
        }
        p.tracks.truncate(5);
        for (t, name) in p.tracks.iter_mut().zip(["A", "B", "C", "D", "E"]) {
            t.name = name.to_string();
            t.vca = None;
            t.indent = 0;
        }
        p.selected_track = 0;
        p
    }

    const ROWS: [(f32, f32); 5] = [
        (0.0, 50.0),
        (50.0, 50.0),
        (100.0, 50.0),
        (150.0, 50.0),
        (200.0, 50.0),
    ];

    #[test]
    fn a_track_moves_down_and_up_and_is_selected() {
        let mut p = project();
        let rev = p.song_rev;
        assert_eq!(p.move_track(0, 2), Ok(true));
        assert_eq!(names(&p), ["B", "C", "A", "D", "E"]);
        assert_eq!(p.selected_track, 2);
        assert!(p.song_rev > rev, "the engine is asked to follow");
        assert_eq!(p.move_track(4, 0), Ok(true));
        assert_eq!(names(&p), ["E", "B", "C", "A", "D"]);
        assert_eq!(p.selected_track, 0);
        // A place past the end is the end.
        assert_eq!(p.move_track(0, 99), Ok(true));
        assert_eq!(names(&p), ["B", "C", "A", "D", "E"]);
    }

    #[test]
    fn a_move_to_its_own_place_changes_nothing() {
        let mut p = project();
        p.selected_track = 3;
        let (rev, before) = (p.song_rev, names(&p));
        assert_eq!(p.move_track(1, 1), Ok(false));
        assert_eq!(names(&p), before);
        assert_eq!(p.song_rev, rev);
        assert_eq!(p.selected_track, 3);
    }

    #[test]
    fn vca_assignments_follow_the_tracks_they_were_made_for() {
        let mut p = project();
        let v = p.add_track(TrackKind::Vca);
        p.tracks[v].name = "V".into();
        assert!(p.assign_vca(0, Some(v)));
        assert!(p.assign_vca(3, Some(v)));
        // A goes below D: both still point at the VCA track.
        assert_eq!(p.move_track(0, 3), Ok(true));
        assert_eq!(names(&p), ["B", "C", "D", "A", "E", "V"]);
        let v = p.tracks.iter().position(|t| t.name == "V");
        assert_eq!(p.tracks[2].vca, v);
        assert_eq!(p.tracks[3].vca, v);
        assert_eq!(p.tracks[0].vca, None);
        // E goes below the VCA track, which moves up one place.
        assert_eq!(p.move_track(4, 5), Ok(true));
        assert_eq!(names(&p), ["B", "C", "D", "A", "V", "E"]);
        assert_eq!(p.tracks[2].vca, Some(4));
        assert_eq!(p.tracks[3].vca, Some(4));
    }

    #[test]
    fn folder_and_vca_tracks_and_projects_with_stacks_are_refused() {
        let mut p = project();
        let v = p.add_track(TrackKind::Vca);
        assert_eq!(p.can_move_track(v), Err(Refusal::FolderOrVca));
        assert_eq!(p.move_track(v, 0), Err(Refusal::FolderOrVca));
        assert_eq!(p.can_move_track(99), Err(Refusal::FolderOrVca));
        assert_eq!(p.can_move_track(0), Ok(()));
        let folder = p.create_track_stack(1);
        let before = names(&p);
        assert_eq!(p.move_track(folder, 0), Err(Refusal::FolderOrVca));
        assert_eq!(p.move_track(0, 3), Err(Refusal::Stacks));
        assert_eq!(names(&p), before);
    }

    #[test]
    fn the_drop_lands_between_the_rows_the_pointer_is_between() {
        let at = |from, y| drop_target(&ROWS, from, y).map(|t| (t.to, t.line_y));
        // A (row 0) dragged down: below B once the pointer is past B's middle.
        assert_eq!(at(0, 60.0), None);
        assert_eq!(at(0, 80.0), Some((1, 100.0)));
        assert_eq!(at(0, 130.0), Some((2, 150.0)));
        // Past the last row: the end of the list.
        assert_eq!(at(0, 900.0), Some((4, 250.0)));
        // D (row 3) dragged up: above B while the pointer is over B's upper half.
        assert_eq!(at(3, 70.0), Some((1, 50.0)));
        assert_eq!(at(3, -40.0), Some((0, 0.0)));
        // On its own row, or at either of its own edges: where it already is.
        assert_eq!(at(3, 175.0), None);
        assert_eq!(at(3, 130.0), None);
        assert_eq!(at(3, 220.0), None);
    }

    #[test]
    fn a_hidden_row_is_not_a_place_to_drop_on() {
        // Track 1 has no row (hidden).
        let rows = [(0.0, 50.0), (50.0, 0.0), (50.0, 50.0), (100.0, 50.0)];
        let at = |from, y| drop_target(&rows, from, y).map(|t| (t.to, t.line_y));
        // Track 0 just above track 2 is where it is, with the hidden track between them.
        assert_eq!(at(0, 60.0), None);
        assert_eq!(at(0, 80.0), Some((2, 100.0)));
        assert_eq!(at(3, 10.0), Some((0, 0.0)));
        // A track without a row cannot be picked up.
        assert_eq!(at(1, 120.0), None);
    }

    #[test]
    fn a_drop_gives_the_list_the_pointer_showed() {
        let mut p = project();
        // A let go below C.
        let t = drop_target(&ROWS, 0, 130.0).expect("a place");
        assert_eq!(p.move_track(0, t.to), Ok(true));
        assert_eq!(names(&p), ["B", "C", "A", "D", "E"]);
        // E let go above B.
        let t = drop_target(&ROWS, 4, 10.0).expect("a place");
        assert_eq!(p.move_track(4, t.to), Ok(true));
        assert_eq!(names(&p), ["E", "B", "C", "A", "D"]);
    }

    // ---- the drag itself, with egui fed pointer events (no window)

    use crate::ui_test::Harness;
    use egui::{pos2, PointerButton, Pos2, Rect};

    fn show(h: &mut Harness, p: &mut Project, s: &mut UiState, events: Vec<egui::Event>) {
        let meters = crate::mixer::Meters::default();
        h.frame(events, |ui| crate::tracks_area::show(ui, p, s, &meters));
    }

    /// Where track `i`'s header is on screen.
    fn header(h: &mut Harness, p: &mut Project, s: &mut UiState, i: usize) -> Rect {
        show(h, p, s, vec![]);
        h.ctx
            .read_response(egui::Id::unique(("tracks_area", ("hdr", i))))
            .expect("the header is on screen")
            .rect
    }

    /// A place on track `i`'s header that is no key, slider or knob: its number key.
    fn grip(h: &mut Harness, p: &mut Project, s: &mut UiState, i: usize) -> Pos2 {
        let hdr = header(h, p, s, i);
        pos2(hdr.left() + 22.0, hdr.center().y)
    }

    /// Presses at `from` and moves to `to` in steps, without letting go.
    fn pick_up(h: &mut Harness, p: &mut Project, s: &mut UiState, from: Pos2, to: Pos2) {
        let meters = crate::mixer::Meters::default();
        h.time_passes(1.0);
        h.press(from, PointerButton::Primary, |ui| {
            crate::tracks_area::show(ui, p, s, &meters)
        });
        for k in 1..=8 {
            let at = from + (to - from) * (k as f32 / 8.0);
            show(h, p, s, vec![egui::Event::PointerMoved(at)]);
        }
    }

    fn let_go(h: &mut Harness, p: &mut Project, s: &mut UiState, at: Pos2) {
        let meters = crate::mixer::Meters::default();
        h.release(at, PointerButton::Primary, |ui| {
            crate::tracks_area::show(ui, p, s, &meters)
        });
        show(h, p, s, vec![]);
    }

    /// A drag of track `from`'s header to `dy` points below the top of track `over`'s header.
    fn drag_header(
        h: &mut Harness,
        p: &mut Project,
        s: &mut UiState,
        from: usize,
        over: usize,
        dy: f32,
    ) {
        let start = grip(h, p, s, from);
        let end = pos2(start.x, header(h, p, s, over).top() + dy);
        pick_up(h, p, s, start, end);
        let_go(h, p, s, end);
    }

    #[test]
    fn dragging_a_header_moves_the_track_as_one_undo_step() {
        let mut p = project();
        let (p, s) = (&mut p, &mut UiState::new());
        let h = &mut Harness::new(1200.0, 900.0);
        let mut hist = crate::undo::History::new(p);
        let row = header(h, p, s, 2).height();
        // A is let go over the lower half of C: it lands below C and is the selected track.
        s.tracks.select_only(1, 0);
        drag_header(h, p, s, 0, 2, row * 0.75);
        assert_eq!(names(p), ["B", "C", "A", "D", "E"]);
        assert_eq!(p.selected_track, 2);
        assert_eq!(crate::track_selection::selected(p, &s.tracks), vec![2]);
        assert!(s.tracks.selection().is_empty(), "region numbers shifted");
        assert!(s.tracks.track_drag.is_none());
        assert!(hist.record(p), "one undo step");
        assert!(!hist.record(p));
        // E is let go over the upper half of B: it lands above B.
        drag_header(h, p, s, 4, 0, row * 0.25);
        assert_eq!(names(p), ["E", "B", "C", "A", "D"]);
        assert!(hist.record(p));
        // Undo puts it back.
        assert!(hist.undo(p));
        assert_eq!(names(p), ["B", "C", "A", "D", "E"]);
    }

    #[test]
    fn a_header_let_go_where_it_was_or_after_escape_moves_nothing() {
        let mut p = project();
        let (p, s) = (&mut p, &mut UiState::new());
        let h = &mut Harness::new(1200.0, 900.0);
        let mut hist = crate::undo::History::new(p);
        let before = names(p);
        let row = header(h, p, s, 1).height();
        // Let go on its own row, and just over the edge of the next one.
        drag_header(h, p, s, 1, 1, row * 0.9);
        drag_header(h, p, s, 1, 2, row * 0.25);
        assert_eq!(names(p), before);
        assert!(!hist.record(p), "no undo step");
        // Escape during the drag: letting go later moves nothing.
        let start = grip(h, p, s, 1);
        let end = pos2(start.x, header(h, p, s, 3).bottom() - 4.0);
        pick_up(h, p, s, start, end);
        assert_eq!(s.tracks.track_drag.map(|d| d.from), Some(1));
        assert_eq!(
            s.tracks.track_drag.and_then(|d| d.target).map(|t| t.to),
            Some(3)
        );
        let meters = crate::mixer::Meters::default();
        h.key(egui::Key::Escape, |ui| {
            crate::tracks_area::show(ui, p, s, &meters)
        });
        assert_eq!(names(p), before);
        show(
            h,
            p,
            s,
            vec![egui::Event::PointerMoved(end + egui::vec2(0.0, 20.0))],
        );
        assert!(s.tracks.track_drag.is_none_or(|d| d.target.is_none()));
        let_go(h, p, s, end);
        assert_eq!(names(p), before);
        assert!(s.tracks.track_drag.is_none());
        assert!(!hist.record(p));
        // The next drag works again.
        drag_header(h, p, s, 1, 3, row * 0.75);
        assert_eq!(names(p), ["A", "C", "D", "B", "E"]);
    }

    #[test]
    fn a_click_still_selects_and_keys_and_fixed_tracks_do_not_pick_up() {
        let mut p = project();
        let v = p.add_track(TrackKind::Vca);
        p.tracks[v].name = "V".into();
        let (p, s) = (&mut p, &mut UiState::new());
        let h = &mut Harness::new(1200.0, 900.0);
        let before = names(p);
        // A click on a header selects its track, as before.
        let at = grip(h, p, s, 3);
        h.time_passes(1.0);
        let meters = crate::mixer::Meters::default();
        h.click(at, |ui| crate::tracks_area::show(ui, p, s, &meters));
        assert_eq!(p.selected_track, 3);
        assert_eq!(names(p), before);
        // A VCA track is not picked up.
        let start = grip(h, p, s, v);
        let end = pos2(start.x, header(h, p, s, 0).top() + 4.0);
        pick_up(h, p, s, start, end);
        assert!(s.tracks.track_drag.is_none());
        let_go(h, p, s, end);
        assert_eq!(names(p), before);
        // A press on the pan knob dragged down turns the knob; the track stays.
        let pan = h
            .ctx
            .read_response(egui::Id::unique(("tracks_area", ("pan", 0))))
            .expect("the pan knob is on screen")
            .rect
            .center();
        let end = pos2(pan.x, header(h, p, s, 2).bottom() - 4.0);
        pick_up(h, p, s, pan, end);
        assert!(s.tracks.track_drag.is_none());
        let_go(h, p, s, end);
        assert_eq!(names(p), before);
        assert!(p.tracks[0].pan < 0.0, "the knob was turned");
        // Nor is any track while recording.
        p.recording = true;
        let start = grip(h, p, s, 0);
        let end = pos2(start.x, header(h, p, s, 2).bottom() - 4.0);
        pick_up(h, p, s, start, end);
        assert!(s.tracks.track_drag.is_none());
        let_go(h, p, s, end);
        assert_eq!(names(p), before);
    }
}
