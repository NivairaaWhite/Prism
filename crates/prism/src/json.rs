//! A tiny hand-written JSON writer (no serde) and a strict validator for tests and tools.
//!
//! The writer produces readable, stable output: two-space indentation, keys in the order written, floats in Rust's
//! shortest round-trip form (non-finite numbers become `null`, since JSON cannot hold them). The same input always
//! yields the same bytes, so a report or dump can be diffed or hashed.

use std::fmt::Write as _;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ctx {
    Object,
    Array,
}

/// Builds one JSON document. Misuse (a value where a key is due, unbalanced `end_*`) panics: it is a programming
/// error, found by the first test that writes the document.
#[derive(Debug, Default)]
pub struct JsonWriter {
    out: String,
    stack: Vec<(Ctx, usize)>, // container and the number of items written in it
    key_pending: bool,
}

impl JsonWriter {
    pub fn new() -> Self {
        JsonWriter::default()
    }

    /// The finished document (with a trailing newline). Panics if a container is still open.
    pub fn finish(mut self) -> String {
        assert!(self.stack.is_empty(), "JSON container left open");
        self.out.push('\n');
        self.out
    }

    fn indent(&mut self) {
        self.out.push('\n');
        for _ in 0..self.stack.len() {
            self.out.push_str("  ");
        }
    }

    /// Writes the separator and indentation that precede a value (or a key).
    fn before_item(&mut self, is_key: bool) {
        match self.stack.last().copied() {
            None => assert!(self.out.is_empty(), "only one top-level JSON value"),
            Some((Ctx::Object, n)) => {
                if is_key {
                    assert!(!self.key_pending, "a key was written twice");
                    if n > 0 {
                        self.out.push(',');
                    }
                    self.indent();
                } else {
                    assert!(self.key_pending, "a value in an object needs a key first");
                    self.key_pending = false;
                }
            }
            Some((Ctx::Array, n)) => {
                assert!(!is_key, "a key inside an array");
                if n > 0 {
                    self.out.push(',');
                }
                self.indent();
            }
        }
        if !is_key && let Some(top) = self.stack.last_mut() {
            top.1 += 1;
        }
    }

    pub fn begin_object(&mut self) -> &mut Self {
        self.before_item(false);
        self.out.push('{');
        self.stack.push((Ctx::Object, 0));
        self
    }

    pub fn end_object(&mut self) -> &mut Self {
        let (ctx, n) = self.stack.pop().expect("end_object without begin_object");
        assert!(ctx == Ctx::Object && !self.key_pending, "mismatched end_object");
        if n > 0 {
            self.indent();
        }
        self.out.push('}');
        self
    }

    pub fn begin_array(&mut self) -> &mut Self {
        self.before_item(false);
        self.out.push('[');
        self.stack.push((Ctx::Array, 0));
        self
    }

    pub fn end_array(&mut self) -> &mut Self {
        let (ctx, n) = self.stack.pop().expect("end_array without begin_array");
        assert!(ctx == Ctx::Array, "mismatched end_array");
        if n > 0 {
            self.indent();
        }
        self.out.push(']');
        self
    }

    /// The next value's key (inside an object).
    pub fn key(&mut self, name: &str) -> &mut Self {
        assert!(matches!(self.stack.last(), Some((Ctx::Object, _))), "a key outside an object");
        self.before_item(true);
        self.push_string(name);
        self.out.push_str(": ");
        self.key_pending = true;
        self
    }

