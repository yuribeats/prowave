//! Methods for MIDI routing (`midi_routing.rs`): the MIDI ports of this computer, the input a
//! track listens to, and the destinations of an External MIDI track.
use super::params::P;
use super::protocol::RpcError;
use super::registry::{m, p, Method, Reply, Ty};
use super::state;
use super::{ok, Cx};
use crate::midi_routing::{destinations, holds_midi, MidiDest, MAX_OUTS};
use crate::model::TrackKind;
use serde_json::{json, Value};

/// The tracks that listen to input port `port`, or send to output port `port`.
fn tracks_on(cx: &Cx, port: &str, input: bool) -> Vec<Value> {
    let pr = &cx.app.project;
    (pr.tracks.iter().enumerate())
        .filter(|(_, t)| {
            if input {
                holds_midi(t) && t.midi_io.in_port.as_deref() == Some(port)
            } else {
                t.kind == TrackKind::ExternalMidi
                    && destinations(t).iter().any(|(to, _)| to == port)
            }
        })
        .map(|(i, _)| state::strip_id(&cx.core.ids, i).into())
        .collect()
}

fn inputs(cx: &mut Cx, _: &P) -> Result<Reply, RpcError> {
    let open = crate::midi_in::open_ports();
    let connected = crate::midi_in::ports();
    let mut names = connected.clone();
    // The devices tracks name that are not connected now.
    for t in &cx.app.project.tracks {
        if let Some(port) = t.midi_io.in_port.as_ref().filter(|n| !names.contains(n)) {
            names.push(port.clone());
        }
    }
    let ports: Vec<Value> = names
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "connected": connected.contains(name),
                "open": open.contains(name),
                "tracks": tracks_on(cx, name, true),
            })
        })
        .collect();
    ok(json!({
        "inputs": ports,
        "project_input": cx.app.project.midi_in_port,
    }))
}

fn outputs(cx: &mut Cx, _: &P) -> Result<Reply, RpcError> {
    let connected = crate::midi_out::ports();
    let mut names = connected.clone();
    for t in &cx.app.project.tracks {
        if t.kind != TrackKind::ExternalMidi {
            continue;
        }
        for (port, _) in destinations(t) {
            if !names.contains(&port) {
                names.push(port);
            }
        }
    }
    let ports: Vec<Value> = names
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "connected": connected.contains(name),
                "tracks": tracks_on(cx, name, false),
            })
        })
        .collect();
    ok(json!({ "outputs": ports }))
}

/// A track that has a MIDI input: an instrument or an External MIDI track.
fn req_midi_track(cx: &Cx, params: &P) -> Result<usize, RpcError> {
    let ti = state::req_track(&cx.app.project, &cx.core.ids, params, "track")?;
    let t = &cx.app.project.tracks[ti];
    if !holds_midi(t) {
        return Err(RpcError::failed(format!(
            "track \"{}\" has no MIDI input: it is not an instrument or External MIDI track",
            t.name
        )));
    }
    Ok(ti)
}

/// A channel parameter: 1-16, or (with `all`) 0 or "all" for every channel.
fn channel_of(v: &Value, name: &str, all: bool) -> Result<u8, RpcError> {
    let n = match v {
        Value::String(s) if all && s.eq_ignore_ascii_case("all") => Some(0),
        other => other
            .as_f64()
            .filter(|f| f.fract() == 0.0)
            .map(|f| f as i64),
    };
    let lowest = if all { 0 } else { 1 };
    match n {
        Some(n) if (lowest..=16).contains(&n) => Ok(n as u8),
        _ => Err(RpcError::invalid(
            name,
            if all {
                format!("`{name}` is a channel from 1 to 16, or 0 or \"all\" for every channel")
            } else {
                format!("`{name}` is a channel from 1 to 16")
            },
        )),
    }
}

/// A port name parameter (`None`: "" or, with `all`, "all").
fn port_of(v: &Value, name: &str, all: bool) -> Result<Option<String>, RpcError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if s.is_empty() || (all && s.eq_ignore_ascii_case("all")) => Ok(None),
        Value::String(s) if s.chars().count() <= 128 => Ok(Some(s.clone())),
        _ => Err(RpcError::invalid(
            name,
            format!("`{name}` is a port's name (at most 128 characters)"),
        )),
    }
}

pub fn midi_json(cx: &Cx, ti: usize) -> Value {
    let t = &cx.app.project.tracks[ti];
    let open = crate::midi_in::open_ports();
    let mut o = json!({
        "track": state::strip_id(&cx.core.ids, ti),
        "input": {
            "port": t.midi_io.in_port,
            "channel": t.midi_io.in_channel,
            "connected": t.midi_io.in_port.as_ref().map(|n| open.contains(n)),
        },
    });
    if t.kind == TrackKind::ExternalMidi {
        let outs: Vec<Value> = destinations(t)
            .into_iter()
            .map(|(port, channel)| json!({"port": port, "channel": channel}))
            .collect();
        if let Some(map) = o.as_object_mut() {
            map.insert("outputs".into(), outs.into());
        }
    }
    o
}

