//! Universal multi-controller hardware auto-mapper for Pro Wave.
//!
//! Coordinates:
//! - **Komplete Kontrol A49** (direct USB HID for OLED, LEDs, buttons, 4D encoder, and relative
//!   knobs, PLUS seamless CoreMIDI CC `14..21` / `22..29` / `102..109` / `110..117` fallback)
//!   controlling one page of eight ranked slots at a time.
//! - **Additional MIDI hardware controllers** (built-in layouts for Akai MIDIMix,
//!   Novation Launch Control XL, Korg nanoKONTROL2, Midi Fighter Twister, Arturia BeatStep,
//!   Behringer BCR2000, Faderfox, APC40, X-Touch, plus generic auto-discovery of non-performance
//!   CCs and persistent `controllers.json` overrides) simultaneously controlling ranked slots
//!   `9..16`, `17..24`, ... on the same active plug-in.
//! - **Performance CC guarantee**: Pitch Bend, Aftertouch, Mod Wheel (`CC 1`), Breath (`CC 2`),
//!   Foot (`CC 4`), Volume (`CC 7`), Pan (`CC 10`), Expression (`CC 11`), Sustain (`CC 64`),
//!   Portamento (`CC 65`), Sostenuto (`CC 66`), Soft (`CC 67`), Legato (`CC 68`), and Channel
//!   Mode (`CC 120..=127`) are NEVER intercepted and always reach the armed instrument via
//!   `Command::LiveControl`.

use crate::a49_hid::{A49Button, A49Event, A49Hid, A49LedFlags, OledScreen};
use crate::model::Project;
use crate::param_rank::{self, ParamSpec, RankedPages, PAGE_SIZE};
use crate::plugins::{PluginHost, PluginSlot};
use crate::preset_bank::PresetBank;
use crate::recorder::LiveNote;
use crate::undo::UndoCmd;
use crate::UiState;
use std::collections::HashMap;
use std::path::PathBuf;

/// Returns `true` for standard MIDI performance CCs that must ALWAYS pass through to the armed
/// instrument and must NEVER be stolen by parameter auto-mapping.
pub fn is_performance_cc(cc: u8) -> bool {
    matches!(
        cc,
        1 | 2 | 4 | 7 | 10 | 11 | 64 | 65 | 66 | 67 | 68 | 120..=127
    )
}

/// Whether `port` is a Native Instruments Komplete Kontrol A-series / M32 MIDI port.
pub fn is_a49_port(port: &str) -> bool {
    let low = port.to_lowercase();
    low.contains("komplete kontrol a") || low.contains("komplete kontrol m32")
}

/// Maps an A49 MIDI-mode knob CC (`14..=21`, `22..=29`, `102..=109`, `110..=117`) to knob `0..8`.
pub fn a49_midi_knob_index(cc: u8) -> Option<usize> {
    match cc {
        14..=21 => Some((cc - 14) as usize),
        22..=29 => Some((cc - 22) as usize),
        102..=109 => Some((cc - 102) as usize),
        110..=117 => Some((cc - 110) as usize),
        _ => None,
    }
}

/// Persistent or built-in configuration for one additional MIDI hardware controller port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerProfile {
    /// Port name (exact or case-insensitive substring).
    pub port: String,
    /// First ranked parameter slot this controller addresses (0 = A49 Page 1, 8 = Page 2, ...).
    pub base_slot_offset: usize,
    /// Ordered MIDI CC numbers bound to `base_slot_offset + 0`, `base_slot_offset + 1`, ...
    pub ccs: Vec<u8>,
    /// Whether incoming CC values are 2's-complement relative (`1..63` +, `65..127` -).
    pub relative: bool,
}

/// Result of matching an incoming MIDI CC against the multi-controller registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CcBinding {
    /// If `true`, this came from A49's 8 knobs and follows the active A49 `page` offset.
    pub follows_a49_page: bool,
    /// Knob index within A49's page (`0..8`) or absolute global ranked slot (`8..`).
    pub slot: usize,
    /// Raw MIDI CC value `0..=127`.
    pub val: u8,
    /// Whether `val` is a 2's-complement relative delta.
    pub relative: bool,
}

/// Path to `<config_dir>/controller-maps/controllers.json`.
pub fn controllers_config_path() -> Option<PathBuf> {
    param_rank::maps_dir().map(|d| d.join("controllers.json"))
}

/// Parses `controllers.json` into a list of user-defined [`ControllerProfile`]s.
pub fn parse_controllers_json(text: &str) -> Vec<ControllerProfile> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(arr) = root.get("controllers").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(port) = item.get("port").and_then(|v| v.as_str()) else {
            continue;
        };
        if port.trim().is_empty() {
            continue;
        }
        let base_slot_offset = item
            .get("base_slot_offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(PAGE_SIZE as u64) as usize;
        let relative = item
            .get("relative")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ccs: Vec<u8> = item
            .get("ccs")
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|n| n.as_u64().and_then(|x| u8::try_from(x).ok()))
                    .filter(|&cc| cc <= 127 && !is_performance_cc(cc))
                    .collect()
            })
            .unwrap_or_default();
        if !ccs.is_empty() {
            out.push(ControllerProfile {
                port: port.to_string(),
                base_slot_offset,
                ccs,
                relative,
            });
        }
    }
    out
}

/// Built-in non-performance CC layouts for popular multi-knob MIDI hardware controllers.
fn builtin_profile(port: &str, assigned_offset: usize) -> Option<ControllerProfile> {
    let low = port.to_lowercase();
    if low.contains("midimix") || low.contains("midi mix") {
        let mut ccs: Vec<u8> = (16..=31).collect();
        ccs.extend(46..=61);
        return Some(ControllerProfile {
            port: port.into(),
            base_slot_offset: assigned_offset,
            ccs,
            relative: false,
        });
    }
    if low.contains("launch control") || low.contains("launchcontrol") {
        let mut ccs: Vec<u8> = (13..=20).collect();
        ccs.extend(29..=36);
        ccs.extend(49..=56);
        ccs.extend(77..=84);
        return Some(ControllerProfile {
            port: port.into(),
            base_slot_offset: assigned_offset,
            ccs,
            relative: false,
        });
    }
    if low.contains("nanokontrol") {
        let mut ccs: Vec<u8> = (16..=23).collect();
        ccs.extend(24..=31);
        return Some(ControllerProfile {
            port: port.into(),
            base_slot_offset: assigned_offset,
            ccs,
            relative: false,
        });
    }
    if low.contains("twister") {
        let ccs: Vec<u8> = (12..=43).filter(|&c| !is_performance_cc(c)).collect();
        return Some(ControllerProfile {
            port: port.into(),
            base_slot_offset: assigned_offset,
            ccs,
            relative: false,
        });
    }
    if low.contains("bcr2000")
        || low.contains("beatstep")
        || low.contains("faderfox")
        || low.contains("apc40")
        || low.contains("x-touch")
        || low.contains("xtouch")
    {
        let mut ccs: Vec<u8> = (14..=31).collect();
        ccs.extend(102..=119);
        return Some(ControllerProfile {
            port: port.into(),
            base_slot_offset: assigned_offset,
            ccs,
            relative: false,
        });
    }
    None
}

