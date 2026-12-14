//! MIDI input: every MIDI input port of this computer is open at once (not the system's
//! "Through" port, and not a port another input has to itself), and each note message is handed
//! to the app with the device it came from and its channel, for `midi_routing.rs` to send to
//! the tracks that listen to it. Ports that come and go are followed while the app runs.

use crate::recorder::LiveNote;
use midir::{MidiInput, MidiInputConnection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the ports are looked at again (a device plugged in or pulled out). On macOS the
/// system also says when one came or went.
const RESCAN: Duration = Duration::from_secs(3);

/// A message from a device: the port's name, the channel (1-16) and what was played.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub device: Arc<str>,
    pub channel: u8,
    pub note: LiveNote,
}

/// The input ports open now, for the interface (which devices are there).
static OPEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The names of the input ports that are open now.
pub fn open_ports() -> Vec<String> {
    OPEN.lock().map(|o| o.clone()).unwrap_or_default()
}

/// The names of the MIDI input ports on this computer, without the system's "Through" port.
pub fn ports() -> Vec<String> {
    crate::clock_in::ports()
}

pub struct MidiIn {
    /// The open ports, by name. Two devices of the same name are two entries.
    conns: Vec<(String, MidiInputConnection<()>)>,
    /// Ports another input uses (MIDI Time Code): this one leaves them alone, since some
    /// systems let only one program or connection open a port.
    avoided: Vec<String>,
    tx: SyncSender<Event>,
    rx: Receiver<Event>,
    last_scan: Option<Instant>,
    /// The output ports at the last look (`None`: not looked yet), for the debug log.
    outputs: Option<Vec<String>>,
    /// Set by the system's notice that a device came or went (macOS).
    changed: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    notify: Option<coremidi::Client>,
    /// The window, woken when a message arrives or a device comes or goes.
    ctx: Option<egui::Context>,
}

/// Whether the keyboard input opens a port of this name.
fn usable(name: &str, avoided: &[String]) -> bool {
    !name.is_empty()
        && !name.to_lowercase().contains("through")
        && !avoided.iter().any(|a| a == name)
}

/// Names for a log line: "A, B", or "none".
fn list_text(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    }
}

/// What a look at the ports asks for: the ports to open (indices into `names`) and the
/// connections to close (indices into `open`). A port that is open stays open and is never
/// opened twice; when the number of devices of one name changes, all of that name are opened
/// again, since nothing says which of them went.
fn plan(names: &[String], open: &[String], avoided: &[String]) -> (Vec<usize>, Vec<usize>) {
    let count = |list: &[String], name: &str| list.iter().filter(|n| *n == name).count();
    let keeps = |name: &str| usable(name, avoided) && count(names, name) == count(open, name);
    let to_open = (0..names.len())
        .filter(|&i| usable(&names[i], avoided) && !keeps(&names[i]))
        .collect();
    let to_close = (0..open.len()).filter(|&i| !keeps(&open[i])).collect();
    (to_open, to_close)
}

/// The channel (1-16) and the event of a raw MIDI message (see [`parse`]).
pub fn parse_channel(msg: &[u8]) -> Option<(u8, LiveNote)> {
    let note = parse(msg)?;
    Some(((msg[0] & 0x0f) + 1, note))
}

/// The note, sustain pedal, pitch bend or channel pressure in a raw MIDI message, if it is one
/// (Note On with velocity 0 is a Note Off), whatever its channel ([`parse_channel`] gives that).
/// Other messages are ignored.
pub fn parse(msg: &[u8]) -> Option<LiveNote> {
    let status = *msg.first()?;
    match status & 0xf0 {
        // Pitch bend: two data bytes, the least significant 7 bits first.
        0xe0 => {
            let [_, lsb, msb, ..] = *msg else {
                return None;
            };
            (lsb <= 127 && msb <= 127).then_some(LiveNote::Bend {
                val: u16::from(lsb) | (u16::from(msb) << 7),
            })
        }
        // Channel pressure: one data byte.
        0xd0 => {
            let [_, val, ..] = *msg else {
                return None;
            };
            (val <= 127).then_some(LiveNote::Pressure { val })
        }
        _ => {
            let [_, pitch, vel, ..] = *msg else {
                return None;
            };
            if pitch > 127 {
                return None;
            }
            match status & 0xf0 {
                0xb0 if pitch == crate::recorder::SUSTAIN => {
                    Some(LiveNote::Sustain { val: vel.min(127) })
                }
                0xb0 => Some(LiveNote::Cc {
                    cc: pitch,
                    val: vel.min(127),
                }),
                0x90 if vel > 0 => Some(LiveNote::On {
                    pitch,
                    vel: vel.min(127),
                }),
                0x90 | 0x80 => Some(LiveNote::Off { pitch }),
                _ => None,
            }
        }
    }
}

