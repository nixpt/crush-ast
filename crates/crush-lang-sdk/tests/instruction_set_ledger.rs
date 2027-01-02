//! The CVM1 opcode table and the CASM instruction set are file formats: a
//! compiled `.cvm1` or `.casm` outlives the build that wrote it. This test
//! holds both tables, with their format versions, against a committed snapshot
//! and fails when one of them moves without a note in `api-drift/ledger.jsonl`
//! (CRUSH-804).
//!
//! **If this test fails** and the change is intended, record why:
//!
//! ```text
//! API_DRIFT_NOTE="CRUSH-123: what changed, and what it means for existing programs" \
//!     cargo test -p crush-lang-sdk --test instruction_set_ledger
//! ```
//!
//! and commit `api-drift/` with the change. What a change does to the format
//! version is ruled in `docs/planning/RELEASE-1.0-CRITERIA.md` §4.5.
//!
//! **After a merge conflict in `api-drift/`**, don't resolve it by hand: take
//! main's copy (`git checkout origin/main -- api-drift`) and record again.
//!
//! Where the tables come from, so that nobody has to remember to list a new
//! instruction here:
//!
//! - CVM1: the `u8` constants of `bytecode.rs`, cross-checked with the running
//!   `operand_kind` over all 256 bytes, plus the bytes the assembler writes for
//!   one instruction of each operand kind.
//! - CASM: the instruction names and the fields they read come from the `match`
//!   in `casm_to_vm`, the lowering a `.casm` goes through to run. What each name
//!   does with its fields is then *observed*: the test lowers a few samples per
//!   name, and one small program for what takes several instructions (slots,
//!   labels, calls, the null behind a void capability, Kinds), and records the
//!   assembly and the capabilities it declares.
//!
//! Where the reader meets code it does not understand it panics, so a refactor
//! can't silently empty a table.
//!
//! It compares samples, so it can miss a change that only shows for a value or a
//! sequence of instructions none of them has. Not covered at all: what an opcode
//! does when it runs; the containers around the instructions (the `.cvm1`
//! header, constants and manifest, the JSON and MessagePack shape of a
//! `.casm`/`.casmb` program), which need real old files to load (F5 in the
//! criteria); and the engines that lower CASM themselves (FastVM and the JIT,
//! AOT, PTX).
//!
//! The CASM rows are the disassembler's text. Renaming a mnemonic there changes
//! them although no compiled file changes; say so in the note.

use api_drift::{ApiSnapshot, ClassifiedBreak, Surface, WireSurface};
use api_drift_ledger::{read_entries, record};
use crush_lang_sdk::compile::{casm_to_vm, compile_crush_to_casm};
use crush_vm::bytecode::{self, OperandKind, operand_kind};
use crush_vm::{assemble, disassemble};
use quote::ToTokens;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::visit::Visit;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/crush-lang-sdk sits two levels below the repository root")
        .to_path_buf()
}

fn parse(path: &str) -> syn::File {
    let path = repo_root().join(path);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    syn::parse_file(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

// ── CVM1 ────────────────────────────────────────────────────────────────────

/// `pub const NAME: u8` values in `bytecode.rs` that are not opcodes.
fn is_format_constant(name: &str) -> bool {
    matches!(
        name,
        "VERSION"
            | "MIN_VERSION"
            | "VERSION_NO_KIND_TABLE"
            | "VERSION_KIND_TABLE"
            | "KIND_TABLE_FORMAT_JSON"
            | "KIND_TABLE_FORMAT_JSON_VERSIONED"
    )
}

const NOT_AN_OPCODE: &str = "If it isn't an opcode, add it to `is_format_constant` in this test.";

/// The value of the `u8` constant `name`: a literal, or another constant.
fn u8_const(consts: &BTreeMap<String, syn::Expr>, name: &str) -> u8 {
    let value = match consts.get(name) {
        Some(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(n),
            ..
        })) => n.base10_parse().ok(),
        Some(syn::Expr::Path(p)) => p
            .path
            .get_ident()
            .map(|target| u8_const(consts, &target.to_string())),
        _ => None,
    };
    value.unwrap_or_else(|| panic!("bytecode.rs: can't read the value of `{name}`"))
}

