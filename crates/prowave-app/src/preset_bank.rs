//! Unified preset bank across Audio Units (factory presets + `.aupreset` files), VST 3
//! (`IUnitInfo` program lists + `.vstpreset` files), and built-in native plug-ins.
//!
//! Shared by both the hardware controller layer (Komplete Kontrol A49 Preset Up/Down & 4D
//! encoder) and Pro Wave's rack-unit Preset LCD (`plugin_unit.rs`).

use std::path::{Path, PathBuf};

/// Where a preset comes from and how it is loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetSource {
    /// AU `kAudioUnitProperty_FactoryPresets` number or VST 3 `IUnitInfo` program index.
    PluginFactory(i32),
    /// Disk preset file (`.aupreset` or `.vstpreset`).
    DiskFile(PathBuf),
}

/// One preset in a plug-in's unified preset bank.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetEntry {
    pub name: String,
    pub category: String,
    pub source: PresetSource,
}

/// Cached list of all presets for one plug-in instance.
#[derive(Clone, Debug, Default)]
pub struct PresetBank {
    #[allow(dead_code)]
    pub plugin_key: String,
    pub entries: Vec<PresetEntry>,
    pub current_index: Option<usize>,
}

/// Caps directory walking so giant sample libraries never stall the UI thread.
const MAX_DISK_PRESETS: usize = 4096;
const MAX_WALK_DEPTH: usize = 4;

impl PresetBank {
    /// Builds a unified preset bank from plug-in factory presets plus macOS disk preset folders.
    pub fn build(
        plugin_key: &str,
        plugin_name: &str,
        format: &str,
        factory: Vec<(i32, String)>,
        current_factory: Option<i32>,
    ) -> Self {
        let mut entries: Vec<PresetEntry> = Vec::new();
        let mut current_index = None;
        let (maker, plug) = split_maker_name(plugin_name);

        for (num, name) in factory {
            let clean = if name.trim().is_empty() {
                format!("Preset {}", num + 1)
            } else {
                name
            };
            if current_factory == Some(num) {
                current_index = Some(entries.len());
            }
            let category = "Factory";
            entries.push(PresetEntry {
                category: category.into(),
                name: clean,
                source: PresetSource::PluginFactory(num),
            });
        }

        let disk = scan_disk_presets(maker, plug, format);
        entries.extend(disk);

        Self {
            plugin_key: plugin_key.into(),
            entries,
            current_index,
        }
    }

    /// Builds a preset bank directly from a directory (useful for unit tests).
    #[cfg(test)]
    pub fn from_dir_for_test(dir: &Path, ext: &str) -> Self {
        let mut entries = Vec::new();
        walk_presets(dir, dir, ext, 0, &mut entries);
        entries.sort_by(|a, b| {
            a.category
                .to_lowercase()
                .cmp(&b.category.to_lowercase())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Self {
            plugin_key: "test".into(),
            entries,
            current_index: None,
        }
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn current(&self) -> Option<&PresetEntry> {
        self.current_index.and_then(|i| self.entries.get(i))
    }

    /// The rack and controller can scan disk presets at different times. Only
    /// follow a choice for this instance, and match the file or program number.
    #[cfg(any(target_os = "macos", test))]
    pub fn follow_choice(&mut self, other: &Self) {
        let Some(choice) = other.current() else {
            return;
        };
        if self.plugin_key != other.plugin_key || self.current() == Some(choice) {
            return;
        }
        if let Some(index) = self.entries.iter().position(|e| e.source == choice.source) {
            self.current_index = Some(index);
        }
    }

    pub fn next_index(&self, delta: i32) -> Option<usize> {
        self.next_in_list(delta)
    }

    /// Browser mode walks the complete list, including one-sound instruments.
    pub fn next_in_list(&self, delta: i32) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let len = self.entries.len() as i32;
        let base = match self.current_index {
            Some(i) => i as i32,
            None => {
                if delta >= 0 {
                    -1
                } else {
                    0
                }
            }
        };
        Some((base + delta).rem_euclid(len) as usize)
    }

    /// Loads preset `index` into `handle` and updates `current_index` on success.
    #[cfg(target_os = "macos")]
    pub fn load_index(
        &mut self,
        index: usize,
        handle: &prowave_engine::plugin_handle::PluginHandle,
    ) -> Option<&PresetEntry> {
        let source = self.entries.get(index)?.source.clone();
        let ok = match source {
            PresetSource::PluginFactory(num) => handle.set_preset(num),
            PresetSource::DiskFile(path) => handle.load_preset_file(&path),
        };
        if ok {
            self.current_index = Some(index);
            self.entries.get(index)
        } else {
            None
        }
    }

    /// Steps by `delta` (`-1` previous, `+1` next) with wrap-around and loads it into `handle`.
    #[cfg(target_os = "macos")]
    #[allow(dead_code)]
    pub fn step(
        &mut self,
        delta: i32,
        handle: &prowave_engine::plugin_handle::PluginHandle,
    ) -> Option<&PresetEntry> {
        let idx = self.next_index(delta)?;
        self.load_index(idx, handle)
    }
}

/// Splits `"Maker: Plugin Name"` into `("Maker", "Plugin Name")`.
fn split_maker_name(full: &str) -> (&str, &str) {
    match full.split_once(": ") {
        Some((maker, name)) => (maker.trim(), name.trim()),
        None => ("", full.trim()),
    }
}

/// Scans standard macOS AU / VST 3 preset directories for `maker` + `plug`.
fn scan_disk_presets(maker: &str, plug: &str, format: &str) -> Vec<PresetEntry> {
    if plug.is_empty() {
        return Vec::new();
    }
    let ext = match format {
        "AU" => "aupreset",
        "VST3" => "vstpreset",
        _ => return Vec::new(),
    };

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join("Library/Audio/Presets"));
        if format == "VST3" {
            roots.push(home.join("Documents/VST3 Presets"));
        }
    }
    roots.push(PathBuf::from("/Library/Audio/Presets"));

