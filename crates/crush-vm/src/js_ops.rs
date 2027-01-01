//! The `js.*` capabilities on crush-vm values.
//!
//! The semantics live in [`crate::js_core`] (shared verbatim with the AOT
//! Rust runtime through [`JS_CORE_SRC`]); this module only converts
//! [`Value`]s to [`JsNode`]s and back.

use std::borrow::Cow;

use crate::js_core::{self, JsNode};
use crate::vm::{Value, VmError};

/// The text of `js_core.rs`, embedded by the AOT Rust code generator so the
/// generated runtime runs the same implementation as the VM.
pub const JS_CORE_SRC: &str = include_str!("js_core.rs");

fn unsupported(msg: String) -> VmError {
    VmError::Unsupported(msg)
}

/// A value as JS sees it; strings are borrowed, containers expanded
/// `expand` levels deep.
fn node(v: &Value, expand: usize) -> JsNode<'_> {
    match v {
        Value::Str(s) => JsNode::Str(Cow::Borrowed(s)),
        other => owned_node(other, expand),
    }
}

fn owned_node(v: &Value, expand: usize) -> JsNode<'static> {
    match v {
        Value::Null => JsNode::Null,
        Value::Bool(b) => JsNode::Bool(*b),
        Value::Int(i) => JsNode::Int(*i),
        Value::Float(f) => JsNode::Float(*f),
        Value::Str(s) => JsNode::Str(Cow::Owned(s.clone())),
        Value::Array(a) => {
            let items = a.borrow();
            JsNode::Array {
                id: std::rc::Rc::as_ptr(a) as *const () as usize,
                len: items.len(),
                items: (expand > 0).then(|| {
                    items
                        .iter()
                        .take(js_core::ITEMS)
                        .map(|x| owned_node(x, expand - 1))
                        .collect()
                }),
            }
        }
        Value::Map(m) => {
            let entries = m.borrow();
            JsNode::Object {
                id: std::rc::Rc::as_ptr(m) as *const () as usize,
                len: entries.len(),
                entries: (expand > 0).then(|| {
                    entries
                        .iter()
                        .map(|(k, x)| (k.clone(), owned_node(x, expand - 1)))
                        .collect()
                }),
            }
        }
        other => JsNode::Other(other.type_name()),
    }
}

fn value(n: JsNode) -> Value {
    match n {
        JsNode::Null => Value::Null,
        JsNode::Bool(b) => Value::Bool(b),
        JsNode::Int(i) => Value::Int(i),
        JsNode::Float(f) => Value::Float(f),
        JsNode::Str(s) => Value::Str(s.into_owned()),
        // `add` only returns primitives.
        JsNode::Array { .. } | JsNode::Object { .. } | JsNode::Other(_) => Value::Null,
    }
}

/// `js.arity(f)`: how many parameters a function value declares. JS ignores the
/// arguments a callback doesn't declare; a crush function value takes exactly
/// its parameters, so an array method asks before it calls one.
pub fn arity(f: &Value) -> Result<Value, VmError> {
    match f {
        Value::Func(f) => Ok(Value::Int(i64::from(f.arity))),
        other => Err(VmError::NotCallable(other.type_name())),
    }
}

/// `js.add(a, b)`: JS `+`.
pub fn add(a: &Value, b: &Value) -> Result<Value, VmError> {
    if let (Value::Str(x), Value::Str(y)) = (a, b) {
        return Ok(Value::Str(format!("{x}{y}")));
    }
    js_core::add(&node(a, 0), &node(b, 0))
        .map(value)
        .map_err(|e| match e.as_str() {
            "arithmetic overflow" => VmError::ArithmeticOverflow,
            _ => unsupported(e),
        })
}

/// `js.truthy(v)`: JS truthiness. Every JS condition calls it, so it looks at
/// primitives only: an array, object, instance or function is truthy whatever
/// it holds, and isn't converted.
pub fn truthy(v: &Value) -> Value {
    Value::Bool(match v {
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) => {
            js_core::truthy(&node(v, 0))
        }
        _ => true,
    })
}

/// `js.loose_eq(a, b)`: JS `==`.
pub fn loose_eq(a: &Value, b: &Value) -> Result<Value, VmError> {
    js_core::loose_eq(&node(a, 0), &node(b, 0))
        .map(Value::Bool)
        .map_err(unsupported)
}

/// Identity comparison for JS object-like values. `Some` means at least one
/// operand is a Record, Kind, or function, so identity decides the result;
/// `None` leaves primitive comparison to the shared JS kernel. Kept separate
/// for reuse by later equality operations such as SameValueZero.
fn identity_eq(a: &Value, b: &Value) -> Option<bool> {
    match (a, b) {
        (Value::Record(a), Value::Record(b)) => Some(std::rc::Rc::ptr_eq(a, b)),
        (Value::Kind(a), Value::Kind(b)) => Some(std::rc::Rc::ptr_eq(a, b)),
        (Value::Func(a), Value::Func(b)) => Some(std::rc::Rc::ptr_eq(a, b)),
        (Value::Record(_) | Value::Kind(_) | Value::Func(_), _)
        | (_, Value::Record(_) | Value::Kind(_) | Value::Func(_)) => Some(false),
        _ => None,
    }
}

/// `js.strict_eq(a, b)`: JS `===`.
pub fn strict_eq(a: &Value, b: &Value) -> Result<Value, VmError> {
    if let Some(equal) = identity_eq(a, b) {
        return Ok(Value::Bool(equal));
    }
    js_core::strict_eq(&node(a, 0), &node(b, 0))
        .map(Value::Bool)
        .map_err(unsupported)
}

/// `js.length(v)`: JS `v.length` of a string (UTF-16 code units, where crush's
/// own `len` counts characters) or an array.
pub fn length(v: &Value) -> Result<Value, VmError> {
    match v {
        Value::Array(a) => Ok(Value::Int(a.borrow().len() as i64)),
        Value::Str(s) => Ok(Value::Int(js_core::js_len(s) as i64)),
        other => Err(VmError::TypeError {
            expected: "array or string",
            got: other.type_name(),
        }),
    }
}

/// `js.format(args...)`: the line `console.log(args...)` prints.
pub fn format(args: &[Value]) -> Result<Value, VmError> {
    let nodes: Vec<JsNode> = args.iter().map(|a| node(a, js_core::EXPAND)).collect();
    js_core::format(&nodes).map(Value::Str).map_err(unsupported)
}