/// Every opcode with its byte and operand layout, plus the format constants.
fn cvm1() -> WireSurface {
    let mut consts: BTreeMap<String, syn::Expr> = BTreeMap::new();
    for item in parse("crates/crush-vm/src/bytecode.rs").items {
        let syn::Item::Const(c) = item else { continue };
        if c.ty.to_token_stream().to_string() != "u8" {
            continue;
        }
        let name = c.ident.to_string();
        assert!(
            !c.attrs.iter().any(|a| a.path().is_ident("cfg")),
            "bytecode.rs: `{name}` is behind a #[cfg]; the format can't depend on a feature"
        );
        consts.insert(name, *c.expr);
    }

    let mut entries = vec![(
        "cvm1::format::MAGIC".to_owned(),
        String::from_utf8_lossy(bytecode::MAGIC).into_owned(),
    )];
    let mut named: BTreeMap<u8, &str> = BTreeMap::new();
    for name in consts.keys() {
        let byte = u8_const(&consts, name);
        if is_format_constant(name) {
            entries.push((format!("cvm1::format::{name}"), byte.to_string()));
            continue;
        }
        let operand = operand_kind(byte).unwrap_or_else(|| {
            panic!("bytecode.rs: `{name}` (0x{byte:02X}) has no `operand_kind`, so no VM can step over it. \
                 {NOT_AN_OPCODE}")
        });
        if let Some(other) = named.insert(byte, name) {
            panic!("bytecode.rs: `{name}` and `{other}` are both 0x{byte:02X}. {NOT_AN_OPCODE}");
        }
        entries.push((
            format!("cvm1::op::{name}"),
            format!("0x{byte:02X} {operand:?}({} bytes)", operand.byte_width()),
        ));
    }
    // The other direction, from the running code: every byte the VM accepts
    // as an instruction has a name above.
    for byte in 0..=u8::MAX {
        assert!(
            operand_kind(byte).is_none() || named.contains_key(&byte),
            "0x{byte:02X} is an instruction but bytecode.rs has no `pub const … : u8` for it"
        );
    }

    entries.extend(operand_bytes());

    let version = format!(
        "CVM1 v{} (reads v{} to v{})",
        bytecode::VERSION,
        bytecode::MIN_VERSION,
        bytecode::VERSION
    );
    WireSurface::new("cvm1", &version, entries)
}

/// The operand bytes of one assembled instruction per operand kind: byte order,
/// and the order of the parts.
fn operand_bytes() -> Vec<(String, String)> {
    let sample = "\
.func main
    PUSH 258
    PUSH_F64 1.5
    LOAD 258
    JMP end
    CAP_CALL \"io.print\" 3
    CALL other
    NEW_ARRAY 258
    MAKE_CLOSURE other 4 5
    CALL_MEMBER \"name\" 6
    PUSH_STR \"last\"
end:
    RET
.func other
    RET
";
    let code = assemble(sample, Some(&["io.print"]), None)
        .unwrap_or_else(|e| panic!("the operand sample doesn't assemble: {e:?}"))
        .code;
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut at = 0;
    while at < code.len() {
        let kind = operand_kind(code[at]).expect("an opcode");
        let end = at + 1 + kind.byte_width();
        let bytes: Vec<String> = code[at + 1..end]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        seen.insert(format!("{kind:?}"), bytes.join(" "));
        at = end;
    }
    for kind in (0..=u8::MAX).filter_map(operand_kind) {
        assert!(
            seen.contains_key(&format!("{kind:?}")),
            "the sample in `operand_bytes` has no instruction with a {kind:?} operand; add one"
        );
    }
    seen.remove(&format!("{:?}", OperandKind::None));
    seen.into_iter()
        .map(|(kind, bytes)| (format!("cvm1::operand::{kind}"), bytes))
        .collect()
}

// ── CASM ────────────────────────────────────────────────────────────────────

