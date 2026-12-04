//! Error messages that say what is wrong, where (file, line, column) and how to fix it.
//!
//! Every text format the engine reads (the `--input` script, map files, and the data formats that follow) reports
//! failures as a [`ParseError`]. `Display` renders the compiler-style first line `file:line:column: message` and a
//! second line starting with `fix:` so a person (or an AI agent) can act on it without reading the parser.

use std::fmt;

/// A located, actionable error in a text file or option.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// File name or option name (`--input`, `map.txt`, ...).
    pub file: String,
    /// 1-based; `0` when the error is about the file or option as a whole.
    pub line: usize,
    /// 1-based, in characters; `0` when unknown or not applicable.
    pub column: usize,
    /// What is wrong.
    pub message: String,
    /// How to fix it.
    pub fix: String,
}

impl ParseError {
    pub fn new(file: &str, line: usize, column: usize, message: impl Into<String>, fix: impl Into<String>) -> Self {
        ParseError { file: file.to_owned(), line, column, message: message.into(), fix: fix.into() }
    }

    /// An error about a whole file or option, with no position.
    pub fn whole(file: &str, message: impl Into<String>, fix: impl Into<String>) -> Self {
        ParseError::new(file, 0, 0, message, fix)
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.line, self.column) {
            (0, _) => write!(f, "{}: {}", self.file, self.message)?,
            (l, 0) => write!(f, "{}:{l}: {}", self.file, self.message)?,
            (l, c) => write!(f, "{}:{l}:{c}: {}", self.file, self.message)?,
        }
        if !self.fix.is_empty() {
            write!(f, "\n  fix: {}", self.fix)?;
        }
        Ok(())
    }
}

impl std::error::Error for ParseError {}

impl From<ParseError> for String {
    fn from(e: ParseError) -> String {
        e.to_string()
    }
}

/// Edit distance between two short words (case-sensitive).
pub fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The candidate closest to `word` when it is close enough to be a typo (distance at most 2, and at most half the
/// word, for words of three or more characters), preferring the earliest on ties.
pub fn did_you_mean<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let word_lc = word.to_ascii_lowercase();
    let len = word.chars().count();
    if len < 3 {
        return None; // one or two letters are "close" to everything
    }
    let limit = (len / 2).clamp(1, 2);
    candidates
        .into_iter()
        .map(|c| (edit_distance(&word_lc, &c.to_ascii_lowercase()), c))
        .filter(|&(d, _)| d <= limit)
        .min_by_key(|&(d, _)| d)
        .map(|(_, c)| c)
}

/// 1-based character column of byte offset `byte` in `line`.
pub fn column_of(line: &str, byte: usize) -> usize {
    line[..byte.min(line.len())].chars().count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_has_a_position_and_a_fix() {
        let e = ParseError::new("run.txt", 3, 7, "'foo' is not a key", "use a letter, space, enter or left");
        assert_eq!(e.to_string(), "run.txt:3:7: 'foo' is not a key\n  fix: use a letter, space, enter or left");
        assert_eq!(ParseError::new("m.txt", 4, 0, "bad", "fix it").to_string(), "m.txt:4: bad\n  fix: fix it");
        assert_eq!(ParseError::whole("--seed", "bad", "").to_string(), "--seed: bad");
    }

    #[test]
    fn typos_are_matched() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        let opts = ["--frames", "--headless", "--report", "--seed"];
        assert_eq!(did_you_mean("--frmes", opts), Some("--frames"));
        assert_eq!(did_you_mean("--HEADLESS", opts), Some("--headless"));
        assert_eq!(did_you_mean("--sed", opts), Some("--seed"));
        assert_eq!(did_you_mean("--completelydifferent", opts), None);
        assert_eq!(did_you_mean("x", ["y"]), None, "too short to guess from");
    }

    #[test]
    fn columns_count_characters() {
        assert_eq!(column_of("abc def", 4), 5);
        assert_eq!(column_of("é def", 3), 3, "two bytes, one character");
    }
}
