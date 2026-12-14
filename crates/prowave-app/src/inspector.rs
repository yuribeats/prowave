//! Inspector (Logic Pro: the "i" panel): Region Inspector, Track Inspector and the two
//! channel strips (selected track and its output).
//!
//! Works today: Region Mute, Loop, Quantize, Transpose, Velocity, and for audio regions Gain,
//! Fade In / Out, Curve and Reverse, each on every selected region (`region_commands::
//! spread_params`); a double-click on the region's name renames the selected regions (Logic:
//! the top line of the Region Inspector); Track Transpose, Velocity,
//! Key Limit and Vel Limit (all applied non-destructively when the engine song is built);
//! both channel strips (fader, pan, M/S, meters). Fields Logic has that are not implemented
//! yet keep their black fields with dim print and do nothing.
use crate::hw::{self, Cap};
use crate::i18n::tr;
use crate::mixer::hw_mixer as hwm;
use crate::mixer::{
    channel_strip, fx_rows_for, rows, send_rows_for, Density, Meters, NameStyle, StripKey,
};
use crate::model::{Project, SoundFontUse, TrackKind, MAX_REGION_GAIN, MIN_REGION_GAIN};
use crate::theme::{self, Face};
use crate::track_icons::{draw_icon, track_icon};
use crate::UiState;
use egui::{pos2, vec2, Align2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui};
use prowave_engine::FadeCurve;

/// The Inspector's panel (A.1: panel-inspector).
#[allow(non_snake_case)]
fn PANEL_BG() -> Color32 {
    theme::pick(Color32::from_rgb(0xe4, 0xdf, 0xd4), theme::PANEL())
}
const ROW_H: f32 = 28.0;
/// Value fields: their height inside a row.
const FIELD_H: f32 = 22.0;
const HEADER_H: f32 = 34.0;
const LABEL_RIGHT: f32 = 90.0;
const VALUE_LEFT: f32 = 98.0;
const STRIPS_MIN_H: f32 = 430.0;

/// Fade lengths move in 1/16 notes.
const FADE_STEPS_PER_BEAT: i32 = 4;

pub(crate) const FADE_CURVES: [(&str, FadeCurve); 3] = [
    ("Equal Power", FadeCurve::EqualPower),
    ("Linear", FadeCurve::Linear),
    ("S-Curve", FadeCurve::SCurve),
];

/// A SoundFont setting in the inspector: the preset and the file name, or the file name and
/// "missing" when the file is gone.
pub(crate) fn soundfont_label(sf: &SoundFontUse) -> String {
    let path = std::path::Path::new(&sf.path);
    let file = path
        .file_name()
        .map_or_else(|| sf.path.clone(), |n| n.to_string_lossy().into_owned());
    let preset = crate::soundfonts::loaded(&sf.path).and_then(|bank| {
        bank.presets()
            .iter()
            .find(|pr| pr.bank == sf.bank && pr.program == sf.program)
            .map(|pr| pr.name.clone())
    });
    match preset {
        Some(name) => format!("{name} ({file})"),
        None if !path.exists() => format!("{file} · {}", tr("missing")),
        None => file,
    }
}

fn gain_text(db: f32) -> String {
    if db == 0.0 {
        "0 dB".into()
    } else {
        format!("{db:+.1} dB")
    }
}

/// A fade of `beats` at `bpm`, in milliseconds like Logic shows it.
fn fade_text(beats: f32, bpm: f32) -> String {
    if beats <= 0.0 {
        "0".into()
    } else {
        format!("{:.0} ms", beats * 60_000.0 / bpm.max(1.0))
    }
}

pub(crate) const QUANTIZE: [(&str, Option<f32>); 7] = [
    ("Off", None),
    ("1/4 Note", Some(1.0)),
    ("1/8 Note", Some(0.5)),
    ("1/16 Note", Some(0.25)),
    ("1/32 Note", Some(0.125)),
    ("1/8 Triplet", Some(1.0 / 3.0)),
    ("1/16 Triplet", Some(1.0 / 6.0)),
];

pub struct InspectorView {
    pub region_open: bool,
    pub track_open: bool,
    scroll_y: f32,
    /// Edits waiting for the mouse to be released before the engine song is rebuilt.
    pending_song_change: bool,
    /// What Auto picked for a track following a rack: (track, song revision, class), so the
    /// track's notes are read once per change, not every frame.
    follow_auto: Option<(usize, u64, crate::kit_classify::DrumClass)>,
}

impl Default for InspectorView {
    fn default() -> Self {
        Self {
            region_open: true,
            track_open: false,
            scroll_y: 0.0,
            pending_song_change: false,
            follow_auto: None,
        }
    }
}

fn id(key: impl std::hash::Hash + std::fmt::Debug) -> egui::Id {
    egui::Id::unique(("inspector", key))
}

/// Logic note names: 0 = C-2, 127 = G8.
fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", NAMES[(n % 12) as usize], n as i32 / 12 - 2)
}

/// The print of a row: ink2, or the print colour for a row that does nothing here (the
/// material stays; only the print fades).
fn label_ink(enabled: bool) -> Color32 {
    if enabled {
        theme::INK2()
    } else {
        theme::PRINT()
    }
}

