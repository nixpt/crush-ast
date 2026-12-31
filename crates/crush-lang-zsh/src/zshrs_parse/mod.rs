//! Vendored copy of `zshrs-parse` 0.10.9 (MIT, MenkeTechnologies,
//! <https://github.com/MenkeTechnologies/zshrs>): a lexer and parser that port
//! zsh's `Src/lex.c` and `Src/parse.c`. The licence is in `LICENSE` beside this
//! file.
//!
//! Why it is vendored (#831): every published `zshrs-parse` release on
//! crates.io is yanked, so a fresh resolve of `zshrs-parse = "0.10"` fails and
//! this crate could not be installed or published. Upstream now ships the
//! parser only inside the full `zshrs` shell crate, which brings a JIT, tokio,
//! rusqlite and about 50 other dependencies.
//!
//! The source is the crates.io 0.10.9 package (sha256
//! `c6a0600b84ac2fc2def1637c68a84d976d188224df136b16154c3554591d31f8`, the
//! checksum the lockfile pinned). The changes from upstream: the
//! `crate::lexer`, `crate::parser` and `crate::tokens` paths now read
//! `crate::zshrs_parse::…`; `#![allow(clippy::all)]` is added below (CI runs
//! clippy with `-D warnings`, and upstream's code is not clippy-clean); the
//! unit test `test_parse_zpwr_scripts` is removed (it read
//! `/Users/wizard/.zpwr/scripts`, a path on upstream's own machine, through the
//! `glob` crate). `lexer::tests::test_function_tokens` is `#[ignore]`d: it
//! fails on upstream 0.10.9 as published (the bare lexer leaves `{` as a string
//! after `function foo`; the parser handles it, see
//! `parser::tests::test_function`). Keep it that way, so a diff against
//! upstream stays readable. Fix walker bugs in `lowerer.rs`, not here.

#![allow(dead_code)]
#![allow(unused_variables)]
#![allow(unused_imports)]
#![allow(unused_assignments)]
#![allow(unreachable_patterns)]
#![allow(clippy::all)]

pub mod lexer;
pub mod parser;
pub mod tokens;
