//! Native USB HID driver for the Native Instruments Komplete Kontrol A49 (`0x17CC:0x1740`,
//! vendor usage page `0xFF01`).
//!
//! Uses direct macOS `IOKit` + `CoreFoundation` FFI (zero external Cargo crates) on a dedicated
//! background RunLoop thread plus a non-blocking USB writer thread so the UI and audio threads
//! never stall on HID I/O or OLED inter-packet delays. Non-macOS targets compile a clean no-op
//! stub while retaining the pure protocol decoder/OLED renderer for cross-platform tests.

#[cfg(target_os = "macos")]
use std::collections::VecDeque;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::{Arc, Condvar, Mutex};

pub const VENDOR_ID: u16 = 0x17CC;
pub const PRODUCT_ID: u16 = 0x1740;
#[cfg(target_os = "macos")]
pub const USAGE_PAGE: u16 = 0xFF01;

pub const REPORT_ID_INPUT: u8 = 0x01;
pub const REPORT_ID_LED: u8 = 0x80;
pub const REPORT_ID_DISPLAY: u8 = 0xE0;
#[cfg(target_os = "macos")]
pub const REPORT_ID_FEATURE_F8: u8 = 0xF8;
#[cfg(target_os = "macos")]
pub const REPORT_ID_FEATURE_D0: u8 = 0xD0;

pub const DISPLAY_WIDTH: usize = 128;
pub const DISPLAY_HEIGHT: usize = 32;
pub const DISPLAY_PAGES: usize = DISPLAY_HEIGHT / 8;
pub const DISPLAY_FRAMEBUFFER_LEN: usize = DISPLAY_WIDTH * DISPLAY_PAGES; // 512 bytes
pub const DISPLAY_PACKET_LEN: usize = 9 + DISPLAY_WIDTH * 2; // 265 bytes
pub const LED_PAYLOAD_LEN: usize = 90;
pub const LED_REPORT_LEN: usize = 1 + LED_PAYLOAD_LEN; // 91 bytes

pub const INPUT_ENCODER_INDEX: usize = 28;
pub const INPUT_OCTAVE_BASE: i32 = 0x24;
pub const INPUT_OCTAVE_STEP: i32 = 0x0C;

pub const LED_OFF: u8 = 0x00;
pub const LED_DIM: u8 = 0x20;
pub const LED_BRIGHT: u8 = 0xFF;

#[cfg(target_os = "macos")]
const DISPLAY_PREPARE_CMD: [u8; 3] = [0xA0, 0x07, 0x00];
#[cfg(target_os = "macos")]
const DISPLAY_ENABLE_CMD: [u8; 3] = [0xA0, 0x03, 0x04];
#[cfg(target_os = "macos")]
const DISPLAY_SHUTDOWN_F8: [u8; 11] = [
    0xF8, 0x80, 0x00, 0x20, 0x00, 0x01, 0x00, 0x00, 0x00, 0x64, 0x00,
];

/// Startup LED seed frames expected by the A49 firmware before it accepts OLED framebuffers.
#[cfg(target_os = "macos")]
const DISPLAY_STARTUP_LED_SEQUENCE: [[u8; 22]; 10] = [
    [
        0x80, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x00, 0x7c, 0x7c, 0x7c, 0x7c, 0x7c, 0x7c, 0x00, 0x00,
        0x7c, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x7c,
    ],
    [
        0x80, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x00, 0x7c, 0x7c, 0x7c, 0x7c, 0x7c, 0x7c, 0x7c, 0x00,
        0x00, 0x7c, 0x7c, 0x00, 0x00, 0x7c, 0x7c,
    ],
    [
        0x80, 0x7c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x7c, 0x00, 0x00,
        0x7c, 0x7c, 0x00, 0x00, 0x00, 0x7c, 0x7c,
    ],
    [
        0x80, 0x7e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x7c, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x7e, 0x7c, 0x00, 0x00,
    ],
    [
        0x80, 0x7e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x7c, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x7e, 0x7c, 0x00, 0x00,
    ],
    [
        0x80, 0x7e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x7c, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x7e, 0x7c, 0x00, 0x00,
    ],
    [
        0x80, 0x7e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x7e, 0x7c, 0x00, 0x00,
    ],
    [
        0x80, 0x7c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x7c, 0x7c, 0x00, 0x7e, 0x7c, 0x7c, 0x7c,
    ],
    [
        0x80, 0x7c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x7c, 0x7c, 0x00, 0x7e, 0x7c, 0x7c, 0x7c,
    ],
    [
        0x80, 0x7c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7c, 0x00, 0x00, 0x7c, 0x7c, 0x7c, 0x00, 0x00,
        0x7c, 0x7c, 0x00, 0x00, 0x00, 0x7c, 0x7c,
    ],
];

/// Every physical button on the Komplete Kontrol A49.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum A49Button {
    Shift = 0,
    Scale = 1,
    Arp = 2,
    Undo = 3,
    Quantize = 4,
    Ideas = 5,
    Loop = 6,
    Metronome = 7,
    Tempo = 8,
    Play = 9,
    Record = 10,
    Stop = 11,
    PresetUp = 12,
    PresetDown = 13,
    Left = 14,
    Right = 15,
    Browser = 16,
    PlugIn = 17,
    Track = 18,
    BrowserKnobClick = 19,
}

impl A49Button {
    pub const ALL: [A49Button; 20] = [
        Self::Shift,
        Self::Scale,
        Self::Arp,
        Self::Undo,
        Self::Quantize,
        Self::Ideas,
        Self::Loop,
        Self::Metronome,
        Self::Tempo,
        Self::Play,
        Self::Record,
        Self::Stop,
        Self::PresetUp,
        Self::PresetDown,
        Self::Left,
        Self::Right,
        Self::Browser,
        Self::PlugIn,
        Self::Track,
        Self::BrowserKnobClick,
    ];

    /// `(byte_offset, bit_mask)` inside 30-byte input report `0x01`.
    pub const fn report_bit(self) -> (usize, u8) {
        match self {
            Self::Shift => (1, 0x01),
            Self::Scale => (1, 0x02),
            Self::Arp => (1, 0x04),
            Self::Undo => (1, 0x08),
            Self::Quantize => (1, 0x10),
            Self::Ideas => (1, 0x20),
            Self::Loop => (1, 0x40),
            Self::Metronome => (1, 0x80),
            Self::Tempo => (2, 0x01),
            Self::Play => (2, 0x02),
            Self::Record => (2, 0x04),
            Self::Stop => (2, 0x08),
            Self::PresetUp => (2, 0x10),
            Self::PresetDown => (2, 0x20),
            Self::Left => (2, 0x40),
            Self::Right => (2, 0x80),
            Self::Browser => (3, 0x01),
            Self::PlugIn => (3, 0x02),
            Self::Track => (3, 0x04),
            Self::BrowserKnobClick => (5, 0x02),
        }
    }

