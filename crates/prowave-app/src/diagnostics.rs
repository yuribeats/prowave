//! Help > Show Log in Finder and Help > Copy Diagnostics, and the facts `debug.info` gives:
//! the version, the system, the audio device and its settings, the MIDI ports, how many
//! plug-ins there are and the project's file. The report on the clipboard is those facts and
//! the last [`REPORT_LINES`] events of the debug log (`debug_log.rs`). Nothing is sent
//! anywhere: the report goes where the user pastes it.
use crate::debug_log::{self, Area};
use crate::App;
use serde_json::{json, Value};

/// How many of the log's last events the report holds.
pub const REPORT_LINES: usize = 200;

/// What the Help menu asked for (done on the next frame, where the app and the clipboard
/// are at hand).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    ShowLog,
    Copy,
}

/// The system and its version: "macOS 15.6" (`ProductVersion` of the system's own version
/// file), elsewhere the system's name.
pub fn os_version() -> String {
    if cfg!(target_os = "macos") {
        let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
            .unwrap_or_default();
        match product_version(&plist) {
            Some(v) => format!("macOS {v}"),
            None => "macOS".to_string(),
        }
    } else {
        std::env::consts::OS.to_string()
    }
}

/// The string after the `ProductVersion` key of a version property list.
fn product_version(plist: &str) -> Option<&str> {
    let after = plist.split("<key>ProductVersion</key>").nth(1)?;
    let value = after.split("<string>").nth(1)?;
    value.split("</string>").next().map(str::trim)
}

/// The first line of a run in the log: what is running, on what.
pub fn start_line() -> String {
    format!(
        "start: {} {}, {}, pid {}",
        crate::APP_NAME,
        crate::about_version(),
        os_version(),
        std::process::id()
    )
}

/// Writes to the debug log when an audio device comes or goes (macOS): the device list is
/// read every two seconds on a thread of its own, since nothing tells the app when the
/// device it plays on is unplugged or switched off.
pub fn watch_audio_devices() {
    #[cfg(target_os = "macos")]
    {
        let look = || -> Vec<String> {
            prowave_engine::duplex::devices()
                .into_iter()
                .map(|d| {
                    format!(
                        "{} (uid {}, {} in / {} out)",
                        d.name, d.uid, d.inputs, d.outputs
                    )
                })
                .collect()
        };
        let watch = move || {
            let mut before = look();
            debug_log::info(Area::Audio, format!("audio devices: {}", before.join("; ")));
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let now = look();
                let (new, gone) = debug_log::changes(&before, &now);
                for d in gone {
                    debug_log::warn(Area::Audio, format!("device lost: {d}"));
                }
                for d in new {
                    debug_log::info(Area::Audio, format!("device appeared: {d}"));
                }
                before = now;
            }
        };
        if let Err(e) = std::thread::Builder::new()
            .name("audio-device-watch".into())
            .spawn(watch)
        {
            debug_log::warn(Area::Audio, format!("audio devices are not watched: {e}"));
        }
    }
}

/// The facts, as `debug.info` returns them.
pub fn info(app: &App) -> Value {
    let audio = match app.sync.as_ref() {
        Some(sync) => {
            let e = &sync.engine;
            let (output_uid, input_uid) = e.device_uids();
            json!({
                "device": e.device_name(),
                "output_uid": output_uid,
                "input_uid": input_uid,
                "sample_rate": e.sample_rate(),
                "buffer_frames": e.buffer_frames(),
                "mode": app.ui.modes.mode.name(),
                "overloads": sync.overloads(),
            })
        }
        None => Value::Null,
    };
    let list = &app.ui.mixer.au_list;
    let vst3 = list
        .iter()
        .filter(|c| !crate::plugins::is_au_id(&c.id))
        .count();
    json!({
        "app": {
            "name": crate::APP_NAME,
            "version": env!("CARGO_PKG_VERSION"),
            "commit": option_env!("PROWAVE_COMMIT").unwrap_or(""),
            "os": os_version(),
            "pid": std::process::id(),
            "log": debug_log::path().map(|p| p.display().to_string()),
        },
        "audio": audio,
        "midi": {
            "inputs_open": crate::midi_in::open_ports(),
            "outputs": crate::midi_out::ports(),
        },
        "plugins": {
            "audio_units": list.len() - vst3,
            "vst3": vst3,
            "instruments": list.iter().filter(|c| c.instrument).count(),
            "quarantined": crate::plugins::quarantined().len(),
            "running": app.plugins.running_count(),
        },
        "project": {
            "name": app.project.name,
            "path": app.path.as_ref().map(|p| p.display().to_string()),
            "tracks": app.project.tracks.len(),
            "unsaved_changes": app.has_unsaved_changes(),
        },
    })
}

