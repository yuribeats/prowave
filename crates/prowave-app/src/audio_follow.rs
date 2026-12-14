//! Keep audio aligned to the project when its tempo changes.
//! Varispeed changes pitch with speed. Tempo Only preserves pitch.
//! Regions that follow tempo or already have their own edits are left alone.
use crate::flex_edit::{FlexEdit, TempoFollow};
use crate::model::Project;
use crate::UiState;
use prowave_engine::{FlexMode, TempoMap};

/// How audio takes a new tempo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stretch {
    /// Speed and pitch change together.
    Varispeed,
    /// The speed changes and the pitch stays.
    TempoOnly,
}

impl Stretch {
    /// The Flex mode that makes the sound.
    pub fn mode(self) -> FlexMode {
        match self {
            Stretch::Varispeed => FlexMode::Speed,
            Stretch::TempoOnly => FlexMode::Polyphonic,
        }
    }

    /// The name the control interface uses.
    pub fn id(self) -> &'static str {
        match self {
            Stretch::Varispeed => "varispeed",
            Stretch::TempoOnly => "tempo_only",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "varispeed" => Some(Stretch::Varispeed),
            "tempo_only" => Some(Stretch::TempoOnly),
            _ => None,
        }
    }
}

/// The audio regions that do not follow the tempo (track, region): no Flex edit, or one with
/// no markers, pitch moves, note edits or beats of its own.
pub fn loose(p: &Project) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (t, track) in p.tracks.iter().enumerate() {
        for (r, region) in track.regions.iter().enumerate() {
            let Some(a) = region.audio.as_ref() else {
                continue;
            };
            let plain = match &a.flex {
                None => true,
                Some(f) => {
                    f.follow.is_none()
                        && f.markers.is_empty()
                        && f.pitch.is_empty()
                        && f.melody.is_none()
                }
            };
            if plain && region.missing.is_none() {
                out.push((t, r));
            }
        }
    }
    out
}

/// Whether any region of [`loose`] plays at another moment, or for another time, under the
/// project's tempo now than under `old`.
pub fn moved(p: &Project, old: &TempoMap) -> bool {
    let new = p.tempo_map();
    loose(p).into_iter().any(|(t, r)| {
        let region = &p.tracks[t].regions[r];
        [p.region_start_beats(region), p.region_end_beats(region)]
            .into_iter()
            .any(|b| (old.seconds_at(b) - new.seconds_at(b)).abs() > 1e-6)
    })
}

/// The project's beats under `old` as beats of a recording `duration` seconds long whose
/// moment `offset` plays at quarter note `start`. The One is the project's quarter note 0.
fn beats_under(old: &TempoMap, start: f64, offset: f64, duration: f64) -> Option<TempoFollow> {
    // The second of the song at which the recording's moment 0 plays.
    let s0 = old.seconds_at(start) - offset;
    let at = |q: i64| old.seconds_at(q as f64) - s0;
    let mut q = if s0 > 0.0 {
        (old.beat_at(s0) - 1e-9).ceil().max(0.0) as i64
    } else {
        0
    };
    while at(q) < 0.0 {
        q += 1;
    }
    let first = q;
    let mut beats = Vec::new();
    while beats.len() < prowave_engine::MAX_FLEX_POINTS - 8 && at(q) <= duration {
        beats.push(at(q));
        q += 1;
    }
    let f = TempoFollow {
        one_secs: -s0,
        beats,
        first,
        bpm: f64::from(old.tempo_at(start)),
    };
    f.is_usable().then_some(f)
}