    /// Payload index inside LED output report `0x80` (`None` for 4D knob click).
    pub const fn led_index(self) -> Option<usize> {
        match self {
            Self::Shift => Some(0),
            Self::Scale => Some(1),
            Self::Arp => Some(2),
            Self::Undo => Some(3),
            Self::Quantize => Some(4),
            Self::Ideas => Some(5),
            Self::Loop => Some(6),
            Self::Metronome => Some(7),
            Self::Tempo => Some(8),
            Self::Play => Some(9),
            Self::Record => Some(10),
            Self::Stop => Some(11),
            Self::PresetUp => Some(12),
            Self::PresetDown => Some(13),
            Self::Left => Some(14),
            Self::Right => Some(15),
            Self::Browser => Some(16),
            Self::PlugIn => Some(17),
            Self::Track => Some(18),
            Self::BrowserKnobClick => None,
        }
    }

    pub const fn bit(self) -> u32 {
        1u32 << (self as u8)
    }
}

/// High-level events emitted by the A49 HID reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A49Event {
    Button {
        button: A49Button,
        pressed: bool,
        shift: bool,
    },
    /// Endless rotary encoder `0..8` movement (positive = clockwise).
    KnobDelta {
        knob: usize,
        delta: i32,
        shift: bool,
    },
    /// 4D push-encoder rotation (positive = clockwise).
    Encoder4D { delta: i32, shift: bool },
    /// Octave shift indicator changed (`-3..=+3`).
    OctaveChanged { offset: i32 },
    /// Device attached (`true`) or removed (`false`).
    Connected(bool),
}

/// Stateful decoder for 30-byte A49 input reports (`0x01`).
#[derive(Debug, Default)]
pub struct A49Decoder {
    prev_buttons: u32,
    prev_encoder: Option<u8>,
    prev_knobs: Option<[u16; 8]>,
    prev_octave: i32,
    seeded: bool,
}

impl A49Decoder {
    pub fn decode(&mut self, report: &[u8]) -> Vec<A49Event> {
        let mut events = Vec::new();
        if report.len() < 30 || report[0] != REPORT_ID_INPUT {
            return events;
        }

        let mut buttons = 0u32;
        for b in A49Button::ALL {
            let (idx, mask) = b.report_bit();
            if report[idx] & mask != 0 {
                buttons |= b.bit();
            }
        }
        let shift = (buttons & A49Button::Shift.bit()) != 0;

        if self.seeded {
            let released = self.prev_buttons & !buttons;
            let pressed = buttons & !self.prev_buttons;
            for b in A49Button::ALL {
                if released & b.bit() != 0 {
                    events.push(A49Event::Button {
                        button: b,
                        pressed: false,
                        shift,
                    });
                }
            }
            for b in A49Button::ALL {
                if pressed & b.bit() != 0 {
                    events.push(A49Event::Button {
                        button: b,
                        pressed: true,
                        shift,
                    });
                }
            }
        }
        self.prev_buttons = buttons;

        // 8 rotary encoders at bytes 6..22 as 10-bit wrapping counters (0..999).
        let mut knobs = [0u16; 8];
        for (i, slot) in knobs.iter_mut().enumerate() {
            let off = 6 + i * 2;
            *slot = u16::from_le_bytes([report[off], report[off + 1]]);
        }
        if let Some(prev) = self.prev_knobs {
            for i in 0..8 {
                let delta = decode_knob_delta(prev[i], knobs[i]);
                if delta != 0 {
                    events.push(A49Event::KnobDelta {
                        knob: i,
                        delta,
                        shift,
                    });
                }
            }
        }
        self.prev_knobs = Some(knobs);

        // 4D encoder at byte 28 (4-bit wrapping counter; clockwise decreases the counter).
        let enc = report[INPUT_ENCODER_INDEX] & 0x0F;
        if let Some(prev) = self.prev_encoder {
            if prev != enc {
                let raw = prev.wrapping_sub(enc) & 0x0F;
                let delta = if raw > 8 {
                    i32::from(raw) - 16
                } else {
                    i32::from(raw)
                };
                if delta != 0 {
                    events.push(A49Event::Encoder4D { delta, shift });
                }
            }
        }
        self.prev_encoder = Some(enc);

        // Octave indicator at byte 29.
        let oct = (i32::from(report[29]) - INPUT_OCTAVE_BASE) / INPUT_OCTAVE_STEP;
        if self.seeded && oct != self.prev_octave {
            events.push(A49Event::OctaveChanged { offset: oct });
        }
        self.prev_octave = oct;
        self.seeded = true;

        events
    }

    pub fn physical_buttons(&self) -> u32 {
        self.prev_buttons
    }

    pub fn octave_offset(&self) -> i32 {
        self.prev_octave
    }
}

/// Decodes a wrapping 0..999 rotary encoder step into a signed delta.
fn decode_knob_delta(prev: u16, cur: u16) -> i32 {
    if prev == cur || prev >= 1000 || cur >= 1000 {
        return 0;
    }
    let mut diff = i32::from(cur) - i32::from(prev);
    if diff > 500 {
        diff -= 1000;
    } else if diff < -500 {
        diff += 1000;
    }
    // Reject implausible noise spikes.
    if diff.abs() > 120 {
        0
    } else {
        diff
    }
}

/// Logical DAW state reflected on the A49 button LEDs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct A49LedFlags {
    pub play: bool,
    pub record: bool,
    pub loop_on: bool,
    pub metronome: bool,
    pub browser: bool,
    pub plugin_active: bool,
    pub track_active: bool,
    pub can_page_left: bool,
    pub can_page_right: bool,
    pub has_presets: bool,
    pub can_undo: bool,
    pub physical_mask: u32,
    pub octave_offset: i32,
}

const SHIFT_LAYER_LEDS: &[usize] = &[0, 1, 2, 3, 4, 9, 10, 11, 14, 15, 17, 18];