/// Every instruction name `casm_to_vm` lowers, with the fields it reads and
/// the assembly it becomes, plus the format version.
fn casm() -> WireSurface {
    let file = parse("crates/crush-lang-sdk/src/compile.rs");
    let mut finder = LoweringMatch::default();
    let mut lowering_fn = String::new();
    for item in &file.items {
        if let syn::Item::Fn(f) = item
            && f.sig.ident == "casm_to_vm_named"
        {
            finder.visit_block(&f.block);
            lowering_fn = squeezed(&f.block);
        }
    }
    let [lowering] = &finder.found[..] else {
        panic!(
            "compile.rs: expected one `let op = match instr.op.as_str()` in `casm_to_vm_named`, \
             found {}; teach this test the new shape",
            finder.found.len()
        );
    };

    refuse_lowering_outside(&lowering_fn.replace(&squeezed(*lowering), ""));

    let mut entries = vec![(
        "casm::format::CASM_VERSION".to_owned(),
        casm::CASM_VERSION.to_owned(),
    )];
    let prober = Prober::new();
    assert!(
        !prober.knows("no_such_instruction"),
        "`knows` can't tell an unknown instruction: it looks for {UNKNOWN:?} in the error of \
         `casm_to_vm`; was that reworded?"
    );
    for (i, arm) in lowering.arms.iter().enumerate() {
        let shown = arm.pat.to_token_stream();
        assert!(
            arm.guard.is_none() && arm.attrs.is_empty(),
            "compile.rs: the arm `{shown}` has a guard or an attribute, which this test can't read"
        );
        let Some(names) = arm_names(&arm.pat) else {
            // The fallback must refuse. If it ever handed over to another
            // lowering, the names handled there would be missing here.
            let refuses = matches!(&*arm.body, syn::Expr::Macro(m)
                if m.mac.path.segments.last().is_some_and(|s| s.ident == "bail"));
            assert!(
                refuses && i + 1 == lowering.arms.len(),
                "compile.rs: the arm `{shown}` is neither names nor a final `bail!`"
            );
            continue;
        };
        let fields = fields_read(&arm.body);
        for name in names {
            assert!(
                prober.knows(&name),
                "casm: `{name}` has an arm in `casm_to_vm` but running it is refused"
            );
            entries.push((format!("casm::op::{name}"), prober.observe(&name, &fields)));
        }
    }
    entries.extend(prober.sample_program());
    WireSurface::new("casm", &format!("CASM {}", casm::CASM_VERSION), entries)
}

/// What `casm_to_vm_named` does with instructions outside its `match`, token for
/// token: skip a GPU kernel, collect the jump targets, walk the body, read the
/// source line, label the end.
const AROUND_THE_MATCH: [&str; 5] = [
    r#"if func.body.iter().any(|i|i.op.starts_with("ptx_")){continue;}"#,
    r#"for instr in func.body.iter(){if(instr.op=="jmp"||instr.op=="jmp_if"||instr.op=="jmp_if_not"||instr.op=="enter_try")&&let Some(target)=instr.args.get("target")"#,
    "for(i,instr)in func.body.iter().enumerate(){",
    "line_src.push(instr.meta",
    "target_labels.get(&func.body.len())",
];

/// Panics when code around the `match` handles instructions in a way that isn't
/// in the list above: a name accepted there would be missing from the table.
fn refuse_lowering_outside(text: &str) {
    const WHAT_TO_DO: &str = "An instruction belongs in the `match`, where this test sees it. \
         If this lowers none, update `AROUND_THE_MATCH`.";
    let mut rest = text.to_owned();
    for known in AROUND_THE_MATCH {
        assert_eq!(
            rest.matches(known).count(),
            1,
            "compile.rs: `casm_to_vm_named` no longer has `{known}` once. {WHAT_TO_DO}"
        );
        rest = rest.replace(known, " ");
    }
    for word in ["instr", ".op", ".args", ".body", "continue", "lines.pop("] {
        if let Some(at) = rest.find(word) {
            panic!(
                "compile.rs: `casm_to_vm_named` handles instructions outside its `match`: `{}`. \
                 {WHAT_TO_DO}",
                around(&rest, at)
            );
        }
    }
}