/// `js.method(name, receiver, args...)`: a `String.prototype` or
/// `Array.prototype` method that needs no callback, with node's semantics.
/// The JS walker emits it for `recv.name(args)` when `name` is a table row
/// (CRUSH-zorro-14/15). The receiver's run-time type picks the method, as in
/// JS; a method JS doesn't have on that type, and a result JS would give as
/// `undefined` (which crush can't hold yet), are loud errors.
pub fn method(args: &[Value]) -> Result<Value, VmError> {
    let (Some(Value::Str(name)), Some(recv)) = (args.first(), args.get(1)) else {
        return Err(unsupported(
            "js.method expects a method name and a receiver".to_string(),
        ));
    };
    let rest = &args[2..];
    match recv {
        Value::Str(s) => string_method(name, s, rest),
        Value::Array(a) => array_method(name, a, rest),
        other => Err(unsupported(format!(
            "`.{name}()` on a {} is not supported by the JS runtime yet",
            other.type_name()
        ))),
    }
}

fn arg_text(args: &[Value], i: usize, what: &str) -> Result<String, VmError> {
    let v = args.get(i).unwrap_or(&Value::Null);
    js_core::to_text(&node(v, 0), what)
        .map(|t| t.into_owned())
        .map_err(unsupported)
}

/// Refuse `null` for an optional argument that JS reads differently from
/// `undefined`: crush holds both as `null` (CRUSH-zorro-12), so
/// `s.slice(1, end)` with an unset `end` would give `''`, not the rest.
fn not_null(args: &[Value], i: usize, what: &str) -> Result<(), VmError> {
    if matches!(args.get(i), Some(Value::Null)) {
        return Err(unsupported(format!(
            "{what} with argument {} `null` or `undefined`, which crush can't tell apart yet (CRUSH-zorro-12)",
            i + 1
        )));
    }
    Ok(())
}

/// An optional text argument whose default isn't what `null` gives.
fn opt_text(args: &[Value], i: usize, what: &str) -> Result<Option<String>, VmError> {
    not_null(args, i, what)?;
    args.get(i).map(|_| arg_text(args, i, what)).transpose()
}

/// An optional number argument whose default isn't what `null` (0) gives.
fn opt_num(args: &[Value], i: usize, what: &str) -> Result<Option<f64>, VmError> {
    not_null(args, i, what)?;
    arg_num(args, i, what)
}

fn arg_num(args: &[Value], i: usize, what: &str) -> Result<Option<f64>, VmError> {
    args.get(i)
        .map(|v| js_core::to_number(&node(v, 0)).map_err(|e| unsupported(format!("{what}: {e}"))))
        .transpose()
}

fn no_undefined(name: &str) -> VmError {
    unsupported(format!(
        "`.{name}()` would return `undefined` here, which has no crush value yet (CRUSH-zorro-12)"
    ))
}

fn strs(items: Vec<String>) -> Value {
    Value::new_array(items.into_iter().map(Value::Str).collect())
}

fn string_method(name: &str, s: &str, args: &[Value]) -> Result<Value, VmError> {
    let what = format!("`.{name}()`");
    let what = what.as_str();
    let text = |i| arg_text(args, i, what);
    let num = |i| arg_num(args, i, what);
    let opt_num = |i| opt_num(args, i, what);
    let err = unsupported;
    Ok(match name {
        "toUpperCase" => Value::Str(s.to_uppercase()),
        "toLowerCase" => Value::Str(s.to_lowercase()),
        "trim" => Value::Str(js_core::str_trim(s, true, true).to_string()),
        "trimStart" => Value::Str(js_core::str_trim(s, true, false).to_string()),
        "trimEnd" => Value::Str(js_core::str_trim(s, false, true).to_string()),
        "indexOf" => Value::Int(js_core::str_index_of(s, &text(0)?, num(1)?.unwrap_or(0.0))),
        "lastIndexOf" => Value::Int(js_core::str_last_index_of(
            s,
            &text(0)?,
            opt_num(1)?.unwrap_or(f64::NAN),
        )),
        "includes" => Value::Bool(js_core::str_index_of(s, &text(0)?, num(1)?.unwrap_or(0.0)) >= 0),
        "startsWith" => Value::Bool(js_core::str_starts_with(
            s,
            &text(0)?,
            num(1)?.unwrap_or(0.0),
        )),
        "endsWith" => Value::Bool(js_core::str_ends_with(s, &text(0)?, opt_num(1)?)),
        "slice" => {
            Value::Str(js_core::str_slice(s, num(0)?.unwrap_or(0.0), opt_num(1)?).map_err(err)?)
        }
        "substring" => {
            Value::Str(js_core::str_substring(s, num(0)?.unwrap_or(0.0), opt_num(1)?).map_err(err)?)
        }
        "charAt" => Value::Str(js_core::str_char_at(s, num(0)?.unwrap_or(0.0)).map_err(err)?),
        "charCodeAt" => match js_core::str_char_code_at(s, num(0)?.unwrap_or(0.0)) {
            Some(u) => Value::Int(u),
            None => Value::Float(f64::NAN),
        },
        "at" => {
            let len = s.encode_utf16().count();
            let i = js_core::to_integer(num(0)?.unwrap_or(0.0));
            let k = if i < 0.0 { len as f64 + i } else { i };
            if k < 0.0 || k >= len as f64 {
                return Err(no_undefined(name));
            }
            Value::Str(js_core::str_char_at(s, k).map_err(err)?)
        }
        "repeat" => Value::Str(js_core::str_repeat(s, num(0)?.unwrap_or(0.0)).map_err(err)?),
        "padStart" | "padEnd" => {
            let fill = opt_text(args, 1, what)?;
            Value::Str(
                js_core::str_pad(
                    s,
                    num(0)?.unwrap_or(0.0),
                    fill.as_deref(),
                    name == "padStart",
                )
                .map_err(err)?,
            )
        }
        "split" => match opt_text(args, 0, what)? {
            None => strs(vec![s.to_string()]),
            Some(sep) => strs(js_core::str_split(s, &sep, opt_num(1)?).map_err(err)?),
        },
        "replace" | "replaceAll" => Value::Str(
            js_core::str_replace(s, &text(0)?, &text(1)?, name == "replaceAll").map_err(err)?,
        ),
        "concat" => {
            let mut out = js_core::TextBuilder::with_limit(js_core::MAX_STRING_UNITS);
            out.push(s).map_err(err)?;
            for i in 0..args.len() {
                out.push(&text(i)?).map_err(err)?;
            }
            Value::Str(out.finish())
        }
        _ => {
            return Err(unsupported(format!(
                "`.{name}()` on a string is not supported by the JS runtime yet"
            )));
        }
    })
}

