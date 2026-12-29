//! String helpers with Python's semantics.
//!
//! Python slices strings by code point (`text[:8000]`), not by byte, and its `strip()`, `lower()` and
//! `casefold()` differ from Rust's in small ways. Use these helpers wherever the Python code slices
//! or folds text, so lengths and matches stay the same.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Python's `str.isspace()` for one character (Rust's `char::is_whitespace` plus U+001C..U+001F).
pub fn py_is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `text.strip()`.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(py_is_space)
}

/// Python's `text[:n]`: the first `n` characters (code points).
pub fn take_chars(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((byte, _)) => &text[..byte],
        None => text,
    }
}

/// Python's `text[-n:]`: the last `n` characters (code points); the whole text if it is shorter.
pub fn tail_chars(text: &str, n: usize) -> &str {
    if n == 0 {
        return "";
    }
    match text.char_indices().rev().nth(n - 1) {
        Some((byte, _)) => &text[byte..],
        None => text,
    }
}

/// Python's `len(text)` (code points).
pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// Python's `str.casefold()`, close enough for this app: full lowercase, plus the folds that differ
/// from lowercase for the letters job sites use (`ß` → `ss`, final sigma). Python's dotted capital
/// I (`İ`) folds to `i̇` (i + U+0307) in both.
pub fn casefold(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.contains(['ß', 'ς', 'ẞ']) { lower.replace(['ß', 'ẞ'], "ss").replace('ς', "σ") } else { lower }
}

/// `core.db._fold`: lowercase that also handles Turkish dotted and dotless i (`İ`, `ı` → `i`), stripped.
pub fn fold(text: &str) -> String {
    casefold(py_strip(&text.replace(['İ', 'ı'], "i")))
}

/// `core.setup._ascii`: Latin letters without accents (`Çağrı` → `Cagri`), for ASCII name fields.
pub fn ascii_fold(name: &str) -> String {
    let plain = name.replace('ı', "i").replace('ß', "ss").replace('ø', "o").replace('ł', "l");
    plain.nfkd().filter(|c| !is_combining_mark(*c)).collect()
}

/// Python's `str.title()` for the simple words this app uses (`linkedin` → `Linkedin`).
pub fn py_title(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_cased = false;
    for c in text.chars() {
        if prev_cased {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        prev_cased = c.is_alphabetic();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slicing_counts_characters() {
        assert_eq!(take_chars("ğüşiöç", 3), "ğüş");
        assert_eq!(take_chars("ab", 5), "ab");
        assert_eq!(tail_chars("ğüşiöç", 2), "öç");
        assert_eq!(tail_chars("ab", 5), "ab");
        assert_eq!(char_len("İş"), 2);
    }

    #[test]
    fn folding() {
        assert_eq!(fold("  İSTANBUL "), "istanbul");
        assert_eq!(fold("Kırıkkale"), "kirikkale");
        assert_eq!(casefold("Straße"), "strasse");
        assert_eq!(ascii_fold("Çağrı Şahin Øre ø"), "Cagri Sahin Øre o"); // Python keeps capital Ø too
        assert_eq!(py_strip("\u{1c} x \n"), "x");
        assert_eq!(py_title("kariyer"), "Kariyer");
    }
}
