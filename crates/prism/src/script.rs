//! Scripted input files for headless runs (`--input FILE`).
//!
//! One event per line: `FRAME KEY ACTION`. `#` starts a comment, blank lines are ignored.
//!
//! ```text
//! # jump at frame 5, run right for a while
//! 5   space tap          # down at frame 5, up at frame 8
//! 10  right down
//! 90  right up
//! ```
//!
//! `tap` is exactly what `--press FRAME KEY` does (down, then up [`TAP_FRAMES`] frames later), so a script made of
//! taps reproduces the same run, hash for hash. Mistakes are reported with the file, line and column and a
//! suggested fix (see [`ParseError`]).

use crate::diag::{ParseError, column_of, did_you_mean};
use crate::engine::ScriptedKey;
use crate::input::Key;

/// How many frames a tapped key stays down.
pub const TAP_FRAMES: u64 = 3;

/// The highest frame number a script may name.
pub const MAX_FRAME: u64 = 100_000_000;

/// Every key name the parser accepts (aliases included), for suggestions and documentation.
pub const KEY_NAMES: &[&str] = &[
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "left",
    "right",
    "up",
    "down",
    "space",
    "enter",
    "return",
    "escape",
    "esc",
    "tab",
    "backspace",
    "lshift",
    "rshift",
    "shift",
    "lctrl",
    "rctrl",
    "ctrl",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

const ACTIONS: &[&str] = &["down", "up", "tap"];

/// The two events of a tap: down at `frame`, up [`TAP_FRAMES`] frames later.
pub fn tap(frame: u64, key: Key) -> [ScriptedKey; 2] {
    [ScriptedKey { frame, key, down: true }, ScriptedKey { frame: frame + TAP_FRAMES, key, down: false }]
}

/// Parses a script. `file` is only used in error messages. The result is in file order (the engine sorts by frame,
/// keeping the order of same-frame events).
pub fn parse(file: &str, text: &str) -> Result<Vec<ScriptedKey>, ParseError> {
    let mut events = Vec::new();
    // key -> line where it went down, while it is held; checked in frame order afterwards
    let mut timeline: Vec<(u64, usize, Key, bool)> = Vec::new();

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let code = raw.find('#').map_or(raw, |p| &raw[..p]);
        let tokens = tokens(code);
        if tokens.is_empty() {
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
                "write one event per line, for example `5 space tap` or `10 right down`",
            ));
        }
        let (frame_at, frame_text) = tokens[0];
        let frame = match frame_text.parse::<u64>() {
            Ok(f) if f <= MAX_FRAME => f,
            Ok(_) => {
                return Err(ParseError::new(
                    file,
                    line_no,
                    col(frame_at),
                    format!("frame {frame_text} is beyond the limit of {MAX_FRAME}"),
                    "use a frame number between 0 and 100000000",
                ));
            }
            Err(_) => {
                return Err(ParseError::new(
                    file,
                    line_no,
                    col(frame_at),
                    format!("'{frame_text}' is not a frame number"),
                    "the first field is the frame, counting from 0 (for example `120 space tap`)",
                ));
            }
        };
        let (key_at, key_text) = tokens[1];
        let Some(key) = Key::from_name(key_text) else {
            let hint = match did_you_mean(key_text, KEY_NAMES.iter().copied()) {
                Some(s) => format!("did you mean '{s}'? "),
                None => String::new(),
            };
            return Err(ParseError::new(
                file,
                line_no,
                col(key_at),
                format!("'{key_text}' is not a key name"),
                format!(
                    "{hint}use a letter or digit, f1 to f12, left/right/up/down, space, enter, escape, tab, backspace, shift or ctrl"
                ),
            ));
        };
        let (action_at, action_text) = tokens[2];
        match action_text.to_ascii_lowercase().as_str() {
            "tap" => {
                for e in tap(frame, key) {
                    timeline.push((e.frame, line_no, e.key, e.down));
                    events.push(e);
                }
            }
            "down" => {
                timeline.push((frame, line_no, key, true));
                events.push(ScriptedKey { frame, key, down: true });
            }
            "up" => {
                timeline.push((frame, line_no, key, false));
                events.push(ScriptedKey { frame, key, down: false });
            }
            _ => {
                let hint = match did_you_mean(action_text, ACTIONS.iter().copied()) {
                    Some(s) => format!("did you mean '{s}'? "),
                    None => String::new(),
                };
                return Err(ParseError::new(
                    file,
                    line_no,
                    col(action_at),
                    format!("'{action_text}' is not an action"),
                    format!("{hint}the last field is `down`, `up` or `tap`"),
                ));
            }
        }
    }

    // A key cannot go down twice or up while up; report the line that breaks the rule.
    timeline.sort_by_key(|&(frame, ..)| frame); // stable
    let mut held: Vec<(Key, usize)> = Vec::new();
    for &(frame, line_no, key, down) in &timeline {
        let pos = held.iter().position(|&(k, _)| k == key);
        match (down, pos) {
            (true, None) => held.push((key, line_no)),
            (true, Some(p)) => {
                return Err(ParseError::new(
                    file,
                    line_no,
                    0,
                    format!("key goes down at frame {frame} but is still down from line {}", held[p].1),
                    format!(
                        "add `{frame} <key> up` before it, or move it later (a `tap` keeps the key down for {TAP_FRAMES} frames)"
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
                    format!("key goes up at frame {frame} but is not down"),
                    "add a `down` line for it at an earlier frame, or remove this line",
                ));
            }
        }
    }
    Ok(events)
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
pub fn load(path: &str) -> Result<Vec<ScriptedKey>, ParseError> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        ParseError::whole(path, format!("cannot read the input script: {e}"), "check the path given to --input")
    })?;
    parse(path, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(text: &str) -> ParseError {
        parse("run.txt", text).unwrap_err()
    }

    #[test]
    fn parses_taps_downs_ups_comments_and_blank_lines() {
        let text = "# a comment\n\n5 space tap   # inline\n  10\tRIGHT   Down\n90 right up\n";
        let ev = parse("run.txt", text).unwrap();
        assert_eq!(
            ev,
            vec![
                ScriptedKey { frame: 5, key: Key::Space, down: true },
                ScriptedKey { frame: 8, key: Key::Space, down: false },
                ScriptedKey { frame: 10, key: Key::Right, down: true },
                ScriptedKey { frame: 90, key: Key::Right, down: false },
            ]
        );
    }

    #[test]
    fn a_tap_is_what_press_does() {
        assert_eq!(parse("t", "7 p tap").unwrap(), tap(7, Key::P).to_vec());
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
}
