# Pro Wave (Yuri's Version)

**Pro Wave (Yuri's Version)** is a free, open-source music production program (DAW) for macOS,
written in Rust. Its look and workflow follow Apple's Logic Pro; it hosts your Audio Unit and
VST3 plug-ins and adds tools of its own. It is drawn with [egui](https://github.com/emilk/egui):
no Electron, no JUCE.

It is the public edition of a personal fork of [Pro Wave](https://github.com/fabox-os/Pro-Wave)
(GPL-3.0). It runs on macOS 11 or later, on Apple silicon and Intel Macs.

> **Status:** early development. Expect missing features and rough edges; save often.

## What it does

- **Plug-ins:** Audio Unit and VST3 instruments and effects, with their own windows.
- **Automation** in the style of Ableton Live: automation mode, draw mode, arm, lanes per
  parameter, for the mixer, the built-in effects and plug-ins.
- **Native effects:** Lemon Limiter, Press (multiband maximiser), Lemon Transient Processor,
  Lemon Soft Clipper, Lemon Fast Distortion (ports of Lemon Studio's open-source effects),
  plus Channel EQ, Compressor, Space Designer-style convolution reverb, Tape Delay, Chorus,
  Phaser, Overdrive, Filter, Gate, Limiter, multi-band EQ and an amp designer.
- **Channel Rack:** a step-sequenced sample rack.
- **808:** a tuned, monophonic 808 bass, synthesized or played from a one-shot you choose.
- **Bounce:** File > Bounce > Project or Section, File > Export > All Tracks as Audio Files,
  Bounce Regions or Tracks in Place (WAV or AIFF).
- **Singer and Vocal Top Line:** type words on Piano Roll notes and the
  [CHIMERA](https://github.com/jamesondh/chimera-vocal-synth) voice (MIT, a physical model of
  the vocal tract, built in; nothing to download) sings them. A second singer, DiffSinger, is
  installed by `bash tools/vocal/setup.sh` (about 800 MB); its voice you download yourself, and
  that voice's vocoder is licensed for non-commercial use only (the script says so before it
  installs it; see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)).
- **Mac accessibility** exposes transport buttons and mixer values to tools such as Skydive.
  Use the names Play, Stop, Cycle, Master Volume, Pan and Volume dB.
  The app includes the optional command-line client in `Contents/Helpers/prowavectl`.
- **Control interface:** another program on the Mac (a script, or an AI agent through the MCP
  server `prowavectl mcp`) can drive the running app over a Unix socket; see
  [`docs/CONTROL-API.md`](docs/CONTROL-API.md). It is off until you choose Help > Allow Control
  by Other Programs.
- **Piano Roll** with Logic's editing commands: quantize, scale quantize, velocity lane, MIDI
  draw lanes; Score, Step and Event List editors.
- **Pro Wave Tune** (pitch correction, with a drawn correction lane) and the **Pitch Editor**
  (note-by-note editing of an audio region).
- **Spectrogram** view and **Paint Image to Audio**.
- **MIDI:** clock in and out, MIDI out to hardware synths, MIDI Time Code, a MIDI Monitor,
  Musical Typing (play with the computer keyboard).
- **Audio engine:** a low-latency duplex Core Audio engine (input and output in one callback),
  record and mix modes, time stretch (Signalsmith Stretch).

## Status

How much of the app works today, counted from the source: a menu entry is done when it can be
used, and a roadmap item when it is ticked in [`ROADMAP.md`](ROADMAP.md). Run `cargo xtask status`
to update this section.

<!-- status:start (made by `cargo xtask status`) -->
![Pro Wave status: menu entries and roadmap items, done and to do](docs/status.svg)

| | Done | Started | Total | Done % |
| --- | ---: | ---: | ---: | ---: |
| Menu entries | 173 | 0 | 293 | 59.04% |
| Roadmap items | 24 | 14 | 77 | 31.17% |
<!-- status:end -->

## Download

Get `ProWave-Mac.dmg` from the [Releases page](https://github.com/yuribeats/prowave/releases),
open it and drag **Pro Wave (Yuri's Version)** to Applications. The app checks for updates
itself (Help > Check for Updates…), using `prowave-macos-universal.zip` from the same page.

The app is ad-hoc signed, not notarized by Apple: the first time, Control-click it in
Applications, choose Open, then Open again.

## Build from source

Rust stable and Xcode's command line tools are needed.

```sh
cargo run --release -p prowave-app                  # the app
cargo run --release -p prowave-app -- song.prowave   # open a project
cargo xtask check                                    # fmt, clippy -D warnings, tests, cargo-deny, wasm check
bash dist/macos/release.sh                           # universal "Pro Wave (Yuri's Version).app", the zip and the DMG
```

Settings are kept in `~/Library/Application Support/prowave-mac`.

## Workspace

| Crate | What it is |
|---|---|
| [`crates/prowave-engine`](crates/prowave-engine) | Real-time audio engine: transport, tempo map, synth, mixer, effects, plug-in hosting, disk streaming |
| [`crates/prowave-app`](crates/prowave-app) | The desktop app (egui): every view and editor |
| [`crates/prowave-project`](crates/prowave-project) | The `.prowave` project file format |
| [`xtask`](xtask) | `cargo xtask check`, `wasm-check`, `rt-check`, `bench` and `status` |

## License

Copyright (C) 2026 the ProWave contributors.

Pro Wave (Yuri's Version) is free software: you can redistribute it and/or modify it under the
terms of the [GNU General Public License](LICENSE) as published by the Free Software Foundation,
either version 3 of the License, or (at your option) any later version (GPL-3.0-or-later). It is
distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the
implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.

Third-party code keeps its own license: the WORLD vocoder (modified BSD,
[`crates/prowave-engine/world`](crates/prowave-engine/world)), Signalsmith Stretch (MIT) and the
Rust crates listed in `Cargo.lock`.

## Trademarks

Pro Wave (Yuri's Version) is an independent project. It is not affiliated with, sponsored by or
endorsed by any of the companies below, and contains none of their code, artwork or sounds.

- Apple, Logic Pro, macOS and Audio Units are trademarks of Apple Inc.
- FL Studio and Fruity are trademarks of Image-Line Software.
- Ableton and Live are trademarks of Ableton AG.
- VST is a trademark of Steinberg Media Technologies GmbH.

The names are used only to describe the workflows Pro Wave (Yuri's Version) follows.
