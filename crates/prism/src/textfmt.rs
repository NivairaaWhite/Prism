//! The reader every Prism text format shares: scenes, prefabs, animation clips, input maps and physics materials.
//!
//! A file is plain text, one thing per line:
//!
//! ```text
//! prism prefab 1            # the first line: "prism", what the file holds, its format version
//! prefab coin               # a block starts at the left margin ...
//!   Sprite size=12,12 color=#FFD166 z=3     # ... and its lines are indented
//!   Collider shape=circle radius=6
//! ```
//!
//! * Blank lines are ignored. A `#` followed by a space (or ending the line) starts a comment; `#FFD166` is a colour.
//! * Words are separated by spaces. Settings are `key=value`; there are no quotes, so names are single words.
//! * Every mistake is a [`ParseError`]: `file:line:column: what is wrong`, then `fix: what to do`.
//!
//! This module only reads text. It never touches the disk, so the same code reads a loose file, an embedded
//! `include_str!` and a file inside a `.pak`.

use std::sync::Arc;

use crate::diag::{ParseError, column_of, did_you_mean};
use crate::types::{Color, IRect, Vec2, vec2};

/// One space-separated word of a line, with where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tok {
    pub text: String,
    pub file: Arc<str>,
    pub line: usize,
    /// 1-based, in characters.
    pub col: usize,
}

impl Tok {
    /// A word that did not come from a file (a value a game passes in code).
    pub fn synthetic(text: &str) -> Tok {
        Tok { text: text.to_owned(), file: Arc::from("<code>"), line: 0, col: 0 }
    }

    pub fn error(&self, message: impl Into<String>, fix: impl Into<String>) -> ParseError {
        ParseError::new(&self.file, self.line, self.col, message, fix)
    }
}

/// One line of a file that has words on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub no: usize,
    /// Starts with a space or tab: belongs to the block above.
    pub indented: bool,
    pub toks: Vec<Tok>,
}

/// A file whose header has been read; comments and blank lines are gone.
#[derive(Clone, Debug)]
pub struct Doc {
    pub file: Arc<str>,
    /// What the header says the file holds: `scene`, `prefab`, `clips`, `inputmap`, `materials`.
    pub kind: String,
    pub version: u32,
    pub lines: Vec<Line>,
}

/// Splits a line into words, dropping a trailing comment.
fn tokenize(file: &Arc<str>, no: usize, raw: &str) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut start: Option<usize> = None;
    for (i, ch) in raw.char_indices().chain(std::iter::once((raw.len(), ' '))) {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                toks.push(Tok { text: raw[s..i].to_owned(), file: file.clone(), line: no, col: column_of(raw, s) });
            }
        } else if start.is_none() {
            start = Some(i);
            if ch == '#' && raw[i + 1..].chars().next().is_none_or(char::is_whitespace) {
                break; // a comment runs to the end of the line
            }
        }
    }
    toks
}

impl Doc {
    /// Reads the header and splits the rest into lines. `kinds` lists every kind the caller accepts with the newest
    /// version it understands, e.g. `&[("scene", 1), ("prefab", 1)]`.
    pub fn parse(file: &str, text: &str, kinds: &[(&str, u32)]) -> Result<Doc, ParseError> {
        let file: Arc<str> = Arc::from(file);
        let example = kinds.first().map_or("prism scene 1".to_owned(), |(k, v)| format!("prism {k} {v}"));
        let mut lines = text
            .lines()
            .enumerate()
            .filter_map(|(i, raw)| {
                let toks = tokenize(&file, i + 1, raw);
                (!toks.is_empty()).then(|| Line { no: i + 1, indented: raw.starts_with([' ', '\t']), toks })
            })
            .collect::<Vec<_>>()
            .into_iter();
        let Some(head) = lines.next() else {
            return Err(ParseError::whole(&file, "the file is empty", format!("start it with the header `{example}`")));
        };
        let t = &head.toks;
        if t[0].text != "prism" || t.len() != 3 || head.indented {
            let message = format!("expected the header `prism <kind> <version>`, found `{}`", join(t));
            return Err(t[0].error(message, format!("make the first line `{example}`")));
        }
        let Some(&(_, newest)) = kinds.iter().find(|(k, _)| *k == t[1].text) else {
            let names = kinds.iter().map(|(k, _)| *k);
            let hint = did_you_mean(&t[1].text, names.clone()).map_or_else(
                || format!("use one of: {}", names.collect::<Vec<_>>().join(", ")),
                |k| format!("did you mean `{k}`?"),
            );
            return Err(t[1].error(format!("'{}' is not a kind of file Prism reads here", t[1].text), hint));
        };
        let version = match t[2].text.parse::<u32>() {
            Ok(v) if v >= 1 => v,
            _ => {
                return Err(
                    t[2].error(format!("'{}' is not a version", t[2].text), "versions are whole numbers from 1")
                );
            }
        };
        if version > newest {
            let message =
                format!("this {} file is version {version}, but this Prism reads up to version {newest}", t[1].text);
            return Err(t[2].error(message, "update Prism, or save the file in the older format"));
        }
        Ok(Doc { file, kind: t[1].text.clone(), version, lines: lines.collect() })
    }

