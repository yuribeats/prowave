//! The debug log: `~/Library/Logs/Pro Wave/prowave.log` on macOS (elsewhere `logs/` in the
//! settings folder). One line an event, so that what the app did, and when, can be read
//! afterwards:
//!
//! ```text
//! 2026-11-27 14:03:05.123 INFO  audio   audio MOTU M4 (Core Audio duplex, 128 frames at 48000 Hz, …)
//! ```
//!
//! the time on this computer's clock, the level (`INFO`, `WARN`, `ERROR`), the area (`app`,
//! `audio`, `midi`, `plugin`, `project`, `bounce`, `record`, `control`) and the message. A
//! message of several lines (a panic's backtrace) goes on with lines that start with spaces.
//!
//! Where the lines come from: the app's own calls ([`info`], [`warn`], [`error`]), and every
//! `tracing` event of Pro Wave's crates at INFO or above and of other crates at WARN or above
//! ([`FileLayer`]; the engine has no other way here). The status line's texts are written by
//! [`StatusWatch`], the engine's overload counters by [`OverloadReport`].
//!
//! The audio thread never comes here: it counts into atomics the interface reads
//! (`Shared::late_callbacks` and the rest), and the interface writes the line. Writing takes a
//! lock and a file, so nothing that runs in `EngineCore::process` may call this module.
//!
//! The file is turned over at [`MAX_BYTES`]: `prowave.log` becomes `prowave.1.log`, that one
//! `prowave.2.log`, and so on up to [`KEEP`] old files. A line that is the same as the one
//! before it, within a second of it, is not written again; the next different line is preceded
//! by how often it was repeated. A log that cannot be written is given up on without a word:
//! nothing here may disturb the app. Nothing is sent anywhere, and no audio, MIDI notes,
//! plug-in settings or file contents are written.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// The log's file name in its folder.
pub const FILE_NAME: &str = "prowave.log";
/// The size at which the file is turned over.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// How many old files are kept beside the current one.
pub const KEEP: usize = 3;
/// A line the same as the last one is left out when it comes within this time of it.
const SAME_WITHIN: Duration = Duration::from_secs(1);
/// The most one message takes (a backtrace can be long).
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub const NAMES: &'static [&'static str] = &["info", "warn", "error"];

    fn label(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }

    /// From its name in a line or in a `debug.log` call, in any case.
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "info" => Some(Level::Info),
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }
}

/// The part of the app a line is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Area {
    App,
    Audio,
    Midi,
    Plugin,
    Project,
    Bounce,
    Record,
    Control,
}

impl Area {
    pub const NAMES: &'static [&'static str] = &[
        "app", "audio", "midi", "plugin", "project", "bounce", "record", "control",
    ];

    pub fn name(self) -> &'static str {
        match self {
            Area::App => "app",
            Area::Audio => "audio",
            Area::Midi => "midi",
            Area::Plugin => "plugin",
            Area::Project => "project",
            Area::Bounce => "bounce",
            Area::Record => "record",
            Area::Control => "control",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "app" => Area::App,
            "audio" => Area::Audio,
            "midi" => Area::Midi,
            "plugin" => Area::Plugin,
            "project" => Area::Project,
            "bounce" => Area::Bounce,
            "record" => Area::Record,
            "control" => Area::Control,
            _ => return None,
        })
    }

    /// The area of a `tracing` event, from the module it was written in
    /// (`prowave_engine::output`, `prowave::midi_in`, …).
    pub fn of_target(target: &str) -> Self {
        if target.contains("control_api") {
            return Area::Control;
        }
        let module = target.split("::").nth(1).unwrap_or("");
        // An event that names its area itself (`target: "prowave::audio"`).
        if let Some(area) = Area::parse(module) {
            return area;
        }
        let starts = |list: &[&str]| list.iter().any(|m| module.starts_with(m));
        if starts(&["midi_", "mtc_in", "clock_in", "clock_follow", "sysex"]) {
            Area::Midi
        } else if starts(&["bounce"]) {
            Area::Bounce
        } else if starts(&["recorder", "takes", "take_pack"]) {
            Area::Record
        } else if module == "au" || starts(&["au_", "plugin", "vst3", "free_plugins"]) {
            Area::Plugin
        } else if starts(&[
            "output",
            "duplex",
            "wasapi",
            "capture",
            "rt_thread",
            "disk",
            "mapped",
            "prerender",
            "audio_rec",
            "engine_sync",
            "engine_mode",
        ]) {
            Area::Audio
        } else if starts(&[
            "autosave",
            "recovery",
            "project_io",
            "file_commands",
            "import",
            "recent_files",
            "open_documents",
        ]) {
            Area::Project
        } else {
            Area::App
        }
    }
}

