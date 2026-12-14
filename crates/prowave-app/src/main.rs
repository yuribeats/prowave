#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Pro Wave desktop app. Pure Rust (egui/eframe) for Windows, Linux and macOS.
// Debug builds abort if the audio callback allocates (see `prowave-engine` output.rs).
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC_GUARD: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
// Release builds count it instead (see `prowave-engine` rt_alloc.rs): a plug-in may
// allocate in its render call, and aborting would lose the session.
#[cfg(not(debug_assertions))]
#[global_allocator]
static ALLOC_COUNTER: prowave_engine::rt_alloc::CountingAlloc =
    prowave_engine::rt_alloc::CountingAlloc;

mod a49_hid;
mod alloc_report;
mod apple_loops;
mod arp_patterns;
mod arp_ui;
#[cfg(test)]
mod arrange_integration_tests;
mod arrange_nav;
mod arrange_select;
mod arrange_zoom;
mod audio_follow;
mod audio_rec;
mod automation;
mod automation_ui;
mod autosave;
mod bass808;
mod bench;
mod bottom_pane;
mod bounce;
mod bounce_in_place;
mod bounce_target;
mod bounce_ui;
mod bus_order;
mod channel_rack;
mod clock_follow;
mod clock_in;
mod colour_spectrogram;
/// The control interface: another program drives the app over a Unix socket.
#[cfg(unix)]
mod control_api;
mod controller_map;
mod crash_log;
mod cycle_area;
mod debug_log;
mod diagnostics;
mod drag_modes;
mod dsp_load_check;
mod engine_mode;
mod engine_sync;
mod event_list;
mod fade_curve;
mod fade_tool;
mod fader_link;
mod file_browser;
mod file_commands;
mod fit_grid;
mod flex_edit;
mod free_plugins;
#[cfg(test)]
mod fx_pictures;
mod fx_ui;
mod gear;
mod graphics;
mod groove;
mod groups;
mod hw;
mod hw_sampler;
mod i18n;
mod import;
mod inspector;
mod key_commands;
mod kit_browser;
mod kit_classify;
mod kit_copy;
mod kit_files;
mod kit_library;
mod kit_swap;
mod lyrics;
mod lyrics_ui;
#[cfg(test)]
mod manual_pictures;
mod marker_edit;
mod marker_list;
mod marker_number;
mod marker_track;
mod marquee;
mod master_match;
mod menus;
mod midi_draw;
mod midi_file;
mod midi_fx;
mod midi_fx_ui;
mod midi_in;
mod midi_monitor;
mod midi_out;
mod midi_overlap;
mod midi_routing;
mod midi_timing;
mod mixer;
mod model;
mod mtc_in;
mod musical_typing;
mod native_fx_ui;
mod native_inst_ui;
mod native_menu;
mod note_edit;
mod open_documents;
mod output_pair;
mod paint_image;
mod param_rank;
mod patches;
mod pattern;
mod piano_roll;
mod piano_tools;
mod pitch_editor;
mod plugin_move;
mod plugin_ratings;
#[cfg(target_os = "macos")]
mod plugin_unit;
mod plugins;
mod preset_bank;
mod project_io;
mod project_settings;
/// The Channel Rack's swing and micro-timing for each drum class.
mod rack_follow;
mod rack_groove;
/// Split to Tracks: each Channel Rack channel onto a track of its own.
mod rack_split;
mod recent_files;
mod recorder;
mod recovery;
mod region_colors;
mod region_commands;
mod region_edit;
mod region_loop;
mod region_solo;
mod score;
mod scripter;
mod section_edit;
mod select_similar;
mod shuffle_edit;
mod side_panes;
mod sidechain;
mod signature_track;
mod smart_tempo;
mod snap_grid;
mod soundfonts;
mod space_designer_ui;
mod spectrogram_view;
mod start_screen;
mod step_editor;
mod sync_menu;
mod sysex;
mod take_pack;
mod takes;
mod tempo_track;
mod texture_ui;
mod theme;
#[cfg(test)]
mod theme_pictures;
mod track_commands;
mod track_dialogs;
mod track_icons;
mod track_reorder;
mod track_selection;
mod tracks_area;
mod transform;
mod transform_ui;
mod transport;
mod tune_lane;
mod tune_ui;
mod ui_scale;
#[cfg(test)]
mod ui_test;
mod undo;
// The private build has no updater: its releases (on the upstream project) are not this
// program, which is built from its own checkout.
mod chimera_singer;
mod effetune_offline;
mod novox_singer;
mod singer;
mod smaf_import;
mod updater;
mod vocal;
mod vst3_scan;
mod widgets;
mod window_chrome;
mod wood;

/// The program's name (window, menus, About box, MIDI ports) and its settings folder's name.
pub const APP_NAME: &str = "Pro Wave (Yuri's Version)";
pub const SETTINGS_DIR: &str = "prowave-mac";
/// The version in the About box.
pub fn about_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
/// The window title.
pub fn window_title() -> String {
    APP_NAME.to_string()
}

use model::Project;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bottom {
    Mixer,
    PianoRoll,
    /// The Channel Rack, in the same place as the Piano Roll (Window > Channel Rack).
    ChannelRack,
    /// The Pitch Editor (Melodyne-style notes of an audio region), there too.
    PitchEditor,
}

pub struct UiState {
    pub show_mixer: bool,
    pub show_inspector: bool,
    /// List Editors (the Event list on the right).
    pub show_lists: bool,
    pub lists: event_list::ListView,
    /// The MIDI recording in progress.
    pub rec: recorder::Recorder,
    /// The audio recording in progress, and the open audio input.
    pub audio_rec: audio_rec::AudioRecorder,
    /// Capture Recording was asked for.
    pub capture_cmd: bool,
    /// Help > Show Log in Finder or Copy Diagnostics was chosen.
    pub debug_cmd: Option<diagnostics::Cmd>,
    /// What the debug log last heard of the status line and of the engine's dropouts.
    pub status_log: debug_log::StatusWatch,
    pub overload_log: debug_log::OverloadReport,
    /// Record was on at the last frame (the debug log writes when it goes on and off).
    pub record_logged: bool,
    pub show_tips: bool,
    pub show_toolbar: bool,
    /// The Note Pad.
    pub show_notes: bool,
    /// The Loop Browser and All Files.
    pub browser: file_browser::BrowserView,
    /// Files to add to the project, from the browsers.
    pub open_paths: Vec<std::path::PathBuf>,
    /// Help > Check for Updates… was chosen.
    pub update_check: bool,
    /// Help > Check for Updates Automatically.
    pub update_auto: bool,
    /// Help > Allow Control by Other Programs (the public edition's control socket is off
    /// until it is chosen).
    #[cfg(unix)]
    pub control_allowed: bool,
    /// Record > Software Monitoring (off: listen on the audio interface's direct monitoring).
    pub software_monitoring: bool,
    /// Record > Low Latency Mode.
    pub low_latency: bool,
    /// Vocal Top Line: its window and the renders running.
    pub vocal: vocal::VocalState,
    /// The Singer instrument's window and a bounce asked for.
    pub singer: singer::SingerUi,
    /// The 808's window.
    pub bass808: bass808::Bass808Ui,
    /// The Kit Browser (the Kits key of the Channel Rack).
    pub kits: kit_browser::KitBrowser,
    /// File > Bounce: its dialog, the bounce running and how the last one ended.
    pub bounce: bounce_ui::BounceUi,
    /// File > Import > Paint Image to Audio…: its dialog and the paintings running.
    pub paint: paint_image::PaintState,
    /// Mix > Mastering > Match to Reference…: its window and the match running.
    pub master_match: master_match::MatchUi,
    /// The Spectrogram window (an audio region's Show Spectrogram).
    pub spectrogram: spectrogram_view::SpectrogramView,
    /// The native effect whose window is open (its slot's uid).
    pub native_window: Option<u64>,
    /// Window > Open Piano Roll: the Piano Roll in a window of its own.
    pub piano_window: bool,
    /// Whether the engine was last told to send MIDI clock.
    pub midi_clock_sent: bool,
    /// MIDI panic on the next frame: Record > Send All Notes Off, Project Settings > MIDI >
    /// Send MIDI Panic, or the MIDI Monitor.
    pub midi_panic: bool,
    /// Window > MIDI Monitor.
    pub show_midi_monitor: bool,
    /// Musical Typing (Caps Lock).
    pub typing: musical_typing::Typing,
    /// Where the keys held on the MIDI devices went down (see `midi_routing.rs`).
    pub live_router: midi_routing::LiveRouter,
    pub midi_monitor: midi_monitor::Monitor,
    /// Window > Get Free Plug-ins.
    pub free_plugins: free_plugins::FreePlugins,
    /// Native effect parameters moved, for the engine.
    pub native_edits: Vec<native_fx_ui::Edit>,
    /// The native instrument whose window is open (its slot's uid).
    pub native_inst_window: Option<u64>,
    /// File > Import > SMAF File…
    pub smaf: smaf_import::SmafUi,
    /// File > Bounce > Region through EffeTune Chain…
    pub effetune: effetune_offline::EffeTuneUi,
    /// Pro Wave Tune's Pitch Correction lane: the stroke being drawn, the audio-track grid.
    pub tune: tune_lane::TuneView,
    /// Record > I/O Buffer Size, in frames.
    pub io_buffer: u32,
    /// Record > Process Buffer, in frames.
    pub process_buffer: u32,
    /// The RECORD / MIX switch and both modes' settings.
    pub modes: engine_mode::Modes,
    /// The playback thread's load (the CPU meter's Playback bar), peak-held like `cpu_load`.
    pub playback_load: f32,
    /// System overloads so far, and the heaviest plug-in lately (name, load).
    pub overloads: u32,
    pub heaviest: Option<(String, f32)>,
    /// Allocations on the audio thread, as the release build counts them.
    pub rt_allocs: alloc_report::AllocReport,
    /// The round trip of a monitored input in milliseconds (shown under the switch).
    pub round_trip_ms: f32,
    pub bottom: Bottom,
    /// Last import error or engine warning, shown in the menu bar.
    pub status: Option<String>,
    pub tracks: tracks_area::TracksView,
    /// The region Edit > Cut / Copy put on the clipboard.
    pub region_clip: region_edit::RegionClip,
    pub mixer: mixer::MixerView,
    /// What Mute and Solo were last frame, so mix groups follow (see `groups.rs`).
    pub group_watch: groups::GroupWatch,
    pub inspector: inspector::InspectorView,
    pub piano: piano_roll::PianoView,
    /// The Pitch Editor's view of an audio region.
    pub pitch_ed: pitch_editor::PitchView,
    /// The MIDI FX window of the selected track is open.
    pub show_midi_fx: bool,
    /// The Project Settings window, with the tab it shows.
    pub settings_tab: Option<project_settings::SettingsTab>,
    /// A Track menu window (rename, colour, icon, header), when one is open.
    pub track_dialog: Option<track_dialogs::TrackDialog>,
    /// What the Tracks area's track commands remember (`track_commands`).
    pub arrange: track_commands::ArrangeView,
    /// The audio output the engine plays on (name, sample rate), for Project Settings > Audio.
    pub audio_info: Option<(String, u32)>,
    /// Event list > SysEx…: the message being typed, while its window is open.
    pub sysex_entry: Option<String>,
    /// The MIDI Transform window.
    pub transform: transform_ui::TransformView,
    /// The editor panel shows the Score instead of the Piano Roll for ordinary MIDI regions.
    pub score_tab: bool,
    pub score: score::ScoreView,
    /// A note the Score just added is sounding: its pitch and when it stops.
    pub score_heard: Option<(u8, f64)>,
    /// Flex Time and Flex Pitch work running in the background.
    pub flex: flex_edit::FlexState,
    /// Fit to Grid: files being read to be placed on the grid, and File > Import > Fit to Grid
    /// on Drop.
    pub fit: fit_grid::FitState,
    /// The audio Groove Track's hits being read.
    pub groove: groove::GrooveState,
    /// File > Import > MIDI File… or Export > Selection as MIDI File…, run after the menus.
    pub midi_cmd: Option<midi_file::MidiCmd>,
    /// File > Export > Apply Follow Rack Groove: an exported MIDI file has the notes of tracks
    /// following a Channel Rack as they play (on) or as stored (off). On at every start.
    pub midi_export_follow: bool,
    /// The Pattern and Drummer editors, which take the Piano Roll's place for those regions.
    pub steps: step_editor::StepView,
    /// True while the pointer is over the Piano Roll (it owns Delete/Cmd+R then).
    pub piano_focus: bool,
    /// Live notes from the Piano Roll, forwarded to the engine every frame.
    pub audition: Vec<piano_roll::Audition>,
    /// File menu command picked this frame; run by `App` once the panels are drawn.
    pub file_cmd: Option<file_commands::FileCmd>,
    /// A New / Open waiting for the answer to the "save changes?" prompt.
    pub ask_save: Option<file_commands::FileCmd>,
    /// True while the "revert to the last saved version?" prompt is showing.
    pub ask_revert: bool,
    /// Audio files that could not be read when the project was opened or saved, listed in a
    /// window until it is closed.
    pub missing_audio: Vec<String>,
    /// The project picked in File > Open Recent, until `App` has opened it.
    pub recent_pick: Option<std::path::PathBuf>,
    /// File > Open Recent. In memory only until `main` loads the saved list.
    pub recent: recent_files::Recent,
    /// DSP load shown by the LCD's CPU meter (1.0 = full budget); peak-held, falls slowly.
    pub cpu_load: f32,
    /// Light (white) menu bar and menus, toggled by the Smart Controls button.
    pub light_menus: bool,
    /// The Project Chooser, while it covers the window (File > New from Template…).
    pub chooser: Option<start_screen::Chooser>,
    /// The user's interface size (1.0 = 100 %), on top of fitting small windows (`ui_scale`).
    pub ui_scale: f32,
    /// Edit > Undo / Redo picked this frame; run by `App` (which keeps the history).
    pub undo_cmd: Option<undo::UndoCmd>,
    /// Whether there is something to undo / redo (greys the Edit entries).
    pub can_undo: bool,
    pub can_redo: bool,
    /// Automation Mode, Draw Mode, Automation Arm and the lanes' editing (Ableton style).
    pub auto: automation::AutoView,
}

