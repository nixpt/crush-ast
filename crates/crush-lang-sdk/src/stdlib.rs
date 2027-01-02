//! Standard library capabilities for CRUSH runtime.
//!
//! Pure computation capabilities ported from exosphere's stdlib.
//! These are stdcaps: no I/O and no authority, so nothing to grant. They are
//! still opt-in at the API level — a registry gets them only through
//! [`register`] or `HostCapsBuilder::stdlib(true)` — and the `stdlib` cargo
//! feature (default-on since CRUSH-113) is what compiles the builder hook.
//! `crush-run` and `crush-repl` register them unless given `--no-stdlib`.

use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};
use std::sync::{Arc, Mutex};

/// Register all standard library capabilities on the given [`HostCaps`] registry.
///
/// Each registry receives an independent RNG state, so separate runtimes do not
/// consume one another's seeded sequences.
pub fn register(caps: &mut HostCaps) {
    register_with_rng(caps, Arc::new(Mutex::new(RngState::new(0))));
}

/// Register stdlib capabilities using the supplied per-registry RNG state.
pub(crate) fn register_with_rng(caps: &mut HostCaps, rng: SharedRng) {
    register_pure_with_rng(caps, rng);
    // `system.*` — nanovm's System Bytecode Layer, implemented in Crush and
    // run on the pure families registered above.
    #[cfg(feature = "stdlib")]
    crate::sbl::register(caps);
}

/// Register only the pure-computation families (everything except the
/// Crush-implemented `system.*` SBL). The SBL's own VM runs on exactly this
/// set, so an SBL function can reach nothing the stdlib cannot.
#[cfg(feature = "stdlib")]
pub(crate) fn register_pure(caps: &mut HostCaps) {
    register_pure_with_rng(caps, Arc::new(Mutex::new(RngState::new(0))));
}

fn register_pure_with_rng(caps: &mut HostCaps, rng: SharedRng) {
    caps.register(Box::new(RustDebugCap));
    for name in ["rust.num", "rust.str.starts_with", "rust.str.ends_with"] {
        caps.register(Box::new(RustMethodCap(name)));
    }
    // String capabilities
    caps.register(Box::new(StrSplitCap));
    caps.register(Box::new(StrJoinCap));
    caps.register(Box::new(StrTrimCap));
    caps.register(Box::new(StrTrimStartCap));
    caps.register(Box::new(StrTrimEndCap));
    caps.register(Box::new(StrReplaceCap));
    caps.register(Box::new(StrContainsCap));
    caps.register(Box::new(StrStartsWithCap));
    caps.register(Box::new(StrEndsWithCap));
    caps.register(Box::new(StrToUpperCap));
    caps.register(Box::new(StrToLowerCap));
    caps.register(Box::new(StrPadLeftCap));
    caps.register(Box::new(StrPadRightCap));
    caps.register(Box::new(StrRepeatCap));
    caps.register(Box::new(StrSubstringCap));
    caps.register(Box::new(StrByteLenCap));
    caps.register(Box::new(StrCharAtCap));
    caps.register(Box::new(StrIndexOfCap));
    caps.register(Box::new(StrFormatCap));

    // Math capabilities
    caps.register(Box::new(MathSqrtCap));
    caps.register(Box::new(MathAbsCap));
    caps.register(Box::new(MathFloorCap));
    caps.register(Box::new(MathCeilCap));
    caps.register(Box::new(MathRoundCap));
    caps.register(Box::new(MathTruncCap));
    caps.register(Box::new(MathSinCap));
    caps.register(Box::new(MathCosCap));
    caps.register(Box::new(MathTanCap));
    caps.register(Box::new(MathPowCap));
    caps.register(Box::new(MathMinCap));
    caps.register(Box::new(MathMaxCap));
    caps.register(Box::new(MathPiCap));
    caps.register(Box::new(MathRandomCap {
        rng: Arc::clone(&rng),
    }));
    caps.register(Box::new(MathRandomIntCap {
        rng: Arc::clone(&rng),
    }));
    caps.register(Box::new(MathSeedCap { rng }));

    // Conversion capabilities
    caps.register(Box::new(ConvToIntCap));
    caps.register(Box::new(ConvToFloatCap));
    caps.register(Box::new(ConvToStrCap));
    caps.register(Box::new(ConvToBoolCap));
    caps.register(Box::new(ConvParseIntCap));
    caps.register(Box::new(ConvParseFloatCap));
    caps.register(Box::new(ConvTypeOfCap));

    // Collections capabilities (array-only)
    caps.register(Box::new(CollLenCap));
    caps.register(Box::new(CollReverseCap));
    caps.register(Box::new(CollIncludesCap));
    caps.register(Box::new(CollFlattenCap));
    caps.register(Box::new(CollChunkCap));
    caps.register(Box::new(CollZipCap));
    caps.register(Box::new(CollUniqueCap));

    // JSON capabilities (gated by `stdlib` feature — types live behind it)
    #[cfg(feature = "stdlib")]
    {
        caps.register(Box::new(JsonParseCap));
        caps.register(Box::new(JsonStringifyCap));
        caps.register(Box::new(JsonStringifyPrettyCap));
    }

    // Path capabilities
    caps.register(Box::new(PathJoinCap));
    caps.register(Box::new(PathDirnameCap));
    caps.register(Box::new(PathBasenameCap));
    caps.register(Box::new(PathExtensionCap));
    caps.register(Box::new(PathIsAbsoluteCap));
    caps.register(Box::new(PathNormalizeCap));
    caps.register(Box::new(PathStemCap));

    // Regex & compression capabilities (gated by `stdlib` feature)
    #[cfg(feature = "stdlib")]
    {
        caps.register(Box::new(RegexTestCap));
        caps.register(Box::new(RegexMatchCap));
        caps.register(Box::new(RegexFindAllCap));
        caps.register(Box::new(RegexReplaceCap));
        caps.register(Box::new(RegexSplitCap));
        caps.register(Box::new(CompressGzipCap));
        caps.register(Box::new(CompressGunzipCap));
    }

    // Tier 2 math & numeric parsing
    caps.register(Box::new(MathLogCap));
    caps.register(Box::new(MathLog10Cap));
    caps.register(Box::new(MathExpCap));
    caps.register(Box::new(MathAtan2Cap));
    caps.register(Box::new(MathIsNanCap));
    caps.register(Box::new(MathIsInfCap));
    caps.register(Box::new(IntParseCap));
    caps.register(Box::new(ErrNewCap));
    caps.register(Box::new(ErrKindCap));
    caps.register(Box::new(ErrMessageCap));
    caps.register(Box::new(ErrCodeCap));

    // Families ported from exosphere `core/base/stdlib` for W10 / CRUSH-122.
    collections_ext::register(caps);
    text::register(caps);
    result::register(caps);
    bytes::register(caps);
    binary::register(caps);
    env_info::register(caps);
    time_fmt::register(caps);
}

/// Declare a stdlib capability with its full dotted name. Used by the
/// submodules below (ported families); `argc: None` means variadic.
macro_rules! std_cap {
    ($name:ident, $full:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: $full.to_string(),
                    argc: $argc,
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                #[allow(clippy::redundant_closure_call)]
                ($body)(&args)
            }
        }
    };
}

/// Pure typed method adapters, registered only by the explicit stdlib builder.
struct RustMethodCap(&'static str);
impl HostCap for RustMethodCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: self.0.into(),
            argc: crush_vm::rust_methods_core::arity(self.0),
            returns: true,
        }
    }
    fn effects(&self) -> Option<&'static [&'static str]> {
        Some(&[])
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        crush_vm::rust_methods::call(self.0, &args).map(Some)
    }
}
/// Pure, opt-in typed Rust formatting. No builtin/ambient registry entry.
pub struct RustDebugCap;
impl HostCap for RustDebugCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "rust.debug".into(),
            argc: Some(2),
            returns: true,
        }
    }
    fn effects(&self) -> Option<&'static [&'static str]> {
        Some(&[])
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if args.len() != 2 {
            return Err("rust.debug expects exactly 2 arguments".into());
        }
        crush_vm::rust_debug::format(&args[0], &args[1]).map(Some)
    }
}

mod binary;
pub(crate) mod bytes;
mod collections_ext;
mod env_info;
mod result;
mod text;
mod time_fmt;

fn get_str(args: &[Value], idx: usize) -> Result<String, String> {
    args.get(idx)
        // Delegate to the canonical `impl Display for Value` in
        // `crush_vm::vm::vm.rs` — replaces 14 lines of duplicated match
        // arms that previously had to be kept in lockstep with
        // `caps::value_as_text` + `vm::as_text`. `Display` is now the
        // single source of truth for how every CVM1 value surfaces as
        // a string.
        .map(|v| v.to_string())
        .ok_or_else(|| format!("missing argument at index {}", idx))
}

/// A non-negative script integer as a `usize`, capped at `usize::MAX`. A plain
/// `as usize` wraps on wasm32, where `usize` is 32 bits: 2^32 became 0. For
/// lengths and positions, where past-the-end means the same however far past.
pub(crate) fn saturating_usize(n: i64) -> usize {
    usize::try_from(n.max(0)).unwrap_or(usize::MAX)
}

fn get_int(args: &[Value], idx: usize) -> Result<i64, String> {
    args.get(idx)
        .and_then(|v| match v {
            Value::Int(i) => Some(*i),
            Value::Bool(b) => Some(if *b { 1 } else { 0 }),
            Value::Float(f) => Some(*f as i64),
            Value::Str(s) => s.parse().ok(),
            _ => None,
        })
        .ok_or_else(|| format!("expected integer at index {}", idx))
}

fn get_float(args: &[Value], idx: usize) -> Result<f64, String> {
    args.get(idx)
        .and_then(|v| match v {
            Value::Float(f) => Some(*f),
            Value::Int(i) => Some(*i as f64),
            Value::Str(s) => s.parse().ok(),
            _ => None,
        })
        .ok_or_else(|| format!("expected number at index {}", idx))
}

// Delegate to the canonical `impl Display for Value` in
// `crush_vm::vm::vm.rs` — replaces 14 lines of duplicated match arms
// that previously had to be kept in lockstep with `caps::value_as_text`
// and `vm::as_text`. The `Display` impl is now the single source of
// truth for how every CVM1 value surfaces as a string; if you find
// yourself wanting Value-specific formatting here, add it to the
// `Display` impl instead.
fn value_to_string(v: &Value) -> String {
    v.to_string()
}

/// Upper bound on a single stdlib allocation (a produced string or buffer), in
/// bytes. A cap that would exceed it fails with a runtime error instead of
/// aborting the host on an out-of-memory allocation (CRUSH-181). This is a
/// fixed bound; a configurable per-run `--max-memory` quota is a follow-up.
pub(crate) const MAX_STDLIB_ALLOC_BYTES: usize = 64 * 1024 * 1024;

/// A non-negative length or count argument, bounded so a cap cannot wrap a
/// negative into a huge `usize` or request an allocation that aborts the host
/// (CRUSH-181). `cap` names the capability for the error message.
fn get_bounded_len(args: &[Value], idx: usize, cap: &str) -> Result<usize, String> {
    let n = get_int(args, idx)?;
    let n = usize::try_from(n).map_err(|_| format!("{cap}: length must be >= 0, got {n}"))?;
    if n > MAX_STDLIB_ALLOC_BYTES {
        return Err(format!(
            "{cap}: length {n} exceeds the {MAX_STDLIB_ALLOC_BYTES}-byte limit"
        ));
    }
    Ok(n)
}

// ─────────────────────────────────────────────────────────────────────────────
// String Capabilities
// ─────────────────────────────────────────────────────────────────────────────

macro_rules! str_cap {
    ($name:ident, $ic:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("str.", $ic).to_string(),
                    argc: Some($argc),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                $body(&args)
            }
        }
    };
}

str_cap!(StrSplitCap, "split", 2, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let delim = get_str(args, 1)?;
    // Same as the VM built-in: an empty delimiter splits into characters.
    let parts: Vec<Value> = if delim.is_empty() {
        s.chars().map(|c| Value::Str(c.to_string())).collect()
    } else {
        s.split(&delim).map(|p| Value::Str(p.to_string())).collect()
    };
    Ok(Some(Value::new_array(parts)))
});

str_cap!(StrJoinCap, "join", 2, |args: &[Value]| {
    let arr = match &args[0] {
        Value::Array(a) => a.clone(),
        _ => return Err("str.join: first argument must be an array".to_string()),
    };
    let delim = get_str(args, 1)?;
    let strings: Result<Vec<String>, String> = arr
        .borrow()
        .iter()
        .map(|v| Ok(value_to_string(v)))
        .collect();
    let strings = strings?;
    // Bound the result before allocating it (CRUSH-181): the elements and the
    // delimiter are already allocated, but their join can still be enormous.
    let total = strings
        .iter()
        .fold(0usize, |acc, s| acc.saturating_add(s.len()))
        .saturating_add(delim.len().saturating_mul(strings.len().saturating_sub(1)));
    if total > MAX_STDLIB_ALLOC_BYTES {
        return Err(format!(
            "str.join: result would be {total} bytes, over the {MAX_STDLIB_ALLOC_BYTES}-byte limit"
        ));
    }
    Ok(Some(Value::Str(strings.join(&delim))))
});

str_cap!(StrTrimCap, "trim", 1, |args: &[Value]| {
    let values: Result<Vec<_>, String> = (0..1).map(|n| get_str(args, n).map(Value::Str)).collect();
    crush_vm::rust_methods::call("str.trim", &values?).map(Some)
});

str_cap!(StrTrimStartCap, "trim_start", 1, |args: &[Value]| {
    let s = get_str(args, 0)?;
    Ok(Some(Value::Str(s.trim_start().to_string())))
});

str_cap!(StrTrimEndCap, "trim_end", 1, |args: &[Value]| {
    let s = get_str(args, 0)?;
    Ok(Some(Value::Str(s.trim_end().to_string())))
});

str_cap!(StrReplaceCap, "replace", 3, |args: &[Value]| {
    let values: Result<Vec<_>, String> = (0..3).map(|n| get_str(args, n).map(Value::Str)).collect();
    crush_vm::rust_methods::call("str.replace", &values?).map(Some)
});

str_cap!(StrContainsCap, "contains", 2, |args: &[Value]| {
    let a = get_str(args, 0)?;
    let b = get_str(args, 1)?;
    crush_vm::rust_methods::call("str.contains", &[Value::Str(a), Value::Str(b)]).map(Some)
});

str_cap!(StrStartsWithCap, "starts_with", 2, |args: &[Value]| {
    let values: Result<Vec<_>, String> = (0..2).map(|n| get_str(args, n).map(Value::Str)).collect();
    crush_vm::rust_methods::call("str.starts_with", &values?).map(Some)
});

