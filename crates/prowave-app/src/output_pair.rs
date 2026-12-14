//! The output channels the Stereo Out plays on, when the user names them: the file
//! `audio-output-pair` in the settings folder holds two channel numbers counted from 1, left
//! then right (`13 14`). Without it the engine takes the output device's own preferred stereo
//! pair (macOS: Audio MIDI Setup > Configure Speakers), and the first two channels of a
//! device that has none. There is no menu for it: the file is written by hand.
//!
//! The pair belongs to the computer, as the `audio-output` device does. It is only used on a
//! device that has both channels (the engine checks that when it opens the device).

const FILE: &str = "audio-output-pair";

/// The pair in the file's text: two different whole numbers from 1 up, separated by spaces,
/// a comma or a dash. Anything else is no pair.
pub fn parse(text: &str) -> Option<(u32, u32)> {
    let mut numbers = text
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '-' | ';'))
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<u32>().ok().filter(|n| *n >= 1));
    let (left, right) = (numbers.next()??, numbers.next()??);
    (numbers.next().is_none() && left != right).then_some((left, right))
}

/// The pair saved in the settings folder, if there is a valid one.
pub fn load() -> Option<(u32, u32)> {
    let file = crate::recent_files::config_dir()?.join(FILE);
    let text = std::fs::read_to_string(file).ok()?;
    let pair = parse(&text);
    if pair.is_none() {
        tracing::warn!("{FILE} does not hold two different output numbers; not used");
    }
    pair
}

/// Reads the file and tells the engine, for the devices it opens from now on.
pub fn apply() {
    prowave_engine::set_stereo_out_override(load());
}

/// The device's name with the outputs the Stereo Out plays on: "Audio Interface (Output 13-14)".
pub fn label(device: &str, output: &str, pair: Option<(usize, usize)>) -> String {
    match pair {
        Some((left, right)) => format!("{device} ({output} {left}-{right})"),
        None => device.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_numbers_are_a_pair() {
        assert_eq!(parse("13 14"), Some((13, 14)));
        assert_eq!(parse("13 14\n"), Some((13, 14)));
        assert_eq!(parse("  1\t2  "), Some((1, 2)));
        assert_eq!(parse("13,14"), Some((13, 14)));
        assert_eq!(parse("13, 14"), Some((13, 14)));
        assert_eq!(parse("13-14"), Some((13, 14)));
        assert_eq!(parse("13\n14\n"), Some((13, 14)));
        // Right before left is allowed: the channels are swapped.
        assert_eq!(parse("14 13"), Some((14, 13)));
    }

    #[test]
    fn anything_else_is_no_pair() {
        for text in [
            "",
            " ",
            "13",
            "13 13",
            "0 1",
            "1 0",
            "13 14 15",
            "1 -2 3",
            "a b",
            "13 x",
            "1.5 2",
            "99999999999 1",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_pair_is_shown_after_the_devices_name() {
        assert_eq!(
            label("Audio Interface", "Output", Some((13, 14))),
            "Audio Interface (Output 13-14)"
        );
        assert_eq!(label("Speakers", "Output", None), "Speakers");
    }
}