/// A section head (A.2: inspector section heads): a disclosure triangle, the title in
/// silkscreen ink, the name in print colour, and a rule under it. Returns its response (clicked:
/// toggled).
fn section_header(
    ui: &Ui,
    g: &Painter,
    r: Rect,
    key: &str,
    open: bool,
    title: &str,
    name: &str,
) -> egui::Response {
    let resp = ui.interact(r, id(("section", key)), Sense::click());
    if resp.hovered() {
        g.rect_filled(r, 0.0, Color32::from_black_alpha(8));
    }
    let cy = r.center().y - 2.0;
    let c = pos2(r.left() + 17.0, cy);
    let tri = if open {
        vec![
            c + vec2(-5.0, -3.0),
            c + vec2(5.0, -3.0),
            c + vec2(0.0, 4.0),
        ]
    } else {
        vec![
            c + vec2(-3.0, -5.0),
            c + vec2(4.0, 0.0),
            c + vec2(-3.0, 5.0),
        ]
    };
    g.add(Shape::convex_polygon(tri, theme::INK(), Stroke::NONE));
    let title = title.trim_end_matches(':');
    let t = hw::silk(
        g,
        pos2(r.left() + 30.0, cy),
        Align2::LEFT_CENTER,
        title,
        14.0,
        theme::INK(),
    );
    let name_left = t.right() + 10.0;
    // The name: a size smaller and tighter, then shortened word by word, before it is cut.
    let fitted = hwm::fit_steps(
        g,
        &name.to_uppercase(),
        Face::Silk,
        &[(14.0, 0.15), (13.0, 0.08), (12.0, 0.04)],
        r.right() - 12.0 - name_left,
    );
    hwm::text_t(
        g,
        pos2(name_left, cy),
        Align2::LEFT_CENTER,
        &fitted.text,
        Face::Silk,
        fitted.size,
        fitted.track,
        theme::PRINT(),
    );
    g.hline(
        r.left() + 14.0..=r.right() - 14.0,
        r.bottom() - 4.0,
        Stroke::new(1.0, theme::INK2().gamma_multiply(0.35)),
    );
    resp
}

/// A row label: silkscreen caps, right-aligned against the value column (shrunk to fit).
fn label(g: &Painter, panel_left: f32, y: f32, text: &str, enabled: bool) {
    let text = text.trim_end_matches(':');
    let room = LABEL_RIGHT - 6.0;
    let mut size = 11.0;
    while size > 8.5 && hw::silk_width(g, text, size) > room {
        size -= 0.5;
    }
    hw::silk(
        g,
        pos2(panel_left + LABEL_RIGHT, y + ROW_H / 2.0),
        Align2::RIGHT_CENTER,
        text,
        size,
        label_ink(enabled),
    );
}

/// The rect of a value field in the row at `y`, from `x`, `w` wide.
fn field_rect(x: f32, y: f32, w: f32) -> Rect {
    Rect::from_min_size(pos2(x, y + (ROW_H - FIELD_H) / 2.0), vec2(w, FIELD_H))
}

/// An on/off value: a small bone key with its LED, latched while on. Returns true when toggled.
fn checkbox(ui: &Ui, g: &Painter, at: Pos2, key: &str, value: bool, enabled: bool) -> bool {
    let r = Rect::from_min_size(at + vec2(0.0, (ROW_H - FIELD_H) / 2.0), vec2(36.0, FIELD_H));
    if !enabled {
        let face = hw::paint_key(g, r, Cap::Bone, false, false);
        hw::led_sized(g, face.center(), 3.0, false);
        return false;
    }
    let (resp, face) = hw::key(
        ui,
        g,
        r,
        id(("check", key)),
        Cap::Bone,
        value,
        None,
        hw::Legend::None,
    );
    hw::led_sized(g, face.center(), 3.0, value);
    resp.clicked()
}

/// A dropdown: a dark value field with the stepper. Disabled ones are drawn dim and never
/// open.
fn popup(
    ui: &Ui,
    g: &Painter,
    r: Rect,
    key: &str,
    text: &str,
    enabled: bool,
) -> Option<egui::Response> {
    if !enabled {
        hwm::paint_field_ink(g, r, text, true, hwm::FIELD_DIM);
        return None;
    }
    Some(hw::field(ui, g, r, id(("popup", key)), text, true))
}

/// A value field: drag up/down to change, double-click to reset. An empty value shows the
/// field's dash.
#[allow(clippy::too_many_arguments)]
fn drag_value(
    ui: &Ui,
    g: &Painter,
    r: Rect,
    key: &str,
    value: i32,
    range: (i32, i32),
    reset: i32,
    text: String,
    enabled: bool,
) -> Option<i32> {
    let shown = if text.is_empty() {
        "—".to_string()
    } else {
        text
    };
    if !enabled {
        hwm::paint_field_ink(g, r, &shown, false, hwm::FIELD_DIM);
        return None;
    }
    let resp = ui.interact(r, id(("drag", key)), Sense::click_and_drag());
    hw::paint_field(g, r, &shown, false, resp.hovered() || resp.dragged());
    if resp.double_clicked() {
        return Some(reset);
    }
    if resp.dragged() {
        // Accumulate fractional drag in egui memory so slow drags still move the value.
        let acc_id = id(("drag_acc", key));
        let acc: f32 =
            ui.ctx().data(|d| d.get_temp(acc_id).unwrap_or(0.0)) - resp.drag_delta().y / 4.0;
        let steps = acc.trunc() as i32;
        ui.ctx()
            .data_mut(|d| d.insert_temp(acc_id, acc - steps as f32));
        if steps != 0 {
            return Some((value + steps).clamp(range.0, range.1));
        }
    }
    None
}

