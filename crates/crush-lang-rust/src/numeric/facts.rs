//! Conservative numeric provenance for dynamic casts. Runs after lexical
//! resolution. A declared type never substitutes for a canonical-value proof.
use std::collections::{HashMap, HashSet};

use crush_cast::{Expression as E, Function, Pattern, Program, Statement as S};
use serde_json::{Value, json};

use super::{CAST, Integer, Meta};

/// Meta flag a shift carries once this pass masked its count, so a second
/// pass does not mask (or wrap) the same node again.
const MASKED: &str = "rust_shift_masked";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ty {
    Int(Integer),
    LiteralInt,
    Bool,
    F64,
    Text(Option<usize>),
    Seq(Box<Fact>, Option<i128>),
    Range(Box<Fact>),
    Other,
    Unknown,
}

impl Ty {
    fn numeric(&self) -> bool {
        match self {
            Ty::Int(_) | Ty::F64 => true,
            Ty::Seq(item, _) | Ty::Range(item) => item.ty.numeric(),
            _ => false,
        }
    }
    fn bounded(&self) -> bool {
        match self {
            Ty::Int(i) => i.bounded(),
            Ty::Seq(item, _) | Ty::Range(item) => item.ty.bounded(),
            _ => false,
        }
    }
}

fn hint(value: Option<&Value>) -> Ty {
    fn of_type(t: &syn::Type) -> Ty {
        match t {
            syn::Type::Array(a) => Ty::Seq(Box::new(Fact::parameter(of_type(&a.elem))), None),
            syn::Type::Reference(r) if matches!(r.elem.as_ref(), syn::Type::Path(p) if p.path.is_ident("str")) => {
                Ty::Text(None)
            }
            syn::Type::Path(p)
                if p.path.segments.len() == 1 && p.path.segments[0].ident == "Vec" =>
            {
                if let syn::PathArguments::AngleBracketed(a) = &p.path.segments[0].arguments
                    && let Some(syn::GenericArgument::Type(t)) = a.args.first()
                {
                    return Ty::Seq(Box::new(Fact::parameter(of_type(t))), None);
                }
                Ty::Unknown
            }
            syn::Type::Path(p) if p.path.segments.len() == 1 => {
                let name = p.path.segments[0].ident.to_string();
                Integer::parse(&name)
                    .map(Ty::Int)
                    .unwrap_or_else(|_| match name.as_str() {
                        "bool" => Ty::Bool,
                        "String" | "str" => Ty::Text(None),
                        "f64" => Ty::F64,
                        "char" => Ty::Other,
                        _ => Ty::Unknown,
                    })
            }
            _ => Ty::Unknown,
        }
    }
    match value.and_then(Value::as_str) {
        Some("bool") => Ty::Bool,
        Some("str" | "& str" | "String") => Ty::Text(None),
        Some("()" | "char") => Ty::Other,
        Some("f64") => Ty::F64,
        Some(name) => Integer::parse(name).map(Ty::Int).unwrap_or_else(|_| {
            syn::parse_str(name)
                .map(|t| of_type(&t))
                .unwrap_or(Ty::Unknown)
        }),
        None => Ty::Unknown,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Fact {
    ty: Ty,
    range: Option<(i128, i128)>,
    exact: bool,
}

impl Fact {
    fn unknown(ty: Ty) -> Self {
        Self {
            ty,
            range: None,
            exact: false,
        }
    }
    fn scalar(ty: Ty) -> Self {
        Self {
            ty,
            range: None,
            exact: true,
        }
    }
    fn parameter(ty: Ty) -> Self {
        match ty {
            Ty::Int(i) => Self {
                ty,
                range: Some(if i.bounded() {
                    (0, i64::MAX as i128)
                } else {
                    i.bounds()
                }),
                exact: true,
            },
            Ty::Unknown => Self::unknown(ty),
            _ => Self::scalar(ty),
        }
    }
    fn coerce(self, ty: &Ty) -> Self {
        if matches!((&self.ty, ty), (Ty::Text(_), Ty::Text(_))) {
            return self;
        }
        if let (Ty::Seq(item, len), Ty::Seq(want, _)) = (&self.ty, ty) {
            let item = (**item).clone().coerce(&want.ty);
            return Self {
                ty: Ty::Seq(Box::new(item.clone()), *len),
                range: None,
                exact: self.exact && (item.exact || *len == Some(0)),
            };
        }
        if let Ty::Int(i) = ty {
            let compatible = self.ty == *ty || self.ty == Ty::LiteralInt;
            let fits = self.range.is_some_and(|(lo, hi)| {
                lo >= i64::MIN as i128
                    && hi <= i64::MAX as i128
                    && if i.name == "usize" && self.ty == *ty {
                        lo >= 0
                    } else {
                        i.check(lo).is_ok() && i.check(hi).is_ok()
                    }
            });
            return Self {
                ty: ty.clone(),
                exact: self.exact && compatible && fits,
                range: self.range.filter(|_| compatible && fits),
            };
        }
        if self.ty == *ty {
            self
        } else {
            Self::unknown(ty.clone())
        }
    }
    fn join(self, other: Self) -> Self {
        if let (Ty::Seq(a, n), Ty::Seq(b, m)) = (&self.ty, &other.ty) {
            return Self {
                ty: Ty::Seq(
                    Box::new((**a).clone().join((**b).clone())),
                    if n == m { *n } else { None },
                ),
                range: None,
                exact: self.exact && other.exact,
            };
        }
        if let (Ty::Text(n), Ty::Text(m)) = (&self.ty, &other.ty) {
            return Self {
                ty: Ty::Text(if n == m { *n } else { None }),
                range: None,
                exact: self.exact && other.exact,
            };
        }
        if self.ty != other.ty {
            return Self::unknown(Ty::Unknown);
        }
        let range = match (self.range, other.range) {
            (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
            _ => None,
        };
        Self {
            ty: self.ty,
            range,
            exact: self.exact && other.exact,
        }
    }
    fn json(&self) -> Value {
        json!({"type": match &self.ty {
            Ty::Int(i) => i.name, Ty::LiteralInt => "unresolved integer literal",
            Ty::F64 => "f64", Ty::Bool => "bool", Ty::Other => "noninteger", Ty::Unknown => "unknown",
            Ty::Text(_) => "text", Ty::Seq(..) => "sequence", Ty::Range(_) => "range",
        }, "canonical": self.exact, "range": self.range})
    }
}

#[derive(Clone)]
struct Signature {
    params: Vec<Ty>,
    result: Ty,
}

fn signature(f: &Function) -> Signature {
    Signature {
        params: f
            .meta
            .get("rust_numeric_params")
            .and_then(Value::as_array)
            .map(|p| p.iter().map(|p| hint(Some(p))).collect())
            .unwrap_or_default(),
        result: hint(f.meta.get("rust_numeric_return")),
    }
}

// Inspect all lexical writes before proving any use, including writes hidden
// in a branch, loop or captured closure. Written storage is deliberately not
// treated as its initializer's constant value. Names are xps-6 binding IDs.
fn inspect(
    value: &Value,
    writes: &mut HashSet<String>,
    casts: &mut bool,
    narrow: &mut bool,
    methods: &mut bool,
    nots: &mut bool,
    sig_i64: bool,
) {
    fn wide(v: &Value, pointer: bool) -> bool {
        match v {
            Value::String(s) => s
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|w| w == "u64" || pointer && w == "usize"),
            Value::Array(a) => a.iter().any(|v| wide(v, pointer)),
            _ => false,
        }
    }
    // Narrow widths bring their arithmetic into the proof domain: the guest
    // computes in i64, so a `u8` add would print its widened intermediate
    // (260 where rustc -O prints 4) unless the operation wraps at its own
    // width (CRUSH-xps-8). i32/u32 belong here too (#624): 2147483600 + 100
    // printed 2147483700 where rustc -O wraps to -2147483596. Activation is
    // split because the two domains refuse differently: a cast-domain
    // program demands proven call arguments and refuses indirect calls,
    // while a narrow-only program wraps proven arithmetic and refuses
    // unproven arithmetic at the operation itself.
    fn is_narrow(v: &Value) -> bool {
        match v {
            Value::String(s) => s
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|w| matches!(w, "i8" | "i16" | "i32" | "u8" | "u16" | "u32")),
            Value::Array(a) => a.iter().any(is_narrow),
            _ => false,
        }
    }
    match value {
        Value::Object(o) => {
            if o.get("name").and_then(Value::as_str) == Some("__crush_rust_numeric_method__") {
                *methods = true;
            }
            if o.get("operator").and_then(Value::as_str) == Some("!") {
                *nots = true;
            }
            // An i64 `<<` must reach the wrapping kernel, but an i64 hint
            // alone must not activate the whole proof domain (its length and
            // bounded checks would refuse programs that never entered it).
            // Activate only when a left shift coexists with an i64 hint:
            // either the shift's own left operand is an i64-suffixed
            // literal, or the enclosing function's signature is i64.
            if o.get("operator").and_then(Value::as_str) == Some("<<") && !*narrow {
                let lhs_i64 = o
                    .get("left")
                    .and_then(|l| l.get("meta"))
                    .and_then(|m| m.get("rust_numeric_suffix"))
                    .and_then(Value::as_str)
                    == Some("i64")
                    || sig_i64;
                if lhs_i64 {
                    *narrow = true;
                }
            }
            if o.get("function").and_then(Value::as_str) == Some(CAST) {
                *casts = true;
            }
            if o.iter()
                .any(|(k, v)| k.starts_with("rust_numeric_") && wide(v, k == "rust_numeric_suffix"))
            {
                *casts = true;
            }
            if o.iter()
                .any(|(k, v)| k.starts_with("rust_numeric_") && is_narrow(v))
            {
                *narrow = true;
            }
            // `wrapping_*` must know the width it wraps at even when no
            // narrow hint appears, so it brings the proof domain up: the
            // operation refuses an i64 or unsuffixed operand rather than
            // wrapping somewhere else (CRUSH-xps-8).
            if o.get("meta")
                .and_then(|m| m.get("rust_wrapping_op"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                *narrow = true;
            }
            if matches!(
                o.get("name").and_then(Value::as_str),
                Some("array.push" | "array.pop")
            ) && let Some(name) = o
                .get("args")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|a| a.get("name"))
                .and_then(Value::as_str)
            {
                writes.insert(name.into());
            }
            if o.get("function").and_then(Value::as_str) == Some("__crush_assign__")
                && o.get("meta").and_then(|m| m.get("rust_source_call")) != Some(&json!(true))
                && let Some(name) = o
                    .get("args")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(|a| a.get("name"))
                    .and_then(Value::as_str)
            {
                writes.insert(name.into());
            }
            if let Some(target) = o.get("target").and_then(Value::as_str) {
                writes.insert(target.into());
            }
            for v in o.values() {
                inspect(v, writes, casts, narrow, methods, nots, sig_i64);
            }
        }
        Value::Array(a) => {
            for v in a {
                inspect(v, writes, casts, narrow, methods, nots, sig_i64);
            }
        }
        _ => {}
    }
}

pub(crate) fn check(program: &mut Program) -> anyhow::Result<()> {
    let mut casts_active = false;
    let mut narrow_active = false;
    let mut methods = false;
    // A `!` needs its operand's type, but not the proofs `active` demands.
    let mut nots = false;
    let mut writes = HashMap::new();
    for (name, f) in &program.functions {
        let mut set = HashSet::new();
        let sig = signature(f);
        let sig_i64 = matches!(&sig.result, Ty::Int(i) if i.bits == 64 && i.signed)
            || sig
                .params
                .iter()
                .any(|p| matches!(p, Ty::Int(i) if i.bits == 64 && i.signed));
        inspect(
            &serde_json::to_value(&f.body)?,
            &mut set,
            &mut casts_active,
            &mut narrow_active,
            &mut methods,
            &mut nots,
            sig_i64,
        );
        inspect(
            &serde_json::to_value(&f.meta)?,
            &mut set,
            &mut casts_active,
            &mut narrow_active,
            &mut methods,
            &mut nots,
            sig_i64,
        );
        writes.insert(name.clone(), set);
    }
    // Keep the legacy arithmetic inventory unchanged when no dynamic cast
    // needs this proof domain. Literal casts were already evaluated exactly.
    let active = casts_active || narrow_active;
    if !active && !methods && !nots {
        return Ok(());
    }
    let signatures: HashMap<_, _> = program
        .functions
        .iter()
        .map(|(n, f)| (n.clone(), signature(f)))
        .collect();
    let mut summaries: HashMap<_, _> = signatures
        .iter()
        .map(|(n, s)| (n.clone(), Fact::unknown(s.result.clone())))
        .collect();
    let mut names: Vec<_> = program.functions.keys().cloned().collect();
    names.sort();
    // Least fixed point: recursive/unproven returns never start out trusted.
    // Each acyclic call edge can acquire a proof on the following iteration.
    for _ in 0..=names.len() {
        let old = summaries.clone();
        for name in &names {
            let mut f = program.functions[name].clone();
            let mut check = Check::new(&signatures, &old, &writes[name], false, false);
            let result = check.function(&mut f, &signatures[name])?;
            summaries.insert(name.clone(), result);
        }
        if summaries == old {
            break;
        }
    }
    for name in names {
        let mut check = Check::new(
            &signatures,
            &summaries,
            &writes[&name],
            active,
            casts_active,
        );
        check.final_pass = true;
        check.method_domain = methods;
        let f = program.functions.get_mut(&name).unwrap();
        let result = check.function(f, &signatures[&name])?;
        f.meta.insert("rust_numeric_result".into(), result.json());
    }
    Ok(())
}

fn error(meta: &Meta, reason: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "unsupported Rust numeric operation at {}:{}: {reason} (CRUSH-xps-8)",
        meta.get("line").unwrap_or(&Value::Null),
        meta.get("column").unwrap_or(&Value::Null)
    )
}

