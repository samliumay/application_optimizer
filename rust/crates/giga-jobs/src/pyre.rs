//! Python `re` behaviour that Rust's `regex` does not have by itself.
//!
//! Python's `re.IGNORECASE` (on `str` patterns) treats `i`, `I`, `ı` (dotless) and `İ` (dotted capital)
//! as the same letter: `İ` lowercases to `i`, and `ı` is listed as an equivalent of `i`. Rust's `(?i)`
//! uses Unicode simple case folding, where `ı` and `İ` fold to nothing else. Without help, a title
//! like "YAZILIM MÜHENDİSİ" would not match the cue `yazılım` the way it does in Python. The other
//! equivalences Python adds (`s`/`ſ`, `k`/Kelvin sign `K`, `µ`/`μ`) are already in Rust's folding.

use regex::Regex;

/// The class every letter of the `i` family is widened to.
const I_CLASS: &str = "iIıİ";

fn is_i_family(c: char) -> bool {
    matches!(c, 'i' | 'I' | 'ı' | 'İ')
}

/// The pattern with every literal `i`, `I`, `ı` and `İ` widened to `[iIıİ]` (inside a character
/// class, to its four letters). Escapes (`\b`, `\x{130}`, `\p{L}`), group syntax (`(?i)`, `(?:`,
/// `(?P<name>`) and repetitions (`{2,3}`) are copied unchanged. Range ends in classes are left as
/// they are (no pattern of this app has a letter range under `re.I`).
pub fn widen_ignorecase(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                out.push(c);
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    // \x{...}, \u{...}, \p{...}, \P{...}: copy through the closing brace.
                    if matches!(next, 'x' | 'u' | 'U' | 'p' | 'P') && chars.get(i) == Some(&'{') {
                        while i < chars.len() {
                            out.push(chars[i]);
                            i += 1;
                            if chars[i - 1] == '}' {
                                break;
                            }
                        }
                    }
                    continue;
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push(c);
                // A `^` and a leading `]` are part of the class syntax.
                if chars.get(i + 1) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if chars.get(i + 1) == Some(&']') {
                    out.push(']');
                    i += 1;
                }
            }
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            '(' if !in_class && chars.get(i + 1) == Some(&'?') => {
                out.push_str("(?");
                i += 2;
                // Flags (`(?i)`, `(?-u:`), names (`(?P<name>`, `(?<name>`), look-arounds.
                while i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i] == '-') {
                    out.push(chars[i]);
                    i += 1;
                }
                if chars.get(i) == Some(&'<') && !matches!(chars.get(i + 1), Some('=') | Some('!')) {
                    while i < chars.len() {
                        out.push(chars[i]);
                        i += 1;
                        if chars[i - 1] == '>' {
                            break;
                        }
                    }
                }
                continue;
            }
            '{' if !in_class => {
                // A repetition `{n}`, `{n,}`, `{n,m}`: digits and commas only.
                out.push(c);
            }
            c if is_i_family(c) => {
                let prev_is_range = in_class && i > 0 && chars[i - 1] == '-';
                let next_is_range = in_class && chars.get(i + 1) == Some(&'-') && chars.get(i + 2) != Some(&']');
                if prev_is_range || next_is_range {
                    out.push(c);
                } else if in_class {
                    out.push_str(I_CLASS);
                } else {
                    out.push('[');
                    out.push_str(I_CLASS);
                    out.push(']');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// A regex that matches like Python's `re.compile(pattern, re.I)`. `pattern` may already start with
/// `(?i)`; it is added if not. Panics only on a pattern that does not compile, which is a programming
/// error caught by the tests (every pattern passed here is a constant).
pub fn py_ignorecase(pattern: &str) -> Regex {
    let widened = widen_ignorecase(pattern);
    let full = if widened.starts_with("(?i)") { widened } else { format!("(?i){widened}") };
    match Regex::new(&full) {
        Ok(re) => re,
        Err(err) => panic!("bad constant pattern {pattern:?}: {err}"),
    }
}

/// `str.isspace()`-like class for patterns: Python's `\s` also matches U+001C..U+001F.
pub const PY_SPACE: &str = r"[\s\x1c-\x1f]";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widening_keeps_syntax() {
        assert_eq!(widen_ignorecase(r"(?i)\bi\b"), r"(?i)\b[iIıİ]\b");
        assert_eq!(widen_ignorecase(r"[^i<]"), r"[^iIıİ<]");
        assert_eq!(widen_ignorecase(r"(?P<id>x)\x{130}\p{Lu}"), r"(?P<id>x)\x{130}\p{Lu}");
        assert_eq!(widen_ignorecase(r"(?<!\w)ı{2}"), r"(?<!\w)[iIıİ]{2}");
    }

    #[test]
    fn turkish_letters_match_like_python() {
        let re = py_ignorecase("yazılım|siber|mühendis");
        assert!(re.is_match("YAZILIM MÜHENDİSİ"));
        assert!(re.is_match("SİBER"));
        assert!(re.is_match("Siber"));
        // Rust's own folding already has the Kelvin sign and the long s.
        assert!(py_ignorecase("kernel").is_match("\u{212a}ernel"));
        assert!(py_ignorecase("sales").is_match("\u{17f}ales"));
    }
}
