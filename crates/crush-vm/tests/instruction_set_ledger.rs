//! The CVM1 opcode table and the CASM instruction set are file formats: a
//! compiled `.cvm1` or `.casm` outlives the build that wrote it. This test
//! holds both, with their format versions, against a committed snapshot and
//! fails when either moves without a note in `api-drift/ledger.jsonl`
//! (CRUSH-804).
//!
//! **If this test fails** and the change is intended, record why:
//!
//! ```text
//! API_DRIFT_NOTE="CRUSH-123: what changed, and what it means for existing programs" \
//!     cargo test -p crush-vm --test instruction_set_ledger
//! ```
//!
//! and commit `api-drift/` with the change. What a change does to the format
//! version is ruled in `docs/planning/RELEASE-1.0-CRITERIA.md` §4.5.
//!
//! The tables are read from the source that defines them, not from a list kept
//! here: a hand-typed list passes when someone adds an instruction and forgets
//! the list. Where the reader meets code it does not understand it panics, so
//! a refactor can't silently empty the table.
//!
//! Not covered: what an instruction *does*, and the `.cvms` mnemonics.

use api_drift::{ApiSnapshot, ClassifiedBreak, Surface, WireSurface};
use api_drift_ledger::{read_entries, record};
use crush_vm::bytecode::{self, operand_kind};
use quote::ToTokens;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use syn::visit::Visit;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/crush-vm sits two levels below the repository root")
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
    ["VERSION", "MIN_VERSION", "KIND_TABLE_FORMAT"]
        .iter()
        .any(|p| name.starts_with(p))
}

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
    let consts: BTreeMap<String, syn::Expr> = parse("crates/crush-vm/src/bytecode.rs")
        .items
        .into_iter()
        .filter_map(|item| match item {
            syn::Item::Const(c) if c.ty.to_token_stream().to_string() == "u8" => {
                Some((c.ident.to_string(), *c.expr))
            }
            _ => None,
        })
        .collect();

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
            panic!("bytecode.rs: `{name}` (0x{byte:02X}) has no `operand_kind`, so no VM can step over it")
        });
        if let Some(other) = named.insert(byte, name) {
            panic!("bytecode.rs: `{name}` and `{other}` are both 0x{byte:02X}");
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

    let version = format!(
        "CVM1 v{} (reads v{} to v{})",
        bytecode::VERSION,
        bytecode::MIN_VERSION,
        bytecode::VERSION
    );
    WireSurface::new("cvm1", &version, entries)
}

// ── CASM ────────────────────────────────────────────────────────────────────

