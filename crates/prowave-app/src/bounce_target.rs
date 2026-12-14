//! The name and folder the Bounce dialog's file panel opens on (File > Bounce > Project or
//! Section, File > Export > All Tracks as Audio Files): those of the project's last bounce,
//! kept with the project (`Project::last_bounce`), else the project's name in the folder of
//! the last bounce of any project, kept in `last-bounce-folder` in the settings folder, else
//! in the folder of the project's file. A folder that is gone is passed over. Bounces the
//! control interface starts name their file themselves and are not remembered.
use crate::model::Project;
use prowave_project::BounceTargetDoc;
use std::path::{Path, PathBuf};

/// The file a bounce was written to: its folder, and its name without the extension (the
/// next bounce may be of the other format).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub folder: PathBuf,
    pub name: String,
}

impl Target {
    /// The target that is the file `path`; `None` when it has no name or no folder.
    pub fn of_path(path: &Path) -> Option<Self> {
        let name = path.file_stem()?.to_str()?.trim().to_string();
        let folder = path.parent()?;
        if name.is_empty() || folder.as_os_str().is_empty() {
            return None;
        }
        Some(Self {
            folder: folder.to_path_buf(),
            name,
        })
    }

    pub fn to_doc(&self) -> BounceTargetDoc {
        BounceTargetDoc {
            folder: self.folder.to_string_lossy().into_owned(),
            name: self.name.clone(),
        }
    }

    /// The target a project file holds; `None` for one without a name or a folder. Only the
    /// last part of the name is taken, so a file cannot name a place outside its folder.
    pub fn from_doc(doc: &BounceTargetDoc) -> Option<Self> {
        let name = Path::new(doc.name.trim())
            .file_name()?
            .to_str()?
            .to_string();
        if doc.folder.trim().is_empty() {
            return None;
        }
        Some(Self {
            folder: PathBuf::from(&doc.folder),
            name,
        })
    }
}

/// The name (without extension) and the folder the file panel opens on. `last` is the
/// project's last bounce, `any_folder` the folder of the last bounce of any project and
/// `project_file` the project's file. No folder: the panel opens where the system puts it.
pub fn proposal(
    project_name: &str,
    last: Option<&Target>,
    any_folder: Option<&Path>,
    project_file: Option<&Path>,
) -> (String, Option<PathBuf>) {
    let name = match last {
        Some(t) => t.name.clone(),
        None if project_name.trim().is_empty() => "Bounce".to_string(),
        None => project_name.trim().to_string(),
    };
    let folder = [
        last.map(|t| t.folder.as_path()),
        any_folder,
        project_file.and_then(Path::parent),
    ]
    .into_iter()
    .flatten()
    .find(|d| d.is_dir())
    .map(Path::to_path_buf);
    (name, folder)
}

fn folder_file() -> Option<PathBuf> {
    crate::recent_files::config_dir().map(|d| d.join("last-bounce-folder"))
}

/// The folder of the last bounce of any project, if one was kept.
pub fn last_folder() -> Option<PathBuf> {
    read_folder(&folder_file()?)
}

fn read_folder(file: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(file).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

fn write_folder(file: &Path, folder: &Path) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, folder.to_string_lossy().as_bytes())
}

