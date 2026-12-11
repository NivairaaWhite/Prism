//! Scripted input files for headless runs (`--input FILE`).
//!
//! One event per line. `#` starts a comment, blank lines are ignored.
//!
//! ```text
//! # keys: FRAME KEY ACTION
//! 5   space tap          # down at frame 5, up at frame 8
//! 10  right down
//! 90  right up
//!
//! # gamepads: FRAME pad[N] BUTTON ACTION | FRAME pad[N] AXIS VALUE | FRAME pad[N] connect|disconnect
//! 20  pad south tap      # pad 0 (also written pad0); pad1 to pad3 are the others
//! 30  pad leftx 0.75     # sticks -1 to 1 (+y is down), triggers 0 to 1; it stays until the next line for that axis
//! 60  pad leftx 0
//! 70  pad1 rt 1
//! 90  pad disconnect     # unplugging releases everything the pad held
//! ```
//!
//! `tap` is exactly what `--press FRAME KEY` does (down, then up [`TAP_FRAMES`] frames later), so a script made of
//! taps reproduces the same run, hash for hash. Mistakes are reported with the file, line and column and a
//! suggested fix (see [`ParseError`]).

use crate::diag::{ParseError, column_of, did_you_mean};
use crate::engine::{ScriptedInput, ScriptedKey};
use crate::gamepad::{MAX_PADS, PAD_AXIS_NAMES, PAD_BUTTON_NAMES, PadAxis, PadButton};
use crate::input::{InputEvent, Key};

/// How many frames a tapped key stays down.
pub const TAP_FRAMES: u64 = 3;

/// The highest frame number a script may name.
pub const MAX_FRAME: u64 = 100_000_000;

pub use crate::input::KEY_NAMES;

const ACTIONS: &[&str] = &["down", "up", "tap"];

/// The two events of a tap: down at `frame`, up [`TAP_FRAMES`] frames later.
pub fn tap(frame: u64, key: Key) -> [ScriptedKey; 2] {
    [ScriptedKey { frame, key, down: true }, ScriptedKey { frame: frame + TAP_FRAMES, key, down: false }]
}

/// What a line does to the set of held inputs, checked in frame order once the whole file is read.
#[derive(Clone, Copy, PartialEq)]
enum Hold {
    Key(Key),
    Button(u8, PadButton),
    /// The pad was unplugged: everything it held is released.
    Unplug(u8),
}

impl Hold {
    fn what(self) -> &'static str {
        match self {
            Hold::Key(_) => "key",
            _ => "pad button",
        }
    }
}

type Timeline = Vec<(u64, usize, Hold, bool)>;

/// Parses a script. `file` is only used in error messages. The result is in file order (the engine sorts by frame,
/// keeping the order of same-frame events).
pub fn parse(file: &str, text: &str) -> Result<Vec<ScriptedInput>, ParseError> {
    let mut events: Vec<ScriptedInput> = Vec::new();
    // what went down or up, and on which line; checked in frame order afterwards
    let mut timeline: Timeline = Vec::new();

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let code = raw.find('#').map_or(raw, |p| &raw[..p]);
        let tokens = tokens(code);
        if tokens.is_empty() {
            continue;
        }
        let at = Line { file, number: line_no, raw };
        if tokens.get(1).is_some_and(|t| is_pad_word(t.1)) {
            pad_line(&at, code, &tokens, &mut events, &mut timeline)?;
            continue;
        }
        let col = |byte: usize| column_of(raw, byte);
        if tokens.len() != 3 {
            let (at, what) = if tokens.len() < 3 {
                (code.trim_end().len(), format!("expected 3 fields (FRAME KEY ACTION), found {}", tokens.len()))
            } else {
                (
                    tokens[3].0,
                    format!("expected 3 fields (FRAME KEY ACTION), found {} (extra '{}')", tokens.len(), tokens[3].1),
                )
            };
            return Err(ParseError::new(
                file,
                line_no,
                col(at),
                what,
                "write one event per line, for example `5 space tap`, `10 right down` or `20 pad south tap`",
            ));
        }
        let frame = frame_of(&at, tokens[0])?;
        let (key_at, key_text) = tokens[1];
        let Some(key) = Key::from_name(key_text) else {
            let message = format!("'{key_text}' is not a key name");
            return Err(ParseError::new(file, line_no, col(key_at), message, Key::name_hint(key_text)));
        };
        let (action_at, action_text) = tokens[2];
        match action_text.to_ascii_lowercase().as_str() {
            "tap" => {
                for e in tap(frame, key) {
                    timeline.push((e.frame, line_no, Hold::Key(e.key), e.down));
                    events.push(e.into());
                }
            }
            "down" => {
                timeline.push((frame, line_no, Hold::Key(key), true));
                events.push(ScriptedKey { frame, key, down: true }.into());
            }
            "up" => {
                timeline.push((frame, line_no, Hold::Key(key), false));
                events.push(ScriptedKey { frame, key, down: false }.into());
            }
            _ => return Err(bad_action(&at, action_at, action_text)),
        }
    }

    check_holds(file, timeline)?;
    Ok(events)
}