impl UiState {
    fn new() -> Self {
        Self {
            show_mixer: true,
            show_inspector: true,
            show_lists: false,
            lists: event_list::ListView::default(),
            rec: recorder::Recorder::default(),
            audio_rec: audio_rec::AudioRecorder::default(),
            capture_cmd: false,
            debug_cmd: None,
            status_log: debug_log::StatusWatch::default(),
            overload_log: debug_log::OverloadReport::default(),
            record_logged: false,
            show_tips: false,
            show_toolbar: false,
            show_notes: false,
            browser: file_browser::BrowserView::default(),
            open_paths: Vec::new(),
            update_check: false,
            update_auto: true,
            #[cfg(unix)]
            control_allowed: false,
            software_monitoring: true,
            low_latency: false,
            vocal: vocal::VocalState::default(),
            singer: singer::SingerUi::default(),
            bass808: bass808::Bass808Ui::default(),
            kits: kit_browser::KitBrowser::default(),
            bounce: bounce_ui::BounceUi::default(),
            paint: paint_image::PaintState::default(),
            master_match: master_match::MatchUi::new(),
            spectrogram: spectrogram_view::SpectrogramView::default(),
            native_window: None,
            piano_window: false,
            midi_clock_sent: false,
            midi_panic: false,
            show_midi_monitor: false,
            typing: musical_typing::Typing::default(),
            live_router: midi_routing::LiveRouter::default(),
            midi_monitor: midi_monitor::Monitor::default(),
            free_plugins: free_plugins::FreePlugins::default(),
            native_edits: Vec::new(),
            native_inst_window: None,
            smaf: smaf_import::SmafUi::default(),
            effetune: effetune_offline::EffeTuneUi::default(),
            tune: tune_lane::TuneView::default(),
            io_buffer: 64,
            process_buffer: prowave_engine::PROCESS_BUFFER_SMALL,
            modes: engine_mode::Modes::default(),
            playback_load: 0.0,
            overloads: 0,
            heaviest: None,
            rt_allocs: alloc_report::AllocReport::default(),
            round_trip_ms: 0.0,
            bottom: Bottom::Mixer,
            status: None,
            tracks: tracks_area::TracksView::default(),
            region_clip: Vec::new(),
            mixer: mixer::MixerView {
                inputs: audio_rec::InputChoice::load(),
                ..mixer::MixerView::default()
            },
            group_watch: groups::GroupWatch::default(),
            inspector: inspector::InspectorView::default(),
            piano: piano_roll::PianoView::default(),
            pitch_ed: pitch_editor::PitchView::default(),
            steps: step_editor::StepView::default(),
            show_midi_fx: false,
            settings_tab: None,
            track_dialog: None,
            arrange: track_commands::ArrangeView::default(),
            audio_info: None,
            sysex_entry: None,
            transform: transform_ui::TransformView::default(),
            score_tab: false,
            score: score::ScoreView::default(),
            score_heard: None,
            flex: flex_edit::FlexState::default(),
            fit: fit_grid::FitState::default(),
            groove: groove::GrooveState::default(),
            midi_cmd: None,
            midi_export_follow: true,
            piano_focus: false,
            audition: Vec::new(),
            file_cmd: None,
            ask_save: None,
            ask_revert: false,
            missing_audio: Vec::new(),
            recent_pick: None,
            recent: recent_files::Recent::default(),
            cpu_load: 0.0,
            light_menus: true,
            chooser: None,
            ui_scale: 1.0,
            undo_cmd: None,
            can_undo: false,
            can_redo: false,
            auto: automation::AutoView::default(),
        }
    }

    /// After a project is replaced: drop editor state (selections, open regions) that indexes
    /// into the old project, keeping which panels are shown.
    fn reset_views(&mut self) {
        self.status = None;
        self.tracks = tracks_area::TracksView::default();
        // The plug-ins on this Mac and the input choices are not the project's: they stay.
        self.mixer = mixer::MixerView {
            au_list: std::mem::take(&mut self.mixer.au_list),
            inputs: std::mem::take(&mut self.mixer.inputs),
            ..mixer::MixerView::default()
        };
        self.group_watch.reset();
        self.inspector = inspector::InspectorView::default();
        self.piano = piano_roll::PianoView::default();
        self.piano_focus = false;
        self.audition.clear();
        self.auto.forget();
    }
}

struct App {
    project: Project,
    ui: UiState,
    /// The Audio Units running on the tracks. Before `sync`, so that at the end of the program
    /// it is dropped first: the plug-ins' windows are closed before the engine frees the
    /// plug-ins (fields are dropped in this order).
    plugins: plugins::PluginHost,
    sync: Option<engine_sync::EngineSync>,
    /// The `.prowave` file the project was opened from or last saved to.
    path: Option<std::path::PathBuf>,
    /// Content at the last open/save, to detect unsaved changes (see `file_commands`).
    saved: prowave_project::ProjectDoc,
    /// macOS: the menus in the system menu bar (elsewhere they are drawn in the window).
    native_menu: Option<native_menu::NativeMenu>,
    /// `--bench <file>`: measuring startup, memory and DSP load, then closing.
    bench: Option<bench::Probe>,
    /// `--layout-shots <folder>`: pictures of the layout at several window sizes, then closing.
    shots: Option<bench::LayoutShots>,
    /// Edit > Undo / Redo.
    history: undo::History,
    /// Frames since the history last looked for an edit.
    frames_since_record: u32,
    /// The MIDI keyboard (none while benchmarking).
    midi: Option<midi_in::MidiIn>,
    /// Komplete Kontrol A49 HID + universal multi-controller auto-mapper (none while benchmarking).
    controllers: Option<controller_map::ControllerMap>,
    /// Sends the notes of External MIDI tracks to their ports (none while benchmarking).
    midi_out: Option<midi_out::MidiOut>,
    /// Reads MIDI Time Code from the project's port (none while benchmarking).
    mtc_in: Option<mtc_in::MtcIn>,
    /// The input port whose MIDI Clock the song follows, and the follower that reads it.
    clock_in: clock_in::ClockIn,
    clock_follow: clock_follow::ClockFollower,
    /// Makes the transport follow that time code.
    chase: mtc_in::Chase,
    /// Recovery copies of a project with unsaved changes, and the question at quit.
    autosave: autosave::Autosave,
    /// The control socket and what its methods keep (`None`: turned off, or it could not open).
    #[cfg(unix)]
    control: Option<control_api::Control>,
    /// Looks for a newer release and installs it (Windows).
    updater: updater::Updater,
}