/// Makes every region of [`loose`] follow the tempo from the tempo map `old` it played at:
/// its sound is made for the project's tempo now, by `how`. Returns how many regions.
pub fn stretch(p: &mut Project, old: &TempoMap, how: Stretch) -> usize {
    let mut n = 0;
    for (t, r) in loose(p) {
        let region = &p.tracks[t].regions[r];
        let Some(a) = region.audio.as_ref() else {
            continue;
        };
        let start = p.region_start_beats(region);
        let offset = region.params.offset_secs.max(0.0);
        let Some(follow) = beats_under(old, start, offset, a.file.duration_secs()) else {
            continue;
        };
        let Some(a) = p.tracks[t].regions[r].audio.as_mut() else {
            continue;
        };
        match &mut a.flex {
            Some(f) => {
                f.mode = how.mode();
                f.follow = Some(follow);
            }
            None => {
                a.flex = Some(FlexEdit {
                    follow: Some(follow),
                    ..FlexEdit::new(a.file.clone(), how.mode())
                });
            }
        }
        crate::flex_edit::follow(p, t, r);
        n += 1;
    }
    if n > 0 {
        p.song_rev += 1;
    }
    n
}

/// Edit > Audio Follows Tempo: whether audio that does not follow the tempo is stretched by
/// itself when the tempo changes (dragged, a tempo point added, moved or removed, a pattern
/// or MIDI file that sets it, the control interface), and how. The tempo change and the
/// stretch are one Undo step. Opening or making a project, an Undo or Redo, or audio put in
/// at the same moment as a tempo (a file fitted to the grid) stretch nothing.
pub const MENU: &str = "Audio Follows Tempo";
/// The entries of [`MENU`], in order: Tempo Only, Varispeed, Off.
pub const MENU_ITEMS: [&str; 3] = [
    "Follow Tempo, Keep Pitch",
    "Follow Tempo, Varispeed",
    "Don't Follow Tempo",
];

fn menu_choice(label: &str) -> Option<Option<Stretch>> {
    match label {
        "Follow Tempo, Keep Pitch" => Some(Some(Stretch::TempoOnly)),
        "Follow Tempo, Varispeed" => Some(Some(Stretch::Varispeed)),
        "Don't Follow Tempo" => Some(None),
        _ => None,
    }
}

/// Whether `label` is one of [`MENU_ITEMS`].
pub fn menu_handles(label: &str) -> bool {
    menu_choice(label).is_some()
}

/// Whether `label` is the choice in effect.
pub fn menu_checked(label: &str, s: &UiState) -> bool {
    menu_choice(label).is_some_and(|c| c == s.flex.auto.how)
}

/// Picks `label`, saved for the next launch. Returns whether it was one of [`MENU_ITEMS`].
pub fn menu_apply(label: &str, s: &mut UiState) -> bool {
    let Some(how) = menu_choice(label) else {
        return false;
    };
    s.flex.auto.how = how;
    save_setting(how);
    true
}

fn setting_file() -> Option<std::path::PathBuf> {
    crate::recent_files::config_dir().map(|d| d.join("audio-follows-tempo"))
}

/// The saved Audio Follows Tempo choice (Tempo Only unless another was picked).
pub fn setting() -> Option<Stretch> {
    let text = setting_file().and_then(|f| std::fs::read_to_string(f).ok());
    match text.as_deref().map(str::trim) {
        Some("off") => None,
        Some(id) => Stretch::from_id(id).or(Some(Stretch::TempoOnly)),
        None => Some(Stretch::TempoOnly),
    }
}

fn save_setting(how: Option<Stretch>) {
    // The tests must not change the settings of whoever runs them.
    if cfg!(test) {
        return;
    }
    let Some(file) = setting_file() else { return };
    if let Some(dir) = file.parent() {
        let id = how.map_or("off", Stretch::id);
        let _ = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(file, id));
    }
}

/// What Audio Follows Tempo saw last: the tempo, the audio that does not follow it, and the
/// tempo map that audio played at.
struct Seen {
    tempo: u64,
    loose: u64,
    map: TempoMap,
}

/// Audio Follows Tempo's choice and what it saw last.
pub struct Auto {
    /// How audio follows a tempo change; `None`: it does not.
    pub how: Option<Stretch>,
    seen: Option<Seen>,
}

