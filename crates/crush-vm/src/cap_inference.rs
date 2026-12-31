//! Which host capabilities a compiled program can ask for (CRUSH-170).
//!
//! Read off the CVM1 bytecode, so it sees exactly the names the VM will
//! gate on at run time, after every lowering: `CAP_CALL` names (every
//! `fs.cat(…)`, `io.print(…)`, and every builtin the compiler turns into a
//! capability call), `EXEC_LANG` → `polyglot.<lang>` (same gate name the
//! VM checks), and the AI / DOM opcodes → `ai_native.<kind>` /
//! `dom_native.<kind>`.
//!
//! Only code reachable from the entry function counts, so a dependency's
//! functions the program never calls don't add their capabilities.
//! Reachability follows `CALL` and treats any function whose name is pushed
//! as a string constant as reachable too, because `SPAWN` takes its target
//! name from the stack. A spawn target computed at run time (built by
//! concatenation, say) is missed; that is the one way this can under-report.
//! Capability names themselves are always constants in CVM1 (`CAP_CALL`
//! takes a const-pool index), so there are no dynamic capability names.
//!
//! COSM (K1.4): `CALL_MEMBER` / `CONSTRUCT` name a member or a Kind, never a
//! capability (their operand is [`OperandKind::Member`]). The functions they
//! reach are chosen at run time through the Kind, and printing a Record can
//! run its `str` hook, so every function the kind table names (methods,
//! statics, trait defaults, constructors, hooks) is treated as reachable — a
//! safe over-approximation.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::bytecode::{self, OperandKind, Program};

#[derive(Default)]
struct FnFacts {
    caps: BTreeSet<String>,
    calls: Vec<String>,
    strings: Vec<String>,
}

/// Every capability name `program` can request from the VM, from the code
/// reachable from its entry function (`manifest.entry`, else `main`; the
/// whole program if neither exists). Errors on bytecode it cannot decode.
pub fn capabilities_used(program: &Program) -> Result<BTreeSet<String>, String> {
    Ok(walk(program, Roots::Entry)?
        .into_values()
        .flatten()
        .collect())
}

/// [`capabilities_used`], grouped by the package that owns the code making
/// each request (per-dependency limits, stage 2): the key is the package id
/// from the program's COSM `fn_packages` (`pkg:<name>`, `dir:<label>`), or
/// `None` for the root package, which also owns code before the first
/// function. A request is attributed to the function whose code holds it, so
/// a root closure that a dependency calls counts for the root. Packages
/// whose reachable code requests nothing are left out.
pub fn capabilities_used_by_package(
    program: &Program,
) -> Result<BTreeMap<Option<String>, BTreeSet<String>>, String> {
    Ok(group_by_package(program, walk(program, Roots::Entry)?))
}

/// Like [`capabilities_used_by_package`], starting from `roots` (see
/// [`capabilities_used_from_roots`]).
pub fn capabilities_used_by_package_from_roots<'a>(
    program: &Program,
    roots: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<Option<String>, BTreeSet<String>>, String> {
    Ok(group_by_package(
        program,
        walk(program, Roots::Named(roots.into_iter().collect()))?,
    ))
}

fn group_by_package(
    program: &Program,
    by_fn: BTreeMap<Option<String>, BTreeSet<String>>,
) -> BTreeMap<Option<String>, BTreeSet<String>> {
    let owners: HashMap<&str, &str> = program
        .cosm
        .iter()
        .flat_map(|m| &m.fn_packages)
        .map(|(f, p)| (f.as_str(), p.as_str()))
        .collect();
    let mut out: BTreeMap<Option<String>, BTreeSet<String>> = BTreeMap::new();
    for (func, caps) in by_fn {
        if caps.is_empty() {
            continue;
        }
        let package = func
            .as_deref()
            .and_then(|f| owners.get(f))
            .map(|p| p.to_string());
        out.entry(package).or_default().extend(caps);
    }
    out
}

/// The capability names each reachable function's own code requests (see
/// [`capabilities_used`] for what counts as reachable). `None` is the code
/// before the first function. Every reachable function has an entry, empty
/// when it requests nothing.
pub fn capabilities_used_by_function(
    program: &Program,
) -> Result<BTreeMap<Option<String>, BTreeSet<String>>, String> {
    walk(program, Roots::Entry)
}

/// Like [`capabilities_used`], but the walk starts at the named functions
/// instead of the entry: a static check of a package, where each of its own
/// functions is an entry point (a library's `pub fn`s) whether or not
/// anything calls it. The prologue and the kind table are roots as always; a
/// name the program has no function for is ignored.
pub fn capabilities_used_from_roots<'a>(
    program: &Program,
    roots: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>, String> {
    Ok(walk(program, Roots::Named(roots.into_iter().collect()))?
        .into_values()
        .flatten()
        .collect())
}

/// Where the reachability walk starts, besides the prologue and kind table.
enum Roots<'a> {
    Entry,
    Named(Vec<&'a str>),
}