str_cap!(StrEndsWithCap, "ends_with", 2, |args: &[Value]| {
    let values: Result<Vec<_>, String> = (0..2).map(|n| get_str(args, n).map(Value::Str)).collect();
    crush_vm::rust_methods::call("str.ends_with", &values?).map(Some)
});

str_cap!(StrToUpperCap, "to_upper", 1, |args: &[Value]| {
    let values: Result<Vec<_>, String> = (0..1).map(|n| get_str(args, n).map(Value::Str)).collect();
    crush_vm::rust_methods::call("str.to_upper", &values?).map(Some)
});

str_cap!(StrToLowerCap, "to_lower", 1, |args: &[Value]| {
    let values: Result<Vec<_>, String> = (0..1).map(|n| get_str(args, n).map(Value::Str)).collect();
    crush_vm::rust_methods::call("str.to_lower", &values?).map(Some)
});

/// The padding that brings `s` to `width` characters, or `None` when `s` is
/// already that wide. The width counts characters, but the result is checked
/// in bytes against the allocation cap, as `str.repeat` does.
fn pad_padding(s: &str, width: usize, pad_char: char, cap: &str) -> Result<Option<String>, String> {
    let char_len = s.chars().count();
    if char_len >= width {
        return Ok(None);
    }
    let count = width - char_len;
    match pad_char
        .len_utf8()
        .checked_mul(count)
        .and_then(|n| n.checked_add(s.len()))
    {
        Some(n) if n <= MAX_STDLIB_ALLOC_BYTES => {
            Ok(Some(std::iter::repeat_n(pad_char, count).collect()))
        }
        Some(n) => Err(format!(
            "{cap}: result would be {n} bytes, over the {MAX_STDLIB_ALLOC_BYTES}-byte limit"
        )),
        None => Err(format!("{cap}: result size overflows")),
    }
}

str_cap!(StrPadLeftCap, "pad_left", 3, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let len = get_bounded_len(args, 1, "str.pad_left")?;
    let ch = get_str(args, 2).unwrap_or_else(|_| " ".to_string());
    let pad_char = ch.chars().next().unwrap_or(' ');
    let Some(padding) = pad_padding(&s, len, pad_char, "str.pad_left")? else {
        return Ok(Some(Value::Str(s)));
    };
    Ok(Some(Value::Str(format!("{}{}", padding, s))))
});

str_cap!(StrPadRightCap, "pad_right", 3, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let len = get_bounded_len(args, 1, "str.pad_right")?;
    let ch = get_str(args, 2).unwrap_or_else(|_| " ".to_string());
    let pad_char = ch.chars().next().unwrap_or(' ');
    let Some(padding) = pad_padding(&s, len, pad_char, "str.pad_right")? else {
        return Ok(Some(Value::Str(s)));
    };
    Ok(Some(Value::Str(format!("{}{}", s, padding))))
});

str_cap!(StrRepeatCap, "repeat", 2, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let count = get_int(args, 1)?;
    let count = usize::try_from(count)
        .map_err(|_| format!("str.repeat: count must be >= 0, got {count}"))?;
    match s.len().checked_mul(count) {
        Some(n) if n <= MAX_STDLIB_ALLOC_BYTES => Ok(Some(Value::Str(s.repeat(count)))),
        Some(n) => Err(format!(
            "str.repeat: result would be {n} bytes, over the {MAX_STDLIB_ALLOC_BYTES}-byte limit"
        )),
        None => Err("str.repeat: result size overflows".to_string()),
    }
});

str_cap!(StrByteLenCap, "byte_len", 1, |args: &[Value]| {
    let s = get_str(args, 0)?;
    Ok(Some(Value::Int(s.len() as i64)))
});

// `str.substring(s, start, end)` slices by Unicode scalar value (character)
// index, clamping negative and out-of-range bounds cleanly so it never panics
// on multi-byte UTF-8 strings (issue #632).
str_cap!(StrSubstringCap, "substring", 3, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let start_i = get_int(args, 1)?;
    let end_i = get_int(args, 2)?;
    let start = saturating_usize(start_i);
    let end = saturating_usize(end_i);
    if start >= end {
        return Ok(Some(Value::Str(String::new())));
    }
    if s.is_ascii() {
        let end = end.min(s.len());
        let start = start.min(end);
        return Ok(Some(Value::Str(s[start..end].to_string())));
    }
    let mut byte_start = s.len();
    let mut byte_end = s.len();
    for (ci, (bi, _)) in s.char_indices().enumerate() {
        if ci == start {
            byte_start = bi;
        }
        if ci == end {
            byte_end = bi;
            break;
        }
    }
    let byte_start = byte_start.min(byte_end);
    Ok(Some(Value::Str(s[byte_start..byte_end].to_string())))
});

str_cap!(StrCharAtCap, "char_at", 2, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let idx_i = get_int(args, 1)?;
    if idx_i < 0 {
        return Ok(Some(Value::Str(String::new())));
    }
    let idx = saturating_usize(idx_i);
    let ch = if s.is_ascii() {
        s.as_bytes().get(idx).map(|&b| b as char)
    } else {
        s.chars().nth(idx)
    };
    match ch {
        Some(c) => Ok(Some(Value::Str(c.to_string()))),
        None => Ok(Some(Value::Str(String::new()))),
    }
});

str_cap!(StrIndexOfCap, "index_of", 2, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let needle = get_str(args, 1)?;
    match s.find(&needle) {
        Some(byte_pos) => {
            let char_pos = if s.is_ascii() {
                byte_pos
            } else {
                s[..byte_pos].chars().count()
            };
            Ok(Some(Value::Int(char_pos as i64)))
        }
        None => Ok(Some(Value::Int(-1))),
    }
});

/// `str.format(template, v1, v2, ...)`: each `{}` in the template takes the
/// next value, in order. The template is scanned once, so a value whose text
/// contains `{}` is never filled by a later value (#849). A `{}` with no value
/// left stays in the text; a value with no `{}` left is dropped.
pub struct StrFormatCap;
impl HostCap for StrFormatCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "str.format".to_string(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let template = get_str(&args, 0).map_err(|e| format!("str.format: {e}"))?;
        let mut values = args.iter().skip(1);
        let mut result = String::with_capacity(template.len());
        let mut rest = template.as_str();
        while let Some(pos) = rest.find("{}") {
            let Some(value) = values.next() else { break };
            result.push_str(&rest[..pos]);
            result.push_str(&value_to_string(value));
            rest = &rest[pos + 2..];
        }
        result.push_str(rest);
        Ok(Some(Value::Str(result)))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Math Capabilities
// ─────────────────────────────────────────────────────────────────────────────

macro_rules! math_unary_cap {
    ($name:ident, $ic:expr, $op:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("math.", $ic).to_string(),
                    argc: Some(1),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                let x = get_float(&args, 0)?;
                Ok(Some(Value::Float($op(x))))
            }
        }
    };
}

macro_rules! math_binary_cap {
    ($name:ident, $ic:expr, $op:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("math.", $ic).to_string(),
                    argc: Some(2),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                let a = get_float(&args, 0)?;
                let b = get_float(&args, 1)?;
                Ok(Some(Value::Float($op(a, b))))
            }
        }
    };
}

fn shared_math_unary(name: &str, value: f64) -> f64 {
    use crush_vm::rust_methods_core::{Input, Output, call};
    match call(name, &[Input::Float(value)]).expect("known unary float kernel") {
        Output::Float(value) => value,
        _ => unreachable!("unary float kernel result contract"),
    }
}
fn shared_math_pow(a: f64, b: f64) -> f64 {
    use crush_vm::rust_methods_core::{Input, Output, call};
    match call("math.pow", &[Input::Float(a), Input::Float(b)]).expect("known binary float kernel")
    {
        Output::Float(value) => value,
        _ => unreachable!("binary float kernel result contract"),
    }
}

/// A numeric argument as the shared kernels see it: an int stays an int, any
/// other number (or numeric string) becomes an f64.
fn get_number(args: &[Value], idx: usize) -> Result<Value, String> {
    match args.get(idx) {
        Some(Value::Int(i)) => Ok(Value::Int(*i)),
        _ => get_float(args, idx).map(Value::Float),
    }
}

/// abs / floor / ceil / round: an int argument stays an int, through the same
/// kernel the AOT backends call (#797).
macro_rules! math_int_preserving_cap {
    ($name:ident, $ic:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("math.", $ic).to_string(),
                    argc: Some(1),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                let x = get_number(&args, 0)?;
                crush_vm::rust_methods::call(concat!("math.", $ic), &[x]).map(Some)
            }
        }
    };
}

/// min / max. Two ints compare as i64. Otherwise both sides compare as f64,
/// the language's int/float ordering, and a single NaN is ignored (IEEE
/// minNum / maxNum). The chosen argument is returned as it is, so an int stays
/// an int (#797); on a tie the first argument is returned.
macro_rules! math_pick_cap {
    ($name:ident, $ic:expr, $first_wins:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("math.", $ic).to_string(),
                    argc: Some(2),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                let a = get_number(&args, 0)?;
                let b = get_number(&args, 1)?;
                let first_wins: fn(std::cmp::Ordering) -> bool = $first_wins;
                let pick_a = match (&a, &b) {
                    (Value::Int(x), Value::Int(y)) => first_wins(x.cmp(y)),
                    _ => {
                        let (x, y) = (as_f64(&a), as_f64(&b));
                        if y.is_nan() {
                            true
                        } else if x.is_nan() {
                            false
                        } else {
                            first_wins(x.partial_cmp(&y).expect("neither is NaN"))
                        }
                    }
                };
                Ok(Some(if pick_a { a } else { b }))
            }
        }
    };
}

fn as_f64(v: &Value) -> f64 {
    match v {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        _ => unreachable!("get_number returns Int or Float"),
    }
}

math_unary_cap!(MathSqrtCap, "sqrt", |x| shared_math_unary("math.sqrt", x));
math_int_preserving_cap!(MathAbsCap, "abs");
math_int_preserving_cap!(MathFloorCap, "floor");
math_int_preserving_cap!(MathCeilCap, "ceil");
math_int_preserving_cap!(MathRoundCap, "round");

/// `math.trunc`: an int stays an int (#797); a float truncates toward zero.
pub struct MathTruncCap;
impl HostCap for MathTruncCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "math.trunc".to_string(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        Ok(Some(match get_number(&args, 0)? {
            Value::Float(f) => Value::Float(f.trunc()),
            int => int,
        }))
    }
}
math_unary_cap!(MathSinCap, "sin", f64::sin);
math_unary_cap!(MathCosCap, "cos", f64::cos);
math_unary_cap!(MathTanCap, "tan", f64::tan);

math_binary_cap!(MathPowCap, "pow", shared_math_pow);
math_pick_cap!(MathMinCap, "min", |o| o.is_le());
math_pick_cap!(MathMaxCap, "max", |o| o.is_ge());

pub struct MathPiCap;
impl HostCap for MathPiCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "math.pi".to_string(),
            argc: Some(0),
            returns: true,
        }
    }
    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        Ok(Some(Value::Float(std::f64::consts::PI)))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// RNG Capabilities (math.random, math.random_int, math.seed)
// ─────────────────────────────────────────────────────────────────────────────

/// Simple SplitMix64 PRNG — dependency-free, good enough for game shuffles.
/// State is a single u64, updated by the SplitMix64 algorithm.
pub(crate) struct RngState(u64);
type SharedRng = Arc<Mutex<RngState>>;

impl RngState {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// SplitMix64 next — returns a u64 and updates state.
    fn next_u64(&mut self) -> u64 {
        let z = self.0.wrapping_add(0x9E3779B97F4A7C15);
        self.0 = z;
        let mut x = z;
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
        x ^ (x >> 31)
    }

    /// Next float in [0, 1)
    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
    }

    /// Next int in [lo, hi), including ranges spanning the full i64 domain.
    fn next_int(&mut self, lo: i64, hi: i64) -> i64 {
        let range = (hi as i128 - lo as i128) as u128;
        let offset = (self.next_u64() as u128 % range) as i128;
        (lo as i128 + offset) as i64
    }
}

pub struct MathRandomCap {
    rng: SharedRng,
}
impl HostCap for MathRandomCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "math.random".to_string(),
            argc: Some(0),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if !args.is_empty() {
            return Err("math.random: expected 0 arguments".to_string());
        }
        Ok(Some(Value::Float(self.rng.lock().unwrap().next_f64())))
    }
}

pub struct MathRandomIntCap {
    rng: SharedRng,
}
impl HostCap for MathRandomIntCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "math.random_int".to_string(),
            argc: Some(2),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let lo = match args.first() {
            Some(Value::Int(i)) => *i,
            _ => return Err("math.random_int: missing lo (int)".to_string()),
        };
        let hi = match args.get(1) {
            Some(Value::Int(i)) => *i,
            _ => return Err("math.random_int: missing hi (int)".to_string()),
        };
        if lo >= hi {
            return Err(format!("math.random_int: expected lo < hi, got {lo}..{hi}"));
        }
        let value = self.rng.lock().unwrap().next_int(lo, hi);
        Ok(Some(Value::Int(value)))
    }
}

pub struct MathSeedCap {
    rng: SharedRng,
}
impl HostCap for MathSeedCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "math.seed".to_string(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if args.len() != 1 {
            return Err("math.seed: expected exactly 1 argument".to_string());
        }
        let seed = match args.first() {
            Some(Value::Int(i)) => *i,
            _ => return Err("math.seed: expected an integer seed".to_string()),
        };
        *self.rng.lock().unwrap() = RngState::new(seed as u64);
        Ok(Some(Value::Int(seed)))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Conversion Capabilities
// ─────────────────────────────────────────────────────────────────────────────

macro_rules! conv_cap {
    ($name:ident, $ic:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("conv.", $ic).to_string(),
                    argc: Some($argc),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                $body(&args)
            }
        }
    };
}

conv_cap!(ConvToIntCap, "to_int", 1, |args: &[Value]| {
    let v = &args[0];
    let result = match v {
        Value::Int(i) => Value::Int(*i),
        Value::Float(f) => Value::Int(*f as i64),
        Value::Str(s) => s.trim().parse().map(Value::Int).unwrap_or(Value::Null),
        Value::Null => Value::Int(0),
        _ => Value::Null,
    };
    Ok(Some(result))
});

conv_cap!(ConvToFloatCap, "to_float", 1, |args: &[Value]| {
    let v = &args[0];
    let result = match v {
        Value::Int(i) => Value::Float(*i as f64),
        Value::Float(f) => Value::Float(*f),
        Value::Str(s) => s.trim().parse().map(Value::Float).unwrap_or(Value::Null),
        Value::Null => Value::Float(0.0),
        _ => Value::Null,
    };
    Ok(Some(result))
});