    /// The blocks of the file: each line at the left margin with the indented lines under it.
    pub fn blocks(&self) -> Result<Vec<(&Line, &[Line])>, ParseError> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.lines.len() {
            let head = &self.lines[i];
            if head.indented {
                let message = "this line is indented but there is no block above it";
                return Err(head.toks[0].error(message, "remove the indentation, or put the line under its block"));
            }
            let end = self.lines[i + 1..].iter().position(|l| !l.indented).map_or(self.lines.len(), |n| i + 1 + n);
            out.push((head, &self.lines[i + 1..end]));
            i = end;
        }
        Ok(out)
    }
}

fn join(toks: &[Tok]) -> String {
    toks.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" ")
}

/// Errors for a line that has the wrong number of words (`prefab coin` takes exactly one name).
pub fn expect_words(line: &Line, count: usize, usage: &str) -> Result<(), ParseError> {
    match line.toks.len().cmp(&count) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => Err(line.toks[line.toks.len() - 1]
            .error(format!("`{}` needs more: {usage}", line.toks[0].text), format!("write `{usage}`"))),
        std::cmp::Ordering::Greater => {
            Err(line.toks[count].error(format!("unexpected '{}' after `{usage}`", line.toks[count].text), "remove it"))
        }
    }
}

// ───────────────────────────── key=value settings ─────────────────────────────

/// A `key=value` setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub key: Tok,
    pub val: Tok,
}

impl Pair {
    /// Splits `key=value`, with positions for both halves.
    pub fn parse(tok: &Tok) -> Result<Pair, ParseError> {
        match tok.text.split_once('=') {
            Some((k, v)) if !k.is_empty() => {
                let val_col = tok.col + k.chars().count() + 1;
                Ok(Pair {
                    key: Tok { text: k.to_owned(), col: tok.col, ..tok.clone() },
                    val: Tok { text: v.to_owned(), col: val_col, ..tok.clone() },
                })
            }
            _ => Err(tok.error(
                format!("'{}' is not a setting", tok.text),
                "settings look like key=value, with no spaces around the =",
            )),
        }
    }

    /// Every word as a setting, rejecting a key given twice.
    pub fn parse_all(toks: &[Tok]) -> Result<Vec<Pair>, ParseError> {
        let mut out: Vec<Pair> = Vec::new();
        for t in toks {
            let p = Pair::parse(t)?;
            if out.iter().any(|q| q.key.text == p.key.text) {
                return Err(p.key.error(format!("'{}' is given twice", p.key.text), "keep one of them"));
            }
            out.push(p);
        }
        Ok(out)
    }
}

/// A type that can be written as a setting's value.
pub trait Value: Sized {
    /// What it looks like in words, for messages ("a number").
    const EXPECTED: &'static str;
    /// A valid example, for the `fix:` line.
    const EXAMPLE: &'static str;
    fn parse(s: &str) -> Option<Self>;
}

fn finite(s: &str) -> Option<f32> {
    s.parse::<f32>().ok().filter(|v| v.is_finite())
}

impl Value for f32 {
    const EXPECTED: &'static str = "a number";
    const EXAMPLE: &'static str = "1.5";
    fn parse(s: &str) -> Option<f32> {
        finite(s)
    }
}

impl Value for i32 {
    const EXPECTED: &'static str = "a whole number";
    const EXAMPLE: &'static str = "3";
    fn parse(s: &str) -> Option<i32> {
        s.parse().ok()
    }
}

impl Value for u32 {
    const EXPECTED: &'static str = "a whole number, zero or more";
    const EXAMPLE: &'static str = "3";
    fn parse(s: &str) -> Option<u32> {
        s.parse().ok()
    }
}

