//! Universal musical parameter auto-ranker for hardware controllers (Komplete Kontrol A49 and
//! additional multi-knob MIDI controllers).
//!
//! Produces deterministic 8-slot pages (`Page 1 = slots 1..8`, `Page 2 = slots 9..16`, ...) for
//! any Audio Unit, VST 3, or built-in native instrument/effect:
//! - Filters out non-musical housekeeping parameters (bypass, MIDI learn, GUI zoom, etc.).
//! - Tier 0: Saved per-plugin overrides in `<config_dir>/controller-maps/<sanitized-id>.json`.
//! - Tier 1: Curated `Macro 1..8` / `Quick Control 1..8` when a plug-in exposes them.
//! - Tier 2: Category-aware 8-role musical ranking (Instrument, Reverb, Delay, Compressor, EQ,
//!   Distortion, Modulation, Generic FX), preferring continuous top-level controls over toggles
//!   and deep voice indices.
//! - Tier 3: Plug-in-declared fallback filling remaining slots on Page 1 and all Pages 2..N.

use std::collections::HashSet;
use std::path::PathBuf;

/// Number of controls per hardware page (matches Komplete Kontrol A49's 8 encoders).
pub const PAGE_SIZE: usize = 8;

/// Format-independent description of a controllable plug-in parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSpec {
    /// AU parameter ID, VST 3 parameter index, or native parameter index.
    pub key: u32,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// Discrete steps between `min` and `max` (0 = continuous).
    pub steps: u32,
}

impl ParamSpec {
    #[cfg(target_os = "macos")]
    pub fn from_host(p: &prowave_engine::plugin_handle::HostParam) -> Self {
        Self {
            key: p.key,
            name: p.name.clone(),
            min: p.min,
            max: p.max,
            default: p.default,
            steps: p.steps,
        }
    }

    pub fn from_native(info: &prowave_engine::NativeFxInfo) -> Vec<Self> {
        info.params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let steps = if !p.choices.is_empty() {
                    p.choices.len().saturating_sub(1) as u32
                } else {
                    0
                };
                Self {
                    key: i as u32,
                    name: p.name.to_string(),
                    min: p.min,
                    max: p.max,
                    default: p.default,
                    steps,
                }
            })
            .collect()
    }

    pub fn is_toggle(&self) -> bool {
        self.steps == 1
    }

    /// Converts a raw value in `min..=max` to normalized `0..=1`.
    pub fn to_norm(&self, value: f32) -> f32 {
        let span = self.max - self.min;
        if span.abs() < 1e-9 || !value.is_finite() {
            return 0.0;
        }
        ((value - self.min) / span).clamp(0.0, 1.0)
    }

    /// Converts a normalized `0..=1` value back into `min..=max`, snapping stepped params.
    pub fn denormalize(&self, norm: f32) -> f32 {
        let n = norm.clamp(0.0, 1.0);
        let n = if self.steps > 0 {
            (n * self.steps as f32).round() / self.steps as f32
        } else {
            n
        };
        self.min + (self.max - self.min) * n
    }
}

/// Musical category used by Tier 2 role matching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    Instrument,
    Reverb,
    Delay,
    Compressor,
    Eq,
    Distortion,
    Modulation,
    GenericFx,
}

/// Ranked 8-control pages for a plug-in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RankedPages {
    pub pages: Vec<Vec<ParamSpec>>,
}

impl RankedPages {
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page(&self, idx: usize) -> &[ParamSpec] {
        self.pages.get(idx).map_or(&[], Vec::as_slice)
    }

    /// Looks up a zero-based global slot across all pages (0..7 = Page 1, 8..15 = Page 2, ...),
    /// so additional MIDI controllers can address slots beyond the A49's 8 knobs simultaneously.
    pub fn slot(&self, global_slot: usize) -> Option<&ParamSpec> {
        let page = global_slot / PAGE_SIZE;
        let idx = global_slot % PAGE_SIZE;
        self.pages.get(page)?.get(idx)
    }

    /// Total number of ranked slots across all pages.
    pub fn slot_count(&self) -> usize {
        self.pages.iter().map(Vec::len).sum()
    }
}

/// Sanitizes a plug-in ID (`au:aumu:...` or `vst3:...`) into a safe filename stem.
pub fn sanitize_plugin_id(plugin_id: &str) -> String {
    let mut out = String::with_capacity(plugin_id.len());
    for ch in plugin_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Directory storing per-plugin controller override JSON files (`controller-maps/`).
pub fn maps_dir() -> Option<PathBuf> {
    crate::recent_files::config_dir().map(|d| d.join("controller-maps"))
}

/// Path of the override file for `plugin_id`.
pub fn override_path(plugin_id: &str) -> Option<PathBuf> {
    maps_dir().map(|d| d.join(format!("{}.json", sanitize_plugin_id(plugin_id))))
}

/// Loads saved parameter key order for `plugin_id` from disk, if present.
pub fn load_plugin_override(plugin_id: &str) -> Option<Vec<u32>> {
    if cfg!(test) {
        return None;
    }
    let path = override_path(plugin_id)?;
    let text = std::fs::read_to_string(path).ok()?;
    parse_override_json(&text)
}

/// Parses a per-plugin override JSON (`{"slots": [key0, key1, ...]}`).
pub fn parse_override_json(text: &str) -> Option<Vec<u32>> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let arr = v.get("slots")?.as_array()?;
    let keys: Vec<u32> = arr
        .iter()
        .filter_map(|x| x.as_u64().and_then(|n| u32::try_from(n).ok()))
        .collect();
    (!keys.is_empty()).then_some(keys)
}