/// Whether `cc` is an undefined / general-purpose CC safe to auto-discover on unknown controller
/// ports (never steals standard performance CCs or standard synth sound controllers 70..79).
fn is_autodiscover_knob_cc(cc: u8) -> bool {
    !is_performance_cc(cc) && matches!(cc, 3 | 9 | 12..=31 | 102..=119)
}

/// Hardware synthesizers, drum machines, samplers, and hardware FX units whose MIDI CCs represent
/// instrument/hardware controls and must NEVER be stolen by generic knob-box auto-discovery.
pub fn is_hardware_instrument_port(port: &str) -> bool {
    let low = port.to_lowercase();
    const HARDWARE_INSTRUMENTS: &[&str] = &[
        "subsequent",
        "moog",
        "muse",
        "poly d",
        "reface",
        "rd-9",
        "rd-8",
        "rd-78",
        "s2400",
        "sp-404",
        "sp404",
        "op-1",
        "op1",
        "ep-136",
        "ep136",
        "orchid",
        "blooper",
        "chase bliss",
        "midihub",
        "prophet",
        "sequential",
        "oberheim",
        "elektron",
        "roland",
        "korg",
        "nord",
        "virus",
        "hydrasynth",
        "minilogue",
        "monologue",
        "prologue",
        "juno",
        "jupiter",
        "tr-",
        "tb-",
        "sh-",
        "digitakt",
        "digitone",
        "syntakt",
        "octatrack",
        "mpc",
        "deluge",
        "microfreak",
        "minifreak",
        "polybrute",
        "matrixbrute",
        "sub 37",
        "sub37",
        "matriarch",
        "grandmother",
        "dfam",
        "mother-32",
        "rev2",
        "take 5",
        "teenage engineering",
        "yamaha",
        "casio",
        "kurzweil",
        "waldorf",
        "dave smith",
        "deepmind",
        "td-3",
        "crave",
        "neutron",
    ];
    HARDWARE_INSTRUMENTS.iter().any(|k| low.contains(k))
}

/// Whether `port` is explicitly wired in `p` as a track's MIDI input, an External MIDI hardware
/// destination, or the project's dedicated MIDI keyboard input.
fn is_routed_instrument_port(p: &Project, port: &str) -> bool {
    if p.midi_in_port.as_deref() == Some(port) {
        return true;
    }
    p.tracks.iter().any(|t| {
        t.midi_io.in_port.as_deref() == Some(port)
            || t.midi_port.as_deref() == Some(port)
            || t.midi_io.outs.iter().any(|o| o.port == port)
    })
}

/// Tracks configured, built-in, and auto-discovered MIDI controller ports and resolves
/// `(port, channel, cc)` -> ranked parameter slot.
#[derive(Default)]
pub struct ControllerRegistry {
    /// Profiles loaded from `<config_dir>/controller-maps/controllers.json`.
    user_profiles: Vec<ControllerProfile>,
    /// Active runtime profiles keyed by exact MIDI port name.
    port_profiles: HashMap<String, ControllerProfile>,
    /// Dynamically discovered `(channel, cc)` bindings per unknown port.
    dynamic_ccs: HashMap<String, (usize, Vec<(u8, u8)>)>,
    /// Next non-overlapping slot offset (`8`, `16`, `24`, ...) for additional controllers.
    next_offset: usize,
}

impl ControllerRegistry {
    pub fn load() -> Self {
        let user_profiles = if cfg!(test) {
            Vec::new()
        } else {
            controllers_config_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| parse_controllers_json(&t))
                .unwrap_or_default()
        };
        let mut next_offset = PAGE_SIZE;
        for prof in &user_profiles {
            let end = prof.base_slot_offset + prof.ccs.len().div_ceil(PAGE_SIZE) * PAGE_SIZE;
            next_offset = next_offset.max(end);
        }
        Self {
            user_profiles,
            port_profiles: HashMap::new(),
            dynamic_ccs: HashMap::new(),
            next_offset,
        }
    }

    #[cfg(test)]
    pub fn with_profiles(user_profiles: Vec<ControllerProfile>) -> Self {
        let mut next_offset = PAGE_SIZE;
        for prof in &user_profiles {
            let end = prof.base_slot_offset + prof.ccs.len().div_ceil(PAGE_SIZE) * PAGE_SIZE;
            next_offset = next_offset.max(end);
        }
        Self {
            user_profiles,
            port_profiles: HashMap::new(),
            dynamic_ccs: HashMap::new(),
            next_offset,
        }
    }

    fn alloc_offset(&mut self, count: usize) -> usize {
        let off = self.next_offset.max(PAGE_SIZE);
        let span = count.max(PAGE_SIZE).div_ceil(PAGE_SIZE) * PAGE_SIZE;
        self.next_offset = off + span;
        off
    }

    /// Resolves an incoming MIDI CC event from `port` on `channel` (1..=16) for a target with
    /// `max_slots` ranked parameters. Returns `None` if the CC must pass through to recording /
    /// armed instruments untouched.
    pub fn resolve_cc_for_target(
        &mut self,
        port: &str,
        channel: u8,
        cc: u8,
        val: u8,
        allow_autodiscover: bool,
        max_slots: usize,
    ) -> Option<CcBinding> {
        if is_performance_cc(cc) || max_slots == 0 {
            return None;
        }

        // 1. Komplete Kontrol A49 / M32 owns Page 1 (slots 0..8, shifted by active page).
        if is_a49_port(port) {
            let knob = a49_midi_knob_index(cc)?;
            return Some(CcBinding {
                follows_a49_page: true,
                slot: knob,
                val,
                relative: false,
            });
        }

        // 2. User-configured profile from `controllers.json` (exact or case-insensitive match).
        let low_port = port.to_lowercase();
        if let Some(prof) = self.user_profiles.iter().find(|p| {
            p.port.eq_ignore_ascii_case(port) || low_port.contains(&p.port.to_lowercase())
        }) {
            let pos = prof.ccs.iter().position(|&c| c == cc)?;
            let slot = prof.base_slot_offset + pos;
            if slot >= max_slots {
                return None;
            }
            return Some(CcBinding {
                follows_a49_page: false,
                slot,
                val,
                relative: prof.relative,
            });
        }

        // 3. Cached or newly matched built-in dedicated knob-controller layout (MIDIMix,
        //    Launch Control XL, nanoKONTROL2, etc.) — checked before hardware-synth denylist so
        //    e.g. "Korg nanoKONTROL2" still binds cleanly.
        if !self.port_profiles.contains_key(port) {
            if let Some(mut prof) = builtin_profile(port, 0) {
                let off = self.alloc_offset(prof.ccs.len());
                prof.base_slot_offset = off;
                self.port_profiles.insert(port.to_string(), prof);
            }
        }
        if let Some(prof) = self.port_profiles.get(port) {
            let pos = prof.ccs.iter().position(|&c| c == cc)?;
            let slot = prof.base_slot_offset + pos;
            if slot >= max_slots {
                return None;
            }
            return Some(CcBinding {
                follows_a49_page: false,
                slot,
                val,
                relative: prof.relative,
            });
        }

        // 4. Generic auto-discovery for unrecognized knob boxes only: never claim hardware
        //    synths/drum machines/routed instruments, and never claim out-of-range slots.
        if allow_autodiscover && !is_hardware_instrument_port(port) && is_autodiscover_knob_cc(cc) {
            let key = (channel, cc);
            let candidate_slot = if let Some((base, list)) = self.dynamic_ccs.get(port) {
                let pos = list.iter().position(|&k| k == key).unwrap_or(list.len());
                *base + pos
            } else {
                self.next_offset.max(PAGE_SIZE)
            };
            if candidate_slot >= max_slots {
                return None;
            }
            if !self.dynamic_ccs.contains_key(port) {
                let off = self.alloc_offset(PAGE_SIZE);
                self.dynamic_ccs.insert(port.to_string(), (off, Vec::new()));
            }
            let (base, list) = self.dynamic_ccs.get_mut(port)?;
            let pos = match list.iter().position(|&k| k == key) {
                Some(i) => i,
                None => {
                    list.push(key);
                    list.len() - 1
                }
            };
            let slot = *base + pos;
            if slot >= max_slots {
                return None;
            }
            return Some(CcBinding {
                follows_a49_page: false,
                slot,
                val,
                relative: false,
            });
        }

        None
    }

    #[cfg(test)]
    pub fn resolve_cc(&mut self, port: &str, channel: u8, cc: u8, val: u8) -> Option<CcBinding> {
        self.resolve_cc_for_target(port, channel, cc, val, true, 128)
    }
}