/// Where a line is, for error messages.
struct Line<'a> {
    file: &'a str,
    number: usize,
    raw: &'a str,
}

impl Line<'_> {
    fn error(&self, byte: usize, message: impl Into<String>, fix: impl Into<String>) -> ParseError {
        ParseError::new(self.file, self.number, column_of(self.raw, byte), message, fix)
    }
}

fn frame_of(at: &Line, (frame_at, frame_text): (usize, &str)) -> Result<u64, ParseError> {
    match frame_text.parse::<u64>() {
        Ok(f) if f <= MAX_FRAME => Ok(f),
        Ok(_) => Err(at.error(
            frame_at,
            format!("frame {frame_text} is beyond the limit of {MAX_FRAME}"),
            "use a frame number between 0 and 100000000",
        )),
        Err(_) => Err(at.error(
            frame_at,
            format!("'{frame_text}' is not a frame number"),
            "the first field is the frame, counting from 0 (for example `120 space tap`)",
        )),
    }
}

fn bad_action(at: &Line, byte: usize, word: &str) -> ParseError {
    let hint = match did_you_mean(word, ACTIONS.iter().copied()) {
        Some(s) => format!("did you mean '{s}'? "),
        None => String::new(),
    };
    at.error(byte, format!("'{word}' is not an action"), format!("{hint}the last field is `down`, `up` or `tap`"))
}

/// `pad`, `pad0`, `pad1` ... : the word that makes a line a gamepad line.
fn is_pad_word(word: &str) -> bool {
    let w = word.to_ascii_lowercase();
    w.strip_prefix("pad").is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
}