/// A short piece of `text` at byte `at`, for a message.
fn around(text: &str, at: usize) -> String {
    let (from, to) = (at.saturating_sub(20), text.len().min(at + 60));
    String::from_utf8_lossy(&text.as_bytes()[from..to]).into_owned()
}

/// Finds `let op = match instr.op.as_str() { … }`.
#[derive(Default)]
struct LoweringMatch<'ast> {
    found: Vec<&'ast syn::ExprMatch>,
}

impl<'ast> Visit<'ast> for LoweringMatch<'ast> {
    fn visit_local(&mut self, local: &'ast syn::Local) {
        if let syn::Pat::Ident(name) = &local.pat
            && name.ident == "op"
            && let Some(init) = &local.init
            && let syn::Expr::Match(m) = &*init.expr
            && squeezed(&m.expr) == "instr.op.as_str()"
        {
            self.found.push(m);
        }
        syn::visit::visit_local(self, local);
    }
}

/// The tokens (so no comments) with whitespace only between two words.
fn squeezed(node: &impl ToTokens) -> String {
    let mut out = String::new();
    for part in node.to_token_stream().to_string().split_whitespace() {
        if out.ends_with(in_word) && part.starts_with(in_word) {
            out.push(' ');
        }
        out += part;
    }
    out
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The string literals of `"a"` or `"a" | "b"`; `None` for anything else.
fn arm_names(pat: &syn::Pat) -> Option<Vec<String>> {
    match pat {
        syn::Pat::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(vec![s.value()]),
        syn::Pat::Or(or) => {
            let names: Option<Vec<_>> = or.cases.iter().map(arm_names).collect();
            names.map(|n| n.concat())
        }
        _ => None,
    }
}

/// The JSON fields an arm reads, each with the type it asks for: every
/// `instr.args["f"]` and `instr.args.get("f")`, and the next `.as_…()`.
/// Panics when the arm hands `instr` or its arguments to other code, which could
/// read a field this can't see.
fn fields_read(body: &syn::Expr) -> BTreeMap<String, String> {
    let text = squeezed(body);
    for outside in ["func", "program"] {
        for (at, _) in text.match_indices(outside) {
            let (before, rest) = (&text[..at], &text[at + outside.len()..]);
            assert!(
                before.ends_with(in_word)
                    || rest.starts_with(in_word)
                    || before.ends_with("construct_asm("),
                "compile.rs: an arm looks at more than its own instruction, so this test can't \
                 see what it depends on: `{}`",
                around(&text, at)
            );
        }
    }
    let mut fields = BTreeMap::new();
    for (at, _) in text.match_indices("instr") {
        let (before, rest) = (&text[..at], &text[at + "instr".len()..]);
        if before.ends_with(in_word) || rest.starts_with(in_word) {
            continue; // part of a longer name
        }
        if rest.starts_with(".op") || before.ends_with("serde_json::to_string(&") {
            continue; // the name itself, or every argument passed on as JSON
        }
        let Some(rest) = rest
            .strip_prefix(".args[\"")
            .or_else(|| rest.strip_prefix(".args.get(\""))
        else {
            panic!(
                "compile.rs: an arm hands the instruction to other code, so this test can't \
                 see which fields it reads: `{}`",
                around(&text, at)
            );
        };
        let (field, rest) = rest.split_once('"').expect("a closed string literal");
        // `.as_u64()` or `Value::as_u64`. `get("a").or_else(|| instr.args.get("b"))`
        // has one for both.
        let ty: String = match rest.find("as_") {
            Some(at) if rest[..at].ends_with(['.', ':']) => rest[at + "as_".len()..]
                .chars()
                .take_while(|c| in_word(*c))
                .collect(),
            _ => panic!("compile.rs: can't tell the type of the field `{field}`"),
        };
        if let Some(other) = fields.insert(field.to_owned(), ty.clone()) {
            assert_eq!(other, ty, "compile.rs: `{field}` is read as two types");
        }
    }
    fields
}

/// What `casm_to_vm` says to a name it doesn't know.
const UNKNOWN: &str = "Unsupported CVM1 opcode";

fn instruction(op: &str, args: Value) -> casm::Instruction {
    casm::Instruction {
        op: op.to_owned(),
        lang: None,
        meta: None,
        args,
    }
}

fn function(params: &[&str], body: Vec<casm::Instruction>) -> casm::Function {
    casm::Function {
        params: params.iter().map(|p| (*p).to_owned()).collect(),
        locals: vec![],
        type_hints: None,
        body,
    }
}

/// Lowers sample programs with the real `casm_to_vm`.
struct Prober {
    /// Declares the Kinds `Probe` and `Started`, and no function or capability.
    program: casm::Program,
}

impl Prober {
    fn new() -> Self {
        let mut program = compile_crush_to_casm(
            "struct Probe { a: int }\n\
             @kind(construct: ctor(init))\n\
             struct Started { n: int }\n\
             impl Started { fn init(self, n) { self.n = n } }\n\
             fn main() { }\n",
        )
        .expect("the probe program compiles");
        for kind in ["Probe", "Started"] {
            assert!(
                program.kind_table().is_some_and(|m| m.kind(kind).is_some()),
                "the probe program has no Kind `{kind}`"
            );
        }
        program.functions.clear();
        program.manifest.permissions.clear();
        Self { program }
    }

    /// The assembly of `name` with `args`, or why it was refused.
    fn lower(&self, name: &str, args: Map<String, Value>) -> Result<String, String> {
        let ret = || instruction("ret", json!({}));
        let mut program = self.program.clone();
        program.functions.insert(
            "main".to_owned(),
            function(&[], vec![instruction(name, Value::Object(args)), ret()]),
        );
        // After `main` in name order, so it is cut off below.
        program
            .functions
            .insert("probe_fn".to_owned(), function(&[], vec![ret()]));
        let vm = casm_to_vm(&program).map_err(|e| format!("{e:#}"))?;
        let text = disassemble(&vm);

        let lines: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.starts_with(".func main"))
            .skip(1)
            .take_while(|l| !l.starts_with(".func"))
            .map(str::trim)
            .collect();
        let end = lines
            .iter()
            .rposition(|l| *l == "RET")
            .unwrap_or_else(|| panic!("no RET after `{name}` in:\n{text}"));
        // A label's number is a byte offset: keep only that there is one.
        let shown: Vec<String> = lines[..end]
            .iter()
            .filter(|l| !l.ends_with(':'))
            .map(|l| match l.rsplit_once(" L") {
                Some((op, n)) if n.bytes().all(|b| b.is_ascii_digit()) => format!("{op} <target>"),
                _ => (*l).to_owned(),
            })
            .collect();
        let mut row = shown.join("; ");
        if !vm.manifest.permissions.is_empty() {
            // The capabilities it declares.
            row += &format!(" {:?}", vm.manifest.permissions);
        }
        Ok(row)
    }

    /// One program for what a single instruction can't show, a row per function.
    fn sample_program(&self) -> Vec<(String, String)> {
        let functions = json!({
            // Slots: parameters, first use, reuse, a cell.
            "locals": [["a", "b"], [
                ["load", {"name": "b"}], ["store", {"name": "c"}], ["load", {"name": "a"}],
                ["load", {"name": "c"}], ["store_cell", {"name": "d"}],
                ["load_cell", {"name": "d"}], ["ret", {}]]],
            // Labels: forward, back, two to one place, one past the end.
            "jumps": [[], [
                ["enter_try", {"target": 6}], ["push_bool", {"value": true}],
                ["jmp_if_not", {"target": 5}], ["push_bool", {"value": false}],
                ["jmp_if", {"target": 1}], ["exit_try", {}], ["jmp", {"target": 7}]]],
            // A void capability: its POP goes, or a null stands in for its value.
            "void": [["x"], [
                ["push_str", {"value": "a"}], ["cap_call", {"name": "io.print", "argc": 1}],
                ["pop", {}], ["push_str", {"value": "b"}],
                ["call", {"function": "io.print", "argc": 1}], ["store", {"name": "x"}],
                ["cap_call", {"name": "no.such", "argc": 0}], ["pop", {}], ["ret", {}]]],
            "calls": [[], [
                ["make_closure", {"function": "locals", "arity": 2, "ncap": 1}],
                ["call_value", {"argc": 1}], ["call", {"function": "locals", "argc": 2}],
                ["ret", {}]]],
            // `Started` is built by a function, `Probe` isn't.
            "kinds": [[], [
                ["construct", {"kind": "Started", "argc": 1}], ["new_struct", {"name": "Started"}],
                ["construct", {"kind": "Probe", "argc": 1}], ["new_struct", {"name": "Probe"}],
                ["new_obj", {"kind": "Started"}], ["ret", {}]]],
            "foreign": [[], [["exec_lang", {"lang": "python", "code": "a = \"b\\n\""}], ["ret", {}]]],
            // Left out of the host program.
            "gpu_kernel": [[], [["ptx_barrier", {}], ["ret", {}]]],
        });
        let mut program = self.program.clone();
        program.manifest.permissions.push("no.declared".to_owned());
        let functions = functions.as_object().expect("an object");
        for (name, f) in functions {
            let params: Vec<&str> = f[0]
                .as_array()
                .expect("parameters")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let body = f[1].as_array().expect("a body").iter();
            let body = body.map(|i| instruction(i[0].as_str().expect("a name"), i[1].clone()));
            program
                .functions
                .insert(name.clone(), function(&params, body.collect()));
        }
        let vm = casm_to_vm(&program).unwrap_or_else(|e| {
            panic!(
                "casm: `sample_program` no longer lowers: {e:#}\nIf an instruction it uses was \
                 renamed or removed on purpose, change it there too, then record the change."
            )
        });
        let text = disassemble(&vm);

        let mut rows = vec![(
            "casm::sample::capabilities".to_owned(),
            vm.manifest.permissions.join(", "),
        )];
        for name in functions.keys() {
            let row = match vm.manifest.functions.get(name) {
                None => "left out".to_owned(),
                Some(entry) => {
                    // Labels count from the start of the function, so that a
                    // change in one function moves only its own row.
                    let label = |word: &str| {
                        let at: usize =
                            word.strip_prefix('L')?.trim_end_matches(':').parse().ok()?;
                        let colon = if word.ends_with(':') { ":" } else { "" };
                        Some(format!("L+{}{colon}", at.checked_sub(entry.entry)?))
                    };
                    let is_header = |l: &&str| {
                        let mut words = l.split_whitespace();
                        words.next() == Some(".func") && words.next() == Some(name)
                    };
                    let mut lines = text.lines().skip_while(|l| !is_header(l));
                    assert!(lines.next().is_some(), "no `.func {name}` in:\n{text}");
                    let body: Vec<String> = lines
                        .take_while(|l| !l.starts_with(".func"))
                        // The end label of the function before this one.
                        .skip_while(|l| l.ends_with(':'))
                        .map(|l| {
                            let (op, last) = l.trim().rsplit_once(' ').unwrap_or(("", l.trim()));
                            let last = label(last).unwrap_or(last.to_owned());
                            format!("{op} {last}").trim().to_owned()
                        })
                        .collect();
                    format!("arity {:?}: {}", entry.arity, body.join("; "))
                }
            };
            rows.push((format!("casm::sample::{name}"), row));
        }
        rows
    }

    /// Whether the lowering handles `name` at all (a missing field is fine).
    fn knows(&self, name: &str) -> bool {
        !matches!(self.lower(name, Map::new()), Err(e) if e.contains(UNKNOWN))
    }

    /// What `name` becomes with every field, with strings that name nothing in
    /// the program, with only the fields it needs, and with other values.
    fn observe(&self, name: &str, fields: &BTreeMap<String, String>) -> String {
        let sample = |field: &str, ty: &str, known: bool| match ty {
            "i64" => json!(-7),
            "u64" if field == "target" => json!(1),
            // Different per field, so that two swapped fields show.
            "u64" => json!(2 + fields.keys().position(|f| f == field).unwrap_or(0)),
            "f64" => json!(1.5),
            "bool" => json!(true),
            "str" if !known => json!(format!("no_{field}")),
            "str" => match field {
                "function" => json!("probe_fn"),
                "name" | "kind" => json!("Probe"),
                "type" => json!("int"),
                "lang" => json!("python"),
                _ => json!(format!("a_{field}")),
            },
            other => panic!("casm: `{name}` reads `{field}` with as_{other}; give it a sample"),
        };
        let args = |only: &BTreeSet<&str>, known: bool| -> Map<String, Value> {
            fields
                .iter()
                .filter(|(f, _)| only.contains(f.as_str()))
                .map(|(f, ty)| (f.clone(), sample(f, ty, known)))
                .collect()
        };
        let all: BTreeSet<&str> = fields.keys().map(String::as_str).collect();
        let full = self.lower(name, args(&all, true)).unwrap_or_else(|e| {
            panic!(
                "casm: `{name}` refused its sample {:?}: {e}\nIf that is intended, give the field \
                 a fitting sample in `observe`.",
                args(&all, true)
            )
        });

        let subsets = (0..1u32 << all.len()).map(|bits| -> BTreeSet<&str> {
            let chosen = all.iter().enumerate();
            chosen
                .filter(|(i, _)| bits & (1 << i) != 0)
                .map(|(_, f)| *f)
                .collect()
        });
        let accepted: Vec<BTreeSet<&str>> = subsets
            .filter(|s| self.lower(name, args(s, true)).is_ok())
            .collect();
        // The smallest sets that are accepted: `{field}` or `{name}`, say.
        let enough: Vec<&BTreeSet<&str>> = accepted
            .iter()
            .filter(|s| !accepted.iter().any(|t| t.is_subset(s) && t != *s))
            .collect();
        let show = |s: &BTreeSet<&str>| s.iter().copied().collect::<Vec<_>>().join("+");

        let typed: Vec<String> = fields.iter().map(|(f, ty)| format!("{f}: {ty}")).collect();
        let mut row = format!("{{{}}}", typed.join(", "));
        if enough.iter().all(|s| !s.is_empty()) {
            let sets: Vec<String> = enough.iter().map(|s| show(s)).collect();
            row += &format!(" needs {}", sets.join(" or "));
        }
        row += &format!(" => {full}");
        let mut other = |label: String, args| match self.lower(name, args) {
            Ok(text) if text != full => row += &format!(" | {label} => {text}"),
            _ => {}
        };
        other("unknown names".to_owned(), args(&all, false));
        for s in enough {
            let label = if s.is_empty() {
                "no fields".to_owned()
            } else {
                format!("only {}", show(s))
            };
            other(format!("{label}, unknown names"), args(s, false));
            other(label, args(s, true));
        }
        // Values an encoding could lose: a sign, a high byte, a digit, a quote.
        for (field, ty) in fields {
            let values = match ty.as_str() {
                "i64" => vec![json!(0), json!(i64::MAX)],
                "u64" if field != "target" => vec![json!(300)],
                "f64" => vec![json!(0.1), json!(1e300)],
                "bool" => vec![json!(false)],
                "str" => vec![json!(" _\"é\\\n ")],
                _ => vec![],
            };
            for value in values {
                let mut args = args(&all, true);
                let label = format!("{field}={value}");
                args.insert(field.clone(), value);
                let text = self.lower(name, args).unwrap_or("refused".to_owned());
                row += &format!(" | {label} => {text}");
            }
        }
        row
    }
}