/// One line as it is written: `2026-11-27 14:03:05.123 INFO  audio   message`. The lines
/// after a message's first are indented, so that a line that starts with a digit always
/// begins an event.
pub fn format_line(at: SystemTime, level: Level, area: Area, message: &str) -> String {
    let mut message = message.trim_end();
    if message.len() > MAX_MESSAGE_BYTES {
        let mut end = MAX_MESSAGE_BYTES;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message = &message[..end];
    }
    let mut out = format!(
        "{} {:<5} {:<7} ",
        crate::recovery::local_time_millis_text(at),
        level.label(),
        area.name()
    );
    for (i, line) in message.lines().enumerate() {
        if i > 0 {
            out.push_str("\n    ");
        }
        out.push_str(line.trim_end_matches('\r'));
    }
    out.push('\n');
    out
}

/// The level and area of a line [`format_line`] made (`None`: a line that goes on the event
/// before it, or something else).
pub fn parse_line(line: &str) -> Option<(Level, Area)> {
    if !line.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut words = line.split_ascii_whitespace().skip(2);
    let level = Level::parse(words.next()?)?;
    let area = Area::parse(words.next()?)?;
    Some((level, area))
}

/// The last `count` events of `text` that are about `area` (any, when `None`) and at `level`
/// or above, oldest first. An event's further lines come with it.
pub fn filter_tail(
    text: &str,
    count: usize,
    area: Option<Area>,
    level: Option<Level>,
) -> Vec<String> {
    let mut events: Vec<String> = Vec::new();
    let mut taking = false;
    for line in text.lines() {
        match parse_line(line) {
            Some((l, a)) => {
                taking = area.is_none_or(|want| want == a) && level.is_none_or(|min| l >= min);
                if taking {
                    events.push(line.to_string());
                }
            }
            None => {
                if let (true, Some(last)) = (taking, events.last_mut()) {
                    last.push('\n');
                    last.push_str(line);
                }
            }
        }
    }
    let from = events.len().saturating_sub(count);
    events.split_off(from)
}

/// The log in one folder.
pub struct Log {
    dir: PathBuf,
    file: Option<std::fs::File>,
    size: u64,
    max_bytes: u64,
    keep: usize,
    /// The last line written, without its time, and when it last came.
    last: Option<(Level, Area, String, SystemTime)>,
    /// How often it came again and was left out.
    repeats: u32,
}

impl Log {
    /// The log in `dir`, which is made if it is not there. A folder or file that cannot be
    /// made leaves a log that writes nothing.
    pub fn open(dir: &Path) -> Self {
        Self::with_limits(dir, MAX_BYTES, KEEP)
    }