/// A gamepad line: `FRAME pad[N] BUTTON ACTION`, `FRAME pad[N] AXIS VALUE` or `FRAME pad[N] connect|disconnect`.
fn pad_line(
    at: &Line,
    code: &str,
    tokens: &[(usize, &str)],
    events: &mut Vec<ScriptedInput>,
    timeline: &mut Timeline,
) -> Result<(), ParseError> {
    let (pad_at, pad_word) = tokens[1];
    let digits = &pad_word[3..];
    let pad = if digits.is_empty() { Some(0) } else { digits.parse::<usize>().ok() };
    let Some(pad) = pad.filter(|&n| n < MAX_PADS) else {
        return Err(at.error(
            pad_at,
            format!("'{pad_word}' is not a gamepad this build tracks"),
            format!("use pad (the first), pad1, pad2 or pad{}: there are {MAX_PADS} pads", MAX_PADS - 1),
        ));
    };
    let pad = pad as u8;
    let frame = frame_of(at, tokens[0])?;
    let shape = "write `FRAME pad south tap`, `FRAME pad leftx 0.5` or `FRAME pad disconnect`";
    let need = |n: usize, what: &str| -> Result<(), ParseError> {
        if tokens.len() == n {
            return Ok(());
        }
        let (byte, found) = if tokens.len() < n {
            (code.trim_end().len(), format!("found {}", tokens.len()))
        } else {
            (tokens[n].0, format!("found {} (extra '{}')", tokens.len(), tokens[n].1))
        };
        Err(at.error(byte, format!("expected {n} fields ({what}), {found}"), shape))
    };
    let Some(&(name_at, name)) = tokens.get(2) else {
        return need(3, "FRAME pad connect|disconnect, or FRAME pad NAME ACTION");
    };
    let lower = name.to_ascii_lowercase();
    let mut push = |event: InputEvent, hold: Option<(Hold, bool)>, frame: u64| {
        if let Some((h, down)) = hold {
            timeline.push((frame, at.number, h, down));
        }
        events.push(ScriptedInput { frame, event });
    };
    if lower == "connect" || lower == "disconnect" {
        need(3, "FRAME pad connect|disconnect")?;
        let connected = lower == "connect";
        push(InputEvent::PadConnected { pad, connected }, (!connected).then_some((Hold::Unplug(pad), false)), frame);
    } else if let Some(button) = PadButton::from_name(&lower) {
        need(4, "FRAME pad BUTTON ACTION")?;
        let (action_at, action) = tokens[3];
        let ev = |down| InputEvent::PadButton { pad, button, down };
        match action.to_ascii_lowercase().as_str() {
            "tap" => {
                push(ev(true), Some((Hold::Button(pad, button), true)), frame);
                push(ev(false), Some((Hold::Button(pad, button), false)), frame + TAP_FRAMES);
            }
            "down" => push(ev(true), Some((Hold::Button(pad, button), true)), frame),
            "up" => push(ev(false), Some((Hold::Button(pad, button), false)), frame),
            _ => return Err(bad_action(at, action_at, action)),
        }
    } else if let Some(axis) = PadAxis::from_name(&lower) {
        need(4, "FRAME pad AXIS VALUE")?;
        let (value_at, value_text) = tokens[3];
        let (lo, what) = if axis.stick().is_some() { (-1.0, "-1 to 1") } else { (0.0, "0 to 1") };
        let value = match value_text.parse::<f32>() {
            Err(_) => {
                return Err(at.error(
                    value_at,
                    format!("'{value_text}' is not a number"),
                    format!(
                        "the last field is how far the axis is pushed, {what} (for example `{frame} pad leftx 0.5`)"
                    ),
                ));
            }
            Ok(v) if v.is_finite() && (lo..=1.0).contains(&v) => v,
            Ok(_) => {
                return Err(at.error(
                    value_at,
                    format!("{value_text} is outside {what}"),
                    format!("{} runs from {what}; use a value in that range", axis.name()),
                ));
            }
        };
        push(InputEvent::PadAxis { pad, axis, value }, None, frame);
    } else {
        let names = PAD_BUTTON_NAMES.iter().chain(PAD_AXIS_NAMES).copied().chain(["connect", "disconnect"]);
        let guess = did_you_mean(name, names).map_or(String::new(), |k| format!("did you mean '{k}'? "));
        return Err(at.error(
            name_at,
            format!("'{name}' is not a gamepad button, axis, `connect` or `disconnect`"),
            format!(
                "{guess}buttons: {}; axes: {}",
                "south east west north lb rb back start l3 r3 dpadup dpaddown dpadleft dpadright",
                "leftx lefty rightx righty lt rt"
            ),
        ));
    }
    Ok(())
}

/// A key or button cannot go down twice or up while up; reports the line that breaks the rule.
fn check_holds(file: &str, mut timeline: Timeline) -> Result<(), ParseError> {
    timeline.sort_by_key(|&(frame, ..)| frame); // stable
    let mut held: Vec<(Hold, usize)> = Vec::new();
    for &(frame, line_no, hold, down) in &timeline {
        if let Hold::Unplug(pad) = hold {
            held.retain(|&(h, _)| !matches!(h, Hold::Button(p, _) if p == pad));
            continue;
        }
        let pos = held.iter().position(|&(h, _)| h == hold);
        let what = hold.what();
        match (down, pos) {
            (true, None) => held.push((hold, line_no)),
            (true, Some(p)) => {
                return Err(ParseError::new(
                    file,
                    line_no,
                    0,
                    format!("{what} goes down at frame {frame} but is still down from line {}", held[p].1),
                    format!(
                        "add `{frame} <name> up` before it, or move it later (a `tap` holds for {TAP_FRAMES} frames)"
                    ),
                ));
            }
            (false, Some(p)) => {
                held.swap_remove(p);
            }
            (false, None) => {
                return Err(ParseError::new(
                    file,
                    line_no,
                    0,
                    format!("{what} goes up at frame {frame} but is not down"),
                    "add a `down` line for it at an earlier frame, or remove this line",
                ));
            }
        }
    }
    Ok(())
}

