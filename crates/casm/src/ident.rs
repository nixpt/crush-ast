//! Which characters a Crush name is made of. The lexer that reads names and
//! the assembler that reads them back from CVM1 text both ask here: when each
//! had its own rule, a function named `加` compiled to CASM and then failed to
//! assemble.

/// Whether a Crush name can start with `c`: a letter of any script, or `_`.
pub fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Whether `c` can follow the first character of a Crush name.
pub fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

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