    fn push_string(&mut self, s: &str) {
        self.out.push('"');
        for c in s.chars() {
            match c {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\t' => self.out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(self.out, "\\u{:04x}", c as u32);
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }

    pub fn string(&mut self, s: &str) -> &mut Self {
        self.before_item(false);
        self.push_string(s);
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.before_item(false);
        let _ = write!(self.out, "{v}");
        self
    }

    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.before_item(false);
        let _ = write!(self.out, "{v}");
        self
    }

    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.before_item(false);
        if v.is_finite() {
            let _ = write!(self.out, "{v}");
        } else {
            self.out.push_str("null");
        }
        self
    }

    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.before_item(false);
        if v.is_finite() {
            let _ = write!(self.out, "{v}");
        } else {
            self.out.push_str("null");
        }
        self
    }

    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.before_item(false);
        self.out.push_str(if v { "true" } else { "false" });
        self
    }

    pub fn null(&mut self) -> &mut Self {
        self.before_item(false);
        self.out.push_str("null");
        self
    }

    // ---- `"key": value` shorthands ----

    pub fn field_str(&mut self, key: &str, v: &str) -> &mut Self {
        self.key(key).string(v)
    }
    pub fn field_u64(&mut self, key: &str, v: u64) -> &mut Self {
        self.key(key).u64(v)
    }
    pub fn field_i64(&mut self, key: &str, v: i64) -> &mut Self {
        self.key(key).i64(v)
    }
    pub fn field_f32(&mut self, key: &str, v: f32) -> &mut Self {
        self.key(key).f32(v)
    }
    pub fn field_f64(&mut self, key: &str, v: f64) -> &mut Self {
        self.key(key).f64(v)
    }
    pub fn field_bool(&mut self, key: &str, v: bool) -> &mut Self {
        self.key(key).bool(v)
    }
    /// A 64-bit hash as a 16-digit lower-case hex string (JSON numbers cannot hold 64 bits exactly).
    pub fn field_hex(&mut self, key: &str, v: u64) -> &mut Self {
        self.key(key).string(&format!("{v:016x}"))
    }
    /// `[x, y]`.
    pub fn field_vec2(&mut self, key: &str, x: f32, y: f32) -> &mut Self {
        self.key(key).begin_array().f32(x).f32(y).end_array()
    }
}