/// A bounce into `path` was started from the dialog: the project and the settings folder
/// keep where it went. A settings file that cannot be written is logged, not reported.
pub fn remember(p: &mut Project, path: &Path) {
    let Some(target) = Target::of_path(path) else {
        return;
    };
    // Tests never write into the user's settings folder.
    if !cfg!(test) {
        if let Some(file) = folder_file() {
            if let Err(e) = write_folder(&file, &target.folder) {
                tracing::warn!("could not save the folder of the last bounce: {e}");
            }
        }
    }
    p.last_bounce = Some(target);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_commands::content;
    use crate::project_io;

    fn target(folder: &Path, name: &str) -> Target {
        Target {
            folder: folder.to_path_buf(),
            name: name.into(),
        }
    }

    #[test]
    fn the_projects_last_bounce_wins() {
        let own = tempfile::tempdir().unwrap();
        let any = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let last = target(own.path(), "Song v3 master");
        let (name, folder) = proposal(
            "Song",
            Some(&last),
            Some(any.path()),
            Some(&home.path().join("Song.prowave")),
        );
        assert_eq!(name, "Song v3 master");
        assert_eq!(folder.as_deref(), Some(own.path()));
    }

    #[test]
    fn a_project_never_bounced_takes_its_own_name_and_the_folder_of_the_last_bounce() {
        let any = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("Song.prowave");
        let (name, folder) = proposal(" Song ", None, Some(any.path()), Some(&file));
        assert_eq!(name, "Song");
        assert_eq!(folder.as_deref(), Some(any.path()));
        // A project without a name, never saved: "Bounce", as before.
        let (name, folder) = proposal("  ", None, Some(any.path()), None);
        assert_eq!(name, "Bounce");
        assert_eq!(folder.as_deref(), Some(any.path()));
    }

    #[test]
    fn nothing_remembered_is_the_projects_name_in_its_files_folder() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("Song.prowave");
        let (name, folder) = proposal("Song", None, None, Some(&file));
        assert_eq!(name, "Song");
        assert_eq!(folder.as_deref(), Some(home.path()));
        assert_eq!(proposal("Song", None, None, None), ("Song".into(), None));
    }

    #[test]
    fn a_folder_that_is_gone_is_passed_over() {
        let any = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("Song.prowave");
        let gone = home.path().join("no such folder");
        let last = target(&gone, "Song master");
        // The project's folder is gone: its name stays, in the folder of the last bounce.
        let (name, folder) = proposal("Song", Some(&last), Some(any.path()), Some(&file));
        assert_eq!(name, "Song master");
        assert_eq!(folder.as_deref(), Some(any.path()));
        // Both are gone: the folder of the project's file, as before.
        let (_, folder) = proposal("Song", Some(&last), Some(&gone), Some(&file));
        assert_eq!(folder.as_deref(), Some(home.path()));
        let (name, folder) = proposal("Song", None, Some(&gone), Some(&file));
        assert_eq!(name, "Song");
        assert_eq!(folder.as_deref(), Some(home.path()));
        // Nothing is left: no folder, and no error.
        assert_eq!(proposal("Song", None, Some(&gone), None).1, None);
    }

    #[test]
    fn a_bounced_file_is_remembered_by_folder_and_name() {
        let mut p = Project::demo();
        assert_eq!(p.last_bounce, None);
        remember(&mut p, Path::new("/Volumes/Mixes/2026/Song v2.aiff"));
        assert_eq!(
            p.last_bounce,
            Some(target(Path::new("/Volumes/Mixes/2026"), "Song v2"))
        );
        // A path that names no file changes nothing.
        remember(&mut p, Path::new("/"));
        assert_eq!(p.last_bounce.as_ref().unwrap().name, "Song v2");
    }

    #[test]
    fn the_folder_of_the_last_bounce_goes_through_its_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prowave").join("last-bounce-folder");
        assert_eq!(read_folder(&file), None, "no file yet");
        write_folder(&file, Path::new("/Volumes/Mixes/2026")).unwrap();
        assert_eq!(
            read_folder(&file),
            Some(PathBuf::from("/Volumes/Mixes/2026"))
        );
        std::fs::write(&file, "\n").unwrap();
        assert_eq!(read_folder(&file), None, "an empty file holds no folder");
    }

    #[test]
    fn the_last_bounce_is_kept_in_the_project_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("song.prowave");
        let mut p = Project::demo();
        remember(&mut p, &dir.path().join("Song v2.wav"));
        let (doc, media) = project_io::to_doc(&p);
        prowave_project::save(&file, &doc, &media).unwrap();
        let loaded = prowave_project::load(&file, &dir.path().join("media")).unwrap();
        assert_eq!(
            loaded.last_bounce,
            Some(BounceTargetDoc {
                folder: dir.path().to_string_lossy().into_owned(),
                name: "Song v2".into(),
            })
        );
        let ctx = egui::Context::default();
        let (q, _) = project_io::from_doc(&loaded, &dir.path().join("media"), &ctx);
        assert_eq!(q.last_bounce, p.last_bounce);
        let (name, folder) = proposal(&q.name, q.last_bounce.as_ref(), None, Some(&file));
        assert_eq!(name, "Song v2");
        assert_eq!(folder.as_deref(), Some(dir.path()));
    }

    #[test]
    fn a_project_file_without_a_last_bounce_opens_and_writes_none() {
        let p = Project::demo();
        let doc = project_io::to_doc(&p).0;
        let json = serde_json::to_string(&doc).unwrap();
        assert!(!json.contains("last_bounce"), "nothing is written for none");
        let old: prowave_project::ProjectDoc = serde_json::from_str(&json).unwrap();
        assert_eq!(old.last_bounce, None);
        // A file that holds no usable name or folder is as one that holds none.
        for (folder, name) in [("", "Song"), ("/Mixes", ""), ("/Mixes", "..")] {
            let doc = BounceTargetDoc {
                folder: folder.into(),
                name: name.into(),
            };
            assert_eq!(Target::from_doc(&doc), None, "{folder:?} {name:?}");
        }
        let doc = BounceTargetDoc {
            folder: "/Mixes".into(),
            name: "../../Song".into(),
        };
        assert_eq!(Target::from_doc(&doc).unwrap().name, "Song");
    }

    #[test]
    fn a_bounce_is_not_an_unsaved_change_and_undo_leaves_what_it_remembered() {
        let mut p = Project::demo();
        let saved = content(&p);
        let mut h = crate::undo::History::new(&p);
        p.tempo += 1.0;
        assert!(h.record(&p));
        let edited = content(&p);
        remember(&mut p, Path::new("/Volumes/Mixes/Song.wav"));
        assert_eq!(content(&p), edited, "the bounce is no edit");
        assert!(!h.record(&p), "and no Undo step");
        assert!(h.undo(&mut p));
        assert_eq!(content(&p), saved);
        assert!(p.last_bounce.is_some(), "Undo leaves it");
    }
}