impl MidiIn {
    /// Opens every input port there is. `ctx`: the window to wake when something arrives.
    pub fn new(ctx: Option<egui::Context>) -> Self {
        // Bounded: a device that floods the port cannot fill the memory.
        let (tx, rx) = sync_channel(4096);
        let mut midi = Self {
            conns: Vec::new(),
            avoided: Vec::new(),
            tx,
            rx,
            last_scan: None,
            outputs: None,
            changed: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "macos")]
            notify: None,
            ctx,
        };
        midi.scan();
        midi
    }

    /// Whether the port named `name` is open.
    pub fn is_open(&self, name: &str) -> bool {
        self.conns.iter().any(|c| c.0 == name)
    }

    /// Keeps away from the ports named in `names`: a connection to one is closed, and a port
    /// no longer named is opened again.
    pub fn avoid(&mut self, names: &[&str]) {
        if self
            .avoided
            .iter()
            .map(String::as_str)
            .eq(names.iter().copied())
        {
            return;
        }
        self.avoided = names.iter().map(|n| n.to_string()).collect();
        // Look again at once.
        self.last_scan = None;
    }

    /// Opens the ports that came and closes those that went.
    fn scan(&mut self) {
        self.last_scan = Some(Instant::now());
        self.changed.store(false, Ordering::Relaxed);
        #[cfg(target_os = "macos")]
        if self.notify.is_none() {
            let (changed, ctx) = (self.changed.clone(), self.ctx.clone());
            self.notify = coremidi::Client::new_with_notifications(
                "Pro Wave inputs",
                move |_n: &coremidi::Notification| {
                    changed.store(true, Ordering::Relaxed);
                    if let Some(ctx) = &ctx {
                        ctx.request_repaint();
                    }
                },
            )
            .ok();
        }
        let names: Vec<String> = {
            let Ok(input) = MidiInput::new(crate::APP_NAME) else {
                return;
            };
            (input.ports().iter())
                .map(|p| input.port_name(p).unwrap_or_default())
                .collect()
        };
        // The output ports are looked at here too, for the debug log only: nothing else
        // watches them come and go.
        let outputs = crate::midi_out::ports();
        if let Some(before) = self.outputs.as_ref() {
            let (new, gone) = crate::debug_log::changes(before, &outputs);
            for name in new {
                tracing::info!("MIDI output port appeared: {name}");
            }
            for name in gone {
                tracing::info!("MIDI output port disappeared: {name}");
            }
        } else {
            tracing::info!("MIDI output ports: {}", list_text(&outputs));
            tracing::info!("MIDI input ports: {}", list_text(&names));
        }
        self.outputs = Some(outputs);
        let open: Vec<String> = self.conns.iter().map(|c| c.0.clone()).collect();
        let (to_open, to_close) = plan(&names, &open, &self.avoided);
        for &i in to_close.iter().rev() {
            let (name, _) = self.conns.remove(i);
            tracing::info!("MIDI input port disappeared or closed: {name}");
        }
        for i in to_open {
            // Which of the devices of this name it is.
            let nth = names[..i].iter().filter(|n| **n == names[i]).count();
            self.open(&names[i], nth);
        }
        if let Ok(mut o) = OPEN.lock() {
            *o = self.conns.iter().map(|c| c.0.clone()).collect();
        }
    }

    /// Opens the `nth` port named `name`.
    fn open(&mut self, name: &str, nth: usize) {
        let Ok(input) = MidiInput::new(crate::APP_NAME) else {
            return;
        };
        let Some(port) = input
            .ports()
            .into_iter()
            .filter(|p| input.port_name(p).is_ok_and(|n| n == name))
            .nth(nth)
        else {
            return;
        };
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let device: Arc<str> = Arc::from(name);
        // Whether anything has arrived from this port since it was opened. The callback runs
        // on the system's MIDI thread, not the audio thread: it may write to the log.
        let heard = AtomicBool::new(false);
        match input.connect(
            &port,
            "prowave-in",
            move |_stamp, msg, _| {
                if !heard.swap(true, Ordering::Relaxed) {
                    tracing::info!("first data from {device} ({} bytes)", msg.len());
                }
                if let Some((channel, note)) = parse_channel(msg) {
                    let _ = tx.try_send(Event {
                        device: device.clone(),
                        channel,
                        note,
                    });
                    if let Some(ctx) = &ctx {
                        ctx.request_repaint();
                    }
                }
            },
            (),
        ) {
            Ok(connection) => {
                tracing::info!("MIDI input port opened: {name}");
                self.conns.push((name.to_string(), connection));
            }
            Err(e) => tracing::warn!("cannot open MIDI input {name}: {e}"),
        }
    }

    /// Appends what was played since the last call to `out`, in arrival order.
    pub fn poll(&mut self, out: &mut Vec<Event>) {
        if self.changed.load(Ordering::Relaxed)
            || self.last_scan.is_none_or(|t| t.elapsed() >= RESCAN)
        {
            self.scan();
        }
        while let Ok(event) = self.rx.try_recv() {
            out.push(event);
        }
        // A device plugged in while the window is still is found at the next look.
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint_after(RESCAN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_messages_become_live_notes_on_any_channel() {
        assert_eq!(
            parse(&[0x90, 60, 100]),
            Some(LiveNote::On {
                pitch: 60,
                vel: 100
            })
        );
        assert_eq!(
            parse(&[0x93, 72, 1]),
            Some(LiveNote::On { pitch: 72, vel: 1 })
        );
        assert_eq!(parse(&[0x80, 60, 64]), Some(LiveNote::Off { pitch: 60 }));
        // Note On with velocity 0 is a Note Off.
        assert_eq!(parse(&[0x90, 60, 0]), Some(LiveNote::Off { pitch: 60 }));
    }

    #[test]
    fn the_sustain_pedal_is_controller_64() {
        assert_eq!(
            parse(&[0xb0, 64, 127]),
            Some(LiveNote::Sustain { val: 127 })
        );
        assert_eq!(parse(&[0xb2, 64, 0]), Some(LiveNote::Sustain { val: 0 }));
    }

    #[test]
    fn pitch_bend_and_channel_pressure_are_live_events() {
        assert_eq!(
            parse(&[0xe0, 0, 64]),
            Some(LiveNote::Bend { val: 8192 }),
            "centre"
        );
        assert_eq!(
            parse(&[0xe3, 0x7f, 0x7f]),
            Some(LiveNote::Bend { val: 16383 })
        );
        assert_eq!(parse(&[0xe0, 0, 0]), Some(LiveNote::Bend { val: 0 }));
        assert_eq!(parse(&[0xd0, 90]), Some(LiveNote::Pressure { val: 90 }));
        assert_eq!(parse(&[0xd1, 127]), Some(LiveNote::Pressure { val: 127 }));
        assert_eq!(parse(&[0xe0, 0]), None, "cut short");
        assert_eq!(parse(&[0xd0]), None, "cut short");
    }

    #[test]
    fn control_changes_become_live_cc_events() {
        assert_eq!(
            parse(&[0xb0, 1, 127]),
            Some(LiveNote::Cc { cc: 1, val: 127 }),
            "modulation wheel"
        );
        assert_eq!(
            parse(&[0xb5, 14, 64]),
            Some(LiveNote::Cc { cc: 14, val: 64 }),
            "knob CC"
        );
        assert_eq!(
            parse_channel(&[0xb3, 74, 100]),
            Some((4, LiveNote::Cc { cc: 74, val: 100 }))
        );
    }

    #[test]
    fn other_messages_are_ignored() {
        assert_eq!(parse(&[0xc0, 5]), None, "program change");
        assert_eq!(parse(&[0xf8]), None, "clock");
        assert_eq!(parse(&[0x90, 60]), None, "cut short");
        assert_eq!(parse(&[0x90, 200, 100]), None, "pitch out of range");
        assert_eq!(parse(&[]), None);
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn the_channel_of_a_message_is_kept() {
        assert_eq!(
            parse_channel(&[0x90, 60, 100]),
            Some((
                1,
                LiveNote::On {
                    pitch: 60,
                    vel: 100
                }
            ))
        );
        assert_eq!(
            parse_channel(&[0x89, 36, 0]),
            Some((10, LiveNote::Off { pitch: 36 }))
        );
        assert_eq!(
            parse_channel(&[0xbf, 64, 127]),
            Some((16, LiveNote::Sustain { val: 127 }))
        );
        assert_eq!(
            parse_channel(&[0xe2, 0, 64]),
            Some((3, LiveNote::Bend { val: 8192 }))
        );
        assert_eq!(
            parse_channel(&[0xd4, 90]),
            Some((5, LiveNote::Pressure { val: 90 }))
        );
        assert_eq!(parse_channel(&[0xf8]), None);
        assert_eq!(parse_channel(&[]), None);
    }

    #[test]
    fn every_port_is_opened_once_and_the_through_port_never() {
        let there = names(&["Midi Through", "KOMPLETE KONTROL A49", "OP-1", ""]);
        // Nothing open yet: both keyboards, not the Through port or a nameless one.
        assert_eq!(plan(&there, &[], &[]), (vec![1, 2], vec![]));
        // Both open: nothing to do, and nothing is opened twice.
        let open = names(&["KOMPLETE KONTROL A49", "OP-1"]);
        assert_eq!(plan(&there, &open, &[]), (vec![], vec![]));
        // One open: only the other is opened.
        assert_eq!(plan(&there, &names(&["OP-1"]), &[]), (vec![1], vec![]));
    }

    #[test]
    fn a_port_that_comes_is_opened_and_one_that_goes_is_closed() {
        let open = names(&["Keys A", "Keys B"]);
        assert_eq!(plan(&names(&["Keys A"]), &open, &[]), (vec![], vec![1]));
        assert_eq!(plan(&[], &open, &[]), (vec![], vec![0, 1]));
        let more = names(&["Keys A", "Keys B", "Keys C"]);
        assert_eq!(plan(&more, &open, &[]), (vec![2], vec![]));
    }

    #[test]
    fn a_port_another_input_uses_is_left_alone() {
        let there = names(&["Keys A", "Sync Box"]);
        let avoided = names(&["Sync Box"]);
        assert_eq!(plan(&there, &[], &avoided), (vec![0], vec![]));
        // It was open when the other input took it: closed.
        let open = names(&["Keys A", "Sync Box"]);
        assert_eq!(plan(&there, &open, &avoided), (vec![], vec![1]));
        // Given back: opened again.
        assert_eq!(plan(&there, &names(&["Keys A"]), &[]), (vec![1], vec![]));
    }

    #[test]
    fn two_devices_of_one_name_are_both_opened() {
        let there = names(&["Pad", "Pad"]);
        assert_eq!(plan(&there, &[], &[]), (vec![0, 1], vec![]));
        assert_eq!(plan(&there, &names(&["Pad", "Pad"]), &[]), (vec![], vec![]));
        // One of the two went: nothing says which, so the one left is opened again.
        assert_eq!(
            plan(&names(&["Pad"]), &names(&["Pad", "Pad"]), &[]),
            (vec![0], vec![0, 1])
        );
        // A second one came.
        assert_eq!(plan(&there, &names(&["Pad"]), &[]), (vec![0, 1], vec![0]));
    }
}