impl App {
    /// Help > Check for Updates…, and the updater's notices and install.
    fn updates(&mut self, ctx: &egui::Context) {
        // Help > Allow Control by Other Programs: the socket opens or closes with it.
        #[cfg(unix)]
        if self.ui.control_allowed != self.control.is_some() {
            self.control = if self.ui.control_allowed {
                control_api::Control::start()
            } else {
                None
            };
            if self.ui.control_allowed && self.control.is_none() {
                self.ui.control_allowed = false;
            }
        }
        if std::mem::take(&mut self.ui.update_check) {
            self.updater.start_check(true);
        }
        let unsaved = || file_commands::unsaved_polled(&self.project, &self.saved, &self.plugins);
        if self.updater.show(ctx, &unsaved) == updater::Action::Quit {
            // The updater has asked about unsaved changes itself.
            self.autosave.quit_confirmed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// File > Import > MIDI File… and File > Export > Selection as MIDI File…
    fn run_midi_cmd(&mut self, cmd: midi_file::MidiCmd) {
        let (p, s) = (&mut self.project, &mut self.ui);
        match cmd {
            midi_file::MidiCmd::Import => {
                let picked = rfd::FileDialog::new()
                    .add_filter(i18n::tr("MIDI File"), &["mid", "midi", "smf"])
                    .pick_file();
                if let Some(path) = picked {
                    s.status = Some(match midi_file::import_path(p, &path) {
                        Ok(n) => i18n::trf("imported {} tracks from {}", &[&n, &path.display()]),
                        Err(e) => i18n::trf("cannot import {}: {}", &[&path.display(), &e]),
                    });
                }
            }
            midi_file::MidiCmd::Export => {
                // The selected region, or all the MIDI of the project.
                let only = s.tracks.selected.filter(|(t, r)| {
                    p.tracks.get(*t).is_some_and(|tr| {
                        tr.kind != model::TrackKind::Audio && *r < tr.regions.len()
                    })
                });
                let picked = rfd::FileDialog::new()
                    .add_filter(i18n::tr("MIDI File"), &["mid"])
                    .set_file_name(format!("{}.mid", p.name))
                    .save_file();
                if let Some(path) = picked {
                    let follow = s.midi_export_follow;
                    s.status = Some(match midi_file::export_path_with(p, only, &path, follow) {
                        Ok(()) => i18n::trf("saved {}", &[&path.display()]),
                        Err(e) => i18n::trf("cannot write {}: {}", &[&path.display(), &e]),
                    });
                }
            }
        }
    }

    fn import(&mut self, path: &std::path::Path, ctx: &egui::Context) {
        debug_log::info(
            debug_log::Area::Project,
            format!("import {}", path.display()),
        );
        if midi_file::is_midi_path(path) {
            self.ui.status = Some(match midi_file::import_path(&mut self.project, path) {
                Ok(n) => i18n::trf("imported {} tracks from {}", &[&n, &path.display()]),
                Err(e) => i18n::trf("cannot import {}: {}", &[&path.display(), &e]),
            });
            return;
        }
        if !import::is_audio_path(path) {
            self.ui.status = Some(i18n::trf("not an audio file: {}", &[&path.display()]));
            return;
        }
        // Fit to Grid on Drop, unless Option is held: the first audio of the project gives it
        // its tempo, later files are stretched to it; either way onto the grid.
        let raw = fit_grid::raw_drop_held(ctx);
        if let Err(e) = fit_grid::import_dropped(&mut self.project, &mut self.ui, path, ctx, raw) {
            self.ui.status = Some(i18n::trf("cannot import {}: {}", &[&path.display(), &e]));
        }
    }
}

impl App {
    /// MIDI regions were trimmed, merged or removed to keep them off each other when an edit
    /// became an Undo step: the selection follows its regions.
    pub(crate) fn follow_settled(&mut self) {
        let settled = self.history.take_settled();
        if !settled.is_empty() {
            settled.follow_selection(&mut self.ui.tracks);
            self.ui.tracks.prune(&self.project);
            self.ui.piano.selected.clear();
        }
    }

    /// Records finished edits for Undo, and runs Undo / Redo. An edit is looked for when a
    /// gesture ends (button let go, key, menu) and every half second (menus in the macOS menu
    /// bar send no input events), never in the middle of a drag.
    fn track_history(&mut self, ctx: &egui::Context) {
        self.frames_since_record += 1;
        let (gesture_ended, dragging) = ctx.input(|i| {
            let ended = i.pointer.any_released()
                || i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key { pressed: true, .. }
                            | egui::Event::Text(_)
                            | egui::Event::Paste(_)
                    )
                });
            (ended, i.pointer.any_down())
        });
        let undo_cmd = self.ui.undo_cmd.take();
        // A recording is one edit: it is recorded when it ends, not on every frame.
        let recording = self.ui.rec.active() || self.ui.audio_rec.active();
        // A file being fitted to the grid: its drop and its fitting are one edit.
        let recording = recording || self.ui.fit.busy();
        if self.ui.rec.active() {
            // What is being recorded is merged with the MIDI regions under it, not put on them.
            self.history.recording_seen();
        }
        if !dragging
            && !recording
            && (gesture_ended || undo_cmd.is_some() || self.frames_since_record >= 30)
        {
            self.frames_since_record = 0;
            self.history
                .record_followed(&mut self.project, &mut self.ui.flex);
            self.follow_settled();
        }
        let changed = match undo_cmd {
            Some(undo::UndoCmd::Undo) => self
                .history
                .undo_followed(&mut self.project, &mut self.ui.flex),
            Some(undo::UndoCmd::Redo) => self
                .history
                .redo_followed(&mut self.project, &mut self.ui.flex),
            Some(undo::UndoCmd::Clear) => {
                self.history.clear(&self.project);
                false
            }
            None => false,
        };
        self.follow_settled();
        if changed {
            // Track and region numbers may point elsewhere now.
            self.ui.tracks.clear_selection();
            self.ui.piano.selected.clear();
            // What the undo changed was not moved by hand.
            self.ui.auto.forget();
            ctx.request_repaint();
        }
        self.ui.can_undo = self.history.can_undo();
        self.ui.can_redo = self.history.can_redo();
    }

    /// MIDI Time Code in: the transport follows the port the project chases, if any.
    /// Follow MIDI Clock: the transport starts, continues, stops and jumps as the clock input
    /// says, and the tempo is the clock's. Arrivals are read every frame even when no port is
    /// followed, so the queue does not fill up.
    fn follow_clock(&mut self, ctx: &egui::Context) {
        self.clock_in.sync(self.project.midi_clock_in.as_deref());
        let mut arrivals = Vec::new();
        self.clock_in.poll(&mut arrivals);
        if self.project.midi_clock_in.is_none() {
            return;
        }
        for a in arrivals {
            let Some(event) = self.clock_follow.message(a.at_us, a.data()) else {
                continue;
            };
            clock_follow::apply(&mut self.project, event);
            ctx.request_repaint();
        }
    }

    fn follow_time_code(&mut self, ctx: &egui::Context) {
        let Some(input) = self.mtc_in.as_mut() else {
            return;
        };
        input.sync(self.project.mtc_in.as_deref());
        // The keyboard input does not take the port the time code comes from.
        // On Windows a port has one reader: the clock's port is left to the clock too.
        if let Some(midi) = self.midi.as_mut() {
            let clock = self.project.midi_clock_in.as_deref();
            let taken: Vec<&str> = (self.project.mtc_in.as_deref().into_iter())
                .chain(clock.filter(|_| cfg!(windows)))
                .collect();
            midi.avoid(&taken);
        }
        let mut events = Vec::new();
        input.poll(&mut events);
        self.chase
            .update(&mut self.project, &events, std::time::Instant::now());
        if self.chase.is_following() {
            // Look again soon enough to notice when the time code stops.
            ctx.request_repaint_after(mtc_in::STALL / 3);
        }
    }

    /// MIDI keyboard notes: each goes to the tracks that listen to its device and channel
    /// (`midi_routing.rs`), is played there and, while recording or playing along, put into
    /// those tracks' regions. What a track sounds and what it records is one list.
    fn play_and_record_midi(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        let mut default_port = None;
        if let Some(midi) = self.midi.as_mut() {
            midi.poll(&mut events);
            // The project's MIDI input is what "All" means while that port is connected.
            default_port = (self.project.midi_in_port.clone()).filter(|port| midi.is_open(port));
        }
        // Intercept hardware controller CCs (A49 knobs + additional MIDI controllers) before
        // note/performance-CC routing. Performance CCs (Mod Wheel, Sustain, Pitch Bend, etc.)
        // always stay in `events` and reach the armed instrument untouched.
        if let Some(controllers) = self.controllers.as_mut() {
            controllers.process_midi_events(
                &mut events,
                &mut self.project,
                &mut self.plugins,
                &mut self.ui,
            );
            controllers.tick(&mut self.project, &mut self.plugins, &mut self.ui, ctx);
        }
        // Notes go where the song was heard when they were played, as audio takes do.
        let heard = self.heard_latency_us();
        self.ui.rec.set_heard_latency(heard);
        let p = &mut self.project;
        let s = &mut self.ui;
        let mut input: Vec<recorder::LiveNote> = Vec::new();
        let mut deliveries = Vec::new();
        for e in &events {
            let incoming = midi_routing::Incoming {
                device: Some(&e.device),
                channel: e.channel,
                note: e.note,
            };
            s.live_router
                .route(p, default_port.as_deref(), incoming, &mut deliveries);
            input.push(e.note);
        }
        for note in s.typing.take() {
            let incoming = midi_routing::Incoming {
                device: None,
                channel: 1,
                note,
            };
            s.live_router
                .route(p, default_port.as_deref(), incoming, &mut deliveries);
            input.push(note);
        }
        midi_routing::auditions(p, &deliveries, &mut s.audition);
        // The Piano Roll's MIDI In: the keys played go into its region (step input).
        let stepping = (s.bottom == Bottom::PianoRoll || s.piano_window) && s.piano.midi_in;
        if (s.bottom == Bottom::PianoRoll || s.piano_window) && !input.is_empty() {
            piano_roll::step_input(p, s, &input);
        }
        // Record on an audio track is the audio recorder's (see `record_audio`); what is
        // played along is still kept.
        let opts = recorder::Opts {
            record: s.rec.by_record() || !audio_rec::takes_over(p),
            auto: s.modes.record_played && !stepping,
        };
        // Keys that step input put into the Piano Roll's region are not kept a second time.
        let stepped = stepping && !p.recording;
        let played: &[(usize, recorder::LiveNote)] = if stepped { &[] } else { &deliveries };
        let midi = recorder::update_routed(&mut s.rec, p, opts, played);
        match midi {
            recorder::Outcome::Started(t, r) => {
                s.tracks.select_only(t, r);
                s.piano.selected.clear();
                debug_log::info(
                    debug_log::Area::Record,
                    format!(
                        "MIDI recording started on track {} \"{}\" at beat {:.2} ({})",
                        t + 1,
                        p.tracks.get(t).map_or("", |t| t.name.as_str()),
                        p.position_beats,
                        if s.rec.by_record() {
                            "Record"
                        } else {
                            "played along"
                        }
                    ),
                );
            }
            recorder::Outcome::Finished(kept) => {
                debug_log::info(
                    debug_log::Area::Record,
                    match kept {
                        Some((t, _)) => format!(
                            "MIDI recording stopped: take kept on track {} \"{}\"",
                            t + 1,
                            p.tracks.get(t).map_or("", |t| t.name.as_str())
                        ),
                        None => "MIDI recording stopped: take discarded (nothing was played)"
                            .to_string(),
                    },
                );
                // Recorded over MIDI regions that were there: one region with the notes of
                // all (Logic's Merge), never one on top of another.
                let kept = kept.and_then(|(t, r)| {
                    let merged = p.merge_midi_overlaps(t, Some(r));
                    Some((t, merged.follow(t, r)?))
                });
                s.tracks.set_primary(kept);
                s.piano.selected.clear();
            }
            recorder::Outcome::NoTrack => {
                s.status = Some(i18n::tr("Record: there is no instrument track").into());
            }
            recorder::Outcome::Nothing => {}
        }
        if std::mem::take(&mut s.capture_cmd) {
            match recorder::capture(&mut s.rec, p) {
                Some((t, r)) => {
                    debug_log::info(
                        debug_log::Area::Record,
                        format!("Capture Recording: a region made on track {}", t + 1),
                    );
                    // As a recording: merged with the MIDI regions it lands on.
                    let merged = p.merge_midi_overlaps(t, Some(r));
                    s.tracks.set_primary(merged.follow(t, r).map(|r| (t, r)));
                }
                None => s.status = Some(i18n::tr("Capture Recording: nothing was played").into()),
            }
        }
        if s.rec.active() || !deliveries.is_empty() || !input.is_empty() {
            ctx.request_repaint();
        }
    }

    /// Audio inputs: opens the input while a track wants it and records the armed tracks.
    /// What the performer hears is late by the device, by the delay compensation of the
    /// whole mix (pre-rendered plug-ins included, the click too) and by the Stereo Out's
    /// plug-ins after it, in microseconds: audio takes and MIDI recordings are moved back by
    /// all three.
    fn heard_latency_us(&mut self) -> u32 {
        self.sync.as_mut().map_or(0, |sync| {
            let sr = u64::from(sync.engine.sample_rate().max(1));
            let comp = u64::from(sync.output_delay_frames()) * 1_000_000 / sr;
            let state = sync.engine.state();
            let device = u64::from(state.output_latency_us);
            let master = u64::from(state.master_latency_us);
            (device + comp + master).min(u64::from(u32::MAX)) as u32
        })
    }

    fn record_audio(&mut self, ctx: &egui::Context) {
        let latency_us = self.heard_latency_us();
        let s = &mut self.ui;
        // A new output: the engine moves to it, and the input is opened again on it. Not
        // while recording, which would lose the take.
        if !self.project.recording {
            if let Some(output) = s.mixer.inputs.take_output_change() {
                if let Some(sync) = self.sync.as_mut() {
                    let input = sync.engine.device_uids().1;
                    output_pair::apply();
                    if let Err(e) = sync.engine.set_devices(output, input) {
                        s.status = Some(i18n::trf("Cannot use that output: {}", &[&e]));
                    }
                    s.mixer.inputs.reopen();
                    // The Audio settings show the new device and its outputs.
                    s.audio_info = None;
                }
            }
        }
        let engine = self.sync.as_mut().map(|sync| &mut sync.engine);
        let mut take_ended = false;
        match s.audio_rec.update(
            &mut s.mixer.inputs,
            &mut self.project,
            latency_us,
            engine,
            ctx,
        ) {
            audio_rec::Outcome::Finished(kept, warning) => {
                take_ended = true;
                if kept.is_some() {
                    s.tracks.set_primary(kept);
                }
                if warning.is_some() {
                    s.status = warning;
                }
            }
            audio_rec::Outcome::Failed(message) => s.status = Some(message),
            audio_rec::Outcome::Nothing => {}
        }
        if take_ended {
            // A take is only safe once a recovery copy points at it: do not wait two minutes.
            self.autosave.due_now();
        }
        // The feed is taken once the engine has room for it (a refused one would be lost).
        if let Some(sync) = self.sync.as_mut() {
            if sync.engine.can_replace_state() {
                if let Some(feed) = s.audio_rec.take_feed() {
                    sync.engine
                        .send(prowave_engine::Command::SetInput(Some(feed)));
                }
            }
        }
        if s.audio_rec.active() {
            ctx.request_repaint();
        } else if s.audio_rec.listening() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

    /// The window while the Project Chooser is up: the menu bar and the chooser, with the
    /// File key commands and prompts still working.
    fn chooser_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(menu) = self.native_menu.as_mut() {
            menu.update(ctx, &mut self.project, &mut self.ui);
        }
        if let Some(cmd) = file_commands::pressed(ctx) {
            self.ui.file_cmd = Some(cmd);
        }
        if let Some(sync) = self.sync.as_mut() {
            sync.software_monitoring = self.ui.software_monitoring;
            sync.low_latency = self.ui.low_latency;
            sync.io_buffer = self.ui.io_buffer;
            sync.process_buffer = self.ui.process_buffer;
            sync.sync(&mut self.project);
        }
        // Audio files dropped on the chooser go into the open project.
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.ui.chooser = None;
            for path in dropped {
                self.import(&path, ctx);
            }
        }
        wood::cheeks(ui);
        top_bar(ui, &mut self.project, &mut self.ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show(ui, |ui| start_screen::show(ui, &mut self.ui));
        if let Some(cmd) = self.ui.file_cmd.take() {
            self.run_file_cmd(cmd, ctx);
        }
        self.show_save_prompt(ctx);
        self.show_missing_audio(ctx);
        self.show_recover_prompt(ctx);
        self.autosave_tick(ctx);
        window_chrome::resize_edges(ctx);
    }
}