fn walk(
    program: &Program,
    roots: Roots<'_>,
) -> Result<BTreeMap<Option<String>, BTreeSet<String>>, String> {
    let code = &program.code;
    let mut starts: Vec<(usize, &str)> = program
        .manifest
        .functions
        .iter()
        .map(|(name, f)| (f.entry, name.as_str()))
        .collect();
    starts.sort();
    let owner = |offset: usize| -> Option<&str> {
        match starts.partition_point(|(entry, _)| *entry <= offset) {
            0 => None,
            i => Some(starts[i - 1].1),
        }
    };
    let constant = |at: usize| -> Result<&str, String> {
        let idx = u16::from_be_bytes([code[at], code[at + 1]]) as usize;
        program
            .consts
            .get(idx)
            .map(String::as_str)
            .ok_or_else(|| format!("constant {idx} out of range at byte {}", at - 1))
    };

    // `None` = code before the first function (a prologue), always run.
    let mut facts: BTreeMap<Option<&str>, FnFacts> = BTreeMap::new();
    let mut ip = 0;
    while ip < code.len() {
        let op = code[ip];
        let kind = bytecode::operand_kind(op)
            .ok_or_else(|| format!("unknown opcode 0x{op:02x} at byte {ip}"))?;
        let next = ip + 1 + kind.byte_width();
        if next > code.len() {
            return Err(format!("truncated instruction at byte {ip}"));
        }
        let f = facts.entry(owner(ip)).or_default();
        match kind {
            OperandKind::Cap => {
                f.caps.insert(constant(ip + 1)?.to_string());
            }
            // A closure's function is reachable as soon as the closure is made.
            OperandKind::Func | OperandKind::Closure => f.calls.push(constant(ip + 1)?.to_string()),
            OperandKind::Str => {
                let text = constant(ip + 1)?;
                if op == bytecode::PUSH_STR {
                    f.strings.push(text.to_string());
                } else if op == bytecode::EXEC_LANG {
                    let lang = serde_json::from_str::<serde_json::Value>(text)
                        .ok()
                        .and_then(|spec| spec.get("lang")?.as_str().map(str::to_string))
                        .unwrap_or_else(|| "?".to_string());
                    f.caps.insert(crate::scheduler::polyglot_gate_name(&lang));
                } else if let Some(kind) = bytecode::ai_native_kind_for_opcode(op) {
                    f.caps.insert(format!("ai_native.{kind}"));
                } else if let Some(kind) = bytecode::dom_native_kind_for_opcode(op) {
                    f.caps.insert(format!("dom_native.{kind}"));
                }
            }
            _ => {}
        }
        ip = next;
    }

    let functions: HashSet<&str> = starts.iter().map(|(_, name)| *name).collect();
    let entry = program.manifest.entry.as_deref().unwrap_or("main");
    let mut todo: Vec<Option<&str>> = vec![None];
    match roots {
        Roots::Entry if functions.contains(entry) => todo.push(Some(entry)),
        Roots::Entry => todo.extend(functions.iter().map(|name| Some(*name))),
        Roots::Named(names) => todo.extend(
            names
                .iter()
                .filter_map(|name| functions.get(name))
                .map(|name| Some(*name)),
        ),
    }
    // Everything a Kind can run (see the module docs).
    if let Some(module) = program.kind_table() {
        for name in kind_table_functions(module) {
            if let Some(name) = functions.get(name.as_str()) {
                todo.push(Some(*name));
            }
        }
    }
    let mut seen: HashSet<Option<&str>> = HashSet::new();
    let mut used: BTreeMap<Option<String>, BTreeSet<String>> = BTreeMap::new();
    while let Some(func) = todo.pop() {
        if !seen.insert(func) {
            continue;
        }
        let Some(f) = facts.get(&func) else { continue };
        used.entry(func.map(str::to_string))
            .or_default()
            .extend(f.caps.iter().cloned());
        for name in f.calls.iter().chain(&f.strings) {
            if let Some(name) = functions.get(name.as_str()) {
                todo.push(Some(*name));
            }
        }
    }
    Ok(used)
}

