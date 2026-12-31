//! Which characters a Crush name is made of. The lexer that reads names and
//! the assembler that reads them back from CVM1 text both ask here: when each
//! had its own rule, a function named `加` compiled to CASM and then failed to
//! assemble.

/// Whether a Crush name can start with `c`: a letter of any script, or `_`.
pub fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Whether `c` can follow the first character of a Crush name: a letter or
/// number of any script, `_`, or anything else Unicode allows there
/// (`XID_Continue`). The last adds the combining marks that
/// `char::is_alphanumeric` leaves out, such as the Devanagari virama in
/// `नमस्ते`, without which many Nepali words are not names.
///
/// The zero-width joiners are in `XID_Continue` too, but they are refused, as
/// in Rust: two names that differ only by one look the same.
pub fn is_ident_continue(c: char) -> bool {
    let joiner = matches!(c, '\u{200c}' | '\u{200d}');
    c.is_alphanumeric() || c == '_' || (unicode_ident::is_xid_continue(c) && !joiner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combining_marks_continue_a_name_but_do_not_start_one() {
        // Devanagari and Bengali viramas, Devanagari nukta, combining acute.
        for c in ['\u{94d}', '\u{9cd}', '\u{93c}', '\u{301}'] {
            assert!(is_ident_continue(c) && !is_ident_start(c), "{c:?}");
        }
        // Invisible characters stay out of names.
        for c in ['\u{200b}', '\u{200c}', '\u{200d}', '\u{feff}'] {
            assert!(!is_ident_continue(c), "{c:?}");
        }
    }

    /// CVM1 text splits on whitespace and gives these characters a meaning,
    /// so a name holding one could not be read back.
    #[test]
    fn no_name_character_is_assembly_syntax() {
        for c in '\0'..=char::MAX {
            if c.is_whitespace() || matches!(c, ';' | '#' | '"' | '\\' | ':' | '.') {
                assert!(!is_ident_start(c) && !is_ident_continue(c), "{c:?}");
            }
            assert!(!is_ident_start(c) || is_ident_continue(c), "{c:?}");
        }
    }
}