    pub fn with_limits(dir: &Path, max_bytes: u64, keep: usize) -> Self {
        let mut log = Self {
            dir: dir.to_path_buf(),
            file: None,
            size: 0,
            max_bytes: max_bytes.max(1),
            keep,
            last: None,
            repeats: 0,
        };
        log.reopen();
        log
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn old_path(&self, n: usize) -> PathBuf {
        self.dir.join(format!("prowave.{n}.log"))
    }

    fn reopen(&mut self) {
        self.file = std::fs::create_dir_all(&self.dir)
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.path())
            })
            .ok();
        self.size = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.len());
    }

    /// The current file becomes `prowave.1.log`, the old ones move up one, and the oldest
    /// beyond [`Log::keep`] goes.
    fn turn_over(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(self.old_path(self.keep.max(1)));
        for n in (1..self.keep).rev() {
            let _ = std::fs::rename(self.old_path(n), self.old_path(n + 1));
        }
        if self.keep == 0 {
            let _ = std::fs::remove_file(self.path());
        } else {
            let _ = std::fs::rename(self.path(), self.old_path(1));
        }
        self.reopen();
    }

    fn put(&mut self, text: &str) {
        if self.size > 0 && self.size + text.len() as u64 > self.max_bytes {
            self.turn_over();
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if file.write_all(text.as_bytes()).is_ok() {
            self.size += text.len() as u64;
        } else {
            // A disk that is full or gone: no more tries until the next turn-over.
            self.file = None;
        }
    }

    /// Writes one event, unless it is the last one again within a second of it.
    pub fn write(&mut self, at: SystemTime, level: Level, area: Area, message: &str) {
        if let Some((l, a, text, when)) = self.last.as_mut() {
            let since = at.duration_since(*when).unwrap_or(Duration::ZERO);
            if *l == level && *a == area && text == message && since <= SAME_WITHIN {
                *when = at;
                self.repeats += 1;
                return;
            }
        }
        self.flush_repeats();
        self.put(&format_line(at, level, area, message));
        self.last = Some((level, area, message.to_string(), at));
    }

    /// Says how often the last line came again, if it did.
    fn flush_repeats(&mut self) {
        let n = std::mem::take(&mut self.repeats);
        if n == 0 {
            return;
        }
        if let Some((level, area, _, when)) = self.last.as_ref() {
            let line = format_line(
                *when,
                *level,
                *area,
                &format!("(the line before came {n} more times)"),
            );
            self.put(&line);
        }
    }

    /// The last `count` events (see [`filter_tail`]), from the current file and, when that
    /// holds fewer, the one before it.
    pub fn tail(&mut self, count: usize, area: Option<Area>, level: Option<Level>) -> Vec<String> {
        self.flush_repeats();
        let read = |p: PathBuf| {
            std::fs::read(p)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        };
        let mut out = filter_tail(&read(self.path()), count, area, level);
        if out.len() < count {
            let mut older = filter_tail(&read(self.old_path(1)), count - out.len(), area, level);
            older.append(&mut out);
            out = older;
        }
        out
    }
}

/// The app's log, once [`install`] has run. Tests never install the real one.
static LOG: Mutex<Option<Log>> = Mutex::new(None);

fn with_log<T>(f: impl FnOnce(&mut Log) -> T) -> Option<T> {
    // A thread that panicked while it wrote leaves the log as usable as before.
    let mut guard = LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.as_mut().map(f)
}

/// Where the app keeps its log: `~/Library/Logs/Pro Wave` on macOS, `logs` in the settings
/// folder elsewhere.
pub fn default_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Logs")
                .join("Pro Wave"),
        )
    } else {
        crate::recent_files::config_dir().map(|d| d.join("logs"))
    }
}

/// From now on the app's events are written to the log in `dir`.
pub fn install(dir: &Path) {
    let log = Log::open(dir);
    *LOG.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(log);
}

/// For tests that read the app's log: installs it once in a folder of this test run (never
/// the real one) and returns that folder. Other tests' events land there too.
#[cfg(test)]
pub fn install_for_tests() -> PathBuf {
    static DIR: std::sync::OnceLock<Option<tempfile::TempDir>> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = tempfile::tempdir().ok()?;
        install(&dir.path().join("Logs").join("Pro Wave"));
        Some(dir)
    });
    dir.as_ref()
        .map(|d| d.path().join("Logs").join("Pro Wave"))
        .unwrap_or_default()
}

/// The log's file, when a log is installed.
pub fn path() -> Option<PathBuf> {
    with_log(|log| log.path())
}

/// Writes one event to the app's log (nothing without one). Never call this from the audio
/// thread: it takes a lock and writes a file.
pub fn write(level: Level, area: Area, message: &str) {
    with_log(|log| log.write(SystemTime::now(), level, area, message));
}

pub fn info(area: Area, message: impl AsRef<str>) {
    write(Level::Info, area, message.as_ref());
}

pub fn warn(area: Area, message: impl AsRef<str>) {
    write(Level::Warn, area, message.as_ref());
}

pub fn error(area: Area, message: impl AsRef<str>) {
    write(Level::Error, area, message.as_ref());
}

/// A panic, from the panic hook (`crash_log.rs`): the message, where it was, the thread and a
/// backtrace. A panic inside the log itself (its lock is held) is not written.
pub fn panic(thread: &str, message: &str, place: &str, backtrace: &str) {
    let Ok(mut guard) = LOG.try_lock().or_else(|e| match e {
        std::sync::TryLockError::Poisoned(p) => Ok(p.into_inner()),
        std::sync::TryLockError::WouldBlock => Err(()),
    }) else {
        return;
    };
    if let Some(log) = guard.as_mut() {
        let text = format!("panic on thread {thread} at {place}: {message}\n{backtrace}");
        log.write(SystemTime::now(), Level::Error, Area::App, &text);
        if let Some(f) = log.file.as_mut() {
            let _ = f.flush();
        }
    }
}