// ---------------------------------------------------------------- Active Target & Controller Map

/// Which plug-in currently receives hardware controller edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTarget {
    /// Track index, or `usize::MAX` for Stereo Out master bus.
    pub track: usize,
    /// `0` = Instrument slot, `k + 1` = Audio FX slot `k`.
    pub slot_index: u8,
    pub uid: u64,
    pub plugin_id: String,
    pub name: String,
    pub is_instrument: bool,
    pub is_native: bool,
}

/// Top-level hardware controller manager owned by `App`.
pub struct ControllerMap {
    hid: A49Hid,
    registry: ControllerRegistry,
    target: Option<ActiveTarget>,
    /// Slot UID explicitly pinned by pressing the A49 `Plug-in` button (cleared on track change
    /// or focusing a different plug-in window).
    pinned_uid: Option<u64>,
    last_selected_track: usize,
    last_focused_uid: Option<u64>,
    /// Cached ranked parameters for `target.uid`.
    ranked_uid: Option<u64>,
    ranked: RankedPages,
    /// Active 8-knob page on the A49 (`0`-based).
    page: usize,
    /// Cached unified preset bank for `target.uid`.
    preset_uid: Option<u64>,
    presets: PresetBank,
    /// Preset browser mode on A49 OLED (toggled by `Browser` button).
    browser_mode: bool,
    browser_hover: usize,
    /// Last parameter index edited (for 4D fine-adjust when not in Browser mode).
    last_param_slot: usize,
    /// Last OLED screen requested (for change detection).
    last_screen: Option<OledScreen>,
    /// Last LED state sent.
    last_leds: Option<A49LedFlags>,
    /// Whether the Track button is currently held (Track + 4D switches tracks).
    track_held: bool,
    /// Scratch buffer for draining HID events.
    hid_events: Vec<A49Event>,
}

impl ControllerMap {
    pub fn start(ctx: Option<egui::Context>) -> Self {
        Self {
            hid: A49Hid::start(ctx),
            registry: ControllerRegistry::load(),
            target: None,
            pinned_uid: None,
            last_selected_track: usize::MAX,
            last_focused_uid: None,
            ranked_uid: None,
            ranked: RankedPages::default(),
            page: 0,
            preset_uid: None,
            presets: PresetBank::default(),
            browser_mode: false,
            browser_hover: 0,
            last_param_slot: 0,
            last_screen: None,
            last_leds: None,
            track_held: false,
            hid_events: Vec::with_capacity(64),
        }
    }

    #[cfg(test)]
    fn offline_for_test() -> Self {
        Self {
            hid: A49Hid::offline(),
            registry: ControllerRegistry::default(),
            target: None,
            pinned_uid: None,
            last_selected_track: usize::MAX,
            last_focused_uid: None,
            ranked_uid: None,
            ranked: RankedPages::default(),
            page: 0,
            preset_uid: None,
            presets: PresetBank::default(),
            browser_mode: false,
            browser_hover: 0,
            last_param_slot: 0,
            last_screen: None,
            last_leds: None,
            track_held: false,
            hid_events: Vec::new(),
        }
    }

    /// Intercepts hardware controller CCs from `events`, applying them to the active plug-in
    /// ONLY when an active plug-in target has a matching ranked slot and the edit actually
    /// succeeds. All notes, performance CCs, hardware-synth CCs, and unmapped/out-of-range CCs
    /// remain in `events` unchanged so they route normally to recording and armed instruments.
    pub fn process_midi_events(
        &mut self,
        events: &mut Vec<crate::midi_in::Event>,
        p: &mut Project,
        plugins: &mut PluginHost,
        ui: &mut UiState,
    ) {
        self.refresh_target(p, plugins, ui);
        let max_slots = if self.target.is_some() {
            self.ranked.slot_count()
        } else {
            0
        };
        let mut keep = Vec::with_capacity(events.len());
        for ev in events.drain(..) {
            if max_slots > 0 {
                if let LiveNote::Cc { cc, val } = ev.note {
                    let allow_auto = !is_routed_instrument_port(p, &ev.device);
                    if let Some(binding) = self.registry.resolve_cc_for_target(
                        &ev.device, ev.channel, cc, val, allow_auto, max_slots,
                    ) {
                        let global_slot = if binding.follows_a49_page {
                            self.page * PAGE_SIZE + binding.slot
                        } else {
                            binding.slot
                        };
                        let applied = if binding.relative {
                            let delta = decode_relative_cc(binding.val);
                            if delta != 0 {
                                self.edit_slot_relative(global_slot, delta, false, p, plugins, ui)
                            } else {
                                false
                            }
                        } else {
                            let norm = f32::from(binding.val) / 127.0;
                            self.edit_slot_absolute(global_slot, norm, p, plugins, ui)
                        };
                        if applied {
                            continue;
                        }
                    }
                }
            }
            keep.push(ev);
        }
        *events = keep;
    }