/// The MIDI input of a track (see `midi_routing.rs`): the device it listens to (All, or one
/// input port by name; one that is not connected is marked offline and kept) and the channel
/// (All, or 1-16). Returns the next row's top.
fn midi_in_rows(
    ui: &Ui,
    g: &Painter,
    p: &mut Project,
    ti: usize,
    (left, vx, vw): (f32, f32, f32),
    mut y: f32,
) -> f32 {
    label(g, left, y, tr("MIDI In Port:"), true);
    let current = p.tracks[ti].midi_io.in_port.clone();
    let shown = match &current {
        None => tr("All").to_string(),
        Some(name) if crate::midi_in::open_ports().contains(name) => name.clone(),
        Some(name) => format!("{name} · {}", tr("offline")),
    };
    if let Some(resp) = popup(ui, g, field_rect(vx, y, vw), "midi_in_port", &shown, true) {
        egui::Popup::menu(&resp).show(|ui| {
            if ui.selectable_label(current.is_none(), tr("All")).clicked() {
                p.tracks[ti].midi_io.in_port = None;
                ui.close();
            }
            let mut names = crate::midi_in::ports();
            if let Some(name) = current.as_ref().filter(|n| !names.contains(n)) {
                names.push(name.clone());
            }
            for name in names {
                if ui
                    .selectable_label(current.as_deref() == Some(&name), &name)
                    .clicked()
                {
                    p.tracks[ti].midi_io.in_port = Some(name);
                    ui.close();
                }
            }
        });
    }
    y += ROW_H;
    label(g, left, y, tr("MIDI In Channel:"), true);
    let channel = p.tracks[ti].midi_io.in_channel.min(16);
    if let Some(v) = drag_value(
        ui,
        g,
        field_rect(vx, y, vw),
        "midi_in_channel",
        i32::from(channel),
        (0, 16),
        0,
        if channel == 0 {
            tr("All").to_string()
        } else {
            channel.to_string()
        },
        true,
    ) {
        p.tracks[ti].midi_io.in_channel = v as u8;
    }
    y + ROW_H
}

/// The destinations of an External MIDI track after its first: a port and a channel row
/// each, and one more port row to add a destination with (No Port takes one away). Returns
/// the next row's top.
fn midi_out_rows(
    ui: &Ui,
    g: &Painter,
    p: &mut Project,
    ti: usize,
    (left, vx, vw): (f32, f32, f32),
    mut y: f32,
) -> f32 {
    let count = p.tracks[ti].midi_io.outs.len();
    let room = p.tracks[ti].midi_port.is_some() && count + 1 < crate::midi_routing::MAX_OUTS;
    let mut remove = None;
    for i in 0..count + usize::from(room) {
        let current = p.tracks[ti].midi_io.outs.get(i).map(|d| d.port.clone());
        label(g, left, y, tr("MIDI Out Port:"), true);
        let shown = current.clone().unwrap_or_else(|| tr("No Port").to_string());
        let key = format!("midi_out_port_{i}");
        if let Some(resp) = popup(ui, g, field_rect(vx, y, vw), &key, &shown, true) {
            egui::Popup::menu(&resp).show(|ui| {
                if ui
                    .selectable_label(current.is_none(), tr("No Port"))
                    .clicked()
                {
                    remove = current.is_some().then_some(i);
                    ui.close();
                }
                for name in crate::midi_out::ports() {
                    if ui
                        .selectable_label(current.as_deref() == Some(&name), &name)
                        .clicked()
                    {
                        let channel = p.tracks[ti].midi_channel.clamp(1, 16);
                        let outs = &mut p.tracks[ti].midi_io.outs;
                        match outs.get_mut(i) {
                            Some(dest) => dest.port = name,
                            None => outs.push(crate::midi_routing::MidiDest {
                                port: name,
                                channel,
                            }),
                        }
                        ui.close();
                    }
                }
            });
        }
        y += ROW_H;
        let Some(channel) = p.tracks[ti]
            .midi_io
            .outs
            .get(i)
            .map(|d| d.channel.clamp(1, 16))
        else {
            continue;
        };
        if current.is_none() {
            // Added just now: its channel row comes with the next frame.
            continue;
        }
        label(g, left, y, tr("MIDI Out Channel:"), true);
        if let Some(v) = drag_value(
            ui,
            g,
            field_rect(vx, y, vw),
            &format!("midi_out_channel_{i}"),
            i32::from(channel),
            (1, 16),
            1,
            channel.to_string(),
            true,
        ) {
            p.tracks[ti].midi_io.outs[i].channel = v as u8;
        }
        y += ROW_H;
    }
    if let Some(i) = remove {
        p.tracks[ti].midi_io.outs.remove(i);
    }
    y
}

