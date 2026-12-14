//! Faders that move together in the Mixer: the selected channel strips (Logic Pro: several
//! selected strips take a fader move by the same amount in dB) and the strips of a mix group
//! with Volume.
//!
//! The levels are taken when the fader is caught ([`FaderLink::begin`]), and every frame of
//! the drag sets each strip to its own start plus how far the dragged fader is from its start
//! ([`FaderLink::levels`]). A strip stops at an end of its scale and comes back to its place
//! when the dragged fader comes back, so the strips keep their distances in dB.
use crate::model::{Project, TrackKind};
use crate::tracks_area::TracksView;

/// The ends of a fader's scale in dB.
pub(crate) const FADER_MIN_DB: f32 = -60.0;
pub(crate) const FADER_MAX_DB: f32 = 6.0;

/// A fader that began at `start` dB after its lead has moved by `offset` dB: the same amount,
/// kept on its own scale.
pub(crate) fn linked_level(start: f32, offset: f32) -> f32 {
    (start + offset).clamp(FADER_MIN_DB, FADER_MAX_DB)
}

/// The strips that follow the fader of track `lead`, without it and in track order: the other
/// selected tracks when `lead` is one of several selected, and the tracks of its mix group if
/// the group has Volume. A folder has no fader.
pub(crate) fn followers(p: &Project, v: &TracksView, lead: usize) -> Vec<usize> {
    let mut out = p.group_mates(lead, |g| g.volume);
    if crate::track_selection::is_selected(p, v, lead) {
        out.extend(crate::track_selection::selected(p, v));
    }
    out.retain(|&j| j != lead && p.tracks.get(j).is_some_and(|t| t.kind != TrackKind::Folder));
    out.sort_unstable();
    out.dedup();
    out
}

/// One fader gesture: the dragged strip and the strips that follow it, each with the level it
/// had when the fader was caught.
#[derive(Clone, Debug, PartialEq)]
pub struct FaderLink {
    lead: usize,
    lead_start: f32,
    mates: Vec<(usize, f32)>,
}

impl FaderLink {
    /// The fader of track `lead`, showing `lead_db`, was caught.
    pub(crate) fn begin(p: &Project, v: &TracksView, lead: usize, lead_db: f32) -> Self {
        Self {
            lead,
            lead_start: lead_db,
            mates: followers(p, v, lead)
                .into_iter()
                .map(|j| (j, p.tracks[j].volume_db))
                .collect(),
        }
    }

    /// The track whose fader is dragged.
    pub(crate) fn lead(&self) -> usize {
        self.lead
    }

    /// The tracks that follow it.
    pub(crate) fn mates(&self) -> impl Iterator<Item = usize> + '_ {
        self.mates.iter().map(|&(j, _)| j)
    }

    /// The level of every following strip now that the dragged fader is at `lead_db`.
    pub(crate) fn levels(&self, lead_db: f32) -> impl Iterator<Item = (usize, f32)> + '_ {
        let offset = lead_db - self.lead_start;
        self.mates
            .iter()
            .map(move |&(j, start)| (j, linked_level(start, offset)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track_selection::{click, Click};
    use crate::UiState;

    /// Five audio-style tracks at 0, -10, -50, +4 and -20 dB.
    fn rig() -> (Project, UiState) {
        let mut p = Project::empty();
        while p.tracks.len() < 5 {
            p.add_track(TrackKind::Audio);
        }
        for (t, db) in p.tracks.iter_mut().zip([0.0, -10.0, -50.0, 4.0, -20.0]) {
            t.volume_db = db;
        }
        (p, UiState::new())
    }

    #[test]
    fn a_linked_fader_moves_by_the_same_decibels_and_stops_at_the_ends_of_its_scale() {
        assert_eq!(linked_level(-10.0, -6.0), -16.0);
        assert_eq!(linked_level(-10.0, 3.5), -6.5);
        assert_eq!(linked_level(-50.0, -20.0), FADER_MIN_DB);
        assert_eq!(linked_level(4.0, 5.0), FADER_MAX_DB);
        assert_eq!(linked_level(0.0, 0.0), 0.0);
    }

    #[test]
    fn only_a_selected_strip_takes_the_other_selected_strips_along() {
        let (mut p, mut s) = rig();
        click(&mut p, &mut s.tracks, 0, Click::Plain, false);
        click(&mut p, &mut s.tracks, 2, Click::Toggle, false);
        click(&mut p, &mut s.tracks, 3, Click::Toggle, false);
        assert_eq!(followers(&p, &s.tracks, 0), [2, 3]);
        assert_eq!(followers(&p, &s.tracks, 3), [0, 2]);
        // The fader of a strip that is not selected moves alone.
        assert!(followers(&p, &s.tracks, 1).is_empty());
        // One selected strip has nothing to take along.
        click(&mut p, &mut s.tracks, 4, Click::Plain, false);
        assert!(followers(&p, &s.tracks, 4).is_empty());
    }

    #[test]
    fn the_selection_and_the_mix_group_follow_together_each_strip_once() {
        let (mut p, mut s) = rig();
        let g = p.add_group("Drums").unwrap_or(0);
        assert!(p.assign_group(0, Some(g)) && p.assign_group(1, Some(g)));
        click(&mut p, &mut s.tracks, 0, Click::Plain, false);
        click(&mut p, &mut s.tracks, 1, Click::Toggle, false);
        click(&mut p, &mut s.tracks, 4, Click::Toggle, false);
        assert_eq!(followers(&p, &s.tracks, 0), [1, 4]);
        // A group without Volume leaves the selection only.
        p.groups[g].volume = false;
        click(&mut p, &mut s.tracks, 0, Click::Plain, false);
        assert!(followers(&p, &s.tracks, 0).is_empty());
        // A selected folder has no fader to move.
        let folder = p.add_track(TrackKind::Folder);
        click(&mut p, &mut s.tracks, 0, Click::Plain, false);
        click(&mut p, &mut s.tracks, folder, Click::Toggle, false);
        click(&mut p, &mut s.tracks, 2, Click::Toggle, false);
        assert_eq!(followers(&p, &s.tracks, 0), [2]);
    }

    #[test]
    fn the_strips_keep_their_distances_and_find_them_again_after_an_end_of_the_scale() {
        let (mut p, mut s) = rig();
        click(&mut p, &mut s.tracks, 0, Click::Plain, false);
        click(&mut p, &mut s.tracks, 4, Click::Range, false);
        let link = FaderLink::begin(&p, &s.tracks, 0, 0.0);
        assert_eq!(link.lead(), 0);
        assert_eq!(link.mates().collect::<Vec<_>>(), [1, 2, 3, 4]);
        let at = |db: f32| link.levels(db).collect::<Vec<_>>();
        assert_eq!(at(-6.0), [(1, -16.0), (2, -56.0), (3, -2.0), (4, -26.0)]);
        // Down 30: the strip that began at -50 is at the bottom, the others 30 lower.
        assert_eq!(at(-30.0), [(1, -40.0), (2, -60.0), (3, -26.0), (4, -50.0)]);
        // Back where it began, every strip is where it began.
        assert_eq!(at(0.0), [(1, -10.0), (2, -50.0), (3, 4.0), (4, -20.0)]);
        // Up 6: the strip that began at +4 stops at the top.
        assert_eq!(at(6.0), [(1, -4.0), (2, -44.0), (3, 6.0), (4, -14.0)]);
    }
}