impl App {
    /// Before every frame, for the debug log: the status line's text when it changes, the
    /// engine's dropouts (counted by the audio thread in atomics) once a second at most, and
    /// what the Help menu asked for.
    fn debug_tick(&mut self, ctx: &egui::Context) {
        use debug_log::{Area, Level};
        if let Some(line) = self.ui.status_log.poll(self.ui.status.as_deref()) {
            debug_log::write(Level::Info, Area::App, &line);
        }
        if let Some(sync) = self.sync.as_ref() {
            let now = ctx.input(|i| i.time);
            if let Some(line) = self.ui.overload_log.poll(now, sync.trouble()) {
                debug_log::write(Level::Warn, Area::Audio, &line);
            }
        }
        let p = &self.project;
        if p.recording != self.ui.record_logged {
            self.ui.record_logged = p.recording;
            let line = if p.recording {
                let armed: Vec<String> = (p.tracks.iter().enumerate())
                    .filter(|(_, t)| t.rec)
                    .map(|(i, t)| format!("{} \"{}\"", i + 1, t.name))
                    .collect();
                format!(
                    "Record on at beat {:.2}: armed tracks: {}; selected track: {}",
                    p.position_beats,
                    if armed.is_empty() {
                        "none".to_string()
                    } else {
                        armed.join(", ")
                    },
                    p.tracks.get(p.selected_track).map_or_else(
                        || "none".to_string(),
                        |t| format!("{} \"{}\"", p.selected_track + 1, t.name)
                    )
                )
            } else {
                format!("Record off at beat {:.2}", p.position_beats)
            };
            debug_log::write(Level::Info, Area::Record, &line);
        }
        if self.ui.debug_cmd.is_some() {
            self.run_debug_cmd(ctx);
        }
    }
}