impl Default for Auto {
    fn default() -> Self {
        Self {
            how: Some(Stretch::TempoOnly),
            seen: None,
        }
    }
}

fn hash_of(f: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    f(&mut h);
    h.finish()
}

/// The tempo: its points and the signatures (which place bars on beats).
fn tempo_key(p: &Project) -> u64 {
    use std::hash::Hash;
    hash_of(|h| {
        for pt in p.tempo_points() {
            pt.beat.to_bits().hash(h);
            pt.bpm.to_bits().hash(h);
            pt.ramp.hash(h);
        }
        p.sig.hash(h);
        for c in &p.sig_changes {
            (c.bar, c.num, c.den).hash(h);
        }
    })
}

/// The audio of [`loose`]: which regions, where, how long, from which file.
fn loose_key(p: &Project, loose: &[(usize, usize)]) -> u64 {
    use std::hash::Hash;
    hash_of(|h| {
        p.tracks.len().hash(h);
        for &(t, r) in loose {
            let region = &p.tracks[t].regions[r];
            (t, r).hash(h);
            region.start_bar.to_bits().hash(h);
            region.len_bars.to_bits().hash(h);
            region.params.offset_secs.to_bits().hash(h);
            if let Some(a) = region.audio.as_ref() {
                a.file.path.hash(h);
            }
        }
    })
}

impl Auto {
    /// Forgets what it saw (another project is open): the next look only takes note.
    pub fn forget(&mut self) {
        self.seen = None;
    }

    /// Takes note of the project as it is, stretching nothing (after an Undo or Redo, or while
    /// a question about the tempo is open).
    pub fn note(&mut self, p: &Project) {
        let loose = loose(p);
        self.seen = Some(Seen {
            tempo: tempo_key(p),
            loose: loose_key(p, &loose),
            map: p.tempo_map(),
        });
    }

