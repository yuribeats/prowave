//! Edit > Undo / Redo. After each finished gesture (a click, a drag let go, a key, a menu
//! entry) the app calls [`History::record`]; when the project differs from the last recorded
//! state (by the same comparison that tells whether there are unsaved changes), that state is
//! kept for Undo. Everything that is saved can be undone (tracks, regions, notes, mixer, tempo,
//! signature, locators); the playhead and the selection are not, as in Logic.
use crate::file_commands::content;
use crate::flex_edit::{self, FlexState};
use crate::midi_overlap::Settled;
use crate::model::Project;
use prowave_project::ProjectDoc;

/// Undo steps kept; the oldest go first.
const LIMIT: usize = 100;

pub struct History {
    undo: Vec<Project>,
    redo: Vec<Project>,
    /// The project as last recorded, and what it saves as.
    base: Project,
    base_doc: ProjectDoc,
    /// A recording was part of the edit being made: its regions are merged with the ones
    /// under them when it becomes a step, not put on top of them (`midi_overlap.rs`).
    recorded: bool,
    /// What keeping MIDI regions off each other did since it was last asked for.
    settled: Settled,
}

/// An Undo command picked in a menu or by key; run by `App` after the panels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UndoCmd {
    Undo,
    Redo,
    /// Edit > Delete Undo History.
    Clear,
}