// ── The check ───────────────────────────────────────────────────────────────

fn snapshot_path(dir: &Path, surface: &dyn Surface) -> PathBuf {
    dir.join(format!("{}.snapshot.json", surface.name()))
}

const HOW_TO_RECORD: &str = "\
If this is intended, say why and commit `api-drift/` with the change:

  API_DRIFT_NOTE=\"CRUSH-123: what changed, and what it means for existing programs\" \\
    cargo test -p crush-lang-sdk --test instruction_set_ledger";

const AFTER_A_CONFLICT: &str = "\
If this comes from a merge conflict, take main's copy and record again:\n  \
git checkout origin/main -- api-drift";

/// `Err(what is wrong)` unless the table equals its committed snapshot and the
/// ledger's newest line for it records that snapshot with a note.
///
/// Stricter than `api_drift_ledger::check`, which also passes a table that
/// matches *any* earlier line (so undoing a recorded change needs no note) and
/// one recorded with an empty note.
fn check(dir: &Path, surface: &dyn Surface) -> Result<(), String> {
    let name = surface.name();
    let now = surface.snapshot();
    let path = snapshot_path(dir, surface);

    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("`{name}`: no snapshot at {}: {e}", path.display()))?;
    let old = api_drift::parse_snapshot_file(&text)
        .map_err(|e| format!("`{name}`: {}: {e}\n{AFTER_A_CONFLICT}", path.display()))?;

    let new = api_drift::render_snapshot_file(name, &now);
    let breaks = drift(&ApiSnapshot::new(&old.version, old.items), &now);
    if !breaks.is_empty() {
        let mut msg = format!("`{name}` changed and api-drift/ledger.jsonl has no note for it:\n");
        for b in &breaks {
            msg += &format!("  [{:?}] {}\n", b.severity, describe(b));
        }
        if old.version == now.version {
            msg += &format!(
                "The format version did not change with it: still {}.\n",
                now.version
            );
        }
        return Err(msg.trim_end().to_owned());
    }

    if old.version != now.version {
        return Err(format!(
            "`{name}`: the snapshot is labelled {:?}, but the format is {:?}",
            old.version, now.version
        ));
    }

    let entries = read_entries(dir).map_err(|e| format!("{e}\n{AFTER_A_CONFLICT}"))?;
    match entries.iter().rfind(|e| e.surface == name) {
        Some(e) if e.to != new.content_hash => Err(format!(
            "`{name}`: the snapshot was edited without a ledger line (the newest one records another table)."
        )),
        Some(e) if e.note.trim().is_empty() => Err(format!(
            "`{name}`: the newest ledger line has an empty note."
        )),
        Some(_) => Ok(()),
        None => Err(format!("`{name}`: no ledger line.")),
    }
}

