//! Shared string-length semantics used by every `len()` backend.
//!
//! Issue #632 (updating CRUSH-114): all `str.*` lengths and indexes use
//! **Unicode scalar values (characters)** (`s.chars().count()`), matching
//! `str.char_at`, `str.substring`, `str.index_of`, `str.pad_*`, and `ARR_GET`
//! string indexing so `for i in 0..str.len(s) { str.char_at(s, i) }` never
//! runs past the end on non-ASCII text. For UTF-8 byte length, use
//! `str.byte_len(s)` or `bytes.*`. Every `len`-on-string site calls into
//! [`str_len`] (with matching UTF-8 char counting in AOT Rust and AOT C) so
//! backends stay in lockstep.

/// Character (Unicode scalar value) length of a string: the single
/// implementation behind `len(s)` and `str.len` on every VM backend.
pub fn str_len(s: &str) -> i64 {
    s.chars().count() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_length() {
        assert_eq!(str_len("abc"), 3);
        assert_eq!(str_len(""), 0);
    }

    #[test]
    fn multibyte_is_char_length_matching_str_caps_and_aot() {
        // Issue #632: character (Unicode scalar value) count, consistent with
        // str.char_at, str.substring, str.index_of, and AOT backends.
        assert_eq!(str_len("héllo"), 5);
        assert_eq!(str_len("über"), 4);
        assert_eq!(str_len("日本語"), 3);
        assert_eq!(str_len("😀"), 1);
        assert_eq!(str_len("e\u{0301}"), 2);
    }
}
