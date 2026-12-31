//! JSON and value helpers that behave like the Python code they replace.
//!
//! * [`to_string`] is `json.dumps(v, ensure_ascii=False)`: `", "` and `": "` separators. The database
//!   columns `reasons_json`, `steps_json`, ... and the prompts are written this way.
//! * [`to_string_pretty`] is `json.dumps(v, indent=2, ensure_ascii=False)`: config and state files,
//!   and the JSON blocks inside prompts (which must stay byte-identical).
//! * Floats are written like Python's `repr(float)` (`1e+16`, `1.5e-05`, `0.0`).
//! * [`truthy`], [`py_str`], [`py_int`] are Python's `bool(x)`, `str(x)` and `int(x)` on JSON
//!   values, including `int()`'s error messages (they reach the page as 400 errors).

use std::io::{self, Write};

use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{Formatter, PrettyFormatter};

use crate::error::{Error, Result};

/// Writes floats the way Python's `repr(float)` does.
fn write_py_float<W: ?Sized + Write>(writer: &mut W, value: f64) -> io::Result<()> {
    writer.write_all(py_float_repr(value).as_bytes())
}

/// Python's `repr(float)`: the shortest round-trip digits, fixed notation for exponents in
/// [-4, 16), else `d.ddde±XX` with at least two exponent digits.
pub fn py_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // `{:e}` gives the shortest round-trip digits: "1.5e-5", "1e16", "-2.25e2".
    let sci = format!("{value:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if negative { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let point = exp + 1; // position of the decimal point within `digits`
        let body = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            let (int, frac) = digits.split_at(point as usize);
            format!("{int}.{frac}")
        };
        format!("{sign}{body}")
    } else {
        let (first, rest) = digits.split_at(1);
        let mant = if rest.is_empty() { first.to_string() } else { format!("{first}.{rest}") };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{mant}e{esign}{:02}", exp.abs())
    }
}

/// `json.dumps(v, ensure_ascii=False)`: one line, `", "` and `": "` separators.
#[derive(Debug, Default, Clone, Copy)]
pub struct PyCompactFormatter;

impl Formatter for PyCompactFormatter {
    fn write_f64<W: ?Sized + Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        write_py_float(writer, value)
    }
    fn write_f32<W: ?Sized + Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        write_py_float(writer, f64::from(value))
    }
    fn begin_array_value<W: ?Sized + Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { writer.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { writer.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

/// `json.dumps(v, indent=2, ensure_ascii=False)`: serde_json's pretty printer with Python floats.
#[derive(Debug)]
pub struct PyPrettyFormatter<'a> {
    inner: PrettyFormatter<'a>,
}

impl Default for PyPrettyFormatter<'_> {
    fn default() -> Self {
        Self { inner: PrettyFormatter::with_indent(b"  ") }
    }
}

impl Formatter for PyPrettyFormatter<'_> {
    fn write_f64<W: ?Sized + Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        write_py_float(writer, value)
    }
    fn write_f32<W: ?Sized + Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        write_py_float(writer, f64::from(value))
    }
    fn begin_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.begin_array(writer)
    }
    fn end_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.end_array(writer)
    }
    fn begin_array_value<W: ?Sized + Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        self.inner.begin_array_value(writer, first)
    }
    fn end_array_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.end_array_value(writer)
    }
    fn begin_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.begin_object(writer)
    }
    fn end_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.end_object(writer)
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        self.inner.begin_object_key(writer, first)
    }
    fn end_object_key<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.end_object_key(writer)
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.begin_object_value(writer)
    }
    fn end_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.inner.end_object_value(writer)
    }
}

fn serialize_with<F: Formatter, T: Serialize + ?Sized>(value: &T, formatter: F) -> Result<String> {
    let mut out = Vec::with_capacity(128);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
    value.serialize(&mut ser)?;
    // serde_json only writes valid UTF-8.
    String::from_utf8(out).map_err(|e| Error::Internal(e.to_string()))
}

/// `json.dumps(value, ensure_ascii=False)`.
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serialize_with(value, PyCompactFormatter)
}

/// `json.dumps(value, indent=2, ensure_ascii=False)` (no trailing newline).
pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serialize_with(value, PyPrettyFormatter::default())
}

/// Python's `bool(x)` for a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python's type name, for error messages (`'NoneType'`, `'list'`, ...).
pub fn py_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python's `repr(str)`: single quotes unless the text has a single quote and no double quote.
pub fn py_str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python's `repr(x)` for a JSON value (`None`, `True`, `'text'`, `[1, 'a']`, `{'k': 1}`).
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::String(s) => py_str_repr(s),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map.iter().map(|(k, v)| format!("{}: {}", py_str_repr(k), py_repr(v))).collect();
            format!("{{{}}}", inner.join(", "))
        }
        other => py_str(other),
    }
}

/// Python's `str(x)` for a JSON value: strings as they are, `True`/`False`/`None`, Python floats.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(u)) => u.to_string(),
            _ => py_float_repr(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => py_repr(value),
    }
}