    /// Polls A49 USB HID buttons, rotary encoders, and 4D encoder, updates active target, and
    /// refreshes A49 LEDs + OLED display. Call once per UI frame.
    pub fn tick(
        &mut self,
        p: &mut Project,
        plugins: &mut PluginHost,
        ui: &mut UiState,
        ctx: &egui::Context,
    ) {
        self.refresh_target(p, plugins, ui);

        self.hid_events.clear();
        self.hid.poll(&mut self.hid_events);
        let mut drained = std::mem::take(&mut self.hid_events);

        for ev in drained.drain(..) {
            match ev {
                A49Event::Connected(true) => {
                    self.last_screen = None;
                    self.last_leds = None;
                    self.show_target_overview();
                    ctx.request_repaint();
                }
                A49Event::Connected(false) => {
                    self.last_screen = None;
                    self.last_leds = None;
                    self.track_held = false;
                }
                A49Event::KnobDelta { knob, delta, shift } => {
                    let global_slot = self.page * PAGE_SIZE + knob;
                    self.edit_slot_relative(global_slot, delta, shift, p, plugins, ui);
                }
                A49Event::Encoder4D { delta, shift } => {
                    self.handle_4d_turn(delta, shift, p, plugins, ui);
                }
                A49Event::Button {
                    button,
                    pressed,
                    shift,
                } => {
                    self.handle_button(button, pressed, shift, p, plugins, ui);
                }
                A49Event::OctaveChanged { offset } => {
                    let label = if offset >= 0 {
                        format!("+{offset}")
                    } else {
                        format!("{offset}")
                    };
                    self.set_oled(OledScreen {
                        header_left: "PRO WAVE".into(),
                        header_right: "OCT".into(),
                        line2: "OCTAVE SHIFT".into(),
                        line3: label,
                        bar: None,
                    });
                }
            }
        }
        self.hid_events = drained;

        self.sync_leds(p, ui);
    }

    /// Resolves the current active plug-in target:
    /// (1) focused AU/VST3 window -> (2) pinned slot / open window -> (3) selected track's
    /// Instrument or first active FX.
    fn refresh_target(&mut self, p: &Project, plugins: &PluginHost, ui: &UiState) {
        if p.selected_track != self.last_selected_track {
            self.last_selected_track = p.selected_track;
            self.pinned_uid = None;
        }

        if let Some(focused) = plugins.focused_window_uid() {
            if self.last_focused_uid != Some(focused) {
                self.last_focused_uid = Some(focused);
                self.pinned_uid = None;
            }
        } else if self
            .last_focused_uid
            .is_some_and(|uid| !plugins.window_open(uid))
        {
            self.last_focused_uid = None;
        }

        let resolved = self.resolve_target(p, plugins, ui);
        let changed = self.target.as_ref().map(|t| t.uid) != resolved.as_ref().map(|t| t.uid);
        self.target = resolved;

        if changed {
            self.page = 0;
            self.browser_mode = false;
            self.browser_hover = 0;
            self.last_param_slot = 0;
            self.ensure_caches(plugins);
            self.show_target_overview();
        } else {
            self.ensure_caches(plugins);
        }
    }

    fn resolve_target(
        &self,
        p: &Project,
        plugins: &PluginHost,
        ui: &UiState,
    ) -> Option<ActiveTarget> {
        // 1. Currently focused third-party AU/VST3 window.
        if let Some(uid) = plugins.focused_window_uid() {
            if let Some(t) = target_by_uid(p, uid) {
                return Some(t);
            }
        }
        // 2. Slot explicitly pinned via A49 Plug-in button.
        if let Some(uid) = self.pinned_uid {
            if let Some(t) = target_by_uid(p, uid) {
                return Some(t);
            }
        }
        // 3. Last focused open AU/VST3 window, or open native instrument/FX window.
        if let Some(uid) = self.last_focused_uid {
            if let Some(t) = target_by_uid(p, uid) {
                return Some(t);
            }
        }
        if let Some(uid) = ui.native_inst_window {
            if let Some(t) = target_by_uid(p, uid) {
                return Some(t);
            }
        }
        if let Some(uid) = ui.native_window {
            if let Some(t) = target_by_uid(p, uid) {
                return Some(t);
            }
        }
        // 4. Selected track's Instrument, or first non-bypassed Audio FX.
        if let Some(track) = p.tracks.get(p.selected_track) {
            if let Some(inst) = &track.au_instrument {
                if let Some(t) = target_from_slot(p.selected_track, 0, inst, true) {
                    return Some(t);
                }
            }
            for (k, fx) in track.au_effects.iter().enumerate() {
                if !fx.bypass {
                    if let Some(t) = target_from_slot(p.selected_track, (k + 1) as u8, fx, false) {
                        return Some(t);
                    }
                }
            }
        }
        // 5. Any open third-party window as fallback.
        if let Some(uid) = plugins.any_open_window_uid() {
            if let Some(t) = target_by_uid(p, uid) {
                return Some(t);
            }
        }
        None
    }

