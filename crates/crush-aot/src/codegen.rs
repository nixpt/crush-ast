//! CASM → Rust source code generator.

use std::collections::HashMap;

/// Transpile a CASM program to Rust source code.
///
/// Fails with [`crate::UnsupportedOps`] if any instruction has no Rust
/// translation.
pub fn gen_rust_source(program: &casm::Program) -> Result<String, crate::UnsupportedOps> {
    crate::refuse_cosm(program, "Rust")?;
    crate::refuse_green_task(program, "Rust")?;
    crate::refuse_host_ops(program, "Rust")?;
    crate::method_support::check_rust_result(program)?;
    let mut out = String::new();

    emit_header(&mut out);
    if crate::method_support::used(program) {
        crate::method_support::emit_rust(&mut out);
    }
    emit_runtime_value(&mut out);
    emit_helpers(&mut out);
    if uses_js_core(program) {
        emit_js_core(&mut out);
    }
    if program.functions.values().flat_map(|f| &f.body).any(|i| {
        i.op == "cap_call" && i.args.get("name").and_then(|v| v.as_str()) == Some("rust.debug")
    }) {
        emit_rust_debug(&mut out);
    }
    emit_ai_stub(&mut out);
    emit_dom_stub(&mut out);

    let mut unsupported = Vec::new();
    // Name order, not `HashMap` order: the same program must give the same
    // source in every process, or the AOT build cache (keyed on it) misses.
    for (name, func) in sorted_functions(program) {
        emit_function(&mut out, name, func, program, &mut unsupported);
    }
    if !unsupported.is_empty() {
        return Err(crate::UnsupportedOps {
            backend: "Rust",
            ops: unsupported,
        });
    }

    emit_entry_point(&mut out);
    Ok(out)
}

/// `program`'s functions in name order.
pub(crate) fn sorted_functions(program: &casm::Program) -> Vec<(&String, &casm::Function)> {
    let mut functions: Vec<_> = program.functions.iter().collect();
    functions.sort_unstable_by(|a, b| a.0.cmp(b.0));
    functions
}

/// Whether the program calls a `js.*` capability that runs crush-vm's
/// `js_core` (embedded only then: it is ~500 lines for rustc to compile).
fn uses_js_core(program: &casm::Program) -> bool {
    program.functions.values().flat_map(|f| &f.body).any(|i| {
        i.op == "cap_call"
            && i.args
                .get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| {
                    matches!(
                        n,
                        "js.add"
                            | "js.truthy"
                            | "js.loose_eq"
                            | "js.strict_eq"
                            | "js.length"
                            | "js.format"
                    )
                })
    })
}

/// The JS runtime: crush-vm's `js_core.rs` verbatim (the VM runs the same
/// code), plus the conversions between it and `RuntimeValue`.
fn emit_js_core(out: &mut String) {
    out.push_str("#[allow(dead_code)]\nmod js_core {\n");
    out.push_str(crush_vm::js_ops::JS_CORE_SRC);
    out.push_str(r#"}

/// A value as JS sees it (mirrors crush-vm `js_ops::owned_node`).
fn js_node(v: &RuntimeValue, expand: usize) -> js_core::JsNode<'static> {
    use js_core::JsNode;
    match v {
        RuntimeValue::Null => JsNode::Null,
        RuntimeValue::Bool(b) => JsNode::Bool(*b),
        RuntimeValue::Int(i) => JsNode::Int(*i),
        RuntimeValue::Float(f) => JsNode::Float(*f),
        RuntimeValue::String(s) => JsNode::Str(std::borrow::Cow::Owned(s.clone())),
        RuntimeValue::Array(a) => {
            let items = a.borrow();
            JsNode::Array {
                id: Rc::as_ptr(a) as *const () as usize,
                len: items.len(),
                items: (expand > 0).then(|| items.iter().take(js_core::ITEMS).map(|x| js_node(x, expand - 1)).collect()),
            }
        }
        RuntimeValue::Object(m) => {
            let entries = m.borrow();
            JsNode::Object {
                id: Rc::as_ptr(m) as *const () as usize,
                len: entries.len(),
                entries: (expand > 0).then(|| entries.iter().map(|(k, x)| (k.clone(), js_node(x, expand - 1))).collect()),
            }
        }
    }
}

fn js_fail(e: String) -> ! {
    if e == "arithmetic overflow" { arith_overflow() }
    eprintln!("crush(aot): not supported: {e}");
    std::process::exit(1);
}

fn js_add(a: &RuntimeValue, b: &RuntimeValue) -> RuntimeValue {
    if let (RuntimeValue::String(x), RuntimeValue::String(y)) = (a, b) {
        return RuntimeValue::String(format!("{x}{y}"));
    }
    match js_core::add(&js_node(a, 0), &js_node(b, 0)) {
        Ok(js_core::JsNode::Int(i)) => RuntimeValue::Int(i),
        Ok(js_core::JsNode::Float(f)) => RuntimeValue::Float(f),
        Ok(js_core::JsNode::Str(s)) => RuntimeValue::String(s.into_owned()),
        Ok(_) => RuntimeValue::Null,
        Err(e) => js_fail(e),
    }
}

fn js_loose_eq(a: &RuntimeValue, b: &RuntimeValue) -> RuntimeValue {
    match js_core::loose_eq(&js_node(a, 0), &js_node(b, 0)) {
        Ok(r) => RuntimeValue::Bool(r),
        Err(e) => js_fail(e),
    }
}

fn js_strict_eq(a: &RuntimeValue, b: &RuntimeValue) -> RuntimeValue {
    match js_core::strict_eq(&js_node(a, 0), &js_node(b, 0)) {
        Ok(r) => RuntimeValue::Bool(r),
        Err(e) => js_fail(e),
    }
}

fn js_length(v: &RuntimeValue) -> RuntimeValue {
    match v {
        RuntimeValue::Array(a) => RuntimeValue::Int(a.borrow().len() as i64),
        RuntimeValue::String(s) => RuntimeValue::Int(js_core::js_len(s) as i64),
        other => index_receiver_loud("array or string", other),
    }
}

fn js_format(args: &[RuntimeValue]) -> RuntimeValue {
    let nodes: Vec<js_core::JsNode> = args.iter().map(|a| js_node(a, js_core::EXPAND)).collect();
    match js_core::format(&nodes) {
        Ok(s) => RuntimeValue::String(s),
        Err(e) => js_fail(e),
    }
}

"#);
}

/// Embed the same std-only kernel used by the VM. Only value access differs.
fn emit_rust_debug(out: &mut String) {
    out.push_str("#[allow(dead_code)]\nmod rust_debug_core {\n");
    out.push_str(crush_vm::rust_debug::CORE_SOURCE);
    out.push_str(r#"}
impl rust_debug_core::View for RuntimeValue {
    fn atom(&self) -> rust_debug_core::Atom<'_> {
        use rust_debug_core::Atom;
        match self {
            Self::Null => Atom::Unit, Self::Bool(v) => Atom::Bool(*v),
            Self::Int(v) => Atom::Int(*v), Self::Float(v) => Atom::Float(*v),
            Self::String(v) => Atom::Text(v), Self::Array(v) => Atom::Seq(Rc::as_ptr(v) as usize),
            _ => Atom::Other,
        }
    }
    fn with_items<R>(&self, visit: impl FnOnce(&[Self]) -> Result<R, rust_debug_core::Error>) -> Result<R, rust_debug_core::Error> {
        match self {
            Self::Array(v) => visit(&v.try_borrow().map_err(|_| rust_debug_core::Error::Borrow)?),
            _ => Err(rust_debug_core::Error::Mismatch),
        }
    }
}
fn rust_debug(value: &RuntimeValue, descriptor: &RuntimeValue) -> RuntimeValue {
    let result = match descriptor {
        RuntimeValue::String(d) => rust_debug_core::descriptor(d).and_then(|ty| rust_debug_core::format(value, &ty)),
        _ => Err(rust_debug_core::Error::Descriptor),
    };
    match result {
        Ok(s) => RuntimeValue::String(s),
        Err(e) => { eprintln!("crush(aot): {e}"); std::process::exit(1); }
    }
}
"#);
}

// ── Header ──────────────────────────────────────────────────────────────────

fn emit_header(out: &mut String) {
    out.push_str(
        r#"// Generated by crush-aot. Do not edit.
// CASM → Rust transpiled stack machine.
#![allow(non_snake_case, unused_mut, unused_assignments, clippy::all)]
use std::collections::HashMap;
use std::rc::Rc;
use std::cell::RefCell;

"#,
    );
}

// ── RuntimeValue ────────────────────────────────────────────────────────────

fn emit_runtime_value(out: &mut String) {
    out.push_str(
        r#"#[derive(Debug, Clone)]
pub enum RuntimeValue {
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
    String(String),
    Array(std::rc::Rc<std::cell::RefCell<Vec<RuntimeValue>>>),
    Object(std::rc::Rc<std::cell::RefCell<OrdMap>>),
}

impl std::fmt::Display for RuntimeValue {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            RuntimeValue::Int(i) => write!(f, "{}", i),
            RuntimeValue::Float(n) => write!(f, "{}", crush_float_to_text(*n)),
            RuntimeValue::Bool(b) => write!(f, "{}", b),
            RuntimeValue::Null => write!(f, "null"),
            RuntimeValue::String(s) => write!(f, "{}", s),
            RuntimeValue::Array(arr) => {{
                let a = arr.borrow();
                write!(f, "[")?;
                for (i, v) in a.iter().enumerate() {{
                    if i > 0 {{ write!(f, ", ")?; }}
                    write!(f, "{}", v)?;
                }}
                write!(f, "]")
            }}
            RuntimeValue::Object(obj) => {{
                let o = obj.borrow();
                write!(f, "{{")?;
                for (i, (k, v)) in o.iter().enumerate() {{
                    if i > 0 {{ write!(f, ", ")?; }}
                    write!(f, "{}: {}", k, v)?;
                }}
                write!(f, "}}")
            }}
        }
    }
}

impl PartialEq for RuntimeValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (RuntimeValue::Int(a), RuntimeValue::Int(b)) => a == b,
            (RuntimeValue::Float(a), RuntimeValue::Float(b)) => a == b,
            (RuntimeValue::Bool(a), RuntimeValue::Bool(b)) => a == b,
            (RuntimeValue::Null, RuntimeValue::Null) => true,
            (RuntimeValue::String(a), RuntimeValue::String(b)) => a == b,
            (RuntimeValue::Array(a), RuntimeValue::Array(b)) => *a.borrow() == *b.borrow(),
            (RuntimeValue::Object(a), RuntimeValue::Object(b)) => *a.borrow() == *b.borrow(),
            _ => false,
        }
    }
}