/// Whitespace-separated fields with their byte offsets.
fn tokens(s: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in s.char_indices() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(b)) => {
                out.push((b, &s[b..i]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(b) = start {
        out.push((b, &s[b..]));
    }
    out
}

/// Reads and parses a script file.
pub fn load(path: &str) -> Result<Vec<ScriptedInput>, ParseError> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        ParseError::whole(path, format!("cannot read the input script: {e}"), "check the path given to --input")
    })?;
    parse(path, &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamepad::{PadAxis, PadButton};

    fn err(text: &str) -> ParseError {
        parse("run.txt", text).unwrap_err()
    }

    #[test]
    fn parses_taps_downs_ups_comments_and_blank_lines() {
        let text = "# a comment\n\n5 space tap   # inline\n  10\tRIGHT   Down\n90 right up\n";
        let ev = parse("run.txt", text).unwrap();
        let key = |frame, key, down| ScriptedInput::from(ScriptedKey { frame, key, down });
        assert_eq!(
            ev,
            vec![
                key(5, Key::Space, true),
                key(8, Key::Space, false),
                key(10, Key::Right, true),
                key(90, Key::Right, false),
            ]
        );
    }

    #[test]
    fn a_tap_is_what_press_does() {
        let press: Vec<ScriptedInput> = tap(7, Key::P).into_iter().map(ScriptedInput::from).collect();
        assert_eq!(parse("t", "7 p tap").unwrap(), press);
        assert_eq!(tap(7, Key::P)[1].frame, 7 + TAP_FRAMES);
    }

    #[test]
    fn every_listed_key_name_parses() {
        for name in KEY_NAMES {
            assert!(Key::from_name(name).is_some(), "{name}");
        }
    }

    #[test]
    fn errors_have_line_column_and_fix() {
        let e = err("1 space tap\n2 spcae tap\n");
        assert_eq!((e.line, e.column), (2, 3));
        assert!(e.message.contains("'spcae' is not a key name"), "{e}");
        assert!(e.fix.contains("did you mean 'space'?"), "{e}");
        assert!(e.to_string().starts_with("run.txt:2:3: "), "{e}");

        let e = err("x space tap");
        assert_eq!((e.line, e.column), (1, 1));
        assert!(e.message.contains("not a frame number") && e.fix.contains("counting from 0"), "{e}");

        let e = err("-3 space tap");
        assert!(e.message.contains("'-3' is not a frame number"), "{e}");

        let e = err("999999999999 space tap");
        assert!(e.message.contains("beyond the limit"), "{e}");

        let e = err("  4 space taq");
        assert_eq!((e.line, e.column), (1, 11));
        assert!(e.fix.contains("did you mean 'tap'?"), "{e}");

        let e = err("4 space");
        assert_eq!((e.line, e.column), (1, 8));
        assert!(e.message.contains("found 2"), "{e}");

        let e = err("4 space tap now");
        assert_eq!((e.line, e.column), (1, 13));
        assert!(e.message.contains("extra 'now'"), "{e}");

        let e = err("1 é up");
        assert_eq!(e.column, 3, "columns count characters");
    }

    #[test]
    fn inconsistent_holds_are_caught_in_frame_order() {
        let e = err("5 left down\n6 left down\n");
        assert_eq!(e.line, 2);
        assert!(e.message.contains("still down from line 1"), "{e}");

        let e = err("5 left up\n");
        assert!(e.message.contains("is not down"), "{e}");

        // a tap while the same key is held, even though the line comes first in the file
        let e = err("8 left tap\n5 left down\n");
        assert!(e.message.contains("still down"), "{e}");

        // taps three frames apart are fine; two overlapping are not
        assert!(parse("t", "5 a tap\n8 a tap\n").is_ok());
        assert!(parse("t", "5 a tap\n7 a tap\n").is_err());
        // different keys never interfere, a key may stay down to the end
        assert!(parse("t", "5 a down\n5 b down\n").is_ok());
        // down and up on the same frame in file order
        assert!(parse("t", "5 a down\n5 a up\n5 a down\n").is_ok());
    }

    #[test]
    fn loading_a_missing_file_says_so() {
        let e = load("/definitely/not/here.txt").unwrap_err();
        assert!(e.to_string().contains("cannot read the input script"), "{e}");
        assert!(e.fix.contains("--input"));
    }

    fn pad(frame: u64, event: InputEvent) -> ScriptedInput {
        ScriptedInput { frame, event }
    }

    #[test]
    fn gamepad_lines_parse_buttons_axes_and_plugging() {
        let text = "\
# a pad
5 pad south tap
7 PAD1 lb down   # the second pad
9 pad1 LB up
10 pad leftx 0.75
11 pad2 rt 1
12 pad0 lefty -0.5
20 pad connect
30 pad3 disconnect
";
        let b = |pad, button, down| InputEvent::PadButton { pad, button, down };
        let ax = |pad, axis, value| InputEvent::PadAxis { pad, axis, value };
        assert_eq!(
            parse("run.txt", text).unwrap(),
            vec![
                pad(5, b(0, PadButton::South, true)),
                pad(8, b(0, PadButton::South, false)),
                pad(7, b(1, PadButton::LeftShoulder, true)),
                pad(9, b(1, PadButton::LeftShoulder, false)),
                pad(10, ax(0, PadAxis::LeftX, 0.75)),
                pad(11, ax(2, PadAxis::RightTrigger, 1.0)),
                pad(12, ax(0, PadAxis::LeftY, -0.5)),
                pad(20, InputEvent::PadConnected { pad: 0, connected: true }),
                pad(30, InputEvent::PadConnected { pad: 3, connected: false }),
            ]
        );
        // Xbox names and positions mean the same thing
        assert_eq!(parse("t", "1 pad a down").unwrap(), parse("t", "1 pad south down").unwrap());
    }

    #[test]
    fn a_pad_script_drives_a_real_input_state() {
        let mut input = crate::input::Input::default();
        for ev in parse("t", "0 pad south down\n0 pad leftx 1\n1 pad south up\n1 pad disconnect\n").unwrap() {
            if ev.frame == 0 {
                input.apply(ev.event);
            }
        }
        assert!(input.pad_down(0, PadButton::South) && input.pad_axis(0, PadAxis::LeftX) > 0.99);
    }

    #[test]
    fn gamepad_mistakes_point_at_the_word_and_say_how_to_fix_it() {
        let e = err("5 pad4 south tap");
        assert_eq!((e.line, e.column), (1, 3));
        assert!(e.message.contains("'pad4'") && e.fix.contains("pad3"), "{e}");

        let e = err("5 pad sout tap");
        assert_eq!(e.column, 7);
        assert!(e.message.contains("'sout' is not a gamepad button"), "{e}");
        assert!(e.fix.contains("did you mean 'south'?") && e.fix.contains("axes:"), "{e}");

        let e = err("5 pad leftxx 0.5");
        assert!(e.fix.contains("did you mean 'leftx'?"), "{e}");

        let e = err("5 pad south taq");
        assert_eq!(e.column, 13);
        assert!(e.fix.contains("did you mean 'tap'?"), "{e}");

        let e = err("5 pad leftx half");
        assert_eq!(e.column, 13);
        assert!(e.message.contains("'half' is not a number") && e.fix.contains("-1 to 1"), "{e}");

        let e = err("5 pad leftx 1.5");
        assert!(e.message.contains("1.5 is outside -1 to 1"), "{e}");
        let e = err("5 pad lt -0.5");
        assert!(e.message.contains("-0.5 is outside 0 to 1") && e.fix.contains("lt runs from 0 to 1"), "{e}");
        assert!(err("5 pad leftx nan").message.contains("outside"));

        let e = err("5 pad south");
        assert!(e.message.contains("expected 4 fields") && e.message.contains("found 3"), "{e}");
        let e = err("5 pad leftx 0.5 now");
        assert!(e.message.contains("extra 'now'"), "{e}");
        let e = err("5 pad");
        assert!(e.message.contains("expected 3 fields") && e.message.contains("found 2"), "{e}");
        let e = err("5 pad disconnect now");
        assert!(e.message.contains("extra 'now'"), "{e}");

        let e = err("x pad south tap");
        assert!(e.message.contains("not a frame number"), "{e}");
        assert_eq!(err("1 pad south tap\n2 spcae tap\n").line, 2, "key lines still report as before");
    }

    #[test]
    fn pad_buttons_are_held_and_released_like_keys() {
        let e = err("5 pad south down\n6 pad south down\n");
        assert_eq!(e.line, 2);
        assert!(e.message.contains("pad button goes down") && e.message.contains("still down from line 1"), "{e}");
        assert!(err("5 pad south up").message.contains("pad button goes up at frame 5 but is not down"));
        // another pad, another button, and a key of the same letter do not interfere
        assert!(parse("t", "5 pad south down\n5 pad1 south down\n5 pad east down\n5 a down\n").is_ok());
        // a tap's three frames count
        assert!(parse("t", "5 pad south tap\n8 pad south tap\n").is_ok());
        assert!(parse("t", "5 pad south tap\n7 pad south tap\n").is_err());
        // unplugging releases what the pad held, so it may go down again; axes have no hold rules
        assert!(parse("t", "5 pad south down\n6 pad disconnect\n7 pad south down\n").is_ok());
        assert!(parse("t", "5 pad leftx 1\n6 pad leftx 1\n7 pad leftx 0\n").is_ok());
        // but an `up` after the unplug has nothing to release
        assert!(parse("t", "5 pad south down\n6 pad disconnect\n7 pad south up\n").is_err());
        // a key down does not satisfy a pad button's up
        assert!(parse("t", "5 a down\n6 pad south up\n").is_err());
    }
}