conv_cap!(ConvToStrCap, "to_str", 1, |args: &[Value]| {
    let v = &args[0];
    let result = Value::Str(value_to_string(v));
    Ok(Some(result))
});

conv_cap!(ConvToBoolCap, "to_bool", 1, |args: &[Value]| {
    let v = &args[0];
    let result = match v {
        Value::Bool(b) => Value::Bool(*b),
        Value::Int(i) => Value::Int(if *i != 0 { 1 } else { 0 }),
        Value::Float(f) => Value::Int(if *f != 0.0 { 1 } else { 0 }),
        Value::Str(s) => Value::Int(if s.is_empty() { 0 } else { 1 }),
        Value::Null => Value::Int(0),
        Value::Array(a) => Value::Int(if a.borrow().is_empty() { 0 } else { 1 }),
        Value::Tuple(t) => Value::Int(if t.is_empty() { 0 } else { 1 }),
        Value::List(l) => Value::Int(if l.borrow().is_empty() { 0 } else { 1 }),
        Value::Vector(v) => Value::Int(if v.borrow().is_empty() { 0 } else { 1 }),
        Value::Set(s) => Value::Int(if s.borrow().is_empty() { 0 } else { 1 }),
        Value::Map(m) => Value::Int(if m.borrow().is_empty() { 0 } else { 1 }),
        Value::Error(_) => Value::Int(1),
        Value::Bytes(b) => Value::Int(if b.is_empty() { 0 } else { 1 }),
        Value::Handle(_) => Value::Int(1),
        Value::Func(_) => Value::Int(1),
        _ => Value::Int(0),
    };
    Ok(Some(result))
});

conv_cap!(ConvParseIntCap, "parse_int", 2, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let radix = get_int(args, 1).unwrap_or(10);
    if !(2..=36).contains(&radix) {
        return Err(format!("conv.parse_int: radix must be 2..=36, got {radix}"));
    }
    let result = i64::from_str_radix(s.trim(), radix as u32)
        .map(Value::Int)
        .unwrap_or(Value::Null);
    Ok(Some(result))
});

conv_cap!(ConvParseFloatCap, "parse_float", 1, |args: &[Value]| {
    let s = get_str(args, 0)?;
    let result = s
        .trim()
        .parse::<f64>()
        .map(Value::Float)
        .unwrap_or(Value::Null);
    Ok(Some(result))
});

conv_cap!(ConvTypeOfCap, "type_of", 1, |args: &[Value]| {
    let v = &args[0];
    let type_name = match v {
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "string",
        Value::Null => "null",
        Value::Map(_) => "map",
        Value::Array(_) => "array",
        Value::Tuple(_) => "tuple",
        Value::List(_) => "list",
        Value::Vector(_) => "vector",
        Value::Set(_) => "set",
        Value::Error(_) => "error",
        Value::Bytes(_) => "bytes",
        Value::Handle(_) => "handle",
        Value::Func(_) => "function",
        _ => "unknown",
    };
    Ok(Some(Value::Str(type_name.to_string())))
});

// ─────────────────────────────────────────────────────────────────────────────
// Collections Capabilities (array-only)
// ─────────────────────────────────────────────────────────────────────────────

macro_rules! coll_cap {
    ($name:ident, $ic:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("collections.", $ic).to_string(),
                    argc: Some($argc),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                $body(&args)
            }
        }
    };
}

coll_cap!(CollLenCap, "len", 1, |args: &[Value]| {
    let v = &args[0];
    let len = match v {
        Value::Array(a) => a.borrow().len() as i64,
        // Characters, as `len` and `str.len` count them (#632).
        Value::Str(s) => crush_vm::str_len::str_len(s),
        Value::Map(m) => m.borrow().len() as i64,
        _ => return Err("collections.len: expected array, map, or string".to_string()),
    };
    Ok(Some(Value::Int(len)))
});

coll_cap!(CollReverseCap, "reverse", 1, |args: &[Value]| {
    let v = &args[0];
    match v {
        Value::Array(a) => {
            let mut arr = a.borrow().clone();
            arr.reverse();
            Ok(Some(Value::new_array(arr)))
        }
        _ => Err("collections.reverse: expected array".to_string()),
    }
});

coll_cap!(CollIncludesCap, "includes", 2, |args: &[Value]| {
    let v = &args[0];
    let needle = &args[1];
    let found = match v {
        Value::Array(a) => a.borrow().iter().any(|x| x == needle),
        _ => return Err("collections.includes: expected array".to_string()),
    };
    Ok(Some(Value::Int(if found { 1 } else { 0 })))
});

coll_cap!(CollFlattenCap, "flatten", 1, |args: &[Value]| {
    let v = &args[0];
    match v {
        Value::Array(a) => {
            let mut flat = Vec::new();
            for item in a.borrow().iter() {
                match item {
                    Value::Array(inner) => flat.extend(inner.borrow().clone()),
                    _ => flat.push(item.clone()),
                }
            }
            Ok(Some(Value::new_array(flat)))
        }
        _ => Err("collections.flatten: expected array".to_string()),
    }
});

coll_cap!(CollChunkCap, "chunk", 2, |args: &[Value]| {
    let v = &args[0];
    let size = get_int(args, 1)?;
    if size <= 0 {
        return Err(format!("collections.chunk: size must be > 0, got {size}"));
    }
    let size = saturating_usize(size);
    match v {
        Value::Array(a) => {
            let chunks: Vec<Value> = a
                .borrow()
                .chunks(size)
                .map(|c| Value::new_array(c.to_vec()))
                .collect();
            Ok(Some(Value::new_array(chunks)))
        }
        _ => Err("collections.chunk: expected array".to_string()),
    }
});

coll_cap!(CollZipCap, "zip", 2, |args: &[Value]| {
    let a = match &args[0] {
        Value::Array(a) => a.clone(),
        _ => return Err("collections.zip: expected array".to_string()),
    };
    let b = match &args[1] {
        Value::Array(b) => b.clone(),
        _ => return Err("collections.zip: expected array".to_string()),
    };
    let pairs: Vec<Value> = a
        .borrow()
        .iter()
        .zip(b.borrow().iter())
        .map(|(x, y)| Value::new_array(vec![x.clone(), y.clone()]))
        .collect();
    Ok(Some(Value::new_array(pairs)))
});

coll_cap!(CollUniqueCap, "unique", 1, |args: &[Value]| {
    let v = &args[0];
    match v {
        Value::Array(a) => {
            let mut seen = Vec::new();
            let mut result = Vec::new();
            for item in a.borrow().iter() {
                if !seen.iter().any(|s| s == item) {
                    seen.push(item.clone());
                    result.push(item.clone());
                }
            }
            Ok(Some(Value::new_array(result)))
        }
        _ => Err("collections.unique: expected array".to_string()),
    }
});

// ─────────────────────────────────────────────────────────────────────────────
// JSON Capabilities
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(feature = "stdlib")]
use serde_json;

#[cfg(feature = "stdlib")]
macro_rules! json_cap {
    ($name:ident, $ic:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("json.", $ic).to_string(),
                    argc: Some($argc),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                $body(&args)
            }
        }
    };
}

// (The previous local `value_to_json` thin-wrapper that delegated to
// `crate::util::value_to_json` has been deleted. The canonical JSON
// conversion path is now `impl serde::Serialize for Value` on
// `crush_vm::vm::Value`; `serde_json::to_string(&args[0]).map_err(...)?`
// in the `json.stringify*` caps below invokes that trait impl
// directly — single source of truth, no helper needed.)

// (The previous local `json_to_value` thin-wrapper that duplicated
// the canonical JSON-from-`Value` parsing path has been deleted. The
// canonical inverse is now `impl serde::Deserialize for Value` in
// `crush-vm/src/vm.rs` (placed next to the existing `impl Serialize`
// and `impl Display` — three canonical traits on `Value`). `json.parse`
// below invokes `serde_json::from_str::<Value>(&s)` directly, so
// every JSON consumer (the cap, future parsers) goes through the
// single source of truth.
//
// Note: this also fixes a pre-existing bug in the deleted `json_to_value`
// where JSON objects were silently mapped to `Value::Null` ("// No map
// support yet"). The canonical Deserialize impl dispatches `visit_map`
// to `Value::new_map(...)` correctly, so JSON objects now parse into
// Crush maps without any per-call-site workaround.)

#[cfg(feature = "stdlib")]
json_cap!(JsonParseCap, "parse", 1, |args: &[Value]| {
    let s = get_str(args, 0)?;
    // **Canonical path**: route through `impl serde::Deserialize for Value`
    // (defined on `crush_vm::vm::Value`) — no helper. `serde_json::from_str::<Value>`
    // invokes the trait impl directly via the visitor pattern.
    let parsed: Value = serde_json::from_str(&s).map_err(|e| format!("json.parse: {}", e))?;
    Ok(Some(parsed))
});

#[cfg(feature = "stdlib")]
json_cap!(JsonStringifyCap, "stringify", 1, |args: &[Value]| {
    // **Canonical path**: route through `impl serde::Serialize for Value`
    // (defined on `crush_vm::vm::Value`) — no helper. The previous local
    // `value_to_json` wrapper that delegated to `crate::util::value_to_json`
    // has been deleted; `serde_json::to_string(&args[0])` invokes the
    // trait impl directly so JSON produced here is identical to JSON
    // produced by `db.query` and `message_bus.publish`.
    let s = serde_json::to_string(&args[0]).map_err(|e| format!("json.stringify: {}", e))?;
    Ok(Some(Value::Str(s)))
});

#[cfg(feature = "stdlib")]
json_cap!(
    JsonStringifyPrettyCap,
    "stringify_pretty",
    1,
    |args: &[Value]| {
        // See `JsonStringifyCap` above for the canonical-path rationale.
        let s = serde_json::to_string_pretty(&args[0])
            .map_err(|e| format!("json.stringify_pretty: {}", e))?;
        Ok(Some(Value::Str(s)))
    }
);

// ─────────────────────────────────────────────────────────────────────────────
// Path Capabilities
// ─────────────────────────────────────────────────────────────────────────────

macro_rules! path_cap {
    ($name:ident, $ic:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("path.", $ic).to_string(),
                    argc: Some($argc),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                $body(&args)
            }
        }
    };
}

path_cap!(PathJoinCap, "join", 2, |args: &[Value]| {
    let base = get_str(args, 0)?;
    let part = get_str(args, 1)?;
    let joined = std::path::Path::new(&base).join(&part);
    Ok(Some(Value::Str(joined.to_string_lossy().into_owned())))
});

path_cap!(PathDirnameCap, "dirname", 1, |args: &[Value]| {
    let p = get_str(args, 0)?;
    let dir = std::path::Path::new(&p)
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Some(Value::Str(dir)))
});

path_cap!(PathBasenameCap, "basename", 1, |args: &[Value]| {
    let p = get_str(args, 0)?;
    let name = std::path::Path::new(&p)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Some(Value::Str(name)))
});

path_cap!(PathExtensionCap, "extension", 1, |args: &[Value]| {
    let p = get_str(args, 0)?;
    let ext = std::path::Path::new(&p)
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Some(Value::Str(ext)))
});

path_cap!(PathIsAbsoluteCap, "is_absolute", 1, |args: &[Value]| {
    let p = get_str(args, 0)?;
    Ok(Some(Value::Int(
        if std::path::Path::new(&p).is_absolute() {
            1
        } else {
            0
        },
    )))
});

path_cap!(PathNormalizeCap, "normalize", 1, |args: &[Value]| {
    let p = get_str(args, 0)?;
    let path = std::path::Path::new(&p);
    let mut components = Vec::new();
    for component in path.components() {
        use std::path::Component;
        match component {
            Component::ParentDir => match components.last() {
                Some(Component::Normal(_)) => {
                    components.pop();
                }
                // `/..` is `/`.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                // Nothing left to cancel: the path leaves its start.
                _ => components.push(component),
            },
            Component::CurDir => {}
            other => components.push(other),
        }
    }
    let normalized: std::path::PathBuf = components.iter().collect();
    Ok(Some(Value::Str(normalized.to_string_lossy().into_owned())))
});

path_cap!(PathStemCap, "stem", 1, |args: &[Value]| {
    let p = get_str(args, 0)?;
    let stem = std::path::Path::new(&p)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Some(Value::Str(stem)))
});

// ─────────────────────────────────────────────────────────────────────────────
// Regex Capabilities
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(feature = "stdlib")]
macro_rules! regex_cap {
    ($name:ident, $ic:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: concat!("regex.", $ic).to_string(),
                    argc: Some($argc),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                $body(&args)
            }
        }
    };
}

#[cfg(feature = "stdlib")]
regex_cap!(RegexTestCap, "test", 2, |args: &[Value]| {
    let pattern = get_str(args, 0)?;
    let text = get_str(args, 1)?;
    let re =
        regex::Regex::new(&pattern).map_err(|e| format!("regex.test: invalid pattern: {}", e))?;
    Ok(Some(Value::Int(if re.is_match(&text) { 1 } else { 0 })))
});