/// The last `count` events of the app's log (see [`Log::tail`]); empty without a log.
pub fn tail(count: usize, area: Option<Area>, level: Option<Level>) -> Vec<String> {
    with_log(|log| log.tail(count, area, level)).unwrap_or_default()
}

/// Sends `tracing` events to the app's log: Pro Wave's own at INFO and above, other crates'
/// at WARN and above (`wgpu_hal`'s only errors, as on the terminal). Add it with
/// [`FileLayer::filter`].
pub struct FileLayer;

impl FileLayer {
    /// Whether an event with this level and target goes to the file.
    fn takes(level: &tracing::Level, target: &str) -> bool {
        if *level == tracing::Level::ERROR {
            true
        } else if *level == tracing::Level::WARN {
            !target.starts_with("wgpu_hal")
        } else {
            *level == tracing::Level::INFO && target.starts_with("prowave")
        }
    }

    /// The filter that keeps everything else away from the layer (and from being worked out).
    pub fn filter<S>() -> impl tracing_subscriber::layer::Filter<S> {
        tracing_subscriber::filter::filter_fn(|meta| Self::takes(meta.level(), meta.target()))
            .with_max_level_hint(tracing::Level::INFO)
    }
}

/// Collects an event's message (and its other fields, as `name=value`). An event that came
/// through the `log` crate carries the module it is from in a field (`log.target`), not in its
/// own target.
#[derive(Default)]
struct MessageText {
    text: String,
    log_target: Option<String>,
}

impl tracing::field::Visit for MessageText {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "log.target" {
            self.log_target = Some(value.to_string());
        } else if field.name() == "message" {
            self.text.push_str(value);
        } else {
            self.record_debug(field, &value);
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write;
        if field.name() == "message" {
            let _ = write!(self.text, "{value:?}");
        } else if !field.name().starts_with("log.") {
            let _ = write!(self.text, " {}={value:?}", field.name());
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for FileLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let meta = event.metadata();
        let level = if *meta.level() == tracing::Level::ERROR {
            Level::Error
        } else if *meta.level() == tracing::Level::WARN {
            Level::Warn
        } else {
            Level::Info
        };
        let mut text = MessageText::default();
        event.record(&mut text);
        let target = text.log_target.as_deref().unwrap_or(meta.target());
        // The filter saw only "log" as the target of an event from the `log` crate.
        if !Self::takes(meta.level(), target) {
            return;
        }
        write(level, Area::of_target(target), text.text.trim_start());
    }
}

/// Writes the status line's texts to the log: each one when it appears or changes.
#[derive(Default)]
pub struct StatusWatch {
    seen: Option<String>,
}

impl StatusWatch {
    /// Once a frame, with the status line as it is. Returns the text to write, if it is new.
    pub fn poll(&mut self, status: Option<&str>) -> Option<String> {
        if self.seen.as_deref() == status {
            return None;
        }
        self.seen = status.map(str::to_string);
        self.seen.as_ref().map(|s| format!("status line: {s}"))
    }
}

/// The engine's trouble counters, as the audio and playback threads count them in atomics.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Trouble {
    /// System overloads: a callback that was missed or took longer than its buffer.
    pub overloads: u32,
    /// The device's own report of a gap (cpal).
    pub xruns: u32,
    /// Audio files that were not read from the disk in time.
    pub disk_underruns: u32,
    /// Playback threads that were not ready in time.
    pub playback_underruns: u32,
}

/// Turns the counters into at most one log line a second.
#[derive(Default)]
pub struct OverloadReport {
    logged: Trouble,
    next: f64,
}