"#,
    );
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn emit_helpers(out: &mut String) {
    out.push_str(r#"// Each call frame owns an isolated operand stack (an expression statement's
// `pop` on an empty frame must never reach the caller's values), but the
// buffers are recycled through a per-thread pool so a call does not hit the
// allocator.
thread_local! {
    static __STACK_POOL: RefCell<Vec<Vec<RuntimeValue>>> = const { RefCell::new(Vec::new()) };
}
#[inline(always)]
fn __stack_take() -> Vec<RuntimeValue> {
    __STACK_POOL
        .with(|p| p.borrow_mut().pop())
        .unwrap_or_else(|| Vec::with_capacity(64))
}
#[inline(always)]
fn __stack_give(mut s: Vec<RuntimeValue>) {
    s.clear();
    __STACK_POOL.with(|p| {
        let mut p = p.borrow_mut();
        if p.len() < 256 { p.push(s); }
    });
}
/// Move a call's `argc` arguments off the caller's stack into the callee's,
/// in order, padded or trimmed to `nparams` exactly like the old `&[args]`
/// calling convention (missing arguments are `null`, extra ones dropped).
#[inline(always)]
fn __take_args(caller: &mut Vec<RuntimeValue>, argc: usize, nparams: usize, stack: &mut Vec<RuntimeValue>) {
    let have = caller.len().min(argc);
    let base = caller.len() - have;
    for _ in have..argc { stack.push(RuntimeValue::Null); }
    stack.extend(caller.drain(base..));
    if stack.len() > nparams { stack.truncate(nparams); }
    while stack.len() < nparams { stack.push(RuntimeValue::Null); }
}

#[inline(always)]
fn truthy(v: &RuntimeValue) -> bool {
    // Canonical rule, same as every backend (CRUSH-134): null, false, 0,
    // 0.0, "" and empty collections are falsy.
    match v {
        RuntimeValue::Bool(b) => *b,
        RuntimeValue::Int(i) => *i != 0,
        RuntimeValue::Float(f) => *f != 0.0,
        RuntimeValue::Null => false,
        RuntimeValue::String(s) => !s.is_empty(),
        RuntimeValue::Array(a) => !a.borrow().is_empty(),
        RuntimeValue::Object(o) => !o.borrow().is_empty(),
    }
}

#[inline(always)]
fn pop2(stack: &mut Vec<RuntimeValue>) -> (RuntimeValue, RuntimeValue) {
    let b = stack.pop().unwrap_or(RuntimeValue::Null);
    let a = stack.pop().unwrap_or(RuntimeValue::Null);
    (a, b)
}

/// `conv.text` — mirrors crush-vm `num_text::text_as` / `float_text`.
fn conv_text(v: &RuntimeValue, style: &RuntimeValue) -> RuntimeValue {
    let js = match style { RuntimeValue::String(s) if s == "js" => true, RuntimeValue::String(s) if s == "rust" => false, _ => { eprintln!("crush(aot): conv.text style must be \"js\" or \"rust\""); std::process::exit(1) } };
    RuntimeValue::String(match v {
        RuntimeValue::String(s) => s.clone(),
        RuntimeValue::Float(f) => {
            let f = *f;
            if f.is_nan() { "NaN".to_string() }
            else if f.is_infinite() { match (js, f > 0.0) { (true, true) => "Infinity", (true, false) => "-Infinity", (false, true) => "inf", (false, false) => "-inf" }.to_string() }
            else if js && f != 0.0 && !(1e-6..1e21).contains(&f.abs()) {
                let e = format!("{f:e}"); let (m, x) = e.split_once('e').unwrap();
                if x.starts_with('-') { format!("{m}e{x}") } else { format!("{m}e+{x}") }
            } else { format!("{f}") }
        }
        other => other.to_string(),
    })
}

/// `seq.slice` — mirrors crush-vm `seq::slice_indices` (CPython slice.indices).
fn seq_slice(t: RuntimeValue, a: RuntimeValue, b: RuntimeValue, st: RuntimeValue) -> RuntimeValue {
    let opt = |v: &RuntimeValue| match v { RuntimeValue::Int(i) => Some(*i), RuntimeValue::Null => None, _ => { eprintln!("crush(aot): slice bounds must be int or null"); std::process::exit(1) } };
    let step = opt(&st).unwrap_or(1);
    if step == 0 { eprintln!("crush(aot): slice step cannot be zero"); std::process::exit(1); }
    let (start, stop) = (opt(&a), opt(&b));
    let idx = |len: i64| -> Vec<i64> {
        let norm = |v: i64, lo: i64, hi: i64| { let v = if v < 0 { v + len } else { v }; v.clamp(lo, hi) };
        let (s, e) = if step > 0 { (start.map_or(0, |v| norm(v, 0, len)), stop.map_or(len, |v| norm(v, 0, len))) }
                     else { (start.map_or(len - 1, |v| norm(v, -1, len - 1)), stop.map_or(-1, |v| norm(v, -1, len - 1))) };
        let mut out = Vec::new(); let mut i = s;
        while (step > 0 && i < e) || (step < 0 && i > e) { out.push(i); i += step; }
        out
    };
    match t {
        RuntimeValue::String(s) => { let cs: Vec<char> = s.chars().collect(); RuntimeValue::String(idx(cs.len() as i64).into_iter().map(|i| cs[i as usize]).collect()) }
        RuntimeValue::Array(a) => { let a = a.borrow(); RuntimeValue::Array(std::rc::Rc::new(std::cell::RefCell::new(idx(a.len() as i64).into_iter().map(|i| a[i as usize].clone()).collect()))) }
        _ => { eprintln!("crush(aot): can only slice a string or array"); std::process::exit(1) }
    }
}

/// Insertion-ordered string map (Python dicts / JS objects iterate in
/// insertion order; crush-vm's Value::Map is an IndexMap). Emitted programs
/// are built with plain rustc, so no indexmap crate here.
#[derive(Debug, Clone, Default)]
pub struct OrdMap {
    entries: Vec<(String, RuntimeValue)>,
    /// A struct of a sealed Kind (COSM K1.4): its name and declared fields.
    sealed: Option<(&'static str, &'static [&'static str])>,
}
impl OrdMap {
    pub fn new() -> Self { Self::default() }
    pub fn with_capacity(n: usize) -> Self { Self { entries: Vec::with_capacity(n), sealed: None } }
    pub fn sealed(kind: &'static str, fields: &'static [&'static str]) -> Self { Self { entries: Vec::new(), sealed: Some((kind, fields)) } }
    pub fn get(&self, k: &str) -> Option<&RuntimeValue> { self.entries.iter().find(|(key, _)| key == k).map(|(_, v)| v) }
    pub fn insert(&mut self, k: String, v: RuntimeValue) {
        if let Some((kind, fields)) = self.sealed {
            if !fields.contains(&k.as_str()) {
                let list = if fields.is_empty() { "none".to_string() } else { fields.join(", ") };
                eprintln!("crush(aot): `{kind}` is sealed: it has no field `{k}` (fields: {list})");
                std::process::exit(1);
            }
        }
        match self.entries.iter_mut().find(|(key, _)| *key == k) { Some(e) => e.1 = v, None => self.entries.push((k, v)) }
    }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
    pub fn keys(&self) -> impl Iterator<Item = &String> { self.entries.iter().map(|(k, _)| k) }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &RuntimeValue)> { self.entries.iter().map(|(k, v)| (k, v)) }
}
impl PartialEq for OrdMap {
    // Like a HashMap / IndexMap: equal contents, order-insensitive.
    fn eq(&self, o: &Self) -> bool { self.len() == o.len() && self.iter().all(|(k, v)| o.get(k) == Some(v)) }
}

fn map_index(m: &OrdMap, k: &RuntimeValue) -> RuntimeValue {
    match k {
        RuntimeValue::String(s) => m.get(s).cloned().unwrap_or_else(|| { eprintln!("crush(aot): key not found in map"); std::process::exit(1) }),
        _ => { eprintln!("crush(aot): map keys must be strings"); std::process::exit(1) }
    }
}
fn map_index_set(m: &mut OrdMap, k: RuntimeValue, v: RuntimeValue) {
    match k {
        RuntimeValue::String(s) => m.insert(s, v),
        _ => { eprintln!("crush(aot): map keys must be strings"); std::process::exit(1) }
    }
}

/// CRUSH-347: the presence probe behind `has_key(m, k)`. Loud on a non-string
/// key, like `map_index`/`map_index_set`.
fn map_has_key(m: &OrdMap, k: &RuntimeValue) -> bool {
    match k {
        RuntimeValue::String(s) => m.get(s).is_some(),
        _ => { eprintln!("crush(aot): map keys must be strings"); std::process::exit(1) }
    }
}

/// CRUSH-347: the tolerant read behind `map_get(m, k, default)` — the value
/// when `k` is present (even when that value is null), else `default`. Loud
/// on a non-string key, like `map_index`/`map_index_set`.
fn map_get_or(m: &OrdMap, k: &RuntimeValue, default: RuntimeValue) -> RuntimeValue {
    match k {
        RuntimeValue::String(s) => m.get(s).cloned().unwrap_or(default),
        _ => { eprintln!("crush(aot): map keys must be strings"); std::process::exit(1) }
    }
}

/// CRUSH-zorro-26: the `type_name` the VM's errors use (`Value::type_name`).
pub fn value_type_name(v: &RuntimeValue) -> &'static str {
    match v {
        RuntimeValue::Null => "null",
        RuntimeValue::Bool(_) => "bool",
        RuntimeValue::Int(_) => "int",
        RuntimeValue::Float(_) => "float",
        RuntimeValue::String(_) => "str",
        RuntimeValue::Array(_) => "array",
        RuntimeValue::Object(_) => "map",
    }
}

/// CRUSH-zorro-26: the VM's array-index contract, loud — `need_array_index` +
/// `wrap_index` mirrored from the scheduler: an Int is required, the valid
/// range is `-len..len` (negatives wrap), anything else is the VM's bounds
/// error. Never a silent null where the VM errors.
pub fn arr_index(idx: &RuntimeValue, len: usize) -> usize {
    let i = match idx {
        RuntimeValue::Int(i) => *i,
        other => {
            eprintln!("crush(aot): array index must be int, got {}", value_type_name(other));
            std::process::exit(1)
        }
    };
    let ilen = len as i64;
    let wrapped = if i < 0 { ilen + i } else { i };
    if wrapped >= 0 && wrapped < ilen {
        wrapped as usize
    } else {
        eprintln!("crush(aot): array index out of range: {} (len {})", i, len);
        std::process::exit(1)
    }
}

/// CRUSH-zorro-26: loud receiver refusal for the index ops, mirroring the
/// VM's `expected array, map, or string, got T` (ARR_GET) and
/// `expected array, got T` (ARR_SET) type errors.
pub fn index_receiver_loud(expected: &str, got: &RuntimeValue) -> ! {
    eprintln!(
        "crush(aot): type error: expected {}, got {}",
        expected,
        value_type_name(got)
    );
    std::process::exit(1)
}

fn arith_overflow() -> ! {
    eprintln!("crush(aot): arithmetic overflow");
    std::process::exit(1);
}

// CRUSH-zorro-54: a read of a local that has no value yet fails, as on the VM.
#[cold]
fn uninit_load(name: &str) -> ! {
    eprintln!("crush(aot): load from uninitialised slot `{name}`");
    std::process::exit(1);
}

fn conv_chr_value(value: RuntimeValue) -> RuntimeValue {
    let codepoint = match value {
        RuntimeValue::Int(value) => value,
        other => {
            eprintln!("crush(aot): conv.chr expects int, got {other:?}");
            std::process::exit(1);
        }
    };
    let character = match u32::try_from(codepoint).ok().and_then(char::from_u32) {
        Some(character) => character,
        None => {
            eprintln!("crush(aot): conv.chr received an invalid Unicode codepoint");
            std::process::exit(1);
        }
    };
    RuntimeValue::String(character.to_string())
}

fn conv_ord_value(value: RuntimeValue) -> RuntimeValue {
    let text = match value {
        RuntimeValue::String(text) => text,
        other => {
            eprintln!("crush(aot): conv.ord expects string, got {other:?}");
            std::process::exit(1);
        }
    };
    let mut chars = text.chars();
    let character = match (chars.next(), chars.next()) {
        (Some(character), None) => character,
        (None, _) => {
            eprintln!("crush(aot): conv.ord expects one Unicode character, got an empty string");
            std::process::exit(1);
        }
        (Some(_), Some(_)) => {
            eprintln!("crush(aot): conv.ord expects one Unicode character, got multiple");
            std::process::exit(1);
        }
    };
    RuntimeValue::Int(character as i64)
}

fn arith_type_error(a: &RuntimeValue, b: &RuntimeValue) -> ! {
    eprintln!("crush(aot): type error: arithmetic on non-numeric operands ({:?}, {:?})", a, b);
    std::process::exit(1);
}

// #425 (ruling H1): bitwise ops take Int operands only; a shift count outside
// 0..=63 or a left shift that loses bits is an overflow; right shift is
// arithmetic. Same rules as crush_vm::arithmetic::int_bitwise.
fn bitwise(stack: &mut Vec<RuntimeValue>, op: u8) {
    let (a, b) = pop2(stack);
    let (x, y) = match (&a, &b) {
        (RuntimeValue::Int(x), RuntimeValue::Int(y)) => (*x, *y),
        _ => {
            eprintln!("crush(aot): type error: bitwise op on non-int operands ({:?}, {:?})", a, b);
            std::process::exit(1);
        }
    };
    let r = match op {
        0 => x & y,
        1 => x | y,
        2 => x ^ y,
        _ => {
            let n = match u32::try_from(y) { Ok(n) if n < 64 => n, _ => arith_overflow() };
            if op == 4 { x >> n } else { let r = x << n; if r >> n != x { arith_overflow() } r }
        }
    };
    stack.push(RuntimeValue::Int(r));
}

fn bitnot(stack: &mut Vec<RuntimeValue>) {
    match stack.pop().unwrap_or(RuntimeValue::Null) {
        RuntimeValue::Int(x) => stack.push(RuntimeValue::Int(!x)),
        v => {
            eprintln!("crush(aot): type error: bitwise op on a non-int operand ({:?})", v);
            std::process::exit(1);
        }
    }
}

#[inline(always)]
fn bin_arith(stack: &mut Vec<RuntimeValue>, iop: fn(i64,i64)->RuntimeValue, fop: fn(f64,f64)->f64) {
    let (a, b) = pop2(stack);
    let r = match (&a, &b) {
        (RuntimeValue::Int(x), RuntimeValue::Int(y)) => iop(*x, *y),
        (RuntimeValue::Float(x), RuntimeValue::Float(y)) => RuntimeValue::Float(fop(*x, *y)),
        (RuntimeValue::Int(x), RuntimeValue::Float(y)) => RuntimeValue::Float(fop(*x as f64, *y)),
        (RuntimeValue::Float(x), RuntimeValue::Int(y)) => RuntimeValue::Float(fop(*x, *y as f64)),
        // A non-numeric operand used to fall through to `RuntimeValue::Null` — SILENTLY. The
        // interpreter raises a TypeError on the same source, so an AOT-compiled binary and
        // `crush-run` returned different answers with no error from either. Crash instead.
        // (String `+` is handled by bin_add before this is ever reached; anything landing here
        // is a genuine type error.)
        _ => arith_type_error(&a, &b),
    };
    stack.push(r);
}

/// `+` — numeric addition, or string concatenation when EITHER side is a string.
///
/// MUST match crush-vm's scheduler.rs and portable_vm.rs exactly. These are separate
/// implementations of the same language, and any divergence is a silent miscompile.
#[inline(always)]
fn bin_add(stack: &mut Vec<RuntimeValue>) {
    let is_str = |v: &RuntimeValue| matches!(v, RuntimeValue::String(_));
    let n = stack.len();
    let mixed = n >= 2 && (is_str(&stack[n - 1]) || is_str(&stack[n - 2]));
    let arrays = n >= 2 && matches!((&stack[n - 2], &stack[n - 1]), (RuntimeValue::Array(_), RuntimeValue::Array(_)));
    if mixed {
        let (a, b) = pop2(stack);
        stack.push(RuntimeValue::String(format!("{}{}", as_text(&a), as_text(&b))));
    } else if arrays {
        // Array concatenation: a new array, neither operand changes (#75, CRUSH-135).
        if let (RuntimeValue::Array(x), RuntimeValue::Array(y)) = pop2(stack) {
            let mut out = x.borrow().clone();
            out.extend(y.borrow().iter().cloned());
            stack.push(RuntimeValue::Array(std::rc::Rc::new(std::cell::RefCell::new(out))));
        }
    } else {
        bin_arith(stack, |a, b| a.checked_add(b).map(RuntimeValue::Int).unwrap_or_else(|| arith_overflow()), |a, b| a + b);
    }
}

fn as_text(v: &RuntimeValue) -> String {
    match v {
        RuntimeValue::String(s) => s.clone(),
        RuntimeValue::Int(i) => i.to_string(),
        RuntimeValue::Float(f) => crush_float_to_text(*f),
        RuntimeValue::Bool(b) => b.to_string(),
        RuntimeValue::Null => "null".to_string(),
        // Arrays/objects: the Display impl, which renders like the VM (`[a, b]`).
        other => other.to_string(),
    }
}

fn div_zero() -> ! {
    eprintln!("crush(aot): division by zero");
    std::process::exit(1);
}

fn div_zero_f() -> ! {
    eprintln!("crush(aot): division by zero");
    std::process::exit(1);
}

fn cmp_type_error(a: &RuntimeValue, b: &RuntimeValue) -> ! {
    eprintln!("crush(aot): type error: comparison on non-numeric operands ({:?}, {:?})", a, b);
    std::process::exit(1);
}

fn cmp_numeric(a: &RuntimeValue, b: &RuntimeValue, icmp: fn(i64,i64)->bool, fcmp: fn(f64,f64)->bool) -> bool {
    match (a, b) {
        (RuntimeValue::Int(x), RuntimeValue::Int(y)) => icmp(*x, *y),
        (RuntimeValue::Float(x), RuntimeValue::Float(y)) => fcmp(*x, *y),
        (RuntimeValue::Int(x), RuntimeValue::Float(y)) => fcmp(*x as f64, *y),
        (RuntimeValue::Float(x), RuntimeValue::Int(y)) => fcmp(*x, *y as f64),
        _ => unreachable!(),
    }
}

fn is_numeric_rtv(v: &RuntimeValue) -> bool {
    matches!(v, RuntimeValue::Int(_) | RuntimeValue::Float(_))
}

#[inline(always)]
fn bin_cmp_eq_ne(stack: &mut Vec<RuntimeValue>, is_eq: bool) {
    let (a, b) = pop2(stack);
    let r = if is_numeric_rtv(&a) && is_numeric_rtv(&b) {
        if is_eq {
            cmp_numeric(&a, &b, |a, b| a == b, |a, b| a == b)
        } else {
            cmp_numeric(&a, &b, |a, b| a != b, |a, b| a != b)
        }
    } else {
        // eq/ne use RuntimeValue::PartialEq which handles all types correctly:
        // strings, bools, nulls, and cross-type returns false.
        if is_eq { a == b } else { a != b }
    };
    stack.push(RuntimeValue::Bool(r));
}

#[inline(always)]
fn bin_cmp_ordered(stack: &mut Vec<RuntimeValue>, icmp: fn(i64,i64)->bool, fcmp: fn(f64,f64)->bool) {
    let (a, b) = pop2(stack);
    // Two strings order lexicographically by code point (CRUSH-136); fed to
    // the float predicate as (-1|0|1, 0).
    if let (RuntimeValue::String(x), RuntimeValue::String(y)) = (&a, &b) {
        stack.push(RuntimeValue::Bool(fcmp(x.cmp(y) as i8 as f64, 0.0)));
        return;
    }
    // Otherwise lt/gt/le/ge require numeric operands, matching the scheduler.
    if !is_numeric_rtv(&a) || !is_numeric_rtv(&b) {
        cmp_type_error(&a, &b);
    }
    stack.push(RuntimeValue::Bool(cmp_numeric(&a, &b, icmp, fcmp)));
}

#[inline(always)]
fn logic_op(stack: &mut Vec<RuntimeValue>, is_and: bool) {
    let (a, b) = pop2(stack);
    let ta = truthy(&a); let tb = truthy(&b);
    stack.push(RuntimeValue::Bool(if is_and { ta && tb } else { ta || tb }));
}

#[inline(always)]
fn negate(stack: &mut Vec<RuntimeValue>) {
    match stack.pop().unwrap_or(RuntimeValue::Null) {
        RuntimeValue::Int(i) => stack.push(i.checked_neg().map(RuntimeValue::Int).unwrap_or_else(|| arith_overflow())),
        RuntimeValue::Float(f) => stack.push(RuntimeValue::Float(-f)),
        other => {
            eprintln!("crush(aot): type error: negate on non-numeric operand ({:?})", other);
            std::process::exit(1);
        }
    }
}

#[inline(always)]
fn do_not(stack: &mut Vec<RuntimeValue>) {
    let v = !truthy(&stack.pop().unwrap_or(RuntimeValue::Null));
    stack.push(RuntimeValue::Bool(v));
}

#[inline(always)]
fn wrap_index(idx: i64, len: usize) -> Option<usize> {
    let ilen = len as i64;
    let wrapped = if idx < 0 { ilen + idx } else { idx };
    if wrapped >= 0 && wrapped < ilen { Some(wrapped as usize) } else { None }
}

/// Read one line from stdin using the same LF/CRLF stripping and EOF-empty
/// convention as `crush_vm::io_read`.
fn io_read_line() -> String {
    io_read_line_opt().unwrap_or_default()
}

/// `io.read_line`: as `io_read_line`, but `None` (-> null) at EOF, so a blank
/// line and end of input differ (CRUSH-239).
fn io_read_line_opt() -> Option<String> {
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    if std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) == 0 {
        return None;
    }
    while matches!(line.as_bytes().last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    Some(line)
}

/// Single source of truth for the trailing newline that `io.print` must emit.
/// Mirrors `crush_vm::io_print::format_io_print_line` so the AOT Rust backend
/// stays consistent with the interpreter and FastVM.
fn io_print_line(parts: &[&str]) -> String {
    let mut line = String::new();
    for part in parts { line.push_str(part); }
    line.push('\n');
    line
}

/// Format a float the same way crush-vm's scheduler does:
/// integer-valued finite floats get a `.0` suffix so `3.0` prints as `3.0`.
/// CPython `str()` for print: a top-level string raw, everything else repr.
/// Mirrors crush-vm `io_print::py_value_to_text`.
fn py_text(v: &RuntimeValue) -> String {
    match v { RuntimeValue::String(s) => s.clone(), other => py_repr(other) }
}
fn py_repr(v: &RuntimeValue) -> String {
    match v {
        RuntimeValue::Bool(true) => "True".to_string(),
        RuntimeValue::Bool(false) => "False".to_string(),
        RuntimeValue::Null => "None".to_string(),
        RuntimeValue::Int(i) => i.to_string(),
        RuntimeValue::Float(f) => py_float(*f),
        RuntimeValue::String(s) => py_str_repr(s),
        RuntimeValue::Array(a) => format!("[{}]", a.borrow().iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        RuntimeValue::Object(o) => format!("{{{}}}", o.borrow().iter().map(|(k, v)| format!("{}: {}", py_str_repr(k), py_repr(v))).collect::<Vec<_>>().join(", ")),
    }
}
fn py_float(f: f64) -> String {
    if f.is_nan() { return "nan".to_string(); }
    if f.is_infinite() { return if f > 0.0 { "inf" } else { "-inf" }.to_string(); }
    let a = f.abs();
    if a == 0.0 || (1e-4..1e16).contains(&a) { return if f.fract() == 0.0 { format!("{f:.1}") } else { format!("{f}") }; }
    let e = format!("{f:e}");
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    format!("{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
}
fn py_str_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => { out.push('\\'); out.push(c); }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

"#);
    // CRUSH-229: the float rule is crush-vm's own source, embedded verbatim.
    out.push_str("#[allow(dead_code)]\nmod float_text_core {\n");
    out.push_str(crush_vm::float_text::SOURCE);
    out.push_str("}\nuse float_text_core::crush_float_to_text;\n\n");
}

// ���─ Function emission ───────────────────────────────────────────────────────

fn emit_function(
    out: &mut String,
    name: &str,
    func: &casm::Function,
    program: &casm::Program,
    unsupported: &mut Vec<String>,
) {
    let fn_name = sanitize_fn_name(name);
    let is_main = name == "main";
    let n = func.body.len();
    // CRUSH-zorro-54: loads not preceded by a store on every path.
    let to_check = casm::assigned::loads_to_check(func);

    out.push_str(&format!("#[inline(never)]\nfn {fn_name}("));
    if is_main {
        out.push_str(") -> RuntimeValue {\n");
        out.push_str("    let mut stack: Vec<RuntimeValue> = __stack_take();\n");
    } else {
        let nparams = func.params.len();
        out.push_str("__caller: &mut Vec<RuntimeValue>, __argc: usize) -> RuntimeValue {\n");
        out.push_str("    let mut stack: Vec<RuntimeValue> = __stack_take();\n");
        out.push_str(&format!(
            "    __take_args(__caller, __argc, {nparams}, &mut stack);\n"
        ));
    }

    // Collect all local variable names in deterministic instruction order and
    // emit flat `Option<RuntimeValue>` slots instead of a HashMap<String, _>.
    let mut local_slots: HashMap<String, usize> = HashMap::new();
    let mut local_count: usize = 0;
    for instr in &func.body {
        if matches!(instr.op.as_str(), "load" | "store") {
            let lname = instr.args["name"].as_str().unwrap_or("");
            if !local_slots.contains_key(lname) {
                local_slots.insert(lname.to_string(), local_count);
                local_count += 1;
            }
        }
    }

    for idx in 0..local_count {
        out.push_str(&format!(
            "    let mut __loc_{idx}: Option<RuntimeValue> = None;\n"
        ));
    }

    // Pre-compute basic-block leaders so straight-line instruction runs execute
    // inside a single `match __pc` arm without per-instruction dispatch.
    let mut leaders = std::collections::BTreeSet::new();
    if n > 0 {
        leaders.insert(0);
    }
    for (i, instr) in func.body.iter().enumerate() {
        match instr.op.as_str() {
            "jmp" | "jmp_if" | "jmp_if_not" => {
                if let Some(target) = instr.args["target"].as_u64() {
                    let t = target as usize;
                    if t < n {
                        leaders.insert(t);
                    }
                }
                if i + 1 < n {
                    leaders.insert(i + 1);
                }
            }
            "ret" | "halt" if i + 1 < n => {
                leaders.insert(i + 1);
            }
            _ => {}
        }
    }
    let leader_vec: Vec<usize> = leaders.into_iter().collect();

    // Dispatch loop (one arm per basic block)
    out.push_str("    let mut __pc: usize = 0;\n");
    out.push_str("    loop {\n");
    out.push_str("        match __pc {\n");

    let mut instr_buf = String::new();
    for (bi, &start) in leader_vec.iter().enumerate() {
        let end = leader_vec.get(bi + 1).copied().unwrap_or(n);
        out.push_str(&format!("            {start} => {{\n"));
        let mut terminated = false;
        for i in start..end {
            let instr = &func.body[i];
            let next_pc = (i + 1).min(n);
            if let Some(sealed) = sealed_new_obj(program, instr) {
                // COSM K1.4: a struct literal of a sealed Kind — the map
                // remembers the Kind's fields and refuses any other (as the VMs do).
                out.push_str(&format!(
                    "                stack.push(RuntimeValue::Object(Rc::new(RefCell::new({sealed}))));\n"
                ));
            } else {
                instr_buf.clear();
                if let Some(op) = emit_body(&mut instr_buf, instr, i, n, to_check[i], &local_slots)
                {
                    unsupported.push(format!("{op} (fn {name}, instruction {i})"));
                } else {
                    let is_ctrl = matches!(
                        instr.op.as_str(),
                        "jmp" | "jmp_if" | "jmp_if_not" | "ret" | "halt"
                    );
                    if is_ctrl {
                        out.push_str(&instr_buf);
                        terminated = true;
                    } else {
                        let suffix = format!(
                            "                __pc = {next_pc};\n                continue;\n"
                        );
                        let stripped = instr_buf.strip_suffix(&suffix).unwrap_or(&instr_buf);
                        out.push_str(stripped);
                    }
                }
            }
        }
        if !terminated {
            out.push_str(&format!(
                "                __pc = {end};\n                continue;\n"
            ));
        }
        out.push_str("            }\n");
    }

    // Default case: halt
    out.push_str("            _ => { let __ret = stack.pop().unwrap_or(RuntimeValue::Null); __stack_give(stack); return __ret; }\n");
    out.push_str("        }\n");
    out.push_str("    }\n");
    out.push_str("}\n\n");
}

/// Escape an arbitrary string so it is safe to embed between the quotes of a
/// generated **Rust** string literal (CRUSH-561).
///
/// Field names come from map-literal keys, which are arbitrary string literals
/// in source (`{"a\"b": 1}`), and local names can arrive from walker frontends;
/// interpolating either raw would let a `"`, `\`, or newline break out of the
/// literal and inject code into the AOT-compiled binary — which runs with no
/// capability gate. `str::escape_default` is exactly the Rust-string escaping
/// (`"`, `\`, control chars, and non-ASCII as `\u{..}`), so every arm that
/// writes a name or string between quotes in the Rust backend routes through
/// this. The C backend needs its own escaping (`\u{..}` is not valid C): see
/// `codegen_c::c_str_escape`.
fn rust_str_escape(s: &str) -> String {
    s.escape_default().to_string()
}

/// Rust identifier for a Crush function. The prefix keeps Crush names from being Rust
/// keywords (`loop`, `type`, `match`) or colliding with the runtime helpers emitted
/// above (`bin_add`, `negate`, ...), either of which broke the build (CRUSH-214).
fn sanitize_fn_name(name: &str) -> String {
    format!("crush_fn_{}", crate::names::mangle(name))
}

// ── Instruction body emission ───────────────────────────────────────────────

/// Emits one instruction; returns a description of it if it has no Rust
/// translation.
/// `OrdMap::sealed(…)` for a `new_obj` tagged with a sealed Kind.
fn sealed_new_obj(program: &casm::Program, instr: &casm::Instruction) -> Option<String> {
    if instr.op != "new_obj" {
        return None;
    }
    let kind = instr.args.get("kind")?.as_str()?;
    let fields = casm::sealed_fields(program.kind_table()?, kind)?;
    let list: Vec<String> = fields.iter().map(|f| format!("{f:?}")).collect();
    Some(format!("OrdMap::sealed({kind:?}, &[{}])", list.join(", ")))
}

fn emit_body(
    out: &mut String,
    instr: &casm::Instruction,
    this_pc: usize,
    total_instrs: usize,
    check_load: bool,
    local_slots: &HashMap<String, usize>,
) -> Option<String> {
    let mut unsupported = None;
    let args = &instr.args;
    let next = this_pc + 1;
    let next_pc = if next < total_instrs {
        next
    } else {
        total_instrs
    }; // fall-through
    let ind = "                ";

    let next_pc_str = format!("{ind}__pc = {next_pc};\n{ind}continue;\n");

    match instr.op.as_str() {
        // ── Push ──
        "push_int" => {
            let v = args["value"].as_i64().unwrap_or(0);
            out.push_str(&format!("{ind}stack.push(RuntimeValue::Int({v}));\n"));
            out.push_str(&next_pc_str);
        }
        "push_float" => {
            let v = args["value"].as_f64().unwrap_or(0.0);
            // Use hex literal for exact representation
            out.push_str(&format!("{ind}stack.push(RuntimeValue::Float({v:e}));\n"));
            out.push_str(&next_pc_str);
        }
        "push_bool" => {
            let v = args["value"].as_bool().unwrap_or(false);
            out.push_str(&format!("{ind}stack.push(RuntimeValue::Bool({v}));\n"));
            out.push_str(&next_pc_str);
        }
        "push_null" => {
            out.push_str(&format!("{ind}stack.push(RuntimeValue::Null);\n"));
            out.push_str(&next_pc_str);
        }
        "push_str" => {
            let escaped = rust_str_escape(args["value"].as_str().unwrap_or(""));
            out.push_str(&format!(
                "{ind}stack.push(RuntimeValue::String(\"{escaped}\".to_string()));\n"
            ));
            out.push_str(&next_pc_str);
        }

        // ── Stack ops ──
        "pop" => {
            out.push_str(&format!("{ind}stack.pop();\n"));
            out.push_str(&next_pc_str);
        }
        "dup" => {
            out.push_str(&format!("{ind}let v = stack.last().map(|x| x.clone()).unwrap_or(RuntimeValue::Null); stack.push(v);\n"));
            out.push_str(&next_pc_str);
        }
        "swap" => {
            out.push_str(&format!("{ind}let len = stack.len(); if len >= 2 {{ let i = len - 1; let j = len - 2; stack.swap(i, j); }}\n"));
            out.push_str(&next_pc_str);
        }

        // ── Locals ──
        "load" => {
            let raw_name = args["name"].as_str().unwrap_or("");
            let slot = local_slots[raw_name];
            let name = rust_str_escape(raw_name);
            if check_load {
                // CRUSH-zorro-54: a local is unassigned until its first store
                // (`None`); reading it then fails, as on the VM.
                out.push_str(&format!(
                    "{ind}stack.push(match &__loc_{slot} {{ Some(v) => v.clone(), None => uninit_load(\"{name}\") }});\n"
                ));
            } else {
                // Every path here stored to it first (`casm::assigned::loads_to_check`).
                out.push_str(&format!(
                    "{ind}stack.push(__loc_{slot}.clone().unwrap_or(RuntimeValue::Null));\n"
                ));
            }
            out.push_str(&next_pc_str);
        }
        "store" => {
            let raw_name = args["name"].as_str().unwrap_or("");
            let slot = local_slots[raw_name];
            out.push_str(&format!(
                "{ind}__loc_{slot} = Some(stack.pop().unwrap_or(RuntimeValue::Null));\n"
            ));
            out.push_str(&next_pc_str);
        }

        // ── Arithmetic ──
        "add" => {
            out.push_str(&format!("{ind}bin_add(&mut stack);\n"));
            out.push_str(&next_pc_str);
        }
        "sub" => {
            out.push_str(&format!("{ind}bin_arith(&mut stack, |a,b| a.checked_sub(b).map(RuntimeValue::Int).unwrap_or_else(|| arith_overflow()), |a,b| a-b);\n"));
            out.push_str(&next_pc_str);
        }
        "mul" => {
            out.push_str(&format!("{ind}bin_arith(&mut stack, |a,b| a.checked_mul(b).map(RuntimeValue::Int).unwrap_or_else(|| arith_overflow()), |a,b| a*b);\n"));
            out.push_str(&next_pc_str);
        }
        // Division by zero was SILENTLY yielding 0 here while the interpreter raised
        // VmError::DivisionByZero on the same source. `1 / 0` printed "0" from an AOT binary
        // and errored under crush-run. Same program, different answers, no error. Now both die.
        // `div_zero` diverges (`-> !`): it used to return `i64`, which made every int `/` and
        // `%` closure ill-typed, so no program dividing by a variable compiled (CRUSH-214).
        // `checked_*` turns `i64::MIN / -1` into the overflow error instead of a panic.
        "div" => {
            out.push_str(&format!("{ind}bin_arith(&mut stack, |a,b| if b==0 {{ div_zero() }} else {{ a.checked_div(b).map(RuntimeValue::Int).unwrap_or_else(|| arith_overflow()) }}, |a,b| if b!=0.0 {{ a/b }} else {{ div_zero_f() }});\n"));
            out.push_str(&next_pc_str);
        }
        "mod" => {
            out.push_str(&format!("{ind}bin_arith(&mut stack, |a,b| if b==0 {{ div_zero() }} else {{ a.checked_rem(b).map(RuntimeValue::Int).unwrap_or_else(|| arith_overflow()) }}, |a,b| if b!=0.0 {{ a%b }} else {{ div_zero_f() }});\n"));
            out.push_str(&next_pc_str);
        }
        "neg" => {
            out.push_str(&format!("{ind}negate(&mut stack);\n"));
            out.push_str(&next_pc_str);
        }

        // ── Math ops ──
        "math_pow" => {
            out.push_str(&format!("{ind}{{ let (a,b)=pop2(&mut stack); let r=match (&a,&b) {{ (RuntimeValue::Float(x),RuntimeValue::Float(y))=>RuntimeValue::Float(x.powf(*y)), (RuntimeValue::Int(x),RuntimeValue::Int(y))=>RuntimeValue::Float((*x as f64).powf(*y as f64)), (RuntimeValue::Int(x),RuntimeValue::Float(y))=>RuntimeValue::Float((*x as f64).powf(*y)), (RuntimeValue::Float(x),RuntimeValue::Int(y))=>RuntimeValue::Float(x.powf(*y as f64)), _=>RuntimeValue::Null }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "math_sqrt" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match &v {{ RuntimeValue::Float(x)=>RuntimeValue::Float(x.sqrt()), RuntimeValue::Int(x)=>RuntimeValue::Float((*x as f64).sqrt()), _=>RuntimeValue::Null }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "math_abs" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match &v {{ RuntimeValue::Int(x)=>x.checked_abs().map(RuntimeValue::Int).unwrap_or_else(|| arith_overflow()), RuntimeValue::Float(x)=>RuntimeValue::Float(x.abs()), _=>RuntimeValue::Null }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "math_round" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match &v {{ RuntimeValue::Float(x)=>RuntimeValue::Float(x.round()), RuntimeValue::Int(x)=>RuntimeValue::Int(*x), _=>RuntimeValue::Null }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "math_floor" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match &v {{ RuntimeValue::Float(x)=>RuntimeValue::Float(x.floor()), RuntimeValue::Int(x)=>RuntimeValue::Int(*x), _=>RuntimeValue::Null }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "math_ceil" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match &v {{ RuntimeValue::Float(x)=>RuntimeValue::Float(x.ceil()), RuntimeValue::Int(x)=>RuntimeValue::Int(*x), _=>RuntimeValue::Null }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }

        // ── Comparison ──
        "eq" => {
            out.push_str(&format!("{ind}bin_cmp_eq_ne(&mut stack, true);\n"));
            out.push_str(&next_pc_str);
        }
        "ne" => {
            out.push_str(&format!("{ind}bin_cmp_eq_ne(&mut stack, false);\n"));
            out.push_str(&next_pc_str);
        }
        "lt" => {
            out.push_str(&format!(
                "{ind}bin_cmp_ordered(&mut stack, |a,b| a<b, |a,b| a<b);\n"
            ));
            out.push_str(&next_pc_str);
        }
        "le" => {
            out.push_str(&format!(
                "{ind}bin_cmp_ordered(&mut stack, |a,b| a<=b, |a,b| a<=b);\n"
            ));
            out.push_str(&next_pc_str);
        }
        "gt" => {
            out.push_str(&format!(
                "{ind}bin_cmp_ordered(&mut stack, |a,b| a>b, |a,b| a>b);\n"
            ));
            out.push_str(&next_pc_str);
        }
        "ge" => {
            out.push_str(&format!(
                "{ind}bin_cmp_ordered(&mut stack, |a,b| a>=b, |a,b| a>=b);\n"
            ));
            out.push_str(&next_pc_str);
        }

        // ── Logical ──
        "and" => {
            out.push_str(&format!("{ind}logic_op(&mut stack, true);\n"));
            out.push_str(&next_pc_str);
        }
        "or" => {
            out.push_str(&format!("{ind}logic_op(&mut stack, false);\n"));
            out.push_str(&next_pc_str);
        }
        "not" => {
            out.push_str(&format!("{ind}do_not(&mut stack);\n"));
            out.push_str(&next_pc_str);
        }

        // ── String ops ──
        "str_contains" => {
            out.push_str(&format!("{ind}{{ let (a,b)=pop2(&mut stack); let r=match (&a,&b) {{ (RuntimeValue::String(h),RuntimeValue::String(n))=>RuntimeValue::Bool(h.contains(n.as_str())), _=>RuntimeValue::Bool(false) }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "str_starts_with" => {
            out.push_str(&format!("{ind}{{ let (a,b)=pop2(&mut stack); let r=match (&a,&b) {{ (RuntimeValue::String(s),RuntimeValue::String(p))=>RuntimeValue::Bool(s.starts_with(p.as_str())), _=>RuntimeValue::Bool(false) }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "str_ends_with" => {
            out.push_str(&format!("{ind}{{ let (a,b)=pop2(&mut stack); let r=match (&a,&b) {{ (RuntimeValue::String(s),RuntimeValue::String(p))=>RuntimeValue::Bool(s.ends_with(p.as_str())), _=>RuntimeValue::Bool(false) }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "str_to_upper" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match v {{ RuntimeValue::String(s)=>RuntimeValue::String(s.to_uppercase()), other=>other }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "str_to_lower" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match v {{ RuntimeValue::String(s)=>RuntimeValue::String(s.to_lowercase()), other=>other }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "str_trim" => {
            out.push_str(&format!("{ind}{{ let v=stack.pop().unwrap_or(RuntimeValue::Null); let r=match v {{ RuntimeValue::String(s)=>RuntimeValue::String(s.trim().to_string()), other=>other }}; stack.push(r); }}\n"));
            out.push_str(&next_pc_str);
        }
        // Same semantics as the VM's str.split / str.replace / str.join caps.
        // (They used to pop two values and push null — `replace` takes three.)
        "str_split" => {
            out.push_str(&format!("{ind}{{ let __sep = stack.pop().unwrap_or(RuntimeValue::Null); let __s = stack.pop().unwrap_or(RuntimeValue::Null); let __r = match (&__s, &__sep) {{ (RuntimeValue::String(s), RuntimeValue::String(sep)) if !sep.is_empty() => RuntimeValue::Array(Rc::new(RefCell::new(s.split(sep.as_str()).map(|p| RuntimeValue::String(p.to_string())).collect()))), _ => {{ eprintln!(\"crush(aot): str.split expects a string and a non-empty separator\"); std::process::exit(1) }} }}; stack.push(__r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "str_replace" => {
            out.push_str(&format!("{ind}{{ let __to = stack.pop().unwrap_or(RuntimeValue::Null); let __from = stack.pop().unwrap_or(RuntimeValue::Null); let __s = stack.pop().unwrap_or(RuntimeValue::Null); let __r = match (&__s, &__from, &__to) {{ (RuntimeValue::String(s), RuntimeValue::String(a), RuntimeValue::String(b)) => RuntimeValue::String(s.replace(a.as_str(), b.as_str())), _ => {{ eprintln!(\"crush(aot): str.replace expects strings\"); std::process::exit(1) }} }}; stack.push(__r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "str_join" => {
            out.push_str(&format!("{ind}{{ let __sep = stack.pop().unwrap_or(RuntimeValue::Null); let __arr = stack.pop().unwrap_or(RuntimeValue::Null); let __r = match &__arr {{ RuntimeValue::Array(a) => RuntimeValue::String(a.borrow().iter().map(|v| v.to_string()).collect::<Vec<_>>().join(&__sep.to_string())), _ => {{ eprintln!(\"crush(aot): str.join expects an array\"); std::process::exit(1) }} }}; stack.push(__r); }}\n"));
            out.push_str(&next_pc_str);
        }

        // ── Bitwise ops ── (#425: Int only, checked shifts; a non-int used to give null)
        "bit_and" | "bit_or" | "bit_xor" | "shl" | "shr" => {
            let op = match instr.op.as_str() {
                "bit_and" => 0,
                "bit_or" => 1,
                "bit_xor" => 2,
                "shl" => 3,
                _ => 4,
            };
            out.push_str(&format!("{ind}bitwise(&mut stack, {op});\n"));
            out.push_str(&next_pc_str);
        }
        "bit_not" => {
            out.push_str(&format!("{ind}bitnot(&mut stack);\n"));
            out.push_str(&next_pc_str);
        }

        // ── Control flow ──
        "jmp" => {
            if let Some(target) = args["target"].as_u64() {
                let t = target as usize;
                out.push_str(&format!("{ind}__pc = {t};\n{ind}continue;\n"));
            } else {
                out.push_str(&next_pc_str);
            }
        }
        "jmp_if" => {
            if let Some(target) = args["target"].as_u64() {
                let t = target as usize;
                out.push_str(&format!(
                    "{ind}if truthy(stack.last().unwrap_or(&RuntimeValue::Null)) {{ stack.pop(); __pc = {t}; continue; }} else {{ stack.pop(); __pc = {next_pc}; continue; }}\n"
                ));
            } else {
                out.push_str(&next_pc_str);
            }
        }
        "jmp_if_not" => {
            if let Some(target) = args["target"].as_u64() {
                let t = target as usize;
                out.push_str(&format!(
                    "{ind}if !truthy(stack.last().unwrap_or(&RuntimeValue::Null)) {{ stack.pop(); __pc = {t}; continue; }} else {{ stack.pop(); __pc = {next_pc}; continue; }}\n"
                ));
            } else {
                out.push_str(&next_pc_str);
            }
        }
        // ── AI opcodes ──
        // UNREACHABLE since CRUSH-234: `crate::refuse_host_ops` rejects AI ops before codegen.
        // Was: CRUSH-32 follow-up, each AI opcode emitted a per-opcode inline stub
        // Object ({ok: true, kind, echo: ([])}) via `make_ai_stub`, so the 5
        // tiers (scheduler, portable_vm, fastvm, AOT-Rust, AOT-C) agree at
        // differential-cmp time. Args ride on instruction args, NOT the VM
        // stack; echo is always an empty Array.
        "ai_query"
        | "ai_synthesize"
        | "ai_agent_delegation"
        | "ai_semantic_match"
        | "ai_learning_loop"
        | "ai_context_aware"
        | "ai_toolchain"
        | "ai_goal_declaration"
        | "ai_progress_update"
        | "ai_knowledge_sharing" => {
            let kind = match instr.op.as_str() {
                "ai_query" => "query",
                "ai_synthesize" => "synthesize",
                "ai_agent_delegation" => "agent_delegation",
                "ai_semantic_match" => "semantic_match",
                "ai_learning_loop" => "learning_loop",
                "ai_context_aware" => "context_aware",
                "ai_toolchain" => "toolchain",
                "ai_goal_declaration" => "goal_declaration",
                "ai_progress_update" => "progress_update",
                "ai_knowledge_sharing" => "knowledge_sharing",
                _ => "unknown",
            };
            out.push_str(&format!("{ind}stack.push(make_ai_stub(\"{kind}\"));\n"));
            out.push_str(&next_pc_str);
        }

        // ── DOM opcodes ──
        // UNREACHABLE since #423: `crate::refuse_host_ops` rejects DOM ops before codegen.
        // Was: CRUSH-33 Commit 2: each DOM opcode now emits a per-opcode inline stub
        // Object ({ok: true, kind, echo: ([])}) via `make_dom_stub`, so the 5
        // tiers (scheduler, portable_vm, fastvm, AOT-Rust, AOT-C) agree at
        // differential-cmp time — mirror of the AI combined arm above.
        // Args ride on instruction args, NOT the VM stack; echo is always an
        // empty Array.
        "dom_query" | "dom_get" | "dom_set" | "dom_create" | "dom_remove" | "dom_child"
        | "dom_parent" | "dom_attr" | "dom_text" | "dom_event" => {
            let kind = match instr.op.as_str() {
                "dom_query" => "query",
                "dom_get" => "get",
                "dom_set" => "set",
                "dom_create" => "create",
                "dom_remove" => "remove",
                "dom_child" => "child",
                "dom_parent" => "parent",
                "dom_attr" => "attr",
                "dom_text" => "text",
                "dom_event" => "event",
                _ => "unknown",
            };
            out.push_str(&format!("{ind}stack.push(make_dom_stub(\"{kind}\"));\n"));
            out.push_str(&next_pc_str);
        }

        "ret" | "halt" => {
            out.push_str(&format!(
                "{ind}{{ let __ret = stack.pop().unwrap_or(RuntimeValue::Null); __stack_give(stack); return __ret; }}\n"
            ));
        }

        // CRUSH-293 D3 is VM-only, so never let a function-value array call
        // reach an AOT stub or fall through silently.
        "call_value_apply" => {
            unsupported = Some("`call_value_apply` (function values, CRUSH-293 D3)".to_string());
        }

        // ── Call ──
        "call" => {
            let target = args["function"].as_str().unwrap_or("");
            let argc = args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let fn_name = sanitize_fn_name(target);
            if target == "main" {
                // `main` takes no arguments; the old convention popped and
                // discarded any the call site passed.
                out.push_str(&format!(
                    "{ind}{{ for _ in 0..{argc} {{ stack.pop(); }} let __result = {fn_name}(); stack.push(__result); }}\n"
                ));
            } else {
                out.push_str(&format!(
                    "{ind}{{ let __result = {fn_name}(&mut stack, {argc}); stack.push(__result); }}\n"
                ));
            }
            out.push_str(&next_pc_str);
        }

        // ── Arrays ──
        "new_array" => {
            // Size is a pre-allocation hint — elements are pushed separately.
            // Always create an empty array.
            out.push_str(&format!(
                "{ind}{{ stack.push(RuntimeValue::Array(Rc::new(RefCell::new(Vec::new())))); }}\n"
            ));
            out.push_str(&next_pc_str);
        }
        "arr_get" | "index" => {
            out.push_str(&format!("{ind}{{ let __idx = stack.pop().unwrap_or(RuntimeValue::Null); let __arr = stack.pop(); if let Some(RuntimeValue::Array(ref a)) = __arr {{ let a = a.borrow(); stack.push(a[arr_index(&__idx, a.len())].clone()); }} else if let Some(RuntimeValue::String(ref s)) = __arr {{ /* #148: index by character, like the VM (loud on out of range, CRUSH-zorro-26) */ let __len = if s.is_ascii() {{ s.len() }} else {{ s.chars().count() }}; let __j = arr_index(&__idx, __len); if s.is_ascii() {{ stack.push(RuntimeValue::String((s.as_bytes()[__j] as char).to_string())); }} else {{ let __c = s.chars().nth(__j).unwrap_or(' '); stack.push(RuntimeValue::String(__c.to_string())); }} }} else if let Some(RuntimeValue::Object(ref m)) = __arr {{ stack.push(map_index(&m.borrow(), &__idx)); }} else {{ let __r = __arr.unwrap_or(RuntimeValue::Null); index_receiver_loud(\"array, map, or string\", &__r); }} }}\n"));
            out.push_str(&next_pc_str);
        }
        "arr_set" => {
            out.push_str(&format!("{ind}{{ let __val = stack.pop().unwrap_or(RuntimeValue::Null); let __idx = stack.pop().unwrap_or(RuntimeValue::Null); let __arr = stack.pop(); if let Some(RuntimeValue::Array(ref a)) = __arr {{ let __j = arr_index(&__idx, a.borrow().len()); a.borrow_mut()[__j] = __val; }} else if let Some(RuntimeValue::Object(ref m)) = __arr {{ map_index_set(&mut m.borrow_mut(), __idx, __val); }} else {{ let __r = __arr.unwrap_or(RuntimeValue::Null); index_receiver_loud(\"array\", &__r); }} }}\n"));
            out.push_str(&next_pc_str);
        }
        "arr_len" | "len" => {
            out.push_str(&format!("{ind}{{ let __v = stack.pop().unwrap_or(RuntimeValue::Null); let __l = match &__v {{ RuntimeValue::Array(a) => a.borrow().len() as i64, RuntimeValue::String(s) => s.chars().count() as i64, RuntimeValue::Object(m) => m.borrow().len() as i64, _ => 0 }}; stack.push(RuntimeValue::Int(__l)); }}\n"));
            out.push_str(&next_pc_str);
        }
        "map_keys" => {
            out.push_str(&format!("{ind}{{ let __v = stack.pop().unwrap_or(RuntimeValue::Null); let __r = match &__v {{ RuntimeValue::Object(m) => {{ let __k: Vec<String> = m.borrow().keys().cloned().collect(); let __kv: Vec<RuntimeValue> = __k.into_iter().map(|k| RuntimeValue::String(k)).collect(); RuntimeValue::Array(Rc::new(RefCell::new(__kv))) }}, _ => __v.clone() }}; stack.push(__r); }}\n"));
            out.push_str(&next_pc_str);
        }
        "arr_push" | "array_push" => {
            out.push_str(&format!("{ind}{{ let __val = stack.pop().unwrap_or(RuntimeValue::Null); let __arr = stack.pop(); let mut __ok = false; if let Some(RuntimeValue::Array(ref a)) = __arr {{ a.borrow_mut().push(__val); __ok = true; }} if __ok {{ stack.push(__arr.unwrap()); }} else {{ stack.push(RuntimeValue::Null); }} }}\n"));
            out.push_str(&next_pc_str);
        }
        "arr_pop" | "array_pop" => {
            out.push_str(&format!("{ind}{{ let __arr = stack.pop(); let __popped; let __pushed; if let Some(RuntimeValue::Array(ref a)) = __arr {{ __popped = a.borrow_mut().pop().unwrap_or(RuntimeValue::Null); __pushed = true; }} else {{ __popped = RuntimeValue::Null; __pushed = false; }} if __pushed {{ stack.push(__arr.unwrap()); }} else {{ stack.push(RuntimeValue::Null); }} stack.push(__popped); }}\n"));
            out.push_str(&next_pc_str);
        }
        "make_range" => {
            out.push_str(&format!("{ind}{{ let __end = stack.pop().unwrap_or(RuntimeValue::Null); let __start = stack.pop().unwrap_or(RuntimeValue::Null); let __s = if let RuntimeValue::Int(i) = &__start {{ *i }} else {{ 0 }}; let __e = if let RuntimeValue::Int(i) = &__end {{ *i }} else {{ 0 }}; let __r: Vec<RuntimeValue> = (__s..__e).map(RuntimeValue::Int).collect(); stack.push(RuntimeValue::Array(Rc::new(RefCell::new(__r)))); }}\n"));
            out.push_str(&next_pc_str);
        }

        // ── Objects ──
        "new_obj" => {
            out.push_str(&format!("{ind}{{ stack.push(RuntimeValue::Object(Rc::new(RefCell::new(OrdMap::new())))); }}\n"));
            out.push_str(&next_pc_str);
        }
        "get_field" => {
            let field = rust_str_escape(args.get("name").and_then(|v| v.as_str()).unwrap_or(""));
            out.push_str(&format!("{ind}{{ let __obj = stack.pop(); let __v = if let Some(RuntimeValue::Object(ref o)) = __obj {{ o.borrow().get(\"{field}\").cloned().unwrap_or(RuntimeValue::Null) }} else {{ RuntimeValue::Null }}; stack.push(__v); }}\n"));
            out.push_str(&next_pc_str);
        }
        "set_field" => {
            let field = rust_str_escape(args.get("name").and_then(|v| v.as_str()).unwrap_or(""));
            out.push_str(&format!("{ind}{{ let __val = stack.pop().unwrap_or(RuntimeValue::Null); let __obj = stack.pop().unwrap_or(RuntimeValue::Null); if let RuntimeValue::Object(ref o) = __obj {{ o.borrow_mut().insert(\"{field}\".to_string(), __val); }} stack.push(__obj); }}\n"));
            out.push_str(&next_pc_str);
        }

        // ── Cap calls → inline dispatch ──
        "cap_call" => {
            let cap_name = args.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let argc = args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            match cap_name {
                name if crate::method_support::id(name).is_some() => {
                    let expected = crush_vm::rust_methods_core::arity(name).unwrap();
                    if argc != expected {
                        unsupported = Some(format!(
                            "cap_call '{name}' needs {expected} arguments (CRUSH-xps-13)"
                        ));
                    } else {
                        out.push_str(&format!("{ind}{{ let mut __a=Vec::with_capacity({argc}); for _ in 0..{argc} {{ __a.push(stack.pop().unwrap_or(RuntimeValue::Null)); }} __a.reverse(); stack.push(rust_method_call({name:?},__a)); }}\n"));
                        out.push_str(&next_pc_str);
                    }
                }
                // Returns the array, as the VM's `push` does: a statement's
                // `pop` then balances, and `len(xs.push(v))` sees it.
                // One value per push; anything else would pop the wrong slots.
                "append" | "push" | "arr.push" | "array.push" if argc != 2 => {
                    unsupported = Some(format!(
                        "cap_call '{cap_name}' with {argc} arguments (one value per push)"
                    ));
                }
                "append" | "push" | "arr.push" | "array.push" => {
                    out.push_str(&format!("{ind}{{ let __val = stack.pop().unwrap_or(RuntimeValue::Null); let __arr = stack.pop(); if let Some(RuntimeValue::Array(ref a)) = __arr {{ a.borrow_mut().push(__val); }} stack.push(__arr.unwrap_or(RuntimeValue::Null)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                // The `pop` capability (method-call form `a.pop()`, CRUSH-391):
                // the removed element is the expression's value — only that
                // stays on the stack, matching the portable VM's dispatch.
                "pop" if argc != 1 => {
                    unsupported = Some(format!(
                        "cap_call 'pop' with {argc} arguments (the array receiver)"
                    ));
                }
                "pop" => {
                    out.push_str(&format!("{ind}{{ let __arr = stack.pop().unwrap_or(RuntimeValue::Null); let __v = if let RuntimeValue::Array(ref a) = __arr {{ a.borrow_mut().pop().unwrap_or(RuntimeValue::Null) }} else {{ eprintln!(\"crush(aot): pop expects array, got {{:?}}\", __arr); std::process::exit(1) }}; stack.push(__v); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "arr_get" => {
                    out.push_str(&format!("{ind}{{ let __idx = stack.pop().unwrap_or(RuntimeValue::Null); let __arr = stack.pop(); if let Some(RuntimeValue::Array(ref a)) = __arr {{ let a = a.borrow(); stack.push(a[arr_index(&__idx, a.len())].clone()); }} else if let Some(RuntimeValue::Object(ref m)) = __arr {{ stack.push(map_index(&m.borrow(), &__idx)); }} else {{ let __r = __arr.unwrap_or(RuntimeValue::Null); index_receiver_loud(\"array or map\", &__r); }} }}\n"));
                    out.push_str(&next_pc_str);
                }
                "has_key" => {
                    // CRUSH-347: the presence probe for computed keys — loud
                    // on a non-map receiver, exact on maps.
                    out.push_str(&format!("{ind}{{ let __key = stack.pop().unwrap_or(RuntimeValue::Null); let __m = stack.pop(); if let Some(RuntimeValue::Object(ref m)) = __m {{ stack.push(RuntimeValue::Bool(map_has_key(&m.borrow(), &__key))); }} else {{ eprintln!(\"crush(aot): has_key: expected a map, got {{:?}}\", __m); std::process::exit(1) }} }}\n"));
                    out.push_str(&next_pc_str);
                }
                "map_get" => {
                    // CRUSH-347: map_get(m, k, default) — the value when k is
                    // present (even when that value is null), else the
                    // default. Loud on a non-map receiver.
                    out.push_str(&format!("{ind}{{ let __default = stack.pop().unwrap_or(RuntimeValue::Null); let __key = stack.pop().unwrap_or(RuntimeValue::Null); let __m = stack.pop(); if let Some(RuntimeValue::Object(ref m)) = __m {{ stack.push(map_get_or(&m.borrow(), &__key, __default)); }} else {{ eprintln!(\"crush(aot): map_get: expected a map, got {{:?}}\", __m); std::process::exit(1) }} }}\n"));
                    out.push_str(&next_pc_str);
                }
                "arr_set" => {
                    out.push_str(&format!("{ind}{{ let __val = stack.pop().unwrap_or(RuntimeValue::Null); let __idx = stack.pop().unwrap_or(RuntimeValue::Null); let __arr = stack.pop(); if let Some(RuntimeValue::Array(ref a)) = __arr {{ let __j = arr_index(&__idx, a.borrow().len()); a.borrow_mut()[__j] = __val; }} else if let Some(RuntimeValue::Object(ref m)) = __arr {{ map_index_set(&mut m.borrow_mut(), __idx, __val); }} else {{ let __r = __arr.unwrap_or(RuntimeValue::Null); index_receiver_loud(\"array or map\", &__r); }} }}\n")); // cap_call arr_set
                    out.push_str(&next_pc_str);
                }
                "make_range" => {
                    out.push_str(&format!("{ind}{{ let mut __start: i64 = 0; let mut __end: i64 = 100; if {argc} >= 2 {{ let __ev = stack.pop().unwrap_or(RuntimeValue::Null); let __sv = stack.pop().unwrap_or(RuntimeValue::Null); __end = if let RuntimeValue::Int(i) = &__ev {{ *i }} else {{ 100 }}; __start = if let RuntimeValue::Int(i) = &__sv {{ *i }} else {{ 0 }}; }} else if {argc} >= 1 {{ let __ev = stack.pop().unwrap_or(RuntimeValue::Null); __end = if let RuntimeValue::Int(i) = &__ev {{ *i }} else {{ 100 }}; }} let __r: Vec<RuntimeValue> = (__start..__end).map(RuntimeValue::Int).collect(); stack.push(RuntimeValue::Array(Rc::new(RefCell::new(__r)))); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "io.read" => {
                    out.push_str(&format!(
                        "{ind}{{ stack.push(RuntimeValue::String(io_read_line())); }}\n"
                    ));
                    out.push_str(&next_pc_str);
                }
                "io.read_line" => {
                    out.push_str(&format!("{ind}{{ stack.push(io_read_line_opt().map_or(RuntimeValue::Null, RuntimeValue::String)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "conv.chr" | "str.chr" => {
                    out.push_str(&format!("{ind}{{ let v = stack.pop().unwrap_or(RuntimeValue::Null); stack.push(conv_chr_value(v)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "conv.ord" | "str.ord" => {
                    out.push_str(&format!("{ind}{{ let v = stack.pop().unwrap_or(RuntimeValue::Null); stack.push(conv_ord_value(v)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "str.byte_len" => {
                    out.push_str(&format!("{ind}{{ let __v = stack.pop().unwrap_or(RuntimeValue::Null); let __l = match &__v {{ RuntimeValue::String(s) => s.len() as i64, other => {{ eprintln!(\"crush(aot): str.byte_len expects string, got {{other:?}}\"); std::process::exit(1); }} }}; stack.push(RuntimeValue::Int(__l)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "io.print" | "print" => {
                    // All `argc` arguments, concatenated like the VM (it used to
                    // pop one, so `console.log(a, b)` printed only `b`).
                    let n = argc;
                    if n == 0 {
                        out.push_str(&format!("{ind}print!(\"\\n\");\n"));
                    } else {
                        out.push_str(&format!("{ind}{{ let mut __parts: Vec<String> = Vec::with_capacity({n}); for _ in 0..{n} {{ __parts.push(stack.pop().unwrap_or(RuntimeValue::Null).to_string()); }} __parts.reverse(); let __refs: Vec<&str> = __parts.iter().map(|s| s.as_str()).collect(); print!(\"{{}}\", io_print_line(&__refs)); }}\n"));
                    }
                    out.push_str(&next_pc_str);
                }
                "io.eprint" => {
                    // stdout's twin on stderr (CRUSH-241): same concatenation + newline.
                    let n = argc;
                    if n == 0 {
                        out.push_str(&format!("{ind}eprint!(\"\\n\");\n"));
                    } else {
                        out.push_str(&format!("{ind}{{ let mut __parts: Vec<String> = Vec::with_capacity({n}); for _ in 0..{n} {{ __parts.push(stack.pop().unwrap_or(RuntimeValue::Null).to_string()); }} __parts.reverse(); let __refs: Vec<&str> = __parts.iter().map(|s| s.as_str()).collect(); eprint!(\"{{}}\", io_print_line(&__refs)); }}\n"));
                    }
                    out.push_str(&next_pc_str);
                }
                "io.write" => {
                    out.push_str(&format!("{ind}{{ let __v = stack.pop().unwrap_or(RuntimeValue::Null); print!(\"{{}}\", __v); }}\n"));
                    out.push_str(&next_pc_str);
                }
                // Issue #636: the AOT writes straight to stdout, so a flush
                // here is the real thing (unlike the VM's part stream).
                "io.flush" => {
                    out.push_str(&format!(
                        "{ind}{{ let _ = std::io::Write::flush(&mut std::io::stdout()); }}\n"
                    ));
                    out.push_str(&next_pc_str);
                }

                "py.print" => {
                    // Python print: space-separated, True/False/None (CRUSH-200).
                    out.push_str(&format!("{ind}{{ let mut __parts: Vec<String> = Vec::with_capacity({argc}); for _ in 0..{argc} {{ let __v = stack.pop().unwrap_or(RuntimeValue::Null); __parts.push(py_text(&__v)); }} __parts.reverse(); print!(\"{{}}\\n\", __parts.join(\" \")); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "py.print_sep_end" => {
                    // print(*values, sep=, end=) (CRUSH-zorro-38): args are (sep, end, values..);
                    // null means CPython's default.
                    out.push_str(&format!("{ind}{{ let mut __a: Vec<RuntimeValue> = Vec::with_capacity({argc}); for _ in 0..{argc} {{ __a.push(stack.pop().unwrap_or(RuntimeValue::Null)); }} __a.reverse(); let __t = |i: usize, d: &str| match __a.get(i) {{ None | Some(RuntimeValue::Null) => d.to_string(), Some(v) => py_text(v) }}; let (__sep, __end) = (__t(0, \" \"), __t(1, \"\\n\")); let __parts: Vec<String> = __a.iter().skip(2).map(py_text).collect(); print!(\"{{}}{{}}\", __parts.join(&__sep), __end); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "math.truediv" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); let r=match (&__a,&__b) {{ (RuntimeValue::Int(x),RuntimeValue::Int(y))=>{{ if *y==0 {{ div_zero() }} else {{ RuntimeValue::Float(*x as f64 / *y as f64) }} }}, (RuntimeValue::Float(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ RuntimeValue::Float(x/y) }} }}, (RuntimeValue::Int(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ RuntimeValue::Float(*x as f64 / y) }} }}, (RuntimeValue::Float(x),RuntimeValue::Int(y))=>{{ if *y==0 {{ div_zero() }} else {{ RuntimeValue::Float(x / *y as f64) }} }}, _=>arith_type_error(&__a,&__b) }}; stack.push(r); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "js.div" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); let r=match (&__a,&__b) {{ (RuntimeValue::Int(_),RuntimeValue::Int(0))=>div_zero(), (RuntimeValue::Int(x),RuntimeValue::Int(y)) if x.checked_rem(*y)==Some(0) => RuntimeValue::Int(x.checked_div(*y).unwrap_or_else(|| arith_overflow())), (RuntimeValue::Int(x),RuntimeValue::Int(y))=>RuntimeValue::Float(*x as f64 / *y as f64), (RuntimeValue::Float(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ RuntimeValue::Float(x/y) }} }}, (RuntimeValue::Int(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ RuntimeValue::Float(*x as f64 / y) }} }}, (RuntimeValue::Float(x),RuntimeValue::Int(y))=>{{ if *y==0 {{ div_zero() }} else {{ RuntimeValue::Float(x / *y as f64) }} }}, _=>arith_type_error(&__a,&__b) }}; stack.push(r); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "js.add" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); stack.push(js_add(&__a,&__b)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "js.truthy" => {
                    out.push_str(&format!("{ind}{{ let __v = stack.pop().unwrap_or(RuntimeValue::Null); stack.push(RuntimeValue::Bool(js_core::truthy(&js_node(&__v, 0)))); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "js.loose_eq" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); stack.push(js_loose_eq(&__a,&__b)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "js.strict_eq" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); stack.push(js_strict_eq(&__a,&__b)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "js.length" => {
                    out.push_str(&format!("{ind}{{ let __v = stack.pop().unwrap_or(RuntimeValue::Null); stack.push(js_length(&__v)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "js.format" => {
                    out.push_str(&format!("{ind}{{ let __at = stack.len().saturating_sub({argc}); let __args: Vec<RuntimeValue> = stack.split_off(__at); stack.push(js_format(&__args)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "rust.debug" => {
                    if argc != 2 {
                        unsupported =
                            Some("cap_call 'rust.debug' needs 2 arguments (CRUSH-xps-9)".into());
                    } else {
                        out.push_str(&format!("{ind}{{ let __d = stack.pop().unwrap_or(RuntimeValue::Null); let __v = stack.pop().unwrap_or(RuntimeValue::Null); stack.push(rust_debug(&__v, &__d)); }}\n"));
                        out.push_str(&next_pc_str);
                    }
                }
                "conv.text" => {
                    out.push_str(&format!("{ind}{{ let __st = stack.pop().unwrap_or(RuntimeValue::Null); let __v = stack.pop().unwrap_or(RuntimeValue::Null); stack.push(conv_text(&__v, &__st)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "seq.slice" => {
                    out.push_str(&format!("{ind}{{ let __st = stack.pop().unwrap_or(RuntimeValue::Null); let __b = stack.pop().unwrap_or(RuntimeValue::Null); let __a = stack.pop().unwrap_or(RuntimeValue::Null); let __t = stack.pop().unwrap_or(RuntimeValue::Null); stack.push(seq_slice(__t, __a, __b, __st)); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "math.power" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); let r=match (&__a,&__b) {{ (RuntimeValue::Int(x),RuntimeValue::Int(y)) if *y>=0 => {{ match u32::try_from(*y) {{ Ok(e)=>RuntimeValue::Int(x.checked_pow(e).unwrap_or_else(|| arith_overflow())), Err(_)=>match *x {{ 0|1=>RuntimeValue::Int(*x), -1=>RuntimeValue::Int(if *y%2==0 {{1}} else {{-1}}), _=>arith_overflow() }} }} }}, (RuntimeValue::Int(0),RuntimeValue::Int(_))=>div_zero(), (RuntimeValue::Int(x),RuntimeValue::Int(y))=>RuntimeValue::Float((*x as f64).powf(*y as f64)), (RuntimeValue::Float(x),RuntimeValue::Float(y))=>RuntimeValue::Float(x.powf(*y)), (RuntimeValue::Int(x),RuntimeValue::Float(y))=>RuntimeValue::Float((*x as f64).powf(*y)), (RuntimeValue::Float(x),RuntimeValue::Int(y))=>RuntimeValue::Float(x.powf(*y as f64)), _=>arith_type_error(&__a,&__b) }}; stack.push(r); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "math.floordiv" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); let r=match (&__a,&__b) {{ (RuntimeValue::Int(x),RuntimeValue::Int(y))=>{{ if *y==0 {{ div_zero() }} else {{ let mut q=x.checked_div(*y).unwrap_or_else(|| arith_overflow()); let rem=x.checked_rem(*y).unwrap_or_else(|| arith_overflow()); if rem!=0 && (x^y)<0 {{ q-=1; }} RuntimeValue::Int(q) }} }}, (RuntimeValue::Float(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ RuntimeValue::Float((x/y).floor()) }} }}, (RuntimeValue::Int(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ RuntimeValue::Float((*x as f64 / y).floor()) }} }}, (RuntimeValue::Float(x),RuntimeValue::Int(y))=>{{ if *y==0 {{ div_zero() }} else {{ RuntimeValue::Float((x / *y as f64).floor()) }} }}, _=>arith_type_error(&__a,&__b) }}; stack.push(r); }}\n"));
                    out.push_str(&next_pc_str);
                }
                "math.floormod" => {
                    out.push_str(&format!("{ind}{{ let (__a,__b)=pop2(&mut stack); let r=match (&__a,&__b) {{ (RuntimeValue::Int(x),RuntimeValue::Int(y))=>{{ if *y==0 {{ div_zero() }} else {{ let mut q=x.checked_div(*y).unwrap_or_else(|| arith_overflow()); let rem=x.checked_rem(*y).unwrap_or_else(|| arith_overflow()); if rem!=0 && (x^y)<0 {{ q-=1; }} RuntimeValue::Int(x - y*q) }} }}, (RuntimeValue::Float(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ RuntimeValue::Float(x - y*(x/y).floor()) }} }}, (RuntimeValue::Int(x),RuntimeValue::Float(y))=>{{ if *y==0.0 {{ div_zero_f() }} else {{ let xf=*x as f64; RuntimeValue::Float(xf - y*(xf/y).floor()) }} }}, (RuntimeValue::Float(x),RuntimeValue::Int(y))=>{{ if *y==0 {{ div_zero() }} else {{ let yf=*y as f64; RuntimeValue::Float(x - yf*(x/yf).floor()) }} }}, _=>arith_type_error(&__a,&__b) }}; stack.push(r); }}\n"));
                    out.push_str(&next_pc_str);
                }
                _ => unsupported = Some(format!("cap_call '{cap_name}'")),
            }
        }

        // ── Built-in array `call_member` fallback (#559) ──
        // Array receiver + name in `ARRAY_MEMBER_NAMES` runs the array op; any
        // non-array receiver refuses loudly at run time (never indexes a map
        // or silently drops), and any other member name stays refused at
        // compile time. Stack before op: [arg_{n-1}, ..., arg_0, recv].
        "call_member" => {
            let member = args.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let argc = args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if !crush_vm::receiver_builtins::is_array_member(member) {
                unsupported = Some(format!("`call_member` '{member}'"));
            } else {
                let err_msg = rust_str_escape(member);
                match (member, argc) {
                    ("append" | "push", 1) => {
                        out.push_str(&format!("{ind}{{ let __recv = stack.pop().unwrap_or(RuntimeValue::Null); let __val = stack.pop().unwrap_or(RuntimeValue::Null); if let RuntimeValue::Array(ref a) = __recv {{ a.borrow_mut().push(__val); stack.push(__recv); }} else {{ eprintln!(\"crush(aot): `.{err_msg}(…)` requires an array receiver on AOT, got {{:?}}\", __recv); std::process::exit(1); }} }}\n"));
                        out.push_str(&next_pc_str);
                    }
                    ("pop", 0) => {
                        out.push_str(&format!("{ind}{{ let __recv = stack.pop().unwrap_or(RuntimeValue::Null); let __v = if let RuntimeValue::Array(ref a) = __recv {{ a.borrow_mut().pop().unwrap_or(RuntimeValue::Null) }} else {{ eprintln!(\"crush(aot): `.pop(…)` requires an array receiver on AOT, got {{:?}}\", __recv); std::process::exit(1); }}; stack.push(__v); }}\n"));
                        out.push_str(&next_pc_str);
                    }
                    ("arr_get", 1) => {
                        out.push_str(&format!("{ind}{{ let __recv = stack.pop().unwrap_or(RuntimeValue::Null); let __idx = stack.pop().unwrap_or(RuntimeValue::Null); if let RuntimeValue::Array(ref a) = __recv {{ let a = a.borrow(); if let RuntimeValue::Int(i) = __idx {{ if let Some(j) = wrap_index(i, a.len()) {{ stack.push(a[j].clone()); }} else {{ eprintln!(\"crush(aot): array index out of range: {{}} (len {{}})\", i, a.len()); std::process::exit(1); }} }} else {{ eprintln!(\"crush(aot): array index must be int, got {{:?}}\", __idx); std::process::exit(1); }} }} else {{ eprintln!(\"crush(aot): `.arr_get(…)` requires an array receiver on AOT, got {{:?}}\", __recv); std::process::exit(1); }} }}\n"));
                        out.push_str(&next_pc_str);
                    }
                    ("arr_set", 2) => {
                        out.push_str(&format!("{ind}{{ let __recv = stack.pop().unwrap_or(RuntimeValue::Null); let __idx = stack.pop().unwrap_or(RuntimeValue::Null); let __val = stack.pop().unwrap_or(RuntimeValue::Null); if let RuntimeValue::Array(ref a) = __recv {{ let mut a = a.borrow_mut(); if let RuntimeValue::Int(i) = __idx {{ if let Some(j) = wrap_index(i, a.len()) {{ a[j] = __val; drop(a); stack.push(__recv); }} else {{ eprintln!(\"crush(aot): array index out of range: {{}} (len {{}})\", i, a.len()); std::process::exit(1); }} }} else {{ eprintln!(\"crush(aot): array index must be int, got {{:?}}\", __idx); std::process::exit(1); }} }} else {{ eprintln!(\"crush(aot): `.arr_set(…)` requires an array receiver on AOT, got {{:?}}\", __recv); std::process::exit(1); }} }}\n"));
                        out.push_str(&next_pc_str);
                    }
                    ("arr_slice", 1) => {
                        out.push_str(&format!("{ind}{{ let __recv = stack.pop().unwrap_or(RuntimeValue::Null); let __start = stack.pop().unwrap_or(RuntimeValue::Null); if matches!(__recv, RuntimeValue::Array(_)) {{ stack.push(seq_slice(__recv, __start, RuntimeValue::Null, RuntimeValue::Int(1))); }} else {{ eprintln!(\"crush(aot): `.arr_slice(…)` requires an array receiver on AOT, got {{:?}}\", __recv); std::process::exit(1); }} }}\n"));
                        out.push_str(&next_pc_str);
                    }
                    ("arr_slice", 2) => {
                        out.push_str(&format!("{ind}{{ let __recv = stack.pop().unwrap_or(RuntimeValue::Null); let __start = stack.pop().unwrap_or(RuntimeValue::Null); let __end = stack.pop().unwrap_or(RuntimeValue::Null); if matches!(__recv, RuntimeValue::Array(_)) {{ stack.push(seq_slice(__recv, __start, __end, RuntimeValue::Int(1))); }} else {{ eprintln!(\"crush(aot): `.arr_slice(…)` requires an array receiver on AOT, got {{:?}}\", __recv); std::process::exit(1); }} }}\n"));
                        out.push_str(&next_pc_str);
                    }
                    _ => {
                        unsupported =
                            Some(format!("`call_member` '{member}' with {argc} arguments"));
                    }
                }
            }
        }

        // ── Green tasks without `spawn` (issue #161) ──
        // With no spawned task `yield` is a cooperative-yield no-op and `await`
        // has no handle (issue #251: `await v` on a non-handle returns `v`, so
        // the awaited value stays on the stack). A program that does `spawn` is
        // refused up front by `refuse_green_task`, so these never run a task
        // here.
        "yield" => out.push_str(&next_pc_str),
        "await" => out.push_str(&next_pc_str),

        "nop" => out.push_str(&next_pc_str),
        _ => unsupported = Some(format!("`{}`", instr.op)),
    }
    unsupported
}

// ── AI stub helper ────────────────────────────────────────────────────────
// CRUSH-32 follow-up: emitted Rust programs construct the AI cap-call stub
// Object inline, so all 5 execution tiers agree at differential-cmp time.
// Mirrors the {ok: true, kind, echo: ([args])} shape used by
// `crush_lang_sdk::ai_native` so the differential harness compares values
// consistently. Args ride on instruction args (not on the VM stack), so
// `echo` is always an empty Array here.
fn emit_ai_stub(out: &mut String) {
    out.push_str(
        r#"
#[inline(always)]
fn make_ai_stub(kind: &str) -> RuntimeValue {
    let mut obj = OrdMap::with_capacity(3);
    obj.insert("ok".to_string(), RuntimeValue::Bool(true));
    obj.insert("kind".to_string(), RuntimeValue::String(kind.to_string()));
    obj.insert("echo".to_string(), RuntimeValue::Array(Rc::new(RefCell::new(Vec::new()))));
    RuntimeValue::Object(Rc::new(RefCell::new(obj)))
}
"#,
    );
}

// CRUSH-33 Commit 2: mirror of `emit_ai_stub` above for the DOM opcode
// family. Emitted Rust programs construct the DOM cap-call stub Object
// inline so all 5 execution tiers (scheduler, portable_vm, fastvm,
// AOT-Rust, AOT-C) agree at differential-cmp time. Mirrors the
// {ok: true, kind, echo: ([])} shape used by `crush_lang_sdk::dom_native`
// so the differential harness compares values consistently. Args ride
// on instruction args (NOT on the VM stack), so `echo` is always an
// empty Array here.
fn emit_dom_stub(out: &mut String) {
    out.push_str(
        r#"
#[inline(always)]
fn make_dom_stub(kind: &str) -> RuntimeValue {
    let mut obj = OrdMap::with_capacity(3);
    obj.insert("ok".to_string(), RuntimeValue::Bool(true));
    obj.insert("kind".to_string(), RuntimeValue::String(kind.to_string()));
    obj.insert("echo".to_string(), RuntimeValue::Array(Rc::new(RefCell::new(Vec::new()))));
    RuntimeValue::Object(Rc::new(RefCell::new(obj)))
}
"#,
    );
}

// ── Entry point ─────────────────────────────────────────────────────────────

fn emit_entry_point(out: &mut String) {
    out.push_str(
        r#"
#[unsafe(no_mangle)]
pub extern "C" fn crush_run() -> *mut std::ffi::c_char {
    let result = crush_fn_main();
    // Preserve String identity using the loader's existing quoted-string
    // transport, including numeric/Boolean-looking strings and whitespace.
    let json = match &result {
        RuntimeValue::String(s) => format!("\"{}\"", s),
        _ => format!("{}", result),
    };
    let c_str = std::ffi::CString::new(json).unwrap_or_else(|_| {
        eprintln!("NUL host result requires a length-aware result ABI (CRUSH-xps-13)");
        std::process::exit(1);
    });
    c_str.into_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn crush_run_free(s: *mut std::ffi::c_char) {
    if !s.is_null() {
        unsafe { drop(std::ffi::CString::from_raw(s)); }
    }
}
"#,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_str_escape_neutralises_literal_breakout() {
        // CRUSH-561: a `"` or `\` in a map key must not escape the generated
        // Rust string literal. `escape_default` is the Rust-string escaping, so
        // the result is exactly what a Rust literal body needs.
        assert_eq!(rust_str_escape("a\"b"), "a\\\"b");
        assert_eq!(rust_str_escape("a\\b"), "a\\\\b");
        assert_eq!(rust_str_escape("a\nb"), "a\\nb");
        assert_eq!(rust_str_escape("café"), "caf\\u{e9}");
        // No raw quote survives except as part of an escape, and no raw newline:
        for s in ["x\"; std::process::abort(); \"", "a\nb\rc\t", "\0{}"] {
            let e = rust_str_escape(s);
            assert!(
                !e.contains('\n') && !e.contains('\r'),
                "stays one line: {e:?}"
            );
            let bytes: Vec<char> = e.chars().collect();
            for (i, &c) in bytes.iter().enumerate() {
                if c == '"' {
                    assert_eq!(bytes[i - 1], '\\', "every quote is escaped in {e:?}");
                }
            }
        }
    }

    #[test]
    fn rust_aot_conv_chr_ord_are_emitted() {
        let source = "fn main() { return conv.ord(conv.chr(233)); }";
        let program = crush_frontend::compile_crush_source(source).expect("compile");
        let rust_src = gen_rust_source(&program).expect("codegen");
        assert!(rust_src.contains("conv_chr_value"));
        assert!(rust_src.contains("conv_ord_value"));
    }

    #[test]
    fn rust_aot_io_print_emits_trailing_newline() {
        let source = "fn main() { print(\"hello\"); }";
        let program = crush_frontend::compile_crush_source(source).expect("compile");
        let rust_src = gen_rust_source(&program).expect("codegen");
        assert!(
            rust_src.contains("fn io_print_line"),
            "generated Rust should contain io_print_line helper"
        );
        assert!(
            rust_src.contains("io_print_line(&__refs)"),
            "io.print should use the newline helper via __refs"
        );
    }

    #[test]
    fn rust_aot_io_read_emits_shared_line_semantics() {
        let source = "fn main() { let line = io.read(); return line; }";
        let program = crush_frontend::compile_crush_source(source).expect("compile");
        let rust_src = gen_rust_source(&program).expect("codegen");
        assert!(rust_src.contains("fn io_read_line()"));
        assert!(rust_src.contains("RuntimeValue::String(io_read_line())"));
    }

    #[test]
    fn rust_aot_io_read_line_yields_null_at_eof() {
        let source = "fn main() { let line = io.read_line(); return line; }";
        let program = crush_frontend::compile_crush_source(source).expect("compile");
        let rust_src = gen_rust_source(&program).expect("codegen");
        assert!(rust_src.contains("fn io_read_line_opt()"));
        assert!(
            rust_src
                .contains("io_read_line_opt().map_or(RuntimeValue::Null, RuntimeValue::String)")
        );
    }

    #[test]
    fn rust_aot_uses_flat_local_slots_deterministically() {
        let source = "fn main() { let a = 1; let b = 2; a = a + b; return a; }";
        let program = crush_frontend::compile_crush_source(source).expect("compile");
        let src1 = gen_rust_source(&program).expect("codegen 1");
        let src2 = gen_rust_source(&program).expect("codegen 2");
        assert_eq!(src1, src2, "generated Rust source must be deterministic");
        assert!(src1.contains("let mut __loc_0: Option<RuntimeValue> = None;"));
        assert!(
            !src1.contains("let mut locals: HashMap<String, RuntimeValue>"),
            "functions must use flat local slots, not HashMap<String, RuntimeValue>"
        );
    }

    #[test]
    fn rust_aot_ascii_string_index_and_math_safety_emitted() {
        let source = "fn main() { let s = \"abc\"; return s[1]; }";
        let program = crush_frontend::compile_crush_source(source).expect("compile");
        let rust_src = gen_rust_source(&program).expect("codegen");
        assert!(
            rust_src.contains("if s.is_ascii()"),
            "string index should have O(1) ASCII fast path"
        );

        // Verify math_abs uses checked_abs and math_pow handles mixed int/float.
        let func = casm::Function {
            params: vec![],
            locals: vec![],
            type_hints: Default::default(),
            body: vec![
                casm::Instruction {
                    op: "push_int".into(),
                    args: serde_json::json!({"value": 2}),
                    lang: None,
                    meta: None,
                },
                casm::Instruction {
                    op: "push_float".into(),
                    args: serde_json::json!({"value": 3.0}),
                    lang: None,
                    meta: None,
                },
                casm::Instruction {
                    op: "math_pow".into(),
                    args: serde_json::json!({}),
                    lang: None,
                    meta: None,
                },
                casm::Instruction {
                    op: "math_abs".into(),
                    args: serde_json::json!({}),
                    lang: None,
                    meta: None,
                },
            ],
        };
        let mut prog = casm::Program::default();
        prog.functions.insert("main".into(), func);
        let math_src = gen_rust_source(&prog).expect("math codegen");
        assert!(math_src.contains("x.checked_abs()"));
        assert!(math_src.contains("(RuntimeValue::Int(x),RuntimeValue::Float(y))"));
        assert!(math_src.contains("(RuntimeValue::Float(x),RuntimeValue::Int(y))"));
    }
}