/// Builds the 91-byte LED output report (`0x80` + 90-byte payload).
pub fn build_led_report(flags: A49LedFlags) -> [u8; LED_REPORT_LEN] {
    let mut report = [0u8; LED_REPORT_LEN];
    report[0] = REPORT_ID_LED;
    let payload = &mut report[1..];

    for b in A49Button::ALL {
        if let Some(idx) = b.led_index() {
            payload[idx] = LED_DIM;
        }
    }
    // Firmware-managed octave LEDs (indices 19 and 20).
    payload[19] = if flags.octave_offset < 0 {
        LED_BRIGHT
    } else {
        LED_DIM
    };
    payload[20] = if flags.octave_offset > 0 {
        LED_BRIGHT
    } else {
        LED_DIM
    };

    let shift_held = (flags.physical_mask & A49Button::Shift.bit()) != 0;
    if shift_held {
        for b in A49Button::ALL {
            if let Some(idx) = b.led_index() {
                if !SHIFT_LAYER_LEDS.contains(&idx) {
                    payload[idx] = LED_OFF;
                }
            }
        }
    }

    let set_if = |p: &mut [u8], button: A49Button, bright: bool, dim_when_off: bool| {
        if let Some(idx) = button.led_index() {
            if shift_held && !SHIFT_LAYER_LEDS.contains(&idx) {
                return;
            }
            p[idx] = if bright {
                LED_BRIGHT
            } else if dim_when_off {
                LED_DIM
            } else {
                LED_OFF
            };
        }
    };

    set_if(payload, A49Button::Play, flags.play, true);
    set_if(payload, A49Button::Record, flags.record, true);
    set_if(payload, A49Button::Stop, !flags.play, true);
    set_if(payload, A49Button::Loop, flags.loop_on, true);
    set_if(payload, A49Button::Metronome, flags.metronome, true);
    set_if(payload, A49Button::Browser, flags.browser, true);
    set_if(payload, A49Button::PlugIn, flags.plugin_active, true);
    set_if(payload, A49Button::Track, flags.track_active, true);
    set_if(payload, A49Button::Undo, false, flags.can_undo);
    for key in [
        A49Button::Left,
        A49Button::Right,
        A49Button::PresetUp,
        A49Button::PresetDown,
    ] {
        let (action, shifted) = (key, false);
        let (bright, dim) = match action {
            A49Button::Left | A49Button::Right if shifted => (false, true),
            A49Button::Left => (flags.can_page_left, false),
            A49Button::Right => (flags.can_page_right, false),
            _ => (false, flags.has_presets),
        };
        set_if(payload, key, bright, dim);
    }

    // Physically held buttons always illuminate bright (respecting shift layer).
    for b in A49Button::ALL {
        if flags.physical_mask & b.bit() != 0 {
            if let Some(idx) = b.led_index() {
                if !shift_held || SHIFT_LAYER_LEDS.contains(&idx) {
                    payload[idx] = LED_BRIGHT;
                }
            }
        }
    }

    report
}

// ---------------------------------------------------------------- 128x32 OLED rendering

/// Three-line content + optional progress bar shown on the A49's 128×32 OLED.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OledScreen {
    /// Top bar left (e.g. plugin name).
    pub header_left: String,
    /// Top bar right (e.g. `"P1/4"`).
    pub header_right: String,
    /// Middle line (active parameter or preset label).
    pub line2: String,
    /// Value line (formatted parameter value or preset name).
    pub line3: String,
    /// Optional 0..=1 horizontal progress bar along the bottom 4 pixels.
    pub bar: Option<f32>,
}

/// Blank OLED framebuffer (`0xFF` = all pixels dark per A49 protocol).
pub fn blank_framebuffer() -> [u8; DISPLAY_FRAMEBUFFER_LEN] {
    [0xFF; DISPLAY_FRAMEBUFFER_LEN]
}

/// Renders an [`OledScreen`] into a 512-byte A49 framebuffer (bit 0 = lit, bit 1 = dark).
pub fn render_oled(screen: &OledScreen) -> [u8; DISPLAY_FRAMEBUFFER_LEN] {
    let mut fb = blank_framebuffer();

    // Header row (y = 0..7): right-aligned page indicator, left-aligned plugin name clipped to fit.
    let right_w = screen.header_right.chars().count() * 6;
    let right_x = DISPLAY_WIDTH.saturating_sub(right_w);
    if !screen.header_right.is_empty() {
        draw_text(&mut fb, right_x, 0, &screen.header_right, DISPLAY_WIDTH);
    }
    let left_limit = right_x.saturating_sub(4);
    draw_text(&mut fb, 0, 0, &screen.header_left, left_limit);

    // Thin horizontal divider at y = 8.
    for x in 0..DISPLAY_WIDTH {
        set_pixel(&mut fb, x, 8, true);
    }

    // Middle line (y = 10..17): active parameter or preset heading.
    draw_text(&mut fb, 0, 10, &screen.line2, DISPLAY_WIDTH);

    // Value line (y = 19..26).
    draw_text(&mut fb, 0, 19, &screen.line3, DISPLAY_WIDTH);

    // Bottom progress bar (y = 28..31).
    if let Some(norm) = screen.bar {
        let norm = norm.clamp(0.0, 1.0);
        let fill_w = (norm * (DISPLAY_WIDTH - 2) as f32).round() as usize;
        for x in 0..DISPLAY_WIDTH {
            set_pixel(&mut fb, x, 28, true);
            set_pixel(&mut fb, x, 31, true);
        }
        set_pixel(&mut fb, 0, 29, true);
        set_pixel(&mut fb, 0, 30, true);
        set_pixel(&mut fb, DISPLAY_WIDTH - 1, 29, true);
        set_pixel(&mut fb, DISPLAY_WIDTH - 1, 30, true);
        for x in 1..=fill_w.min(DISPLAY_WIDTH - 2) {
            set_pixel(&mut fb, x, 29, true);
            set_pixel(&mut fb, x, 30, true);
        }
    }

    fb
}

/// Builds the two 265-byte `0xE0` display packets (Packet A: pages 0–1, Packet B: pages 2–3).
pub fn build_display_packets(
    fb: &[u8; DISPLAY_FRAMEBUFFER_LEN],
) -> ([u8; DISPLAY_PACKET_LEN], [u8; DISPLAY_PACKET_LEN]) {
    let mut a = [0u8; DISPLAY_PACKET_LEN];
    let mut b = [0u8; DISPLAY_PACKET_LEN];
    fill_display_packet(&mut a, 0x00, &fb[0..256]);
    fill_display_packet(&mut b, 0x02, &fb[256..512]);
    (a, b)
}

fn fill_display_packet(pkt: &mut [u8; DISPLAY_PACKET_LEN], chunk: u8, data: &[u8]) {
    pkt[0] = REPORT_ID_DISPLAY;
    pkt[1] = 0x00;
    pkt[2] = 0x00;
    pkt[3] = chunk;
    pkt[4] = 0x00;
    pkt[5] = 0x80;
    pkt[6] = 0x00;
    pkt[7] = 0x02;
    pkt[8] = 0x00;
    pkt[9..265].copy_from_slice(&data[..256]);
}