/// How deep `join` follows nested arrays before it refuses: V8 throws a
/// RangeError (stack overflow) too, somewhere past 10,000 (#739 review).
const MAX_JOIN_DEPTH: usize = 1024;

type ArrayRef = std::rc::Rc<std::cell::RefCell<Vec<Value>>>;

/// `a.join(sep)`. An element that is `null` is `''`, an array is its own
/// `join(',')` (`''` when it is already being joined: a cycle), an object is
/// `[object Object]`.
fn join(
    a: &ArrayRef,
    sep: &str,
    mut out: js_core::TextBuilder,
) -> Result<js_core::TextBuilder, VmError> {
    // The arrays being joined, outermost first, each with its next index.
    let mut open = vec![(a.clone(), 0)];
    while let Some((array, next)) = open.last_mut() {
        let (array, i) = (array.clone(), *next);
        *next += 1;
        let items = array.borrow();
        let Some(x) = items.get(i) else {
            open.pop();
            continue;
        };
        if i > 0 {
            let sep = if open.len() == 1 { sep } else { "," };
            out.push(sep).map_err(unsupported)?;
        }
        match x {
            Value::Null => {}
            Value::Array(b) => {
                if open.iter().any(|(o, _)| std::rc::Rc::ptr_eq(o, b)) {
                    continue;
                }
                if open.len() >= MAX_JOIN_DEPTH {
                    return Err(unsupported(format!(
                        "`.join()` on arrays nested more than {MAX_JOIN_DEPTH} deep"
                    )));
                }
                open.push((b.clone(), 0));
            }
            Value::Map(m) if m.borrow().contains_key("toString") => {
                return Err(unsupported(
                    "`.join()` of an object with its own `toString`".to_string(),
                ));
            }
            Value::Map(_) => out.push("[object Object]").map_err(unsupported)?,
            other => {
                let n = node(other, 0);
                let text = js_core::to_text(&n, "`.join()`").map_err(unsupported)?;
                out.push(&text).map_err(unsupported)?;
            }
        }
    }
    Ok(out)
}

fn same_value_zero(a: &Value, b: &Value) -> Result<bool, VmError> {
    if let (Value::Float(x), Value::Float(y)) = (a, b)
        && x.is_nan()
        && y.is_nan()
    {
        return Ok(true);
    }
    match strict_eq(a, b)? {
        Value::Bool(b) => Ok(b),
        _ => Ok(false),
    }
}