/// Serializes a per-plugin override JSON.
pub fn encode_override_json(plugin_id: &str, plugin_name: &str, keys: &[u32]) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert(
        "plugin_id".into(),
        serde_json::Value::String(plugin_id.into()),
    );
    obj.insert(
        "plugin_name".into(),
        serde_json::Value::String(plugin_name.into()),
    );
    obj.insert(
        "slots".into(),
        serde_json::Value::Array(
            keys.iter()
                .map(|k| serde_json::Value::Number((*k).into()))
                .collect(),
        ),
    );
    serde_json::to_string_pretty(&serde_json::Value::Object(obj)).unwrap_or_default()
}

/// Saves a per-plugin override JSON to `<config_dir>/controller-maps/<id>.json`.
#[allow(dead_code)]
pub fn save_plugin_override(plugin_id: &str, plugin_name: &str, keys: &[u32]) -> bool {
    if cfg!(test) {
        return false;
    }
    let Some(path) = override_path(plugin_id) else {
        return false;
    };
    let Some(dir) = path.parent() else {
        return false;
    };
    let body = encode_override_json(plugin_id, plugin_name, keys);
    std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(path, body))
        .is_ok()
}

/// Whether `name` is a non-musical / housekeeping parameter that should not consume Page 1 slots.
pub fn is_noise_param(name: &str) -> bool {
    let low = name.trim().to_lowercase();
    if low.is_empty() {
        return true;
    }
    const SUBSTRINGS: &[&str] = &[
        "bypass",
        "midi learn",
        "midi cc",
        "midi channel",
        "midi ch",
        "program change",
        "oversampl",
        "gui zoom",
        "ui zoom",
        "ui scale",
        "window size",
        "skin",
        "version",
        "panic",
        "unused",
        "reserved",
        "telemetry",
        "license",
        "author",
        "debug",
    ];
    if SUBSTRINGS.iter().any(|s| low.contains(s)) {
        return true;
    }
    // Token-level matches avoid accidentally dropping musical params like "Active Filter" or "Cutoff".
    let tokens: Vec<&str> = low
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    // Single-word or leading housekeeping tokens.
    const EXACT_NOISE: &[&str] = &[
        "bypass", "enable", "enabled", "active", "midi", "learn", "program", "preset", "channel",
        "quality", "zoom", "gui", "ui", "reset",
    ];
    if tokens.len() == 1 && EXACT_NOISE.contains(&tokens[0]) {
        return true;
    }
    const ALWAYS_NOISE_TOKEN: &[&str] = &[
        "bypass", "midi", "learn", "program", "preset", "zoom", "gui", "skin", "reset", "panic",
        "unused", "reserved",
    ];
    if tokens.iter().any(|t| ALWAYS_NOISE_TOKEN.contains(t)) {
        return true;
    }
    // Trailing "enable" / "enabled" / "active" / "channel" / "quality" / "ui" (e.g. "OSC 1 Enable", "HQ Quality").
    if let Some(&last) = tokens.last() {
        if matches!(
            last,
            "enable" | "enabled" | "active" | "channel" | "quality" | "ui"
        ) {
            return true;
        }
    }
    false
}