/// Follow Rack (see `rack_follow.rs`): the switch, and while it is on the rack, the class
/// (Auto shows what it picked) and the groove's velocities. Returns the next row's top.
#[allow(clippy::too_many_arguments)]
fn follow_rack_rows(
    ui: &Ui,
    g: &Painter,
    p: &Project,
    s: &mut UiState,
    ti: usize,
    tp: &mut crate::model::TrackParams,
    (left, vx, vw): (f32, f32, f32),
    mut y: f32,
) -> f32 {
    use crate::rack_follow as rf;
    // An audio track has Groove Flex only (its hits stretched to the groove).
    let audio = p.tracks[ti].kind == TrackKind::Audio;
    let f = &mut tp.follow_rack;
    if !audio {
        label(g, left, y, tr("Follow Rack:"), true);
        if checkbox(ui, g, pos2(vx, y), "follow_rack", f.on, true) {
            f.on = !f.on;
        }
        y += ROW_H;
    }
    // Groove Q: the strength the track's regions take unless they have their own.
    let groove_label = if audio {
        tr("Groove Flex:")
    } else {
        tr("Groove Q:")
    };
    label(g, left, y, groove_label, true);
    if let Some(v) = drag_value(
        ui,
        g,
        field_rect(vx, y, vw),
        "track_groove_q",
        i32::from(f.groove_q),
        (0, i32::from(rf::MAX_GROOVE_Q)),
        0,
        percent_text(f.groove_q),
        true,
    ) {
        f.groove_q = v.clamp(0, 100) as u8;
    }
    y += ROW_H;
    let own_q = p.tracks[ti]
        .regions
        .iter()
        .any(|r| r.params.groove_q.is_some_and(|q| q > 0));
    if !f.on && f.groove_q == 0 && !own_q {
        return y;
    }
    let racks = rf::racks(p);
    let rack = racks
        .get(usize::from(f.rack))
        .or(racks.first())
        .map(|i| p.tracks[*i].name.clone());
    label(g, left, y, tr("Rack:"), true);
    let shown = rack.unwrap_or_else(|| tr("No Channel Rack").to_string());
    if let Some(resp) = popup(
        ui,
        g,
        field_rect(vx, y, vw),
        "follow_rack_rack",
        &shown,
        racks.len() > 1,
    ) {
        egui::Popup::menu(&resp).show(|ui| {
            for (n, i) in racks.iter().enumerate() {
                let on = usize::from(f.rack) == n || (n == 0 && usize::from(f.rack) >= racks.len());
                if ui.selectable_label(on, &p.tracks[*i].name).clicked() {
                    f.rack = n.min(255) as u8;
                    ui.close();
                }
            }
        });
    }
    y += ROW_H;
    // What Auto picks, read again only when the song changes.
    let auto = match s.inspector.follow_auto {
        Some((t, rev, c)) if t == ti && rev == p.song_rev => c,
        _ => {
            let c = rf::auto_of(p, ti);
            s.inspector.follow_auto = Some((ti, p.song_rev, c));
            c
        }
    };
    label(g, left, y, tr("Follow:"), true);
    let shown = match f.class {
        None => format!("{} · {}", tr("Auto"), auto.tag()),
        Some(c) => c.tag().to_string(),
    };
    if let Some(resp) = popup(
        ui,
        g,
        field_rect(vx, y, vw),
        "follow_rack_class",
        &shown,
        true,
    ) {
        egui::Popup::menu(&resp).show(|ui| {
            let auto_text = format!("{} · {}", tr("Auto"), auto.tag());
            if ui.selectable_label(f.class.is_none(), auto_text).clicked() {
                f.class = None;
                ui.close();
            }
            for c in rf::MAIN_CLASSES {
                if ui.selectable_label(f.class == Some(c), c.tag()).clicked() {
                    f.class = Some(c);
                    ui.close();
                }
            }
            ui.separator();
            for c in rf::other_classes() {
                if ui.selectable_label(f.class == Some(c), c.tag()).clicked() {
                    f.class = Some(c);
                    ui.close();
                }
            }
        });
    }
    y += ROW_H;
    if audio {
        return y;
    }
    if f.on {
        label(g, left, y, tr("Groove Velocity:"), true);
        if checkbox(ui, g, pos2(vx, y), "follow_rack_velocity", f.velocity, true) {
            f.velocity = !f.velocity;
        }
        y += ROW_H;
    }
    // Groove Live: keys played live wait for a step the groove plays late (never earlier).
    label(g, left, y, tr("Groove Live:"), f.groove_q > 0);
    if checkbox(
        ui,
        g,
        pos2(vx, y),
        "follow_rack_live",
        f.live,
        f.groove_q > 0,
    ) {
        f.live = !f.live;
    }
    y + ROW_H
}

/// A strength in %: "Off" at 0.
fn percent_text(q: u8) -> String {
    if q == 0 {
        tr("Off").to_string()
    } else {
        format!("{q} %")
    }
}

/// A region's Groove Q: its own, or "Track" and its track's (double-click goes back to it).
fn groove_q_text(own: Option<u8>, track: u8) -> String {
    match own {
        Some(q) => percent_text(q),
        None => format!("{} · {}", tr("Track"), percent_text(track)),
    }
}

fn signed(v: i32) -> String {
    match v {
        0 => String::new(),
        v if v > 0 => format!("+{v}"),
        v => v.to_string(),
    }
}