    fn ensure_caches(&mut self, plugins: &PluginHost) {
        let Some(target) = self.target.clone() else {
            self.ranked_uid = None;
            self.ranked = RankedPages::default();
            self.preset_uid = None;
            self.presets = PresetBank::default();
            return;
        };

        if self.ranked_uid != Some(target.uid) {
            let specs = if target.is_native {
                crate::native_inst_ui::any_info(&target.plugin_id)
                    .map(ParamSpec::from_native)
                    .unwrap_or_default()
            } else {
                #[cfg(target_os = "macos")]
                {
                    plugins
                        .handle(target.uid)
                        .map(|h| {
                            h.host_params()
                                .iter()
                                .map(ParamSpec::from_host)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = plugins;
                    Vec::new()
                }
            };
            if !specs.is_empty() || target.is_native {
                self.ranked = param_rank::rank_params(
                    &target.plugin_id,
                    &target.name,
                    target.is_instrument,
                    &specs,
                );
                self.ranked_uid = Some(target.uid);
            }
        }

        if self.preset_uid != Some(target.uid) {
            // A new slot may still be opening. Never offer the old slot's patches.
            self.preset_uid = None;
            self.presets = PresetBank::default();
            if target.is_native {
                self.preset_uid = Some(target.uid);
            } else {
                #[cfg(target_os = "macos")]
                if let Some(h) = plugins.handle(target.uid) {
                    let current = h.preset().map(|(n, _)| n);
                    self.presets = PresetBank::build(
                        &target.uid.to_string(),
                        &target.name,
                        h.format(),
                        h.presets(),
                        current,
                    );
                    self.preset_uid = Some(target.uid);
                }
                #[cfg(not(target_os = "macos"))]
                {
                    self.preset_uid = Some(target.uid);
                }
            }
        }
        // A mouse selection in the open rack must be the starting point for the
        // next hardware step. Read the cached choice, never poll the plug-in here.
        #[cfg(target_os = "macos")]
        if let Some(bank) = plugins.unit_presets(target.uid) {
            self.presets.follow_choice(bank);
        }
    }

    fn edit_slot_relative(
        &mut self,
        global_slot: usize,
        delta: i32,
        shift: bool,
        p: &mut Project,
        plugins: &PluginHost,
        ui: &mut UiState,
    ) -> bool {
        let Some(target) = self.target.clone() else {
            return false;
        };
        let Some(spec) = self.ranked.slot(global_slot).cloned() else {
            return false;
        };
        let cur_raw = self.read_param_raw(&target, &spec, p, plugins);
        let cur_norm = spec.to_norm(cur_raw);
        let new_norm = if spec.steps > 0 {
            let steps = spec.steps as i32;
            let cur_step = (cur_norm * steps as f32).round() as i32;
            let next_step = (cur_step + delta.signum()).clamp(0, steps);
            next_step as f32 / steps as f32
        } else {
            let step = if shift { 0.002 } else { 0.01 };
            (cur_norm + delta as f32 * step).clamp(0.0, 1.0)
        };
        if self.apply_param_norm(&target, &spec, new_norm, global_slot, p, plugins, ui) {
            self.browser_mode = false;
            self.last_param_slot = global_slot;
            true
        } else {
            false
        }
    }

    fn edit_slot_absolute(
        &mut self,
        global_slot: usize,
        norm: f32,
        p: &mut Project,
        plugins: &PluginHost,
        ui: &mut UiState,
    ) -> bool {
        let Some(target) = self.target.clone() else {
            return false;
        };
        let Some(spec) = self.ranked.slot(global_slot).cloned() else {
            return false;
        };
        if self.apply_param_norm(
            &target,
            &spec,
            norm.clamp(0.0, 1.0),
            global_slot,
            p,
            plugins,
            ui,
        ) {
            self.browser_mode = false;
            self.last_param_slot = global_slot;
            true
        } else {
            false
        }
    }

    fn read_param_raw(
        &self,
        target: &ActiveTarget,
        spec: &ParamSpec,
        p: &Project,
        plugins: &PluginHost,
    ) -> f32 {
        if target.is_native {
            if let (Some(slot), Some(info)) = (
                find_slot_ref(p, target),
                crate::native_inst_ui::any_info(&target.plugin_id),
            ) {
                let vals = crate::native_fx_ui::values(slot, info);
                return vals.get(spec.key as usize).copied().unwrap_or(spec.default);
            }
            return spec.default;
        }
        #[cfg(target_os = "macos")]
        {
            plugins
                .handle(target.uid)
                .and_then(|h| h.value(spec.key))
                .unwrap_or(spec.default)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = plugins;
            spec.default
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_param_norm(
        &mut self,
        target: &ActiveTarget,
        spec: &ParamSpec,
        norm: f32,
        global_slot: usize,
        p: &mut Project,
        plugins: &PluginHost,
        ui: &mut UiState,
    ) -> bool {
        let raw = spec.denormalize(norm);
        let value_text: String;

        if target.is_native {
            let Some(info) = crate::native_inst_ui::any_info(&target.plugin_id) else {
                return false;
            };
            let Some(slot) = find_slot_mut(p, target) else {
                return false;
            };
            let mut vals = crate::native_fx_ui::values(slot, info);
            let idx = spec.key as usize;
            if idx >= vals.len() {
                return false;
            }
            vals[idx] = raw;
            slot.state = Some(crate::native_fx_ui::encode(&vals));
            ui.native_edits.push((target.track, target.uid, idx, raw));
            value_text = format_native_value(info, idx, raw);
        } else {
            #[cfg(target_os = "macos")]
            {
                let Some(h) = plugins.handle(target.uid) else {
                    return false;
                };
                h.edit(spec.key, raw);
                value_text = h
                    .text(spec.key, raw)
                    .unwrap_or_else(|| format!("{:.0}%", norm * 100.0));
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = plugins;
                return false;
            }
        }

        let page_num = (global_slot / PAGE_SIZE) + 1;
        let page_total = self.ranked.page_count().max(1);
        self.set_oled(OledScreen {
            header_left: short_plugin_name(&target.name),
            header_right: format!("P{page_num}/{page_total}"),
            line2: spec.name.clone(),
            line3: value_text,
            bar: Some(norm),
        });
        true
    }

    fn handle_button(
        &mut self,
        button: A49Button,
        pressed: bool,
        shift: bool,
        p: &mut Project,
        plugins: &mut PluginHost,
        ui: &mut UiState,
    ) {
        if button == A49Button::Track {
            self.track_held = pressed;
        }
        if !pressed {
            return;
        }

        match button {
            A49Button::Play => {
                if shift {
                    p.position_beats = 0.0;
                    p.playing = true;
                } else {
                    p.playing = !p.playing;
                    if !p.playing {
                        p.recording = false;
                    }
                }
            }
            A49Button::Stop => {
                if p.playing || p.recording {
                    p.playing = false;
                    p.recording = false;
                } else {
                    p.position_beats = 0.0;
                }
            }
            A49Button::Record => {
                p.recording = !p.recording;
                if p.recording && !p.playing {
                    p.playing = true;
                }
            }
            A49Button::Loop => {
                p.cycle = !p.cycle;
            }
            A49Button::Metronome => {
                p.metronome = !p.metronome;
            }
            A49Button::Undo => {
                ui.undo_cmd = Some(if shift { UndoCmd::Redo } else { UndoCmd::Undo });
            }
            A49Button::Left => {
                if shift {
                    if let Some(t) = p.tracks.get_mut(p.selected_track) {
                        t.mute = !t.mute;
                    }
                } else if self.page > 0 {
                    self.page -= 1;
                    self.show_page_summary();
                }
            }
            A49Button::Right => {
                if shift {
                    if let Some(t) = p.tracks.get_mut(p.selected_track) {
                        t.solo = !t.solo;
                    }
                } else if self.page + 1 < self.ranked.page_count() {
                    self.page += 1;
                    self.show_page_summary();
                }
            }
            A49Button::PresetUp => {
                self.step_preset(-1, plugins);
            }
            A49Button::PresetDown => {
                self.step_preset(1, plugins);
            }
            A49Button::Browser => {
                if !self.presets.is_empty() {
                    self.browser_mode = !self.browser_mode;
                    if self.browser_mode {
                        self.browser_hover = self.presets.current_index.unwrap_or(0);
                        self.show_browser_hover();
                    } else {
                        self.show_target_overview();
                    }
                }
            }
            A49Button::PlugIn => {
                self.cycle_track_plugin(p, plugins);
            }
            A49Button::Track => {
                let delta = if shift { -1 } else { 1 };
                self.step_track(delta, p, plugins, ui);
            }
            A49Button::BrowserKnobClick => {
                if self.browser_mode && !self.presets.is_empty() {
                    self.browser_mode = false;
                    self.load_preset_at(self.browser_hover, plugins);
                } else {
                    self.open_or_focus_target(plugins, ui);
                }
            }
            _ => {}
        }
    }

    fn handle_4d_turn(
        &mut self,
        delta: i32,
        shift: bool,
        p: &mut Project,
        plugins: &mut PluginHost,
        ui: &mut UiState,
    ) {
        if self.track_held {
            self.step_track(delta.signum(), p, plugins, ui);
            return;
        }
        if self.browser_mode && !self.presets.is_empty() {
            let len = self.presets.entries.len() as i32;
            self.browser_hover = (self.browser_hover as i32 + delta).rem_euclid(len) as usize;
            self.show_browser_hover();
            return;
        }
        // Fine-adjust last touched parameter (or Knob 1 of active page).
        let slot = if self.ranked.slot(self.last_param_slot).is_some() {
            self.last_param_slot
        } else {
            self.page * PAGE_SIZE
        };
        self.edit_slot_relative(slot, delta, true || shift, p, plugins, ui);
    }

    fn step_preset(&mut self, delta: i32, plugins: &mut PluginHost) {
        let Some(idx) = (if self.browser_mode {
            self.presets.next_in_list(delta)
        } else {
            self.presets.next_index(delta)
        }) else {
            return;
        };
        self.load_preset_at(idx, plugins);
    }

    fn load_preset_at(&mut self, index: usize, plugins: &mut PluginHost) {
        let Some(target) = self.target.clone() else {
            return;
        };
        #[cfg(target_os = "macos")]
        {
            let loaded_name = {
                let Some(h) = plugins.handle(target.uid).cloned() else {
                    return;
                };
                self.presets.load_index(index, &h).map(|e| e.name.clone())
            };
            if let Some(name) = loaded_name {
                self.browser_hover = index;
                // Keep open rack unit Preset LCD in sync too.
                if let Some(unit_bank) = plugins.unit_presets_mut(target.uid) {
                    unit_bank.follow_choice(&self.presets);
                }
                let total = self.presets.entries.len();
                let (counter, bank) = (format!("{}/{total}", index + 1), "PRESET".to_string());
                self.set_oled(OledScreen {
                    header_left: short_plugin_name(&target.name),
                    header_right: counter,
                    line2: bank,
                    line3: name,
                    bar: None,
                });
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (index, plugins, target);
        }
    }

    fn cycle_track_plugin(&mut self, p: &Project, plugins: &PluginHost) {
        let Some(track) = p.tracks.get(p.selected_track) else {
            return;
        };
        let mut chain: Vec<ActiveTarget> = Vec::new();
        if let Some(inst) = &track.au_instrument {
            if let Some(t) = target_from_slot(p.selected_track, 0, inst, true) {
                chain.push(t);
            }
        }
        for (k, fx) in track.au_effects.iter().enumerate() {
            if !fx.bypass {
                if let Some(t) = target_from_slot(p.selected_track, (k + 1) as u8, fx, false) {
                    chain.push(t);
                }
            }
        }
        if chain.is_empty() {
            return;
        }
        let next_idx = self
            .target
            .as_ref()
            .and_then(|cur| chain.iter().position(|t| t.uid == cur.uid))
            .map_or(0, |i| (i + 1) % chain.len());
        let chosen = chain[next_idx].clone();
        self.pinned_uid = Some(chosen.uid);
        self.target = Some(chosen);
        self.page = 0;
        self.browser_mode = false;
        self.ensure_caches(plugins);
        self.show_target_overview();
    }

    fn step_track(&mut self, delta: i32, p: &mut Project, plugins: &PluginHost, ui: &UiState) {
        if p.tracks.is_empty() {
            return;
        }
        let len = p.tracks.len() as i32;
        let next = (p.selected_track as i32 + delta).rem_euclid(len) as usize;
        p.selected_track = next;
        self.pinned_uid = None;
        self.refresh_target(p, plugins, ui);
        let track_name = p
            .tracks
            .get(next)
            .map_or("", |t| t.name.as_str())
            .to_string();
        let plug_line = self
            .target
            .as_ref()
            .map(|t| short_plugin_name(&t.name))
            .unwrap_or_else(|| "NO PLUGIN".into());
        self.set_oled(OledScreen {
            header_left: format!("TRK {}", next + 1),
            header_right: format!("{}/{}", next + 1, p.tracks.len()),
            line2: track_name,
            line3: plug_line,
            bar: None,
        });
    }

    fn open_or_focus_target(&mut self, plugins: &mut PluginHost, ui: &mut UiState) {
        let Some(target) = self.target.clone() else {
            return;
        };
        if target.is_native {
            if target.is_instrument {
                ui.native_inst_window = Some(target.uid);
            } else {
                ui.native_window = Some(target.uid);
            }
        } else {
            let _ = plugins.show_window(target.uid, &target.name);
        }
    }

    fn show_target_overview(&mut self) {
        let Some(target) = &self.target else {
            self.set_oled(OledScreen {
                header_left: "PRO WAVE".into(),
                header_right: "A49".into(),
                line2: "READY".into(),
                line3: "SELECT PLUGIN".into(),
                bar: None,
            });
            return;
        };
        let page_total = self.ranked.page_count().max(1);
        let sub = self
            .presets
            .current()
            .map(|e| e.name.clone())
            .or_else(|| self.ranked.page(self.page).first().map(|p| p.name.clone()))
            .unwrap_or_else(|| "READY".into());
        self.set_oled(OledScreen {
            header_left: short_plugin_name(&target.name),
            header_right: format!("P{}/{page_total}", self.page + 1),
            line2: if target.is_instrument {
                "INSTRUMENT".into()
            } else {
                format!("FX {}", target.slot_index)
            },
            line3: sub,
            bar: None,
        });
    }

    fn show_page_summary(&mut self) {
        let Some(target) = &self.target else {
            return;
        };
        let page_total = self.ranked.page_count().max(1);
        let start = self.page * PAGE_SIZE + 1;
        let end = start + self.ranked.page(self.page).len().saturating_sub(1);
        let first_name = self
            .ranked
            .page(self.page)
            .first()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        self.set_oled(OledScreen {
            header_left: short_plugin_name(&target.name),
            header_right: format!("P{}/{page_total}", self.page + 1),
            line2: format!("KNOBS {start}-{end}"),
            line3: first_name,
            bar: None,
        });
    }

    fn show_browser_hover(&mut self) {
        let Some(target) = &self.target else {
            return;
        };
        let Some(entry) = self.presets.entries.get(self.browser_hover) else {
            return;
        };
        let total = self.presets.entries.len();
        self.set_oled(OledScreen {
            header_left: short_plugin_name(&target.name),
            header_right: format!("{}/{total}", self.browser_hover + 1),
            line2: format!("BROWSE: {}", entry.category),
            line3: entry.name.clone(),
            bar: None,
        });
    }

    fn set_oled(&mut self, screen: OledScreen) {
        if self.last_screen.as_ref() == Some(&screen) {
            return;
        }
        self.hid.set_screen(&screen);
        self.last_screen = Some(screen);
    }

    fn sync_leds(&mut self, p: &Project, ui: &UiState) {
        if !self.hid.is_connected() {
            return;
        }
        let flags = A49LedFlags {
            play: p.playing,
            record: p.recording,
            loop_on: p.cycle,
            metronome: p.metronome,
            browser: self.browser_mode,
            plugin_active: self.target.is_some(),
            track_active: self.track_held,
            can_page_left: self.page > 0,
            can_page_right: self.page + 1 < self.ranked.page_count(),
            has_presets: !self.presets.is_empty(),
            can_undo: ui.can_undo,
            physical_mask: 0,
            octave_offset: 0,
        };
        if self.last_leds != Some(flags) {
            self.hid.set_leds(flags);
            self.last_leds = Some(flags);
        }
    }
}

fn decode_relative_cc(val: u8) -> i32 {
    if val == 0 || val == 64 {
        0
    } else if val < 64 {
        i32::from(val)
    } else {
        i32::from(val) - 128
    }
}

fn short_plugin_name(full: &str) -> String {
    match full.split_once(": ") {
        Some((_, name)) => name.trim().to_string(),
        None => full.trim().to_string(),
    }
}

fn format_native_value(info: &prowave_engine::NativeFxInfo, idx: usize, raw: f32) -> String {
    let Some(p) = info.params.get(idx) else {
        return format!("{raw:.2}");
    };
    if !p.choices.is_empty() {
        let i = raw.round().clamp(0.0, (p.choices.len() - 1) as f32) as usize;
        return p.choices[i].to_string();
    }
    if p.unit.is_empty() {
        format!("{raw:.2}")
    } else {
        format!("{raw:.1} {}", p.unit)
    }
}

fn target_from_slot(
    track: usize,
    slot_index: u8,
    slot: &PluginSlot,
    is_instrument: bool,
) -> Option<ActiveTarget> {
    if slot.id.is_empty() || slot.uid == 0 {
        return None;
    }
    let is_native = crate::native_inst_ui::any_info(&slot.id).is_some();
    // Skip special built-in shells (Channel Rack, Sampler, Singer, Bass808) that don't expose
    // generic AU/VST3/NativeFxInfo parameter tables.
    if !is_native
        && !slot.id.starts_with("au:")
        && !slot.id.starts_with("vst3:")
        && !slot.id.contains(':')
    {
        return None;
    }
    Some(ActiveTarget {
        track,
        slot_index,
        uid: slot.uid,
        plugin_id: slot.id.clone(),
        name: slot.name.clone(),
        is_instrument,
        is_native,
    })
}

fn target_by_uid(p: &Project, uid: u64) -> Option<ActiveTarget> {
    for (ti, t) in p.tracks.iter().enumerate() {
        if let Some(inst) = &t.au_instrument {
            if inst.uid == uid {
                return target_from_slot(ti, 0, inst, true);
            }
        }
        for (k, fx) in t.au_effects.iter().enumerate() {
            if fx.uid == uid {
                return target_from_slot(ti, (k + 1) as u8, fx, false);
            }
        }
    }
    for (k, fx) in p.master_au_effects.iter().enumerate() {
        if fx.uid == uid {
            return target_from_slot(usize::MAX, (k + 1) as u8, fx, false);
        }
    }
    None
}

fn find_slot_ref<'a>(p: &'a Project, target: &ActiveTarget) -> Option<&'a PluginSlot> {
    if target.track == usize::MAX {
        return p.master_au_effects.iter().find(|s| s.uid == target.uid);
    }
    let t = p.tracks.get(target.track)?;
    if target.is_instrument {
        t.au_instrument.as_ref().filter(|s| s.uid == target.uid)
    } else {
        t.au_effects.iter().find(|s| s.uid == target.uid)
    }
}

fn find_slot_mut<'a>(p: &'a mut Project, target: &ActiveTarget) -> Option<&'a mut PluginSlot> {
    if target.track == usize::MAX {
        return p.master_au_effects.iter_mut().find(|s| s.uid == target.uid);
    }
    let t = p.tracks.get_mut(target.track)?;
    if target.is_instrument {
        t.au_instrument.as_mut().filter(|s| s.uid == target.uid)
    } else {
        t.au_effects.iter_mut().find(|s| s.uid == target.uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_ccs_are_never_intercepted_on_any_port() {
        let mut reg = ControllerRegistry::default();
        for port in [
            "KOMPLETE KONTROL A49",
            "Launch Control",
            "Akai MIDIMix",
            "Generic USB Controller",
        ] {
            for cc in [1u8, 2, 4, 7, 10, 11, 64, 65, 66, 67, 68, 120, 123] {
                assert_eq!(
                    reg.resolve_cc(port, 1, cc, 100),
                    None,
                    "CC {cc} on {port} must pass through to instrument"
                );
            }
        }
    }

    #[test]
    fn multi_controller_assigns_non_overlapping_slot_banks() {
        let mut reg = ControllerRegistry::default();
        // A49 owns Page 1 (slots 0..8, following active page).
        let a49 = reg
            .resolve_cc("KOMPLETE KONTROL A49", 1, 14, 64)
            .expect("A49 knob 1");
        assert!(a49.follows_a49_page);
        assert_eq!(a49.slot, 0);

        // MIDIMix maps CCs 16 through 21 to slots 8..13.
        let mix0 = reg
            .resolve_cc("Akai MIDIMix", 1, 16, 100)
            .expect("MIDIMix knob 1");
        let mix5 = reg
            .resolve_cc("Akai MIDIMix", 1, 21, 50)
            .expect("MIDIMix knob 6");
        assert!(!mix0.follows_a49_page);
        assert_eq!(mix0.slot, 8);
        assert_eq!(mix5.slot, 13);

        // A third unknown knob box auto-discovers into a separate bank without colliding with MIDIMix.
        let extra0 = reg
            .resolve_cc("Custom Knob Box", 1, 20, 80)
            .expect("auto-discovered knob 1");
        let extra1 = reg
            .resolve_cc("Custom Knob Box", 1, 21, 90)
            .expect("auto-discovered knob 2");
        assert!(!extra0.follows_a49_page);
        assert!(extra0.slot >= 24);
        assert_eq!(extra1.slot, extra0.slot + 1);
    }

    #[test]
    fn controllers_json_overrides_port_offset_and_ccs() {
        let json = r#"{
            "controllers": [
                {
                    "port": "My Studio Box",
                    "base_slot_offset": 16,
                    "ccs": [70, 71, 74, 1],
                    "relative": true
                }
            ]
        }"#;
        let profiles = parse_controllers_json(json);
        assert_eq!(profiles.len(), 1);
        // Performance CC 1 must have been stripped even if listed in JSON!
        assert_eq!(profiles[0].ccs, vec![70, 71, 74]);

        let mut reg = ControllerRegistry::with_profiles(profiles);
        let b = reg
            .resolve_cc("My Studio Box", 1, 74, 1)
            .expect("configured CC 74");
        assert_eq!(b.slot, 18);
        assert!(b.relative);
        assert_eq!(reg.resolve_cc("My Studio Box", 1, 1, 64), None);
    }

    fn cc_event(port: &str, channel: u8, cc: u8, val: u8) -> crate::midi_in::Event {
        crate::midi_in::Event {
            device: std::sync::Arc::from(port),
            channel,
            note: LiveNote::Cc { cc, val },
        }
    }

    fn project_with_native_synth(id: &str) -> Project {
        let mut p = Project::empty();
        p.tracks.clear();
        let mut t = crate::model::Track::new("Synth", crate::model::TrackKind::Instrument);
        let info = prowave_engine::native_instrument_info(id).expect("native synth info");
        t.au_instrument = Some(crate::native_inst_ui::new_slot(info));
        p.tracks.push(t);
        p.selected_track = 0;
        p
    }

    #[test]
    fn subsequent_25_cc16_is_preserved_without_and_with_active_plugin_target() {
        let mut map = ControllerMap::offline_for_test();
        let mut plugins = PluginHost::default();
        let mut ui = UiState::new();

        // 1. No plugin target: Subsequent 25 CC 16 must NOT be claimed and must be preserved.
        let mut empty = Project::empty();
        empty.tracks.clear();
        empty.tracks.push(crate::model::Track::new(
            "Sub25",
            crate::model::TrackKind::ExternalMidi,
        ));
        empty.selected_track = 0;
        let ev = cc_event("Subsequent 25", 1, 16, 92);
        let mut events = vec![ev.clone()];
        map.process_midi_events(&mut events, &mut empty, &mut plugins, &mut ui);
        assert_eq!(events, vec![ev.clone()]);
        assert!(ui.native_edits.is_empty());

        // 2. Active multi-parameter plugin target: Subsequent 25 CC 16 must STILL not be claimed.
        let mut p = project_with_native_synth(prowave_engine::native_inst::triple_osc::ID);
        let mut events = vec![ev.clone()];
        map.process_midi_events(&mut events, &mut p, &mut plugins, &mut ui);
        assert_eq!(events, vec![ev]);
        assert!(ui.native_edits.is_empty());
    }

    #[test]
    fn unrecognized_controller_cc_preserved_when_no_target_or_slot_out_of_range() {
        let mut map = ControllerMap::offline_for_test();
        let mut plugins = PluginHost::default();
        let mut ui = UiState::new();

        // No target plugin -> message preserved and port not claimed.
        let mut empty = Project::empty();
        empty.tracks.clear();
        empty.tracks.push(crate::model::Track::new(
            "Keys",
            crate::model::TrackKind::Instrument,
        ));
        let ev = cc_event("Unknown Knob Box", 1, 16, 77);
        let mut events = vec![ev.clone()];
        map.process_midi_events(&mut events, &mut empty, &mut plugins, &mut ui);
        assert_eq!(events, vec![ev.clone()]);
        assert!(ui.native_edits.is_empty());

        // Target plugin with <= 8 params (soft clipper has 2 params): slot 8 is out of range,
        // so CC 16 from an unrecognized controller must be preserved unchanged.
        let mut small = Project::empty();
        small.tracks.clear();
        let mut t = crate::model::Track::new("Audio", crate::model::TrackKind::Audio);
        let fx_info =
            prowave_engine::native_info(prowave_engine::native_fx::lemon_soft_clipper::ID)
                .expect("soft clipper");
        t.au_effects.push(crate::native_fx_ui::new_slot(fx_info));
        small.tracks.push(t);
        small.selected_track = 0;
        let mut events = vec![ev.clone()];
        map.process_midi_events(&mut events, &mut small, &mut plugins, &mut ui);
        assert_eq!(events, vec![ev]);
        assert!(ui.native_edits.is_empty());
    }

    #[test]
    fn known_knob_controller_updates_active_plugin_and_consumes_valid_cc() {
        let mut map = ControllerMap::offline_for_test();
        let mut plugins = PluginHost::default();
        let mut ui = UiState::new();
        // Triple Osc has > 16 parameters, so MIDIMix slot 8 (CC 16) maps to a valid ranked param.
        let mut p = project_with_native_synth(prowave_engine::native_inst::triple_osc::ID);
        let mut events = vec![
            cc_event("Akai MIDIMix", 1, 16, 127),
            // Performance CC 1 on the same port must still pass through untouched.
            cc_event("Akai MIDIMix", 1, 1, 90),
        ];
        map.process_midi_events(&mut events, &mut p, &mut plugins, &mut ui);
        assert_eq!(events, vec![cc_event("Akai MIDIMix", 1, 1, 90)]);
        assert_eq!(ui.native_edits.len(), 1);
    }

    #[test]
    fn korg_nanokontrol_still_binds_while_korg_synths_are_excluded() {
        let mut reg = ControllerRegistry::default();
        assert!(is_hardware_instrument_port("Korg Minilogue XD"));
        assert!(reg
            .resolve_cc_for_target("Korg Minilogue XD", 1, 16, 64, true, 32)
            .is_none());
        let nk = reg
            .resolve_cc_for_target("nanoKONTROL2 SLIDER/KNOB", 1, 16, 64, true, 32)
            .expect("nanoKONTROL2 knob 1");
        assert_eq!(nk.slot, 8);
    }
}