    let mut found: Vec<PresetEntry> = Vec::new();
    let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let dirs = matching_plugin_dirs(&root, maker, plug);
        for dir in dirs {
            walk_presets_dedup(&dir, &dir, ext, 0, &mut seen_paths, &mut found);
            if found.len() >= MAX_DISK_PRESETS {
                break;
            }
        }
        if found.len() >= MAX_DISK_PRESETS {
            break;
        }
    }

    found.sort_by(|a, b| {
        a.category
            .to_lowercase()
            .cmp(&b.category.to_lowercase())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    found
}

/// Finds preset folders under `root` matching `<Maker>/<Plugin>` or `<Plugin>` (case-insensitive).
fn matching_plugin_dirs(root: &Path, maker: &str, plug: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let plug_norm = norm_folder(plug);
    let maker_norm = norm_folder(maker);

    // Direct exact match: root/<maker>/<plug>
    if !maker.is_empty() {
        let direct = root.join(maker).join(plug);
        if direct.is_dir() {
            out.push(direct);
            return out;
        }
    }
    let direct_no_maker = root.join(plug);
    if direct_no_maker.is_dir() {
        out.push(direct_no_maker);
    }

    // Case-insensitive search one level down for maker, then plugin.
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().to_string();
        let dir_norm = norm_folder(&dir_name);
        if !maker_norm.is_empty()
            && (dir_norm == maker_norm
                || dir_norm.contains(&maker_norm)
                || maker_norm.contains(&dir_norm))
        {
            if let Ok(sub) = std::fs::read_dir(&p) {
                for sub_entry in sub.flatten() {
                    let sp = sub_entry.path();
                    if !sp.is_dir() {
                        continue;
                    }
                    let sub_name = sub_entry.file_name().to_string_lossy().to_string();
                    let sub_norm = norm_folder(&sub_name);
                    if sub_norm == plug_norm && !out.contains(&sp) {
                        out.push(sp);
                    }
                }
            }
        } else if dir_norm == plug_norm && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn norm_folder(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
fn walk_presets(base: &Path, dir: &Path, ext: &str, depth: usize, out: &mut Vec<PresetEntry>) {
    let mut seen = std::collections::HashSet::new();
    walk_presets_dedup(base, dir, ext, depth, &mut seen, out);
}

fn walk_presets_dedup(
    base: &Path,
    dir: &Path,
    ext: &str,
    depth: usize,
    seen: &mut std::collections::HashSet<PathBuf>,
    out: &mut Vec<PresetEntry>,
) {
    if depth > MAX_WALK_DEPTH || out.len() >= MAX_DISK_PRESETS {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= MAX_DISK_PRESETS {
            break;
        }
        let path = entry.path();
        if path.is_dir() {
            walk_presets_dedup(base, &path, ext, depth + 1, seen, out);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            && seen.insert(path.clone())
        {
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let category = path
                .parent()
                .and_then(|p| p.strip_prefix(base).ok())
                .map(|rel| rel.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "User".into());
            out.push(PresetEntry {
                name,
                category,
                source: PresetSource::DiskFile(path),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_index_wraps_forward_and_backward() {
        let bank = PresetBank::build(
            "k",
            "",
            "",
            vec![(0, "A".into()), (1, "B".into()), (2, "C".into())],
            None,
        );
        assert_eq!(bank.next_index(1), Some(0));
        assert_eq!(bank.next_index(-1), Some(2));
        let mut bank = bank;
        bank.current_index = Some(2);
        assert_eq!(bank.next_index(1), Some(0));
        assert_eq!(bank.next_index(-1), Some(1));
    }

    #[test]
    fn hardware_steps_from_the_rack_choice_only_on_the_same_slot() {
        let mut controller =
            PresetBank::build("1", "", "", vec![(2, "B".into()), (1, "A".into())], Some(2));
        let mut rack =
            PresetBank::build("1", "", "", vec![(1, "A".into()), (2, "B".into())], Some(1));
        controller.follow_choice(&rack);
        assert_eq!(controller.current_index, Some(1));
        assert_eq!(controller.next_index(1), Some(0));
        rack.plugin_key = "2".into();
        rack.current_index = Some(1);
        controller.follow_choice(&rack);
        assert_eq!(controller.current_index, Some(1));
    }

    #[test]
    fn scans_disk_preset_subfolders_sorted() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join("Pads")).expect("mkdir");
        std::fs::create_dir_all(tmp.path().join("Bass")).expect("mkdir");
        std::fs::write(tmp.path().join("Pads/Warm Pad.aupreset"), b"x").expect("write");
        std::fs::write(tmp.path().join("Bass/Sub 808.aupreset"), b"x").expect("write");
        std::fs::write(tmp.path().join("Init.aupreset"), b"x").expect("write");
        std::fs::write(tmp.path().join("ignore.txt"), b"x").expect("write");

        let bank = PresetBank::from_dir_for_test(tmp.path(), "aupreset");
        let names: Vec<(&str, &str)> = bank
            .entries
            .iter()
            .map(|e| (e.category.as_str(), e.name.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![("Bass", "Sub 808"), ("Pads", "Warm Pad"), ("User", "Init")]
        );
    }
}