/// The width of a narrow (`i8`..`u32`) integer fact: arithmetic with such an
/// operand wraps at it (#624). `i64` is the guest's own width, and
/// `u64`/`usize` are bounded refusals, so neither wraps.
fn narrow_width(ty: &Ty) -> Option<Integer> {
    match ty {
        Ty::Int(i) if !i.bounded() && i.bits < 64 => Some(*i),
        _ => None,
    }
}

/// The width `!x` flips its bits in; an unsuffixed literal is Rust's i32.
fn complement_width(ty: &Ty) -> Option<Integer> {
    match ty {
        Ty::Int(i) if !i.bounded() => Some(*i),
        Ty::LiteralInt => Integer::parse("i32").ok(),
        _ => None,
    }
}

struct Check<'a> {
    signatures: &'a HashMap<String, Signature>,
    summaries: &'a HashMap<String, Fact>,
    writes: &'a HashSet<String>,
    locals: HashMap<String, Fact>,
    returns: Vec<Fact>,
    result: Ty,
    control_exact: bool,
    in_lambda: bool,
    strict: bool,
    /// The program activated through dynamic casts or wide (u64/usize)
    /// hints, as opposed to narrow-only activation: cast-domain programs
    /// additionally demand proven call arguments and refuse indirect
    /// calls, which would reject every proven i32 program that passes a
    /// closure around (CRUSH-#624).
    casts_active: bool,
    final_pass: bool,
    method_domain: bool,
    /// A narrow binary arithmetic node awaiting its width wrap, set while
    /// its fact is computed and consumed right after the node's walk: the
    /// rewrite replaces the node once its operands have been visited.
    pending_wrap: Option<(Integer, Meta)>,
    /// A `!` on an integer, rewritten like `pending_wrap`.
    pending_not: Option<(Integer, Meta)>,
    /// A binary node whose *operation itself* overflows the guest i64 (i64
    /// `<<`, u32 `*`): rewritten into the shared `rust.num` kernel, which
    /// computes in i128/u64. Consumed like `pending_wrap`.
    pending_rustnum: Option<(String, Integer, Meta)>,
}