impl eframe::App for App {
    /// Before every frame, and when a control request arrives while the window is hidden:
    /// the requests that are waiting are run.
    #[cfg(unix)]
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        control_api::pump(self, ctx);
        self.open_requested_files(ctx);
        // A bounce goes on while the window is hidden, too.
        bounce_ui::tend(self, ctx);
        self.debug_tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let _frame_time = bench::frame_timer();
        let dt = ctx.input(|i| i.stable_dt) as f64;
        #[cfg(not(unix))]
        {
            bounce_ui::tend(self, &ctx);
            self.open_requested_files(&ctx);
            self.debug_tick(&ctx);
        }
        // Before anything reads the keyboard: Caps Lock and the keys that play notes.
        musical_typing::poll(&ctx, &mut self.ui.typing);
        musical_typing::show(&ctx, &mut self.ui.typing);
        ui_scale::apply(&ctx, self.ui.ui_scale);
        // View > Theme: a new look reaches egui's visuals on the frame after it is picked.
        theme::sync(&ctx);
        tracks_area::poll_normalize(&ctx, &mut self.project, &mut self.ui);
        smart_tempo::poll(&ctx, &mut self.project, &mut self.ui);
        fit_grid::poll(&ctx, &mut self.project, &mut self.ui);
        flex_edit::poll(&ctx, &mut self.project, &mut self.ui);
        groove::poll(&ctx, &mut self.project, &mut self.ui);
        // PROWAVE_QUIT_AFTER=<seconds>: closes the window then, the way a user quits (for
        // checking the quit path with plug-ins loaded).
        match vst3_scan::quit_due() {
            Some(true) => {
                self.autosave.quit_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(false) => ctx.request_repaint_after(std::time::Duration::from_millis(250)),
            None => {}
        }
        if let Some(message) = vst3_scan::take_update() {
            self.ui.mixer.au_list = plugins::choices();
            if message.is_some() {
                self.ui.status = message;
            }
        }
        if let Some(probe) = self.bench.as_mut() {
            if probe.frame(&ctx) {
                self.bench = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if let Some(shots) = self.shots.as_mut() {
            if shots.frame(&ctx) {
                self.shots = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        // The close button or Quit: asks about unsaved changes before the window goes.
        self.handle_close_request(&ctx);
        if self.ui.chooser.is_some() {
            self.chooser_ui(ui, &ctx);
            return;
        }
        key_commands::begin_frame(&ctx);
        // Shift-Space is Play from Selection (`key_commands`).
        if (!ctx.egui_wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::Space) && !i.modifiers.shift))
            || musical_typing::take_plugin_space()
        {
            self.project.playing = !self.project.playing;
        }
        if let Some(menu) = self.native_menu.as_mut() {
            menu.update(&ctx, &mut self.project, &mut self.ui);
        }
        if let Some(cmd) = file_commands::pressed(&ctx) {
            self.ui.file_cmd = Some(cmd);
        }
        menus::handle_keys(&ctx, &mut self.project, &mut self.ui);
        engine_mode::follow_arming(&self.project, &mut self.ui);
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        for path in dropped {
            self.import(&path, &ctx);
        }
        let mut test_note = None;
        midi_monitor::show(&ctx, &self.project, &mut self.ui, &mut test_note);
        free_plugins::show(&ctx, &mut self.ui);
        if let (Some((port, ch)), Some(out)) = (test_note, self.midi_out.as_ref()) {
            out.test_note(port, ch);
        }
        let panic = std::mem::take(&mut self.ui.midi_panic);
        if let Some(out) = self.midi_out.as_mut() {
            out.sync(&self.project);
            if panic {
                out.panic();
            }
        }
        self.follow_time_code(&ctx);
        self.follow_clock(&ctx);
        // Pattern and Drummer regions follow their length and the bars under them.
        self.project.refresh_generated();
        if let Some(sync) = self.sync.as_mut() {
            if panic {
                // Send All Notes Off also lets go of the keys the Arpeggiators hold.
                sync.engine.send(prowave_engine::Command::ReleaseArps);
            }
            sync.software_monitoring = self.ui.software_monitoring;
            sync.low_latency = self.ui.low_latency;
            sync.io_buffer = self.ui.io_buffer;
            // The plug-ins first, so their delay is known to the compensation.
            for message in plugins::sync_with_history(
                &mut self.plugins,
                &mut self.project,
                &mut self.history,
                &mut sync.engine,
                8192,
            ) {
                self.ui.status = Some(message);
            }
            self.ui.mixer.master_latency = self.plugins.master_latencies().to_vec();
            // Low Latency Mode passes over the slow Stereo Out plug-ins while a track is live.
            let master_live = sync.master_live(&self.project);
            self.plugins.sync_master_low_latency(
                &mut sync.engine,
                master_live,
                f64::from(engine_sync::LOW_LATENCY_LIMIT_S),
            );
            let sr = f64::from(sync.engine.sample_rate());
            sync.process_buffer = self.ui.process_buffer;
            sync.plugin_shape = (0..self.project.tracks.len())
                .map(|i| {
                    let (inst, fx) = self.plugins.shape(i);
                    let own = (self.plugins.latency_seconds(i) * sr).round() as usize;
                    (inst, fx, own)
                })
                .collect();
            sync.plugin_keyed = (0..self.project.tracks.len())
                .map(|i| self.plugins.keyed(i, sr))
                .collect();
            sync.sync(&mut self.project);
            let clock = !midi_out::clock_targets(self.project.midi_clock_in.as_deref()).is_empty();
            if clock != self.ui.midi_clock_sent
                && sync
                    .engine
                    .send(prowave_engine::Command::SetMidiClock(clock))
            {
                self.ui.midi_clock_sent = clock;
            }
            // Pro Wave Tune: the key, tuning and MIDI notes to the running effects.
            tune_lane::frame(&self.project, &ctx);
            // Native effect knobs: straight to the running effect, no restart.
            for (ti, uid, index, value) in std::mem::take(&mut self.ui.native_edits) {
                let Some(fx) = self.project.strip_plugins(ti) else {
                    continue;
                };
                let effect = fx.iter().filter(|e| !e.bypass).position(|e| e.uid == uid);
                // A native instrument's knob: the track's Instrument slot.
                let effect = effect.or_else(|| {
                    (native_inst_ui::track_of(&self.project, uid) == Some(ti))
                        .then_some(usize::from(prowave_engine::INSTRUMENT_PARAM))
                });
                let track = if ti == mixer::MASTER_STRIP {
                    prowave_engine::MASTER_TRACK
                } else {
                    ti as u16
                };
                if let Some(effect) = effect {
                    sync.engine.send(prowave_engine::Command::SetPluginParam {
                        track,
                        effect: effect as u8,
                        index: index as u16,
                        value,
                    });
                }
            }
            self.plugins.tend_windows();
            self.plugins.show_units(&ctx, &mut self.project);
            let opened = self.ui.mixer.open_plugin.take();
            // The Singer opens its own window.
            let opened = opened.filter(|(uid, _)| {
                let sings = self.project.tracks.iter().any(|t| {
                    t.au_instrument
                        .as_ref()
                        .is_some_and(|s| s.uid == *uid && singer::is_singer(s))
                });
                if sings {
                    self.ui.singer.open = Some(*uid);
                }
                !sings
            });
            // A native instrument opens its unit.
            let opened = opened.filter(|(uid, _)| {
                let native = native_inst_ui::track_of(&self.project, *uid).is_some();
                if native {
                    self.ui.native_inst_window = Some(*uid);
                }
                !native
            });
            // The 808 opens its own window.
            let opened = opened.filter(|(uid, _)| {
                let is_808 = self.project.tracks.iter().any(|t| {
                    t.au_instrument
                        .as_ref()
                        .is_some_and(|s| s.uid == *uid && bass808::is_808(s))
                });
                if is_808 {
                    self.ui.bass808.open = Some(*uid);
                }
                !is_808
            });
            if let Some((uid, title)) = opened {
                // The Channel Rack opens its own window; an Audio Unit its plug-in's.
                let rack = self.project.tracks.iter().enumerate().find(|(_, t)| {
                    t.au_instrument
                        .as_ref()
                        .is_some_and(|s| s.uid == uid && channel_rack::is_rack(s))
                });
                let native = self
                    .project
                    .find_au_effect(uid)
                    .and_then(|(i, j)| self.project.strip_plugins(i)?.get(j))
                    .is_some_and(native_fx_ui::is_native);
                if let Some((i, _)) = rack {
                    self.project.selected_track = i;
                    self.ui.bottom = Bottom::ChannelRack;
                } else if native {
                    self.ui.native_window = Some(uid);
                } else if let Err(e) = self.plugins.show_window(uid, &title) {
                    self.ui.status = Some(e);
                }
            }
            // Plug-in windows: what the user turned there, and the parameters each lists.
            let now = ctx.input(|i| i.time);
            self.plugins.list_parameters(&mut self.ui.auto.au);
            for (ti, slot, param, value) in self.plugins.take_param_moves(&self.project) {
                automation::plugin_touched(
                    &mut self.project,
                    &mut self.ui.auto,
                    ti,
                    slot,
                    param,
                    value,
                    now,
                );
            }
            automation::tick(&mut self.project, &mut self.ui.auto, now);
            self.plugins
                .show_automation(&self.project, &self.ui.auto, self.project.position_beats);
            groups::propagate(&mut self.project, &mut self.ui.group_watch);
            if sync.needs_retry() || self.plugins.needs_retry() {
                ctx.request_repaint();
            }
            let load = sync.take_dsp_load();
            self.ui.cpu_load = load.max(self.ui.cpu_load - dt as f32 * 0.8);
            let playback = sync.take_worker_load();
            self.ui.playback_load = playback.max(self.ui.playback_load - dt as f32 * 0.8);
            self.ui.overloads = sync.overloads();
            let counts = prowave_engine::rt_alloc::counts;
            if let Some(line) = self.ui.rt_allocs.poll(now, counts) {
                tracing::warn!("{line}");
            }
            if let Some((track, slot, load)) = sync.take_heaviest_plugin() {
                let name = plugins::slot_name(&self.project, usize::from(track), slot);
                let keep = self
                    .ui
                    .heaviest
                    .as_ref()
                    .is_none_or(|(n, l)| *n == name || load >= *l || *l < 0.01);
                if keep {
                    self.ui.heaviest = Some((name, load));
                }
            }
            if let Some((_, l)) = self.ui.heaviest.as_mut() {
                // Falls slowly, so another plug-in can take its place.
                *l = (*l - dt as f32 * 0.2).max(0.0);
            }
            self.ui.round_trip_ms = sync.round_trip_ms();
            if sync.underruns() > 0 {
                self.ui.status = Some(i18n::trf(
                    "disk too slow: {} underruns",
                    &[&sync.underruns()],
                ));
            }
        } else if self.project.playing {
            // No audio device: fall back to a UI-driven clock.
            let map = self.project.tempo_map();
            self.project.position_beats = map.advance(self.project.position_beats, dt);
        }
        if self.project.playing {
            ctx.request_repaint();
        }
        let master_peaks = self.sync.as_mut().map(|s| s.master_peaks());
        let mut meters = match self.sync.as_mut() {
            Some(sync) => mixer::Meters {
                tracks: sync.track_meters(self.project.tracks.len()),
                reduction: sync.gain_reduction(self.project.tracks.len()),
                fx_input: sync.fx_inputs(self.project.tracks.len()),
                master_reduction: sync.master_fx_meters().0,
                master_fx_input: sync.master_fx_meters().1,
                master: sync.master_peaks(),
            },
            None => mixer::Meters::default(),
        };
        self.ui
            .audio_rec
            .show_levels(&self.project, &mut meters.tracks);
        let p = &mut self.project;
        let s = &mut self.ui;

        wood::cheeks(ui);
        top_bar(ui, p, s);
        egui::Panel::top("control")
            .exact_size(transport::HEIGHT)
            .frame(egui::Frame::new().fill(theme::TOOLBAR()))
            .show(ui, |ui| transport::control_bar(ui, p, s, master_peaks));
        if s.show_inspector {
            egui::Panel::left("inspector")
                .exact_size(244.0)
                .frame(egui::Frame::new())
                .show(ui, |ui| inspector::show(ui, p, s, &meters));
        }
        if s.show_toolbar {
            egui::Panel::top("toolbar")
                .exact_size(side_panes::TOOLBAR_HEIGHT)
                .show(ui, |ui| side_panes::toolbar(ui, p, s));
        }
        if s.browser.open.is_some() {
            egui::Panel::right("browser")
                .exact_size(file_browser::WIDTH)
                .show(ui, |ui| file_browser::show(ui, s));
        }
        if s.show_notes {
            egui::Panel::right("notes")
                .exact_size(side_panes::NOTES_WIDTH)
                .show(ui, |ui| side_panes::note_pad(ui, p));
        }
        if s.show_lists {
            egui::Panel::right("lists")
                .exact_size(event_list::WIDTH)
                .frame(egui::Frame::new())
                .show(ui, |ui| event_list::show(ui, p, s));
        }
        if s.show_mixer || s.bottom != Bottom::Mixer {
            // The pane opens at its own height (the Mixer as tall as its strips shown whole,
            // the editors at about half the window: see `bottom_pane`); the grab handle on its
            // top edge drags it taller or shorter, kept per pane with the project, and a
            // double-click there gives it its own height back. The Mixer has a panel of its own
            // so it never takes an editor's size. (Both follow the window, so they are never
            // outside their range when it shrinks.)
            bottom_pane::show(ui, p, s, &meters);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show(ui, |ui| tracks_area::show(ui, p, s, &meters));
        fx_ui::show(&ctx, p, s, &meters);

        side_panes::tips(&ctx, &mut self.ui);
        native_fx_ui::show(&ctx, &mut self.project, &mut self.ui);
        // A plug-in dragged in the Mixer was let go on a slot: it moves there (Option: a copy
        // is put there) with the settings its running instance has now.
        if let Some(d) = mixer::end_plugin_drag(&ctx, &mut self.ui.mixer) {
            let _ = plugin_move::drop_effect(
                &self.plugins,
                &mut self.project,
                d.uid,
                d.strip,
                d.at,
                d.copy,
            );
        }
        piano_roll::show_window(&ctx, &mut self.project, &mut self.ui);
        vocal::frame(&ctx, &mut self.project, &mut self.ui);
        singer::frame(&ctx, &mut self.project, &mut self.ui);
        singer::run_bounce(&mut self.project, &mut self.plugins, &mut self.ui);
        bass808::show(&ctx, &mut self.project, &mut self.ui);
        native_inst_ui::show(&ctx, &mut self.project, &mut self.ui);
        smaf_import::frame(&ctx, &mut self.project, &mut self.ui);
        effetune_offline::frame(&ctx, &mut self.project, &mut self.ui);
        kit_browser::show(&ctx, &mut self.project, &mut self.ui);
        kit_browser::pump(
            &mut self.ui.kits,
            self.sync.as_mut().and_then(|s| s.engine.audition()),
        );
        bounce_ui::show(&ctx, &self.project, &mut self.ui);
        paint_image::show(&ctx, &mut self.project, &mut self.ui);
        master_match::frame(self, &ctx);
        spectrogram_view::show(&ctx, &mut self.ui);
        for path in std::mem::take(&mut self.ui.open_paths) {
            self.import(&path, &ctx);
        }
        self.record_audio(&ctx);
        self.play_and_record_midi(&ctx);
        self.updates(&ctx);

        // Forward live notes (piano keys, note auditioning) to the engine.
        // Notes on tracks past the engine's limit are silent, like the rest of those tracks.
        // A rejected event stays queued (with everything after it, to keep On/Off order)
        // and is retried next frame, so a Note Off is never lost.
        if let Some(sync) = self.sync.as_mut() {
            let mut sent = 0;
            for ev in &self.ui.audition {
                let cmd = match *ev {
                    piano_roll::Audition::On { track, .. }
                        if usize::from(track) >= prowave_engine::MAX_TRACKS =>
                    {
                        None
                    }
                    piano_roll::Audition::On { pitch, vel, track } => {
                        Some(prowave_engine::Command::NoteOn { pitch, vel, track })
                    }
                    piano_roll::Audition::Off { pitch } => {
                        Some(prowave_engine::Command::NoteOff { pitch })
                    }
                    piano_roll::Audition::OffTrack { track, .. }
                        if usize::from(track) >= prowave_engine::MAX_TRACKS =>
                    {
                        None
                    }
                    piano_roll::Audition::OffTrack { pitch, track } => {
                        Some(prowave_engine::Command::NoteOffTrack { pitch, track })
                    }
                    piano_roll::Audition::Control { track, .. }
                        if usize::from(track) >= prowave_engine::MAX_TRACKS =>
                    {
                        None
                    }
                    piano_roll::Audition::Control {
                        track,
                        status,
                        data1,
                        data2,
                    } => Some(prowave_engine::Command::LiveControl {
                        track,
                        status,
                        data1,
                        data2,
                    }),
                };
                if cmd.is_some_and(|cmd| !sync.engine.send(cmd)) {
                    break;
                }
                sent += 1;
            }
            self.ui.audition.drain(..sent);
            if !self.ui.audition.is_empty() {
                ctx.request_repaint();
            }
        } else {
            self.ui.audition.clear();
        }
        if let Some(cmd) = self.ui.file_cmd.take() {
            self.run_file_cmd(cmd, &ctx);
        }
        if let Some(cmd) = self.ui.midi_cmd.take() {
            self.run_midi_cmd(cmd);
        }
        if self.ui.settings_tab.is_some() && self.ui.audio_info.is_none() {
            self.ui.audio_info = self.sync.as_ref().map(|s| {
                let (device, rate) = s.audio_info();
                let pair = s.stereo_out();
                (output_pair::label(&device, i18n::tr("Output"), pair), rate)
            });
        }
        // Before the dialogs: the Return that closes one is not also Go to Beginning.
        key_commands::handle(&ctx, &mut self.project, &mut self.ui);
        project_settings::show(&ctx, &mut self.project, &mut self.ui);
        track_dialogs::show(&ctx, &mut self.project, &mut self.ui);
        region_colors::show(&ctx, &mut self.project, &mut self.ui);
        midi_fx_ui::show(&ctx, &mut self.project, &mut self.ui);
        transform_ui::show(&ctx, &mut self.project, &mut self.ui);
        smart_tempo::show(&ctx, &mut self.project, &mut self.ui);
        self.show_save_prompt(&ctx);
        self.show_revert_prompt(&ctx);
        self.show_missing_audio(&ctx);
        self.show_recover_prompt(&ctx);
        self.track_history(&ctx);
        self.autosave_tick(&ctx);
        window_chrome::resize_edges(&ctx);
    }
}

/// The in-window menu bar; on macOS, where the menus are in the system menu bar, only a line
/// for errors and warnings while there is one.
fn top_bar(ui: &mut egui::Ui, p: &mut Project, s: &mut UiState) {
    let frame = egui::Frame::side_top_panel(ui.style()).fill(menus::bar_fill(s.light_menus));
    if menus::IN_WINDOW {
        let bar = egui::Panel::top("menu")
            .frame(frame)
            .show(ui, |ui| menus::menu_bar(ui, p, s));
        if window_chrome::CUSTOM {
            let fg = menus::bar_text(s.light_menus);
            window_chrome::bar_controls(ui, bar.response.rect, bar.inner + 8.0, fg);
        }
    } else if menus::has_status(p, s) {
        egui::Panel::top("status")
            .frame(frame)
            .show(ui, |ui| ui.horizontal(|ui| menus::status_line(ui, p, s)));
    }
}

/// Log to stderr; `RUST_LOG` overrides the default (warnings, plus info from ProWave; the
/// Vulkan loader's harmless layer-manifest warnings from `wgpu_hal` are hidden).
///
/// The same events go to the debug log's file whatever `RUST_LOG` says (`debug_log.rs`:
/// nothing is written there until `debug_log::install` has run).
fn init_logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::Layer;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,wgpu_hal=error,prowave=info"));
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(filter))
        .with(debug_log::FileLayer.with_filter(debug_log::FileLayer::filter()))
        .init();
}

/// The Pro Wave logo, 256×256 with transparency (generated from dist/icons/prowave-1024.png).
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon-256.png");

/// The Flex and Smart Tempo layout pictures (`PROWAVE_SHOT_SCENE=flex…`): a drum loop on an
/// audio track, made in the temporary folder, with Flex markers, a Flex Pitch MIDI track and
/// a Groove Track; `flexeditor` opens the Smart Tempo Editor on it, `flexmenu` the loop's
/// right-click menu and `flexgroove` a track's.
fn shot_flex_scene(app: &mut App, ctx: &egui::Context, kind: &str) {
    let dir = std::env::temp_dir().join("prowave-shots");
    let _ = std::fs::create_dir_all(&dir);
    let wav = dir.join("Drum Loop.wav");
    // Two bars of a 96 BPM beat: kick, snare and hats, a little late here and there.
    let rate = 44_100usize;
    let beat = 60.0 / 96.0;
    let frames = (beat * 8.0 * 2.0 * rate as f64) as usize;
    let mut v = vec![0f32; frames];
    let mut seed = 7u32;
    for k in 0..32 {
        let t = k as f64 * beat / 2.0 + if k % 4 == 3 { 0.025 } else { 0.0 };
        let at = (t * rate as f64) as usize;
        let (len, level, low) = match k % 4 {
            0 => (9000, 0.9, true),
            2 => (6000, 0.8, false),
            _ => (2500, 0.07, false),
        };
        for i in 0..len {
            if at + i >= frames {
                break;
            }
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
            let decay = (-(i as f32) / (len as f32 / 5.0)).exp();
            let body = if low {
                (i as f32 * 60.0 * std::f32::consts::TAU / rate as f32).sin()
            } else {
                noise
            };
            v[at + i] += body * level * decay;
        }
    }
    let stereo: Vec<f32> = v.iter().flat_map(|s| [*s, *s]).collect();
    if prowave_engine::write_wav(&wav, &stereo, rate as u32).is_err() {
        return;
    }
    let pr = &mut app.project;
    pr.position_beats = 0.0;
    if import::import_audio(pr, &wav, ctx).is_err() {
        return;
    }
    let t = pr.tracks.len() - 1;
    pr.tracks[t].regions[0].start_bar = 3.0;
    // Move the audio track near the top, where the pictures see it.
    let track = pr.tracks.remove(t);
    pr.tracks.insert(5, track);
    let t = 5;
    flex_edit::set_mode(pr, t, 0, prowave_engine::FlexMode::Rhythmic);
    if let Some(f) = pr.tracks[t].regions[0]
        .audio
        .as_mut()
        .and_then(|a| a.flex.as_mut())
    {
        f.markers = flex_edit::markers_from(
            (1..32).map(|k| (k as f64 * beat / 2.0, k as f64 * beat / 2.0 * 0.98)),
        );
    }
    groove::set_groove_track(pr, Some(t));
    pr.tracks[0].params.follow_groove = true;
    pr.selected_track = t;
    app.ui.tracks.select_only(t, 0);
    match kind {
        "editor" => smart_tempo::open_editor(&app.project, &mut app.ui, t, 0),
        "menu" => app.ui.tracks.shot_menu = Some((t, Some(0))),
        "groove" => app.ui.tracks.shot_menu = Some((0, None)),
        _ => {}
    }
}

/// The Mixer layout pictures (`PROWAVE_SHOT_SCENE=mix…`): the demo project playing, with two
/// Aux strips (a reverb and a delay), sends to them, effects on the strips, a compressor
/// working, and automation (an overridden envelope among them). `mixfx` also opens the compressor's window,
/// `mixeq` the Channel EQ's, `mixspace` the Space Designer's and `mixauto` Automation Mode.
fn shot_mixer_scene(app: &mut App, kind: &str) {
    use model::{AutoTarget, Insert, SendSlot, TrackKind};
    use prowave_engine::FxKind;
    let p = &mut app.project;
    let aux = |p: &mut model::Project, name: &str, kind: FxKind, mix: usize| {
        let i = p.add_track(TrackKind::Aux);
        p.tracks[i].name = name.into();
        let mut fx = Insert::new(kind);
        fx.params[mix] = 1.0;
        p.tracks[i].inserts = vec![fx];
        p.tracks[i].volume_db = -4.0;
    };
    aux(p, "Hall Reverb", FxKind::Reverb, 3);
    aux(p, "Echo", FxKind::Delay, 4);
    let at =
        |p: &model::Project, name: &str| p.tracks.iter().position(|t| t.name == name).unwrap_or(0);
    let piano = at(p, "Classic Electric Piano");
    let grand = at(p, "Steinway Grand Piano");
    let pad = at(p, "Analog Pad");
    let drums = at(p, "Drummer");
    let bass = at(p, "Electric Bass");
    let vocal = at(p, "Lead Vocal");
    for (t, a, b) in [
        (piano, 0.45, 0.30),
        (grand, 0.35, 0.0),
        (pad, 0.60, 0.25),
        (bass, 0.20, 0.0),
        (vocal, 0.58, 0.42),
    ] {
        let mut v = vec![SendSlot {
            bus: Some(1),
            level: a,
            pre: t == pad,
        }];
        if b > 0.0 {
            v.push(SendSlot {
                bus: Some(2),
                level: b,
                pre: false,
            });
        }
        p.tracks[t].sends = v;
    }
    // A broad boost low and high, a notch in the middle.
    let mut eq = Insert::new(FxKind::ChannelEq);
    eq.params[..5].copy_from_slice(&[4.0, -3.5, 600.0, 1.4, 5.0]);
    p.tracks[piano].inserts = vec![Insert::new(FxKind::Delay), eq];
    let mut eq2 = Insert::new(FxKind::ChannelEq);
    eq2.params[..5].copy_from_slice(&[-2.0, 5.0, 2500.0, 0.9, 1.0]);
    let mut comp = Insert::new(FxKind::Compressor);
    comp.params[0] = -34.0;
    comp.params[1] = 6.0;
    p.tracks[grand].inserts = vec![eq2, comp];
    let mut multi = Insert::new(FxKind::MultiEq);
    multi.params[..16].copy_from_slice(&[
        70.0, 3.0, 200.0, -4.0, 1.2, 700.0, 2.5, 1.5, 2200.0, -3.0, 2.0, 5500.0, 5.0, 1.0, 11000.0,
        -2.0,
    ]);
    p.tracks[pad].inserts = vec![Insert::new(FxKind::Chorus), multi];
    // A noise gate and a limiter on the vocal, and a group of the two pianos.
    let mut gate = Insert::new(FxKind::Gate);
    gate.params[0] = -38.0;
    let mut limiter = Insert::new(FxKind::Limiter);
    limiter.params[0] = 9.0;
    limiter.params[1] = -3.0;
    p.tracks[vocal].inserts = vec![gate, limiter];
    if let Some(g) = p.add_group("Keys") {
        p.assign_group(piano, Some(g));
        p.assign_group(grand, Some(g));
    }
    // The pad's fader envelope is overridden by hand (its LED grey); the bass's mute is
    // automated.
    p.tracks[pad].auto.set_point(AutoTarget::Volume, 0.0, -8.0);
    p.tracks[pad].auto.overridden.push(AutoTarget::Volume);
    let _ = drums;
    for (beat, m) in [(0.0, 0.0), (32.0, 1.0), (40.0, 0.0)] {
        p.tracks[bass].auto.set_point(AutoTarget::Mute, beat, m);
    }
    for (beat, db) in [
        (0.0, -9.0),
        (16.0, -3.2),
        (32.0, -9.0),
        (48.0, -1.0),
        (64.0, -12.0),
    ] {
        p.tracks[piano].auto.set_point(AutoTarget::Volume, beat, db);
    }
    for (beat, pan) in [(0.0, -0.6), (24.0, 0.6), (48.0, -0.2)] {
        p.tracks[piano].auto.set_point(AutoTarget::Pan, beat, pan);
    }
    p.tracks[grand]
        .auto
        .set_point(AutoTarget::Volume, 0.0, -4.0);
    // The Tape Delay's feedback follows a lane with bent stretches.
    let feedback = AutoTarget::Fx { slot: 0, param: 1 };
    for (beat, v) in [(0.0, 0.2), (16.0, 0.8), (40.0, 0.35), (60.0, 0.9)] {
        p.tracks[piano].auto.set_point(feedback, beat, v);
    }
    p.tracks[piano].auto.fx[0].points[0].curve = 0.7;
    p.tracks[piano].auto.fx[0].points[1].curve = -0.6;
    p.tracks[piano].auto.shown = feedback;
    let (piano_t, grand_t) = (piano, grand);
    p.selected_track = grand_t;
    p.position_beats = 16.0;
    p.playing = true;
    app.ui.show_mixer = true;
    app.ui.bottom = Bottom::Mixer;
    match kind {
        "fx" => app.ui.mixer.fx_window = Some((grand_t, 1)),
        "eq" => app.ui.mixer.fx_window = Some((piano_t, 1)),
        "multi" => app.ui.mixer.fx_window = Some((pad, 1)),
        "limiter" => app.ui.mixer.fx_window = Some((vocal, 1)),
        "master" => {
            // The Mastering Glue preset on the Stereo Out strip.
            let mut glue = Insert::new(FxKind::Reverb);
            glue.params = space_designer_ui::mastering_preset(0);
            app.project.master_inserts = vec![glue];
            app.ui.mixer.fx_window = Some((mixer::MASTER_STRIP, 0));
        }
        "space" => {
            app.project.tracks[bass].inserts = vec![Insert::new(FxKind::Reverb)];
            app.ui.mixer.fx_window = Some((bass, 0));
        }
        "auto" => {
            // Automation Mode, with the piano's lanes laid out.
            app.project.selected_track = piano_t;
            automation_ui::set_mode(&mut app.project, &mut app.ui.auto, true);
        }
        _ => {}
    }
}

/// The window's class (Wayland: its app id). Wayland desktops find the icon and the menu entry
/// by the `.desktop` file's name, which is `prowave-studio` for the packages and the Flatpak's
/// own id inside a Flatpak, so the class is the same; X11 desktops use `StartupWMClass`.
fn window_app_id() -> String {
    std::env::var("FLATPAK_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "prowave-studio".to_string())
}

fn main() -> eframe::Result {
    bench::mark_start();
    // Started by an update that is waiting for the program to close: put the update in place.
    if updater::run_helper_if_requested() {
        return Ok(());
    }
    // The MIDI timing check runs without a window and exits.
    let plain: Vec<String> = std::env::args().collect();
    if let Some(i) = plain.iter().position(|a| a == "--dsp-load") {
        vst3_scan::exit_now(dsp_load_check::run(&plain[i + 1..]));
    }
    // VST3 scanning and checks run in helper copies of this program (see vst3_scan.rs).
    if let Some(i) = plain.iter().position(|a| a == "--vst3-scan") {
        vst3_scan::exit_now(vst3_scan::run_scan_helper(&plain[i + 1..]));
    }
    if let Some(i) = plain.iter().position(|a| a == "--vst3-check") {
        vst3_scan::exit_now(vst3_scan::run_check(&plain[i + 1..]));
    }
    if let Some(i) = plain.iter().position(|a| a == "--vst3-check-all") {
        std::process::exit(vst3_scan::run_check_all(&plain[i + 1..]));
    }
    if let Some(i) = plain.iter().position(|a| a == "--midi-timing") {
        std::process::exit(midi_timing::run(&plain[i + 1..]));
    }
    // The app without a window, serving the control socket (see control_api/headless.rs).
    #[cfg(unix)]
    if let Some(i) = plain.iter().position(|a| a == "--control-headless") {
        init_logging();
        vst3_scan::exit_now(control_api::headless::run(&plain[i + 1..]));
    }
    let all_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let bench_out = bench::requested(&all_args);
    let shots_dir = bench::shots_requested(&all_args);
    if bench_out.is_none() && shots_dir.is_none() {
        updater::clean_up_after_update();
    }
    // Measuring runs leave the user's settings (recent projects, size) alone.
    let measuring = bench_out.is_some() || shots_dir.is_some();
    // Release builds: on a crash, write a report to the temp folder instead of a raw panic.
    human_panic::setup_panic!(human_panic::Metadata::new(
        APP_NAME,
        env!("CARGO_PKG_VERSION")
    ));
    // Every panic is written to the crash log first (see crash_log.rs).
    crash_log::install();
    init_logging();
    // The debug log's file (see debug_log.rs). A measuring run leaves it alone.
    if !measuring {
        if let Some(dir) = debug_log::default_dir() {
            debug_log::install(&dir);
        }
        debug_log::info(debug_log::Area::App, diagnostics::start_line());
    }
    i18n::init();
    project_io::remove_stale_media(std::time::Duration::from_secs(7 * 24 * 3600));
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1600.0, 980.0])
        // Smaller than this the panels have no room left, even scaled down.
        .with_min_inner_size([800.0, 520.0])
        // Fill the screen, as Logic does; on a small screen 1600 x 980 would not fit.
        .with_maximized(true)
        // Just the app name (the private build adds its commit), on every system: no project
        // name or view in the title bar.
        .with_title(window_title())
        // Window class: lets Linux desktops match the window to its .desktop entry and icon.
        .with_app_id(window_app_id())
        // Windows and Linux: no title bar from the system; the menu bar row has the window
        // buttons (see window_chrome.rs).
        .with_decorations(!window_chrome::CUSTOM);
    // Title bar / taskbar icon. A broken icon must not stop the app from starting.
    // macOS takes the Dock icon from the app bundle (prowave.icns, on the macOS icon tile);
    // setting one here would swap it for the bare logo once the app is running. An empty
    // icon tells eframe to leave the Dock icon alone instead of using its default egui logo.
    if cfg!(target_os = "macos") {
        viewport = viewport.with_icon(egui::IconData::default());
    } else {
        match eframe::icon_data::from_png_bytes(APP_ICON_PNG) {
            Ok(icon) => viewport = viewport.with_icon(icon),
            Err(e) => tracing::warn!("app icon could not be decoded: {e}"),
        }
    }
    let wgpu_options = graphics::config();
    let started_backends = graphics::started_backends(&wgpu_options);
    let opts = eframe::NativeOptions {
        viewport,
        wgpu_options,
        ..Default::default()
    };
    // Files opened from the Finder / `open` / the Dock arrive as Apple Events (see
    // open_documents.rs); the listener goes in before the event loop starts.
    if !measuring {
        open_documents::install();
    }
    let result = eframe::run_native(
        APP_NAME,
        opts,
        Box::new(|cc| {
            theme::load_settings();
            theme::apply(&cc.egui_ctx);
            // Cmd/Ctrl + = / - / 0 resize the interface through `ui_scale` instead, which
            // also keeps the fit for small windows.
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            // Every start begins clean; only the layout pictures need something to show.
            let project = if shots_dir.is_some() {
                Project::demo()
            } else {
                Project::empty()
            };
            let mut audio_error = None;
            let mut midi_out = None;
            // Pictures and measurements use the default output, or the one named by its Core
            // Audio uid in `PROWAVE_SHOT_OUTPUT` (a silent virtual device keeps playing
            // scenes, `PROWAVE_SHOT_SCENE=mix…`, off the speakers).
            let (output, input) = if measuring {
                (std::env::var("PROWAVE_SHOT_OUTPUT").ok(), None)
            } else {
                audio_rec::InputChoice::saved_devices()
            };
            let buffer = (!measuring).then(|| {
                let m = engine_mode::Modes::load();
                m.io_of(m.mode)
            });
            // Pictures and measurements play on the device's own pair.
            if !measuring {
                output_pair::apply();
            }
            let sync = match prowave_engine::Engine::start_with_devices(buffer, output, input) {
                Ok(e) => {
                    let mut sync = engine_sync::EngineSync::new(e, &project);
                    if !measuring {
                        midi_out =
                            sync.take_midi_out()
                                .zip(sync.take_mtc_out())
                                .map(|(notes, mtc)| {
                                    midi_out::MidiOut::start(midi_out::Queues { notes, mtc })
                                });
                    }
                    Some(sync)
                }
                Err(err) => {
                    tracing::error!(target: "prowave::audio", "device open failed: {err}: audio is off");
                    audio_error =
                        Some(i18n::trf("No sound: {}. Check your audio device.", &[&err]));
                    None
                }
            };
            let mut app = App {
                saved: file_commands::content(&project),
                history: undo::History::new(&project),
                project,
                ui: UiState::new(),
                sync,
                plugins: plugins::PluginHost::default(),
                path: None,
                native_menu: None,
                bench: bench_out.clone().map(bench::Probe::new),
                shots: shots_dir.clone().map(bench::LayoutShots::new),
                frames_since_record: 0,
                midi: (!measuring).then(|| midi_in::MidiIn::new(Some(cc.egui_ctx.clone()))),
                controllers: (!measuring)
                    .then(|| controller_map::ControllerMap::start(Some(cc.egui_ctx.clone()))),
                midi_out,
                mtc_in: (!measuring).then(|| mtc_in::MtcIn::new(cc.egui_ctx.clone())),
                clock_in: clock_in::ClockIn::default(),
                clock_follow: clock_follow::ClockFollower::default(),
                chase: mtc_in::Chase::default(),
                autosave: autosave::Autosave::off(),
                #[cfg(unix)]
                control: None,
                updater: updater::Updater::new(),
            };
            if measuring {
                // A measuring run closes by itself and never asks.
                app.autosave.quit_confirmed = true;
            } else {
                // This run's session folder and its lock, then what earlier runs left: a
                // recovery copy from a run that crashed, or was quit without saving audio it
                // had recorded, is offered.
                recovery::session_dir();
                let offers = recovery::sweep(&recovery::root(), std::time::SystemTime::now());
                for c in &offers {
                    tracing::info!(
                        "recovery copy of \"{}\" in {} ({})",
                        c.name,
                        c.dir.display(),
                        if c.unclean {
                            "that run did not end cleanly"
                        } else {
                            "that run was quit without saving"
                        }
                    );
                }
                app.autosave = autosave::Autosave::on(offers);
                // The control socket (off with PROWAVE_NO_CONTROL=1).
                #[cfg(unix)]
                {
                    app.control = control_api::Control::start();
                }
            }
            if !measuring {
                {
                    app.ui.update_auto = updater::auto_enabled();
                    #[cfg(unix)]
                    {
                        app.ui.control_allowed = control_api::allowed();
                    }
                }
                app.ui.software_monitoring = audio_rec::software_monitoring();
                app.ui.fit.on_drop = fit_grid::on_drop_setting();
                app.ui.flex.auto.how = audio_follow::setting();
                app.ui.modes = engine_mode::Modes::load();
                let mode = app.ui.modes.mode;
                // Low Latency Mode as it was left: the mode sets it, the menu can change it.
                let low_latency = audio_rec::low_latency();
                engine_mode::set_mode(&mut app.ui, mode);
                app.ui.low_latency = low_latency;
                audio_rec::set_low_latency(low_latency);
                app.ui.mixer.au_list = plugins::choices();
                plugins::log_counts(&app.ui.mixer.au_list);
                diagnostics::watch_audio_devices();
                vst3_scan::start_background_scan();
                if let Some(id) = plugins::check_last_crash() {
                    app.ui.status = Some(format!(
                        "{id} crashed Pro Wave while it opened; it is turned off until you pick it again"
                    ));
                }
                app.updater.check_at_startup();
            }
            #[cfg(target_os = "macos")]
            {
                app.native_menu = Some(native_menu::NativeMenu::install(&cc.egui_ctx));
            }
            app.ui.status = audio_error;
            if let Some(n) = measuring
                .then(|| {
                    std::env::var("PROWAVE_BENCH_TRACKS")
                        .ok()?
                        .parse::<usize>()
                        .ok()
                })
                .flatten()
            {
                app.project = bench::many_tracks(n.clamp(1, 1000));
                app.saved = file_commands::content(&app.project);
                app.history.reset(&app.project);
            }
            if app.shots.is_some() {
                // The pictures also show the Tempo track, with a few tempo changes.
                app.ui.tracks.show_tempo = true;
                app.ui.tracks.show_markers = true;
                app.ui.tracks.show_signatures = true;
                app.project.set_signature_from(5, (3, 4));
                app.project.set_signature_from(9, (6, 8));
                // A VCA and an External MIDI track near the front, to see their strips.
                {
                    use model::{Track, TrackKind};
                    let pr = &mut app.project;
                    pr.tracks.insert(1, Track::new("VCA 1", TrackKind::Vca));
                    pr.vca_inserted(1);
                    let mut ext = Track::new("External MIDI 1", TrackKind::ExternalMidi);
                    ext.midi_port = Some("USB MIDI Interface".into());
                    ext.midi_channel = 3;
                    pr.tracks.insert(2, ext);
                    pr.vca_inserted(2);
                    pr.assign_vca(0, Some(1));
                    pr.assign_vca(3, Some(1));
                    pr.tracks[1].volume_db = -4.0;
                }
                if let Some(r) = app
                    .project
                    .tracks
                    .get_mut(4)
                    .and_then(|t| t.regions.get_mut(0))
                {
                    r.params.fade_in = 4.0;
                    r.params.fade_out = 8.0;
                }
                for (bar, name) in [(0.0, "Intro"), (4.0, "Verse"), (12.0, "Chorus")] {
                    let i = app.project.add_marker(app.project.bar_to_beats(bar));
                    app.project.markers[i].name = name.into();
                }
                app.project.add_tempo_change(32.0, 132.0);
                app.project.add_tempo_change(48.0, 104.0);
                // A tempo curve from the first change to the second.
                app.project.set_tempo_ramp(1, true);
                // `PROWAVE_SHOT_SCENE=pattern` or `drummer` opens that editor on a new region
                // of the Drummer track.
                let scene = std::env::var("PROWAVE_SHOT_SCENE").unwrap_or_default();
                // `midi-out`: the External MIDI track selected, with a program and a bank set.
                if scene == "midi-out" {
                    if let Some(ti) = app
                        .project
                        .tracks
                        .iter()
                        .position(|t| t.kind == crate::model::TrackKind::ExternalMidi)
                    {
                        app.project.selected_track = ti;
                        app.project.tracks[ti].midi_program = Some(40);
                        app.project.tracks[ti].midi_bank = Some(2);
                        app.ui.inspector.track_open = true;
                    }
                }
                // `select-all`: every region selected (Edit > Select All).
                if scene == "select-all" {
                    app.ui.tracks.select_all(&app.project);
                }
                // `tracks-extras`: the Master strip, two hidden header parts and a chosen icon.
                if scene == "tracks-extras" {
                    app.project.show_master_track = true;
                    app.project.header_hidden = vec![
                        crate::model::HeaderPart::Pan,
                        crate::model::HeaderPart::Volume,
                    ];
                    app.project.tracks[0].icon = Some(crate::track_icons::IconKind::Guitar);
                }
                // `settings-metronome` and the like open Project Settings on that tab.
                app.ui.settings_tab = match scene.as_str() {
                    "settings-general" => Some(project_settings::SettingsTab::General),
                    "settings-sync" => Some(project_settings::SettingsTab::Synchronization),
                    "settings-metronome" => Some(project_settings::SettingsTab::Metronome),
                    "settings-recording" => Some(project_settings::SettingsTab::Recording),
                    "settings-tuning" => Some(project_settings::SettingsTab::Tuning),
                    "settings-audio" => Some(project_settings::SettingsTab::Audio),
                    "settings-midi" => Some(project_settings::SettingsTab::Midi),
                    _ => None,
                };
                if scene == "score" || scene == "midifx" {
                    app.ui.tracks.select_only(0, 0);
                    app.project.selected_track = 0;
                    app.ui.bottom = Bottom::PianoRoll;
                    app.ui.score_tab = true;
                    app.ui.show_midi_fx = scene == "midifx";
                    app.project.tracks[0].midi_fx = vec![
                        midi_fx::FxSlot {
                            fx: midi_fx::MidiFx::Arpeggiator(prowave_engine::ArpSettings {
                                rate: prowave_engine::ArpRate::Eighth,
                                mode: prowave_engine::ArpMode::UpDown,
                                octaves: 2,
                                ..Default::default()
                            }),
                            on: true,
                        },
                        midi_fx::FxSlot {
                            fx: midi_fx::MidiFx::Scale {
                                root: 0,
                                minor: true,
                            },
                            on: true,
                        },
                    ];
                }
                if let Some(kind) = scene.strip_prefix("flex") {
                    shot_flex_scene(&mut app, &cc.egui_ctx, kind);
                }
                if let Some(kind) = scene.strip_prefix("mix") {
                    shot_mixer_scene(&mut app, kind);
                }
                if scene == "pattern" || scene == "drummer" {
                    let pr = &mut app.project;
                    if let Some(t) = pr
                        .tracks
                        .iter()
                        .position(|t| t.kind == model::TrackKind::Drummer)
                    {
                        if let Some(ri) = pr.add_generated_region(t, scene == "drummer", 40.0) {
                            pr.selected_track = t;
                            app.ui.tracks.select_only(t, ri);
                            app.ui.bottom = Bottom::PianoRoll;
                        }
                    }
                }
                app.saved = file_commands::content(&app.project);
                app.history.reset(&app.project);
            }
            if !measuring {
                app.ui.recent = recent_files::Recent::load();
                open_documents::set_context(&cc.egui_ctx);
                app.ui.ui_scale = ui_scale::load();
            }
            // `prowave song.prowave` opens a project; `prowave song.wav drums.aiff` imports each
            // file as an audio track (into the opened project, if any).
            // `--play` starts the transport on launch; `--piano` opens the Piano Roll.
            // A benchmark run takes no other arguments.
            let args: Vec<std::ffi::OsString> = if measuring {
                Vec::new()
            } else {
                std::env::args_os().skip(1).collect()
            };
            let is_project = |a: &std::ffi::OsString| {
                std::path::Path::new(a)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(prowave_project::EXTENSION))
            };
            if let Some(file) = args.iter().find(|a| is_project(a)) {
                app.open(std::path::Path::new(file), &cc.egui_ctx);
            }
            for arg in args.iter().filter(|a| !is_project(a)) {
                if arg == "--play" {
                    app.project.playing = true;
                } else if arg == "--piano" {
                    app.ui.bottom = Bottom::PianoRoll;
                } else {
                    app.import(std::path::Path::new(arg), &cc.egui_ctx);
                }
            }
            Ok(Box::new(app))
        }),
    );
    // The app (and with it the engine's open media files) is gone by now: the session folder
    // goes too, unless it holds a recovery copy for the next start.
    recovery::end_session();
    match &result {
        Ok(()) => debug_log::info(debug_log::Area::App, "quit"),
        Err(e) => debug_log::error(debug_log::Area::App, format!("quit: {e}")),
    }
    // OpenGL can't draw to this window: the app never started, so try the system's own API.
    let step = std::env::var(graphics::STEP_VAR)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if let Some(how) = result.as_ref().err().and_then(|e| {
        graphics::next_relaunch(
            step,
            started_backends,
            e,
            wayland,
            cfg!(target_os = "linux"),
        )
    }) {
        tracing::warn!("the window could not be drawn; relaunching ({how:?})");
        match graphics::relaunch(&how) {
            Ok(code) => std::process::exit(code),
            Err(e) => tracing::error!("could not relaunch: {e}"),
        }
    }
    if let (Some(out), Err(e)) = (&bench_out, &result) {
        bench::report_without_window(out, &e.to_string());
        return Ok(());
    }
    // Some VST3s crash in their static destructors (Native Instruments' Qt teardown), so a
    // run that loaded VST3 code ends without running them. Everything is saved by now.
    #[cfg(target_os = "macos")]
    if prowave_engine::vst3::any_loaded() {
        if let Err(e) = &result {
            eprintln!("{e}");
        }
        vst3_scan::exit_now(i32::from(result.is_err()));
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_icon_decodes_as_a_square_rgba_image() {
        let icon = eframe::icon_data::from_png_bytes(super::APP_ICON_PNG).unwrap();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }
}