/// Infers the musical category of a plug-in from its name, role, and parameter list.
pub fn classify(plugin_name: &str, is_instrument: bool, params: &[ParamSpec]) -> PluginKind {
    if is_instrument {
        return PluginKind::Instrument;
    }
    let low = plugin_name.to_lowercase();
    if contains_any(
        &low,
        &[
            "reverb",
            "verb",
            "room",
            "hall",
            "plate",
            "spring",
            "shimmer",
            "space designer",
            "convolver",
            "valhalla",
            "dep-5",
            "dep5",
            "reflecticon",
            "lexicon",
            "bricasti",
        ],
    ) {
        return PluginKind::Reverb;
    }
    if contains_any(
        &low,
        &[
            "delay",
            "echo",
            "tape",
            "dub",
            "ping pong",
            "echoboy",
            "timeless",
            "repeater",
        ],
    ) {
        return PluginKind::Delay;
    }
    if contains_any(
        &low,
        &[
            "comp",
            "limit",
            "maxim",
            "press",
            "clip",
            "dynam",
            "gate",
            "transient",
            "ott",
            "1176",
            "la-2a",
            "la2a",
            "pro-c",
            "pro-l",
            "pro-mb",
            "leveler",
        ],
    ) {
        return PluginKind::Compressor;
    }
    if contains_any(
        &low,
        &[
            " eq", "eq ", "eq-", "equal", "pro-q", "pultec", "filter", "tilt", "shelf", "lowpass",
            "highpass", "bandpass", "vulcan",
        ],
    ) || low == "eq"
        || low.ends_with("eq")
    {
        return PluginKind::Eq;
    }
    if contains_any(
        &low,
        &[
            "dist",
            "drive",
            "sat",
            "fuzz",
            "crush",
            "overdrive",
            "amp",
            "decapitator",
            "tube",
            "fold",
            "bit",
            "dirt",
            "trash",
            "thermal",
            "soft clipper",
        ],
    ) {
        return PluginKind::Distortion;
    }
    if contains_any(
        &low,
        &[
            "chorus",
            "flang",
            "phas",
            "trem",
            "vibrato",
            "rotary",
            "leslie",
            "dimension",
            "ensemble",
            "auto-pan",
            "panman",
            "ring mod",
            "triplex",
        ],
    ) {
        return PluginKind::Modulation;
    }

    // Fallback: inspect parameter names when plugin name is opaque.
    let mut has_thresh = false;
    let mut has_ratio = false;
    let mut has_decay = false;
    let mut has_predelay_or_size = false;
    let mut has_feedback = false;
    let mut has_delay_time = false;
    for p in params {
        let n = p.name.to_lowercase();
        if n.contains("thresh") {
            has_thresh = true;
        }
        if n.contains("ratio") {
            has_ratio = true;
        }
        if n.contains("decay") || n.contains("rt60") {
            has_decay = true;
        }
        if n.contains("predelay") || n.contains("pre-delay") || n.contains("room size") {
            has_predelay_or_size = true;
        }
        if n.contains("feedback") {
            has_feedback = true;
        }
        if n.contains("delay time") || n == "delay" {
            has_delay_time = true;
        }
    }
    if has_thresh && has_ratio {
        PluginKind::Compressor
    } else if has_decay && has_predelay_or_size {
        PluginKind::Reverb
    } else if has_delay_time && has_feedback {
        PluginKind::Delay
    } else {
        PluginKind::GenericFx
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Detects Tier 1 curated Macro / Quick Control index (1..=8), if `name` is one.
fn macro_slot_number(name: &str) -> Option<usize> {
    let low = name.trim().to_lowercase();
    for prefix in [
        "macro",
        "quick control",
        "quick ctrl",
        "smart control",
        "perf",
        "knob",
        "assign",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let trimmed = rest.trim_start_matches([' ', '#', '-', '_', ':', '.']);
            // Must be just a number 1..=8 (not "Macro 1 Dest" or "Macro 1 Amount" unless exact).
            if let Ok(n) = trimmed.parse::<usize>() {
                if (1..=PAGE_SIZE).contains(&n) {
                    return Some(n);
                }
            }
        }
    }
    None
}

struct Role {
    keywords: &'static [(&'static str, i32)],
    avoid: &'static [&'static str],
}