impl OverloadReport {
    /// Once a frame (`now` in seconds, never going back). Returns the line to write when a
    /// counter has risen since the last line and that line is at least a second old.
    pub fn poll(&mut self, now: f64, counts: Trouble) -> Option<String> {
        if now < self.next || counts == self.logged {
            return None;
        }
        let before = std::mem::replace(&mut self.logged, counts);
        let mut parts = Vec::new();
        let mut part = |name: &str, new: u32, old: u32| {
            // A counter that went down belongs to a new engine: it starts again.
            let risen = if new >= old { new - old } else { new };
            if risen > 0 {
                parts.push(format!("{risen} {name} ({new} so far)"));
            }
        };
        part("overloads", counts.overloads, before.overloads);
        part("device xruns", counts.xruns, before.xruns);
        part(
            "late disk reads",
            counts.disk_underruns,
            before.disk_underruns,
        );
        part(
            "late playback threads",
            counts.playback_underruns,
            before.playback_underruns,
        );
        if parts.is_empty() {
            return None;
        }
        self.next = now + 1.0;
        Some(format!("dropouts: {}", parts.join(", ")))
    }
}

/// What came and went between two lists of names (ports, devices): (new, gone).
pub fn changes(before: &[String], now: &[String]) -> (Vec<String>, Vec<String>) {
    let count = |list: &[String], name: &String| list.iter().filter(|n| *n == name).count();
    let more = |a: &[String], b: &[String]| {
        let mut out: Vec<String> = Vec::new();
        for name in a {
            if count(a, name) > count(b, name) && !out.contains(name) {
                out.push(name.clone());
            }
        }
        out
    };
    (more(now, before), more(before, now))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn at(secs: u64, millis: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(secs * 1000 + millis)
    }

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    #[test]
    fn a_line_is_time_level_area_and_message() {
        let line = format_line(at(1_794_321_127, 45), Level::Warn, Area::Audio, "no device");
        // The date and time are the local clock's: only their shape is the same everywhere.
        let (stamp, rest) = line.split_at(23);
        let shape: String = stamp
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        assert_eq!(shape, "0000-00-00 00:00:00.000");
        assert!(stamp.ends_with(".045"), "{stamp}");
        assert_eq!(rest, " WARN  audio   no device\n");
        assert_eq!(parse_line(&line), Some((Level::Warn, Area::Audio)));
        for (i, name) in Area::NAMES.iter().enumerate() {
            let area = Area::parse(name).unwrap();
            assert_eq!(area.name(), *name);
            let line = format_line(at(i as u64, 0), Level::Error, area, "x");
            assert_eq!(parse_line(&line), Some((Level::Error, area)));
        }
        for name in Level::NAMES {
            assert!(Level::parse(name).is_some());
        }
    }

    #[test]
    fn a_message_of_several_lines_goes_on_indented() {
        let line = format_line(
            at(5, 0),
            Level::Error,
            Area::App,
            "panic: x\n  0: main\r\n\n",
        );
        let lines: Vec<&str> = line.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("ERROR app     panic: x"), "{}", lines[0]);
        assert_eq!(lines[1], "      0: main");
        assert_eq!(parse_line(lines[1]), None);
    }

    #[test]
    fn the_file_is_turned_over_at_its_size_and_the_oldest_goes() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("Logs").join("Pro Wave");
        let one = format_line(at(0, 0), Level::Info, Area::App, "line 000").len() as u64;
        // Room for three lines a file, two old files kept.
        let mut log = Log::with_limits(&d, one * 3, 2);
        for i in 0..11 {
            log.write(
                at(i * 10, 0),
                Level::Info,
                Area::App,
                &format!("line {i:03}"),
            );
        }
        let names = |text: String| -> Vec<String> {
            text.lines()
                .map(|l| l.rsplit(' ').next().unwrap().to_string())
                .collect()
        };
        assert_eq!(names(read(&d, FILE_NAME)), ["009", "010"]);
        assert_eq!(names(read(&d, "prowave.1.log")), ["006", "007", "008"]);
        assert_eq!(names(read(&d, "prowave.2.log")), ["003", "004", "005"]);
        assert!(!d.join("prowave.3.log").exists(), "only two old files");
        // The last events come from the file before, when the current one is short.
        let tail = log.tail(4, None, None);
        let got: Vec<&str> = tail.iter().map(|l| &l[l.len() - 3..]).collect();
        assert_eq!(got, ["007", "008", "009", "010"]);
        // A log opened again goes on in the same file.
        drop(log);
        let mut log = Log::with_limits(&d, one * 3, 2);
        log.write(at(200, 0), Level::Info, Area::App, "line 011");
        assert_eq!(names(read(&d, FILE_NAME)), ["009", "010", "011"]);
    }

    #[test]
    fn the_same_line_within_a_second_is_written_once_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path());
        log.write(at(10, 0), Level::Info, Area::Control, "state.get ok");
        log.write(at(10, 400), Level::Info, Area::Control, "state.get ok");
        log.write(at(11, 300), Level::Info, Area::Control, "state.get ok");
        // Another area or level is another line.
        log.write(at(11, 400), Level::Warn, Area::Control, "state.get ok");
        // More than a second after the last one: written again.
        log.write(at(12, 500), Level::Warn, Area::Control, "state.get ok");
        let text = read(dir.path(), FILE_NAME);
        let lines: Vec<&str> = text.lines().map(|l| &l[24..]).collect();
        assert_eq!(
            lines,
            [
                "INFO  control state.get ok",
                "INFO  control (the line before came 2 more times)",
                "WARN  control state.get ok",
                "WARN  control state.get ok",
            ]
        );
    }

    #[test]
    fn the_status_line_is_written_when_it_changes() {
        let mut w = StatusWatch::default();
        assert_eq!(w.poll(None), None);
        assert_eq!(
            w.poll(Some("Bounce failed: x")).as_deref(),
            Some("status line: Bounce failed: x")
        );
        assert_eq!(w.poll(Some("Bounce failed: x")), None, "every frame");
        assert_eq!(w.poll(None), None, "cleared");
        assert!(w.poll(Some("Bounce failed: x")).is_some(), "shown again");
    }

    #[test]
    fn the_tail_is_filtered_by_area_and_least_level() {
        let mut text = String::new();
        let mut add = |i: u64, level, area, m: &str| {
            text.push_str(&format_line(at(i, 0), level, area, m));
        };
        add(1, Level::Info, Area::Audio, "a1");
        add(2, Level::Warn, Area::Midi, "m1");
        add(3, Level::Error, Area::App, "panic\nframe 1\nframe 2");
        add(4, Level::Warn, Area::Audio, "a2");
        add(5, Level::Info, Area::Audio, "a3");
        add(6, Level::Error, Area::Audio, "a4");
        let ends = |v: Vec<String>| -> Vec<String> {
            v.iter()
                .map(|l| {
                    l.lines()
                        .next()
                        .unwrap()
                        .rsplit(' ')
                        .next()
                        .unwrap()
                        .to_string()
                })
                .collect()
        };
        assert_eq!(ends(filter_tail(&text, 10, None, None)).len(), 6);
        assert_eq!(
            ends(filter_tail(&text, 10, Some(Area::Audio), None)),
            ["a1", "a2", "a3", "a4"]
        );
        assert_eq!(
            ends(filter_tail(&text, 10, Some(Area::Audio), Some(Level::Warn))),
            ["a2", "a4"]
        );
        assert_eq!(
            ends(filter_tail(&text, 2, None, Some(Level::Warn))),
            ["a2", "a4"]
        );
        assert_eq!(
            ends(filter_tail(&text, 10, None, Some(Level::Error))),
            ["panic", "a4"]
        );
        // The lines an event goes on with come with it, and only with it.
        let app = filter_tail(&text, 10, Some(Area::App), None);
        assert_eq!(app.len(), 1);
        assert!(
            app[0].ends_with("panic\n    frame 1\n    frame 2"),
            "{}",
            app[0]
        );
        assert!(filter_tail(&text, 10, Some(Area::Midi), None)[0].ends_with("m1"));
        assert!(filter_tail(&text, 0, None, None).is_empty());
    }

    #[test]
    fn a_log_that_cannot_be_written_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the folder should be.
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let mut log = Log::open(&blocked.join("Pro Wave"));
        log.write(at(1, 0), Level::Info, Area::App, "nowhere");
        assert!(log.tail(10, None, None).is_empty());
    }

    #[test]
    fn dropouts_are_one_line_a_second_at_most() {
        let mut r = OverloadReport::default();
        let t = |overloads, xruns| Trouble {
            overloads,
            xruns,
            ..Trouble::default()
        };
        assert_eq!(r.poll(0.0, t(0, 0)), None);
        assert_eq!(
            r.poll(0.1, t(3, 0)).as_deref(),
            Some("dropouts: 3 overloads (3 so far)")
        );
        assert_eq!(r.poll(0.5, t(9, 1)), None, "within the second");
        assert_eq!(
            r.poll(1.2, t(12, 1)).as_deref(),
            Some("dropouts: 9 overloads (12 so far), 1 device xruns (1 so far)")
        );
        assert_eq!(r.poll(5.0, t(12, 1)), None, "nothing new");
        // Another engine counts from nothing again.
        assert_eq!(
            r.poll(9.0, t(2, 0)).as_deref(),
            Some("dropouts: 2 overloads (2 so far)")
        );
    }

    #[test]
    fn events_from_tracing_are_sorted_into_areas() {
        for (target, area) in [
            ("prowave_engine::output", Area::Audio),
            ("prowave_engine::duplex", Area::Audio),
            ("prowave_engine::capture", Area::Audio),
            ("prowave_engine::au", Area::Plugin),
            ("prowave_engine::vst3_host", Area::Plugin),
            ("prowave::plugins", Area::Plugin),
            ("prowave::vst3_scan", Area::Plugin),
            ("prowave::audio_rec", Area::Audio),
            ("prowave::autosave", Area::Project),
            ("prowave::automation", Area::App),
            ("prowave::midi_in", Area::Midi),
            ("prowave::clock_in", Area::Midi),
            ("prowave::control_api::server", Area::Control),
            ("prowave::bounce", Area::Bounce),
            ("prowave::recorder", Area::Record),
            ("prowave::recovery", Area::Project),
            ("prowave", Area::App),
            ("prowave::audio", Area::Audio),
            ("wgpu_core::device", Area::App),
        ] {
            assert_eq!(Area::of_target(target), area, "{target}");
        }
        let info = tracing::Level::INFO;
        assert!(FileLayer::takes(&info, "prowave_engine::output"));
        assert!(!FileLayer::takes(&info, "wgpu_core::device"));
        assert!(FileLayer::takes(&tracing::Level::WARN, "cpal::host"));
        assert!(!FileLayer::takes(&tracing::Level::WARN, "wgpu_hal::vulkan"));
        assert!(FileLayer::takes(&tracing::Level::ERROR, "wgpu_hal::vulkan"));
        assert!(!FileLayer::takes(
            &tracing::Level::DEBUG,
            "prowave::autosave"
        ));
    }

    #[test]
    fn tracing_events_and_a_panic_land_in_the_apps_log() {
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::Layer;
        // The app's log in a folder of this test run, never the real one.
        let dir = install_for_tests();
        assert_eq!(path(), Some(dir.join(FILE_NAME)));
        let subscriber =
            tracing_subscriber::registry().with(FileLayer.with_filter(FileLayer::filter()));
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: "prowave_engine::output", "layer-test device {} lost", 7);
            tracing::info!(target: "some_crate::module", "layer-test not ours");
            tracing::debug!(target: "prowave::midi_in", "layer-test too quiet");
        });
        panic(
            "audio-test",
            "layer-test went wrong",
            "core.rs:1:2",
            "0: first\n1: second",
        );
        let audio = tail(5000, Some(Area::Audio), None);
        assert!(
            audio
                .iter()
                .any(|l| l.ends_with("WARN  audio   layer-test device 7 lost")),
            "{audio:?}"
        );
        let all = tail(5000, None, None).join("\n");
        assert!(!all.contains("layer-test not ours") && !all.contains("layer-test too quiet"));
        let errors = tail(5000, Some(Area::App), Some(Level::Error));
        let crash = errors
            .iter()
            .find(|l| l.contains("layer-test went wrong"))
            .unwrap();
        assert!(
            crash.ends_with(
                "ERROR app     panic on thread audio-test at core.rs:1:2: layer-test went wrong\n    0: first\n    1: second"
            ),
            "{crash}"
        );
    }

    #[test]
    fn ports_that_came_and_went_are_told_apart() {
        let v = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let (new, gone) = changes(&v(&["A", "B"]), &v(&["B", "C"]));
        assert_eq!((new, gone), (v(&["C"]), v(&["A"])));
        // Two devices of one name: one of them going is seen.
        let (new, gone) = changes(&v(&["A", "A"]), &v(&["A"]));
        assert_eq!((new, gone), (v(&[]), v(&["A"])));
        assert_eq!(changes(&v(&["A"]), &v(&["A"])), (v(&[]), v(&[])));
    }
}