impl<'a> Check<'a> {
    fn new(
        signatures: &'a HashMap<String, Signature>,
        summaries: &'a HashMap<String, Fact>,
        writes: &'a HashSet<String>,
        strict: bool,
        casts_active: bool,
    ) -> Self {
        Self {
            signatures,
            summaries,
            writes,
            locals: HashMap::new(),
            returns: vec![],
            result: Ty::Unknown,
            control_exact: true,
            in_lambda: false,
            strict,
            casts_active,
            final_pass: false,
            method_domain: false,
            pending_wrap: None,
            pending_not: None,
            pending_rustnum: None,
        }
    }
    fn bind(&mut self, name: &str, mut fact: Fact) -> Fact {
        if self.writes.contains(name) {
            fact.exact = false;
            fact.range = None;
            match &mut fact.ty {
                Ty::Seq(item, len) => {
                    *len = None;
                    **item = Fact::unknown(item.ty.clone());
                }
                Ty::Text(len) => *len = None,
                _ => {}
            }
        }
        self.locals.insert(name.into(), fact.clone());
        fact
    }
    fn function(&mut self, f: &mut Function, sig: &Signature) -> anyhow::Result<Fact> {
        self.result = sig.result.clone();
        let params: Vec<_> = f
            .params
            .iter()
            .zip(&sig.params)
            .map(|((name, _), ty)| {
                let fact = self.bind(name, Fact::parameter(ty.clone()));
                json!({"storage": name, "fact": fact.json()})
            })
            .collect();
        f.meta
            .insert("rust_numeric_parameters".into(), json!(params));
        self.statements(&mut f.body)?;
        let mut result = self
            .returns
            .drain(..)
            .reduce(Fact::join)
            .unwrap_or_else(|| Fact::scalar(Ty::Other));
        result.exact &= self.control_exact;
        Ok(result.coerce(&sig.result))
    }
    fn statements(&mut self, body: &mut [S]) -> anyhow::Result<()> {
        for s in body {
            match s {
                S::VarDecl {
                    name, value, meta, ..
                } => {
                    let ty = hint(meta.get("rust_numeric_hint"));
                    let expected = if let Ty::Int(i) = ty { Some(i) } else { None };
                    let mut fact = self.expr(value, expected)?;
                    if meta.get("rust_numeric_hint").is_some_and(|v| !v.is_null()) {
                        fact = fact.coerce(&ty);
                    }
                    if self.strict && fact.ty.bounded() && !fact.exact {
                        return Err(error(
                            meta,
                            "bounded unsigned binding needs a proven canonical integer value",
                        ));
                    }
                    self.control_exact &= fact.exact;
                    let fact = self.bind(name, fact);
                    meta.insert("rust_numeric_fact".into(), fact.json());
                }
                S::ExprStmt { expr, .. } => {
                    let fact = self.expr(expr, None)?;
                    self.control_exact &= fact.exact;
                }
                S::Return { value, meta } => {
                    let expected = if let Ty::Int(i) = self.result {
                        Some(i)
                    } else {
                        None
                    };
                    let fact = match value {
                        Some(e) => self.expr(e, expected)?,
                        None => Fact::scalar(Ty::Other),
                    };
                    let mut fact = fact.coerce(&self.result);
                    // A narrow return type normalizes what the function
                    // yields (#624): recursive calls and unproven producers
                    // wrap at the width instead of refusing, so every
                    // i32/u32-returning call yields a canonical value. (In
                    // a lambda the enclosing signature means nothing; those
                    // stay legacy until capture analysis exists.)
                    if let (Some(e), Ty::Int(i)) = (value.as_mut(), &self.result)
                        && !i.bounded()
                        && i.bits < 64
                        && !self.in_lambda
                        && (!fact.exact
                            || fact.range.is_none_or(|(lo, hi)| {
                                let (min, max) = i.bounds();
                                lo < min || hi > max
                            }))
                    {
                        let inner = std::mem::replace(
                            e,
                            E::BoolLiteral {
                                value: false,
                                meta: Meta::new(),
                            },
                        );
                        let mut wrap_meta = meta.clone();
                        wrap_meta.insert("rust_numeric_suffix".into(), json!(i.name));
                        *e = E::Call {
                            function: CAST.to_string(),
                            args: vec![
                                inner,
                                E::IntLiteral {
                                    value: i.bits.into(),
                                    meta: Meta::new(),
                                },
                                E::BoolLiteral {
                                    value: i.signed,
                                    meta: Meta::new(),
                                },
                            ],
                            meta: wrap_meta,
                        };
                        fact = Fact {
                            ty: Ty::Int(*i),
                            range: Some(i.bounds()),
                            exact: true,
                        }
                        .coerce(&self.result);
                    }
                    if self.strict && self.result.bounded() && !fact.exact {
                        return Err(error(
                            meta,
                            "bounded unsigned return needs a proven canonical integer value",
                        ));
                    }
                    self.returns.push(fact);
                }
                S::Assign { value, .. } => {
                    let fact = self.expr(value, None)?;
                    self.control_exact &= fact.exact;
                }
                S::If {
                    condition,
                    then_body,
                    else_body,
                    ..
                } => {
                    let cond = self.expr(condition, None)?;
                    self.control_exact &= cond.exact && cond.ty == Ty::Bool;
                    self.statements(then_body)?;
                    if let Some(body) = else_body {
                        self.statements(body)?;
                    }
                }
                S::While {
                    condition, body, ..
                } => {
                    self.expr(condition, None)?;
                    self.control_exact = false;
                    self.statements(body)?;
                }
                S::For {
                    variable,
                    iterable,
                    body,
                    ..
                } => {
                    let iterable = self.expr(iterable, None)?;
                    let item = match iterable.ty {
                        Ty::Range(item) | Ty::Seq(item, _) if iterable.exact => *item,
                        _ => Fact::unknown(Ty::Unknown),
                    };
                    self.bind(variable, item);
                    self.control_exact = false;
                    self.statements(body)?;
                }
                S::Break { .. } | S::Continue { .. } => {}
                _ => anyhow::bail!("unsupported Rust numeric statement proof (CRUSH-xps-8)"),
            }
        }
        Ok(())
    }
    fn peek(&self, e: &E) -> Option<Integer> {
        match e {
            E::Var { name, .. } => self
                .locals
                .get(name)
                .and_then(|f| if let Ty::Int(i) = f.ty { Some(i) } else { None }),
            E::IntLiteral { meta, .. } => meta
                .get("rust_numeric_suffix")
                .and_then(Value::as_str)
                .and_then(|s| Integer::parse(s).ok()),
            E::Call { function, meta, .. } => meta
                .get("rust_numeric_suffix")
                .and_then(Value::as_str)
                .and_then(|s| Integer::parse(s).ok())
                .or_else(|| {
                    self.signatures.get(function).and_then(|s| {
                        if let Ty::Int(i) = s.result {
                            Some(i)
                        } else {
                            None
                        }
                    })
                }),
            E::UnaryOp { operand, .. } => self.peek(operand),
            E::BinaryOp { left, right, .. } => self.peek(left).or_else(|| self.peek(right)),
            E::Index { target, .. } => {
                let ty = match target.as_ref() {
                    E::Var { name, .. } => self.locals.get(name).map(|f| &f.ty),
                    E::Call { function, .. } => self.signatures.get(function).map(|s| &s.result),
                    _ => None,
                };
                ty.and_then(|t| {
                    if let Ty::Seq(item, _) = t {
                        if let Ty::Int(i) = item.ty {
                            Some(i)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                })
            }
            _ => None,
        }
    }
    fn expr(&mut self, e: &mut E, expected: Option<Integer>) -> anyhow::Result<Fact> {
        let fact = match e {
            E::IntLiteral { value, meta } => {
                let ty = meta
                    .get("rust_numeric_suffix")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .and_then(|s| Integer::parse(s).ok())
                    .or(expected)
                    .map(Ty::Int)
                    .unwrap_or(Ty::LiteralInt);
                let fact = Fact {
                    ty: ty.clone(),
                    range: Some((*value as i128, *value as i128)),
                    exact: true,
                };
                if let Ty::Int(i) = ty
                    && i.name == "usize"
                    && i.check(*value as i128).is_err()
                {
                    return Ok(Fact::unknown(ty));
                }
                if let Ty::Int(_) = ty {
                    fact.coerce(&ty)
                } else {
                    fact
                }
            }
            E::BoolLiteral { .. } => Fact::scalar(Ty::Bool),
            E::StringLiteral { meta, .. }
                if meta.get("rust_debug_type").and_then(Value::as_str) == Some("char") =>
            {
                Fact::scalar(Ty::Other)
            }
            E::StringLiteral { value, .. } => Fact {
                ty: Ty::Text(Some(value.len())),
                range: None,
                exact: !value.contains('\0'),
            },
            E::FloatLiteral { .. } => Fact::scalar(Ty::F64),
            E::NullLiteral { .. } => Fact::scalar(Ty::Other),
            E::Var { name, .. } => self
                .locals
                .get(name)
                .cloned()
                .unwrap_or_else(|| Fact::unknown(Ty::Unknown)),
            E::UnaryOp {
                operator,
                operand,
                meta,
            } => {
                let fact = self.expr(operand, expected)?;
                if operator == "-" {
                    if fact.ty == Ty::F64 {
                        fact
                    } else if let (Ty::Int(i), Some((lo, hi))) = (&fact.ty, fact.range) {
                        Fact {
                            ty: fact.ty.clone(),
                            range: Some((-hi, -lo)),
                            exact: fact.exact,
                        }
                        .coerce(&Ty::Int(*i))
                    } else {
                        Fact::unknown(fact.ty)
                    }
                } else if operator == "!" && fact.ty == Ty::Bool {
                    fact
                } else if operator == "!"
                    && let Some(i) = complement_width(&fact.ty)
                {
                    // Rust's `!` on an integer flips its bits; the guest's
                    // `!` is a truth test. `x ^ mask` stays in the width.
                    self.pending_not = Some((i, meta.clone()));
                    Fact {
                        ty: Ty::Int(i),
                        range: Some(i.bounds()),
                        exact: fact.exact,
                    }
                } else if operator == "!" && matches!(fact.ty, Ty::Int(_)) {
                    return Err(error(
                        meta,
                        "`!` on a u64/usize is not supported yet: its complement does not fit the guest's 64-bit signed Int",
                    ));
                } else {
                    if self.strict && fact.ty.bounded() {
                        return Err(error(
                            meta,
                            "bounded unsigned unary operation needs a proven canonical integer result",
                        ));
                    }
                    Fact::unknown(fact.ty)
                }
            }
            E::BinaryOp {
                operator,
                left,
                right,
                meta,
            } => {
                let ty = self.peek(left).or_else(|| self.peek(right)).or(expected);
                let l = self.expr(left, ty)?;
                let r = self.expr(right, ty)?;
                if meta.get("rust_format_piece") == Some(&json!(true)) {
                    Fact {
                        ty: Ty::Other,
                        range: None,
                        exact: l.exact && r.exact,
                    }
                } else {
                    // `wrapping_*` must wrap where rustc wraps, or be refused.
                    // Narrow receivers are exact (the wrap below is the same
                    // modular result rustc gives). An unsuffixed receiver is
                    // E0689 in rustc — inherent methods need a concrete type,
                    // the i32 fallback never rescues one — so the lowering
                    // refuses bare literals and a fallback-bound variable is
                    // the one documented accepted-divergence. An i64-width
                    // operand has no width below the guest's own i64 (where
                    // the guest refuses overflow loudly), so it is refused
                    // rather than wrapped somewhere else. Shifts are exempt:
                    // masking is already width-correct.
                    let wide =
                        |ty: &Ty| matches!(ty, Ty::Int(i) if i.bits == 64) || matches!(ty, Ty::F64);
                    if meta.get("rust_wrapping_op").is_some()
                        && !matches!(operator.as_str(), "<<" | ">>")
                        && (wide(&l.ty) || wide(&r.ty))
                    {
                        return Err(error(
                            meta,
                            "wrapping arithmetic needs a narrow integer receiver (i8..u32): annotate the type; rustc refuses unsuffixed receivers outright (E0689) and an i64 receiver would wrap somewhere other than where rustc wraps it",
                        ));
                    }
                    let numeric = |f: &Fact| matches!(f.ty, Ty::Int(_) | Ty::LiteralInt | Ty::F64);
                    if self.method_domain
                        && self.final_pass
                        && matches!(operator.as_str(), "<" | "<=" | ">" | ">=")
                    {
                        let wide = [&l, &r].iter().any(|f| {
                            matches!(f.ty, Ty::Int(_) | Ty::LiteralInt)
                                && !f.range.is_some_and(|(lo, hi)| {
                                    lo >= -9007199254740992 && hi <= 9007199254740992
                                })
                        });
                        if wide {
                            return Err(crate::methods::error(
                                meta,
                                "ordered integer comparison needs an exact f64-representable range before typed method results can enter generic ordering",
                            ));
                        }
                    }
                    // Narrow typed arithmetic normalizes at the operation
                    // (CRUSH-xps-8 8c, #624): the guest computes in i64, so
                    // ANY `+`/`-`/`*` with a narrow-typed operand wraps at
                    // that width — proven operands or not. That is exactly
                    // rustc -O's per-operation wrapping, it keeps every
                    // i32-range intermediate inside the guest i64, and it is
                    // why written loop accumulators and recursive calls wrap
                    // instead of refusing (the #625 review demand). Only
                    // when the ranges already prove the result stays in
                    // width does binary()'s tighter unwrapped fact stand; an
                    // extreme `u32 *` product can still hit the VM's loud
                    // arithmetic-overflow error where rustc -O wraps —
                    // loud, never silent.
                    let mul32 = operator.as_str() == "*"
                        && matches!(&l.ty, Ty::Int(i) if i.bits == 32 && !i.signed)
                        && matches!(&r.ty, Ty::Int(i) if i.bits == 32 && !i.signed);
                    let narrow = narrow_width(&l.ty).or_else(|| narrow_width(&r.ty));
                    let proven_in_width = match (narrow, l.range, r.range) {
                        (Some(i), Some((a, b)), Some((c, d))) => {
                            // Only the arithmetic with a derived range can be
                            // proven here; division and shifts always wrap.
                            let range = match operator.as_str() {
                                "+" => Some((a + c, b + d)),
                                "-" => Some((a - d, b - c)),
                                "*" => {
                                    let products = [a * c, a * d, b * c, b * d];
                                    Some((
                                        *products.iter().min().unwrap(),
                                        *products.iter().max().unwrap(),
                                    ))
                                }
                                _ => None,
                            };
                            match range {
                                Some((lo, hi)) => {
                                    let (min, max) = i.bounds();
                                    l.exact && r.exact && lo >= min && hi <= max
                                }
                                None => false,
                            }
                        }
                        _ => false,
                    };
                    let wrap = if matches!(operator.as_str(), "+" | "-" | "*" | "/" | "%")
                        && l.ty != Ty::F64
                        && r.ty != Ty::F64
                        && !proven_in_width
                        && !mul32
                    {
                        // `wrapping_*` on unsuffixed integer operands wraps at
                        // Rust's default i32 — that is where the method
                        // resolves — so the fallback width applies to the
                        // wrapping operations only; plain unsuffixed
                        // arithmetic keeps the lowering-time constant check
                        // as its boundary.
                        narrow
                            .or_else(|| {
                                (meta.get("rust_wrapping_op").is_some()
                                    && (l.ty == Ty::LiteralInt || r.ty == Ty::LiteralInt))
                                    .then(|| Integer::parse("i32").ok())
                                    .flatten()
                            })
                            .map(|i| (i, meta.clone()))
                    } else {
                        None
                    };
                    let numeric_operands = numeric(&l) || numeric(&r);
                    let float_divisor =
                        matches!(right.as_ref(), E::FloatLiteral { value,.. } if *value != 0.0);
                    let mut fact = if l.ty == Ty::F64
                        && r.ty == Ty::F64
                        && matches!(operator.as_str(), "/" | "%")
                        && float_divisor
                    {
                        Fact {
                            ty: Ty::F64,
                            range: None,
                            exact: l.exact && r.exact,
                        }
                    } else {
                        binary(operator, l.clone(), r.clone(), ty)
                    };
                    // u32 * u32 is the one narrow multiply whose full product
                    // (~1.8e19) overflows the guest i64, so the multiply
                    // itself must wrap, not just its result (the #651
                    // review): rewrite it into the rust.num kernel's
                    // `mul_wrap`, which computes the product in i128 and
                    // reduces mod 2^32. Constant products rustc refuses
                    // (deny(arithmetic_overflow)) stay refused at source.
                    if mul32 {
                        if meta.get("rust_wrapping_op").is_none()
                            && l.exact
                            && r.exact
                            && let (Some((lo1, hi1)), Some((lo2, hi2))) = (l.range, r.range)
                            && lo1 == hi1
                            && lo2 == hi2
                            && lo1 * lo2 > u32::MAX as i128
                        {
                            return Err(error(
                                meta,
                                "constant arithmetic overflows u32; rustc refuses this at compile time (CRUSH-xps-8)",
                            ));
                        }
                        if self.final_pass {
                            self.pending_rustnum = Some((
                                "mul_wrap".to_string(),
                                Integer::parse("u32")?,
                                meta.clone(),
                            ));
                        }
                        fact = Fact {
                            ty: Ty::Int(Integer::parse("u32")?),
                            range: Some(Integer::parse("u32")?.bounds()),
                            exact: true,
                        };
                    }
                    // Shifts and division boundaries (CRUSH-xps-8, last
                    // slice). rustc masks a shift count by the operand width
                    // and wraps `<<` at that width — `1i32 << 33` is 2,
                    // `200u8 << 33` is 144 — while an unsuffixed operand is
                    // Rust's default i32. Counts and division the compiler
                    // refuses outright are refused here at source instead of
                    // silently computing something else.
                    if matches!(operator.as_str(), "<<" | ">>") && meta.get(MASKED).is_none() {
                        let width = narrow_width(&l.ty).or_else(|| match l.ty {
                            Ty::Int(i) if i.bits == 64 => Some(i),
                            // Rust's default integer type for an unsuffixed
                            // operand.
                            Ty::LiteralInt => Integer::parse("i32").ok(),
                            _ => None,
                        });
                        if let Some(i) = width {
                            if l.ty == Ty::LiteralInt
                                && let Some((lo, hi)) = l.range
                                && (lo < i32::MIN as i128 || hi > i32::MAX as i128)
                            {
                                return Err(error(
                                    meta,
                                    "unsuffixed shift operand does not fit i32 (Rust's default integer type); annotate the type",
                                ));
                            }
                            if meta.get("rust_wrapping_op").is_none()
                                && r.exact
                                && let Some((lo, hi)) = r.range
                                && lo == hi
                                && !(0..i.bits as i128).contains(&lo)
                            {
                                return Err(error(
                                    meta,
                                    &format!(
                                        "shift count {lo} is out of range for {}; rustc refuses this at compile time",
                                        i.name
                                    ),
                                ));
                            }
                            // An i64 `<<` wraps at the bit pattern in rustc
                            // -O, and the VM's checked SHL would raise at the
                            // sign bit (the #650 review: `1i64 << 63` is
                            // i64::MIN, not an overflow; shifts never check
                            // the bits they shift out). Lower it to the
                            // rust.num kernel's `shl_wrap`; the handler masks
                            // the count like rustc -O does. `>>` is
                            // arithmetic and never overflows.
                            if *operator == "<<" && i.bits == 64 && i.signed {
                                if self.final_pass {
                                    self.pending_rustnum =
                                        Some(("shl_wrap".to_string(), i, meta.clone()));
                                }
                                fact = Fact {
                                    ty: Ty::Int(i),
                                    range: Some(i.bounds()),
                                    exact: true,
                                };
                            } else {
                                // `b & (bits - 1)` is exactly the wrap-around
                                // rustc -O emits for a runtime count.
                                let mask = E::IntLiteral {
                                    value: (i.bits - 1) as i64,
                                    meta: Meta::new(),
                                };
                                let count: Box<E> = std::mem::replace(
                                    right,
                                    Box::new(E::IntLiteral {
                                        value: 0,
                                        meta: Meta::new(),
                                    }),
                                );
                                **right = E::BinaryOp {
                                    operator: "&".to_string(),
                                    left: count,
                                    right: Box::new(mask),
                                    meta: Meta::new(),
                                };
                                meta.insert(MASKED.into(), json!(true));
                                if *operator == "<<" {
                                    self.pending_wrap = Some((i, meta.clone()));
                                    fact = Fact {
                                        ty: Ty::Int(i),
                                        range: Some(i.bounds()),
                                        exact: true,
                                    };
                                }
                            }
                        }
                    }
                    if matches!(operator.as_str(), "/" | "%")
                        && meta.get("rust_wrapping_op").is_none()
                        && let Some(i) = narrow_width(&l.ty)
                            .or_else(|| narrow_width(&r.ty))
                            .or_else(|| {
                                // Unresolved integer operands are Rust's
                                // default i32.
                                (l.ty == Ty::LiteralInt || r.ty == Ty::LiteralInt)
                                    .then(|| Integer::parse("i32").ok())
                                    .flatten()
                            })
                    {
                        if r.exact && r.range == Some((0, 0)) {
                            return Err(error(
                                meta,
                                "constant division by zero; rustc refuses this at compile time",
                            ));
                        }
                        if l.exact
                            && r.exact
                            && l.range == Some((i.bounds().0, i.bounds().0))
                            && r.range == Some((-1, -1))
                        {
                            return Err(error(
                                meta,
                                &format!(
                                    "constant {}::MIN {} -1; rustc refuses this at compile time",
                                    i.name, operator
                                ),
                            ));
                        }
                    }
                    if let Some((i, wrap_meta)) = wrap {
                        // The wrapped result is canonical for its width by
                        // construction, whatever the pre-wrap range was.
                        self.pending_wrap = Some((i, wrap_meta));
                        fact = Fact {
                            ty: Ty::Int(i),
                            range: Some(i.bounds()),
                            exact: true,
                        };
                    }
                    if self.method_domain && self.final_pass && numeric_operands && !fact.exact {
                        return Err(crate::methods::error(
                            meta,
                            "numeric method program needs canonical typed arithmetic; unproven overflow and division domains are unsupported",
                        ));
                    }
                    if self.strict && fact.ty.bounded() && !fact.exact {
                        return Err(error(
                            meta,
                            "bounded unsigned arithmetic needs a proven canonical integer result",
                        ));
                    }
                    fact
                }
            }
            E::Call {
                function,
                args,
                meta,
            } if function == CAST => {
                if meta.get("rust_source_call") == Some(&json!(true)) {
                    return Err(error(meta, "reserved Rust numeric compiler helper"));
                }
                let to = meta
                    .get("rust_numeric_suffix")
                    .and_then(Value::as_str)
                    .and_then(|s| Integer::parse(s).ok())
                    .ok_or_else(|| error(meta, "missing generated integer cast type"))?;
                let from = self.expr(&mut args[0], Some(to))?;
                let bound = from.range.is_some_and(|(lo, hi)| {
                    lo >= 0
                        && hi <= i64::MAX as i128
                        && (to.name != "usize" || from.ty == Ty::Int(to) || hi <= 65535)
                });
                let valid = from.exact
                    && from.range.is_some()
                    && matches!(from.ty, Ty::Int(_) | Ty::LiteralInt)
                    && !self.in_lambda
                    && (!to.bounded() || bound);
                if !valid && self.strict {
                    return Err(error(
                        meta,
                        if self.in_lambda {
                            "closure casts need numeric capture/call analysis"
                        } else if from.exact && to.bounded() && !bound {
                            if to.name == "usize" {
                                "usize cast needs a nonnegative portable bound (0..=65535), or existing usize provenance"
                            } else {
                                "u64 cast needs a nonnegative value representable in Crush Int"
                            }
                        } else {
                            "cast operand needs a proven canonical integer; written bindings, unsupported numeric producers and unproven arithmetic are refused"
                        },
                    ));
                }
                meta.insert("rust_numeric_cast_proof".into(), from.json());
                let range = from
                    .range
                    .filter(|(lo, hi)| {
                        to.bounded() || to.check(*lo).is_ok() && to.check(*hi).is_ok()
                    })
                    .or_else(|| {
                        from.range
                            .filter(|(lo, hi)| lo == hi)
                            .map(|(n, _)| (to.convert(n), to.convert(n)))
                    })
                    .unwrap_or_else(|| to.bounds());
                Fact {
                    ty: Ty::Int(to),
                    range: Some(range),
                    exact: valid,
                }
            }
            E::Call {
                function,
                args,
                meta,
            } if function == "__crush_ternary__"
                && meta.get("rust_source_call") != Some(&json!(true)) =>
            {
                let expected = self
                    .peek(&args[1])
                    .or_else(|| self.peek(&args[2]))
                    .or(expected);
                let cond = self.expr(&mut args[0], None)?;
                let yes = self.expr(&mut args[1], expected)?;
                let no = self.expr(&mut args[2], expected)?;
                let mut fact = if let Some(i) = expected {
                    yes.coerce(&Ty::Int(i)).join(no.coerce(&Ty::Int(i)))
                } else {
                    yes.join(no)
                };
                fact.exact &= cond.exact && cond.ty == Ty::Bool;
                fact
            }
            E::Call {
                function,
                args,
                meta,
            } if function == "len" && meta.get("rust_source_call") != Some(&json!(true)) => {
                let value = self.expr(&mut args[0], None)?;
                let length = match value.ty {
                    Ty::Seq(_, n) => Some(n),
                    Ty::Text(n) => Some(n.map(|n| n as i128)),
                    _ => None,
                };
                if self.strict && (!value.exact || length.is_none()) {
                    return Err(error(
                        meta,
                        "length source needs proven unmodified sequence or non-NUL text provenance",
                    ));
                }
                if value.exact
                    && let Some(n) = length
                {
                    Fact {
                        ty: Ty::Int(Integer::parse("usize")?),
                        range: Some(n.map(|n| (n, n)).unwrap_or((0, i64::MAX as i128))),
                        exact: true,
                    }
                } else {
                    Fact::unknown(Ty::Int(Integer::parse("usize")?))
                }
            }
            E::Call {
                function,
                args,
                meta,
            }
            | E::CapabilityCall {
                name: function,
                args,
                meta,
            } if function == "__crush_rust_value__"
                && meta.get("rust_source_call") != Some(&json!(true))
                && matches!(
                    meta.get("rust_value_method").and_then(Value::as_str),
                    Some("clone" | "to_owned" | "to_vec" | "as_slice" | "as_str" | "iter")
                ) =>
            {
                self.expr(&mut args[0], None)?
            }
            E::Call {
                function,
                args,
                meta,
            } => {
                let sig = self.signatures.get(function).cloned();
                if self.method_domain
                    && self.final_pass
                    && meta.get("rust_source_call") == Some(&json!(true))
                    && sig.is_none()
                {
                    return Err(crate::methods::error(
                        meta,
                        "indirect calls need numeric argument provenance in a typed method program",
                    ));
                }
                if self.casts_active
                    && meta.get("rust_source_call") == Some(&json!(true))
                    && sig.is_none()
                {
                    return Err(error(
                        meta,
                        "indirect calls need numeric argument provenance in a program with dynamic casts",
                    ));
                }
                let mut exact = true;
                for (n, arg) in args.iter_mut().enumerate() {
                    let ty = sig.as_ref().and_then(|s| s.params.get(n));
                    let expected = if let Some(Ty::Int(i)) = ty {
                        Some(*i)
                    } else {
                        None
                    };
                    let fact = self.expr(arg, expected)?;
                    let fact = if let Some(ty) = ty {
                        fact.coerce(ty)
                    } else {
                        fact
                    };
                    if self.method_domain
                        && self.final_pass
                        && ty.is_some_and(Ty::numeric)
                        && !fact.exact
                    {
                        return Err(crate::methods::error(
                            meta,
                            "numeric call argument needs canonical value provenance before a typed method; unproven arithmetic is unsupported",
                        ));
                    }
                    // The provenance demand is a cast-domain rule: a
                    // narrow-only program (i32/u32 hints, no casts) would
                    // otherwise refuse every proven program that passes a
                    // closure or an unproven value into a typed parameter —
                    // unproven values still refuse at the arithmetic that
                    // would need their width (#624).
                    if ty.is_some() && !fact.exact && self.casts_active {
                        return Err(error(
                            meta,
                            if matches!(ty, Some(Ty::Int(_))) {
                                "integer call argument needs a canonical value proof in a program with dynamic casts"
                            } else {
                                "call argument needs a value provenance proof in a program with dynamic casts"
                            },
                        ));
                    }
                    exact &= fact.exact;
                }
                let mut fact = self
                    .summaries
                    .get(function)
                    .cloned()
                    .unwrap_or_else(|| Fact::unknown(Ty::Unknown));
                fact.exact &= exact;
                fact
            }
            E::CapabilityCall { name, args, meta } if name == "__crush_rust_numeric_method__" => {
                let method = meta
                    .get("rust_value_method")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let receiver =
                    self.expr(&mut args[0], expected.or(Some(Integer::parse("i32")?)))?;
                let exp_type = Integer::parse(if method == "powi" { "i32" } else { "u32" })?;
                let arg = if args.len() == 2 {
                    Some(self.expr(
                        &mut args[1],
                        if method == "powf" {
                            None
                        } else {
                            Some(exp_type)
                        },
                    )?)
                } else {
                    None
                };
                let mut valid = receiver.exact && !self.in_lambda;
                let mut result = receiver.clone();
                match &receiver.ty {
                    Ty::F64 => {
                        valid &= match method.as_str() {
                            "abs" | "sqrt" | "floor" | "ceil" | "round" => true,
                            "powf" => arg.as_ref().is_some_and(|a| a.exact && a.ty == Ty::F64),
                            "powi" => arg
                                .as_ref()
                                .is_some_and(|a| a.exact && a.ty == Ty::Int(exp_type)),
                            _ => false,
                        };
                    }
                    Ty::Int(i) => {
                        valid &= method == "pow"
                            && arg
                                .as_ref()
                                .is_some_and(|a| a.exact && a.ty == Ty::Int(exp_type))
                            || method == "abs" && i.signed;
                        result.range = Some(i.bounds());
                        // Refine proven constants without folding away the runtime
                        // call or duplicating its evaluation/effects.
                        if let Some((a, b)) = receiver.range.filter(|(a, b)| a == b) {
                            let _ = b;
                            let value = if method == "abs" {
                                a.checked_abs()
                            } else {
                                arg.as_ref()
                                    .and_then(|f| f.range)
                                    .filter(|(a, b)| a == b)
                                    .and_then(|(e, _)| u32::try_from(e).ok())
                                    .and_then(|e| a.checked_pow(e))
                            };
                            if let Some(value) = value {
                                let n = i.convert(value);
                                result.range = Some((n, n));
                            }
                        }
                        // Bounded unsigned results need an exact evaluation or an
                        // identity proof before entering the guest signed Int.
                        if i.bounded() {
                            let exponent = arg
                                .as_ref()
                                .and_then(|a| a.range)
                                .filter(|(lo, hi)| lo == hi)
                                .map(|(n, _)| n);
                            let base = receiver.range.filter(|(lo, hi)| lo == hi).map(|(n, _)| n);
                            let exact = base
                                .zip(exponent)
                                .and_then(|(a, b)| {
                                    u32::try_from(b).ok().and_then(|e| a.checked_pow(e))
                                })
                                .filter(|n| {
                                    *n >= 0
                                        && *n <= i64::MAX as i128
                                        && (i.name != "usize" || *n <= 65535)
                                });
                            result.range = exact.map(|n| (n, n)).or_else(|| {
                                if exponent == Some(1) {
                                    receiver.range
                                } else if exponent == Some(0) {
                                    Some((1, 1))
                                } else {
                                    None
                                }
                            });
                            valid &= result.range.is_some_and(|(lo, hi)| {
                                lo >= 0
                                    && hi
                                        <= if i.name == "usize" {
                                            65535
                                        } else {
                                            i64::MAX as i128
                                        }
                            });
                        }
                    }
                    _ => valid = false,
                }
                result.exact = valid;
                if self.final_pass {
                    if !valid {
                        return Err(crate::methods::error(
                            meta,
                            "numeric method needs proven canonical receiver/exponent types and representable result; written/closure/unknown producers are unsupported",
                        ));
                    }
                    let descriptor = match &receiver.ty {
                        Ty::F64 => "f64",
                        Ty::Int(i) => i.name,
                        _ => unreachable!(),
                    };
                    let mut lowered = vec![
                        E::StringLiteral {
                            value: method,
                            meta: Meta::new(),
                        },
                        E::StringLiteral {
                            value: descriptor.into(),
                            meta: Meta::new(),
                        },
                    ];
                    lowered.append(args);
                    if lowered.len() == 3 {
                        lowered.push(E::NullLiteral { meta: Meta::new() });
                    }
                    *args = lowered;
                    *name = "rust.num".into();
                    meta.insert("rust_numeric_fact".into(), result.json());
                }
                result
            }
            E::CapabilityCall { name, args, meta } => {
                let mut exact = true;
                let mut text = None;
                for (n, arg) in args.iter_mut().enumerate() {
                    let fact = self.expr(arg, None)?;
                    if self.strict
                        && fact.ty.bounded()
                        && (!fact.exact
                            || !matches!(name.as_str(), "conv.text" | "io.print")
                            || !matches!(fact.ty, Ty::Int(_)))
                    {
                        return Err(error(
                            meta,
                            "bounded unsigned method needs a proven compatible numeric result",
                        ));
                    }
                    if n == 0 && matches!(fact.ty, Ty::Text(_)) {
                        text = Some(fact.clone());
                    }
                    exact &= fact.exact;
                }
                if matches!(
                    name.as_str(),
                    "str.contains" | "rust.str.starts_with" | "rust.str.ends_with"
                ) && text.is_some()
                    && exact
                {
                    Fact::scalar(Ty::Bool)
                } else if matches!(
                    name.as_str(),
                    "str.to_lower" | "str.to_upper" | "str.trim" | "str.replace"
                ) && text.is_some()
                    && exact
                {
                    Fact::scalar(Ty::Text(None))
                } else if name == "conv.text"
                    && let Some(mut fact) = text
                {
                    fact.exact &= exact;
                    fact
                } else if matches!(name.as_str(), "conv.text" | "io.print") {
                    Fact {
                        ty: Ty::Other,
                        range: None,
                        exact,
                    }
                } else {
                    Fact::unknown(Ty::Unknown)
                }
            }
            E::ArrayLiteral { elements, .. } => {
                let mut exact = true;
                let len = elements.len() as i128;
                let expected = elements.iter().find_map(|e| self.peek(e));
                let mut item: Option<Fact> = None;
                for e in elements {
                    let fact = self.expr(e, expected)?;
                    exact &= fact.exact;
                    item = Some(match item {
                        Some(old) => old.join(fact),
                        None => fact,
                    });
                }
                Fact {
                    ty: Ty::Seq(
                        Box::new(item.unwrap_or_else(|| Fact::unknown(Ty::Unknown))),
                        Some(len),
                    ),
                    range: None,
                    exact,
                }
            }
            E::Lambda { body, .. } => {
                let saved = (
                    self.locals.clone(),
                    std::mem::take(&mut self.returns),
                    self.control_exact,
                    self.in_lambda,
                );
                self.in_lambda = true;
                self.statements(body)?;
                (
                    self.locals,
                    self.returns,
                    self.control_exact,
                    self.in_lambda,
                ) = saved;
                Fact::unknown(Ty::Unknown)
            }
            E::Index { target, index, .. } => {
                let seq = self.expr(target, None)?;
                let idx = self.expr(index, Some(Integer::parse("usize")?))?;
                if let Ty::Seq(mut item, len) = seq.ty {
                    item.exact &= seq.exact
                        && idx.exact
                        && idx
                            .range
                            .is_some_and(|(lo, hi)| lo >= 0 && len.is_some_and(|n| hi < n));
                    *item
                } else {
                    Fact::unknown(Ty::Unknown)
                }
            }
            E::Range { start, end, .. } => {
                let start = self.expr(start, None)?;
                let end = self.expr(end, None)?;
                let ty = if matches!(end.ty, Ty::Int(_)) {
                    end.ty.clone()
                } else {
                    start.ty.clone()
                };
                let start = start.coerce(&ty);
                let end = end.coerce(&ty);
                let exact = start.exact && end.exact;
                let range = match (start.range, end.range) {
                    (Some((lo, _)), Some((_, hi))) => {
                        Some(if lo < hi { (lo, hi - 1) } else { (0, 0) })
                    }
                    _ => None,
                };
                Fact {
                    ty: Ty::Range(Box::new(Fact {
                        ty,
                        range,
                        exact: exact && range.is_some(),
                    })),
                    range: None,
                    exact,
                }
            }
            E::GetField { target, .. } => {
                self.expr(target, None)?;
                Fact::unknown(Ty::Unknown)
            }
            E::Match {
                expression, arms, ..
            } => {
                self.expr(expression, None)?;
                for arm in arms {
                    if let Pattern::Identifier { name } = &arm.pattern {
                        self.bind(name, Fact::unknown(Ty::Unknown));
                    }
                    self.statements(&mut arm.body)?;
                }
                Fact::unknown(Ty::Unknown)
            }
            _ => anyhow::bail!("unsupported Rust numeric expression proof (CRUSH-xps-8)"),
        };
        if let Some((i, wrap_meta)) = self.pending_wrap.take() {
            // Wrap the visited node: `a op b` becomes
            // `__crush_rust_int_cast__(a op b, width, signed)` — the same
            // expansion a source `as` cast lowers to, so every engine
            // normalizes it identically. `rust_numeric_suffix` keeps the
            // width visible to `peek` and to the cast proof.
            let inner = std::mem::replace(
                e,
                E::BoolLiteral {
                    value: false,
                    meta: Meta::new(),
                },
            );
            let mut meta = wrap_meta;
            meta.insert("rust_numeric_suffix".into(), json!(i.name));
            *e = E::Call {
                function: CAST.to_string(),
                args: vec![
                    inner,
                    E::IntLiteral {
                        value: i.bits.into(),
                        meta: Meta::new(),
                    },
                    E::BoolLiteral {
                        value: i.signed,
                        meta: Meta::new(),
                    },
                ],
                meta,
            };
        }
        if let Some((i, meta)) = self.pending_not.take() {
            let E::UnaryOp { operand, .. } =
                std::mem::replace(e, E::NullLiteral { meta: Meta::new() })
            else {
                unreachable!("only a `!` node is marked");
            };
            *e = E::BinaryOp {
                operator: "^".to_string(),
                left: operand,
                right: Box::new(E::IntLiteral {
                    value: if i.signed { -1 } else { (1i64 << i.bits) - 1 },
                    meta: Meta::from([("rust_numeric_suffix".into(), json!(i.name))]),
                }),
                meta,
            };
        }
        if let Some((method, i, rn_meta)) = self.pending_rustnum.take() {
            // Rewrite the visited binary node into the shared `rust.num`
            // kernel call `[method, descriptor, left, right]`. The operands
            // MOVE into the call, so each source operand is evaluated
            // exactly once, and every engine runs the same i128/u64 kernel
            // (both AOT backends embed this source verbatim).
            let inner = std::mem::replace(
                e,
                E::BoolLiteral {
                    value: false,
                    meta: Meta::new(),
                },
            );
            let E::BinaryOp { left, right, .. } = inner else {
                anyhow::bail!("internal: rust.num rewrite over a non-binary node");
            };
            let mut meta = rn_meta;
            meta.insert("rust_numeric_fact".into(), fact.json());
            *e = E::CapabilityCall {
                name: "rust.num".to_string(),
                args: vec![
                    E::StringLiteral {
                        value: method,
                        meta: Meta::new(),
                    },
                    E::StringLiteral {
                        value: i.name.to_string(),
                        meta: Meta::new(),
                    },
                    *left,
                    *right,
                ],
                meta,
            };
        }
        Ok(fact)
    }
}

fn binary(op: &str, left: Fact, right: Fact, ty: Option<Integer>) -> Fact {
    if matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") {
        return Fact {
            ty: Ty::Bool,
            range: None,
            exact: left.exact && right.exact,
        };
    }
    if left.ty == Ty::F64 && right.ty == Ty::F64 && matches!(op, "+" | "-" | "*") {
        return Fact {
            ty: Ty::F64,
            range: None,
            exact: left.exact && right.exact,
        };
    }
    // A width the caller derived from source (a peeked binding, a literal
    // suffix, a parameter or cast target) is real provenance. When there is
    // none, the `(LiteralInt, LiteralInt) => i32` fallback below is Rust's
    // default-int guess, not a declared type: unproven arithmetic under it
    // stays `LiteralInt` instead of minting an `Int(i32)` fact, so the
    // narrow wrap/refusal treats it as unresolved rather than as declared
    // i32 arithmetic (a closure's `w + 1` over an unbound `v * 10` must
    // stay legacy, not refuse — #624).
    let fallback = ty.is_none();
    let ty = ty.or_else(|| match (&left.ty, &right.ty) {
        (Ty::Int(i), _) | (_, Ty::Int(i)) => Some(*i),
        (Ty::LiteralInt, Ty::LiteralInt) => Integer::parse("i32").ok(),
        _ => None,
    });
    let Some(i) = ty else {
        return Fact::unknown(Ty::LiteralInt);
    };
    let l = left.coerce(&Ty::Int(i));
    let r = right.coerce(&Ty::Int(i));
    let unresolved = if fallback { Ty::LiteralInt } else { Ty::Int(i) };
    let (Some((a, b)), Some((c, d))) = (l.range, r.range) else {
        return Fact::unknown(unresolved);
    };
    if !l.exact || !r.exact {
        return Fact::unknown(unresolved);
    }
    let (min, _) = i.bounds();
    if matches!(op, "/" | "%") && (c <= 0 && d >= 0 || a <= min && b >= min && c <= -1 && d >= -1) {
        return Fact::unknown(unresolved);
    }
    let range = match op {
        "+" => (a + c, b + d),
        "-" => (a - d, b - c),
        "*" => {
            let v = [a * c, a * d, b * c, b * d];
            (*v.iter().min().unwrap(), *v.iter().max().unwrap())
        }
        "/" => {
            let v = [a / c, a / d, b / c, b / d];
            (*v.iter().min().unwrap(), *v.iter().max().unwrap())
        }
        "%" => {
            let limit = a.abs().max(b.abs()).min(c.abs().max(d.abs()) - 1);
            (
                if a < 0 { -limit } else { 0 },
                if b > 0 { limit } else { 0 },
            )
        }
        _ => return Fact::unknown(Ty::Int(i)),
    };
    if i.name == "usize" && matches!(op, "+" | "-" | "*") && (range.0 < 0 || range.1 > 65535) {
        return Fact::unknown(Ty::Int(i));
    }
    Fact {
        ty: Ty::Int(i),
        range: Some(range),
        exact: true,
    }
    .coerce(&Ty::Int(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_and_binding_facts_survive_ownership_checking() {
        let program = crate::rust_to_cast("fn cast(n: i64) -> u8 { n as u8 } fn main() { let n: i64 = 300; let byte: u8 = cast(n); println!(\"{}\", byte as i64); }").unwrap();
        let f = &program.functions["cast"];
        assert_eq!(f.meta["rust_numeric_result"]["type"], "u8");
        assert_eq!(f.meta["rust_numeric_result"]["canonical"], true);
        assert_eq!(
            f.meta["rust_numeric_parameters"][0]["storage"],
            f.params[0].0
        );
        assert_eq!(
            f.meta["rust_numeric_parameters"][0]["fact"]["canonical"],
            true
        );
        let S::VarDecl { meta, .. } = &program.functions["main"].body[1] else {
            panic!("declaration");
        };
        assert_eq!(meta["rust_numeric_fact"]["type"], "u8");
        assert_eq!(meta["rust_numeric_fact"]["canonical"], true);
        assert!(meta.contains_key("rust_binding"));
    }

    #[test]
    fn writes_in_a_shadow_scope_do_not_taint_the_outer_binding() {
        let program = crate::rust_to_cast("fn main() { let n: i64 = 300; { let mut n: i64 = 1; n = 2; println!(\"{}\", n); } println!(\"{}\", n as u8); }").unwrap();
        let body = &program.functions["main"].body;
        let S::VarDecl { meta: outer, .. } = &body[0] else {
            panic!("outer");
        };
        let S::If { then_body, .. } = &body[1] else {
            panic!("block");
        };
        let S::VarDecl { meta: inner, .. } = &then_body[0] else {
            panic!("inner");
        };
        assert_eq!(outer["rust_numeric_fact"]["canonical"], true);
        assert_eq!(inner["rust_numeric_fact"]["canonical"], false);
        assert_ne!(outer["rust_binding"]["id"], inner["rust_binding"]["id"]);
    }
}