    /// When the tempo changed since the last look and the same audio that did not follow it
    /// is there, unmoved: stretches that audio from the tempo it played at, by the choice.
    /// Returns how many regions. Call once per frame and before an Undo step is kept.
    pub fn look(&mut self, p: &mut Project) -> usize {
        let tempo = tempo_key(p);
        let Some(seen) = self.seen.as_ref() else {
            self.note(p);
            return 0;
        };
        if seen.tempo == tempo {
            // The audio can change without the tempo: what it is now is what plays at it.
            let list = loose(p);
            let lk = loose_key(p, &list);
            if lk != seen.loose {
                self.note(p);
            }
            return 0;
        }
        let list = loose(p);
        let same_audio = loose_key(p, &list) == seen.loose;
        let n = match self.how {
            Some(how) if same_audio && !list.is_empty() && moved(p, &seen.map) => {
                let old = seen.map.clone();
                stretch(p, &old, how)
            }
            _ => 0,
        };
        self.note(p);
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flex_edit::tests::{project_with, settle, write_clicks};

    /// Where the first click at or after `want` seconds is in the sound region 0 of track `t`
    /// plays, as an error against `want`.
    fn click_error(p: &Project, t: usize, want: f64) -> f64 {
        let a = p.tracks[t].regions[0].audio.as_ref().unwrap();
        let x = a.file.read_stereo().unwrap();
        let i0 = ((want - 0.01).max(0.0) * 44_100.0) as usize;
        let i = (i0..i0 + 882).find(|&i| x[i * 2].abs() > 0.3).unwrap();
        i as f64 / 44_100.0 - want
    }

    /// A recording with a click on every beat at 120, in a project at 120 that goes to 90:
    /// stretched either way, every click is on the beat it was on.
    #[test]
    fn audio_stretched_to_a_new_tempo_keeps_its_beats() {
        for how in [Stretch::TempoOnly, Stretch::Varispeed] {
            let dir = tempfile::tempdir().unwrap();
            let wav = dir.path().join("song.wav");
            let beats: Vec<f64> = (0..16).map(|k| k as f64 * 0.5).collect();
            write_clicks(&wav, &beats, 8.0);
            let (mut p, t) = project_with(&wav);
            let bars = p.tracks[t].regions[0].len_bars;
            assert_eq!(loose(&p), [(t, 0)]);
            let old = p.tempo_map();
            assert!(!moved(&p, &old), "nothing changed yet");
            p.tempo = 90.0;
            assert!(moved(&p, &old));
            assert_eq!(stretch(&mut p, &old, how), 1);
            assert!(loose(&p).is_empty(), "it follows the tempo now");
            let mut s = UiState::new();
            settle(&mut p, &mut s);
            let region = &p.tracks[t].regions[0];
            assert_eq!(region.len_bars, bars, "as many bars as before");
            let f = region.audio.as_ref().unwrap().flex.as_ref().unwrap();
            assert_eq!(f.mode, how.mode());
            let map = p.tempo_map();
            for k in [0usize, 5, 15] {
                let err = click_error(&p, t, map.seconds_at(k as f64));
                assert!(err.abs() < 2e-3, "{how:?}: beat {k} off {err}");
            }
            // A later tempo change is followed too (a click squeezed by Polyphonic starts a
            // little early: measured 2.2 ms at beat 15).
            p.tempo = 140.0;
            settle(&mut p, &mut s);
            let map = p.tempo_map();
            let err = click_error(&p, t, map.seconds_at(15.0));
            assert!(err.abs() < 5e-3, "{how:?} at 140: beat 15 off {err}");
        }
    }

    /// A region that starts inside the song, trimmed at its front: its beats are still the
    /// project's.
    #[test]
    fn a_trimmed_region_inside_the_song_keeps_its_beats() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("song.wav");
        let beats: Vec<f64> = (0..16).map(|k| k as f64 * 0.5).collect();
        write_clicks(&wav, &beats, 8.0);
        let (mut p, t) = project_with(&wav);
        // The recording's beat 2 (one second in) plays on bar 3.
        p.tracks[t].regions[0].start_bar = 3.0;
        p.tracks[t].regions[0].params.offset_secs = 1.0;
        let old = p.tempo_map();
        p.tempo = 100.0;
        assert_eq!(stretch(&mut p, &old, Stretch::TempoOnly), 1);
        let mut s = UiState::new();
        settle(&mut p, &mut s);
        let map = p.tempo_map();
        let region = &p.tracks[t].regions[0];
        let start = map.seconds_at(p.region_start_beats(region));
        let offset = region.params.offset_secs;
        // Beat 8 of the song is the recording's click 2; click 6 is four beats on.
        for beat in [8.0, 12.0] {
            let want = map.seconds_at(beat) - start + offset;
            let err = click_error(&p, t, want);
            assert!(err.abs() < 2e-3, "beat {beat} off {err}");
        }
    }