fn roles_for(kind: PluginKind) -> &'static [Role] {
    match kind {
        PluginKind::Instrument => &[
            Role {
                keywords: &[
                    ("filter cutoff", 140),
                    ("cutoff", 130),
                    ("lpf", 110),
                    ("filter freq", 120),
                    ("brightness", 95),
                    ("tone", 90),
                    ("timbre", 85),
                    ("freq", 70),
                    ("filter", 60),
                ],
                avoid: &["lfo", "pitch", "hp", "highpass", "high pass", "keytrack"],
            },
            Role {
                keywords: &[
                    ("resonance", 140),
                    ("reso", 130),
                    ("emphasis", 110),
                    ("filter q", 110),
                    ("filter drive", 100),
                    ("drive", 95),
                    ("saturation", 85),
                    ("harmonics", 80),
                    ("fold", 75),
                ],
                avoid: &["lfo"],
            },
            Role {
                keywords: &[
                    ("filter env", 130),
                    ("env amt", 130),
                    ("env amount", 130),
                    ("env depth", 125),
                    ("wt pos", 125),
                    ("wavetable", 120),
                    ("morph", 115),
                    ("shape", 100),
                    ("pulse width", 95),
                    ("pw", 85),
                    ("fm", 85),
                    ("mod depth", 80),
                    ("color", 75),
                    ("position", 70),
                ],
                avoid: &["attack", "decay", "sustain", "release"],
            },
            Role {
                keywords: &[
                    ("amp attack", 140),
                    ("env attack", 130),
                    ("attack", 120),
                    ("atk", 100),
                ],
                avoid: &["lfo", "pitch"],
            },
            Role {
                keywords: &[
                    ("amp decay", 135),
                    ("env decay", 125),
                    ("decay", 115),
                    ("amp sustain", 110),
                    ("sustain", 105),
                    ("dec", 85),
                    ("sus", 80),
                ],
                avoid: &["reverb", "delay", "lfo"],
            },
            Role {
                keywords: &[
                    ("amp release", 140),
                    ("env release", 130),
                    ("release", 120),
                    ("rel", 95),
                ],
                avoid: &["lfo", "comp"],
            },
            Role {
                keywords: &[
                    ("lfo rate", 125),
                    ("lfo amount", 120),
                    ("lfo depth", 120),
                    ("detune", 115),
                    ("glide", 110),
                    ("portamento", 110),
                    ("unison", 105),
                    ("vibrato", 100),
                    ("chorus", 90),
                    ("spread", 85),
                    ("width", 80),
                    ("lfo", 75),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("master volume", 140),
                    ("master level", 135),
                    ("master gain", 130),
                    ("output volume", 130),
                    ("output gain", 125),
                    ("output", 115),
                    ("volume", 115),
                    ("level", 100),
                    ("gain", 95),
                    ("mix", 90),
                    ("wet", 80),
                ],
                avoid: &["osc 2", "osc 3", "sub", "noise", "fx"],
            },
        ],
        PluginKind::Reverb => &[
            Role {
                keywords: &[
                    ("decay", 140),
                    ("reverb time", 135),
                    ("rt60", 130),
                    ("time", 110),
                    ("length", 100),
                    ("tail", 95),
                ],
                avoid: &["pre"],
            },
            Role {
                keywords: &[
                    ("mix", 140),
                    ("dry/wet", 135),
                    ("wet", 120),
                    ("blend", 110),
                    ("balance", 100),
                    ("effect level", 95),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("pre-delay", 140),
                    ("predelay", 140),
                    ("pre delay", 140),
                    ("delay", 90),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("room size", 140),
                    ("size", 130),
                    ("space", 120),
                    ("room", 110),
                    ("diffusion", 105),
                    ("density", 100),
                    ("depth", 90),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("damping", 140),
                    ("damp", 135),
                    ("high cut", 130),
                    ("hi cut", 125),
                    ("lowpass", 115),
                    ("high freq", 105),
                    ("tone", 95),
                    ("brightness", 95),
                    ("rolloff", 90),
                ],
                avoid: &["low cut", "lo cut"],
            },
            Role {
                keywords: &[
                    ("low cut", 140),
                    ("lo cut", 135),
                    ("highpass", 125),
                    ("high pass", 125),
                    ("low damp", 110),
                    ("bass", 100),
                    ("hp", 85),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("mod depth", 135),
                    ("mod rate", 130),
                    ("modulation", 125),
                    ("chorus", 110),
                    ("shimmer", 110),
                    ("spin", 100),
                    ("warp", 95),
                    ("mod", 90),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("output", 130),
                    ("width", 120),
                    ("stereo", 110),
                    ("gain", 100),
                    ("level", 95),
                    ("volume", 90),
                ],
                avoid: &["input"],
            },
        ],
        PluginKind::Delay => &[
            Role {
                keywords: &[
                    ("delay time", 140),
                    ("time", 125),
                    ("delay", 115),
                    ("sync", 100),
                    ("rate", 90),
                ],
                avoid: &["pre", "mod"],
            },
            Role {
                keywords: &[
                    ("feedback", 140),
                    ("regen", 125),
                    ("repeat", 115),
                    ("fb", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("mix", 140),
                    ("dry/wet", 135),
                    ("wet", 120),
                    ("blend", 110),
                    ("balance", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("high cut", 140),
                    ("hi cut", 130),
                    ("lowpass", 125),
                    ("cutoff", 115),
                    ("tone", 110),
                    ("damp", 105),
                    ("filter", 95),
                ],
                avoid: &["low cut"],
            },
            Role {
                keywords: &[
                    ("low cut", 140),
                    ("lo cut", 130),
                    ("highpass", 125),
                    ("bass", 100),
                    ("hp", 85),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("flutter", 130),
                    ("wow", 125),
                    ("mod depth", 125),
                    ("mod rate", 120),
                    ("modulation", 115),
                    ("drift", 105),
                    ("chorus", 100),
                    ("mod", 95),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("width", 130),
                    ("ping", 125),
                    ("spread", 120),
                    ("offset", 110),
                    ("pan", 105),
                    ("stereo", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("drive", 125),
                    ("saturation", 120),
                    ("output", 115),
                    ("gain", 100),
                    ("level", 95),
                    ("grit", 90),
                ],
                avoid: &["input"],
            },
        ],
        PluginKind::Compressor => &[
            Role {
                keywords: &[
                    ("threshold", 145),
                    ("thresh", 140),
                    ("ceiling", 125),
                    ("ceil", 120),
                    ("limit", 105),
                ],
                avoid: &["gate"],
            },
            Role {
                keywords: &[
                    ("ratio", 145),
                    ("amount", 120),
                    ("depth", 115),
                    ("compress", 110),
                    ("slope", 105),
                    ("drive", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[("attack", 140), ("atk", 120)],
                avoid: &["gate"],
            },
            Role {
                keywords: &[
                    ("release", 140),
                    ("rel", 120),
                    ("recovery", 110),
                    ("hold", 90),
                ],
                avoid: &["gate"],
            },
            Role {
                keywords: &[
                    ("makeup", 140),
                    ("output gain", 135),
                    ("output", 125),
                    ("post gain", 120),
                    ("gain", 105),
                    ("level", 95),
                ],
                avoid: &["input", "pre", "gate", "reduction"],
            },
            Role {
                keywords: &[
                    ("mix", 140),
                    ("dry/wet", 135),
                    ("parallel", 125),
                    ("wet", 115),
                    ("blend", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("knee", 140),
                    ("sidechain", 120),
                    ("sc hp", 115),
                    ("punch", 110),
                    ("shape", 100),
                    ("ahead", 95),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("input gain", 130),
                    ("input", 120),
                    ("pre gain", 115),
                    ("saturation", 110),
                    ("drive", 105),
                    ("ceiling", 100),
                    ("clip", 95),
                ],
                avoid: &["output"],
            },
        ],
        PluginKind::Eq => &[
            Role {
                keywords: &[
                    ("low gain", 140),
                    ("band 1 gain", 135),
                    ("lf gain", 135),
                    ("low shelf", 125),
                    ("bass", 115),
                    ("sub", 105),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("low freq", 140),
                    ("band 1 freq", 135),
                    ("lf freq", 135),
                    ("low cut", 120),
                    ("highpass", 115),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("mid gain", 140),
                    ("band 2 gain", 135),
                    ("band 3 gain", 130),
                    ("mf gain", 135),
                    ("presence", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("mid freq", 140),
                    ("band 2 freq", 135),
                    ("band 3 freq", 130),
                    ("mf freq", 135),
                    ("cutoff", 115),
                    ("freq", 95),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("mid q", 140),
                    ("band 2 q", 130),
                    ("resonance", 125),
                    ("bandwidth", 120),
                    ("q", 100),
                    ("width", 90),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("high gain", 140),
                    ("band 4 gain", 135),
                    ("hf gain", 135),
                    ("high shelf", 125),
                    ("treble", 115),
                    ("air", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("high freq", 140),
                    ("band 4 freq", 135),
                    ("hf freq", 135),
                    ("high cut", 120),
                    ("lowpass", 115),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("output", 140),
                    ("gain", 110),
                    ("level", 105),
                    ("scale", 100),
                    ("mix", 95),
                    ("drive", 90),
                ],
                avoid: &["input"],
            },
        ],
        PluginKind::Distortion => &[
            Role {
                keywords: &[
                    ("drive", 145),
                    ("distortion", 140),
                    ("saturation", 135),
                    ("pre", 120),
                    ("gain", 115),
                    ("amount", 110),
                    ("fuzz", 110),
                    ("input", 100),
                ],
                avoid: &["output", "post"],
            },
            Role {
                keywords: &[
                    ("tone", 140),
                    ("cutoff", 130),
                    ("filter", 120),
                    ("tilt", 115),
                    ("brightness", 110),
                    ("color", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[("mix", 140), ("dry/wet", 135), ("wet", 120), ("blend", 110)],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("bias", 130),
                    ("shape", 125),
                    ("asymm", 120),
                    ("sym", 115),
                    ("fold", 115),
                    ("punish", 115),
                    ("threshold", 110),
                    ("curve", 105),
                    ("mode", 95),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("low cut", 130),
                    ("bass", 120),
                    ("thump", 115),
                    ("low", 105),
                    ("sub", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("high cut", 130),
                    ("treble", 120),
                    ("presence", 115),
                    ("high", 105),
                    ("air", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("crush", 130),
                    ("bit", 125),
                    ("downsample", 120),
                    ("sag", 120),
                    ("rectify", 115),
                    ("dynamics", 105),
                    ("comp", 95),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("output", 140),
                    ("post", 130),
                    ("level", 115),
                    ("volume", 110),
                    ("trim", 105),
                    ("ceiling", 100),
                ],
                avoid: &["input", "pre"],
            },
        ],
        PluginKind::Modulation => &[
            Role {
                keywords: &[
                    ("rate", 140),
                    ("speed", 135),
                    ("lfo", 125),
                    ("freq", 115),
                    ("tempo", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("depth", 140),
                    ("amount", 130),
                    ("intensity", 125),
                    ("width", 115),
                    ("mod", 105),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[("mix", 140), ("dry/wet", 135), ("wet", 120), ("blend", 110)],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("feedback", 140),
                    ("resonance", 130),
                    ("regen", 120),
                    ("color", 105),
                    ("q", 95),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("delay", 130),
                    ("center", 125),
                    ("phase", 120),
                    ("offset", 115),
                    ("manual", 110),
                    ("sweep", 105),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("tone", 135),
                    ("cutoff", 130),
                    ("filter", 120),
                    ("high cut", 115),
                    ("low cut", 110),
                    ("damp", 105),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("stereo", 130),
                    ("spread", 125),
                    ("voices", 120),
                    ("stages", 115),
                    ("poles", 110),
                    ("pan", 105),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("output", 135),
                    ("gain", 115),
                    ("level", 110),
                    ("drive", 105),
                    ("warmth", 100),
                ],
                avoid: &["input"],
            },
        ],
        PluginKind::GenericFx => &[
            Role {
                keywords: &[
                    ("mix", 140),
                    ("dry/wet", 135),
                    ("wet", 125),
                    ("amount", 120),
                    ("depth", 115),
                    ("blend", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("cutoff", 135),
                    ("freq", 125),
                    ("tone", 120),
                    ("filter", 115),
                    ("brightness", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("drive", 130),
                    ("resonance", 125),
                    ("feedback", 125),
                    ("saturation", 120),
                    ("intensity", 115),
                    ("gain", 100),
                ],
                avoid: &["output"],
            },
            Role {
                keywords: &[
                    ("time", 130),
                    ("rate", 125),
                    ("decay", 125),
                    ("speed", 120),
                    ("size", 115),
                    ("delay", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("attack", 130),
                    ("threshold", 125),
                    ("predelay", 120),
                    ("shape", 115),
                    ("punch", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("release", 130),
                    ("ratio", 125),
                    ("damping", 120),
                    ("sustain", 115),
                    ("high cut", 110),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("width", 130),
                    ("mod", 120),
                    ("spread", 115),
                    ("pan", 110),
                    ("stereo", 105),
                    ("low cut", 100),
                ],
                avoid: &[],
            },
            Role {
                keywords: &[
                    ("output", 140),
                    ("level", 120),
                    ("volume", 115),
                    ("master", 115),
                    ("post", 110),
                    ("trim", 100),
                ],
                avoid: &["input"],
            },
        ],
    }
}

/// Scores how well parameter `p` matches `role`. Higher = better; `None` = no match.
fn score_role(p: &ParamSpec, role: &Role) -> Option<i32> {
    let low = p.name.to_lowercase();
    if role.avoid.iter().any(|a| low.contains(a)) {
        return None;
    }
    let mut best: Option<i32> = None;
    for &(kw, weight) in role.keywords {
        let matched = if kw.len() <= 2 {
            // Short keywords ("q", "pw", "fm", "fb", "hp") require token boundaries.
            low.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|t| t == kw)
        } else {
            low.contains(kw)
        };
        if matched {
            let mut s = weight;
            if low == kw {
                s += 25;
            }
            best = Some(best.map_or(s, |b| b.max(s)));
        }
    }
    let mut score = best?;
    // Prefer continuous controls over binary on/off toggles.
    if p.is_toggle() {
        score -= 70;
    } else if p.steps > 0 && p.steps <= 4 {
        score -= 20;
    }
    // Prefer concise top-level names over deeply nested voice/layer parameters.
    let word_count = low.split_whitespace().count() as i32;
    score -= (word_count - 2).max(0) * 6;
    // Prefer primary unit (1, A, Main, Global, Master) over secondary voices (2, 3, 4, B, C, D).
    if contains_any(
        &low,
        &[
            "osc 2", "osc 3", "osc 4", "osc2", "osc3", "osc4", "op 2", "op 3", "op 4", "op 5",
            "op 6", "voice 2", "voice 3", "voice 4", "layer 2", "layer 3", "filter 2", "filter b",
            "band 5", "band 6", "band 7", "band 8",
        ],
    ) {
        score -= 35;
    } else if contains_any(
        &low,
        &["main", "master", "global", "osc 1", "filter 1", "filter a"],
    ) {
        score += 10;
    }
    Some(score)
}

/// Ranks `params` into 8-slot pages using saved disk overrides (if any), Macros, category roles,
/// and plug-in-declared fallback.
pub fn rank_params(
    plugin_id: &str,
    plugin_name: &str,
    is_instrument: bool,
    params: &[ParamSpec],
) -> RankedPages {
    let saved = load_plugin_override(plugin_id);
    rank_params_with_override(plugin_name, is_instrument, params, saved.as_deref())
}

/// Pure, deterministic ranking entry point (testable without disk I/O).
pub fn rank_params_with_override(
    plugin_name: &str,
    is_instrument: bool,
    params: &[ParamSpec],
    override_keys: Option<&[u32]>,
) -> RankedPages {
    if params.is_empty() {
        return RankedPages::default();
    }

    let mut ordered: Vec<ParamSpec> = Vec::with_capacity(params.len());
    let mut used: HashSet<u32> = HashSet::with_capacity(params.len());

    // Tier 0: Saved per-plugin override slots come first verbatim.
    if let Some(keys) = override_keys {
        for &key in keys {
            if let Some(p) = params.iter().find(|p| p.key == key) {
                if used.insert(p.key) {
                    ordered.push(p.clone());
                }
            }
        }
    }

    // Separate musical vs housekeeping parameters.
    let musical: Vec<&ParamSpec> = params
        .iter()
        .filter(|p| !used.contains(&p.key) && !is_noise_param(&p.name))
        .collect();

    // Tier 1: If the plugin exposes 4+ Macro / Quick Controls and we haven't filled Page 1 yet,
    // place them cleanly in order (Macro 1..8) on Page 1.
    if ordered.len() < PAGE_SIZE {
        let mut macros: Vec<(usize, &ParamSpec)> = musical
            .iter()
            .filter_map(|&p| Some((macro_slot_number(&p.name)?, p)))
            .collect();
        macros.sort_by_key(|(n, _)| *n);
        macros.dedup_by_key(|(n, _)| *n);
        if macros.len() >= 4 {
            for (_, p) in macros {
                if ordered.len() >= PAGE_SIZE {
                    break;
                }
                if used.insert(p.key) {
                    ordered.push(p.clone());
                }
            }
        }
    }

    // Tier 2: Category-aware 8-role musical ranking to populate Page 1 (slots up to 8).
    if ordered.len() < PAGE_SIZE {
        let kind = classify(plugin_name, is_instrument, params);
        let roles = roles_for(kind);
        for role in roles {
            if ordered.len() >= PAGE_SIZE {
                break;
            }
            let best = musical
                .iter()
                .enumerate()
                .filter(|(_, p)| !used.contains(&p.key))
                .filter_map(|(idx, p)| Some((score_role(p, role)?, idx, *p)))
                .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
            if let Some((_, _, p)) = best {
                if used.insert(p.key) {
                    ordered.push(p.clone());
                }
            }
        }
    }

    // Tier 3: Fill remaining slots on Page 1 and all Pages 2..N in plugin-declared order,
    // preferring continuous controls first on Page 1 before toggles.
    if ordered.len() < PAGE_SIZE {
        for p in &musical {
            if ordered.len() >= PAGE_SIZE {
                break;
            }
            if !p.is_toggle() && used.insert(p.key) {
                ordered.push((*p).clone());
            }
        }
    }
    for p in &musical {
        if used.insert(p.key) {
            ordered.push((*p).clone());
        }
    }

    // If every single parameter was classified as noise, still expose them rather than an empty map.
    if ordered.is_empty() {
        ordered.extend(params.iter().cloned());
    }

    let pages = ordered
        .chunks(PAGE_SIZE)
        .map(|chunk| chunk.to_vec())
        .collect();
    RankedPages { pages }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(key: u32, name: &str) -> ParamSpec {
        ParamSpec {
            key,
            name: name.into(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            steps: 0,
        }
    }

    fn toggle(key: u32, name: &str) -> ParamSpec {
        ParamSpec {
            key,
            name: name.into(),
            min: 0.0,
            max: 1.0,
            default: 0.0,
            steps: 1,
        }
    }

    #[test]
    fn filters_housekeeping_noise_without_dropping_musical_params() {
        assert!(is_noise_param("Bypass"));
        assert!(is_noise_param("Filter Bypass"));
        assert!(is_noise_param("MIDI Learn"));
        assert!(is_noise_param("GUI Zoom"));
        assert!(is_noise_param("Oversampling"));
        assert!(is_noise_param("Osc 1 Enable"));
        assert!(is_noise_param("Preset"));
        assert!(is_noise_param("Unused 4"));

        assert!(!is_noise_param("Filter Cutoff"));
        assert!(!is_noise_param("Resonance"));
        assert!(!is_noise_param("Amp Attack"));
        assert!(!is_noise_param("Mix"));
        assert!(!is_noise_param("Output Gain"));
    }

    #[test]
    fn synth_page_one_picks_eight_core_musical_controls() {
        let params = vec![
            toggle(0, "Bypass"),
            p(1, "MIDI Learn"),
            p(2, "GUI Zoom"),
            p(3, "Osc 2 Detune"),
            p(4, "Osc 1 Wave Shape"),
            p(5, "Filter 1 Cutoff"),
            p(6, "Filter 1 Resonance"),
            p(7, "Filter Env Amount"),
            p(8, "Amp Attack"),
            p(9, "Amp Decay"),
            p(10, "Amp Release"),
            p(11, "LFO Rate"),
            p(12, "Master Volume"),
            p(13, "Chorus Mix"),
            p(14, "Osc 3 Pitch"),
        ];
        let ranked = rank_params_with_override("u-he: Diva", true, &params, None);
        assert_eq!(ranked.page_count(), 2);
        let page1: Vec<&str> = ranked.page(0).iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            page1,
            vec![
                "Filter 1 Cutoff",
                "Filter 1 Resonance",
                "Filter Env Amount",
                "Amp Attack",
                "Amp Decay",
                "Amp Release",
                "LFO Rate",
                "Master Volume",
            ]
        );
        // Remaining musical params land on Page 2; noise params are excluded.
        let page2: Vec<&str> = ranked.page(1).iter().map(|x| x.name.as_str()).collect();
        assert!(page2.contains(&"Osc 2 Detune"));
        assert!(page2.contains(&"Osc 1 Wave Shape"));
        assert!(!page2.contains(&"Bypass"));
        assert!(!page2.contains(&"MIDI Learn"));
    }

    #[test]
    fn serum_style_macros_take_tier_one() {
        let params = vec![
            p(10, "Osc A Level"),
            p(11, "Filter Cutoff"),
            p(100, "Macro 4"),
            p(101, "Macro 1"),
            p(102, "Macro 2"),
            p(103, "Macro 3"),
            p(104, "Macro 5"),
            p(105, "Macro 6"),
            p(106, "Macro 7"),
            p(107, "Macro 8"),
            p(12, "Master Vol"),
        ];
        let ranked = rank_params_with_override("Xfer Records: Serum", true, &params, None);
        let page1: Vec<&str> = ranked.page(0).iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            page1,
            vec![
                "Macro 1", "Macro 2", "Macro 3", "Macro 4", "Macro 5", "Macro 6", "Macro 7",
                "Macro 8"
            ]
        );
        // Extra controllers addressing slot 8+ seamlessly reach Page 2!
        assert!(ranked.slot(8).is_some());
    }

    #[test]
    fn reverb_and_compressor_get_category_specific_page_one() {
        let verb = vec![
            toggle(0, "Bypass"),
            p(1, "Mod Depth"),
            p(2, "Low Cut"),
            p(3, "High Cut"),
            p(4, "Pre-Delay"),
            p(5, "Room Size"),
            p(6, "Mix"),
            p(7, "Decay"),
            p(8, "Output"),
        ];
        let r = rank_params_with_override("Valhalla: VintageVerb", false, &verb, None);
        let p1: Vec<&str> = r.page(0).iter().map(|x| x.name.as_str()).collect();
        assert_eq!(p1[0], "Decay");
        assert_eq!(p1[1], "Mix");
        assert_eq!(p1[2], "Pre-Delay");
        assert_eq!(p1[3], "Room Size");

        let comp = vec![
            p(1, "Makeup"),
            p(2, "Release"),
            p(3, "Attack"),
            p(4, "Ratio"),
            p(5, "Threshold"),
            p(6, "Mix"),
            p(7, "Knee"),
            p(8, "Input Gain"),
        ];
        let c = rank_params_with_override("FabFilter: Pro-C 2", false, &comp, None);
        let c1: Vec<&str> = c.page(0).iter().map(|x| x.name.as_str()).collect();
        assert_eq!(c1[0], "Threshold");
        assert_eq!(c1[1], "Ratio");
        assert_eq!(c1[2], "Attack");
        assert_eq!(c1[3], "Release");
        assert_eq!(c1[4], "Makeup");
    }

    #[test]
    fn tier_zero_override_takes_priority_and_roundtrips_json() {
        let params = vec![
            p(1, "Cutoff"),
            p(2, "Resonance"),
            p(3, "Custom Magic"),
            p(4, "Warp"),
        ];
        let json = encode_override_json("au:aumu:test:test", "Test Synth", &[3, 4]);
        let keys = parse_override_json(&json).expect("valid json");
        assert_eq!(keys, vec![3, 4]);

        let ranked = rank_params_with_override("Test Synth", true, &params, Some(&keys));
        let p1: Vec<u32> = ranked.page(0).iter().map(|x| x.key).collect();
        assert_eq!(&p1[..2], &[3, 4]);
        assert_eq!(p1.len(), 4);
    }

    #[test]
    fn eq_classification_and_ranking() {
        let params = vec![
            p(1, "Low Gain"),
            p(2, "Low Freq"),
            p(3, "Mid Gain"),
            p(4, "Mid Freq"),
            p(5, "Mid Q"),
            p(6, "High Gain"),
            p(7, "High Freq"),
            p(8, "Output"),
        ];
        assert_eq!(
            classify("FabFilter: Pro-Q 3", false, &params),
            PluginKind::Eq
        );
        let r = rank_params_with_override("FabFilter: Pro-Q 3", false, &params, None);
        assert_eq!(r.page(0).len(), 8);
        assert_eq!(r.page(0)[0].name, "Low Gain");
        assert_eq!(r.page(0)[7].name, "Output");
    }
}