/// The report Copy Diagnostics puts on the clipboard: the facts, one a line, then the log's
/// last events.
pub fn report(info: &Value, log: &[String]) -> String {
    let mut out = String::from("Pro Wave diagnostics\n");
    let text = |v: &Value| match v {
        Value::Null => "none".to_string(),
        Value::String(s) => s.clone(),
        Value::Array(a) if a.is_empty() => "none".to_string(),
        Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string))
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    };
    for (group, facts) in info.as_object().into_iter().flatten() {
        match facts.as_object() {
            Some(facts) => {
                for (name, v) in facts {
                    out.push_str(&format!("{group}.{name}: {}\n", text(v)));
                }
            }
            None => out.push_str(&format!("{group}: {}\n", text(facts))),
        }
    }
    out.push_str(&format!("\nLast {} log events:\n", log.len()));
    for line in log {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Shows `file` in the Finder (elsewhere: opens its folder).
fn reveal(file: &std::path::Path) -> std::io::Result<()> {
    // A test never opens a window.
    if cfg!(test) {
        return Ok(());
    }
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg("-R").arg(file);
        c
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("explorer");
        c.arg(file.parent().unwrap_or(file));
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(file.parent().unwrap_or(file));
        c
    };
    cmd.spawn().map(|_| ())
}

impl App {
    /// Does what Help > Show Log in Finder or Help > Copy Diagnostics asked for.
    pub(crate) fn run_debug_cmd(&mut self, ctx: &egui::Context) {
        match self.ui.debug_cmd.take() {
            Some(Cmd::ShowLog) => {
                if let Some(file) = debug_log::path() {
                    if let Err(e) = reveal(&file) {
                        debug_log::warn(Area::App, format!("cannot show the log: {e}"));
                    }
                }
            }
            Some(Cmd::Copy) => {
                let text = report(&info(self), &debug_log::tail(REPORT_LINES, None, None));
                ctx.copy_text(text);
                debug_log::info(Area::App, "diagnostics copied to the clipboard");
            }
            None => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_version_is_read_from_its_version_file() {
        let plist = "<dict>\n\t<key>ProductName</key>\n\t<string>macOS</string>\n\t\
                     <key>ProductVersion</key>\n\t<string>15.6.1</string>\n</dict>";
        assert_eq!(product_version(plist), Some("15.6.1"));
        assert_eq!(product_version("<dict></dict>"), None);
        if cfg!(target_os = "macos") {
            let v = os_version();
            assert!(
                v.strip_prefix("macOS ")
                    .is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit())),
                "{v}"
            );
        }
        assert!(start_line().starts_with(&format!("start: {} ", crate::APP_NAME)));
        assert!(start_line().contains(env!("CARGO_PKG_VERSION")));
    }

    #[cfg(unix)]
    #[test]
    fn the_report_is_the_facts_and_the_logs_last_events() {
        let app = crate::control_api::headless::app_without_window(None);
        let info = info(&app);
        for group in ["app", "audio", "midi", "plugins", "project"] {
            assert!(info.get(group).is_some(), "{group}: {info}");
        }
        assert_eq!(info["app"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(info["audio"], Value::Null, "no engine here");
        assert_eq!(info["project"]["tracks"], app.project.tracks.len());
        let log = vec!["2026-11-27 10:00:00.000 INFO  app     start".to_string()];
        let text = report(&info, &log);
        assert!(text.contains(&format!("app.version: {}\n", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains("audio: none\n"), "{text}");
        assert!(text.contains("project.path: none\n"), "{text}");
        assert!(text.contains("plugins.quarantined: "), "{text}");
        assert!(text.ends_with("Last 1 log events:\n2026-11-27 10:00:00.000 INFO  app     start\n"));
    }
}
