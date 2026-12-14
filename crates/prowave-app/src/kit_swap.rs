//! One drum swapped for the same drum of another kit: which kits a channel's Other Kits menu
//! (and `kits.samples_of_class`) lists, in what order, and each one's samples of the channel's
//! drum class. The kits come from the library's index and their files from the kept listings
//! ([`kit_library::open_kept`]): no kit's folder is read here while listings can be kept.
use crate::kit_classify::DrumClass;
use crate::kit_library::{self, Index, KitEntry};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The most kits a menu lists.
pub const MAX_KITS: usize = 400;
/// The most kits beside the rack's own (in its folder's folder) that go first: a folder with
/// more kits than this is a whole source, not a pack of kits that belong together.
pub const MAX_SIBLINGS: usize = 24;
/// The most letters of a kit's name a menu line shows.
pub const NAME_CHARS: usize = 48;

/// One kit's samples of one drum class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassKit {
    /// The kit's folder.
    pub path: String,
    pub source: String,
    pub name: String,
    /// Its place in the kit list (from 1), when the list names it.
    pub rank: Option<u32>,
    /// (name, file), in the kit's order.
    pub samples: Vec<(String, PathBuf)>,
}

/// What [`of_class`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub kits: Vec<ClassKit>,
    /// Kits passed over because their files have not been read and kept yet.
    pub unread: usize,
}

/// The kits a swap looks through, best first, without the rack's own kit (`current`, its
/// folder): the kits in the same folder as the rack's (when they are at most
/// [`MAX_SIBLINGS`]), then the kit list's kits in its order when `use_list` and the index
/// has any of them; without them the favourites, the kits `BEST.md` ranks, and every other
/// kit as the index has them. The second value: the kit list was used.
pub fn kits_in_order(
    index: &Index,
    favorites: &HashSet<String>,
    use_list: bool,
    current: Option<&Path>,
) -> (Vec<KitEntry>, bool) {
    let current_text = current.map(|c| c.to_string_lossy().into_owned());
    let mut all: Vec<&KitEntry> = Vec::new();
    if let Some(parent) = current.and_then(Path::parent) {
        let beside: Vec<&KitEntry> = index
            .kits
            .iter()
            .filter(|k| !k.is_pool() && Path::new(&k.path).parent() == Some(parent))
            .filter(|k| Some(&k.path) != current_text.as_ref())
            .collect();
        if beside.len() <= MAX_SIBLINGS {
            all.extend(beside);
        }
    }
    let mut listed: Vec<&KitEntry> = if use_list {
        index.kits.iter().filter(|k| k.list.is_some()).collect()
    } else {
        Vec::new()
    };
    let from_list = !listed.is_empty();
    if from_list {
        listed.sort_by_key(|k| k.list.map(|l| l.0));
        all.extend(listed);
    } else {
        all.extend(index.kits.iter().filter(|k| favorites.contains(&k.path)));
        let mut best: Vec<&KitEntry> = index.kits.iter().filter(|k| k.best.is_some()).collect();
        best.sort_by_key(|k| k.best);
        all.extend(best);
        all.extend(index.kits.iter());
    }
    // Each kit once, at its first place; the rack's own kit not at all.
    let mut seen: HashSet<&str> = current_text.as_deref().into_iter().collect();
    let out = all
        .into_iter()
        .filter(|k| seen.insert(k.path.as_str()))
        .cloned()
        .collect();
    (out, from_list)
}

/// Of `kits`, in their order, those that have samples of `class`, each with those samples: at
/// most `max` kits. A kit whose files are not kept in `dir` yet is passed over and counted
/// (see [`kit_library::open_kept`]). Given up when `stop` is set.
pub fn of_class(
    dir: Option<&Path>,
    kits: &[KitEntry],
    class: DrumClass,
    max: usize,
    stop: &AtomicBool,
) -> Found {
    let mut found = Found::default();
    for entry in kits {
        if found.kits.len() >= max || stop.load(Ordering::Relaxed) {
            break;
        }
        let Some(kit) = kit_library::open_kept(dir, entry, stop) else {
            found.unread += 1;
            continue;
        };
        let samples: Vec<(String, PathBuf)> = kit
            .samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.class == class)
            .map(|(i, s)| (s.name.clone(), kit.path_of(i)))
            .collect();
        if !samples.is_empty() {
            found.kits.push(ClassKit {
                path: entry.path.clone(),
                source: entry.source.clone(),
                name: entry.name.clone(),
                rank: entry.list.map(|l| l.0),
                samples,
            });
        }
    }
    found
}