fn track_midi(cx: &mut Cx, params: &P) -> Result<Reply, RpcError> {
    let ti = req_midi_track(cx, params)?;
    ok(midi_json(cx, ti))
}

fn set_input(cx: &mut Cx, params: &P) -> Result<Reply, RpcError> {
    let ti = req_midi_track(cx, params)?;
    let port = params
        .get("port")
        .map(|v| port_of(v, "port", true))
        .transpose()?;
    let channel = params
        .get("channel")
        .map(|v| channel_of(v, "channel", true))
        .transpose()?;
    let io = &mut cx.app.project.tracks[ti].midi_io;
    if let Some(port) = port {
        io.in_port = port;
    }
    if let Some(channel) = channel {
        io.in_channel = channel;
    }
    ok(midi_json(cx, ti))
}

fn set_outputs(cx: &mut Cx, params: &P) -> Result<Reply, RpcError> {
    let ti = req_midi_track(cx, params)?;
    if cx.app.project.tracks[ti].kind != TrackKind::ExternalMidi {
        return Err(RpcError::failed(format!(
            "track \"{}\" is not an External MIDI track: it sends no MIDI",
            cx.app.project.tracks[ti].name
        )));
    }
    let Some(list) = params.arr("outputs") else {
        return Err(RpcError::invalid(
            "outputs",
            "`outputs` is needed: a list of {port, channel}, the first one first ([] for none)",
        ));
    };
    if list.len() > MAX_OUTS {
        return Err(RpcError::invalid(
            "outputs",
            format!("a track has {MAX_OUTS} destinations at most"),
        ));
    }
    let mut dests: Vec<(String, u8)> = Vec::new();
    for item in list {
        let port = item.get("port").map(|v| port_of(v, "outputs", false));
        let Some(Ok(Some(port))) = port else {
            return Err(RpcError::invalid(
                "outputs",
                "every destination needs `port`: an output port's name",
            ));
        };
        let channel = match item.get("channel") {
            Some(v) => channel_of(v, "outputs", false)?,
            None => 1,
        };
        if !dests.contains(&(port.clone(), channel)) {
            dests.push((port, channel));
        }
    }
    let t = &mut cx.app.project.tracks[ti];
    let mut dests = dests.into_iter();
    match dests.next() {
        Some((port, channel)) => {
            t.midi_port = Some(port);
            t.midi_channel = channel;
        }
        None => t.midi_port = None,
    }
    t.midi_io.outs = dests
        .map(|(port, channel)| MidiDest { port, channel })
        .collect();
    ok(midi_json(cx, ti))
}

#[rustfmt::skip]
pub fn methods() -> Vec<Method> {
    let track = || {
        p(
            "track",
            Ty::Any,
            "the track: its id (\"t3\"), its name, or its number in the list (from 1)",
        )
        .req()
    };
    vec![
        m("midi.inputs", "The MIDI input ports of this computer. Pro Wave listens to all of them at once (not the system's Through port, and not the port MIDI Time Code comes from); a track hears the ones its MIDI input lets through.",
            vec![],
            "{inputs: [{name, connected, open: Pro Wave is listening to it, tracks: the tracks whose input names it}], project_input: the port All means while it is set (Project Settings > MIDI), or null}; a port a track names that is not connected is listed with connected false", inputs),
        m("midi.outputs", "The MIDI output ports of this computer, and the ports External MIDI tracks send to.",
            vec![],
            "{outputs: [{name, connected, tracks: the tracks that send to it}]}", outputs),
        m("track.midi", "The MIDI routing of an instrument or External MIDI track: the input it listens to and, for an External MIDI track, where its notes go.",
            vec![track()],
            "{track, input: {port: a device's name or null for All, channel: 1-16 or 0 for All, connected}, outputs?: [{port, channel}] the first one first}", track_midi),
        m("track.set_midi_input", "Sets the MIDI input of an instrument or External MIDI track. A track that names a port hears that device whether or not it is selected, and what it takes does not also go to the selected track; a track on All hears what no other track takes while it is selected or record-enabled. The port is kept by name: one that is not connected is heard again when it is plugged in. Only what is named changes.",
            vec![
                track(),
                p("port", Ty::Any, "the input port's name as midi.inputs gives it; \"all\" for All"),
                p("channel", Ty::Any, "the channel listened to, 1 to 16; 0 or \"all\" for every channel"),
            ],
            "the routing, as track.midi gives it", set_input).changes(),
        m("track.set_midi_outputs", "Sets every destination of an External MIDI track at once: the first is the track's MIDI Out Port and Channel, the others follow it. Notes, controllers, pitch bend and pressure go to each; the same port and channel twice counts once.",
            vec![
                track(),
                p("outputs", Ty::Arr, "the destinations as [{port: an output port's name as midi.outputs gives it, channel: 1 to 16 (default 1)}], 8 at most; [] sends nowhere").req(),
            ],
            "the routing, as track.midi gives it", set_outputs).changes(),
    ]
}