fn array_method(name: &str, a: &ArrayRef, args: &[Value]) -> Result<Value, VmError> {
    let what = format!("`.{name}()`");
    let what = what.as_str();
    let num = |i| arg_num(args, i, what);
    let opt_num = |i| opt_num(args, i, what);
    let len = a.borrow().len();
    Ok(match name {
        "join" => {
            let sep = opt_text(args, 0, what)?.unwrap_or_else(|| ",".to_string());
            let out = js_core::TextBuilder::with_limit(js_core::MAX_STRING_UNITS);
            Value::Str(join(a, &sep, out)?.finish())
        }
        "indexOf" | "includes" => {
            let target = args.first().cloned().unwrap_or(Value::Null);
            let start = js_core::relative_index(num(1)?.unwrap_or(0.0), len);
            let items = a.borrow().clone();
            let mut found = None;
            for (i, x) in items.iter().enumerate().skip(start) {
                let hit = if name == "includes" {
                    same_value_zero(x, &target)?
                } else {
                    matches!(strict_eq(x, &target)?, Value::Bool(true))
                };
                if hit {
                    found = Some(i);
                    break;
                }
            }
            if name == "includes" {
                Value::Bool(found.is_some())
            } else {
                Value::Int(found.map_or(-1, |i| i as i64))
            }
        }
        "lastIndexOf" => {
            let target = args.first().cloned().unwrap_or(Value::Null);
            if len == 0 {
                return Ok(Value::Int(-1));
            }
            let from = match num(1)? {
                None => len as f64 - 1.0,
                Some(f) => {
                    let i = js_core::to_integer(f);
                    if i < 0.0 {
                        len as f64 + i
                    } else {
                        i.min(len as f64 - 1.0)
                    }
                }
            };
            if from < 0.0 {
                return Ok(Value::Int(-1));
            }
            let items = a.borrow().clone();
            let mut found = -1;
            for i in (0..=from as usize).rev() {
                if matches!(strict_eq(&items[i], &target)?, Value::Bool(true)) {
                    found = i as i64;
                    break;
                }
            }
            Value::Int(found)
        }
        "at" => {
            let i = js_core::to_integer(num(0)?.unwrap_or(0.0));
            let k = if i < 0.0 { len as f64 + i } else { i };
            if k < 0.0 || k >= len as f64 {
                return Err(no_undefined(name));
            }
            a.borrow()[k as usize].clone()
        }
        "slice" => {
            let from = js_core::relative_index(num(0)?.unwrap_or(0.0), len);
            let to = opt_num(1)?.map_or(len, |e| js_core::relative_index(e, len));
            let items = a.borrow();
            Value::new_array(if from < to {
                items[from..to].to_vec()
            } else {
                Vec::new()
            })
        }
        "concat" => {
            let mut out = a.borrow().clone();
            for v in args {
                match v {
                    Value::Array(b) => out.extend(b.borrow().iter().cloned()),
                    other => out.push(other.clone()),
                }
            }
            Value::new_array(out)
        }
        "reverse" => {
            a.borrow_mut().reverse();
            Value::Array(a.clone())
        }
        "pop" => a.borrow_mut().pop().ok_or_else(|| no_undefined(name))?,
        "shift" => {
            if len == 0 {
                return Err(no_undefined(name));
            }
            a.borrow_mut().remove(0)
        }
        "unshift" => {
            let mut items = a.borrow_mut();
            items.splice(0..0, args.iter().cloned());
            Value::Int(items.len() as i64)
        }
        "fill" => {
            let value = args.first().cloned().unwrap_or(Value::Null);
            let from = js_core::relative_index(num(1)?.unwrap_or(0.0), len);
            let to = opt_num(2)?.map_or(len, |e| js_core::relative_index(e, len));
            let mut items = a.borrow_mut();
            for x in items.iter_mut().take(to).skip(from) {
                *x = value.clone();
            }
            Value::Array(a.clone())
        }
        "splice" => {
            let start = js_core::relative_index(num(0)?.unwrap_or(0.0), len);
            let delete = match args.len() {
                0 => 0,
                1 => len - start,
                _ => js_core::clamp_index(num(1)?.unwrap_or(0.0), len - start),
            };
            let insert: Vec<Value> = args.iter().skip(2).cloned().collect();
            let removed: Vec<Value> = a
                .borrow_mut()
                .splice(start..start + delete, insert)
                .collect();
            Value::new_array(removed)
        }
        "sort" => {
            // The default order only: by ToString, UTF-16 code units, stable.
            // `null` sorts like the string "null" (JS keeps `undefined` last,
            // and crush has none).
            let items = a.borrow().clone();
            let mut keyed = Vec::with_capacity(items.len());
            for x in items {
                let key = js_core::to_text(&node(&x, 0), what)
                    .map_err(unsupported)?
                    .into_owned();
                keyed.push((key, x));
            }
            keyed.sort_by(|(x, _), (y, _)| js_core::compare_units(x, y));
            *a.borrow_mut() = keyed.into_iter().map(|(_, v)| v).collect();
            Value::Array(a.clone())
        }
        _ => {
            return Err(unsupported(format!(
                "`.{name}()` on an array is not supported by the JS runtime yet"
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    //! Expected strings come from node v26 (`node -e …`), never by hand.
    use super::*;

    fn s(x: &str) -> Value {
        Value::Str(x.to_string())
    }
    fn arr(items: Vec<Value>) -> Value {
        Value::new_array(items)
    }
    fn obj(entries: Vec<(&str, Value)>) -> Value {
        Value::map_from(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }
    fn text(v: Value) -> String {
        match v {
            Value::Str(s) => s,
            other => panic!("expected a string, got {other:?}"),
        }
    }

    #[test]
    fn add_concatenates_with_js_number_text() {
        // node -e "console.log(['x'+6.0, 6.0+'x', 'a'+1e21, 'a'+0.1*3, 'a'+-0, 'a'+null, 'a'+true, 1.5+'', 'n'+1e-7].join('|'))"
        let got: Vec<String> = [
            (s("x"), Value::Float(6.0)),
            (Value::Float(6.0), s("x")),
            (s("a"), Value::Float(1e21)),
            (s("a"), Value::Float(0.1 * 3.0)),
            (s("a"), Value::Float(-0.0)),
            (s("a"), Value::Null),
            (s("a"), Value::Bool(true)),
            (Value::Float(1.5), s("")),
            (s("n"), Value::Float(1e-7)),
        ]
        .into_iter()
        .map(|(a, b)| text(add(&a, &b).unwrap()))
        .collect();
        assert_eq!(
            got.join("|"),
            "x6|6x|a1e+21|a0.30000000000000004|a0|anull|atrue|1.5|n1e-7"
        );
    }

    #[test]
    fn number_text_matches_node() {
        // node -e "console.log([11.2613677978515625, 5e-324, 1.7976931348623157e308, 123e-20, 2**53+2, 0.000001, 1e-7, 1e21, 123456789012345680000, -1.5e-7].map(String).join(' '))"
        // (11.2613677978515625 is an exact tie: JS takes the even digit; Rust's
        // shortest Display rounds it up to …563.)
        let tie: f64 = "11.2613677978515625".parse().unwrap();
        let got: Vec<String> = [
            tie,
            5e-324,
            1.7976931348623157e308,
            123e-20,
            9007199254740994.0,
            0.000001,
            1e-7,
            1e21,
            123456789012345680000.0,
            -1.5e-7,
        ]
        .iter()
        .map(|f| js_core::number_text(*f))
        .collect();
        assert_eq!(
            got.join(" "),
            "11.261367797851562 5e-324 1.7976931348623157e+308 1.23e-18 9007199254740994 0.000001 1e-7 1e+21 123456789012345680000 -1.5e-7"
        );
    }

    #[test]
    fn add_of_ints_past_2_pow_53_prints_as_js_doubles() {
        // node -e "console.log('x' + 7774233818054199000)"
        assert_eq!(
            text(add(&s("x"), &Value::Int(7_774_233_818_054_199_296)).unwrap()),
            "x7774233818054199000"
        );
    }

    #[test]
    fn add_numbers_stays_numeric() {
        assert_eq!(add(&Value::Int(2), &Value::Int(3)).unwrap(), Value::Int(5));
        assert_eq!(
            add(&Value::Int(2), &Value::Float(0.5)).unwrap(),
            Value::Float(2.5)
        );
        // node: true + 1 === 2, null + 1 === 1
        assert_eq!(
            add(&Value::Bool(true), &Value::Int(1)).unwrap(),
            Value::Int(2)
        );
        assert_eq!(add(&Value::Null, &Value::Int(1)).unwrap(), Value::Int(1));
        assert!(matches!(
            add(&Value::Int(i64::MAX), &Value::Int(1)),
            Err(VmError::ArithmeticOverflow)
        ));
    }

    #[test]
    fn add_with_an_object_is_loud() {
        let err = add(&s("a"), &arr(vec![])).unwrap_err().to_string();
        assert!(
            err.contains("not supported") && err.contains("ToPrimitive"),
            "{err}"
        );
        assert!(add(&obj(vec![]), &Value::Int(1)).is_err());
    }

    #[test]
    fn truthiness_matches_js() {
        // node -e "console.log([0, -0, NaN, '', null, false, 1, 'a', [], {}].map(Boolean).join())"
        let vals = [
            Value::Int(0),
            Value::Float(-0.0),
            Value::Float(f64::NAN),
            s(""),
            Value::Null,
            Value::Bool(false),
            Value::Int(1),
            s("a"),
            arr(vec![]),
            obj(vec![]),
        ];
        let got: Vec<String> = vals.iter().map(|v| truthy(v).to_string()).collect();
        assert_eq!(
            got.join(","),
            "false,false,false,false,false,false,true,true,true,true"
        );
    }

    #[test]
    fn loose_equality_matches_js() {
        // node -e "console.log(['1'==1, 1=='1.0', ''==0, ' \t\n'==0, '0x1f'==31, '1e3'==1000, true==1, true=='1', false=='', null==0, null==null, NaN==NaN, 'Infinity'==1/0, '1_0'==10, '.5'==0.5, '5.'==5, '+5'==5, '0b101'==5, '-0x1'==-1, 'a'=='a', 2==2.0].join())"
        let cases = [
            (s("1"), Value::Int(1)),
            (Value::Int(1), s("1.0")),
            (s(""), Value::Int(0)),
            (s(" \t\n"), Value::Int(0)),
            (s("0x1f"), Value::Int(31)),
            (s("1e3"), Value::Int(1000)),
            (Value::Bool(true), Value::Int(1)),
            (Value::Bool(true), s("1")),
            (Value::Bool(false), s("")),
            (Value::Null, Value::Int(0)),
            (Value::Null, Value::Null),
            (Value::Float(f64::NAN), Value::Float(f64::NAN)),
            (s("Infinity"), Value::Float(f64::INFINITY)),
            (s("1_0"), Value::Int(10)),
            (s(".5"), Value::Float(0.5)),
            (s("5."), Value::Int(5)),
            (s("+5"), Value::Int(5)),
            (s("0b101"), Value::Int(5)),
            (s("-0x1"), Value::Int(-1)),
            (s("a"), s("a")),
            (Value::Int(2), Value::Float(2.0)),
        ];
        let got: Vec<String> = cases
            .iter()
            .map(|(a, b)| loose_eq(a, b).unwrap().to_string())
            .collect();
        assert_eq!(
            got.join(","),
            "true,true,true,true,true,true,true,true,true,false,true,false,true,false,true,true,true,true,false,true,true"
        );
    }

    #[test]
    fn loose_equality_of_objects_is_identity_and_object_vs_primitive_is_loud() {
        let a = arr(vec![Value::Int(1)]);
        assert_eq!(loose_eq(&a, &a.clone()).unwrap(), Value::Bool(true));
        assert_eq!(
            loose_eq(&a, &arr(vec![Value::Int(1)])).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(loose_eq(&a, &Value::Null).unwrap(), Value::Bool(false));
        assert!(
            loose_eq(&a, &Value::Int(1))
                .unwrap_err()
                .to_string()
                .contains("not supported")
        );
    }

    #[test]
    fn strict_equality_matches_js() {
        // node -e "console.log([1===1, 1===2, 1===1.0, '1'===1, 1==='1', 'a'==='a', 'a'==='b', true===1, true===true, false===0, null===null, null===0, null==='', NaN===NaN, '1'!=='1', 1!=='1'].join())"
        let cases = [
            (Value::Int(1), Value::Int(1)),
            (Value::Int(1), Value::Int(2)),
            (Value::Int(1), Value::Float(1.0)),
            (s("1"), Value::Int(1)),
            (Value::Int(1), s("1")),
            (s("a"), s("a")),
            (s("a"), s("b")),
            (Value::Bool(true), Value::Int(1)),
            (Value::Bool(true), Value::Bool(true)),
            (Value::Bool(false), Value::Int(0)),
            (Value::Null, Value::Null),
            (Value::Null, Value::Int(0)),
            (Value::Null, s("")),
            (Value::Float(f64::NAN), Value::Float(f64::NAN)),
            (s("1"), s("1")),
            (Value::Int(1), s("1")),
        ];
        let got: Vec<String> = cases
            .iter()
            .map(|(a, b)| strict_eq(a, b).unwrap().to_string())
            .collect();
        assert_eq!(
            got.join(","),
            "true,false,true,false,false,true,false,false,true,false,true,false,false,false,true,false"
        );
    }

    #[test]
    fn strict_equality_of_records_and_kinds_is_identity() {
        let mut program = crate::assembler::assemble(".func main\n    HALT\n", None, None).unwrap();
        program.cosm = Some(crush_cosm::CosmModule {
            fn_packages: Default::default(),
            kinds: vec![crush_cosm::KindDecl::crush("A")],
            interfaces: vec![],
        });
        let table = crate::cosm_rt::KindTable::load(&program).unwrap();
        let kind = Value::Kind(table.get("A").unwrap().clone());
        let func = Value::new_func(crate::vm::FuncValue {
            name: "f".into(),
            arity: 0,
            captured: vec![],
        });
        let record = crate::cosm_rt::new_record(table.get("A").unwrap());
        let another_record = crate::cosm_rt::new_record(table.get("A").unwrap());
        let mut other_program =
            crate::assembler::assemble(".func main\n    HALT\n", None, None).unwrap();
        other_program.cosm = Some(crush_cosm::CosmModule {
            fn_packages: Default::default(),
            kinds: vec![crush_cosm::KindDecl::crush("A")],
            interfaces: vec![],
        });
        let other_table = crate::cosm_rt::KindTable::load(&other_program).unwrap();
        let other_kind = Value::Kind(other_table.get("A").unwrap().clone());

        assert_eq!(
            strict_eq(&record, &record.clone()).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            strict_eq(&record, &another_record).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(strict_eq(&record, &kind).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&record, &func).unwrap(), Value::Bool(false));
        assert_eq!(
            strict_eq(&record, &Value::Null).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(
            strict_eq(&record, &Value::Int(1)).unwrap(),
            Value::Bool(false)
        );

        assert_eq!(strict_eq(&kind, &kind.clone()).unwrap(), Value::Bool(true));
        assert_eq!(strict_eq(&kind, &other_kind).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&kind, &record).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&kind, &func).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&kind, &Value::Null).unwrap(), Value::Bool(false));
        assert_eq!(
            strict_eq(&kind, &Value::Int(1)).unwrap(),
            Value::Bool(false)
        );
    }

    #[test]
    fn strict_equality_of_functions_is_identity() {
        let f = Value::new_func(crate::vm::FuncValue {
            name: "f".into(),
            arity: 0,
            captured: vec![],
        });
        let other = Value::new_func(crate::vm::FuncValue {
            name: "f".into(),
            arity: 0,
            captured: vec![],
        });
        assert_eq!(strict_eq(&f, &f.clone()).unwrap(), Value::Bool(true));
        assert_eq!(strict_eq(&f, &other).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&f, &arr(vec![])).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&f, &Value::Null).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&f, &Value::Int(1)).unwrap(), Value::Bool(false));
    }

    #[test]
    fn arity_counts_parameters_without_captures() {
        let f = Value::new_func(crate::vm::FuncValue {
            name: "f".into(),
            arity: 2,
            captured: vec![Value::Int(1)],
        });
        assert_eq!(arity(&f).unwrap(), Value::Int(2));
        assert!(matches!(
            arity(&Value::Int(2)),
            Err(VmError::NotCallable(_))
        ));
    }

    #[test]
    fn strict_equality_of_objects_is_identity() {
        let a = arr(vec![Value::Int(1)]);
        assert_eq!(strict_eq(&a, &a.clone()).unwrap(), Value::Bool(true));
        assert_eq!(
            strict_eq(&a, &arr(vec![Value::Int(1)])).unwrap(),
            Value::Bool(false)
        );
        let o = obj(vec![("a", Value::Int(1))]);
        assert_eq!(strict_eq(&o, &o.clone()).unwrap(), Value::Bool(true));
        assert_eq!(
            strict_eq(&o, &obj(vec![("a", Value::Int(1))])).unwrap(),
            Value::Bool(false)
        );
        // Unlike `==`, an object against a primitive is `false`, not a
        // ToPrimitive error.
        assert_eq!(strict_eq(&a, &Value::Int(1)).unwrap(), Value::Bool(false));
        assert_eq!(strict_eq(&a, &Value::Null).unwrap(), Value::Bool(false));
    }

    #[test]
    fn length_counts_utf16_units_like_node() {
        // node -e "console.log(['', 'hello', 'héllo', '日本語', '😀', 'a😀b', 'e\u0301', '👨‍👩‍👧', '\u{10FFFF}\uFFFF'].map(s => s.length).join())"
        let got: Vec<String> = [
            "",
            "hello",
            "héllo",
            "日本語",
            "😀",
            "a😀b",
            "e\u{301}",
            "👨‍👩‍👧",
            "\u{10FFFF}\u{FFFF}",
        ]
        .iter()
        .map(|x| length(&s(x)).unwrap().to_string())
        .collect();
        assert_eq!(got.join(","), "0,5,5,3,2,4,2,8,3");
        assert_eq!(
            length(&arr(vec![s("😀"), Value::Int(1)])).unwrap(),
            Value::Int(2)
        );
        for v in [Value::Null, Value::Int(3), obj(vec![])] {
            assert!(matches!(length(&v), Err(VmError::TypeError { .. })));
        }
    }

    fn log(args: Vec<Value>) -> String {
        text(format(&args).unwrap())
    }

    #[test]
    fn format_matches_node_inspect() {
        // node -e "console.log([1, 'a', true, null], [6], {a: 1, b: 'two'}, [], {}, -0, [-0, 1.5, 1e21])"
        assert_eq!(
            log(vec![
                arr(vec![Value::Int(1), s("a"), Value::Bool(true), Value::Null]),
                arr(vec![Value::Float(6.0)]),
                obj(vec![("a", Value::Int(1)), ("b", s("two"))]),
                arr(vec![]),
                obj(vec![]),
                Value::Float(-0.0),
                arr(vec![
                    Value::Float(-0.0),
                    Value::Float(1.5),
                    Value::Float(1e21)
                ]),
            ]),
            "[ 1, 'a', true, null ] [ 6 ] { a: 1, b: 'two' } [] {} -0 [ -0, 1.5, 1e+21 ]"
        );
        // node -e "console.log('s', 1, 'x y')"
        assert_eq!(log(vec![s("s"), Value::Int(1), s("x y")]), "s 1 x y");
        assert_eq!(log(vec![]), "");
    }

    #[test]
    fn format_quotes_and_escapes_strings_like_node() {
        // node -e "console.log([\"it's\", 'say \"hi\"', 'both \\' \"', 'all \\' \" \`', 'tab\\there', 'nl\\n', 'back\\\\slash', '\\x1b[0m', 'cafe'])"
        assert_eq!(
            log(vec![arr(vec![
                s("it's"),
                s("say \"hi\""),
                s("both ' \""),
                s("all ' \" `"),
                s("tab\there"),
                s("nl\n"),
                s("back\\slash"),
                s("\x1b[0m"),
                s("cafe"),
            ])]),
            "[\n  \"it's\",\n  'say \"hi\"',\n  `both ' \"`,\n  'all \\' \" `',\n  'tab\\there',\n  'nl\\n',\n  'back\\\\slash',\n  '\\x1B[0m',\n  'cafe'\n]"
        );
        // node -e "console.log(['café', 'ñ', '日本'])"
        assert_eq!(
            log(vec![arr(vec![s("café"), s("ñ"), s("日本")])]),
            "[ 'café', 'ñ', '日本' ]"
        );
    }

    #[test]
    fn format_keys_like_node() {
        // node -e "console.log({b: 1, 2: 'x', 'my-key': 3, 1: 'y', _ok: 4, '': 5})"
        assert_eq!(
            log(vec![obj(vec![
                ("b", Value::Int(1)),
                ("2", s("x")),
                ("my-key", Value::Int(3)),
                ("1", s("y")),
                ("_ok", Value::Int(4)),
                ("", Value::Int(5)),
            ])]),
            "{ '1': 'y', '2': 'x', b: 1, 'my-key': 3, _ok: 4, '': 5 }"
        );
    }

    #[test]
    fn format_depth_and_nesting_like_node() {
        // node -e "console.log({a: {b: {c: {d: 1}}}}, [[[[1]]]], [[[[]]]], {x: [1, {y: 2}]})"
        let deep = obj(vec![(
            "a",
            obj(vec![(
                "b",
                obj(vec![("c", obj(vec![("d", Value::Int(1))]))]),
            )]),
        )]);
        let deep_arr = arr(vec![arr(vec![arr(vec![arr(vec![Value::Int(1)])])])]);
        let deep_empty = arr(vec![arr(vec![arr(vec![arr(vec![])])])]);
        let mixed = obj(vec![(
            "x",
            arr(vec![Value::Int(1), obj(vec![("y", Value::Int(2))])]),
        )]);
        assert_eq!(
            log(vec![deep, deep_arr, deep_empty, mixed]),
            "{ a: { b: { c: [Object] } } } [ [ [ [Array] ] ] ] [ [ [ [] ] ] ] { x: [ 1, { y: 2 } ] }"
        );
    }

    #[test]
    fn format_breaks_long_lines_and_groups_like_node() {
        // node -e "console.log(Array.from({length: 30}, (_, i) => i * 7))"
        let nums = arr((0..30).map(|i| Value::Int(i * 7)).collect());
        assert_eq!(
            log(vec![nums]),
            "[\n    0,   7,  14,  21,  28,  35,  42,  49,\n   56,  63,  70,  77,  84,  91,  98, 105,\n  112, 119, 126, 133, 140, 147, 154, 161,\n  168, 175, 182, 189, 196, 203\n]"
        );
        // node -e "console.log({alpha: 'aaaaaaaaaaaaaaaa', beta: 'bbbbbbbbbbbbbbbbbbbb', gamma: 'cccccccccccccccccc', delta: 1})"
        let wide = obj(vec![
            ("alpha", s("aaaaaaaaaaaaaaaa")),
            ("beta", s("bbbbbbbbbbbbbbbbbbbb")),
            ("gamma", s("cccccccccccccccccc")),
            ("delta", Value::Int(1)),
        ]);
        assert_eq!(
            log(vec![wide]),
            "{\n  alpha: 'aaaaaaaaaaaaaaaa',\n  beta: 'bbbbbbbbbbbbbbbbbbbb',\n  gamma: 'cccccccccccccccccc',\n  delta: 1\n}"
        );
        // node -e "console.log(Array.from({length: 102}, (_, i) => i))"
        let many = arr((0..102).map(Value::Int).collect());
        assert_eq!(
            log(vec![many]),
            "[\n   0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11,\n  12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,\n  24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35,\n  36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,\n  48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59,\n  60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71,\n  72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83,\n  84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95,\n  96, 97, 98, 99,\n  ... 2 more items\n]"
        );
    }

    #[test]
    fn format_of_ints_past_2_pow_53_prints_js_doubles() {
        // node -e "console.log(7774233818054199000, [7774233818054199000, -9007199254740993], 9007199254740992)"
        let big = Value::Int(7_774_233_818_054_199_296);
        let line = log(vec![
            big.clone(),
            arr(vec![big.clone(), Value::Int(-9_007_199_254_740_993)]),
            Value::Int(9_007_199_254_740_992),
        ]);
        assert_eq!(
            line,
            "7774233818054199000 [ 7774233818054199000, -9007199254740992 ] 9007199254740992"
        );
    }

    #[test]
    fn format_directives_and_cycles_are_loud() {
        assert!(
            format(&[s("%d items"), Value::Int(3)])
                .unwrap_err()
                .to_string()
                .contains("format directives")
        );
        // A lone string is printed as is, `%` and all (node: `100%d`).
        assert_eq!(log(vec![s("100%d")]), "100%d");
        let a = arr(vec![]);
        if let Value::Array(inner) = &a {
            inner.borrow_mut().push(a.clone());
        }
        assert!(format(&[a]).unwrap_err().to_string().contains("circular"));
    }

    // ── js.method (expected values from node v26) ──

    fn call(name: &str, recv: Value, args: Vec<Value>) -> Result<Value, VmError> {
        let mut all = vec![s(name), recv];
        all.extend(args);
        method(&all)
    }

    fn text_of(v: Value) -> String {
        match v {
            Value::Str(t) => t,
            other => panic!("expected a string, got {other:?}"),
        }
    }

    #[test]
    fn string_methods_count_utf16_units() {
        // '😀x'.indexOf('x') === 2, 'a😀'.slice(1) === '😀', 'a😀'.charCodeAt(1) === 55357
        assert_eq!(
            call("indexOf", s("😀x"), vec![s("x")]).unwrap(),
            Value::Int(2)
        );
        assert_eq!(
            text_of(call("slice", s("a😀"), vec![Value::Int(1)]).unwrap()),
            "😀"
        );
        assert_eq!(
            call("charCodeAt", s("a😀"), vec![Value::Int(1)]).unwrap(),
            Value::Int(55357)
        );
        // Half a surrogate pair has no crush value: loud, never U+FFFD.
        assert!(call("charAt", s("😀"), vec![Value::Int(0)]).is_err());
        assert!(call("slice", s("😀"), vec![Value::Int(1)]).is_err());
    }

    #[test]
    fn string_methods_edge_cases() {
        // '\u{feff} a \u{85}'.trim() === 'a \u{85}' (U+0085 is not JS whitespace)
        assert_eq!(
            text_of(call("trim", s("\u{feff} a \u{85}"), vec![]).unwrap()),
            "a \u{85}"
        );
        // 'abc'.charCodeAt(5) is NaN
        assert!(
            matches!(call("charCodeAt", s("abc"), vec![Value::Int(5)]).unwrap(), Value::Float(f) if f.is_nan())
        );
        // 'ab'.repeat(-1) and 'ab'.repeat(Infinity) throw RangeError
        assert!(call("repeat", s("ab"), vec![Value::Int(-1)]).is_err());
        assert!(call("repeat", s("ab"), vec![Value::Float(f64::INFINITY)]).is_err());
        // 'a.b'.split('.', -1) splits fully: ToUint32(-1) is 2^32 - 1
        assert_eq!(
            call("split", s("a.b"), vec![s("."), Value::Int(-1)])
                .unwrap()
                .to_string(),
            call("split", s("a.b"), vec![s(".")]).unwrap().to_string()
        );
        // 'abc'.substring(2, 0) === 'ab'; 'abc'.slice(2, 0) === ''
        assert_eq!(
            text_of(call("substring", s("abc"), vec![Value::Int(2), Value::Int(0)]).unwrap()),
            "ab"
        );
        assert_eq!(
            text_of(call("slice", s("abc"), vec![Value::Int(2), Value::Int(0)]).unwrap()),
            ""
        );
        // 'aXbX'.replace('X', '$1$<n>') === 'a$1$<n>bX' (no capture groups)
        assert_eq!(
            text_of(call("replace", s("aXbX"), vec![s("X"), s("$1$<n>")]).unwrap()),
            "a$1$<n>bX"
        );
        // 'abc'.at(3) is undefined: loud until crush has one
        assert!(call("at", s("abc"), vec![Value::Int(3)]).is_err());
        // 1.5 as an argument is ToString'd: 'x'.concat(1.5, 1e21) === 'x1.51e+21'
        assert_eq!(
            text_of(
                call(
                    "concat",
                    s("x"),
                    vec![Value::Float(1.5), Value::Float(1e21)]
                )
                .unwrap()
            ),
            "x1.51e+21"
        );
    }

    #[test]
    fn array_methods_follow_js_equality() {
        let nan = Value::Float(f64::NAN);
        // [NaN].indexOf(NaN) === -1, [NaN].includes(NaN) === true
        assert_eq!(
            call("indexOf", arr(vec![nan.clone()]), vec![nan.clone()]).unwrap(),
            Value::Int(-1)
        );
        assert_eq!(
            call("includes", arr(vec![nan.clone()]), vec![nan]).unwrap(),
            Value::Bool(true)
        );
        // [1, 2.0].indexOf(2) === 1; [1].indexOf('1') === -1
        assert_eq!(
            call(
                "indexOf",
                arr(vec![Value::Int(1), Value::Float(2.0)]),
                vec![Value::Int(2)]
            )
            .unwrap(),
            Value::Int(1)
        );
        assert_eq!(
            call("indexOf", arr(vec![Value::Int(1)]), vec![s("1")]).unwrap(),
            Value::Int(-1)
        );
        // [1, 2, 1].lastIndexOf(1, -2) === 0
        assert_eq!(
            call(
                "lastIndexOf",
                arr(vec![Value::Int(1), Value::Int(2), Value::Int(1)]),
                vec![Value::Int(1), Value::Int(-2)]
            )
            .unwrap(),
            Value::Int(0)
        );
    }

    /// Take a deeply nested array apart one level at a time: dropping it
    /// whole recurses once per level, which overflows a test thread's stack
    /// on aarch64 once the test is over.
    fn unnest(mut v: Value) {
        while let Value::Array(a) = v {
            let inner = a.borrow_mut().pop();
            match inner {
                Some(next) => v = next,
                None => break,
            }
        }
    }

    #[test]
    fn join_refuses_deep_nesting_instead_of_overflowing() {
        // An array nested 5000 deep used to overflow the stack in `.join()`.
        let mut v = arr(vec![Value::Int(1)]);
        for _ in 0..5000 {
            v = arr(vec![v]);
        }
        let err = call("join", v.clone(), vec![]).unwrap_err().to_string();
        assert!(err.contains("nested more than 1024 deep"), "{err}");
        unnest(v);
        // 100 deep is fine: [[[...[1]...]]].join() === '1'
        let mut ok = arr(vec![Value::Int(1)]);
        for _ in 0..100 {
            ok = arr(vec![ok]);
        }
        assert_eq!(text_of(call("join", ok, vec![]).unwrap()), "1");
    }

    #[test]
    fn array_methods_mutate_and_refuse_undefined() {
        let a = arr(vec![Value::Int(10), Value::Int(9), Value::Int(1)]);
        // [10, 9, 1].sort() is [1, 10, 9]: by text, in place
        let sorted = call("sort", a.clone(), vec![]).unwrap();
        assert_eq!(sorted.to_string(), a.to_string());
        assert_eq!(text_of(call("join", a.clone(), vec![]).unwrap()), "1,10,9");
        // A cyclic array joins as '' where it repeats: a.push(a); a.join() === '1,10,9,'
        if let Value::Array(rc) = &a {
            rc.borrow_mut().push(a.clone());
        }
        assert_eq!(text_of(call("join", a, vec![]).unwrap()), "1,10,9,");
        // [].pop() and [].shift() are undefined: loud
        assert!(call("pop", arr(vec![]), vec![]).is_err());
        assert!(call("shift", arr(vec![]), vec![]).is_err());
        // Not a string or an array: loud
        assert!(call("join", Value::Int(1), vec![]).is_err());
        assert!(call("map", arr(vec![]), vec![]).is_err());
    }

    #[test]
    fn long_results_are_refused_while_building() {
        // node throws `RangeError: Invalid string length` past 2^29 - 24 units;
        // a small limit shows that the check comes before the copy.
        let join = |items: Vec<Value>, sep: &str, limit| {
            let Value::Array(a) = arr(items) else {
                unreachable!()
            };
            super::join(&a, sep, js_core::TextBuilder::with_limit(limit))
                .map(|out| out.finish())
                .map_err(|e| e.to_string())
        };
        let items = || vec![s("ab"), arr(vec![s("c"), Value::Null]), s("😀")];
        // ['ab', ['c', null], '😀'].join('--') === 'ab--c,--😀' (10 units)
        assert_eq!(join(items(), "--", 10).unwrap(), "ab--c,--😀");
        let err = join(items(), "--", 9).unwrap_err();
        assert!(err.contains("RangeError: Invalid string length"), "{err}");

        // 'aXbX'.replaceAll('X', "$'$`$&$$$1") === 'abXaX$$1baXbX$$1'
        let replace = |limit| js_core::replace_within("aXbX", "X", "$'$`$&$$$1", true, limit);
        assert_eq!(replace(16).unwrap(), "abXaX$$1baXbX$$1");
        assert_eq!(
            replace(15).unwrap_err(),
            "RangeError: Invalid string length"
        );
    }

    #[test]
    fn an_optional_argument_that_may_be_undefined_is_loud() {
        // let end; 'abc'.slice(1, end) === 'bc', but 'abc'.slice(1, null) === ''.
        let cases = [
            ("slice", s("abc"), vec![Value::Int(1)]),
            ("substring", s("abc"), vec![Value::Int(1)]),
            ("endsWith", s("abc"), vec![s("c")]),
            ("lastIndexOf", s("abc"), vec![s("c")]),
            ("padStart", s("abc"), vec![Value::Int(5)]),
            ("split", s("abc"), vec![]),
            ("split", s("abc"), vec![s("b")]),
            ("join", arr(vec![s("a"), s("b")]), vec![]),
            ("slice", arr(vec![s("a"), s("b")]), vec![Value::Int(1)]),
            ("fill", arr(vec![s("a")]), vec![s("b"), Value::Int(0)]),
        ];
        for (name, recv, mut args) in cases {
            assert!(call(name, recv.clone(), args.clone()).is_ok(), "{name}");
            args.push(Value::Null);
            let err = call(name, recv, args).unwrap_err().to_string();
            assert!(err.contains("can't tell apart"), "{name}: {err}");
        }
        // null and undefined both start at 0: 'abc'.slice(null) === 'abc'
        assert_eq!(
            text_of(call("slice", s("abc"), vec![Value::Null]).unwrap()),
            "abc"
        );
        // [{ toString() { return 'own'; } }].join() === 'own': not run, so loud
        let own = arr(vec![obj(vec![("toString", Value::Int(1))])]);
        assert!(call("join", own, vec![]).is_err());
    }

    #[test]
    fn method_arguments_keep_their_identity() {
        let mut program = crate::assembler::assemble(".func main\n    HALT\n", None, None).unwrap();
        program.cosm = Some(crush_cosm::CosmModule {
            fn_packages: Default::default(),
            kinds: vec![crush_cosm::KindDecl::crush("P")],
            interfaces: vec![],
        });
        let table = crate::cosm_rt::KindTable::load(&program).unwrap();
        let kind = Value::Kind(table.get("P").unwrap().clone());
        let p = crate::cosm_rt::new_record(table.get("P").unwrap());
        // As the VMs call it: through the capability boundary.
        let call_cap = |name: &str, recv: &Value, args: Vec<Value>| {
            let mut all = vec![s(name), recv.clone()];
            all.extend(args);
            method(&crate::cosm_rt::cap_args("js.method", all).unwrap()).unwrap()
        };
        // [P, p].indexOf(p) === 1, [P, p].includes(P)
        let a = arr(vec![kind.clone(), p.clone()]);
        assert_eq!(call_cap("indexOf", &a, vec![p.clone()]), Value::Int(1));
        assert_eq!(call_cap("lastIndexOf", &a, vec![p.clone()]), Value::Int(1));
        assert_eq!(call_cap("includes", &a, vec![kind]), Value::Bool(true));
        // Stored arguments are the object itself: b.unshift(p); b[0] === p
        let b = arr(vec![Value::Int(1)]);
        call_cap("unshift", &b, vec![p.clone()]);
        assert_eq!(call_cap("indexOf", &b, vec![p]), Value::Int(0));
    }
}