/// Every instruction name `Instruction::to_opcode` decodes, with the `OpCode`
/// it becomes and the JSON fields it reads, plus the format version.
fn casm() -> WireSurface {
    let file = parse("crates/casm/src/lib.rs");
    let mut variants: BTreeMap<String, String> = BTreeMap::new();
    let mut to_opcode = None;
    for item in &file.items {
        match item {
            syn::Item::Enum(e) if e.ident == "OpCode" => {
                for v in &e.variants {
                    let payload = v.fields.to_token_stream().to_string().replace(' ', "");
                    variants.insert(v.ident.to_string(), payload);
                }
            }
            syn::Item::Impl(i) => {
                for f in &i.items {
                    if let syn::ImplItem::Fn(f) = f
                        && f.sig.ident == "to_opcode"
                    {
                        to_opcode = Some(&f.block);
                    }
                }
            }
            _ => {}
        }
    }
    let to_opcode = to_opcode.expect("casm: no `to_opcode`");
    let [syn::Stmt::Expr(syn::Expr::Match(decode), None)] = &to_opcode.stmts[..] else {
        panic!("casm: `to_opcode` is no longer one `match`; teach this test its new shape");
    };

    let mut entries = vec![(
        "casm::format::CASM_VERSION".to_owned(),
        casm::CASM_VERSION.to_owned(),
    )];
    let mut undecoded = variants.clone();
    for arm in &decode.arms {
        let mut reads = Reads::default();
        reads.visit_expr(&arm.body);
        let Some(names) = arm_names(&arm.pat) else {
            // The fallback must refuse. If it ever hands over to another
            // decoder, the names decoded there would be missing here.
            let body = arm.body.to_token_stream().to_string();
            assert!(
                reads.opcodes.is_empty() && body.contains("UnknownOpcode"),
                "casm: can't read the `to_opcode` arm `{}`",
                arm.pat.to_token_stream()
            );
            continue;
        };
        let [opcode] = &reads.opcodes[..] else {
            panic!(
                "casm: the arm for {names:?} builds {:?}, not one opcode",
                reads.opcodes
            );
        };
        undecoded.remove(opcode);
        let payload = &variants[opcode];
        reads.fields.sort();
        let sig = format!("{opcode}{payload} <- {{{}}}", reads.fields.join(", "));
        for name in names {
            assert!(
                decodes(&name),
                "casm: `{name}` is in `to_opcode` but doesn't decode"
            );
            entries.push((format!("casm::op::{name}"), sig.clone()));
        }
    }
    for (variant, payload) in undecoded {
        entries.push((
            format!("casm::OpCode::{variant}"),
            format!("{variant}{payload}, which no instruction name decodes to"),
        ));
    }
    WireSurface::new("casm", &format!("CASM {}", casm::CASM_VERSION), entries)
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

/// Whether the real decoder knows `name` (a missing field is fine).
fn decodes(name: &str) -> bool {
    let instruction = casm::Instruction {
        op: name.to_owned(),
        lang: None,
        meta: None,
        args: serde_json::json!({}),
    };
    !matches!(instruction.to_opcode(), Err(e) if format!("{e:?}").contains("UnknownOpcode"))
}

/// What one `to_opcode` arm builds and which JSON fields it reads.
#[derive(Default)]
struct Reads {
    opcodes: Vec<String>,
    fields: Vec<String>,
}

impl<'ast> Visit<'ast> for Reads {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let [first, second] = &path.segments.iter().collect::<Vec<_>>()[..]
            && first.ident == "OpCode"
        {
            self.opcodes.push(second.ident.to_string());
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        // Walk `self.args.get("n").and_then(…).unwrap_or(0)` from the outside in.
        let (mut field, mut default) = (None, None);
        let mut at = call;
        loop {
            match (at.method.to_string().as_str(), at.args.first()) {
                ("require_field", Some(name)) => field = Some((name, "")),
                ("get", Some(name)) => field = Some((name, "?")),
                ("unwrap_or", Some(value)) => default = Some(value),
                ("clone", None) if at.receiver.to_token_stream().to_string() == "self . args" => {
                    self.fields.push("every field".to_owned());
                }
                _ => {}
            }
            match &*at.receiver {
                syn::Expr::MethodCall(inner) => at = inner,
                _ => break,
            }
        }
        let Some((name, optional)) = field else {
            return syn::visit::visit_expr_method_call(self, call);
        };
        let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(name),
            ..
        }) = name
        else {
            panic!(
                "casm: a field name that isn't a literal: `{}`",
                call.to_token_stream()
            );
        };
        // The JSON type is the `as_…` accessor used on the value.
        let text = call.to_token_stream().to_string();
        let ty = text
            .split(". as_")
            .nth(1)
            .and_then(|t| t.split(' ').next())
            .unwrap_or("value");
        let default = default.map_or(String::new(), |d| format!(" = {}", d.to_token_stream()));
        self.fields
            .push(format!("{}{optional}: {ty}{default}", name.value()));
    }
}

// ── The check ───────────────────────────────────────────────────────────────

fn snapshot_path(dir: &Path, surface: &dyn Surface) -> PathBuf {
    dir.join(format!("{}.snapshot.json", surface.name()))
}

const HOW_TO_RECORD: &str = "\
If this is intended, say why and commit `api-drift/` with the change:

  API_DRIFT_NOTE=\"CRUSH-123: what changed, and what it means for existing programs\" \\
    cargo test -p crush-vm --test instruction_set_ledger";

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
        .map_err(|e| format!("`{name}`: {}: {e}", path.display()))?;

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

    let entries = read_entries(dir).map_err(|e| e.to_string())?;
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
                record(&dir, s, note.trim(), "", "").unwrap_or_else(|e| panic!("{e}"));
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
