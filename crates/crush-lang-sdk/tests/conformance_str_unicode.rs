//! String operations on non-ASCII text, checked against values worked out by
//! hand from the Unicode code charts, so engines that are uniformly wrong fail.
//!
//! Units: Crush counts **code points** (Unicode scalar values). It does not
//! count grapheme clusters and does not normalise. Where bytes (UTF-8) or
//! clusters differ, the case says so.
//!
//! Coverage, stated plainly:
//!   * `native` cases (`len`, `s[i]`, `==`) run through `differential_run` on
//!     the interpreter, PortableVm and FastVM, in a `print` and a `return` form.
//!   * `strings` cases (`s[i]`) run the same three engines, reading the returned
//!     string from each.
//!   * `opcode` cases: Crush source `str.to_upper(x)` and friends compile to a
//!     `cap_call`, but other frontends emit `str_*` opcodes. The test rewrites
//!     the call into the opcode and runs all three engines.
//!   * `vm_cap` cases are VM built-in capabilities: interpreter and PortableVm.
//!     FastVM's abstention is asserted, not ignored.
//!   * `stdlib` cases are the capability route and need the stdlib
//!     capabilities, which `differential_run` does not register: interpreter
//!     and PortableVm only.
//!   * AOT (Rust or C) and the JIT are NOT run.
//!
//! Operands go through `any` parameters so the optimizer cannot fold the
//! operation under test. There is no `str.slice`; `s[a:b]` is the slice.

#![cfg(feature = "native-plugins")]

use std::sync::Arc;

use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};
use crush_vm::fastvm::{FastVM, FastYield, Hal, lower_program};
use crush_vm::memory::Object;
use crush_vm::vm::Value;
use crush_vm::{PortableVm, Quotas, RuntimeValue};

const SKIPPED: &str = "skipped (not run by differential_run): aot_rust, aot_c, jit";