/// Every function a kind table names: method, static and accessor members,
/// conformance impl tables, interface defaults, constructors and hooks.
fn kind_table_functions(module: &crush_cosm::CosmModule) -> Vec<String> {
    use crush_cosm::{Construct, HookImpl, Member, StaticValue};
    let mut out = Vec::new();
    let member = |m: &crush_cosm::MemberDecl, out: &mut Vec<String>| match &m.member {
        Member::Method { func, .. }
        | Member::Static {
            value: StaticValue::Fn(func),
        } => out.push(func.to_string()),
        Member::Accessor { get, set } => out.extend(get.iter().chain(set).map(|f| f.to_string())),
        _ => {}
    };
    for k in &module.kinds {
        for m in k
            .members
            .iter()
            .chain(k.conforms.iter().flat_map(|c| &c.members))
        {
            member(m, &mut out);
        }
        match &k.construct {
            Construct::Literal => {}
            Construct::Ctor { func } => out.push(func.to_string()),
            Construct::JsNew { ctor_fn } => out.push(ctor_fn.to_string()),
            Construct::PyNewInit { new_fn, init_fn } => {
                out.extend(new_fn.iter().chain(init_fn).map(|f| f.to_string()))
            }
        }
        let h = &k.hooks;
        let hooks = [
            &h.missing, &h.set, &h.call, &h.iter, &h.eq, &h.hash, &h.cmp, &h.str, &h.repr, &h.clone,
        ];
        let all = hooks
            .into_iter()
            .flatten()
            .chain(h.op.values())
            .chain(h.op_reflected.values());
        out.extend(all.filter_map(|hook| match hook {
            HookImpl::Fn(f) => Some(f.to_string()),
            _ => None,
        }));
    }
    for i in &module.interfaces {
        out.extend(
            i.members
                .iter()
                .filter_map(|m| m.default.as_ref().map(|f| f.to_string())),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{capabilities_used, capabilities_used_from_roots};
    use crate::assembler::assemble;

    fn used(asm: &str) -> Vec<String> {
        let program = assemble(asm, None, None).expect("assemble");
        capabilities_used(&program)
            .expect("decode")
            .into_iter()
            .collect()
    }

    #[test]
    fn collects_cap_calls_from_reachable_functions_only() {
        let asm = r#"
.func main
    PUSH_STR "x"
    CAP_CALL "io.print" 1
    CALL helper
    HALT
.func helper
    PUSH_STR "a.txt"
    CAP_CALL "fs.cat" 1
    RET
.func unused
    CAP_CALL "net.http_get" 0
    RET
"#;
        assert_eq!(used(asm), ["fs.cat", "io.print"]);
    }

    #[test]
    fn a_named_root_is_walked_though_nothing_calls_it() {
        let asm = r#"
.func main
    PUSH_STR "x"
    CAP_CALL "io.print" 1
    HALT
.func uncalled
    CAP_CALL "net.http_get" 0
    RET
.func other
    CAP_CALL "time.now" 0
    RET
"#;
        assert_eq!(used(asm), ["io.print"]);
        let program = assemble(asm, None, None).expect("assemble");
        let rooted: Vec<String> = capabilities_used_from_roots(&program, ["uncalled", "absent"])
            .expect("decode")
            .into_iter()
            .collect();
        // Only the named roots: the entry is not implied.
        assert_eq!(rooted, ["net.http_get"]);
    }

    #[test]
    fn a_function_named_by_a_string_constant_counts_as_reachable() {
        // SPAWN pops its target's name, so a pushed name may be a spawn.
        let asm = r#"
.func main
    PUSH_STR "worker"
    SPAWN 0
    HALT
.func worker
    CAP_CALL "time.now" 0
    RET
"#;
        assert_eq!(used(asm), ["time.now"]);
    }

    #[test]
    fn exec_lang_maps_to_the_gate_the_vm_checks() {
        let asm = r#"
.func main
    EXEC_LANG "{\"lang\":\"py\",\"code\":\"print(1)\",\"var_count\":0}"
    EXEC_LANG "{\"lang\":\"cobol\",\"code\":\"\",\"var_count\":0}"
    HALT
"#;
        assert_eq!(used(asm), ["polyglot.cobol", "polyglot.python"]);
    }

    /// COSM K1.4: a member or Kind name is not a capability, and what a
    /// method uses is found even though `CALL_MEMBER` picks it at run time.
    #[test]
    fn member_and_kind_names_are_not_capabilities() {
        use crush_cosm::{CosmModule, KindDecl, MemberDecl};
        let asm = r#"
.func main
    CONSTRUCT "P" 0
    CALL_MEMBER "shout" 0
    POP
    PUSH 1
    CONSTRUCT "Q" 1
    HALT
.func P::shout 1
    STORE 0
    PUSH_STR "hi"
    CAP_CALL "io.print" 1
    PUSH_NULL
    RET
.func Q::init 2
    STORE 0
    STORE 1
    PUSH_STR "t"
    CAP_CALL "fs.cat" 1
    RET
.func unused
    PUSH_STR "x"
    CAP_CALL "net.fetch" 1
    RET
"#;
        let mut program = assemble(asm, None, None).expect("assemble");
        let mut p = KindDecl::crush("P");
        p.members.push(MemberDecl::method("shout", "P::shout"));
        let mut q = KindDecl::crush("Q");
        q.construct = crush_cosm::Construct::Ctor {
            func: "Q::init".into(),
        };
        program.cosm = Some(CosmModule {
            fn_packages: Default::default(),
            kinds: vec![p, q],
            interfaces: Vec::new(),
        });
        let used: Vec<String> = capabilities_used(&program)
            .expect("decode")
            .into_iter()
            .collect();
        assert_eq!(used, ["fs.cat", "io.print"]);
    }
}