pub fn show(ui: &mut Ui, p: &mut Project, s: &mut UiState, meters: &Meters) {
    let panel = ui.available_rect_before_wrap();
    ui.allocate_rect(panel, Sense::hover());
    let g = ui.painter_at(panel);
    g.rect_filled(panel, 0.0, PANEL_BG());
    hw::seam_v(&g, panel.right() - 3.0, panel.y_range());
    let left = panel.left();
    let w = panel.width();

    if ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|pt| panel.contains(pt))
    {
        s.inspector.scroll_y -= ui.input(|i| i.smooth_scroll_delta.y);
    }
    let mut y = panel.top() - s.inspector.scroll_y;
    let mut changed_song = false;

    // ---------------- Region
    let sel = s
        .tracks
        .selected
        .filter(|(t, r)| p.tracks.get(*t).is_some_and(|tr| *r < tr.regions.len()));
    let region_name = sel.map_or(tr("MIDI Defaults").to_string(), |(t, r)| {
        p.tracks[t].regions[r].name.clone()
    });
    let hdr = Rect::from_min_size(pos2(left, y), vec2(w, HEADER_H));
    let head = section_header(
        ui,
        &g,
        hdr,
        "region",
        s.inspector.region_open,
        tr("Region:"),
        &region_name,
    );
    if head.clicked() {
        s.inspector.region_open = !s.inspector.region_open;
    }
    // A double-click on the header opens Rename Regions for the selected regions (Logic: the
    // top line of the Region Inspector). Its two clicks open and close the section again.
    if sel.is_some() && head.double_clicked() {
        crate::menus::apply("Rename Regions", p, s);
    }
    y += HEADER_H + 2.0;
    if s.inspector.region_open {
        let is_audio = sel.is_some_and(|(t, r)| {
            p.tracks[t].regions[r].audio.is_some() || p.tracks[t].kind == TrackKind::Audio
        });
        let has = sel.is_some();
        let midi = has && !is_audio;
        let before = sel
            .map(|(t, r)| p.tracks[t].regions[r].params)
            .unwrap_or_default();
        let mut params = before;
        let vx = left + VALUE_LEFT;
        let vw = w - VALUE_LEFT - 10.0;

        label(&g, left, y, tr("Mute:"), has);
        if checkbox(ui, &g, pos2(vx, y), "region_mute", params.mute, has) {
            params.mute = !params.mute;
        }
        y += ROW_H;
        // Loop: each selected region loops up to the next region on its track (as L does).
        label(&g, left, y, tr("Loop:"), has);
        let looped = params.loop_beats > 0.0;
        let loop_click = checkbox(ui, &g, pos2(vx, y), "region_loop", looped, has);
        y += ROW_H;
        label(&g, left, y, tr("Quantize:"), midi);
        let q_text = QUANTIZE
            .iter()
            .find(|(_, q)| *q == params.quantize)
            .map_or(tr("Off"), |(t, _)| tr(t));
        if let Some(resp) = popup(ui, &g, field_rect(vx, y, vw), "quantize", q_text, midi) {
            egui::Popup::menu(&resp).show(|ui| {
                for (t, q) in QUANTIZE {
                    if ui.selectable_label(params.quantize == q, tr(t)).clicked() {
                        params.quantize = q;
                        ui.close();
                    }
                }
            });
        }
        y += ROW_H;
        // Groove Q: a second quantize, toward the rack's groove (see `rack_follow.rs`); on
        // audio regions Groove Flex, its Flex Time version (see `flex_edit.rs`).
        let track_q = sel.map_or(0, |(t, _)| p.tracks[t].params.follow_rack.groove_q);
        let groove_label = if is_audio {
            tr("Groove Flex:")
        } else {
            tr("Groove Q:")
        };
        label(&g, left, y, groove_label, has);
        let r = field_rect(vx, y, vw);
        if let Some(v) = drag_value(
            ui,
            &g,
            r,
            "region_groove_q",
            i32::from(params.groove_q.unwrap_or(track_q)),
            (0, i32::from(crate::rack_follow::MAX_GROOVE_Q)),
            -1,
            groove_q_text(params.groove_q, track_q),
            has,
        ) {
            params.groove_q = u8::try_from(v).ok();
        }
        y += ROW_H;
        label(&g, left, y, tr("Transpose:"), midi);
        let r = field_rect(vx, y, vw);
        if let Some(v) = drag_value(
            ui,
            &g,
            r,
            "region_transpose",
            params.transpose as i32,
            (-96, 96),
            0,
            signed(params.transpose as i32),
            midi,
        ) {
            params.transpose = v as i8;
        }
        y += ROW_H;
        label(&g, left, y, tr("Velocity:"), midi);
        let r = field_rect(vx, y, vw);
        if let Some(v) = drag_value(
            ui,
            &g,
            r,
            "region_velocity",
            params.velocity as i32,
            (-99, 99),
            0,
            signed(params.velocity as i32),
            midi,
        ) {
            params.velocity = v as i8;
        }
        y += ROW_H;

        // Audio regions: gain, fades and reverse (applied by the engine, file unchanged).
        let audio = has && is_audio;
        let (start_beat, len_beats) = sel.map_or((0.0, 0.0), |(t, r)| {
            let reg = &p.tracks[t].regions[r];
            (p.region_start_beats(reg), p.region_len_beats(reg))
        });
        let bpm = p.tempo_at(start_beat);
        label(&g, left, y, tr("Gain:"), audio);
        let r = field_rect(vx, y, vw);
        if let Some(v) = drag_value(
            ui,
            &g,
            r,
            "region_gain",
            (params.gain_db * 2.0).round() as i32,
            (
                (MIN_REGION_GAIN * 2.0) as i32,
                (MAX_REGION_GAIN * 2.0) as i32,
            ),
            0,
            gain_text(params.gain_db),
            audio,
        ) {
            params.gain_db = v as f32 / 2.0;
        }
        y += ROW_H;
        // Fades move in 1/16-note steps and show in milliseconds, as in Logic.
        let max_fade = (len_beats * FADE_STEPS_PER_BEAT as f64) as i32;
        for (name, key, which) in [
            (tr("Fade In:"), "region_fade_in", 0),
            (tr("Fade Out:"), "region_fade_out", 1),
        ] {
            let beats = if which == 0 {
                params.fade_in
            } else {
                params.fade_out
            };
            label(&g, left, y, name, audio);
            let r = field_rect(vx, y, vw);
            if let Some(v) = drag_value(
                ui,
                &g,
                r,
                key,
                (beats * FADE_STEPS_PER_BEAT as f32).round() as i32,
                (0, max_fade.max(0)),
                0,
                fade_text(beats, bpm),
                audio,
            ) {
                let beats = v as f32 / FADE_STEPS_PER_BEAT as f32;
                if which == 0 {
                    params.fade_in = beats;
                } else {
                    params.fade_out = beats;
                }
            }
            y += ROW_H;
        }
        label(&g, left, y, tr("Curve:"), audio);
        let curve_name = FADE_CURVES
            .iter()
            .find(|(_, c)| *c == params.fade_curve)
            .map_or(tr("Equal Power"), |(t, _)| tr(t));
        if let Some(resp) = popup(
            ui,
            &g,
            field_rect(vx, y, vw),
            "fade_curve",
            curve_name,
            audio,
        ) {
            egui::Popup::menu(&resp).show(|ui| {
                for (t, c) in FADE_CURVES {
                    if ui.selectable_label(params.fade_curve == c, tr(t)).clicked() {
                        params.fade_curve = c;
                        ui.close();
                    }
                }
            });
        }
        y += ROW_H;
        label(&g, left, y, tr("Reverse:"), audio);
        if checkbox(ui, &g, pos2(vx, y), "region_reverse", params.reverse, audio) {
            params.reverse = !params.reverse;
        }
        y += ROW_H;
        // Crossfades with the audio region this one overlaps (Drag: X-Fade sets it too).
        label(&g, left, y, &format!("{}:", tr("X-Fade")), audio);
        if checkbox(ui, &g, pos2(vx, y), "region_xfade", params.crossfade, audio) {
            params.crossfade = !params.crossfade;
        }
        y += ROW_H;

        if let Some(primary) = sel {
            changed_song |=
                crate::region_commands::spread_params(p, &s.tracks, primary, before, params);
            if loop_click {
                changed_song |= crate::region_commands::set_loop(p, &s.tracks, !looped);
            }
        }
        y += 4.0;
    }

    // ---------------- Track
    let ti = p.selected_track.min(p.tracks.len().saturating_sub(1));
    let track_name = p.tracks.get(ti).map_or(String::new(), |t| t.name.clone());
    let hdr = Rect::from_min_size(pos2(left, y), vec2(w, HEADER_H));
    if section_header(
        ui,
        &g,
        hdr,
        "track",
        s.inspector.track_open,
        tr("Track:"),
        &track_name,
    )
    .clicked()
    {
        s.inspector.track_open = !s.inspector.track_open;
    }
    y += HEADER_H + 2.0;
    if s.inspector.track_open && ti < p.tracks.len() {
        let vx = left + VALUE_LEFT;
        let vw = w - VALUE_LEFT - 10.0;
        let audio = p.tracks[ti].kind == TrackKind::Audio;
        let mut tp = p.tracks[ti].params;

        let well = Rect::from_min_size(pos2(vx, y + 2.0), vec2(34.0, 34.0));
        label(&g, left, y + 5.0, tr("Icon:"), true);
        hw::recess(&g, well, 4.0);
        draw_icon(&g, well.shrink(5.0), track_icon(&p.tracks[ti]));
        y += 40.0;
        if !audio {
            let external = p.tracks[ti].kind == TrackKind::ExternalMidi;
            if external {
                // Where this track's notes go: a MIDI output port and a channel.
                label(&g, left, y, tr("MIDI Out Port:"), true);
                let port = p.tracks[ti]
                    .midi_port
                    .clone()
                    .unwrap_or_else(|| tr("No Port").to_string());
                if let Some(resp) =
                    popup(ui, &g, field_rect(vx, y, vw), "midi_out_port", &port, true)
                {
                    egui::Popup::menu(&resp).show(|ui| {
                        let current = p.tracks[ti].midi_port.clone();
                        if ui
                            .selectable_label(current.is_none(), tr("No Port"))
                            .clicked()
                        {
                            p.tracks[ti].midi_port = None;
                            ui.close();
                        }
                        for name in crate::midi_out::ports() {
                            if ui
                                .selectable_label(current.as_deref() == Some(&name), &name)
                                .clicked()
                            {
                                p.tracks[ti].midi_port = Some(name);
                                ui.close();
                            }
                        }
                    });
                }
                y += ROW_H;
                label(&g, left, y, tr("MIDI Out Channel:"), true);
                let r = field_rect(vx, y, vw);
                let channel = p.tracks[ti].midi_channel.clamp(1, 16);
                if let Some(v) = drag_value(
                    ui,
                    &g,
                    r,
                    "midi_out_channel",
                    channel as i32,
                    (1, 16),
                    1,
                    channel.to_string(),
                    true,
                ) {
                    p.tracks[ti].midi_channel = v as u8;
                }
                y += ROW_H;
                y = midi_out_rows(ui, &g, p, ti, (left, vx, vw), y);
                // The sound sent when the track is routed: a program, and a bank (both optional;
                // the top of each range is Off).
                label(&g, left, y, tr("MIDI Program:"), true);
                let program = p.tracks[ti].midi_program.map_or(128, i32::from);
                if let Some(v) = drag_value(
                    ui,
                    &g,
                    field_rect(vx, y, vw),
                    "midi_out_program",
                    program,
                    (0, 128),
                    128,
                    if program == 128 {
                        tr("Off").to_string()
                    } else {
                        program.to_string()
                    },
                    true,
                ) {
                    p.tracks[ti].midi_program = (v < 128).then_some(v as u8);
                }
                y += ROW_H;
                label(&g, left, y, tr("MIDI Bank:"), true);
                let bank = p.tracks[ti].midi_bank.map_or(16384, i32::from);
                if let Some(v) = drag_value(
                    ui,
                    &g,
                    field_rect(vx, y, vw),
                    "midi_out_bank",
                    bank,
                    (0, 16384),
                    16384,
                    if bank == 16384 {
                        tr("Off").to_string()
                    } else {
                        bank.to_string()
                    },
                    true,
                ) {
                    p.tracks[ti].midi_bank = (v < 16384).then_some(v as u16);
                }
                y += ROW_H;
            }
            if !external {
                // The SoundFont instrument this track plays instead of its synth patch.
                label(&g, left, y, tr("SoundFont:"), true);
                let current = p.tracks[ti].soundfont.clone();
                let shown = match &current {
                    None => tr("None").to_string(),
                    Some(sf) => soundfont_label(sf),
                };
                let rect = field_rect(vx, y, vw);
                if let Some(resp) = popup(ui, &g, rect, "soundfont", &shown, true) {
                    egui::Popup::menu(&resp).show(|ui| {
                        if ui.button(tr("Choose SoundFont…")).clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("SoundFont", &["sf2", "SF2"])
                                .pick_file()
                            {
                                let path = path.to_string_lossy().into_owned();
                                // Read the file again, even if it was loaded before.
                                crate::soundfonts::forget(&path);
                                let first = match crate::soundfonts::load(&path) {
                                    Ok(bank) => bank
                                        .presets()
                                        .first()
                                        .map_or((0, 0), |pr| (pr.bank, pr.program)),
                                    Err(e) => {
                                        tracing::warn!("{e}");
                                        (0, 0)
                                    }
                                };
                                p.tracks[ti].soundfont = Some(SoundFontUse {
                                    path,
                                    bank: first.0,
                                    program: first.1,
                                });
                            }
                            ui.close();
                        }
                        if let Some(sf) = current.as_ref() {
                            if let Some(bank) = crate::soundfonts::loaded(&sf.path) {
                                ui.separator();
                                egui::ScrollArea::vertical()
                                    .max_height(320.0)
                                    .show(ui, |ui| {
                                        for preset in bank.presets() {
                                            let picked = preset.bank == sf.bank
                                                && preset.program == sf.program;
                                            if ui.selectable_label(picked, &preset.name).clicked() {
                                                p.tracks[ti].soundfont = Some(SoundFontUse {
                                                    path: sf.path.clone(),
                                                    bank: preset.bank,
                                                    program: preset.program,
                                                });
                                                ui.close();
                                            }
                                        }
                                    });
                            }
                            ui.separator();
                            if ui.button(tr("Remove SoundFont")).clicked() {
                                p.tracks[ti].soundfont = None;
                                ui.close();
                            }
                        }
                    });
                }
                y += ROW_H;
            }
            if crate::midi_routing::holds_midi(&p.tracks[ti]) {
                y = midi_in_rows(ui, &g, p, ti, (left, vx, vw), y);
            }
            label(&g, left, y, tr("Transpose:"), true);
            let r = field_rect(vx, y, vw);
            if let Some(v) = drag_value(
                ui,
                &g,
                r,
                "track_transpose",
                tp.transpose as i32,
                (-96, 96),
                0,
                signed(tp.transpose as i32),
                true,
            ) {
                tp.transpose = v as i8;
            }
            y += ROW_H;
            label(&g, left, y, tr("Velocity:"), true);
            let r = field_rect(vx, y, vw);
            if let Some(v) = drag_value(
                ui,
                &g,
                r,
                "track_velocity",
                tp.velocity as i32,
                (-99, 99),
                0,
                signed(tp.velocity as i32),
                true,
            ) {
                tp.velocity = v as i8;
            }
            y += ROW_H;
            let half = (vw - 4.0) / 2.0;
            label(&g, left, y, tr("Key Limit:"), true);
            let (lo, hi) = tp.key_limit;
            let r1 = field_rect(vx, y, half);
            let r2 = field_rect(vx + half + 4.0, y, half);
            if let Some(v) = drag_value(
                ui,
                &g,
                r1,
                "key_lo",
                lo as i32,
                (0, hi as i32),
                0,
                note_name(lo),
                true,
            ) {
                tp.key_limit.0 = v as u8;
            }
            if let Some(v) = drag_value(
                ui,
                &g,
                r2,
                "key_hi",
                hi as i32,
                (lo as i32, 127),
                127,
                note_name(hi),
                true,
            ) {
                tp.key_limit.1 = v as u8;
            }
            y += ROW_H;
            label(&g, left, y, tr("Vel Limit:"), true);
            let (lo, hi) = tp.vel_limit;
            let r1 = field_rect(vx, y, half);
            let r2 = field_rect(vx + half + 4.0, y, half);
            if let Some(v) = drag_value(
                ui,
                &g,
                r1,
                "vel_lo",
                lo as i32,
                (1, hi as i32),
                1,
                lo.to_string(),
                true,
            ) {
                tp.vel_limit.0 = v as u8;
            }
            if let Some(v) = drag_value(
                ui,
                &g,
                r2,
                "vel_hi",
                hi as i32,
                (lo as i32, 127),
                127,
                hi.to_string(),
                true,
            ) {
                tp.vel_limit.1 = v as u8;
            }
            y += ROW_H;
            y = follow_rack_rows(ui, &g, p, s, ti, &mut tp, (left, vx, vw), y);
        } else {
            // Groove Flex: the audio regions' hits stretched toward a rack's groove.
            y = follow_rack_rows(ui, &g, p, s, ti, &mut tp, (left, vx, vw), y);
        }
        if p.tracks[ti].params != tp {
            p.tracks[ti].params = tp;
            changed_song = true;
        }
        y += 4.0;
    }

    // ---------------- Channel strips: selected track + Stereo Out
    let strips_h = (panel.bottom() - y - 4.0).max(STRIPS_MIN_H);
    if !p.tracks.is_empty() {
        let keys = [StripKey::Track(ti), StripKey::StereoOut];
        let (fx, sends) = (fx_rows_for(p, &keys), send_rows_for(p, &keys));
        let sw = (w - 3.0 - 10.0 - 6.0 - 6.0) / 2.0;
        let d = Density::fit(strips_h, sw, fx, sends);
        let r = rows(y, fx, sends, d);
        for (n, key) in keys.iter().enumerate() {
            let strip = Rect::from_min_size(
                pos2(left + 8.0 + n as f32 * (sw + 6.0), y),
                vec2(sw, strips_h - 6.0),
            );
            channel_strip(
                ui,
                &g,
                strip,
                *key,
                p,
                &mut s.mixer,
                &mut s.tracks,
                meters,
                &r,
                "inspector",
                NameStyle::Plain,
            );
        }
    }

    let content_h = y + strips_h + s.inspector.scroll_y - panel.top();
    s.inspector.scroll_y = s
        .inspector
        .scroll_y
        .clamp(0.0, (content_h - panel.height()).max(0.0));
    // Rebuild the engine song once per gesture, not on every frame of a drag.
    s.inspector.pending_song_change |= changed_song;
    if s.inspector.pending_song_change && !ui.input(|i| i.pointer.any_down()) {
        s.inspector.pending_song_change = false;
        p.song_rev += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_gain_and_fades_read_like_logic() {
        assert_eq!(gain_text(0.0), "0 dB");
        assert_eq!(gain_text(-3.5), "-3.5 dB");
        assert_eq!(gain_text(2.0), "+2.0 dB");
        assert_eq!(fade_text(0.0, 120.0), "0");
        assert_eq!(fade_text(1.0, 120.0), "500 ms", "a beat at 120 bpm");
    }

    #[test]
    fn a_soundfont_setting_names_its_file_and_says_when_it_is_missing() {
        let sf = SoundFontUse {
            path: "/nonexistent/GeneralMIDI.sf2".into(),
            bank: 0,
            program: 0,
        };
        assert!(soundfont_label(&sf).starts_with("GeneralMIDI.sf2"));
    }

    #[test]
    fn a_soundfont_track_draws_and_keeps_its_setting() {
        let mut p = Project::empty();
        p.tracks.clear();
        let mut t = crate::model::Track::new("Organ", TrackKind::Instrument);
        t.soundfont = Some(SoundFontUse {
            path: "/nonexistent/GeneralMIDI.sf2".into(),
            bank: 0,
            program: 19,
        });
        p.tracks.push(t);
        p.selected_track = 0;
        let mut s = UiState::new();
        let meters = Meters::default();
        let mut h = crate::ui_test::Harness::new(360.0, 900.0);
        for _ in 0..3 {
            h.frame(vec![], |ui| show(ui, &mut p, &mut s, &meters));
        }
        assert_eq!(
            p.tracks[0].soundfont.as_ref().map(|s| s.program),
            Some(19),
            "drawing the row changes nothing"
        );
    }

    /// Where the pictures go: `PROWAVE_SHOT_DIR`, else a folder in the temp directory.
    fn shot_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::var_os("PROWAVE_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("prowave-mixer"));
        let _ = std::fs::create_dir_all(&dir);
        dir.join(name)
    }

    /// The Inspector with a region selected, both sections open, and its two strips.
    #[test]
    #[ignore = "pictures"]
    fn inspector_pictures() {
        for (name, track_open) in [("inspector.png", false), ("inspector-track.png", true)] {
            let mut p = Project::demo();
            p.selected_track = 0;
            let mut s = UiState::new();
            s.tracks.select_only(0, 0);
            s.inspector.track_open = track_open;
            let db = |x: f32| 10f32.powf(x / 20.0);
            let meters = Meters {
                tracks: vec![(db(-6.6), db(-7.9)); p.tracks.len()],
                master: (db(-2.4), db(-3.0)),
                ..Meters::default()
            };
            crate::ui_test::render_png(
                244.0,
                980.0,
                2.0,
                theme::BONE(),
                |ui| {
                    theme::apply(ui.ctx());
                    show(ui, &mut p, &mut s, &meters)
                },
                &shot_path(name),
            )
            .unwrap();
        }
    }
}