#[derive(Debug, Clone, Copy)]
enum Want {
    Int(i64),
    Bool(bool),
    Str(&'static str),
    /// Every engine that runs the case must fail, with this in the message.
    Err(&'static str),
}

/// (name, expression over `a`, `b` and `c`, `a`, `b`, `c`, expected)
type Case = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Want,
);

/// How FastVM takes part in a case.
#[derive(Clone, Copy, PartialEq)]
enum Fast {
    Runs,
    Abstains,
}

fn program(case: &Case, print: bool) -> String {
    let (_, expr, a, b, c, _) = *case;
    let use_it = if print {
        format!("print(calc({a}, {b}, {c}));")
    } else {
        format!("return calc({a}, {b}, {c});")
    };
    format!("fn calc(a: any, b: any, c: any) {{ return {expr}; }}\nfn main() {{ {use_it} }}")
}

fn run(source: &str) -> DiffReport {
    let report = differential_run(source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    assert!(
        report.aot_rust.is_none() && report.aot_c.is_none() && report.jit.is_none(),
        "differential_run now runs more engines; assert their results here"
    );
    report
}

fn printed_text(want: Want) -> Option<String> {
    match want {
        Want::Int(i) => Some(format!("{i}\n")),
        Want::Bool(v) => Some(format!("{v}\n")),
        Want::Str(s) => Some(format!("{s}\n")),
        Want::Err(_) => None,
    }
}

/// Every way `case` differs from what it should do, one line each.
fn check(case: &Case, fast: Fast) -> Vec<String> {
    let (name, .., want) = *case;
    let printed = run(&program(case, true));
    let returned = run(&program(case, false));
    let mut wrong = Vec::new();

    let text = printed_text(want);
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        let ok = match (got, &text, want) {
            (StackOutcome::Ok { output, .. }, Some(text), _) => output == text,
            (StackOutcome::Err(e), None, Want::Err(part)) => e.contains(part),
            _ => false,
        };
        if !ok {
            wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
        }
    }

    let got = &returned.fastvm;
    let ok = match (fast, got, want) {
        (Fast::Abstains, FastOutcome::Err(e), _) => e.contains("apability"),
        (Fast::Abstains, ..) => false,
        (Fast::Runs, FastOutcome::Finished(Some(v)), Want::Int(i)) => *v == Norm::Int(i),
        (Fast::Runs, FastOutcome::Finished(Some(v)), Want::Bool(b)) => *v == Norm::Bool(b),
        (Fast::Runs, FastOutcome::Finished(Some(v)), Want::Str(s)) => *v == Norm::Str(s.into()),
        (Fast::Runs, FastOutcome::Err(_), Want::Err(_)) => true,
        (Fast::Runs, ..) => false,
    };
    if !ok {
        wrong.push(format!("{name}: fastvm got {got:?}, expected {want:?}"));
    }

    // An abstaining FastVM is not a second opinion, so only A/B divergences
    // count there.
    for report in [&printed, &returned] {
        for divergence in &report.divergences {
            if fast == Fast::Runs || divergence.starts_with("interpreter vs portable") {
                wrong.push(format!("{name}: {divergence}"));
            }
        }
    }
    wrong
}

fn check_with(cases: &[Case], fast: Fast) {
    let wrong: Vec<String> = cases.iter().flat_map(|c| check(c, fast)).collect();
    assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
}

fn native(cases: &[Case]) {
    check_with(cases, Fast::Runs);
}

fn vm_cap(cases: &[Case]) {
    check_with(cases, Fast::Abstains);
}

#[derive(Debug)]
struct NoHal;
impl Hal for NoHal {}

/// Compile `case` and turn every `cap_call "str.x"` into the `str_x` opcode.
fn opcode_program(case: &Case) -> casm::Program {
    let source = program(case, false);
    let mut casm =
        crush_frontend::compile_crush_source(&source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    let mut rewritten = 0;
    for f in casm.functions.values_mut() {
        for ins in &mut f.body {
            let Some(name) = ins.args.get("name").and_then(|n| n.as_str()) else {
                continue;
            };
            let Some(op) = name.strip_prefix("str.").map(|op| format!("str_{op}")) else {
                continue;
            };
            if ins.op == "cap_call" {
                ins.op = op;
                ins.args = serde_json::json!({});
                rewritten += 1;
            }
        }
    }
    assert!(rewritten > 0, "no str.* call to rewrite in {source}");
    casm.manifest.permissions.retain(|p| !p.starts_with("str."));
    casm
}

/// The value `main` returned, as `print` would show it.
fn shown(v: Option<&Value>) -> String {
    v.map_or_else(|| "null".into(), ToString::to_string)
}

/// The cases on the opcode route: interpreter, PortableVm and FastVM.
fn opcode(cases: &[Case]) {
    three_engines(cases, opcode_program);
}

/// Cases that return a string built at run time: `differential_run` only sees
/// an arena reference for it from FastVM, so read the three values here.
fn strings(cases: &[Case]) {
    three_engines(cases, |case| {
        let source = program(case, false);
        crush_frontend::compile_crush_source(&source).unwrap_or_else(|e| panic!("{source}\n{e}"))
    });
}

fn three_engines(cases: &[Case], compile: fn(&Case) -> casm::Program) {
    let mut wrong = Vec::new();
    for case in cases {
        let (name, .., want) = *case;
        let casm = compile(case);
        let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");

        let interpreter = crush_vm::run(&prog, &Quotas::default())
            .map(|r| shown(r.return_value.as_ref()))
            .map_err(|e| e.to_string());
        let portable = PortableVm::new(prog)
            .run()
            .map(|r| shown(r.return_value.as_ref().or(r.stack.last())))
            .map_err(|e| e.to_string());

        let lowered = lower_program(&casm).expect("lower_program");
        let mut vm = FastVM::new(lowered, vec![], Arc::new(NoHal));
        let fastvm = match vm.run(1_000_000) {
            FastYield::Finished(Some(RuntimeValue::Ref(p))) => match vm.arena.get(p) {
                Some(Object::Str(s)) => Ok(s.clone()),
                other => Err(format!("unexpected object: {other:?}")),
            },
            FastYield::Finished(Some(RuntimeValue::String(s))) => Ok(s),
            FastYield::Finished(Some(RuntimeValue::Int(i))) => Ok(i.to_string()),
            FastYield::Finished(Some(RuntimeValue::Bool(b))) => Ok(b.to_string()),
            other => Err(format!("{other:?}")),
        };

        let expected = printed_text(want);
        for (engine, got) in [
            ("interpreter", interpreter),
            ("portable", portable),
            ("fastvm", fastvm),
        ] {
            let ok = match (&got, &expected, want) {
                (Ok(g), Some(text), _) => format!("{g}\n") == *text,
                (Err(e), None, Want::Err(part)) => e.contains(part),
                _ => false,
            };
            if !ok {
                wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
}

// Operands. Invisible and combining characters are written as escapes.

/// NA, MA, SA, VIRAMA, TA, E-matra: 6 code points, 18 bytes, 3 clusters.
const NAMASTE: &str = "\"नमस्ते\"";
/// KA VIRAMA SSA TA VIRAMA RA I-matra YA: 8 code points, 24 bytes.
const KSHATRIYA: &str = "\"क्षत्रिय\"";
/// KA VIRAMA ZWNJ SSA: 4 code points, 12 bytes.
const ZWNJ: &str = "\"क्\u{200c}ष\"";
/// KA VIRAMA ZWJ SSA: 4 code points, 12 bytes.
const ZWJ: &str = "\"क्\u{200d}ष\"";
/// Thumbs up + medium skin tone: 2 code points, 8 bytes, 1 cluster.
const THUMB: &str = "\"\u{1f44d}\u{1f3fd}\"";
/// Precomposed é: 1 code point, 2 bytes.
const NFC: &str = "\"\u{e9}\"";
/// e + COMBINING ACUTE: 2 code points, 3 bytes, 1 cluster.
const NFD: &str = "\"e\u{301}\"";

#[test]
fn len_counts_code_points() {
    use Want::Int;
    native(&[
        ("len नमस्ते", "len(a)", NAMASTE, "0", "0", Int(6)),
        ("len क्षत्रिय", "len(a)", KSHATRIYA, "0", "0", Int(8)),
        ("len ZWNJ", "len(a)", ZWNJ, "0", "0", Int(4)),
        ("len ZWJ", "len(a)", ZWJ, "0", "0", Int(4)),
        ("len thumb", "len(a)", THUMB, "0", "0", Int(2)),
        ("len NFC é", "len(a)", NFC, "0", "0", Int(1)),
        ("len NFD é", "len(a)", NFD, "0", "0", Int(2)),
        ("len empty", "len(a)", "\"\"", "0", "0", Int(0)),
    ]);
    vm_cap(&[
        ("str.len नमस्ते", "str.len(a)", NAMASTE, "0", "0", Int(6)),
        ("str.len thumb", "str.len(a)", THUMB, "0", "0", Int(2)),
        ("str.len NFD é", "str.len(a)", NFD, "0", "0", Int(2)),
    ]);
}

/// No normalisation: canonically equivalent strings are different strings.
#[test]
fn no_normalisation() {
    use Want::Bool;
    const HAS: &str = "str.contains(a, b)";
    native(&[
        ("NFC == NFD", "a == b", NFC, NFD, "0", Bool(false)),
        ("ZWJ == ZWNJ", "a == b", ZWJ, ZWNJ, "0", Bool(false)),
    ]);
    vm_cap(&[
        ("NFD has NFC", HAS, NFD, NFC, "0", Bool(false)),
        ("NFC has e", HAS, NFC, "\"e\"", "0", Bool(false)),
    ]);
    opcode(&[
        ("NFD has NFC", HAS, NFD, NFC, "0", Bool(false)),
        (
            "NFD starts e",
            "str.starts_with(a, b)",
            NFD,
            "\"e\"",
            "0",
            Bool(true),
        ),
    ]);
}

const HAS: &str = "str.contains(a, b)";
const STARTS: &str = "str.starts_with(a, b)";
const ENDS: &str = "str.ends_with(a, b)";

const AFFIXES: &[Case] = &[
    ("has empty", HAS, NAMASTE, "\"\"", "0", Want::Bool(true)),
    (
        "empty has empty",
        HAS,
        "\"\"",
        "\"\"",
        "0",
        Want::Bool(true),
    ),
    (
        "starts empty",
        STARTS,
        NAMASTE,
        "\"\"",
        "0",
        Want::Bool(true),
    ),
    ("ends empty", ENDS, NAMASTE, "\"\"", "0", Want::Bool(true)),
    // Matching is by code point, so it can end inside a cluster.
    ("lone matra", HAS, NAMASTE, "\"े\"", "0", Want::Bool(true)),
    ("ends matra", ENDS, NAMASTE, "\"े\"", "0", Want::Bool(true)),
    ("starts न", STARTS, NAMASTE, "\"न\"", "0", Want::Bool(true)),
    (
        "bare skin tone",
        ENDS,
        THUMB,
        "\"\u{1f3fd}\"",
        "0",
        Want::Bool(true),
    ),
    (
        "क्ष not across ZWJ",
        HAS,
        ZWJ,
        "\"क्ष\"",
        "0",
        Want::Bool(false),
    ),
];

#[test]
fn contains_and_affixes() {
    opcode(AFFIXES);
    let contains: Vec<Case> = AFFIXES.iter().filter(|c| c.1 == HAS).copied().collect();
    vm_cap(&contains);
}

#[test]
fn index_counts_code_points() {
    use Want::{Err, Str};
    strings(&[
        ("[0]", "a[b]", NAMASTE, "0", "0", Str("न")),
        ("[3] virama", "a[b]", NAMASTE, "3", "0", Str("\u{94d}")),
        ("[5] matra", "a[b]", NAMASTE, "5", "0", Str("\u{947}")),
        ("[-1]", "a[b]", NAMASTE, "-1", "0", Str("\u{947}")),
        ("[-6]", "a[b]", NAMASTE, "-6", "0", Str("न")),
        ("thumb[1]", "a[b]", THUMB, "1", "0", Str("\u{1f3fd}")),
        ("NFD[1]", "a[b]", NFD, "1", "0", Str("\u{301}")),
        ("[6]", "a[b]", NAMASTE, "6", "0", Err("")),
        ("[-7]", "a[b]", NAMASTE, "-7", "0", Err("")),
    ]);
}

/// `s[start:end]`: negative bounds count from the end, all bounds clamp.
#[test]
fn slices_count_code_points() {
    use Want::Str;
    vm_cap(&[
        ("[2:4]", "a[b:c]", NAMASTE, "2", "4", Str("स\u{94d}")),
        ("[2:6]", "a[b:c]", NAMASTE, "2", "6", Str("स्ते")),
        ("[-2:6]", "a[b:c]", NAMASTE, "-2", "6", Str("ते")),
        ("[0:-1]", "a[b:c]", NAMASTE, "0", "-1", Str("नमस्त")),
        ("end<start", "a[b:c]", NAMASTE, "4", "2", Str("")),
        ("clamped", "a[b:c]", NAMASTE, "-100", "100", Str("नमस्ते")),
        ("past end", "a[b:c]", NAMASTE, "9", "12", Str("")),
        ("NFD [0:1]", "a[b:c]", NFD, "0", "1", Str("e")),
        ("ZWJ [1:3]", "a[b:c]", ZWJ, "1", "3", Str("\u{94d}\u{200d}")),
        // Reversal reorders code points, detaching marks from their bases.
        (
            "reverse",
            "a[::b]",
            NAMASTE,
            "-1",
            "0",
            Str("\u{947}त\u{94d}समन"),
        ),
    ]);
}

const JOINED: &str = "str.join(str.split(a, b), c)";
const PARTS: &str = "len(str.split(a, b))";
const REPLACE: &str = "str.replace(a, b, c)";

const SPLITS: &[Case] = &[
    (
        "chars",
        JOINED,
        NAMASTE,
        "\"\"",
        "\"|\"",
        Want::Str("न|म|स|\u{94d}|त|\u{947}"),
    ),
    (
        "thumb chars",
        JOINED,
        THUMB,
        "\"\"",
        "\"|\"",
        Want::Str("\u{1f44d}|\u{1f3fd}"),
    ),
    ("empty by empty", PARTS, "\"\"", "\"\"", "0", Want::Int(0)),
    ("empty by comma", PARTS, "\"\"", "\",\"", "0", Want::Int(1)),
    (
        "on virama",
        JOINED,
        NAMASTE,
        "\"\u{94d}\"",
        "\"|\"",
        Want::Str("नमस|ते"),
    ),
    (
        "drop virama",
        REPLACE,
        NAMASTE,
        "\"\u{94d}\"",
        "\"\"",
        Want::Str("नमसते"),
    ),
    // Pins today's behaviour; open question: should an empty pattern
    // insert between every code point, splitting clusters?
    (
        "replace empty",
        REPLACE,
        NFD,
        "\"\"",
        "\"-\"",
        Want::Str("-e-\u{301}-"),
    ),
];

#[test]
fn split_and_replace() {
    opcode(SPLITS);
}

const UP: &str = "str.to_upper(a)";
const LOW: &str = "str.to_lower(a)";
const TRIM: &str = "str.trim(a)";

/// Pins today's behaviour; open question: the case-mapping rule. All engines
/// use the full, locale-independent Unicode mappings (one code point may
/// become two; Turkish dotted/dotless i gets no special treatment).
const CASES: &[Case] = &[
    ("upper ß", UP, "\"straße\"", "0", "0", Want::Str("STRASSE")),
    ("lower ẞ", LOW, "\"\u{1e9e}\"", "0", "0", Want::Str("ß")),
    (
        "upper dotless ı",
        UP,
        "\"\u{131}\"",
        "0",
        "0",
        Want::Str("I"),
    ),
    ("lower I", LOW, "\"I\"", "0", "0", Want::Str("i")),
    ("upper i", UP, "\"i\"", "0", "0", Want::Str("I")),
    (
        "lower İ",
        LOW,
        "\"\u{130}\"",
        "0",
        "0",
        Want::Str("i\u{307}"),
    ),
    (
        "len lower İ",
        "len(str.to_lower(a))",
        "\"\u{130}\"",
        "0",
        "0",
        Want::Int(2),
    ),
    // Sigma is contextual: final form only at the end of a word.
    (
        "final sigma",
        LOW,
        "\"ΟΔΟΣ ΣΟ\"",
        "0",
        "0",
        Want::Str("οδος σο"),
    ),
    ("lone sigma", LOW, "\"Σ\"", "0", "0", Want::Str("σ")),
    ("upper ς", UP, "\"ς\"", "0", "0", Want::Str("Σ")),
    ("upper Devanagari", UP, NAMASTE, "0", "0", Want::Str("नमस्ते")),
    (
        "lower Devanagari",
        LOW,
        KSHATRIYA,
        "0",
        "0",
        Want::Str("क्षत्रिय"),
    ),
];

/// `str.trim` strips the Unicode `White_Space` property, not just ASCII.
/// ZWSP, ZWNJ, ZWJ and the BOM do not have it and stay.
const TRIMS: &[Case] = &[
    (
        "NBSP + ideographic",
        TRIM,
        "\"\u{a0}\u{3000}नम\u{3000}\u{a0}\"",
        "0",
        "0",
        Want::Str("नम"),
    ),
    (
        "em space",
        TRIM,
        "\"\u{2003}क\u{2003}\"",
        "0",
        "0",
        Want::Str("क"),
    ),
    (
        "only spaces",
        TRIM,
        "\"\u{a0}\u{3000}\"",
        "0",
        "0",
        Want::Str(""),
    ),
    (
        "ZWSP stays",
        TRIM,
        "\"\u{200b}क\u{200b}\"",
        "0",
        "0",
        Want::Str("\u{200b}क\u{200b}"),
    ),
    (
        "ZWJ stays",
        TRIM,
        "\"क\u{94d}\u{200d} \"",
        "0",
        "0",
        Want::Str("क\u{94d}\u{200d}"),
    ),
    (
        "BOM stays",
        TRIM,
        "\"\u{feff}क\"",
        "0",
        "0",
        Want::Str("\u{feff}क"),
    ),
];

#[test]
fn case_mapping() {
    opcode(CASES);
}

#[test]
fn trim_unicode_white_space() {
    opcode(TRIMS);
}

#[test]
fn ord_and_chr() {
    use Want::{Err, Int, Str};
    const ORD: &str = "str.ord(a)";
    const CHR: &str = "str.chr(a)";
    const BAD: Want = Err("valid Unicode codepoint");
    vm_cap(&[
        ("ord न", ORD, "\"न\"", "0", "0", Int(0x928)),
        ("ord virama", ORD, "\"\u{94d}\"", "0", "0", Int(0x94d)),
        ("ord astral", ORD, "\"\u{1f44d}\"", "0", "0", Int(0x1f44d)),
        ("ord empty", ORD, "\"\"", "0", "0", Err("empty string")),
        ("ord NFD é", ORD, NFD, "0", "0", Err("multi-character")),
        ("ord thumb", ORD, THUMB, "0", "0", Err("multi-character")),
        ("chr न", CHR, "2344", "0", "0", Str("न")),
        ("chr 0", CHR, "0", "0", "0", Str("\0")),
        ("chr D7FF", CHR, "55295", "0", "0", Str("\u{d7ff}")),
        ("chr E000", CHR, "57344", "0", "0", Str("\u{e000}")),
        ("chr max", CHR, "1114111", "0", "0", Str("\u{10ffff}")),
        // Pins today's behaviour; open question: error (as now) or null for
        // a value that is not a Unicode scalar?
        ("chr D800", CHR, "55296", "0", "0", BAD),
        ("chr DFFF", CHR, "57343", "0", "0", BAD),
        ("chr 110000", CHR, "1114112", "0", "0", BAD),
        ("chr -1", CHR, "-1", "0", "0", BAD),
        // Would be "A" if the value were truncated to 32 bits.
        ("chr 2^32+65", CHR, "4294967361", "0", "0", BAD),
    ]);
}

#[cfg(feature = "stdlib")]
mod stdlib {
    use super::{
        AFFIXES, CASES, Case, KSHATRIYA, NAMASTE, NFC, NFD, SPLITS, THUMB, TRIMS, Want, ZWJ,
        printed_text, program,
    };
    use crush_lang_sdk::{HostCapsBuilder, Runtime};
    use crush_vm::PortableVm;

    const SKIPPED: &str = "skipped (no stdlib in differential_run): fastvm, aot_rust, aot_c, jit";

    fn check_all(cases: &[Case]) {
        let mut wrong = Vec::new();
        for case in cases {
            let (name, .., want) = *case;
            let source = program(case, true);
            let compiled = crush_lang_sdk::compile::compile_crush_source(&source)
                .unwrap_or_else(|e| panic!("{source}\n{e}"));
            let caps = || HostCapsBuilder::new().stdlib(true).build();

            let interpreter = Runtime::new()
                .with_host_caps(caps())
                .run(&compiled)
                .map(|r| r.output)
                .map_err(|e| e.to_string());
            let mut vm = PortableVm::new(compiled.clone());
            vm.set_host_caps(caps());
            let portable = vm.run().map(|r| r.output).map_err(|e| e.to_string());

            for (engine, got) in [("interpreter", interpreter), ("portable", portable)] {
                let ok = match (&got, want) {
                    (Ok(output), _) => Some(output) == printed_text(want).as_ref(),
                    (Err(e), Want::Err(part)) => e.contains(part),
                    _ => false,
                };
                if !ok {
                    wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
    }

    /// The capability route for the tables the opcode route runs above.
    #[test]
    fn affixes_split_case_and_trim() {
        for table in [AFFIXES, SPLITS, CASES, TRIMS] {
            check_all(table);
        }
    }

    #[test]
    fn byte_len_counts_utf8_bytes() {
        use Want::Int;
        const F: &str = "str.byte_len(a)";
        check_all(&[
            ("नमस्ते", F, NAMASTE, "0", "0", Int(18)),
            ("क्षत्रिय", F, KSHATRIYA, "0", "0", Int(24)),
            ("ZWJ", F, ZWJ, "0", "0", Int(12)),
            ("thumb", F, THUMB, "0", "0", Int(8)),
            ("NFC é", F, NFC, "0", "0", Int(2)),
            ("NFD é", F, NFD, "0", "0", Int(3)),
        ]);
    }

    /// Pins today's behaviour; open question: `str.substring` turns a negative
    /// bound into 0, while `s[a:b]` counts it from the end.
    #[test]
    fn substring() {
        use Want::Str;
        const F: &str = "str.substring(a, b, c)";
        check_all(&[
            ("2..4", F, NAMASTE, "2", "4", Str("स\u{94d}")),
            ("2..6", F, NAMASTE, "2", "6", Str("स्ते")),
            ("-2..6", F, NAMASTE, "-2", "6", Str("नमस्ते")),
            ("0..-1", F, NAMASTE, "0", "-1", Str("")),
            ("end<start", F, NAMASTE, "4", "2", Str("")),
            ("start=len", F, NAMASTE, "6", "9", Str("")),
            ("end past", F, NAMASTE, "4", "99", Str("ते")),
            ("huge", F, NAMASTE, "0", "9223372036854775807", Str("नमस्ते")),
            ("thumb 0..1", F, THUMB, "0", "1", Str("\u{1f44d}")),
            ("NFD 1..2", F, NFD, "1", "2", Str("\u{301}")),
        ]);
    }

    /// Pins today's behaviour; open question: `str.char_at` gives "" for an
    /// index out of range or negative, while `s[i]` errors or wraps.
    #[test]
    fn char_at() {
        use Want::Str;
        const F: &str = "str.char_at(a, b)";
        check_all(&[
            ("3", F, NAMASTE, "3", "0", Str("\u{94d}")),
            ("5", F, NAMASTE, "5", "0", Str("\u{947}")),
            ("len", F, NAMASTE, "6", "0", Str("")),
            ("-1", F, NAMASTE, "-1", "0", Str("")),
            ("thumb 1", F, THUMB, "1", "0", Str("\u{1f3fd}")),
        ]);
    }

    /// The index is in code points, on ASCII and non-ASCII text alike.
    #[test]
    fn index_of() {
        use Want::Int;
        const F: &str = "str.index_of(a, b)";
        check_all(&[
            // 12 in bytes.
            ("ते", F, NAMASTE, "\"ते\"", "0", Int(4)),
            ("virama", F, NAMASTE, "\"\u{94d}\"", "0", Int(3)),
            ("first of two", F, KSHATRIYA, "\"\u{94d}\"", "0", Int(1)),
            ("after astral", F, "\"\u{1f44d}क\"", "\"क\"", "0", Int(1)),
            ("empty", F, NAMASTE, "\"\"", "0", Int(0)),
            ("absent", F, NAMASTE, "\"क\"", "0", Int(-1)),
            ("NFC in NFD", F, NFD, NFC, "0", Int(-1)),
        ]);
    }

    #[test]
    fn trim_start_and_end() {
        use Want::Str;
        const BOTH: &str = "\"\u{a0}\u{3000}क\u{3000}\u{a0}\"";
        check_all(&[
            (
                "start",
                "str.trim_start(a)",
                BOTH,
                "0",
                "0",
                Str("क\u{3000}\u{a0}"),
            ),
            (
                "end",
                "str.trim_end(a)",
                BOTH,
                "0",
                "0",
                Str("\u{a0}\u{3000}क"),
            ),
        ]);
    }

    /// The width is in code points, not clusters or display columns.
    #[test]
    fn padding() {
        use Want::{Err, Str};
        const L: &str = "str.pad_left(a, b, c)";
        const R: &str = "str.pad_right(a, b, c)";
        check_all(&[
            ("left", L, NAMASTE, "8", "\".\"", Str("..नमस्ते")),
            ("right", R, NAMASTE, "8", "\".\"", Str("नमस्ते..")),
            ("exact", L, NAMASTE, "6", "\".\"", Str("नमस्ते")),
            ("shorter", R, NAMASTE, "2", "\".\"", Str("नमस्ते")),
            ("zero", L, NAMASTE, "0", "\".\"", Str("नमस्ते")),
            (
                "thumb is 2",
                L,
                THUMB,
                "3",
                "\".\"",
                Str(".\u{1f44d}\u{1f3fd}"),
            ),
            (
                "astral pad",
                L,
                "\"a\"",
                "3",
                "\"\u{1f44d}\"",
                Str("\u{1f44d}\u{1f44d}a"),
            ),
            // Pins today's behaviour; open question: only the first code point
            // of the pad string is used, and an empty one means a space.
            ("cluster pad", R, "\"a\"", "3", NFD, Str("aee")),
            ("empty pad", L, "\"a\"", "3", "\"\"", Str("  a")),
            ("negative", L, "\"a\"", "-1", "\".\"", Err("must be >= 0")),
        ]);
    }

    #[test]
    fn repeat() {
        use Want::{Err, Str};
        const F: &str = "str.repeat(a, b)";
        check_all(&[
            (
                "twice",
                F,
                "\"क\u{94d}\"",
                "2",
                "0",
                Str("क\u{94d}क\u{94d}"),
            ),
            ("zero", F, NAMASTE, "0", "0", Str("")),
            (
                "empty, huge",
                F,
                "\"\"",
                "9223372036854775807",
                "0",
                Str(""),
            ),
            ("negative", F, NAMASTE, "-1", "0", Err("count must be >= 0")),
            // 18 bytes each: over the byte limit although the count is not.
            ("byte limit", F, NAMASTE, "4000000", "0", Err("byte limit")),
        ]);
    }
}