fn drift(old: &ApiSnapshot, new: &ApiSnapshot) -> Vec<ClassifiedBreak> {
    api_drift::classify::classify_diff(&api_drift::diff::diff_snapshots(old, new))
}

fn describe(b: &ClassifiedBreak) -> String {
    match (&b.old_sig, &b.new_sig) {
        (Some(old), Some(new)) => format!("changed {}: {old} -> {new}", b.path),
        (None, Some(new)) => format!("added {}: {new}", b.path),
        (Some(old), None) => format!("removed {}: {old}", b.path),
        (None, None) => b.path.clone(),
    }
}

#[test]
fn instruction_sets_match_the_ledger() {
    let dir = repo_root().join("api-drift");
    let surfaces = [cvm1(), casm()];
    if let Ok(note) = std::env::var("API_DRIFT_NOTE") {
        assert!(
            !note.trim().is_empty(),
            "API_DRIFT_NOTE is empty: say what changed and why"
        );
        for s in &surfaces {
            if check(&dir, s).is_err() {
                record(&dir, s, note.trim(), "", "")
                    .unwrap_or_else(|e| panic!("`{}`: {e}\n{AFTER_A_CONFLICT}", s.name()));
            }
        }
    }
    let failures: Vec<String> = surfaces
        .iter()
        .filter_map(|s| check(&dir, s).err())
        .collect();
    assert!(
        failures.is_empty(),
        "\n\n{}\n\n{HOW_TO_RECORD}\n",
        failures.join("\n\n")
    );
}