#[cfg(feature = "stdlib")]
regex_cap!(RegexMatchCap, "match", 2, |args: &[Value]| {
    let pattern = get_str(args, 0)?;
    let text = get_str(args, 1)?;
    let re =
        regex::Regex::new(&pattern).map_err(|e| format!("regex.match: invalid pattern: {}", e))?;
    let groups: Vec<Value> = re
        .captures(&text)
        .map(|caps| {
            caps.iter()
                .map(|m| {
                    m.map(|m| Value::Str(m.as_str().to_string()))
                        .unwrap_or(Value::Null)
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Some(Value::new_array(groups)))
});

#[cfg(feature = "stdlib")]
regex_cap!(RegexFindAllCap, "find_all", 2, |args: &[Value]| {
    let pattern = get_str(args, 0)?;
    let text = get_str(args, 1)?;
    let re = regex::Regex::new(&pattern)
        .map_err(|e| format!("regex.find_all: invalid pattern: {}", e))?;
    let matches: Vec<Value> = re
        .find_iter(&text)
        .map(|m| Value::Str(m.as_str().to_string()))
        .collect();
    Ok(Some(Value::new_array(matches)))
});

#[cfg(feature = "stdlib")]
regex_cap!(RegexReplaceCap, "replace", 3, |args: &[Value]| {
    let pattern = get_str(args, 0)?;
    let text = get_str(args, 1)?;
    let replacement = get_str(args, 2)?;
    let re = regex::Regex::new(&pattern)
        .map_err(|e| format!("regex.replace: invalid pattern: {}", e))?;
    let result = re.replace_all(&text, replacement.as_str()).into_owned();
    Ok(Some(Value::Str(result)))
});

#[cfg(feature = "stdlib")]
regex_cap!(RegexSplitCap, "split", 2, |args: &[Value]| {
    let pattern = get_str(args, 0)?;
    let text = get_str(args, 1)?;
    let re =
        regex::Regex::new(&pattern).map_err(|e| format!("regex.split: invalid pattern: {}", e))?;
    let parts: Vec<Value> = re.split(&text).map(|s| Value::Str(s.to_string())).collect();
    Ok(Some(Value::new_array(parts)))
});

#[cfg(feature = "stdlib")]
std_cap!(
    CompressGzipCap,
    "compress.gzip",
    Some(1),
    |args: &[Value]| {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;
        let input: Vec<u8> = match &args[0] {
            Value::Bytes(b) => b.clone(),
            Value::Str(s) => s.as_bytes().to_vec(),
            other => {
                return Err(format!(
                    "compress.gzip: expected str or bytes, got {}",
                    other.type_name()
                ));
            }
        };
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&input)
            .map_err(|e| format!("compress.gzip: {e}"))?;
        let out = enc.finish().map_err(|e| format!("compress.gzip: {e}"))?;
        Ok(Some(Value::Bytes(out)))
    }
);

#[cfg(feature = "stdlib")]
std_cap!(
    CompressGunzipCap,
    "compress.gunzip",
    Some(1),
    |args: &[Value]| {
        use flate2::read::GzDecoder;
        use std::io::Read;
        let Value::Bytes(input) = &args[0] else {
            return Err(format!(
                "compress.gunzip: expected bytes, got {}",
                args[0].type_name()
            ));
        };
        let dec = GzDecoder::new(input.as_slice());
        let mut out = Vec::new();
        dec.take((MAX_STDLIB_ALLOC_BYTES as u64) + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("compress.gunzip: {e}"))?;
        if out.len() > MAX_STDLIB_ALLOC_BYTES {
            return Err(format!(
                "compress.gunzip: decompressed output exceeds the {MAX_STDLIB_ALLOC_BYTES}-byte limit"
            ));
        }
        Ok(Some(Value::Bytes(out)))
    }
);

math_unary_cap!(MathLogCap, "log", f64::ln);
math_unary_cap!(MathLog10Cap, "log10", f64::log10);
math_unary_cap!(MathExpCap, "exp", f64::exp);
math_binary_cap!(MathAtan2Cap, "atan2", f64::atan2);

std_cap!(MathIsNanCap, "math.is_nan", Some(1), |args: &[Value]| {
    Ok(Some(Value::Bool(match &args[0] {
        Value::Float(f) => f.is_nan(),
        Value::Int(_) => false,
        other => {
            return Err(format!(
                "math.is_nan: expected number, got {}",
                other.type_name()
            ));
        }
    })))
});

std_cap!(MathIsInfCap, "math.is_inf", Some(1), |args: &[Value]| {
    Ok(Some(Value::Bool(match &args[0] {
        Value::Float(f) => f.is_infinite(),
        Value::Int(_) => false,
        other => {
            return Err(format!(
                "math.is_inf: expected number, got {}",
                other.type_name()
            ));
        }
    })))
});

std_cap!(IntParseCap, "int.parse", None, |args: &[Value]| {
    if args.is_empty() || args.len() > 2 {
        return Err(format!(
            "int.parse: expected 1 or 2 arguments (str, radix?), got {}",
            args.len()
        ));
    }
    let s = get_str(args, 0)?;
    let radix = match args.get(1) {
        None | Some(Value::Null) => 10u32,
        Some(Value::Int(r)) if (2..=36).contains(r) => *r as u32,
        Some(other) => {
            return Err(format!(
                "int.parse: radix must be an int in 2..=36, got {other}"
            ));
        }
    };
    let n = i64::from_str_radix(s.trim(), radix)
        .map_err(|e| format!("int.parse '{s}' (radix {radix}): {e}"))?;
    Ok(Some(Value::Int(n)))
});

// Structured error helpers (`err.new`, `err.kind`, `err.message`, `err.code`)
// for programmatic `try`/`catch` handling without substring matching.
std_cap!(ErrNewCap, "err.new", None, |args: &[Value]| {
    if args.len() < 2 || args.len() > 3 {
        return Err(format!(
            "err.new: expected 2 or 3 arguments (kind, message, code?), got {}",
            args.len()
        ));
    }
    let kind = get_str(args, 0)?;
    let message = get_str(args, 1)?;
    let code = args.get(2).cloned().unwrap_or(Value::Null);
    Ok(Some(Value::new_map([
        ("kind".to_string(), Value::Str(kind)),
        ("message".to_string(), Value::Str(message)),
        ("code".to_string(), code),
    ])))
});

fn parse_error_parts(v: &Value) -> (String, String, Value) {
    match v {
        Value::Map(m) => {
            let g = m.borrow();
            let kind = g
                .get("kind")
                .map(crate::caps::value_as_text)
                .unwrap_or_else(|| "Error".to_string());
            let msg = g
                .get("message")
                .map(crate::caps::value_as_text)
                .unwrap_or_default();
            let code = g.get("code").cloned().unwrap_or(Value::Null);
            (kind, msg, code)
        }
        Value::Error(s) | Value::Str(s) => {
            if let Some((prefix, rest)) = s.split_once(": ") {
                (prefix.to_string(), rest.to_string(), Value::Null)
            } else {
                ("Error".to_string(), s.clone(), Value::Null)
            }
        }
        other => (
            "Error".to_string(),
            crate::caps::value_as_text(other),
            Value::Null,
        ),
    }
}

std_cap!(ErrKindCap, "err.kind", Some(1), |args: &[Value]| {
    Ok(Some(Value::Str(parse_error_parts(&args[0]).0)))
});

std_cap!(ErrMessageCap, "err.message", Some(1), |args: &[Value]| {
    Ok(Some(Value::Str(parse_error_parts(&args[0]).1)))
});

std_cap!(ErrCodeCap, "err.code", Some(1), |args: &[Value]| {
    Ok(Some(parse_error_parts(&args[0]).2))
});

#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;
    use crush_vm::HostCaps;

    fn setup_caps() -> HostCaps {
        let mut caps = HostCaps::new();
        register(&mut caps);
        caps
    }

    #[test]
    fn pure_stdlib_essentials_bytes_math_int_gzip_and_err() {
        let caps = setup_caps();

        // bytes hex/base64/get/concat
        let b = Value::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]);
        let hex = caps
            .get("bytes.to_hex")
            .unwrap()
            .call(vec![b.clone()])
            .unwrap()
            .unwrap();
        assert_eq!(hex, Value::Str("deadbeef".into()));
        assert_eq!(
            caps.get("bytes.from_hex").unwrap().call(vec![hex]).unwrap(),
            Some(b.clone())
        );
        let b64 = caps
            .get("bytes.to_base64")
            .unwrap()
            .call(vec![b.clone()])
            .unwrap()
            .unwrap();
        assert_eq!(b64, Value::Str("3q2+7w==".into()));
        assert_eq!(
            caps.get("bytes.from_base64")
                .unwrap()
                .call(vec![b64])
                .unwrap(),
            Some(b.clone())
        );
        assert_eq!(
            caps.get("bytes.get")
                .unwrap()
                .call(vec![b, Value::Int(2)])
                .unwrap(),
            Some(Value::Int(0xBE))
        );
        assert_eq!(
            caps.get("bytes.concat")
                .unwrap()
                .call(vec![Value::Bytes(vec![1, 2]), Value::Bytes(vec![3, 4])])
                .unwrap(),
            Some(Value::Bytes(vec![1, 2, 3, 4]))
        );

        // math + int.parse
        assert_eq!(
            caps.get("math.log10")
                .unwrap()
                .call(vec![Value::Int(1000)])
                .unwrap(),
            Some(Value::Float(3.0))
        );
        assert_eq!(
            caps.get("math.is_nan")
                .unwrap()
                .call(vec![Value::Float(f64::NAN)])
                .unwrap(),
            Some(Value::Bool(true))
        );
        assert_eq!(
            caps.get("math.is_inf")
                .unwrap()
                .call(vec![Value::Float(f64::INFINITY)])
                .unwrap(),
            Some(Value::Bool(true))
        );
        assert_eq!(
            caps.get("int.parse")
                .unwrap()
                .call(vec![Value::Str("ff".into()), Value::Int(16)])
                .unwrap(),
            Some(Value::Int(255))
        );

        // compress.gzip / gunzip
        let gz = caps
            .get("compress.gzip")
            .unwrap()
            .call(vec![Value::Str("hello gzip".into())])
            .unwrap()
            .unwrap();
        assert_eq!(
            caps.get("compress.gunzip").unwrap().call(vec![gz]).unwrap(),
            Some(Value::Bytes(b"hello gzip".to_vec()))
        );

        // structured errors
        let e = caps
            .get("err.new")
            .unwrap()
            .call(vec![
                Value::Str("NotFound".into()),
                Value::Str("missing".into()),
                Value::Int(404),
            ])
            .unwrap()
            .unwrap();
        assert_eq!(
            caps.get("err.kind").unwrap().call(vec![e.clone()]).unwrap(),
            Some(Value::Str("NotFound".into()))
        );
        assert_eq!(
            caps.get("err.message")
                .unwrap()
                .call(vec![e.clone()])
                .unwrap(),
            Some(Value::Str("missing".into()))
        );
        assert_eq!(
            caps.get("err.code").unwrap().call(vec![e]).unwrap(),
            Some(Value::Int(404))
        );
    }

    // CRUSH-181: boundary arguments must give a runtime error, never panic or
    // abort the host on an unbounded allocation.
    #[test]
    fn stdlib_caps_reject_negative_and_huge_arguments() {
        let caps = setup_caps();
        let call = |name: &str, args: Vec<Value>| caps.get(name).expect(name).call(args);

        // Negatives must error, not wrap to a huge `usize` and abort.
        for n in [-1i64, i64::MIN] {
            assert!(
                call("str.repeat", vec![Value::Str("ab".into()), Value::Int(n)]).is_err(),
                "repeat({n})"
            );
            assert!(
                call(
                    "str.pad_left",
                    vec![
                        Value::Str("x".into()),
                        Value::Int(n),
                        Value::Str(" ".into())
                    ]
                )
                .is_err(),
                "pad_left({n})"
            );
            assert!(
                call(
                    "str.pad_right",
                    vec![
                        Value::Str("x".into()),
                        Value::Int(n),
                        Value::Str(" ".into())
                    ]
                )
                .is_err(),
                "pad_right({n})"
            );
            assert!(
                call("buffer.alloc", vec![Value::Int(n)]).is_err(),
                "buffer.alloc({n})"
            );
            assert!(
                call(
                    "collections.chunk",
                    vec![Value::new_array(vec![Value::Int(1)]), Value::Int(n)]
                )
                .is_err(),
                "chunk({n})"
            );
        }

        // Huge sizes must error before allocating (they used to abort the host).
        for n in [i64::MAX, 4_000_000_000] {
            assert!(
                call("str.repeat", vec![Value::Str("a".into()), Value::Int(n)]).is_err(),
                "repeat({n})"
            );
            assert!(
                call(
                    "str.pad_left",
                    vec![
                        Value::Str("x".into()),
                        Value::Int(n),
                        Value::Str(" ".into())
                    ]
                )
                .is_err(),
                "pad_left({n})"
            );
            assert!(
                call("buffer.alloc", vec![Value::Int(n)]).is_err(),
                "buffer.alloc({n})"
            );
        }

        // A bad radix must error, not panic inside `from_str_radix`.
        for r in [0i64, 1, 37, -1, i64::MAX] {
            assert!(
                call(
                    "conv.parse_int",
                    vec![Value::Str("10".into()), Value::Int(r)]
                )
                .is_err(),
                "parse_int radix {r}"
            );
        }

        // Valid calls still work.
        assert_eq!(
            call("str.repeat", vec![Value::Str("ab".into()), Value::Int(2)]).unwrap(),
            Some(Value::Str("abab".into()))
        );
        assert_eq!(
            call(
                "str.pad_left",
                vec![
                    Value::Str("x".into()),
                    Value::Int(3),
                    Value::Str("-".into())
                ]
            )
            .unwrap(),
            Some(Value::Str("--x".into()))
        );
        assert_eq!(
            call(
                "conv.parse_int",
                vec![Value::Str("ff".into()), Value::Int(16)]
            )
            .unwrap(),
            Some(Value::Int(255))
        );
        assert_eq!(
            call("buffer.alloc", vec![Value::Int(4)]).unwrap().unwrap(),
            Value::new_vector(vec![Value::Int(0); 4])
        );
    }

    #[test]
    fn path_normalize_keeps_the_root_and_leading_dotdot() {
        let caps = setup_caps();
        let cap = caps.get("path.normalize").unwrap();
        for (input, expected) in [
            ("a/b/../c", "a/c"),
            ("./a//b/", "a/b"),
            ("a/..", ""),
            // CRUSH-185: `..` used to pop the root, making the path relative.
            ("/../etc", "/etc"),
            ("/a/../../b", "/b"),
            ("/..", "/"),
            // ... and was dropped when there was nothing before it.
            ("../a", "../a"),
            ("a/../../b", "../b"),
            ("../../a/../b", "../../b"),
        ] {
            assert_eq!(
                cap.call(vec![Value::Str(input.into())]).unwrap(),
                Some(Value::Str(expected.into())),
                "{input}"
            );
        }
    }

    #[test]
    fn test_str_split() {
        let caps = setup_caps();
        let cap = caps.get("str.split").unwrap();
        let result = cap
            .call(vec![
                Value::Str("a,b,c".to_string()),
                Value::Str(",".to_string()),
            ])
            .unwrap();
        match result {
            Some(Value::Array(arr)) => {
                assert_eq!(arr.borrow().len(), 3);
                assert_eq!(arr.borrow()[0], Value::Str("a".to_string()));
                assert_eq!(arr.borrow()[1], Value::Str("b".to_string()));
                assert_eq!(arr.borrow()[2], Value::Str("c".to_string()));
            }
            _ => panic!("expected array"),
        }
    }

    #[test]
    fn test_str_join() {
        let caps = setup_caps();
        let cap = caps.get("str.join").unwrap();
        let result = cap
            .call(vec![
                Value::new_array(vec![
                    Value::Str("a".to_string()),
                    Value::Str("b".to_string()),
                ]),
                Value::Str("-".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Str("a-b".to_string())));
    }

    #[test]
    fn test_str_trim() {
        let caps = setup_caps();
        let cap = caps.get("str.trim").unwrap();
        let result = cap.call(vec![Value::Str("  hello  ".to_string())]).unwrap();
        assert_eq!(result, Some(Value::Str("hello".to_string())));
    }

    #[test]
    fn test_str_replace() {
        let caps = setup_caps();
        let cap = caps.get("str.replace").unwrap();
        let result = cap
            .call(vec![
                Value::Str("hello world".to_string()),
                Value::Str("world".to_string()),
                Value::Str("rust".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Str("hello rust".to_string())));
    }

    #[test]
    fn test_str_contains() {
        let caps = setup_caps();
        let cap = caps.get("str.contains").unwrap();
        let result = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Str("ell".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Bool(true)));
        let result = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Str("xyz".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Bool(false)));
    }

    #[test]
    fn test_str_starts_ends_with() {
        let caps = setup_caps();
        let cap = caps.get("str.starts_with").unwrap();
        let result = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Str("he".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Bool(true)));

        let cap = caps.get("str.ends_with").unwrap();
        let result = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Str("lo".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Bool(true)));
    }

    #[test]
    fn test_str_to_upper_lower() {
        let caps = setup_caps();
        let cap = caps.get("str.to_upper").unwrap();
        let result = cap.call(vec![Value::Str("Hello".to_string())]).unwrap();
        assert_eq!(result, Some(Value::Str("HELLO".to_string())));

        let cap = caps.get("str.to_lower").unwrap();
        let result = cap.call(vec![Value::Str("Hello".to_string())]).unwrap();
        assert_eq!(result, Some(Value::Str("hello".to_string())));
    }

    #[test]
    fn test_str_pad() {
        let caps = setup_caps();
        let cap = caps.get("str.pad_left").unwrap();
        let result = cap
            .call(vec![
                Value::Str("5".to_string()),
                Value::Int(3),
                Value::Str("0".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Str("005".to_string())));

        let cap = caps.get("str.pad_right").unwrap();
        let result = cap
            .call(vec![
                Value::Str("5".to_string()),
                Value::Int(3),
                Value::Str("0".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Str("500".to_string())));
    }

    #[test]
    fn test_str_repeat() {
        let caps = setup_caps();
        let cap = caps.get("str.repeat").unwrap();
        let result = cap
            .call(vec![Value::Str("ab".to_string()), Value::Int(3)])
            .unwrap();
        assert_eq!(result, Some(Value::Str("ababab".to_string())));
    }

    #[test]
    fn test_str_substring() {
        let caps = setup_caps();
        let cap = caps.get("str.substring").unwrap();
        let result = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Int(1),
                Value::Int(4),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Str("ell".to_string())));
    }

    #[test]
    fn test_str_char_at() {
        let caps = setup_caps();
        let cap = caps.get("str.char_at").unwrap();
        let result = cap
            .call(vec![Value::Str("hello".to_string()), Value::Int(1)])
            .unwrap();
        assert_eq!(result, Some(Value::Str("e".to_string())));
    }

    #[test]
    fn test_str_index_of() {
        let caps = setup_caps();
        let cap = caps.get("str.index_of").unwrap();
        let result = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Str("l".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Int(2)));
        let result = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Str("z".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Int(-1)));
    }

    #[test]
    fn test_str_format() {
        let caps = setup_caps();
        let cap = caps.get("str.format").unwrap();
        let result = cap
            .call(vec![
                Value::Str("Hello {}!".to_string()),
                Value::Str("World".to_string()),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Str("Hello World!".to_string())));
        assert_eq!(cap.spec().argc, None, "str.format is variadic (#849)");
        let result = cap
            .call(vec![
                Value::Str("{}+{}={}".to_string()),
                Value::Int(1),
                Value::Str("{}".to_string()),
                Value::Float(3.5),
            ])
            .unwrap();
        assert_eq!(result, Some(Value::Str("1+{}=3.5".to_string())));
        assert!(cap.call(vec![]).unwrap_err().contains("str.format"));
    }

    #[test]
    fn test_math_sqrt() {
        let caps = setup_caps();
        let cap = caps.get("math.sqrt").unwrap();
        let result = cap.call(vec![Value::Int(16)]).unwrap();
        assert_eq!(result, Some(Value::Float(4.0)));
    }

    #[test]
    fn test_math_pow() {
        let caps = setup_caps();
        let cap = caps.get("math.pow").unwrap();
        let result = cap.call(vec![Value::Int(2), Value::Int(8)]).unwrap();
        assert_eq!(result, Some(Value::Float(256.0)));
    }

    #[test]
    fn test_math_abs() {
        let caps = setup_caps();
        let cap = caps.get("math.abs").unwrap();
        let result = cap.call(vec![Value::Int(-5)]).unwrap();
        assert_eq!(result, Some(Value::Int(5)));
        assert_eq!(
            cap.call(vec![Value::Float(-5.0)]).unwrap(),
            Some(Value::Float(5.0))
        );
        assert!(
            cap.call(vec![Value::Int(i64::MIN)])
                .unwrap_err()
                .contains("overflow")
        );
    }

    #[test]
    fn test_math_floor_ceil_round() {
        let caps = setup_caps();
        let cap = caps.get("math.floor").unwrap();
        assert_eq!(
            cap.call(vec![Value::Float(3.7)]).unwrap(),
            Some(Value::Float(3.0))
        );
        let cap = caps.get("math.ceil").unwrap();
        assert_eq!(
            cap.call(vec![Value::Float(3.2)]).unwrap(),
            Some(Value::Float(4.0))
        );
        let cap = caps.get("math.round").unwrap();
        assert_eq!(
            cap.call(vec![Value::Float(3.5)]).unwrap(),
            Some(Value::Float(4.0))
        );
        let cap = caps.get("math.trunc").unwrap();
        assert_eq!(
            cap.call(vec![Value::Float(3.9)]).unwrap(),
            Some(Value::Float(3.0))
        );
        assert_eq!(
            cap.call(vec![Value::Float(-3.9)]).unwrap(),
            Some(Value::Float(-3.0))
        );
        assert_eq!(
            cap.call(vec![Value::Int(-7)]).unwrap(),
            Some(Value::Int(-7))
        );
        assert!(matches!(
            cap.call(vec![Value::Float(f64::NAN)]).unwrap(),
            Some(Value::Float(v)) if v.is_nan()
        ));
        assert_eq!(
            cap.call(vec![Value::Float(f64::INFINITY)]).unwrap(),
            Some(Value::Float(f64::INFINITY))
        );
        assert_eq!(
            cap.call(vec![Value::Float(f64::NEG_INFINITY)]).unwrap(),
            Some(Value::Float(f64::NEG_INFINITY))
        );
        assert!(matches!(
            cap.call(vec![Value::Float(-0.0)]).unwrap(),
            Some(Value::Float(v)) if v == 0.0 && v.is_sign_negative()
        ));
    }

    #[test]
    fn test_math_trig() {
        let caps = setup_caps();
        let cap = caps.get("math.sin").unwrap();
        let result = cap.call(vec![Value::Float(0.0)]).unwrap();
        assert!(
            (match result.unwrap() {
                Value::Float(f) => f,
                _ => 0.0,
            } - 0.0)
                .abs()
                < 0.001
        );

        let cap = caps.get("math.cos").unwrap();
        let result = cap.call(vec![Value::Float(0.0)]).unwrap();
        assert!(
            (match result.unwrap() {
                Value::Float(f) => f,
                _ => 0.0,
            } - 1.0)
                .abs()
                < 0.001
        );
    }

    #[test]
    fn test_math_min_max() {
        let caps = setup_caps();
        let cap = caps.get("math.min").unwrap();
        assert_eq!(
            cap.call(vec![Value::Int(3), Value::Int(5)]).unwrap(),
            Some(Value::Int(3))
        );
        let cap = caps.get("math.max").unwrap();
        assert_eq!(
            cap.call(vec![Value::Int(3), Value::Int(5)]).unwrap(),
            Some(Value::Int(5))
        );
    }

    #[test]
    fn test_math_pi() {
        let caps = setup_caps();
        let cap = caps.get("math.pi").unwrap();
        let result = cap.call(vec![]).unwrap();
        assert!(
            (match result.unwrap() {
                Value::Float(f) => f,
                _ => 0.0,
            } - std::f64::consts::PI)
                .abs()
                < 0.001
        );
    }

    #[test]
    fn test_math_random_seed_replays_float_and_integer_sequence() {
        let first_caps = setup_caps();
        let second_caps = setup_caps();
        let first_default = first_caps.get("math.random").unwrap().call(vec![]).unwrap();
        let second_default = second_caps
            .get("math.random")
            .unwrap()
            .call(vec![])
            .unwrap();
        assert_eq!(
            first_default, second_default,
            "default seed must be deterministic"
        );

        let caps = setup_caps();
        let seed = caps.get("math.seed").unwrap();
        let random = caps.get("math.random").unwrap();
        let random_int = caps.get("math.random_int").unwrap();

        assert_eq!(
            seed.call(vec![Value::Int(123)]).unwrap(),
            Some(Value::Int(123))
        );
        let first_float = random.call(vec![]).unwrap();
        let first_int = random_int
            .call(vec![Value::Int(-4), Value::Int(7)])
            .unwrap();
        seed.call(vec![Value::Int(123)]).unwrap();
        assert_eq!(random.call(vec![]).unwrap(), first_float);
        assert_eq!(
            random_int
                .call(vec![Value::Int(-4), Value::Int(7)])
                .unwrap(),
            first_int
        );

        seed.call(vec![Value::Int(123)]).unwrap();
        let first_int = random_int
            .call(vec![Value::Int(-4), Value::Int(7)])
            .unwrap();
        seed.call(vec![Value::Int(123)]).unwrap();
        assert_eq!(
            random_int
                .call(vec![Value::Int(-4), Value::Int(7)])
                .unwrap(),
            first_int
        );

        match first_float {
            Some(Value::Float(value)) => assert!((0.0..1.0).contains(&value)),
            other => panic!("expected float in [0, 1), got {other:?}"),
        }
        match first_int {
            Some(Value::Int(value)) => assert!((-4..7).contains(&value)),
            other => panic!("expected integer in [-4, 7), got {other:?}"),
        }
    }

    #[test]
    fn test_math_random_int_rejects_invalid_range() {
        let caps = setup_caps();
        let random_int = caps.get("math.random_int").unwrap();
        let err = random_int
            .call(vec![Value::Int(5), Value::Int(5)])
            .expect_err("empty random_int ranges must be rejected");
        assert!(err.contains("lo < hi"), "unexpected error: {err}");

        let full = random_int
            .call(vec![Value::Int(i64::MIN), Value::Int(i64::MAX)])
            .expect("the full i64 range is valid");
        assert!(matches!(full, Some(Value::Int(_))));
    }

    // Conversion tests
    #[test]
    #[allow(clippy::approx_constant)] // asserts conv on the literal 3.14
    fn test_conv_to_int() {
        let caps = setup_caps();
        let cap = caps.get("conv.to_int").unwrap();
        assert_eq!(
            cap.call(vec![Value::Int(42)]).unwrap(),
            Some(Value::Int(42))
        );
        assert_eq!(
            cap.call(vec![Value::Float(3.14)]).unwrap(),
            Some(Value::Int(3))
        );
        assert_eq!(
            cap.call(vec![Value::Str("123".to_string())]).unwrap(),
            Some(Value::Int(123))
        );
        assert_eq!(cap.call(vec![Value::Null]).unwrap(), Some(Value::Int(0)));
    }

    #[test]
    #[allow(clippy::approx_constant)] // asserts conv on the literal 3.14
    fn test_conv_to_float() {
        let caps = setup_caps();
        let cap = caps.get("conv.to_float").unwrap();
        assert_eq!(
            cap.call(vec![Value::Int(42)]).unwrap(),
            Some(Value::Float(42.0))
        );
        assert_eq!(
            cap.call(vec![Value::Float(3.14)]).unwrap(),
            Some(Value::Float(3.14))
        );
        assert_eq!(
            cap.call(vec![Value::Str("2.5".to_string())]).unwrap(),
            Some(Value::Float(2.5))
        );
    }

    #[test]
    #[allow(clippy::approx_constant)] // asserts conv on the literal 3.14
    fn test_conv_to_str() {
        let caps = setup_caps();
        let cap = caps.get("conv.to_str").unwrap();
        assert_eq!(
            cap.call(vec![Value::Int(42)]).unwrap(),
            Some(Value::Str("42".to_string()))
        );
        assert_eq!(
            cap.call(vec![Value::Float(3.14)]).unwrap(),
            Some(Value::Str("3.14".to_string()))
        );
        // `Value::Null` now matches `io.print`'s formatter (literal `"null"`,
        // not `""`) — see `get_str` / `value_to_string` breadcrumbs in
        // `stdlib.rs`. Caps `str.join`, `str.format`, `conv.to_str`,
        // `path.*` all flow through this same path now.
        assert_eq!(
            cap.call(vec![Value::Null]).unwrap(),
            Some(Value::Str("null".to_string()))
        );
    }

    #[test]
    fn test_conv_to_bool() {
        let caps = setup_caps();
        let cap = caps.get("conv.to_bool").unwrap();
        assert_eq!(cap.call(vec![Value::Int(1)]).unwrap(), Some(Value::Int(1)));
        assert_eq!(cap.call(vec![Value::Int(0)]).unwrap(), Some(Value::Int(0)));
        assert_eq!(
            cap.call(vec![Value::Str("hello".to_string())]).unwrap(),
            Some(Value::Int(1))
        );
        assert_eq!(
            cap.call(vec![Value::Str("".to_string())]).unwrap(),
            Some(Value::Int(0))
        );
        assert_eq!(cap.call(vec![Value::Null]).unwrap(), Some(Value::Int(0)));
        assert_eq!(
            cap.call(vec![Value::new_array(vec![])]).unwrap(),
            Some(Value::Int(0))
        );
        assert_eq!(
            cap.call(vec![Value::new_array(vec![Value::Int(1)])])
                .unwrap(),
            Some(Value::Int(1))
        );
    }

    #[test]
    fn test_conv_parse_int() {
        let caps = setup_caps();
        let cap = caps.get("conv.parse_int").unwrap();
        assert_eq!(
            cap.call(vec![Value::Str("123".to_string()), Value::Int(10)])
                .unwrap(),
            Some(Value::Int(123))
        );
        assert_eq!(
            cap.call(vec![Value::Str("FF".to_string()), Value::Int(16)])
                .unwrap(),
            Some(Value::Int(255))
        );
        assert_eq!(
            cap.call(vec![Value::Str("abc".to_string()), Value::Int(10)])
                .unwrap(),
            Some(Value::Null)
        );
    }

    #[test]
    #[allow(clippy::approx_constant)] // asserts conv on the literal 3.14
    fn test_conv_parse_float() {
        let caps = setup_caps();
        let cap = caps.get("conv.parse_float").unwrap();
        assert_eq!(
            cap.call(vec![Value::Str("3.14".to_string())]).unwrap(),
            Some(Value::Float(3.14))
        );
    }

    #[test]
    fn test_conv_type_of() {
        let caps = setup_caps();
        let cap = caps.get("conv.type_of").unwrap();
        assert_eq!(
            cap.call(vec![Value::Int(1)]).unwrap(),
            Some(Value::Str("int".to_string()))
        );
        assert_eq!(
            cap.call(vec![Value::Float(1.0)]).unwrap(),
            Some(Value::Str("float".to_string()))
        );
        assert_eq!(
            cap.call(vec![Value::Str("x".to_string())]).unwrap(),
            Some(Value::Str("string".to_string()))
        );
        assert_eq!(
            cap.call(vec![Value::Null]).unwrap(),
            Some(Value::Str("null".to_string()))
        );
        assert_eq!(
            cap.call(vec![Value::new_array(vec![])]).unwrap(),
            Some(Value::Str("array".to_string()))
        );
    }

    // Collections tests
    #[test]
    fn test_coll_len() {
        let caps = setup_caps();
        let cap = caps.get("collections.len").unwrap();
        assert_eq!(
            cap.call(vec![Value::new_array(vec![Value::Int(1), Value::Int(2)])])
                .unwrap(),
            Some(Value::Int(2))
        );
        assert_eq!(
            cap.call(vec![Value::Str("hello".to_string())]).unwrap(),
            Some(Value::Int(5))
        );
    }

    #[test]
    fn coll_len_of_a_string_counts_characters() {
        let caps = setup_caps();
        let cap = caps.get("collections.len").unwrap();
        for (text, len) in [("", 0), ("abc", 3), ("héllo", 5), ("日本語", 3), ("😀", 1)] {
            assert_eq!(
                cap.call(vec![Value::Str(text.into())]).unwrap(),
                Some(Value::Int(len)),
                "{text}"
            );
        }
    }

    #[test]
    fn test_coll_reverse() {
        let caps = setup_caps();
        let cap = caps.get("collections.reverse").unwrap();
        let result = cap
            .call(vec![Value::new_array(vec![
                Value::Int(1),
                Value::Int(2),
                Value::Int(3),
            ])])
            .unwrap();
        assert_eq!(
            result,
            Some(Value::new_array(vec![
                Value::Int(3),
                Value::Int(2),
                Value::Int(1)
            ]))
        );
    }

    #[test]
    fn test_coll_includes() {
        let caps = setup_caps();
        let cap = caps.get("collections.includes").unwrap();
        assert_eq!(
            cap.call(vec![
                Value::new_array(vec![Value::Int(1), Value::Int(2)]),
                Value::Int(2)
            ])
            .unwrap(),
            Some(Value::Int(1))
        );
        assert_eq!(
            cap.call(vec![
                Value::new_array(vec![Value::Int(1), Value::Int(2)]),
                Value::Int(3)
            ])
            .unwrap(),
            Some(Value::Int(0))
        );
    }

    #[test]
    fn test_coll_flatten() {
        let caps = setup_caps();
        let cap = caps.get("collections.flatten").unwrap();
        let result = cap
            .call(vec![Value::new_array(vec![
                Value::new_array(vec![Value::Int(1), Value::Int(2)]),
                Value::new_array(vec![Value::Int(3)]),
            ])])
            .unwrap();
        assert_eq!(
            result,
            Some(Value::new_array(vec![
                Value::Int(1),
                Value::Int(2),
                Value::Int(3)
            ]))
        );
    }

    #[test]
    fn test_coll_chunk() {
        let caps = setup_caps();
        let cap = caps.get("collections.chunk").unwrap();
        let result = cap
            .call(vec![
                Value::new_array(vec![
                    Value::Int(1),
                    Value::Int(2),
                    Value::Int(3),
                    Value::Int(4),
                ]),
                Value::Int(2),
            ])
            .unwrap();
        assert_eq!(
            result,
            Some(Value::new_array(vec![
                Value::new_array(vec![Value::Int(1), Value::Int(2)]),
                Value::new_array(vec![Value::Int(3), Value::Int(4)]),
            ]))
        );
    }

    #[test]
    fn test_coll_zip() {
        let caps = setup_caps();
        let cap = caps.get("collections.zip").unwrap();
        let result = cap
            .call(vec![
                Value::new_array(vec![Value::Int(1), Value::Int(2)]),
                Value::new_array(vec![Value::Int(3), Value::Int(4)]),
            ])
            .unwrap();
        assert_eq!(
            result,
            Some(Value::new_array(vec![
                Value::new_array(vec![Value::Int(1), Value::Int(3)]),
                Value::new_array(vec![Value::Int(2), Value::Int(4)]),
            ]))
        );
    }

    #[test]
    fn test_coll_unique() {
        let caps = setup_caps();
        let cap = caps.get("collections.unique").unwrap();
        let result = cap
            .call(vec![Value::new_array(vec![
                Value::Int(1),
                Value::Int(2),
                Value::Int(1),
                Value::Int(3),
            ])])
            .unwrap();
        assert_eq!(
            result,
            Some(Value::new_array(vec![
                Value::Int(1),
                Value::Int(2),
                Value::Int(3)
            ]))
        );
    }

    // JSON tests
    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_parse() {
        let caps = setup_caps();
        let cap = caps.get("json.parse").unwrap();
        let result = cap
            .call(vec![Value::Str(r#"[1,2,3]"#.to_string())])
            .unwrap();
        // `array.len()` was previously called directly on the `Rc<RefCell<...>>`
        // which fails to compile (3 such errors were masked behind
        // `#[cfg(feature = "stdlib")]`). Fixed by routing through `.borrow()`.
        assert!(matches!(result, Some(Value::Array(arr)) if arr.borrow().len() == 3));
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_parse_object() {
        // End-to-end lock for the canonical Deserialize path through
        // `json.parse` exercising a JSON object. The pre-extraction
        // `stdlib::json_to_value` had `serde_json::Value::Object(_) =>
        // Value::Null` (a documented "No map support yet" stub) which
        // silently dropped every JSON object into `Value::Null`,
        // destroying caller data. The canonical `impl
        // serde::Deserialize for Value` in `crush-vm/src/vm.rs::impl
        // Deserialize` dispatches `visit_map` to `Value::new_map(...)`
        // correctly; this test pins that fix CI-side.
        let caps = setup_caps();
        let cap = caps.get("json.parse").unwrap();
        let result = cap
            .call(vec![Value::Str(r#"{"k": 1, "k2": null}"#.to_string())])
            .unwrap();
        match result {
            Some(Value::Map(m)) => {
                let m = m.borrow();
                // 2 entries preserved, NOT collapsed to Null under
                // the deleted `json_to_value`'s `Object(_) => Null`
                // branch.
                assert_eq!(
                    m.len(),
                    2,
                    "expected 2 entries in parsed map, got {}",
                    m.len()
                );
                assert_eq!(
                    m.get("k").cloned().unwrap_or(Value::Null),
                    Value::Int(1),
                    "k should be Int(1)"
                );
                assert_eq!(
                    m.get("k2").cloned().unwrap_or(Value::Str("".to_string())),
                    Value::Null,
                    "k2 should be Null"
                );
            }
            Some(Value::Null) => panic!(
                "FAIL: json.parse(`{{\"k\": 1, \"k2\": null}}`) returned Null; \
                 this is the exact pre-existing bug the canonical Deserialize \
                 refactor was meant to fix — visit_map should route to Value::Map"
            ),
            other => panic!(
                "expected Value::Map from json.parse object input, got {:?}",
                other
            ),
        }
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_parse_object_round_trip() {
        // Round-trip lock: serialize a map via Display-style string
        // representation, parse it back via json.parse, and verify
        // round-trip identity. Locks the canonical Serialize ∘
        // Deserialize inverse for object inputs through the cap-gated
        // path — i.e., the same path `db.query` rows and
        // `message_bus.recv` payloads would take.
        let caps = setup_caps();
        let stringify = caps.get("json.stringify").unwrap();
        let parse = caps.get("json.parse").unwrap();

        let mut m = std::collections::HashMap::new();
        m.insert("name".to_string(), Value::Str("test".to_string()));
        m.insert("count".to_string(), Value::Int(42));
        m.insert("flag".to_string(), Value::Bool(true));
        let original = Value::new_map(m);

        let serialized = stringify.call(vec![original.clone()]).unwrap().unwrap();
        let serialized_str = match serialized {
            Value::Str(s) => s,
            other => panic!("json.stringify should produce Value::Str, got {:?}", other),
        };
        let parsed = parse.call(vec![Value::Str(serialized_str)]).unwrap();

        match parsed {
            Some(Value::Map(roundtripped)) => {
                let r = roundtripped.borrow();
                assert_eq!(r.len(), 3);
                assert_eq!(
                    r.get("name").cloned().unwrap_or(Value::Null),
                    Value::Str("test".to_string())
                );
                assert_eq!(
                    r.get("count").cloned().unwrap_or(Value::Null),
                    Value::Int(42)
                );
                assert_eq!(
                    r.get("flag").cloned().unwrap_or(Value::Null),
                    Value::Bool(true)
                );
            }
            other => panic!(
                "expected Value::Map from json.parse round-trip, got {:?}",
                other
            ),
        }
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_parse_nested_object() {
        // Locks `visit_map` recursion through the cap gateway: a JSON
        // object containing another JSON object hydrates into a nested
        // `Value::Map({Value::Map(...)})`. The canonical
        // `impl serde::Deserialize for Value` dispatches `visit_map`
        // once per `{...}` token, so the inner-object keys become a
        // child `HashMap<String, Value>` under the outer key. Without
        // `visit_map` recursion (e.g. a stubbed Deserialize impl,
        // pre-extraction `stdlib::json_to_value`'s
        // `Object(_) => Null` arm), the inner object would either
        // fail to parse or be silently downgraded — this fixture
        // ensures the recursive dispatch holds end-to-end through
        // the `json.parse` cap.
        let caps = setup_caps();
        let cap = caps.get("json.parse").unwrap();
        let result = cap
            .call(vec![Value::Str(r#"{"outer": {"inner": 1}}"#.to_string())])
            .unwrap();
        match result {
            Some(Value::Map(outer_rc)) => {
                let outer = outer_rc.borrow();
                assert_eq!(
                    outer.len(),
                    1,
                    "outer map should have 1 entry, got {}",
                    outer.len()
                );
                let inner_value = outer
                    .get("outer")
                    .cloned()
                    .expect("'outer' key should be present");
                match inner_value {
                    Value::Map(inner_rc) => {
                        let inner = inner_rc.borrow();
                        assert_eq!(
                            inner.len(),
                            1,
                            "inner map should have 1 entry, got {}",
                            inner.len()
                        );
                        assert_eq!(
                            inner.get("inner").cloned().unwrap_or(Value::Null),
                            Value::Int(1),
                            "outer.outer.inner should be Int(1)"
                        );
                    }
                    other => panic!(
                        "outer['outer'] should be Value::Map (nested), got {:?}",
                        other
                    ),
                }
            }
            Some(Value::Null) => panic!(
                "FAIL: json.parse(`{{\"outer\": {{\"inner\": 1}}}}`) returned Null; \
                 this is the exact pre-existing bug the canonical Deserialize \
                 refactor was meant to fix — visit_map recursion missing"
            ),
            other => panic!(
                "expected Value::Map from json.parse nested-object input, got {:?}",
                other
            ),
        }
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_parse_mixed_types_object() {
        // Locks `visit_seq` recursion plus family-mixing under the
        // cap gateway: a JSON object whose value is an array with
        // elements from three different `Value` families (`Int`,
        // `Str`, `Null`) hydrates as
        // `Value::Map({items: Value::Array([Int(1), Str("two"), Null])})`.
        // The flat-object test in `test_json_parse_object` covers
        // `Map` + `visit_map` at a single level; this fixture
        // extends coverage to `Map` → `visit_seq` → mixed-family
        // `visit_bool/i64/str/unit` dispatch in a single parse
        // pipeline. Each family is already covered individually by
        // `Value::Int` / `Value::Str` / `Value::Null` literals in
        // the matrix test, but the combined Map+Array+Int+Str+Null
        // shape is unique to this fixture.
        let caps = setup_caps();
        let cap = caps.get("json.parse").unwrap();
        let result = cap
            .call(vec![Value::Str(
                r#"{"items": [1, "two", null]}"#.to_string(),
            )])
            .unwrap();
        match result {
            Some(Value::Map(m_rc)) => {
                let m = m_rc.borrow();
                assert_eq!(m.len(), 1, "outer map should have 1 entry, got {}", m.len());
                let items_value = m
                    .get("items")
                    .cloned()
                    .expect("'items' key should be present");
                match items_value {
                    Value::Array(arr_rc) => {
                        let arr = arr_rc.borrow();
                        assert_eq!(
                            arr.len(),
                            3,
                            "items array should have 3 elements, got {}",
                            arr.len()
                        );
                        assert_eq!(
                            arr[0],
                            Value::Int(1),
                            "items[0] should be Int(1), got {:?}",
                            arr[0]
                        );
                        assert_eq!(
                            arr[1],
                            Value::Str("two".to_string()),
                            "items[1] should be Str(\"two\"), got {:?}",
                            arr[1]
                        );
                        assert_eq!(
                            arr[2],
                            Value::Null,
                            "items[2] should be Null, got {:?}",
                            arr[2]
                        );
                    }
                    other => panic!(
                        "items should be Value::Array (visit_seq recursion), got {:?}",
                        other
                    ),
                }
            }
            Some(Value::Null) => panic!(
                "FAIL: json.parse(`{{\"items\": [1, \"two\", null]}}`) returned Null; \
                 visit_map dispatch missing on object wrapper"
            ),
            other => panic!(
                "expected Value::Map from json.parse mixed-types input, got {:?}",
                other
            ),
        }
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_parse_tagged_forms() {
        // Locks the `visit_str` tagged-form precedence that mirrors
        // the canonical `impl serde::Serialize for Value` tagged-form
        // contract, exercised end-to-end through the `json.parse` cap
        // gateway. Each input is a JSON-quoted string literal
        // (`"<handle 42>"`), which serde_json strips the surrounding
        // JSON quotes from BEFORE calling `visit_str` — so visit_str
        // sees `<handle 42>` (no quotes), then matches the canonical
        // precedence.
        //
        // Precedence in `crush_vm::vm::Value::impl Deserialize::visit_str`:
        //   1. `<handle N>`  (most specific — exact prefix `<handle `)
        //   2. `<N bytes>`   (general `<...>` shape + ` bytes>` suffix)
        //   3. `error(msg)`  (literal prefix + literal suffix)
        //   4. `Value::Str`  fallback
        //
        // Without locked precedence, the canonical round-trip would
        // be broken: e.g. `Value::Handle(42).serialize()` produces
        // `"<handle 42>"`, and parsing `"<handle 42>"` should return
        // `Value::Handle(42)`, NOT `Value::Str("<handle 42>")` — the
        // exact symmetry-mirror the `all_traits_round_trip` matrix
        // asserts at the trait level, here locked end-to-end through
        // the cap (so a future cap-layer regression would surface
        // here, NOT silently break the trait invariant).
        let caps = setup_caps();
        let cap = caps.get("json.parse").unwrap();

        // 1. `<handle N>` → Value::Handle(N). Both ends of the
        //    round-trip (publish-side Serialize produces
        //    `"<handle 42>"`; receive-side Deserialize parses it back)
        //    flow through the `Handle` tag together.
        let result = cap
            .call(vec![Value::Str(r#""<handle 42>""#.to_string())])
            .unwrap();
        match result {
            Some(Value::Handle(id)) => assert_eq!(
                id, 42,
                "expected Handle(42) for `\"<handle 42>\"` input, got Handle({id})"
            ),
            Some(Value::Str(s)) => panic!(
                "FAIL: visit_str missed the `<handle N>` tag (precedence broken); \
                 fell through to Value::Str({s:?}) instead of Value::Handle(42)"
            ),
            other => panic!(
                "expected Value::Handle(42) for `\"<handle 42>\"` input, got {:?}",
                other
            ),
        }

        // 2. `<N bytes>` → Value::Bytes(vec![0; N]). Documented
        //    length-only caveat: canonical Serialize preserves only
        //    the byte COUNT (not the actual content), so the
        //    reconstructed Vec<u8> is zero-filled to that length.
        //    This is the exact inverse contract — round-trip
        //    identity holds only for all-zero `Value::Bytes`
        //    payloads, as documented in
        //    `crush-vm::vm::impl Deserialize`.
        let result = cap
            .call(vec![Value::Str(r#""<3 bytes>""#.to_string())])
            .unwrap();
        match result {
            Some(Value::Bytes(b)) => assert_eq!(
                b,
                vec![0, 0, 0],
                "expected Bytes(vec![0,0,0]) (zero-fill per the length-only caveat), got {:?}",
                b
            ),
            Some(Value::Str(s)) => panic!(
                "FAIL: visit_str missed the `<N bytes>` tag (precedence broken); \
                 fell through to Value::Str({s:?}) instead of Value::Bytes(vec![0,0,0])"
            ),
            other => panic!(
                "expected Value::Bytes(vec![0,0,0]) for `\"<3 bytes>\"` input, got {:?}",
                other
            ),
        }

        // 3. `error(msg)` → Value::Error(msg). The Display form
        //    `error(oops)` (no quotes) and the Serialize form
        //    `"error(oops)"` (JSON-quoted) are both canonical; the
        //    `visit_str` branch matches the inner literal `error(...)`
        //    shape and slices off the wrapping `error(` / `)` chars,
        //    yielding `Value::Error("oops")` from the inner `oops`
        //    payload.
        let result = cap
            .call(vec![Value::Str(r#""error(oops)""#.to_string())])
            .unwrap();
        match result {
            Some(Value::Error(msg)) => assert_eq!(
                msg, "oops",
                "expected Error(\"oops\") for `\"error(oops)\"` input, got Error({msg:?})"
            ),
            Some(Value::Str(s)) => panic!(
                "FAIL: visit_str missed the `error(msg)` tag (precedence broken); \
                 fell through to Value::Str({s:?}) instead of Value::Error(\"oops\")"
            ),
            other => panic!(
                "expected Value::Error(\"oops\") for `\"error(oops)\"` input, got {:?}",
                other
            ),
        }

        // 4. `error((foo)` → Value::Error("(foo"). Nested-paren
        //    boundary: the canonical Deserialize Error branch
        //    `v[6..v.len() - 1]` strips only ONE leading wrap
        //    (the prefix `error(`) and ONE trailing wrap (the
        //    suffix check `)`). The 11-char input `error((foo)`
        //    after the slice yields the 4-char payload `(foo` —
        //    the inner-most opening paren is preserved; the
        //    outer trailing close is consumed by the suffix
        //    check. This is NOT a balanced-paren walk; the
        //    asymmetry w.r.t. case 5 reflects the canonical
        //    `v[6..s.len() - 1]` slice arithmetic exactly.
        let result = cap
            .call(vec![Value::Str(r#""error((foo)""#.to_string())])
            .unwrap();
        match result {
            Some(Value::Error(msg)) => assert_eq!(
                msg, "(foo",
                "expected canonical 4-char slice '(foo' for `\"error((foo)\"` input \
                 (one leading `(` + one trailing `)` stripped, inner-most paren preserved), \
                 got Error({msg:?})"
            ),
            Some(Value::Str(s)) => panic!(
                "FAIL: visit_str missed the `error(msg)` tag for `\"error((foo)\"`; \
                 fell through to Value::Str({s:?}) instead of Value::Error(\"(foo\")"
            ),
            other => panic!("expected Value::Error for `\"error((foo)\"` input, got {other:?}"),
        }

        // 5. `error(foo))` → Value::Error("foo)"). Nested-paren
        //    boundary: same `v[6..v.len() - 1]` slice semantics
        //    as case 4. 11-char input `error(foo))` after the
        //    slice yields `foo)` (4 chars, ONE trailing `)` is
        //    consumed by the suffix check; the inner-most `)` is
        //    preserved). Symmetric in shape to case 4: the slice
        //    removes exactly one outer wrap, no balanced-paren
        //    walk. Locks the multi-close handler CI-side.
        let result = cap
            .call(vec![Value::Str(r#""error(foo))""#.to_string())])
            .unwrap();
        match result {
            Some(Value::Error(msg)) => assert_eq!(
                msg, "foo)",
                "expected canonical 4-char slice 'foo)' for `\"error(foo))\"` input \
                 (one trailing `)` stripped, inner-most closing paren preserved), \
                 got Error({msg:?})"
            ),
            Some(Value::Str(s)) => panic!(
                "FAIL: visit_str missed the `error(msg)` tag for `\"error(foo))\"`; \
                 fell through to Value::Str({s:?}) instead of Value::Error(\"foo)\")"
            ),
            other => panic!("expected Value::Error for `\"error(foo))\"` input, got {other:?}"),
        }

        // 6. Bytes round-trip is LOSSY by design. Canonical
        //    `impl Serialize for Value::Bytes(b)` emits ONLY the
        //    length-prefix inner-content `<{N} bytes>` (9 chars for
        //    N=3) — actual byte contents are NOT preserved through
        //    the JSON wire. The cap-layer string returned by
        //    `json.stringify` is the JSON-quoted form
        //    `"<3 bytes>"` (11 chars total: opening `"` + 9-char
        //    content + closing `"`) because `serde_json::to_string`
        //    wraps the trait-emitted blob with surrounding JSON
        //    quotes before returning. Re-parsing the recovered
        //    JSON-quoted tag through canonical
        //    `impl Deserialize for Value::visit_str` reconstructs
        //    a ZERO-FILLED `Vec<u8>` of the same length — NOT the
        //    original byte payload. This fixture exercises both
        //    caps to pin the documented length-only caveat
        //    CI-side; a future change to either side that
        //    restored byte fidelity would surface here as a
        //    panic on the assert_eq! calls.
        let stringify = caps.get("json.stringify").unwrap();
        let payload = vec![1u8, 2, 3];
        let serialized = stringify
            .call(vec![Value::Bytes(payload)])
            .unwrap()
            .expect("json.stringify produces Some");
        let serialized_str = match serialized {
            Value::Str(s) => s,
            other => panic!(
                "json.stringify should return Value::Str for byte payload, got {:?}",
                other
            ),
        };
        // Pin the Serialize-side output: byte CONTENTS dropped,
        // length preserved. The cap-layer output is the
        // JSON-quoted form `r#""<3 bytes>""#` (11 chars) — the
        // bare tag `<3 bytes>` (9 chars) emitted by the trait impl
        // is wrapped in JSON quotes by `serde_json::to_string`
        // BEFORE being returned to the cap caller.
        assert_eq!(
            serialized_str, r#""<3 bytes>""#,
            "canonical Serialize for Value::Bytes(vec![1,2,3]) at the cap layer should \
             emit the JSON-quoted length-tag \"<3 bytes>\" (byte contents intentionally \
             stripped), got {serialized_str:?}"
        );
        // Pin the Deserialize-side reconstruction: zero-filled.
        let parsed = cap.call(vec![Value::Str(serialized_str)]).unwrap();
        match parsed {
            Some(Value::Bytes(b)) => assert_eq!(
                b,
                vec![0u8, 0, 0],
                "LOSSY ROUND-TRIP: canonical Deserialize for \"<3 bytes>\" \
                 reconstructs a ZERO-FILLED Vec<u8> of length N, NOT the \
                 original byte payload vec![1,2,3]. Got {:?}, expected vec![0,0,0].",
                b
            ),
            Some(Value::Str(s)) => panic!(
                "FAIL: visit_str missed the `<N bytes>` tag in round-trip for \
                 Value::Bytes(vec![1,2,3]) -> \"<3 bytes>\" -> parse; \
                 fell through to Value::Str({s:?}) instead of zero-filled Value::Bytes"
            ),
            other => panic!(
                "expected Value::Bytes(vec![0,0,0]) after `\"<3 bytes>\"` round-trip, got {other:?}"
            ),
        }
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_bus_publish_recovers_handle_payload() {
        // Closes the loop on the `<handle N>` tagged form end-to-end
        // through the bus cap gateway. Fixtures 1 and 4 of
        // `test_json_parse_tagged_forms` cover the parse-side
        // reconstruction from a JSON-quoted tag string into a typed
        // `Value::Handle(N)`; this test covers the publish side
        // AND the recv-side re-serialization envelope path together.
        //
        // End-to-end loop:
        //   publish(Value::Handle(42))
        //     → canonical `impl Serialize for Value`
        //       → in-memory bus stores the JSON-quoted form `"<handle 42>"`
        //         → recv() pops
        //           → canonical `impl Deserialize for Value::visit_str`
        //             reconstructs `Value::Handle(42)`
        //             → canonical `impl Serialize for Value::new_map(envelope)`
        //               re-emits the envelope as a JSON string
        //                 → returned to the test caller as `Value::Str(...)`
        //                   → test re-parses via `json.parse`
        //                     → canonical `impl Deserialize for Value`
        //                       drills into `payload` slot
        //                         → MUST equal `Value::Handle(42)`.
        //
        // Both contract violations (the publish-side canonical
        // Serialize drifting away from `<handle N>`, OR the recv-side
        // canonical Deserialize missing the `<handle N>` precedence)
        // would surface here as a panic on the final `Value::Handle(_)`
        // match arm with the explicit `Value::Str` anti-regression
        // message.
        let mut caps = HostCaps::new();
        crate::stdlib::register(&mut caps);
        crate::bus::register(&mut caps);

        let publish = caps
            .get("message_bus.publish")
            .expect("message_bus.publish registered");
        let subscribe = caps
            .get("message_bus.subscribe")
            .expect("message_bus.subscribe registered");
        let recv = caps
            .get("message_bus.recv")
            .expect("message_bus.recv registered");
        let parse = caps.get("json.parse").expect("json.parse registered");

        // Subscribe FIRST so the in-memory bus maintains a queue for
        // "t_handle". The order subscribe → publish → recv is the same
        // sequence the production code path would take.
        subscribe
            .call(vec![Value::Str("t_handle".to_string())])
            .expect("message_bus.subscribe should succeed for t_handle");

        // Publish the `Value::Handle(42)` payload. The canonical
        // `impl Serialize for Value::Handle(42)` emits the bare tag
        // `<handle 42>` (11 chars). `serde_json::to_value` wraps the
        // trait-emitted blob in surrounding JSON quotes, storing
        // `serde_json::Value::String("<handle 42>")` (13 chars) in
        // the in-memory queue. publish returns `Ok(None)` per its
        // `HostCapSpec` (returns = false).
        let publish_result = publish
            .call(vec![Value::Str("t_handle".to_string()), Value::Handle(42)])
            .expect("message_bus.publish should succeed");
        assert!(
            publish_result.is_none(),
            "message_bus.publish spec returns None (HostCapSpec.returns = false); \
             got {:?}",
            publish_result
        );

        // Recv the published message. The recv-side deserialize runs
        // the stored `serde_json::Value::String("<handle 42>")`
        // through canonical `impl Deserialize for Value::visit_str`,
        // which matches the `<handle N>` precedence and reconstructs
        // `Value::Handle(42)`. The cap wraps this typed payload with
        // the topic in a `Value::Map({topic, payload})`, then re-emits
        // via canonical `impl Serialize for Value` →
        // `serde_json::to_string` returns a JSON-quoted envelope
        // string. The cap returns `Value::Str(envelope_json_string)`.
        let recv_envelope = recv.call(vec![]).expect("message_bus.recv should succeed");
        let envelope_string = match recv_envelope {
            Some(Value::Str(s)) => s,
            other => panic!(
                "message_bus.recv should return Value::Str(JSON envelope), got {:?}",
                other
            ),
        };

        // Re-parse the envelope through `json.parse` to exercise the
        // canonical Deserialize path end-to-end. This is the
        // OUTERMOST loop-closure: the JSON envelope string is itself
        // JSON, so re-parsing it through the canonical Deserialize
        // path reconstructs the typed envelope map, with the payload
        // slot routed through `visit_str` once more. The two
        // `visit_str` passages (one inside recv, one inside
        // `json.parse`) MUST both hit the `<handle N>` precedence —
        // any drift in either layer would fail this match arm.
        let parsed_envelope = parse
            .call(vec![Value::Str(envelope_string)])
            .expect("json.parse of recv envelope should succeed");
        let envelope_map_rc = match parsed_envelope {
            Some(Value::Map(m_rc)) => m_rc,
            other => panic!(
                "json.parse of recv envelope should yield Value::Map envelope, got {:?}",
                other
            ),
        };
        let payload_value = {
            let envelope_map = envelope_map_rc.borrow();
            envelope_map
                .get("payload")
                .cloned()
                .expect("envelope map should contain 'payload' key")
        };

        // The regression-locking assertion: the canonical `<handle N>`
        // tagged form must round-trip through bus.publish → bus.recv
        // → json.parse as `Value::Handle(42)`, NOT fall through to
        // the generic-value path and land as `Value::Str("<handle 42>")`.
        // Drift in either the canonical Serialize (publish side) or
        // the canonical Deserialize (recv side or json.parse side)
        // would surface here with an explicit panic message.
        match payload_value {
            Value::Handle(id) => assert_eq!(
                id, 42,
                "expected Handle(42) end-to-end through message_bus.publish/recv \
                 + json.parse, got Handle({id})"
            ),
            Value::Str(s) => panic!(
                "FAIL: the `<handle N>` tagged form did NOT survive the end-to-end \
                 bus round-trip; payload reconstructed as Value::Str({s:?}) instead \
                 of Value::Handle(42). Likely cause: drift in canonical \
                 `impl Serialize for Value::Handle(N)` (publish-side) or canonical \
                 `impl Deserialize for Value::visit_str` (recv-side OR \
                 json.parse-side). Compare to fixtures 1 and 4 of \
                 `test_json_parse_tagged_forms` which lock the parse-side precedence."
            ),
            other => panic!(
                "expected Value::Handle(42) end-to-end through message_bus.publish/recv \
                 + json.parse, got {:?}",
                other
            ),
        }
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_stringify() {
        let caps = setup_caps();
        let cap = caps.get("json.stringify").unwrap();
        let result = cap
            .call(vec![Value::new_array(vec![Value::Int(1), Value::Int(2)])])
            .unwrap();
        assert_eq!(result, Some(Value::Str("[1,2]".to_string())));
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_json_stringify_pretty() {
        let caps = setup_caps();
        let cap = caps.get("json.stringify_pretty").unwrap();
        let result = cap
            .call(vec![Value::new_array(vec![Value::Int(1)])])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert!(s.contains("1"));
    }

    // Path tests
    #[test]
    fn test_path_join() {
        let caps = setup_caps();
        let cap = caps.get("path.join").unwrap();
        let result = cap
            .call(vec![
                Value::Str("/home".to_string()),
                Value::Str("user".to_string()),
            ])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert!(s.ends_with("home/user"));
    }

    #[test]
    fn test_path_dirname() {
        let caps = setup_caps();
        let cap = caps.get("path.dirname").unwrap();
        let result = cap
            .call(vec![Value::Str("/home/user/file.txt".to_string())])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert_eq!(s, "/home/user");
    }

    #[test]
    fn test_path_basename() {
        let caps = setup_caps();
        let cap = caps.get("path.basename").unwrap();
        let result = cap
            .call(vec![Value::Str("/home/user/file.txt".to_string())])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert_eq!(s, "file.txt");
    }

    #[test]
    fn test_path_extension() {
        let caps = setup_caps();
        let cap = caps.get("path.extension").unwrap();
        let result = cap
            .call(vec![Value::Str("/home/user/file.txt".to_string())])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert_eq!(s, "txt");
    }

    #[test]
    fn test_path_is_absolute() {
        let caps = setup_caps();
        let cap = caps.get("path.is_absolute").unwrap();
        assert_eq!(
            cap.call(vec![Value::Str("/home".to_string())]).unwrap(),
            Some(Value::Int(1))
        );
        assert_eq!(
            cap.call(vec![Value::Str("home".to_string())]).unwrap(),
            Some(Value::Int(0))
        );
    }

    #[test]
    fn test_path_normalize() {
        let caps = setup_caps();
        let cap = caps.get("path.normalize").unwrap();
        let result = cap
            .call(vec![Value::Str("/home/user/../etc".to_string())])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert_eq!(s, "/home/etc");
    }

    #[test]
    fn test_path_stem() {
        let caps = setup_caps();
        let cap = caps.get("path.stem").unwrap();
        let result = cap
            .call(vec![Value::Str("/home/user/file.txt".to_string())])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert_eq!(s, "file");
    }

    // Regex tests
    #[cfg(feature = "stdlib")]
    #[test]
    fn test_regex_test() {
        let caps = setup_caps();
        let cap = caps.get("regex.test").unwrap();
        assert_eq!(
            cap.call(vec![
                Value::Str(r"\d+".to_string()),
                Value::Str("123".to_string())
            ])
            .unwrap(),
            Some(Value::Int(1))
        );
        assert_eq!(
            cap.call(vec![
                Value::Str(r"\d+".to_string()),
                Value::Str("abc".to_string())
            ])
            .unwrap(),
            Some(Value::Int(0))
        );
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_regex_match() {
        let caps = setup_caps();
        let cap = caps.get("regex.match").unwrap();
        let result = cap
            .call(vec![
                Value::Str(r"(\d+)-(\d+)".to_string()),
                Value::Str("123-456".to_string()),
            ])
            .unwrap();
        // See breadcrumb in `test_json_parse` above describing the
        // `.borrow()` fix for `Value::Array(arr)` matches! patterns.
        assert!(matches!(result, Some(Value::Array(arr)) if arr.borrow().len() >= 2));
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_regex_find_all() {
        let caps = setup_caps();
        let cap = caps.get("regex.find_all").unwrap();
        let result = cap
            .call(vec![
                Value::Str(r"\d+".to_string()),
                Value::Str("a1b23c4".to_string()),
            ])
            .unwrap();
        // See breadcrumb in `test_json_parse` above describing the
        // `.borrow()` fix for `Value::Array(arr)` matches! patterns.
        assert!(matches!(result, Some(Value::Array(arr)) if arr.borrow().len() == 3));
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_regex_replace() {
        let caps = setup_caps();
        let cap = caps.get("regex.replace").unwrap();
        let result = cap
            .call(vec![
                Value::Str(r"\d+".to_string()),
                Value::Str("a1b23c".to_string()),
                Value::Str("X".to_string()),
            ])
            .unwrap();
        let s = match result.unwrap() {
            Value::Str(s) => s,
            _ => String::new(),
        };
        assert_eq!(s, "aXbXc");
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_regex_split() {
        let caps = setup_caps();
        let cap = caps.get("regex.split").unwrap();
        let result = cap
            .call(vec![
                Value::Str(r"\s+".to_string()),
                Value::Str("a  b   c".to_string()),
            ])
            .unwrap();
        assert_eq!(
            result,
            Some(Value::new_array(vec![
                Value::Str("a".to_string()),
                Value::Str("b".to_string()),
                Value::Str("c".to_string()),
            ]))
        );
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_str_substring_slices_utf8_by_char_and_clamps_negatives() {
        let caps = setup_caps();
        let cap = caps.get("str.substring").unwrap();
        // Issue #632: "héllo" sliced by char index 1..2 returns "é" without panicking.
        let res = cap
            .call(vec![
                Value::Str("héllo".to_string()),
                Value::Int(1),
                Value::Int(2),
            ])
            .unwrap();
        assert_eq!(res, Some(Value::Str("é".to_string())));

        // Negative end index must clamp to 0 (empty), not wrap to usize::MAX
        let res = cap
            .call(vec![
                Value::Str("hello".to_string()),
                Value::Int(0),
                Value::Int(-1),
            ])
            .unwrap();
        assert_eq!(res, Some(Value::Str(String::new())));
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_str_char_at_ascii_utf8_and_negative() {
        let caps = setup_caps();
        let cap = caps.get("str.char_at").unwrap();
        assert_eq!(
            cap.call(vec![Value::Str("hello".to_string()), Value::Int(4)])
                .unwrap(),
            Some(Value::Str("o".to_string()))
        );
        assert_eq!(
            cap.call(vec![Value::Str("héllo".to_string()), Value::Int(1)])
                .unwrap(),
            Some(Value::Str("é".to_string()))
        );
        assert_eq!(
            cap.call(vec![Value::Str("hello".to_string()), Value::Int(-1)])
                .unwrap(),
            Some(Value::Str(String::new()))
        );
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn test_compress_gunzip_rejects_decompression_bomb() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;
        // Compress (MAX_STDLIB_ALLOC_BYTES + 1 MiB) of zeros — tiny gzip payload (~66 KiB).
        let mut enc = GzEncoder::new(Vec::new(), Compression::best());
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..65 {
            enc.write_all(&chunk).unwrap();
        }
        let bomb = enc.finish().unwrap();
        assert!(bomb.len() < 256 * 1024, "bomb should compress small");

        let caps = setup_caps();
        let cap = caps.get("compress.gunzip").unwrap();
        let err = cap.call(vec![Value::Bytes(bomb)]).unwrap_err();
        assert!(
            err.contains("compress.gunzip: decompressed output exceeds")
                && err.contains(&MAX_STDLIB_ALLOC_BYTES.to_string()),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_bytes_concat_to_hex_and_to_base64_reject_over_limit() {
        let caps = setup_caps();

        // bytes.concat: two 33 MiB chunks exceed the 64 MiB limit before allocating.
        let half = Value::Bytes(vec![0u8; 33 * 1024 * 1024]);
        let err = caps
            .get("bytes.concat")
            .unwrap()
            .call(vec![half.clone(), half.clone()])
            .unwrap_err();
        assert!(
            err.contains("bytes.concat: result would be")
                && err.contains(&MAX_STDLIB_ALLOC_BYTES.to_string()),
            "unexpected concat error: {err}"
        );

        // bytes.to_hex: 33 MiB input -> 66 MiB hex exceeds 64 MiB.
        let err = caps
            .get("bytes.to_hex")
            .unwrap()
            .call(vec![half])
            .unwrap_err();
        assert!(
            err.contains("bytes.to_hex: result would be")
                && err.contains(&MAX_STDLIB_ALLOC_BYTES.to_string()),
            "unexpected to_hex error: {err}"
        );

        // bytes.to_base64: 49 MiB input -> ~65.3 MiB base64 exceeds 64 MiB.
        let big = Value::Bytes(vec![0u8; 49 * 1024 * 1024]);
        let err = caps
            .get("bytes.to_base64")
            .unwrap()
            .call(vec![big])
            .unwrap_err();
        assert!(
            err.contains("bytes.to_base64: result would be")
                && err.contains(&MAX_STDLIB_ALLOC_BYTES.to_string()),
            "unexpected to_base64 error: {err}"
        );
    }

    #[test]
    fn issue_632_unicode_char_indexing_never_panics_and_agrees_across_str_caps() {
        let caps = setup_caps();
        let sub = caps.get("str.substring").unwrap();
        let char_at = caps.get("str.char_at").unwrap();
        let index_of = caps.get("str.index_of").unwrap();
        let pad_l = caps.get("str.pad_left").unwrap();
        let pad_r = caps.get("str.pad_right").unwrap();
        let byte_len = caps.get("str.byte_len").unwrap();

        // Issue #632 repro: "#über" (5 chars, 6 bytes) must slice cleanly by char.
        assert_eq!(
            sub.call(vec![Value::Str("#über".into()), Value::Int(0), Value::Int(2)])
                .unwrap(),
            Some(Value::Str("#ü".into()))
        );
        assert_eq!(
            sub.call(vec![Value::Str("über".into()), Value::Int(0), Value::Int(1)])
                .unwrap(),
            Some(Value::Str("ü".into()))
        );
        assert_eq!(
            sub.call(vec![Value::Str("日本語".into()), Value::Int(1), Value::Int(3)])
                .unwrap(),
            Some(Value::Str("本語".into()))
        );
        assert_eq!(
            sub.call(vec![Value::Str("a😀b".into()), Value::Int(1), Value::Int(2)])
                .unwrap(),
            Some(Value::Str("😀".into()))
        );
        // Combining sequence: 'e' + U+0301 = 2 scalar values.
        assert_eq!(
            sub.call(vec![
                Value::Str("e\u{0301}x".into()),
                Value::Int(0),
                Value::Int(2)
            ])
            .unwrap(),
            Some(Value::Str("e\u{0301}".into()))
        );
        // Negative / out-of-range / reversed bounds clamp cleanly without panic.
        assert_eq!(
            sub.call(vec![Value::Str("über".into()), Value::Int(-5), Value::Int(99)])
                .unwrap(),
            Some(Value::Str("über".into()))
        );
        assert_eq!(
            sub.call(vec![Value::Str("über".into()), Value::Int(3), Value::Int(1)])
                .unwrap(),
            Some(Value::Str(String::new()))
        );

        // str.len (via crush_vm::str_len), str.byte_len, str.char_at, str.index_of agree.
        assert_eq!(crush_vm::str_len::str_len("über"), 4);
        assert_eq!(
            byte_len.call(vec![Value::Str("über".into())]).unwrap(),
            Some(Value::Int(5))
        );
        assert_eq!(
            char_at.call(vec![Value::Str("über".into()), Value::Int(1)]).unwrap(),
            Some(Value::Str("b".into()))
        );
        assert_eq!(
            index_of
                .call(vec![Value::Str("über".into()), Value::Str("b".into())])
                .unwrap(),
            Some(Value::Int(1))
        );
        assert_eq!(
            index_of
                .call(vec![Value::Str("日本語".into()), Value::Str("語".into())])
                .unwrap(),
            Some(Value::Int(2))
        );

        // str.pad_left / str.pad_right count characters, not UTF-8 bytes.
        assert_eq!(
            pad_l
                .call(vec![Value::Str("ü".into()), Value::Int(3), Value::Str(" ".into())])
                .unwrap(),
            Some(Value::Str("  ü".into()))
        );
        assert_eq!(
            pad_r
                .call(vec![Value::Str("ü".into()), Value::Int(3), Value::Str(".".into())])
                .unwrap(),
            Some(Value::Str("ü..".into()))
        );
    }

    #[test]
    fn pad_width_is_counted_in_bytes_against_the_allocation_cap() {
        let caps = setup_caps();
        let thumb = || Value::Str("\u{1f44d}".into());
        for name in ["str.pad_left", "str.pad_right"] {
            let cap = caps.get(name).unwrap();
            // One four-byte character more than fits in the cap.
            let err = cap
                .call(vec![
                    Value::Str(String::new()),
                    Value::Int(16_777_217),
                    thumb(),
                ])
                .unwrap_err();
            assert!(err.contains("byte limit"), "{name}: {err}");
            // Exactly the cap in bytes still pads.
            match cap
                .call(vec![
                    Value::Str(String::new()),
                    Value::Int(16_777_216),
                    thumb(),
                ])
                .unwrap()
            {
                Some(Value::Str(out)) => assert_eq!(out.len(), MAX_STDLIB_ALLOC_BYTES, "{name}"),
                other => panic!("{name}: {other:?}"),
            }
            // The string's own bytes count too.
            let err = cap
                .call(vec![
                    thumb(),
                    Value::Int(67_108_864),
                    Value::Str(" ".into()),
                ])
                .unwrap_err();
            assert!(err.contains("byte limit"), "{name}: {err}");
        }
    }
}