/// `name` for a menu line: cut to [`NAME_CHARS`] letters, with "…" when it was longer.
pub fn menu_name(name: &str) -> String {
    if name.chars().count() <= NAME_CHARS {
        return name.to_string();
    }
    let mut out: String = name.chars().take(NAME_CHARS - 1).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::kit_files;
    use crate::kit_library::{KitList, RootInfo};

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("prowave-kitswap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A library folder with kits of empty files (a listing needs names only), and its index.
    fn library(name: &str, kits: &[(&str, &[&str])]) -> (PathBuf, Index) {
        let root = temp(name);
        let root_text = root.to_string_lossy().into_owned();
        let mut raw = Vec::new();
        for (kit, files) in kits {
            let dir = root.join(kit);
            for f in *files {
                let file = dir.join(f);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, b"").unwrap();
            }
            let (source, kit_name) = kit.split_once('/').unwrap();
            let kit_name = kit_name.rsplit('/').next().unwrap();
            raw.push(KitEntry::new(
                &root_text,
                dir.to_string_lossy().into_owned(),
                source,
                kit_name,
            ));
        }
        let roots = vec![RootInfo {
            path: root_text,
            present: true,
            kits: 0,
        }];
        (root, Index::of(raw, roots))
    }

    fn names(kits: &[KitEntry]) -> Vec<&str> {
        kits.iter().map(|k| k.name.as_str()).collect()
    }

    const KITS: [(&str, &[&str]); 5] = [
        ("Machines/808", &["BD.wav", "CP.wav", "SD.wav"]),
        ("Machines/909", &["Kick.wav", "Clap 1.wav", "Clap 2.wav"]),
        ("Machines/Linn", &["kick.wav", "snare.wav"]),
        ("Packs/Trap", &["clap.wav", "hat.wav"]),
        ("Packs/Soul", &["Kick A.wav", "Clap soft.wav"]),
    ];

    #[test]
    fn a_clap_channel_is_offered_the_claps_of_the_other_kits_only() {
        let (root, index) = library("claps", &KITS);
        let current = root.join("Machines/808");
        let (order, from_list) =
            kits_in_order(&index, &HashSet::new(), true, Some(current.as_path()));
        assert!(!from_list, "no kit list: the library's index");
        // The kits beside the rack's first, then the rest; never the rack's own kit.
        assert_eq!(names(&order), ["909", "Linn", "Soul", "Trap"]);
        let stop = AtomicBool::new(false);
        let found = of_class(None, &order, DrumClass::Clap, MAX_KITS, &stop);
        assert_eq!(found.unread, 0);
        let got: Vec<(&str, Vec<&str>)> = found
            .kits
            .iter()
            .map(|k| {
                (
                    k.name.as_str(),
                    k.samples.iter().map(|s| s.0.as_str()).collect(),
                )
            })
            .collect();
        // Linn has no clap: it is not listed. Every file listed is a clap.
        assert_eq!(
            got,
            [
                ("909", vec!["Clap 1", "Clap 2"]),
                ("Soul", vec!["Clap soft"]),
                ("Trap", vec!["clap"]),
            ]
        );
        assert_eq!(
            found.kits[0].samples[0].1,
            root.join("Machines/909/Clap 1.wav")
        );
        // A kick channel gets kicks, of the same kits.
        let kicks = of_class(None, &order, DrumClass::Kick, MAX_KITS, &stop);
        let got: Vec<&str> = kicks.kits.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(got, ["909", "Linn", "Soul"]);
        // The most kits asked for, and no more.
        let two = of_class(None, &order, DrumClass::Clap, 2, &stop);
        assert_eq!(two.kits.len(), 2);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_kit_list_decides_which_kits_and_their_order() {
        let (root, mut index) = library("list", &KITS);
        let list = KitList::parse(
            "rank\tpath\ttype\n1\tPacks/Trap\tTrap\n2\tMachines/909\tDrum machines\n3\tMachines/808\tDrum machines\n",
            "best.tsv",
        )
        .unwrap();
        index.apply_list(Some(&list));
        // The rack's kit is in Packs: Soul is beside it and goes first, then the list's kits
        // in rank order. Linn is not in the list.
        let current = root.join("Packs/Trap");
        let (order, from_list) =
            kits_in_order(&index, &HashSet::new(), true, Some(current.as_path()));
        assert!(from_list);
        assert_eq!(names(&order), ["Soul", "909", "808"]);
        let found = of_class(
            None,
            &order,
            DrumClass::Clap,
            MAX_KITS,
            &AtomicBool::new(false),
        );
        assert_eq!(found.kits[1].rank, Some(2));
        assert_eq!(found.kits[0].rank, None);
        // The list switched off: every kit, the favourites first.
        let favorites: HashSet<String> = [root.join("Packs/Soul").to_string_lossy().into_owned()]
            .into_iter()
            .collect();
        let (order, from_list) = kits_in_order(&index, &favorites, false, None);
        assert!(!from_list);
        assert_eq!(names(&order), ["Soul", "808", "909", "Linn", "Trap"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_folder_of_many_kits_is_not_a_pack_of_siblings() {
        let files: &[&str] = &["clap.wav"];
        let kits: Vec<(String, &[&str])> = (0..MAX_SIBLINGS + 2)
            .map(|i| (format!("Source/Kit {i:02}"), files))
            .collect();
        let kits: Vec<(&str, &[&str])> = kits.iter().map(|(k, f)| (k.as_str(), *f)).collect();
        let (root, mut index) = library("many", &kits);
        let list = KitList::parse("path\nSource/Kit 05\n", "best.tsv").unwrap();
        index.apply_list(Some(&list));
        let current = root.join("Source/Kit 00");
        let (order, _) = kits_in_order(&index, &HashSet::new(), true, Some(current.as_path()));
        assert_eq!(names(&order), ["Kit 05"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_kept_listings_are_read_when_there_is_a_place_to_keep_them() {
        let (root, index) = library("kept", &KITS);
        let data = temp("kept-data");
        let (order, _) = kits_in_order(&index, &HashSet::new(), true, None);
        let stop = AtomicBool::new(false);
        // Nothing kept yet: no kit's folder is read, every kit is counted as not read.
        let found = of_class(Some(&data), &order, DrumClass::Clap, MAX_KITS, &stop);
        assert!(found.kits.is_empty());
        assert_eq!(found.unread, 5);
        // One kit's listing kept: that kit is found from it.
        let kit = root.join("Machines/909");
        let listing = kit_files::list_kit_until(&kit, &stop);
        kit_library::save_listing(&data, &kit.to_string_lossy(), &listing).unwrap();
        let found = of_class(Some(&data), &order, DrumClass::Clap, MAX_KITS, &stop);
        assert_eq!(found.unread, 4);
        assert_eq!(found.kits.len(), 1);
        assert_eq!(found.kits[0].samples.len(), 2);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn long_kit_names_are_cut_for_the_menu() {
        assert_eq!(menu_name("Best Of OZ"), "Best Of OZ");
        let long = "Earth, Wind & Fire Kit (119 Drums, loops and fills) [Disco Funk] [l1k5e5]";
        let cut = menu_name(long);
        assert!(cut.chars().count() <= NAME_CHARS && cut.chars().count() > NAME_CHARS - 3);
        assert!(cut.ends_with('…') && long.starts_with(cut.trim_end_matches('…')));
        assert_eq!(menu_name("ᴏᴢ ᴀɴᴅ ʙᴇᴀᴢʏ"), "ᴏᴢ ᴀɴᴅ ʙᴇᴀᴢʏ");
    }
}