    /// Audio Follows Tempo (on, Tempo Only, by default): a tempo change stretches the audio
    /// that did not follow it, and every click stays on its beat.
    #[test]
    fn audio_follows_a_tempo_change_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("song.wav");
        let beats: Vec<f64> = (0..16).map(|k| k as f64 * 0.5).collect();
        write_clicks(&wav, &beats, 8.0);
        let (mut p, t) = project_with(&wav);
        let mut s = UiState::new();
        assert_eq!(s.flex.auto.how, Some(Stretch::TempoOnly));
        assert_eq!(
            s.flex.auto.look(&mut p),
            0,
            "the first look only takes note"
        );
        assert_eq!(s.flex.auto.look(&mut p), 0, "nothing changed");
        p.tempo = 90.0;
        assert_eq!(s.flex.auto.look(&mut p), 1);
        assert!(loose(&p).is_empty(), "it follows the tempo now");
        let f = p.tracks[t].regions[0].audio.as_ref().unwrap().flex.as_ref();
        assert_eq!(f.unwrap().mode, FlexMode::Polyphonic);
        settle(&mut p, &mut s);
        let map = p.tempo_map();
        for k in [0usize, 5, 15] {
            let err = click_error(&p, t, map.seconds_at(k as f64));
            assert!(err.abs() < 2e-3, "beat {k} off {err}");
        }
        // Varispeed when picked.
        let (mut p, t) = project_with(&wav);
        assert!(menu_apply("Follow Tempo, Varispeed", &mut s));
        assert!(menu_checked("Follow Tempo, Varispeed", &s));
        assert!(!menu_checked("Follow Tempo, Keep Pitch", &s));
        s.flex.auto.forget();
        s.flex.auto.look(&mut p);
        p.tempo = 140.0;
        assert_eq!(s.flex.auto.look(&mut p), 1);
        let f = p.tracks[t].regions[0].audio.as_ref().unwrap().flex.as_ref();
        assert_eq!(f.unwrap().mode, FlexMode::Speed);
    }

    /// Off, another project, audio put in with the tempo, or an Undo: nothing is stretched.
    #[test]
    fn audio_follows_tempo_leaves_what_is_not_a_tempo_change() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("song.wav");
        write_clicks(&wav, &[0.0, 0.5, 1.0, 1.5], 4.0);
        // Off.
        let (mut p, t) = project_with(&wav);
        let mut s = UiState::new();
        assert!(menu_apply("Don't Follow Tempo", &mut s));
        assert!(menu_checked("Don't Follow Tempo", &s));
        s.flex.auto.look(&mut p);
        p.tempo = 90.0;
        assert_eq!(s.flex.auto.look(&mut p), 0);
        assert_eq!(loose(&p), [(t, 0)]);
        // Another project open: its tempo is not a change.
        assert!(menu_apply("Follow Tempo, Keep Pitch", &mut s));
        let (mut q, _) = project_with(&wav);
        q.tempo = 77.0;
        s.flex.auto.forget();
        assert_eq!(s.flex.auto.look(&mut q), 0);
        assert_eq!(loose(&q).len(), 1);
        // The audio moved in the same moment as the tempo (a file fitted to the grid, a
        // project put in place): not stretched.
        q.tracks[t].regions[0].start_bar = 2.0;
        q.tempo = 100.0;
        assert_eq!(s.flex.auto.look(&mut q), 0);
        assert_eq!(loose(&q).len(), 1);
        // Moved alone, then the tempo: stretched.
        q.tracks[t].regions[0].start_bar = 3.0;
        assert_eq!(s.flex.auto.look(&mut q), 0);
        q.tempo = 110.0;
        assert_eq!(s.flex.auto.look(&mut q), 1);
    }

    /// The tempo change and its stretch are one Undo step, and the Undo stretches nothing.
    #[test]
    fn a_followed_tempo_change_is_one_undo_step() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("song.wav");
        write_clicks(&wav, &[0.0, 0.5, 1.0, 1.5], 4.0);
        let (mut p, t) = project_with(&wav);
        let mut s = UiState::new();
        let mut h = crate::undo::History::new(&p);
        s.flex.auto.look(&mut p);
        p.tempo = 90.0;
        assert!(h.record_followed(&mut p, &mut s.flex));
        assert!(loose(&p).is_empty(), "stretched in the step");
        assert!(h.undo_followed(&mut p, &mut s.flex));
        assert_eq!(p.tempo, 120.0);
        assert_eq!(loose(&p), [(t, 0)], "back as it was");
        assert_eq!(
            s.flex.auto.look(&mut p),
            0,
            "the Undo is not a tempo change"
        );
        assert!(h.redo_followed(&mut p, &mut s.flex));
        assert_eq!(p.tempo, 90.0);
        assert!(loose(&p).is_empty());
    }
}