/// Checks that `text` is exactly one well-formed JSON document (RFC 8259: objects, arrays, strings with valid
/// escapes, numbers, `true`/`false`/`null`). Returns a located message on failure. Used by tests and tools to prove
/// that a report or dump can be read by any JSON consumer.
pub fn validate(text: &str) -> Result<(), String> {
    let mut p = Parser { s: text.as_bytes(), i: 0 };
    p.ws();
    p.value(0)?;
    p.ws();
    if p.i != p.s.len() {
        return Err(p.err("unexpected text after the document"));
    }
    Ok(())
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn err(&self, msg: &str) -> String {
        let before = &self.s[..self.i.min(self.s.len())];
        let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
        let col = before.iter().rev().take_while(|&&b| b != b'\n').count() + 1;
        format!("{line}:{col}: {msg}")
    }

    fn ws(&mut self) {
        while matches!(self.s.get(self.i), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.i += 1;
        }
    }

    fn eat(&mut self, lit: &str) -> Result<(), String> {
        if self.s[self.i..].starts_with(lit.as_bytes()) {
            self.i += lit.len();
            Ok(())
        } else {
            Err(self.err(&format!("expected '{lit}'")))
        }
    }

    fn value(&mut self, depth: usize) -> Result<(), String> {
        if depth > 64 {
            return Err(self.err("nested too deeply"));
        }
        match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(());
                }
                loop {
                    self.ws();
                    self.string()?;
                    self.ws();
                    self.eat(":")?;
                    self.ws();
                    self.value(depth + 1)?;
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(());
                        }
                        _ => return Err(self.err("expected ',' or '}'")),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(());
                }
                loop {
                    self.ws();
                    self.value(depth + 1)?;
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(());
                        }
                        _ => return Err(self.err("expected ',' or ']'")),
                    }
                }
            }
            Some(b'"') => self.string(),
            Some(b't') => self.eat("true"),
            Some(b'f') => self.eat("false"),
            Some(b'n') => self.eat("null"),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.err("expected a value")),
        }
    }

    fn string(&mut self) -> Result<(), String> {
        if self.s.get(self.i) != Some(&b'"') {
            return Err(self.err("expected a string"));
        }
        self.i += 1;
        loop {
            match self.s.get(self.i) {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    self.i += 1;
                    return Ok(());
                }
                Some(b'\\') => {
                    self.i += 1;
                    match self.s.get(self.i) {
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => self.i += 1,
                        Some(b'u') => {
                            self.i += 1;
                            for _ in 0..4 {
                                if !self.s.get(self.i).is_some_and(u8::is_ascii_hexdigit) {
                                    return Err(self.err("bad \\u escape"));
                                }
                                self.i += 1;
                            }
                        }
                        _ => return Err(self.err("bad escape")),
                    }
                }
                Some(&b) if b < 0x20 => return Err(self.err("control character in string")),
                Some(_) => self.i += 1,
            }
        }
    }

    fn number(&mut self) -> Result<(), String> {
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        match self.s.get(self.i) {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                    self.i += 1;
                }
            }
            _ => return Err(self.err("bad number")),
        }
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            if !self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                return Err(self.err("digits expected after '.'"));
            }
            while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                return Err(self.err("digits expected in the exponent"));
            }
            while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_nested_documents() {
        let mut w = JsonWriter::new();
        w.begin_object();
        w.field_str("name", "prism \"2D\"\n\tline");
        w.field_u64("n", 7).field_i64("neg", -3).field_f32("pi", 3.5).field_bool("ok", true);
        w.field_hex("hash", 0xABCDEF);
        w.field_vec2("pos", 1.0, -2.5);
        w.key("empty").begin_array().end_array();
        w.key("nothing").begin_object().end_object();
        w.key("list").begin_array();
        w.begin_object().field_u64("a", 1).end_object();
        w.string("x").null().f64(f64::NAN).f32(f32::INFINITY);
        w.end_array();
        w.end_object();
        let text = w.finish();
        assert_eq!(validate(&text), Ok(()), "{text}");
        assert!(text.contains(r#""name": "prism \"2D\"\n\tline""#));
        assert!(text.contains(r#""hash": "0000000000abcdef""#));
        assert!(text.contains(
            r#""pos": [
    1,
    -2.5
  ]"#
        ));
        assert!(text.contains("null,\n    null,\n    null"), "NaN and infinity become null: {text}");
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn escapes_control_characters_and_keeps_unicode() {
        let mut w = JsonWriter::new();
        w.string("a\u{1}b é 日本");
        let text = w.finish();
        assert_eq!(text, "\"a\\u0001b é 日本\"\n");
        assert_eq!(validate(&text), Ok(()));
    }

    #[test]
    fn output_is_stable() {
        let build = || {
            let mut w = JsonWriter::new();
            w.begin_object().field_f32("x", 0.1).field_f64("y", 1e-7).field_u64("big", u64::MAX).end_object();
            w.finish()
        };
        assert_eq!(build(), build());
        assert!(build().contains("18446744073709551615"));
    }

    #[test]
    #[should_panic(expected = "needs a key")]
    fn a_value_without_a_key_is_a_bug() {
        let mut w = JsonWriter::new();
        w.begin_object().u64(1);
    }

    #[test]
    #[should_panic(expected = "left open")]
    fn an_open_container_is_a_bug() {
        let mut w = JsonWriter::new();
        w.begin_array();
        let _ = w.finish();
    }

    #[test]
    fn the_validator_accepts_and_rejects_like_rfc_8259() {
        for good in ["{}", "[]", "0", "-1.5e+3", "\"\\u00e9\"", " [1, 2 , {\"a\":[true,false,null]}] ", "1E5"] {
            assert_eq!(validate(good), Ok(()), "{good}");
        }
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\":}",
            "{a:1}",
            "01",
            "1.",
            "-",
            "\"\\x\"",
            "\"a\nb\"",
            "[1] 2",
            "nul",
            "{\"a\" 1}",
            "\"\\u12G4\"",
            "+1",
            ".5",
            "[1 2]",
        ] {
            assert!(validate(bad).is_err(), "{bad:?} must be rejected");
        }
        let e = validate("{\n  \"a\": ?\n}").unwrap_err();
        assert!(e.starts_with("2:8:"), "{e}");
    }
}