impl Value for usize {
    const EXPECTED: &'static str = "a whole number, zero or more";
    const EXAMPLE: &'static str = "3";
    fn parse(s: &str) -> Option<usize> {
        s.parse().ok()
    }
}

impl Value for bool {
    const EXPECTED: &'static str = "true or false";
    const EXAMPLE: &'static str = "true";
    fn parse(s: &str) -> Option<bool> {
        match s {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
}

impl Value for String {
    const EXPECTED: &'static str = "a word";
    const EXAMPLE: &'static str = "name";
    fn parse(s: &str) -> Option<String> {
        (!s.is_empty()).then(|| s.to_owned())
    }
}

impl Value for Vec2 {
    const EXPECTED: &'static str = "two numbers, x,y";
    const EXAMPLE: &'static str = "32,16";
    fn parse(s: &str) -> Option<Vec2> {
        let (x, y) = s.split_once(',')?;
        Some(vec2(finite(x)?, finite(y)?))
    }
}

impl Value for (i32, i32) {
    const EXPECTED: &'static str = "two whole numbers, w,h";
    const EXAMPLE: &'static str = "16,16";
    fn parse(s: &str) -> Option<(i32, i32)> {
        let (a, b) = s.split_once(',')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    }
}

impl Value for IRect {
    const EXPECTED: &'static str = "four whole numbers, x,y,w,h";
    const EXAMPLE: &'static str = "0,0,16,16";
    fn parse(s: &str) -> Option<IRect> {
        let mut it = s.split(',').map(|n| n.parse::<i32>().ok());
        let r = IRect { x: it.next()??, y: it.next()??, w: it.next()??, h: it.next()?? };
        it.next().is_none().then_some(r)
    }
}

impl Value for Color {
    const EXPECTED: &'static str = "a colour, #RRGGBB or #RRGGBBAA";
    const EXAMPLE: &'static str = "#FFB703";
    fn parse(s: &str) -> Option<Color> {
        let hex = s.strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let n = u32::from_str_radix(hex, 16).ok()?;
        match hex.len() {
            6 => Some(Color::from_hex(n)),
            8 => Some(Color::from_u8((n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, n as u8)),
            _ => None,
        }
    }
}

/// The settings of one line, read by name. A loader asks for every setting it knows (with a default, or required),
/// then [`finish`](Fields::finish) reports whatever is left over as an unknown setting.
pub struct Fields<'a> {
    what: String,
    at: Tok,
    pairs: &'a [Pair],
    used: Vec<bool>,
    asked: Vec<&'static str>,
}

impl<'a> Fields<'a> {
    /// `what` names the thing being read (`Sprite`), `at` is its first word (for errors about what is missing).
    pub fn new(what: &str, at: &Tok, pairs: &'a [Pair]) -> Self {
        Fields { what: what.to_owned(), at: at.clone(), pairs, used: vec![false; pairs.len()], asked: Vec::new() }
    }

    fn find(&mut self, key: &'static str) -> Option<&'a Pair> {
        self.asked.push(key);
        let i = self.pairs.iter().position(|p| p.key.text == key)?;
        self.used[i] = true;
        Some(&self.pairs[i])
    }

    pub fn has(&self, key: &str) -> bool {
        self.pairs.iter().any(|p| p.key.text == key)
    }

    /// The setting when the line gives it.
    pub fn opt<T: Value>(&mut self, key: &'static str) -> Result<Option<T>, ParseError> {
        match self.find(key) {
            None => Ok(None),
            Some(p) => T::parse(&p.val.text).map(Some).ok_or_else(|| Self::bad::<T>(p)),
        }
    }

    /// The setting, or `default` when the line does not give it.
    pub fn get<T: Value>(&mut self, key: &'static str, default: T) -> Result<T, ParseError> {
        Ok(self.opt(key)?.unwrap_or(default))
    }

    /// The setting, which the line must give.
    pub fn require<T: Value>(&mut self, key: &'static str) -> Result<T, ParseError> {
        match self.opt(key)? {
            Some(v) => Ok(v),
            None => Err(self.missing(key, T::EXAMPLE)),
        }
    }

    /// A number that must lie in `lo..=hi`, when the line gives it.
    pub fn opt_num(&mut self, key: &'static str, lo: f32, hi: f32) -> Result<Option<f32>, ParseError> {
        let Some(v) = self.opt::<f32>(key)? else { return Ok(None) };
        if (lo..=hi).contains(&v) {
            return Ok(Some(v));
        }
        let message = format!("{key} must be between {lo} and {hi}, found '{v}'");
        Err(self.error_at(key, message, format!("use a value from {lo} to {hi}")))
    }

    /// A number that must lie in `lo..=hi`, or `default`.
    pub fn num(&mut self, key: &'static str, default: f32, lo: f32, hi: f32) -> Result<f32, ParseError> {
        Ok(self.opt_num(key, lo, hi)?.unwrap_or(default))
    }

    /// A setting that names one of a fixed set of words.
    pub fn choice<T: Copy>(&mut self, key: &'static str, options: &[(&str, T)], default: T) -> Result<T, ParseError> {
        let Some(p) = self.find(key) else { return Ok(default) };
        match options.iter().find(|(name, _)| *name == p.val.text) {
            Some(&(_, v)) => Ok(v),
            None => Err(p.val.error(
                format!("'{}' is not a valid {key}", p.val.text),
                one_of(&p.val.text, options.iter().map(|(n, _)| *n)),
            )),
        }
    }

    /// Bit flags written as names or numbers joined by `|` (`wall|enemy`), with `all` and `none`. `names` are the
    /// game's named layers.
    pub fn bits(&mut self, key: &'static str, names: &[(String, u32)], default: u32) -> Result<u32, ParseError> {
        let Some(p) = self.find(key) else { return Ok(default) };
        let mut out = 0;
        for part in p.val.text.split('|') {
            out |= match part {
                "all" => u32::MAX,
                "none" => 0,
                _ => match names.iter().find(|(n, _)| n == part) {
                    Some(&(_, bit)) => bit,
                    None => part.parse().map_err(|_| {
                        p.val.error(
                            format!("'{part}' is not a layer"),
                            one_of(part, names.iter().map(|(n, _)| n.as_str())),
                        )
                    })?,
                },
            };
        }
        Ok(out)
    }

    /// The text of a setting, for the caller to look up in its own table. `None` when absent.
    pub fn word(&mut self, key: &'static str) -> Option<&'a Tok> {
        self.find(key).map(|p| &p.val)
    }

    /// An error at the setting `key` (or at the start of the line when the line does not give it).
    pub fn error_at(&self, key: &str, message: impl Into<String>, fix: impl Into<String>) -> ParseError {
        self.pairs.iter().find(|p| p.key.text == key).map_or(&self.at, |p| &p.val).error(message, fix)
    }

    /// Fails on a setting nobody asked for, naming the likely typo or the settings that exist.
    pub fn finish(&self) -> Result<(), ParseError> {
        match self.used.iter().position(|u| !u) {
            None => Ok(()),
            Some(i) => {
                let key = &self.pairs[i].key;
                let fix = match did_you_mean(&key.text, self.asked.iter().copied()) {
                    Some(k) => format!("did you mean `{k}`?"),
                    None => format!("{} settings: {}", self.what, self.asked.join(", ")),
                };
                Err(key.error(format!("unknown setting '{}' for {}", key.text, self.what), fix))
            }
        }
    }

    fn bad<T: Value>(p: &Pair) -> ParseError {
        let message = format!("{} must be {}, found '{}'", p.key.text, T::EXPECTED, p.val.text);
        p.val.error(message, format!("write {}={}", p.key.text, T::EXAMPLE))
    }

    fn missing(&self, key: &str, example: &str) -> ParseError {
        self.at.error(format!("{} needs {key}", self.what), format!("add {key}={example} to the line"))
    }
}

/// `did you mean` or the list of valid words, as a `fix:` text.
pub fn one_of<'a>(word: &str, options: impl IntoIterator<Item = &'a str>) -> String {
    let options: Vec<&str> = options.into_iter().collect();
    match did_you_mean(word, options.iter().copied()) {
        Some(w) => format!("did you mean `{w}`?"),
        None if options.is_empty() => "none are defined yet: load or register them first".to_owned(),
        None => format!("use one of: {}", options.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: &[(&str, u32)] = &[("scene", 1), ("prefab", 2)];

    fn doc(text: &str) -> Doc {
        Doc::parse("t.scene", text, KINDS).unwrap_or_else(|e| panic!("{e}"))
    }

    fn err(text: &str) -> ParseError {
        Doc::parse("t.scene", text, KINDS).expect_err("should fail")
    }

    #[test]
    fn comments_blank_lines_and_colours() {
        let d = doc("# first\n\nprism scene 1  # header\nspawn a at=1,2 # trailing\n  Sprite color=#FFB703 # x\n#\n");
        assert_eq!((d.kind.as_str(), d.version, d.lines.len()), ("scene", 1, 2));
        assert_eq!(d.lines[0].toks.len(), 3, "comment dropped: {:?}", d.lines[0].toks);
        assert_eq!(d.lines[1].toks[1].text, "color=#FFB703", "a # inside a word is not a comment");
        assert!(d.lines[1].indented && !d.lines[0].indented);
        assert_eq!(d.lines[1].toks[1].col, 10, "columns count characters from 1");
    }

    #[test]
    fn header_errors_say_where_and_how_to_fix() {
        let e = err("");
        assert_eq!(e.to_string(), "t.scene: the file is empty\n  fix: start it with the header `prism scene 1`");
        let e = err("hello\n");
        assert_eq!((e.line, e.column), (1, 1));
        assert!(e.message.contains("expected the header"), "{e}");
        let e = err("prism scenes 1\n");
        assert_eq!((e.line, e.column, e.fix.as_str()), (1, 7, "did you mean `scene`?"));
        let e = err("prism scene one\n");
        assert_eq!((e.line, e.column), (1, 13));
        let e = err("prism prefab 3\n");
        assert!(e.message.contains("version 3") && e.message.contains("up to version 2"), "{e}");
        assert!(e.fix.contains("update Prism"), "{e}");
        assert!(err("prism scene 0\n").message.contains("not a version"));
        assert!(err("prism scene 1 extra\n").message.contains("expected the header"));
    }

    #[test]
    fn blocks_group_indented_lines() {
        let d = doc("prism scene 1\na\n  x\n  y\nb\nc\n  z\n");
        let b = d.blocks().unwrap();
        let shape: Vec<_> = b.iter().map(|(h, body)| (h.toks[0].text.as_str(), body.len())).collect();
        assert_eq!(shape, [("a", 2), ("b", 0), ("c", 1)]);
        let e = doc("prism scene 1\n  x\n").blocks().unwrap_err();
        assert_eq!((e.line, e.column), (2, 3));
        assert!(e.message.contains("no block above"), "{e}");
    }

    fn pairs(line: &str) -> Vec<Pair> {
        let d = doc(&format!("prism scene 1\n{line}\n"));
        Pair::parse_all(&d.lines[0].toks[1..]).unwrap_or_else(|e| panic!("{e}"))
    }

    fn fields<'a>(p: &'a [Pair], d: &Tok) -> Fields<'a> {
        Fields::new("Thing", d, p)
    }

    #[test]
    fn typed_settings_with_defaults() {
        let p = pairs("Thing n=2.5 i=-3 b=true v=3,-4 c=#FF000080 r=1,2,3,4 s=abc");
        let at = Tok::synthetic("Thing");
        let mut f = fields(&p, &at);
        assert_eq!(f.get("n", 0.0f32).unwrap(), 2.5);
        assert_eq!(f.get("i", 0i32).unwrap(), -3);
        assert!(f.get("b", false).unwrap());
        assert_eq!(f.get("v", Vec2::ZERO).unwrap(), vec2(3.0, -4.0));
        assert_eq!(f.get("c", Color::WHITE).unwrap(), Color::from_u8(255, 0, 0, 128));
        assert_eq!(f.get("r", IRect::default()).unwrap(), IRect { x: 1, y: 2, w: 3, h: 4 });
        assert_eq!(f.require::<String>("s").unwrap(), "abc");
        assert_eq!(f.get("absent", 9u32).unwrap(), 9, "a missing setting is its default");
        assert_eq!(f.opt::<i32>("i").unwrap(), Some(-3));
        assert_eq!(f.opt::<i32>("absent").unwrap(), None);
        assert_eq!(f.num("n", 0.0, 0.0, 10.0).unwrap(), 2.5);
        assert_eq!(f.opt_num("absent", 0.0, 1.0).unwrap(), None);
        let e = f.num("n", 0.0, 0.0, 1.0).unwrap_err();
        assert!(
            e.message.contains("n must be between 0 and 1, found '2.5'") && e.fix == "use a value from 0 to 1",
            "{e}"
        );
        assert_eq!(<(i32, i32) as Value>::parse("16,24"), Some((16, 24)));
        assert_eq!(<(i32, i32) as Value>::parse("16.5,24"), None);
        assert_eq!(Color::parse("#3A5A40"), Some(Color::from_hex(0x3A5A40)), "same value as the code path");
        f.finish().unwrap();
    }

    #[test]
    fn bad_values_are_errors_with_the_position_of_the_value() {
        let p = pairs("Thing size=10;20 n=nan m=inf q=1e999 c=#FFF");
        let at = Tok::synthetic("Thing");
        let e = fields(&p, &at).get("size", Vec2::ZERO).unwrap_err();
        assert_eq!((e.line, e.column), (2, 12), "{e}");
        assert!(e.message.contains("two numbers, x,y") && e.message.contains("'10;20'"), "{e}");
        assert_eq!(e.fix, "write size=32,16");
        for k in ["n", "m", "q"] {
            assert!(fields(&p, &at).get(k, 0.0f32).is_err(), "{k} is not a finite number");
        }
        assert!(fields(&p, &at).get("c", Color::WHITE).is_err(), "#FFF is too short");
        assert!(<Vec2 as Value>::parse("1,2,3").is_none() && <Vec2 as Value>::parse("1").is_none());
        assert!(<IRect as Value>::parse("1,2,3").is_none() && <IRect as Value>::parse("1,2,3,4,5").is_none());
    }

    #[test]
    fn missing_unknown_and_repeated_settings() {
        let at = Tok::synthetic("Thing");
        let none: Vec<Pair> = Vec::new();
        let e = fields(&none, &at).require::<Vec2>("size").unwrap_err();
        assert!(e.message == "Thing needs size" && e.fix == "add size=32,16 to the line", "{e}");

        let p = pairs("Thing colour=#FF0000 size=1,2");
        let mut f = fields(&p, &at);
        f.get("color", Color::WHITE).unwrap();
        f.get("size", Vec2::ZERO).unwrap();
        let e = f.finish().unwrap_err();
        assert_eq!((e.line, e.column, e.fix.as_str()), (2, 7, "did you mean `color`?"));
        assert!(e.message.contains("unknown setting 'colour' for Thing"), "{e}");

        let p = pairs("Thing zzz=1");
        let mut f = fields(&p, &at);
        f.get("color", Color::WHITE).unwrap();
        f.get("size", Vec2::ZERO).unwrap();
        assert_eq!(f.finish().unwrap_err().fix, "Thing settings: color, size");

        let d = doc("prism scene 1\nThing a=1 a=2\nThing b\n");
        let e = Pair::parse_all(&d.lines[0].toks[1..]).unwrap_err();
        assert_eq!((e.line, e.column), (2, 11));
        let e = Pair::parse_all(&d.lines[1].toks[1..]).unwrap_err();
        assert!(e.message.contains("'b' is not a setting") && e.fix.contains("key=value"), "{e}");
    }

    #[test]
    fn choices_and_layer_bits() {
        let p = pairs("Thing shape=cirlce layer=wall|7 mask=all other=bad");
        let at = Tok::synthetic("Thing");
        let opts = [("box", 0), ("circle", 1)];
        let e = fields(&p, &at).choice("shape", &opts, 0).unwrap_err();
        assert_eq!(e.fix, "did you mean `circle`?");
        let layers = vec![("wall".to_owned(), 1), ("enemy".to_owned(), 2)];
        let mut f = fields(&p, &at);
        assert_eq!(f.bits("layer", &layers, 0).unwrap(), 1 | 7);
        assert_eq!(f.bits("mask", &layers, 0).unwrap(), u32::MAX);
        assert_eq!(f.bits("missing", &layers, 5).unwrap(), 5);
        let p = pairs("Thing mask=wall|wal");
        let e = fields(&p, &at).bits("mask", &layers, 0).unwrap_err();
        assert!(e.message.contains("'wal' is not a layer") && e.fix == "did you mean `wall`?", "{e}");
    }

    #[test]
    fn word_counts_are_checked() {
        let d = doc("prism scene 1\nprefab\nprefab a b\nprefab a\n");
        let e = expect_words(&d.lines[0], 2, "prefab NAME").unwrap_err();
        assert!(e.message.contains("needs more") && e.fix == "write `prefab NAME`", "{e}");
        let e = expect_words(&d.lines[1], 2, "prefab NAME").unwrap_err();
        assert_eq!((e.line, e.column), (3, 10));
        expect_words(&d.lines[2], 2, "prefab NAME").unwrap();
    }
}