impl History {
    pub fn new(p: &Project) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            base: p.clone(),
            base_doc: content(p),
            recorded: false,
            settled: Settled::default(),
        }
    }

    /// Forgets every step (a project was opened or created).
    pub fn reset(&mut self, p: &Project) {
        *self = Self::new(p);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// A recording is running: the edit that ends with it merges what was recorded with the
    /// MIDI regions under it.
    pub fn recording_seen(&mut self) {
        self.recorded = true;
    }

    /// No MIDI region lies on another when an edit becomes a step, however the edit was made:
    /// the regions the edit placed win over the ones that were there, and a recording is
    /// merged with them (`midi_overlap.rs`). The one place every edit passes.
    pub fn settle(&mut self, p: &mut Project) {
        let merge = std::mem::take(&mut self.recorded);
        let done = p.settle_midi_since(&self.base, merge);
        self.settled.extend(done);
    }

    /// What [`History::settle`] did since this was last called, for the selection to follow
    /// and the control interface to report.
    pub fn take_settled(&mut self) -> Settled {
        std::mem::take(&mut self.settled)
    }

    /// Keeps the last recorded state for Undo if `p` has changed since. Returns whether it had.
    pub fn record(&mut self, p: &Project) -> bool {
        #[cfg(test)]
        crate::midi_overlap::assert_settled(p);
        let doc = content(p);
        if doc == self.base_doc {
            return false;
        }
        let before = std::mem::replace(&mut self.base, p.clone());
        self.undo.push(before);
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.base_doc = doc;
        true
    }

    /// Goes back one step. Returns false when there is nothing to undo.
    pub fn undo(&mut self, p: &mut Project) -> bool {
        // An edit not recorded yet is the step to undo first.
        self.record(p);
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.redo.push(p.clone());
        self.restore(p, prev);
        true
    }

    /// Goes forward one undone step. Returns false when there is nothing to redo.
    pub fn redo(&mut self, p: &mut Project) -> bool {
        if self.record(p) {
            // A new edit since the undo: the undone steps are gone, as in every editor.
            return false;
        }
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(p.clone());
        self.restore(p, next);
        true
    }

    pub fn clear(&mut self, p: &Project) {
        self.reset(p);
    }

    /// [`History::record`] with the Follow Tempo markers made for the tempo first, so a step
    /// never holds a new tempo with markers made for the old one.
    pub fn record_followed(&mut self, p: &mut Project, flex: &mut FlexState) -> bool {
        self.settle(p);
        // Audio Follows Tempo: a tempo change and the audio stretched to it are one step.
        flex.auto.look(p);
        flex_edit::follow_now(p, flex);
        flex_edit::groove_now(p, flex);
        self.record(p)
    }

    /// [`History::undo`] the same way; the state it goes back to has its markers made for its
    /// tempo too (made again if not, without a step of its own).
    pub fn undo_followed(&mut self, p: &mut Project, flex: &mut FlexState) -> bool {
        self.settle(p);
        flex_edit::follow_now(p, flex);
        flex_edit::groove_now(p, flex);
        flex.auto.look(p);
        let done = self.undo(p);
        if done && (flex_edit::follow_now(p, flex) | flex_edit::groove_now(p, flex)) {
            self.rebase(p);
        }
        // The tempo an Undo goes back to is not a tempo change for the audio to follow.
        flex.auto.note(p);
        done
    }

    /// [`History::redo`] the same way.
    pub fn redo_followed(&mut self, p: &mut Project, flex: &mut FlexState) -> bool {
        self.settle(p);
        flex_edit::follow_now(p, flex);
        flex_edit::groove_now(p, flex);
        flex.auto.look(p);
        let done = self.redo(p);
        if done && (flex_edit::follow_now(p, flex) | flex_edit::groove_now(p, flex)) {
            self.rebase(p);
        }
        flex.auto.note(p);
        done
    }

    /// The settings running plug-ins had when their instances went away (by slot uid) are put
    /// into every step that holds their slot. A knob turned in a plug-in's window is not an
    /// edit of the project, so no step has it; without this, undoing a deleted track would
    /// bring its plug-in back with the settings of the last save.
    pub fn keep_plugin_settings(&mut self, settings: &[(u64, Vec<u8>)]) {
        let states = self
            .undo
            .iter_mut()
            .chain(self.redo.iter_mut())
            .chain(std::iter::once(&mut self.base));
        for p in states {
            for slot in crate::plugins::slots_mut(p) {
                if let Some((_, s)) = settings.iter().rev().find(|(uid, _)| *uid == slot.uid) {
                    slot.state = Some(s.clone());
                }
            }
        }
        self.base_doc = content(&self.base);
    }

    /// Takes `p` as the state last recorded, without a step (it differs from it only by what
    /// follows from it).
    fn rebase(&mut self, p: &Project) {
        self.base = p.clone();
        self.base_doc = content(p);
    }

    /// Puts `state` in place of `p`, keeping what is not part of an edit (playhead, transport)
    /// and making the engine rebuild its song.
    fn restore(&mut self, p: &mut Project, mut state: Project) {
        state.position_beats = p.position_beats;
        state.playing = p.playing;
        state.recording = p.recording;
        state.song_rev = p.song_rev.wrapping_add(1);
        // Where the project was last bounced to is no edit: Undo leaves it.
        state.last_bounce = p.last_bounce.clone();
        state.selected_track = state
            .selected_track
            .min(state.tracks.len().saturating_sub(1));
        *p = state;
        self.base = p.clone();
        self.base_doc = content(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TrackKind;

    #[test]
    fn an_added_track_is_undone_and_redone() {
        let mut p = Project::demo();
        let mut h = History::new(&p);
        let n = p.tracks.len();
        assert!(!h.can_undo());

        p.add_track(TrackKind::Instrument);
        assert!(h.record(&p));
        assert!(!h.record(&p), "nothing new to record");
        assert!(h.can_undo() && !h.can_redo());

        let rev = p.song_rev;
        assert!(h.undo(&mut p));
        assert_eq!(p.tracks.len(), n);
        assert_ne!(p.song_rev, rev, "the engine rebuilds the song");
        assert!(h.can_redo());

        assert!(h.redo(&mut p));
        assert_eq!(p.tracks.len(), n + 1);
        assert!(!h.redo(&mut p), "nothing left to redo");
    }

    #[test]
    fn an_unrecorded_edit_is_undone_first_and_the_playhead_stays() {
        let mut p = Project::demo();
        let mut h = History::new(&p);
        p.tempo = 90.0;
        p.position_beats = 33.0;
        assert!(h.undo(&mut p), "the tempo change was recorded, then undone");
        assert_eq!(p.tempo, 120.0);
        assert_eq!(p.position_beats, 33.0, "undo does not move the playhead");
    }

    #[test]
    fn a_new_edit_after_undo_drops_the_redo_steps() {
        let mut p = Project::demo();
        let mut h = History::new(&p);
        p.tempo = 90.0;
        h.record(&p);
        h.undo(&mut p);
        p.tempo = 100.0;
        assert!(!h.redo(&mut p));
        assert_eq!(p.tempo, 100.0);
        assert!(!h.can_redo());
        h.clear(&p);
        assert!(!h.can_undo());
    }

    #[test]
    fn only_the_last_hundred_steps_are_kept() {
        let mut p = Project::demo();
        let mut h = History::new(&p);
        for i in 0..(LIMIT + 20) {
            p.tempo = 60.0 + i as f32;
            h.record(&p);
        }
        let mut steps = 0;
        while h.undo(&mut p) {
            steps += 1;
        }
        assert_eq!(steps, LIMIT);
    }
}