/// `str(x or "")`: the common Python idiom for "this value as text, empty if missing or falsy".
pub fn str_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    }
}

/// Python's `int(text)` for a string: surrounding whitespace allowed, an optional sign, digits
/// with single underscores between them. The error is Python's `ValueError` message.
pub fn py_int_str(text: &str) -> Result<i64> {
    let invalid = || Error::Value(format!("invalid literal for int() with base 10: {}", py_str_repr(text)));
    let trimmed = crate::text::py_strip(text);
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return Err(invalid());
    }
    let mut value: i64 = 0;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        // ASCII digits only. Python also accepts other Unicode decimal digits (int("٣") == 3): an
        // accepted difference (docs/rust-port/architecture.md, "Known differences").
        let d = c.to_digit(10).ok_or_else(invalid)?;
        value = value.checked_mul(10).and_then(|v| v.checked_add(i64::from(d))).ok_or_else(invalid)?;
    }
    Ok(if negative { -value } else { value })
}

/// Python's `int(x)` for a JSON value: bools are 0/1, floats are truncated, strings are parsed.
pub fn py_int(value: &Value) -> Result<i64> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.is_nan() {
                    Err(Error::Value("cannot convert float NaN to integer".into()))
                } else if f.is_infinite() {
                    Err(Error::Internal("cannot convert float infinity to integer".into()))
                } else {
                    Ok(f.trunc() as i64)
                }
            }
        }
        Value::String(s) => py_int_str(s),
        other => Err(Error::Internal(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            py_type_name(other)
        ))),
    }
}

/// Python's `float(x)` for a JSON value.
pub fn py_float(value: &Value) -> Result<f64> {
    match value {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => crate::text::py_strip(s)
            .replace('_', "")
            .parse::<f64>()
            .map_err(|_| Error::Value(format!("could not convert string to float: {}", py_str_repr(s)))),
        other => Err(Error::Internal(format!(
            "float() argument must be a string or a real number, not '{}'",
            py_type_name(other)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compact_matches_json_dumps() {
        let v = json!({"a": [1, "ğ", {"b": null}], "c": 1.5, "d": true, "e": [], "f": {}});
        assert_eq!(to_string(&v).unwrap(), r#"{"a": [1, "ğ", {"b": null}], "c": 1.5, "d": true, "e": [], "f": {}}"#);
    }

    #[test]
    fn pretty_matches_indent_2() {
        let v = json!({"pages": [{"url": "https://x.com", "read_at": 0, "t": 1735000000.25}], "e": []});
        let expected = "{\n  \"pages\": [\n    {\n      \"url\": \"https://x.com\",\n      \"read_at\": 0,\n      \"t\": 1735000000.25\n    }\n  ],\n  \"e\": []\n}";
        assert_eq!(to_string_pretty(&v).unwrap(), expected);
    }

    #[test]
    fn floats_like_python_repr() {
        for (f, s) in [
            (0.0, "0.0"),
            (1.0, "1.0"),
            (1.5, "1.5"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-5, "1.5e-05"),
            (1e16, "1e+16"),
            (1234567890123456.0, "1234567890123456.0"),
            (-2.5, "-2.5"),
            (1735000000.123456, "1735000000.123456"),
        ] {
            assert_eq!(py_float_repr(f), s, "{f}");
        }
    }

    #[test]
    fn int_like_python() {
        assert_eq!(py_int(&json!("  42 ")).unwrap(), 42);
        assert_eq!(py_int(&json!("-1_000")).unwrap(), -1000);
        assert_eq!(py_int(&json!(true)).unwrap(), 1);
        assert_eq!(py_int(&json!(7.9)).unwrap(), 7);
        assert_eq!(py_int(&json!("abc")).unwrap_err().to_string(), "invalid literal for int() with base 10: 'abc'");
        assert_eq!(py_int(&json!("1.5")).unwrap_err().http_status(), 400);
        assert_eq!(
            py_int(&json!(null)).unwrap_err().to_string(),
            "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'"
        );
    }

    /// golden/text.json "json_dumps": Python's json.dumps on the same values.
    #[test]
    fn json_dumps_golden() {
        let golden: Value = serde_json::from_str(include_str!("../../../testdata/golden/text.json")).unwrap();
        for case in golden["json_dumps"].as_array().unwrap() {
            assert_eq!(to_string(&case["value"]).unwrap(), case["compact"].as_str().unwrap(), "{case}");
            assert_eq!(to_string_pretty(&case["value"]).unwrap(), case["pretty"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn str_and_truthiness_like_python() {
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_str(&json!(3.0)), "3.0");
        assert_eq!(py_str(&json!(["a", 1])), "['a', 1]");
        assert!(!truthy(&json!("")) && !truthy(&json!(0)) && !truthy(&json!([])) && truthy(&json!("x")));
        assert_eq!(py_str_repr("it's"), "\"it's\"");
    }
}