#[inline]
fn set_pixel(fb: &mut [u8; DISPLAY_FRAMEBUFFER_LEN], x: usize, y: usize, lit: bool) {
    if x >= DISPLAY_WIDTH || y >= DISPLAY_HEIGHT {
        return;
    }
    let page = y / 8;
    let bit = y % 8;
    let idx = page * DISPLAY_WIDTH + x;
    if lit {
        fb[idx] &= !(1u8 << bit);
    } else {
        fb[idx] |= 1u8 << bit;
    }
}

fn draw_text(
    fb: &mut [u8; DISPLAY_FRAMEBUFFER_LEN],
    mut x: usize,
    y: usize,
    text: &str,
    max_x: usize,
) {
    for ch in text.chars() {
        if x + 5 > max_x {
            break;
        }
        let glyph = glyph_5x7(ch.to_ascii_uppercase());
        for (col, &bits) in glyph.iter().enumerate() {
            for row in 0..7 {
                if (bits >> row) & 1 != 0 {
                    set_pixel(fb, x + col, y + row, true);
                }
            }
        }
        x += 6;
    }
}

/// Compact 5×7 uppercase ASCII bitmap font (5 columns, LSB = top row).
fn glyph_5x7(ch: char) -> [u8; 5] {
    match ch {
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00],
        '!' => [0x00, 0x00, 0x5F, 0x00, 0x00],
        '"' => [0x00, 0x07, 0x00, 0x07, 0x00],
        '#' => [0x14, 0x7F, 0x14, 0x7F, 0x14],
        '$' => [0x24, 0x2A, 0x7F, 0x2A, 0x12],
        '%' => [0x23, 0x13, 0x08, 0x64, 0x62],
        '&' => [0x36, 0x49, 0x55, 0x22, 0x50],
        '\'' => [0x00, 0x05, 0x03, 0x00, 0x00],
        '(' => [0x00, 0x1C, 0x22, 0x41, 0x00],
        ')' => [0x00, 0x41, 0x22, 0x1C, 0x00],
        '*' => [0x14, 0x08, 0x3E, 0x08, 0x14],
        '+' => [0x08, 0x08, 0x3E, 0x08, 0x08],
        ',' => [0x00, 0x50, 0x30, 0x00, 0x00],
        '-' => [0x08, 0x08, 0x08, 0x08, 0x08],
        '.' => [0x00, 0x60, 0x60, 0x00, 0x00],
        '/' => [0x20, 0x10, 0x08, 0x04, 0x02],
        '0' => [0x3E, 0x51, 0x49, 0x45, 0x3E],
        '1' => [0x00, 0x42, 0x7F, 0x40, 0x00],
        '2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        '3' => [0x21, 0x41, 0x45, 0x4B, 0x31],
        '4' => [0x18, 0x14, 0x12, 0x7F, 0x10],
        '5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        '6' => [0x3C, 0x4A, 0x49, 0x49, 0x30],
        '7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        '8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        '9' => [0x06, 0x49, 0x49, 0x29, 0x1E],
        ':' => [0x00, 0x36, 0x36, 0x00, 0x00],
        ';' => [0x00, 0x56, 0x36, 0x00, 0x00],
        '<' => [0x08, 0x14, 0x22, 0x41, 0x00],
        '=' => [0x14, 0x14, 0x14, 0x14, 0x14],
        '>' => [0x00, 0x41, 0x22, 0x14, 0x08],
        '?' => [0x02, 0x01, 0x51, 0x09, 0x06],
        '@' => [0x32, 0x49, 0x79, 0x41, 0x3E],
        'A' => [0x7E, 0x11, 0x11, 0x11, 0x7E],
        'B' => [0x7F, 0x49, 0x49, 0x49, 0x36],
        'C' => [0x3E, 0x41, 0x41, 0x41, 0x22],
        'D' => [0x7F, 0x41, 0x41, 0x22, 0x1C],
        'E' => [0x7F, 0x49, 0x49, 0x49, 0x41],
        'F' => [0x7F, 0x09, 0x09, 0x09, 0x01],
        'G' => [0x3E, 0x41, 0x49, 0x49, 0x7A],
        'H' => [0x7F, 0x08, 0x08, 0x08, 0x7F],
        'I' => [0x00, 0x41, 0x7F, 0x41, 0x00],
        'J' => [0x20, 0x40, 0x41, 0x3F, 0x01],
        'K' => [0x7F, 0x08, 0x14, 0x22, 0x41],
        'L' => [0x7F, 0x40, 0x40, 0x40, 0x40],
        'M' => [0x7F, 0x02, 0x0C, 0x02, 0x7F],
        'N' => [0x7F, 0x04, 0x08, 0x10, 0x7F],
        'O' => [0x3E, 0x41, 0x41, 0x41, 0x3E],
        'P' => [0x7F, 0x09, 0x09, 0x09, 0x06],
        'Q' => [0x3E, 0x41, 0x51, 0x21, 0x5E],
        'R' => [0x7F, 0x09, 0x19, 0x29, 0x46],
        'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        'T' => [0x01, 0x01, 0x7F, 0x01, 0x01],
        'U' => [0x3F, 0x40, 0x40, 0x40, 0x3F],
        'V' => [0x1F, 0x20, 0x40, 0x20, 0x1F],
        'W' => [0x3F, 0x40, 0x38, 0x40, 0x3F],
        'X' => [0x63, 0x14, 0x08, 0x14, 0x63],
        'Y' => [0x07, 0x08, 0x70, 0x08, 0x07],
        'Z' => [0x61, 0x51, 0x49, 0x45, 0x43],
        '[' => [0x00, 0x7F, 0x41, 0x41, 0x00],
        '\\' => [0x02, 0x04, 0x08, 0x10, 0x20],
        ']' => [0x00, 0x41, 0x41, 0x7F, 0x00],
        '^' => [0x04, 0x02, 0x01, 0x02, 0x04],
        '_' => [0x40, 0x40, 0x40, 0x40, 0x40],
        '|' => [0x00, 0x00, 0x7F, 0x00, 0x00],
        '~' => [0x08, 0x04, 0x08, 0x10, 0x08],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

// ---------------------------------------------------------------- macOS IOKit HID backend

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::ffi::{c_char, c_void};
    use std::time::{Duration, Instant};

    type CFAllocatorRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFMutableDictionaryRef = *mut c_void;
    type CFNumberRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFRunLoopRef = *mut c_void;
    type CFTypeRef = *const c_void;
    type IOHIDManagerRef = *mut c_void;
    type IOHIDDeviceRef = *mut c_void;
    type IOReturn = i32;
    type CFIndex = isize;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: CFIndex = 3;
    const K_IO_HID_OPTIONS_NONE: u32 = 0;
    const K_IO_HID_OPTIONS_SEIZE: u32 = 1;
    const K_IO_HID_REPORT_TYPE_OUTPUT: i32 = 1;
    const K_IO_HID_REPORT_TYPE_FEATURE: i32 = 2;

    type IOHIDDeviceCallback = extern "C" fn(*mut c_void, IOReturn, *mut c_void, IOHIDDeviceRef);
    type IOHIDReportCallback =
        extern "C" fn(*mut c_void, IOReturn, *mut c_void, i32, u32, *mut u8, CFIndex);

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFRunLoopDefaultMode: CFStringRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
        fn CFRelease(cf: CFTypeRef);
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopRun();
        fn CFRunLoopStop(rl: CFRunLoopRef);
        fn CFDictionaryCreateMutable(
            allocator: CFAllocatorRef,
            capacity: CFIndex,
            key_cb: *const c_void,
            val_cb: *const c_void,
        ) -> CFMutableDictionaryRef;
        fn CFDictionarySetValue(
            dict: CFMutableDictionaryRef,
            key: *const c_void,
            value: *const c_void,
        );
        fn CFStringCreateWithCString(
            alloc: CFAllocatorRef,
            c_str: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFNumberCreate(
            allocator: CFAllocatorRef,
            the_type: CFIndex,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOHIDManagerCreate(allocator: CFAllocatorRef, options: u32) -> IOHIDManagerRef;
        fn IOHIDManagerSetDeviceMatching(manager: IOHIDManagerRef, matching: CFDictionaryRef);
        fn IOHIDManagerRegisterDeviceMatchingCallback(
            manager: IOHIDManagerRef,
            callback: Option<IOHIDDeviceCallback>,
            context: *mut c_void,
        );
        fn IOHIDManagerRegisterDeviceRemovalCallback(
            manager: IOHIDManagerRef,
            callback: Option<IOHIDDeviceCallback>,
            context: *mut c_void,
        );
        fn IOHIDManagerScheduleWithRunLoop(
            manager: IOHIDManagerRef,
            run_loop: CFRunLoopRef,
            run_loop_mode: CFStringRef,
        );
        fn IOHIDManagerOpen(manager: IOHIDManagerRef, options: u32) -> IOReturn;
        fn IOHIDManagerClose(manager: IOHIDManagerRef, options: u32) -> IOReturn;
        fn IOHIDDeviceOpen(device: IOHIDDeviceRef, options: u32) -> IOReturn;
        fn IOHIDDeviceClose(device: IOHIDDeviceRef, options: u32) -> IOReturn;
        fn IOHIDDeviceRegisterInputReportCallback(
            device: IOHIDDeviceRef,
            report: *mut u8,
            report_length: CFIndex,
            callback: Option<IOHIDReportCallback>,
            context: *mut c_void,
        );
        fn IOHIDDeviceSetReport(
            device: IOHIDDeviceRef,
            report_type: i32,
            report_id: CFIndex,
            report: *const u8,
            report_length: CFIndex,
        ) -> IOReturn;
        fn IOHIDDeviceGetReport(
            device: IOHIDDeviceRef,
            report_type: i32,
            report_id: CFIndex,
            report: *mut u8,
            report_length: *mut CFIndex,
        ) -> IOReturn;
    }

    #[derive(Clone, Copy)]
    struct RawDevice(IOHIDDeviceRef);
    // SAFETY: IOHIDDeviceRef is synchronized through the writer mutex and retained while active.
    unsafe impl Send for RawDevice {}
    unsafe impl Sync for RawDevice {}

    #[derive(Clone, Copy)]
    struct RawRunLoop(CFRunLoopRef);
    // SAFETY: CFRunLoopStop is documented thread-safe by Apple CoreFoundation.
    unsafe impl Send for RawRunLoop {}
    unsafe impl Sync for RawRunLoop {}

    struct WriterState {
        device: Option<RawDevice>,
        display_initialized: bool,
        pending_frame: Option<[u8; DISPLAY_FRAMEBUFFER_LEN]>,
        last_frame: Option<[u8; DISPLAY_FRAMEBUFFER_LEN]>,
        pending_leds: Option<[u8; LED_REPORT_LEN]>,
        last_leds: Option<[u8; LED_REPORT_LEN]>,
        shutdown: bool,
    }

    struct Shared {
        events: Mutex<VecDeque<A49Event>>,
        decoder: Mutex<A49Decoder>,
        writer: Mutex<WriterState>,
        wake: Condvar,
        connected: AtomicBool,
        run_loop: Mutex<Option<RawRunLoop>>,
        ctx: Option<egui::Context>,
    }

    struct CallbackContext {
        shared: Arc<Shared>,
        report_buf: Box<[u8; 64]>,
    }

    pub struct A49Hid {
        shared: Arc<Shared>,
        reader_thread: Option<std::thread::JoinHandle<()>>,
        writer_thread: Option<std::thread::JoinHandle<()>>,
    }

    impl A49Hid {
        pub fn start(ctx: Option<egui::Context>) -> Self {
            let shared = Arc::new(Shared {
                events: Mutex::new(VecDeque::with_capacity(256)),
                decoder: Mutex::new(A49Decoder::default()),
                writer: Mutex::new(WriterState {
                    device: None,
                    display_initialized: false,
                    pending_frame: None,
                    last_frame: None,
                    pending_leds: None,
                    last_leds: None,
                    shutdown: false,
                }),
                wake: Condvar::new(),
                connected: AtomicBool::new(false),
                run_loop: Mutex::new(None),
                ctx,
            });

            let s_writer = shared.clone();
            let writer_thread = std::thread::Builder::new()
                .name("a49-hid-writer".into())
                .spawn(move || writer_loop(s_writer))
                .ok();

            let s_reader = shared.clone();
            let reader_thread = std::thread::Builder::new()
                .name("a49-hid-reader".into())
                .spawn(move || reader_loop(s_reader))
                .ok();

            Self {
                shared,
                reader_thread,
                writer_thread,
            }
        }

        /// Non-USB offline handle for unit tests (never opens IOKit or spawns threads).
        #[cfg(test)]
        pub fn offline() -> Self {
            Self {
                shared: Arc::new(Shared {
                    events: Mutex::new(VecDeque::new()),
                    decoder: Mutex::new(A49Decoder::default()),
                    writer: Mutex::new(WriterState {
                        device: None,
                        display_initialized: false,
                        pending_frame: None,
                        last_frame: None,
                        pending_leds: None,
                        last_leds: None,
                        shutdown: false,
                    }),
                    wake: Condvar::new(),
                    connected: AtomicBool::new(false),
                    run_loop: Mutex::new(None),
                    ctx: None,
                }),
                reader_thread: None,
                writer_thread: None,
            }
        }

        pub fn poll(&self, out: &mut Vec<A49Event>) {
            if let Ok(mut q) = self.shared.events.lock() {
                while let Some(ev) = q.pop_front() {
                    out.push(ev);
                }
            }
        }

        pub fn set_screen(&self, screen: &OledScreen) {
            if !self.is_connected() {
                return;
            }
            let fb = render_oled(screen);
            if let Ok(mut w) = self.shared.writer.lock() {
                if w.last_frame.as_ref() == Some(&fb) {
                    return;
                }
                w.pending_frame = Some(fb);
                self.shared.wake.notify_all();
            }
        }

        pub fn set_leds(&self, mut flags: A49LedFlags) {
            if !self.is_connected() {
                return;
            }
            if let Ok(dec) = self.shared.decoder.lock() {
                flags.physical_mask = dec.physical_buttons();
                flags.octave_offset = dec.octave_offset();
            }
            let report = build_led_report(flags);
            if let Ok(mut w) = self.shared.writer.lock() {
                if w.last_leds.as_ref() == Some(&report) {
                    return;
                }
                w.pending_leds = Some(report);
                self.shared.wake.notify_all();
            }
        }

        pub fn is_connected(&self) -> bool {
            self.shared.connected.load(Ordering::Relaxed)
        }
    }

    impl Drop for A49Hid {
        fn drop(&mut self) {
            if let Ok(mut w) = self.shared.writer.lock() {
                w.shutdown = true;
                self.shared.wake.notify_all();
            }
            if let Some(h) = self.writer_thread.take() {
                let _ = h.join();
            }
            if let Ok(rl) = self.shared.run_loop.lock() {
                if let Some(RawRunLoop(ptr)) = *rl {
                    // SAFETY: CFRunLoopStop is thread-safe and ptr is live until reader_thread exits.
                    unsafe { CFRunLoopStop(ptr) };
                }
            }
            if let Some(h) = self.reader_thread.take() {
                let _ = h.join();
            }
        }
    }

    fn push_event(shared: &Shared, ev: A49Event) {
        if let Ok(mut q) = shared.events.lock() {
            if q.len() < 1024 {
                q.push_back(ev);
            }
        }
        if let Some(ctx) = &shared.ctx {
            ctx.request_repaint();
        }
    }

    unsafe fn make_matching_dict() -> CFMutableDictionaryRef {
        let dict = CFDictionaryCreateMutable(
            std::ptr::null(),
            3,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        if dict.is_null() {
            return dict;
        }
        let entries: [(&[u8], i32); 3] = [
            (b"VendorID\0", i32::from(VENDOR_ID)),
            (b"ProductID\0", i32::from(PRODUCT_ID)),
            (b"PrimaryUsagePage\0", i32::from(USAGE_PAGE)),
        ];
        for (key_bytes, val) in entries {
            let k = CFStringCreateWithCString(
                std::ptr::null(),
                key_bytes.as_ptr().cast(),
                K_CF_STRING_ENCODING_UTF8,
            );
            let n = CFNumberCreate(
                std::ptr::null(),
                K_CF_NUMBER_SINT32_TYPE,
                (&val as *const i32).cast(),
            );
            if !k.is_null() && !n.is_null() {
                CFDictionarySetValue(dict, k, n);
            }
            if !k.is_null() {
                CFRelease(k);
            }
            if !n.is_null() {
                CFRelease(n);
            }
        }
        dict
    }

    extern "C" fn on_device_matched(
        context: *mut c_void,
        _result: IOReturn,
        _sender: *mut c_void,
        device: IOHIDDeviceRef,
    ) {
        if context.is_null() || device.is_null() {
            return;
        }
        // SAFETY: context points to Box<CallbackContext> alive for the duration of the RunLoop.
        let cb = unsafe { &mut *context.cast::<CallbackContext>() };
        // Try seizing the vendor HID interface first so NIHardwareAgent does not overwrite OLED.
        let open_res = unsafe {
            let r = IOHIDDeviceOpen(device, K_IO_HID_OPTIONS_SEIZE);
            if r == 0 {
                r
            } else {
                IOHIDDeviceOpen(device, K_IO_HID_OPTIONS_NONE)
            }
        };
        if open_res != 0 {
            tracing::warn!("A49 HID open failed: {open_res}");
            return;
        }
        unsafe {
            CFRetain(device.cast());
            IOHIDDeviceRegisterInputReportCallback(
                device,
                cb.report_buf.as_mut_ptr(),
                cb.report_buf.len() as CFIndex,
                Some(on_input_report),
                context,
            );
        }
        if let Ok(mut w) = cb.shared.writer.lock() {
            if let Some(RawDevice(old)) = w.device.replace(RawDevice(device)) {
                unsafe { CFRelease(old.cast()) };
            }
            w.display_initialized = false;
            w.last_frame = None;
            w.last_leds = None;
            w.pending_leds = Some(build_led_report(A49LedFlags::default()));
            cb.shared.wake.notify_all();
        }
        if let Ok(mut d) = cb.shared.decoder.lock() {
            *d = A49Decoder::default();
        }
        cb.shared.connected.store(true, Ordering::Relaxed);
        tracing::info!("Komplete Kontrol A49 HID connected");
        push_event(&cb.shared, A49Event::Connected(true));
    }

    extern "C" fn on_device_removed(
        context: *mut c_void,
        _result: IOReturn,
        _sender: *mut c_void,
        device: IOHIDDeviceRef,
    ) {
        if context.is_null() {
            return;
        }
        // SAFETY: context points to CallbackContext alive for the duration of the RunLoop.
        let cb = unsafe { &*context.cast::<CallbackContext>() };
        if let Ok(mut w) = cb.shared.writer.lock() {
            if w.device.is_some_and(|RawDevice(d)| d == device) {
                if let Some(RawDevice(old)) = w.device.take() {
                    unsafe { CFRelease(old.cast()) };
                }
                w.display_initialized = false;
                w.pending_frame = None;
                w.pending_leds = None;
                w.last_frame = None;
                w.last_leds = None;
            }
        }
        cb.shared.connected.store(false, Ordering::Relaxed);
        tracing::info!("Komplete Kontrol A49 HID disconnected");
        push_event(&cb.shared, A49Event::Connected(false));
    }

    extern "C" fn on_input_report(
        context: *mut c_void,
        _result: IOReturn,
        _sender: *mut c_void,
        _report_type: i32,
        report_id: u32,
        report: *mut u8,
        report_length: CFIndex,
    ) {
        if context.is_null() || report.is_null() || report_length <= 0 {
            return;
        }
        if report_id != u32::from(REPORT_ID_INPUT) {
            return;
        }
        let cb = unsafe { &*context.cast::<CallbackContext>() };
        let raw = unsafe { std::slice::from_raw_parts(report, report_length as usize) };
        let mut buf = [0u8; 64];
        let slice = if raw[0] == REPORT_ID_INPUT {
            raw
        } else {
            let n = raw.len().min(63);
            buf[0] = REPORT_ID_INPUT;
            buf[1..1 + n].copy_from_slice(&raw[..n]);
            &buf[..1 + n]
        };

        let decoded = match cb.shared.decoder.lock() {
            Ok(mut dec) => dec.decode(slice),
            Err(_) => return,
        };
        for ev in decoded {
            push_event(&cb.shared, ev);
        }
    }

    fn reader_loop(shared: Arc<Shared>) {
        let mut cb_ctx = Box::new(CallbackContext {
            shared: shared.clone(),
            report_buf: Box::new([0u8; 64]),
        });
        let ctx_ptr: *mut c_void = (&mut *cb_ctx as *mut CallbackContext).cast();

        unsafe {
            let mgr = IOHIDManagerCreate(std::ptr::null(), K_IO_HID_OPTIONS_NONE);
            if mgr.is_null() {
                return;
            }
            let matching = make_matching_dict();
            if !matching.is_null() {
                IOHIDManagerSetDeviceMatching(mgr, matching.cast());
                CFRelease(matching.cast());
            }
            IOHIDManagerRegisterDeviceMatchingCallback(mgr, Some(on_device_matched), ctx_ptr);
            IOHIDManagerRegisterDeviceRemovalCallback(mgr, Some(on_device_removed), ctx_ptr);

            let rl = CFRunLoopGetCurrent();
            if let Ok(mut slot) = shared.run_loop.lock() {
                *slot = Some(RawRunLoop(rl));
            }
            IOHIDManagerScheduleWithRunLoop(mgr, rl, kCFRunLoopDefaultMode);
            let _ = IOHIDManagerOpen(mgr, K_IO_HID_OPTIONS_NONE);
            CFRunLoopRun();

            if let Ok(mut slot) = shared.run_loop.lock() {
                *slot = None;
            }
            let _ = IOHIDManagerClose(mgr, K_IO_HID_OPTIONS_NONE);
            CFRelease(mgr.cast());
        }
    }

    fn writer_loop(shared: Arc<Shared>) {
        let mut last_oled_write = Instant::now() - Duration::from_secs(1);
        loop {
            let (dev, need_init, frame, leds, shutdown) = {
                let mut w = match shared.writer.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                while !w.shutdown
                    && (w.device.is_none()
                        || (w.pending_frame.is_none() && w.pending_leds.is_none()))
                {
                    w = match shared.wake.wait_timeout(w, Duration::from_millis(100)) {
                        Ok((g, _)) => g,
                        Err(_) => return,
                    };
                }
                let shutdown = w.shutdown;
                let dev = w.device;
                let need_init =
                    dev.is_some() && !w.display_initialized && w.pending_frame.is_some();
                let frame = w.pending_frame.take();
                let leds = w.pending_leds.take();
                (dev, need_init, frame, leds, shutdown)
            };

            if shutdown {
                if let Some(RawDevice(d)) = dev {
                    let was_init = shared
                        .writer
                        .lock()
                        .map(|w| w.display_initialized)
                        .unwrap_or(false);
                    if was_init {
                        let blank = blank_framebuffer();
                        let _ = send_framebuffer(d, &blank);
                    }
                    unsafe {
                        let _ = IOHIDDeviceSetReport(
                            d,
                            K_IO_HID_REPORT_TYPE_FEATURE,
                            isize::from(REPORT_ID_FEATURE_F8),
                            DISPLAY_SHUTDOWN_F8.as_ptr(),
                            DISPLAY_SHUTDOWN_F8.len() as CFIndex,
                        );
                        let _ = IOHIDDeviceClose(d, K_IO_HID_OPTIONS_NONE);
                    }
                    if let Ok(mut w) = shared.writer.lock() {
                        if let Some(RawDevice(old)) = w.device.take() {
                            unsafe { CFRelease(old.cast()) };
                        }
                    }
                }
                return;
            }

            let Some(RawDevice(d)) = dev else {
                continue;
            };

            if need_init && init_display(d) {
                if let Ok(mut w) = shared.writer.lock() {
                    w.display_initialized = true;
                }
            }

            if let Some(fb) = frame {
                // Rate-limit OLED redraws slightly (~15 Hz max) so USB bus stays responsive.
                let elapsed = last_oled_write.elapsed();
                if elapsed < Duration::from_millis(60) {
                    std::thread::sleep(Duration::from_millis(60) - elapsed);
                }
                if send_framebuffer(d, &fb) {
                    last_oled_write = Instant::now();
                    if let Ok(mut w) = shared.writer.lock() {
                        w.last_frame = Some(fb);
                    }
                }
            }

            if let Some(led_report) = leds {
                let res = unsafe {
                    IOHIDDeviceSetReport(
                        d,
                        K_IO_HID_REPORT_TYPE_OUTPUT,
                        isize::from(REPORT_ID_LED),
                        led_report.as_ptr(),
                        led_report.len() as CFIndex,
                    )
                };
                if res == 0 {
                    if let Ok(mut w) = shared.writer.lock() {
                        w.last_leds = Some(led_report);
                    }
                }
            }
        }
    }

    fn init_display(d: IOHIDDeviceRef) -> bool {
        unsafe {
            let mut f8 = [0u8; 11];
            f8[0] = REPORT_ID_FEATURE_F8;
            let mut f8_len = f8.len() as CFIndex;
            let _ = IOHIDDeviceGetReport(
                d,
                K_IO_HID_REPORT_TYPE_FEATURE,
                isize::from(REPORT_ID_FEATURE_F8),
                f8.as_mut_ptr(),
                &mut f8_len,
            );

            for _ in 0..2 {
                let mut d0 = [0u8; 33];
                d0[0] = REPORT_ID_FEATURE_D0;
                let mut d0_len = d0.len() as CFIndex;
                let _ = IOHIDDeviceGetReport(
                    d,
                    K_IO_HID_REPORT_TYPE_FEATURE,
                    isize::from(REPORT_ID_FEATURE_D0),
                    d0.as_mut_ptr(),
                    &mut d0_len,
                );
            }

            let _ = IOHIDDeviceSetReport(
                d,
                K_IO_HID_REPORT_TYPE_OUTPUT,
                isize::from(DISPLAY_PREPARE_CMD[0]),
                DISPLAY_PREPARE_CMD.as_ptr(),
                DISPLAY_PREPARE_CMD.len() as CFIndex,
            );
            std::thread::sleep(Duration::from_millis(8));

            for pkt in &DISPLAY_STARTUP_LED_SEQUENCE {
                let _ = IOHIDDeviceSetReport(
                    d,
                    K_IO_HID_REPORT_TYPE_OUTPUT,
                    isize::from(pkt[0]),
                    pkt.as_ptr(),
                    pkt.len() as CFIndex,
                );
                std::thread::sleep(Duration::from_millis(8));
            }

            let _ = IOHIDDeviceSetReport(
                d,
                K_IO_HID_REPORT_TYPE_OUTPUT,
                isize::from(DISPLAY_ENABLE_CMD[0]),
                DISPLAY_ENABLE_CMD.as_ptr(),
                DISPLAY_ENABLE_CMD.len() as CFIndex,
            );
            std::thread::sleep(Duration::from_millis(120));
        }

        let blank = blank_framebuffer();
        send_framebuffer(d, &blank)
    }

    fn send_framebuffer(d: IOHIDDeviceRef, fb: &[u8; DISPLAY_FRAMEBUFFER_LEN]) -> bool {
        let (pkt_a, pkt_b) = build_display_packets(fb);
        let r1 = unsafe {
            IOHIDDeviceSetReport(
                d,
                K_IO_HID_REPORT_TYPE_OUTPUT,
                isize::from(REPORT_ID_DISPLAY),
                pkt_a.as_ptr(),
                pkt_a.len() as CFIndex,
            )
        };
        if r1 != 0 {
            return false;
        }
        std::thread::sleep(Duration::from_millis(40));
        let r2 = unsafe {
            IOHIDDeviceSetReport(
                d,
                K_IO_HID_REPORT_TYPE_OUTPUT,
                isize::from(REPORT_ID_DISPLAY),
                pkt_b.as_ptr(),
                pkt_b.len() as CFIndex,
            )
        };
        r2 == 0
    }
}

#[cfg(target_os = "macos")]
pub use mac::A49Hid;

#[cfg(not(target_os = "macos"))]
pub struct A49Hid;

#[cfg(not(target_os = "macos"))]
impl A49Hid {
    pub fn start(_ctx: Option<egui::Context>) -> Self {
        Self
    }
    #[cfg(test)]
    pub fn offline() -> Self {
        Self
    }
    pub fn poll(&self, _out: &mut Vec<A49Event>) {}
    pub fn set_screen(&self, _screen: &OledScreen) {}
    pub fn set_leds(&self, _flags: A49LedFlags) {}
    pub fn is_connected(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_report() -> [u8; 30] {
        let mut r = [0u8; 30];
        r[0] = REPORT_ID_INPUT;
        r[29] = INPUT_OCTAVE_BASE as u8;
        r
    }

    #[test]
    fn decodes_buttons_4d_encoder_knobs_and_octave() {
        let mut dec = A49Decoder::default();
        // First report seeds baseline without spurious press events.
        let mut r = base_report();
        r[6] = 10; // knob 0 = 10
        r[28] = 5; // 4D encoder = 5
        assert!(dec.decode(&r).is_empty());

        // Press Play + Shift, turn knob 0 clockwise by +4, turn 4D clockwise (-1 mod 16 -> 4).
        r[1] = 0x01; // Shift
        r[2] = 0x02; // Play
        r[6] = 14; // knob 0 = 14 (+4)
        r[28] = 4; // clockwise => delta +1
        r[29] = 0x30; // +1 octave
        let evs = dec.decode(&r);
        assert!(evs.contains(&A49Event::Button {
            button: A49Button::Play,
            pressed: true,
            shift: true,
        }));
        assert!(evs.contains(&A49Event::KnobDelta {
            knob: 0,
            delta: 4,
            shift: true,
        }));
        assert!(evs.contains(&A49Event::Encoder4D {
            delta: 1,
            shift: true,
        }));
        assert!(evs.contains(&A49Event::OctaveChanged { offset: 1 }));

        // Wrap knob 0 across 999 -> 2 (delta = +3 if from 999) and test 4D counter-clockwise wrap 0 -> 15.
        r[1] = 0;
        r[2] = 0;
        r[6] = 0xE7; // 999 = 0x03E7
        r[7] = 0x03;
        r[28] = 0;
        let _ = dec.decode(&r);

        r[6] = 2;
        r[7] = 0;
        r[28] = 1; // counter-clockwise => delta -1
        let evs = dec.decode(&r);
        assert!(evs.contains(&A49Event::KnobDelta {
            knob: 0,
            delta: 3,
            shift: false,
        }));
        assert!(evs.contains(&A49Event::Encoder4D {
            delta: -1,
            shift: false,
        }));
    }

    #[test]
    fn oled_render_and_packet_format_match_protocol() {
        let screen = OledScreen {
            header_left: "DIVA".into(),
            header_right: "P1/4".into(),
            line2: "CUTOFF".into(),
            line3: "1.2 KHZ".into(),
            bar: Some(0.5),
        };
        let fb = render_oled(&screen);
        assert_eq!(fb.len(), DISPLAY_FRAMEBUFFER_LEN);
        // Zero bits indicate lit pixels; non-blank screen must clear some bits from 0xFF.
        assert!(fb.iter().any(|&b| b != 0xFF));

        let (a, b) = build_display_packets(&fb);
        assert_eq!(a[0], REPORT_ID_DISPLAY);
        assert_eq!(a[3], 0x00);
        assert_eq!(a[5], 0x80);
        assert_eq!(a[7], 0x02);
        assert_eq!(&a[9..], &fb[0..256]);

        assert_eq!(b[0], REPORT_ID_DISPLAY);
        assert_eq!(b[3], 0x02);
        assert_eq!(&b[9..], &fb[256..512]);
    }

    #[test]
    fn led_report_sets_shift_layer_and_octave_indicators() {
        let mut flags = A49LedFlags {
            play: true,
            loop_on: true,
            octave_offset: -1,
            ..A49LedFlags::default()
        };
        let r = build_led_report(flags);
        assert_eq!(r[0], REPORT_ID_LED);
        assert_eq!(r[1 + 9], LED_BRIGHT); // Play
        assert_eq!(r[1 + 6], LED_BRIGHT); // Loop
        assert_eq!(r[1 + 19], LED_BRIGHT); // Octave down
        assert_eq!(r[1 + 20], LED_DIM); // Octave up

        // Holding Shift dims/blanks non-shift buttons like Loop (index 6).
        flags.physical_mask = A49Button::Shift.bit();
        let shifted = build_led_report(flags);
        assert_eq!(shifted[1], LED_BRIGHT); // Shift itself
        assert_eq!(shifted[1 + 6], LED_OFF); // Loop hidden during Shift
        assert_eq!(shifted[1 + 9], LED_BRIGHT); // Play/Restart stays lit
    }
}
