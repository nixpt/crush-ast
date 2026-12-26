//! Runtime context shared between JIT-compiled code and the host.
//!
//! The [`JitContext`] is passed as a pointer argument to every JIT-compiled function.
//! Field offsets are fixed (ABI-stable) so the compiler can emit known offsets.
//!
//! # Layout (64-bit systems)
//!
//! | Offset | Size | Field |
//! |--------|------|-------|
//! | 0      | 8192 | stack[1024] |
//! | 8192   | 8    | stack_top |
//! | 8200   | 512  | locals[64] |
//! | 8712   | 8    | n_locals |
//! | 8720   | 8    | result |
//! | 8728   | 8    | budget |
//! | 8736   | 4    | error |
//! | 8740   | 4    | _pad |
//! | 8744   | 8    | arena |
//! | 8752   | 8    | capabilities |
//! | 8760   | 8    | hal |
//! | 8768   | 1024 | call_stack[64] |
//! | 9792   | 8    | call_stack_top |
//! | 9800   | 8    | helper_fn (function pointer) |
//! | 9808   | 8    | strings_ptr (raw pointer to Vec<String>) |
//! | 9816   | 8    | handler_pc (resolved handler PC for throw dispatch) |
//! | 9824   | 8    | handler_stack_top |
//! | 9832   | 256  | handler_stack[16] (JitHandlerFrame × 16) |
//! | 10088  | 8    | saved_pc (resume PC after host request yield) |
//! | 10096  | 4    | host_request_tag (which HostRequest variant) |
//! | 10100  | 4    | _pad3 |
//! | 10104  | —    | total |

use crate::value::{JitValue, TAG_FALSE, TAG_NULL};
use crush_vm::fastvm::similarity::calculate_similarity;
use crush_vm::memory::{Arena, Object};
use crush_vm::value::RuntimeValue;
use std::ffi::c_void;

/// A no-op HAL used as default when no real HAL is provided to the JIT.
#[doc(hidden)]
#[derive(Debug)]
pub struct DummyHal;
impl crush_vm::fastvm::Hal for DummyHal {}

/// Maximum number of stack slots before spilling.
pub const JIT_STACK_SIZE: usize = 1024;

/// Maximum number of local variables.
pub const JIT_MAX_LOCALS: usize = 64;

/// Maximum call depth before overflow.
pub const JIT_MAX_CALL_DEPTH: usize = 64;

/// Type of a JIT runtime helper function.
///
/// Called by JIT-compiled code via `call_indirect`. Receives the context pointer,
/// an opcode identifying the operation, and an extra `arg` value (typically
/// `instr.arg` from the instruction being compiled).
pub type JitHelper = unsafe extern "C" fn(ctx: *mut JitContext, opcode: i64, arg: i64);

// ── Helper opcodes ─────────────────────────────────────────────────────────

pub(crate) const OP_PUSH_STR: i64 = 0;
pub(crate) const OP_MAKE_LIST: i64 = 1;
pub(crate) const OP_MAKE_MAP: i64 = 2;
pub(crate) const OP_INDEX: i64 = 3;
pub(crate) const OP_LEN: i64 = 4;
pub(crate) const OP_TYPEOF: i64 = 5;
pub(crate) const OP_NEW_ARRAY: i64 = 6;
pub(crate) const OP_ARRAY_PUSH: i64 = 7;
pub(crate) const OP_ARRAY_POP: i64 = 8;
pub(crate) const OP_ARR_SET: i64 = 9;
pub(crate) const OP_STR_CONTAINS: i64 = 10;
pub(crate) const OP_STR_STARTS_WITH: i64 = 11;
pub(crate) const OP_STR_ENDS_WITH: i64 = 12;
pub(crate) const OP_STR_TO_UPPER: i64 = 13;
pub(crate) const OP_STR_TO_LOWER: i64 = 14;
pub(crate) const OP_STR_TRIM: i64 = 15;
pub(crate) const OP_STR_SPLIT: i64 = 16;
pub(crate) const OP_STR_REPLACE: i64 = 17;
pub(crate) const OP_STR_JOIN: i64 = 18;
pub(crate) const OP_CAST: i64 = 19;
pub(crate) const OP_NEW_TUPLE: i64 = 20;
pub(crate) const OP_NEW_LIST: i64 = 21;
pub(crate) const OP_NEW_VECTOR: i64 = 22;
pub(crate) const OP_NEW_SET: i64 = 23;
pub(crate) const OP_MAKE_RANGE: i64 = 24;
pub(crate) const OP_CAP_CALL: i64 = 25;
pub(crate) const OP_TUPLE_PUSH: i64 = 26;
pub(crate) const OP_LIST_PUSH: i64 = 27;
pub(crate) const OP_VECTOR_PUSH: i64 = 28;
pub(crate) const OP_SET_PUSH: i64 = 29;
pub(crate) const OP_GET_FIELD: i64 = 30;
pub(crate) const OP_SET_FIELD: i64 = 31;

/// `ctx.error` for a runtime error whose message is in [`take_error_message`]
/// (COSM K1.4: a write to a sealed Kind's undeclared field).
pub(crate) const ERR_COSM: i32 = 5;

thread_local! {
    static ERROR_MESSAGE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn set_error_message(msg: String) {
    ERROR_MESSAGE.with(|m| *m.borrow_mut() = Some(msg));
}

/// The message of the last [`ERR_COSM`] or [`ERR_UNINIT`] error on this thread.
pub(crate) fn take_error_message() -> Option<String> {
    ERROR_MESSAGE.with(|m| m.borrow_mut().take())
}
pub(crate) const OP_NEW_OBJ: i64 = 32;
pub(crate) const OP_NEW_STRUCT: i64 = 33;
pub(crate) const OP_STR_SIM: i64 = 34;
pub(crate) const OP_ENTER_TRY: i64 = 35;
pub(crate) const OP_EXIT_TRY: i64 = 36;
pub(crate) const OP_THROW: i64 = 37;
pub(crate) const OP_ADD_STR: i64 = 38;
pub(crate) const OP_CMP_ORDERED: i64 = 39;
/// Pop a value, push its canonical truthiness as a bool (CRUSH-134).
pub(crate) const OP_TRUTHY: i64 = 40;
pub(crate) const OP_MAP_KEYS: i64 = 41;
/// A checked local load found its slot unassigned (arg = slot index): set
/// [`ERR_UNINIT`] with the VMs' message (CRUSH-zorro-55).
pub(crate) const OP_UNINIT_LOAD: i64 = 42;
/// Structural `==` / `!=` (arg = 0 for `==`, 1 for `!=`). Pops two values and
/// pushes a bool, using the canonical equality shared with FastVM
/// (`crush_vm::value::runtime_value_eq`) so strings/arrays/maps compare by
/// value, not arena identity (CRUSH-215).
pub(crate) const OP_CMP_EQUAL: i64 = 43;
/// The cap_call "pop" capability (CRUSH-391): pop the array, push only the
/// removed element — the method-call form's value (unlike OP_ARRAY_POP,
/// which keeps [array, value] for the `array.pop(a)` opcode path).
pub(crate) const OP_ARRAY_POP_VALUE: i64 = 44;
/// `call_member <name> <argc>` for built-in array members (#559):
/// `arg` packs `(argc << 32) | (name_idx & 0xffff_ffff)`.
pub(crate) const OP_CALL_ARRAY_MEMBER: i64 = 45;

/// `ctx.error` for a load of an unassigned local; the message is in
/// [`take_error_message`] (CRUSH-zorro-55).
pub(crate) const ERR_UNINIT: i32 = 6;
/// `ctx.error` for integer or float division/remainder by zero (CRUSH-213).
/// The JIT must check the divisor itself: `sdiv`/`srem` trap in the hardware
/// (SIGILL/SIGFPE), and `fdiv` by zero would silently yield `inf`.
pub(crate) const ERR_DIV_ZERO: i32 = 7;
/// `ctx.error` for an arithmetic overflow, e.g. the 48-bit int payload check
/// on `i64::MIN / -1`'s analog (CRUSH-213).
pub(crate) const ERR_ARITH_OVERFLOW: i32 = 8;
/// `ctx.error` when an operation would read or write outside `ctx.stack`
/// (more than [`JIT_STACK_SIZE`] live values, or a pop/peek below the
/// bottom). The compiled code checks every stack slot it touches and stops
/// the run with this code; [`JitContext::push`] does the same.
pub(crate) const ERR_STACK: i32 = 9;
/// `ctx.error` for a panic caught inside [`jit_runtime_helper`].
pub(crate) const ERR_PANIC: i32 = 10;
/// `ctx.error` when a local access or a call would use a call frame outside
/// `ctx.locals` / `ctx.call_stack`.
pub(crate) const ERR_FRAME: i32 = 11;

/// Default no-op helper (used when no helper is registered).
unsafe extern "C" fn jit_helper_noop(_ctx: *mut JitContext, _opcode: i64, _arg: i64) {}

/// Convert a `JitValue` to a `RuntimeValue`.
fn jit_to_rtv(v: JitValue) -> RuntimeValue {
    if let Some(i) = v.to_int() {
        RuntimeValue::Int(i)
    } else if let Some(f) = v.to_float() {
        RuntimeValue::Float(f)
    } else if let Some(b) = v.to_bool() {
        RuntimeValue::Bool(b)
    } else if v.is_null() {
        RuntimeValue::Null
    } else if let Some(idx) = v.to_ref() {
        RuntimeValue::Ref(idx)
    } else {
        RuntimeValue::Null
    }
}

/// Equality of two JIT immediates without arena access (int, float, bool,
/// null). Refs fall back to raw-bit identity. Only used by `OP_CMP_EQUAL`
/// when no arena is present (which should not happen during a run).
fn jit_immediate_eq(a: JitValue, b: JitValue) -> bool {
    if let (Some(x), Some(y)) = (a.to_int(), b.to_int()) {
        x == y
    } else if let (Some(x), Some(y)) = (a.to_float(), b.to_float()) {
        x == y
    } else if let (Some(x), Some(y)) = (a.to_int(), b.to_float()) {
        crush_vm::value::int_eq_float(x, y)
    } else if let (Some(x), Some(y)) = (a.to_float(), b.to_int()) {
        crush_vm::value::int_eq_float(y, x)
    } else if let (Some(x), Some(y)) = (a.to_bool(), b.to_bool()) {
        x == y
    } else {
        a.is_null() && b.is_null()
    }
}

/// Convert a `&RuntimeValue` to a `JitValue`.
fn rtv_to_jit(v: &RuntimeValue) -> JitValue {
    match v {
        RuntimeValue::Int(i) => JitValue::int(*i),
        RuntimeValue::Float(f) => JitValue::float(*f),
        RuntimeValue::Bool(b) => JitValue::bool(*b),
        RuntimeValue::Null => JitValue::null(),
        RuntimeValue::Ref(idx) => JitValue::from_ref(*idx),
        RuntimeValue::String(_s) => {
            // Direct string values should not appear in JIT context;
            // if they do, fall back to null.
            JitValue::null()
        }
    }
}

/// Helper: unwrap arena pointer, returning None if null.
fn arena_mut(ptr: *mut c_void) -> Option<&'static mut Arena> {
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *(ptr as *mut Arena) })
    }
}

/// Helper: read-only arena access.
fn arena_ref(ptr: *mut c_void) -> Option<&'static Arena> {
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &*(ptr as *const Arena) })
    }
}

/// Helper: convert a JitValue into a String by inspecting arena contents.
fn jit_val_to_string(v: JitValue, arena: &Arena) -> Option<String> {
    if let Some(ref_idx) = v.to_ref()
        && let Some(Object::Str(s)) = arena.get(ref_idx)
    {
        return Some(s.clone());
    }
    None
}

/// Fallback: convert a non-string JitValue to its text representation.
/// Used by `OP_ADD_STR` when `jit_val_to_string` returns `None` (e.g. int,
/// float, bool, null, or non-string ref). Delegates to `Display`.
fn jit_value_to_text(v: JitValue) -> String {
    v.to_string()
}

/// Helper: convert a Vec<JitValue> to Vec<RuntimeValue>.
fn jit_vec_to_rtv(items: Vec<JitValue>) -> Vec<RuntimeValue> {
    items.into_iter().map(jit_to_rtv).collect()
}

/// JIT runtime helper dispatch function.
///
/// Called from JIT-compiled code for arena-dependent operations. Handles
/// PushStr, MakeList, Index, Len, TypeOf, string ops, array ops, Cast, etc.
///
/// # Safety
///
/// `ctx` must point to a valid, aligned `JitContext`. Its `strings_ptr` must
/// point to a live `Vec<String>` (or be null). Its `arena` must point to a
/// live `Arena` (or be null).
pub unsafe extern "C" fn jit_runtime_helper(ctx: *mut JitContext, opcode: i64, arg: i64) {
    // A panic must not unwind across the `extern "C"` boundary (that aborts the
    // host). Catch it and surface it as a runtime error with its own
    // code ([`ERR_PANIC`]).
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: same contract as this function.
        unsafe { jit_runtime_helper_inner(ctx, opcode, arg) }
    }));
    if caught.is_err() && !ctx.is_null() {
        // SAFETY: `ctx` is valid per this function's contract.
        unsafe { (*ctx).error = ERR_PANIC };
    }
}

/// Body of [`jit_runtime_helper`]; see there for the safety contract.
unsafe fn jit_runtime_helper_inner(ctx: *mut JitContext, opcode: i64, arg: i64) {
    // SAFETY: `ctx` is guaranteed valid by the JIT caller.
    let ctx = unsafe { &mut *ctx };
    let strings: Option<&Vec<String>> = if ctx.strings_ptr.is_null() {
        None
    } else {
        unsafe { Some(&*(ctx.strings_ptr as *const Vec<String>)) }
    };

    match opcode {
        // ════════════════════════════════════════════════════════════════════
        // OP_PUSH_STR (0)
        // ════════════════════════════════════════════════════════════════════
        OP_PUSH_STR => {
            let str_idx = arg as usize;
            let s = strings
                .and_then(|ss| ss.get(str_idx))
                .cloned()
                .unwrap_or_default();
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let ptr = arena.alloc(Object::Str(s));
            ctx.push(JitValue::from_ref(ptr));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_MAKE_LIST (1)
        // ════════════════════════════════════════════════════════════════════
        OP_MAKE_LIST => {
            if arg < 0 {
                ctx.error = ERR_STACK;
                return;
            }
            let count = arg as usize;
            if count > ctx.stack_top {
                ctx.error = ERR_STACK;
                return;
            }
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(ctx.pop().unwrap_or(JitValue::null()));
            }
            items.reverse();
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let ptr = arena.alloc(Object::Array(jit_vec_to_rtv(items)));
            ctx.push(JitValue::from_ref(ptr));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_MAKE_MAP (2)
        // ════════════════════════════════════════════════════════════════════
        OP_MAKE_MAP => {
            if arg < 0 {
                ctx.error = ERR_STACK;
                return;
            }
            let count = arg as usize;
            if count.saturating_mul(2) > ctx.stack_top {
                ctx.error = ERR_STACK;
                return;
            }
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let mut map = std::collections::HashMap::new();
            for _ in 0..count {
                let val = ctx.pop().unwrap_or(JitValue::null());
                let key = ctx.pop().unwrap_or(JitValue::null());
                if let Some(s) = jit_val_to_string(key, arena) {
                    map.insert(s, jit_to_rtv(val));
                }
            }
            let ptr = arena.alloc(Object::Map(map));
            ctx.push(JitValue::from_ref(ptr));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_INDEX (3)
        // ════════════════════════════════════════════════════════════════════
        OP_INDEX => {
            let key = ctx.pop().unwrap_or(JitValue::null());
            let container = ctx.pop().unwrap_or(JitValue::null());
            let mut indexed_char: Option<char> = None;
            let result = {
                let arena = match arena_ref(ctx.arena) {
                    Some(a) => a,
                    None => {
                        ctx.push(JitValue::null());
                        return;
                    }
                };
                match container.to_ref() {
                    Some(ref_idx) => match arena.get(ref_idx) {
                        Some(Object::Array(items)) => match key.to_int() {
                            Some(idx) => wrap_index(idx, items.len())
                                .and_then(|i| items.get(i))
                                .map(rtv_to_jit)
                                .unwrap_or(JitValue::null()),
                            None => JitValue::null(),
                        },
                        Some(Object::Map(map)) => jit_val_to_string(key, arena)
                            .and_then(|s| map.get(&s))
                            .map(rtv_to_jit)
                            .unwrap_or(JitValue::null()),
                        Some(Object::Str(s)) => {
                            if let Some(idx) = key.to_int() {
                                indexed_char = if s.is_ascii() {
                                    wrap_index(idx, s.len()).map(|i| s.as_bytes()[i] as char)
                                } else {
                                    wrap_index(idx, s.chars().count())
                                        .and_then(|i| s.chars().nth(i))
                                };
                            }
                            JitValue::null()
                        }
                        _ => JitValue::null(),
                    },
                    None => JitValue::null(),
                }
            };
            let result = if let Some(c) = indexed_char {
                // Shared borrow of `ctx.arena` has ended; safe to take `&mut Arena`.
                if let Some(a) = arena_mut(ctx.arena) {
                    let cp = a.alloc(Object::Str(c.to_string()));
                    JitValue::from_ref(cp)
                } else {
                    JitValue::null()
                }
            } else {
                result
            };
            ctx.push(result);
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_LEN (4)
        // ════════════════════════════════════════════════════════════════════
        OP_LEN => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_ref(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let len = match val.to_ref() {
                Some(ref_idx) => match arena.get(ref_idx) {
                    Some(Object::Array(a)) => a.len(),
                    Some(Object::Map(m)) => m.len(),
                    // CRUSH-114: shared byte-length semantics with every backend.
                    Some(Object::Str(s)) => crush_vm::str_len::str_len(s) as usize,
                    Some(Object::Tuple(t)) => t.len(),
                    Some(Object::Vector(v)) => v.len(),
                    Some(Object::Set(s)) => s.len(),
                    _ => {
                        ctx.push(JitValue::null());
                        return;
                    }
                },
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            ctx.push(JitValue::int(len as i64));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_TYPEOF (5)
        // ════════════════════════════════════════════════════════════════════
        OP_TYPEOF => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let type_name = if val.is_null() {
                "null"
            } else if val.to_bool().is_some() {
                "bool"
            } else if val.is_int() {
                "int"
            } else if val.is_float() {
                "float"
            } else if let Some(ref_idx) = val.to_ref() {
                match arena.get(ref_idx) {
                    Some(Object::Str(_)) => "string",
                    Some(Object::Array(_)) => "array",
                    Some(Object::Map(_)) => "map",
                    Some(Object::Tuple(_)) => "tuple",
                    Some(Object::List(_)) => "list",
                    Some(Object::Vector(_)) => "vector",
                    Some(Object::Set(_)) => "set",
                    Some(_) => "ref",
                    None => "unknown",
                }
            } else {
                "unknown"
            };
            let ptr = arena.alloc(Object::Str(type_name.to_string()));
            ctx.push(JitValue::from_ref(ptr));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_NEW_ARRAY (6)
        // ════════════════════════════════════════════════════════════════════
        OP_NEW_ARRAY => {
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let ptr = arena.alloc(Object::Array(Vec::new()));
            ctx.push(JitValue::from_ref(ptr));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_ARRAY_PUSH (7)
        // ════════════════════════════════════════════════════════════════════
        OP_ARRAY_PUSH => {
            // Same stack contract as FastVM / CVM1: pop value and array, push
            // the array back. An array literal compiles to `new_array` then
            // `push x; array_push` per element, so dropping the array (as
            // this did) left the next element pushing into nothing and
            // `len([1, 2, 3])` was null (CRUSH-142).
            let val = ctx.pop().unwrap_or(JitValue::null());
            let container = ctx.pop().unwrap_or(JitValue::null());
            let pushed = container.to_ref().is_some_and(|ref_idx| {
                arena_mut(ctx.arena).is_some_and(|arena| match arena.get_mut(ref_idx) {
                    Ok(Object::Array(arr)) => {
                        arr.push(jit_to_rtv(val));
                        true
                    }
                    _ => false,
                })
            });
            if !pushed {
                ctx.error = 1; // FastVM: TypeMismatch
            }
            ctx.push(container);
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_ARRAY_POP (8)
        // ════════════════════════════════════════════════════════════════════
        OP_ARRAY_POP => {
            // FastVM / CVM1 leave the array, then the popped value (CRUSH-142).
            let container = ctx.pop().unwrap_or(JitValue::null());
            let popped = container.to_ref().and_then(|ref_idx| {
                arena_mut(ctx.arena).and_then(|arena| match arena.get_mut(ref_idx) {
                    Ok(Object::Array(arr)) => Some(arr.pop()),
                    _ => None,
                })
            });
            let result = match popped {
                Some(v) => v.map(|v| rtv_to_jit(&v)).unwrap_or(JitValue::null()),
                None => {
                    ctx.error = 1; // FastVM: TypeMismatch
                    JitValue::null()
                }
            };
            ctx.push(container);
            ctx.push(result);
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_ARRAY_POP_VALUE (44) — cap_call "pop" (CRUSH-391)
        // ════════════════════════════════════════════════════════════════════
        OP_ARRAY_POP_VALUE => {
            // The capability's contract: only the removed element stays —
            // null for an empty array, matching the portable VM's dispatch.
            let container = ctx.pop().unwrap_or(JitValue::null());
            let popped = container.to_ref().and_then(|ref_idx| {
                arena_mut(ctx.arena).and_then(|arena| match arena.get_mut(ref_idx) {
                    Ok(Object::Array(arr)) => Some(arr.pop()),
                    _ => None,
                })
            });
            match popped {
                Some(v) => {
                    let result = v.map(|v| rtv_to_jit(&v)).unwrap_or(JitValue::null());
                    ctx.push(result);
                }
                None => {
                    ctx.error = 1; // FastVM: TypeMismatch
                }
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_CALL_ARRAY_MEMBER (45) — call_member array fallback (#559)
        // ════════════════════════════════════════════════════════════════════
        OP_CALL_ARRAY_MEMBER => {
            let name_idx = (arg & 0xffff_ffff) as usize;
            let argc = ((arg as u64) >> 32) as usize;
            let name = if ctx.strings_ptr.is_null() {
                String::new()
            } else {
                let strings = unsafe { &*(ctx.strings_ptr as *const Vec<String>) };
                strings.get(name_idx).cloned().unwrap_or_default()
            };
            let recv = jit_to_rtv(ctx.pop().unwrap_or(JitValue::null()));
            let mut args = Vec::with_capacity(argc);
            for _ in 0..argc {
                args.push(jit_to_rtv(ctx.pop().unwrap_or(JitValue::null())));
            }
            if let Some(arena) = arena_mut(ctx.arena) {
                match crush_vm::fastvm::execution::exec_array_member(arena, &name, recv, &args) {
                    Ok(v) => ctx.push(rtv_to_jit(&v)),
                    Err(e) => {
                        set_error_message(e.to_string());
                        ctx.error = ERR_COSM;
                    }
                }
            } else {
                ctx.error = 1;
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_ARR_SET (9)
        // ════════════════════════════════════════════════════════════════════
        OP_ARR_SET => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let key = ctx.pop().unwrap_or(JitValue::null());
            let container = ctx.pop().unwrap_or(JitValue::null());
            if let Some(ref_idx) = container.to_ref()
                && let Some(arena) = arena_mut(ctx.arena)
                && let Ok(Object::Array(arr)) = arena.get_mut(ref_idx)
            {
                // #442: a negative index counts from the end; a write out of
                // range or with a non-Int index is an error, as on FastVM
                // (it used to be dropped silently).
                match key.to_int().and_then(|idx| wrap_index(idx, arr.len())) {
                    Some(i) => arr[i] = jit_to_rtv(val),
                    None => ctx.error = 1,
                }
            }
            // CVM1 and FastVM push the array back (the compiler POPs it after
            // `a[i] = v`); without it that POP ate a live value (CRUSH-146).
            ctx.push(container);
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_CONTAINS (10)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_CONTAINS => {
            let pattern = ctx.pop().unwrap_or(JitValue::null());
            let target = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_ref(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match (
                jit_val_to_string(pattern, arena),
                jit_val_to_string(target, arena),
            ) {
                (Some(p), Some(s)) => ctx.push(JitValue::bool(s.contains(&p))),
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_STARTS_WITH (11)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_STARTS_WITH => {
            let pattern = ctx.pop().unwrap_or(JitValue::null());
            let target = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_ref(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match (
                jit_val_to_string(pattern, arena),
                jit_val_to_string(target, arena),
            ) {
                (Some(p), Some(s)) => ctx.push(JitValue::bool(s.starts_with(&p))),
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_ENDS_WITH (12)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_ENDS_WITH => {
            let pattern = ctx.pop().unwrap_or(JitValue::null());
            let target = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_ref(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match (
                jit_val_to_string(pattern, arena),
                jit_val_to_string(target, arena),
            ) {
                (Some(p), Some(s)) => ctx.push(JitValue::bool(s.ends_with(&p))),
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_TO_UPPER (13)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_TO_UPPER => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match jit_val_to_string(val, arena) {
                Some(s) => {
                    let ptr = arena.alloc(Object::Str(s.to_uppercase()));
                    ctx.push(JitValue::from_ref(ptr));
                }
                None => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_TO_LOWER (14)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_TO_LOWER => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match jit_val_to_string(val, arena) {
                Some(s) => {
                    let ptr = arena.alloc(Object::Str(s.to_lowercase()));
                    ctx.push(JitValue::from_ref(ptr));
                }
                None => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_TRIM (15)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_TRIM => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match jit_val_to_string(val, arena) {
                Some(s) => {
                    let ptr = arena.alloc(Object::Str(s.trim().to_string()));
                    ctx.push(JitValue::from_ref(ptr));
                }
                None => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_SPLIT (16)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_SPLIT => {
            let delim = ctx.pop().unwrap_or(JitValue::null());
            let target = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match (
                jit_val_to_string(delim, arena),
                jit_val_to_string(target, arena),
            ) {
                (Some(d), Some(s)) => {
                    let parts: Vec<RuntimeValue> = s
                        .split(&d)
                        .map(|p| arena.alloc(Object::Str(p.to_string())))
                        .map(RuntimeValue::Ref)
                        .collect();
                    let arr = arena.alloc(Object::Array(parts));
                    ctx.push(JitValue::from_ref(arr));
                }
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_REPLACE (17)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_REPLACE => {
            let new_val = ctx.pop().unwrap_or(JitValue::null());
            let old_val = ctx.pop().unwrap_or(JitValue::null());
            let target = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match (
                jit_val_to_string(new_val, arena),
                jit_val_to_string(old_val, arena),
                jit_val_to_string(target, arena),
            ) {
                (Some(n), Some(o), Some(s)) => {
                    let replaced = s.replace(&o, &n);
                    let ptr = arena.alloc(Object::Str(replaced));
                    ctx.push(JitValue::from_ref(ptr));
                }
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_JOIN (18)
        // ════════════════════════════════════════════════════════════════════
        OP_STR_JOIN => {
            let delim = ctx.pop().unwrap_or(JitValue::null());
            let arr_val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match (jit_val_to_string(delim, arena), arr_val.to_ref()) {
                (Some(d), Some(arr_ref)) => match arena.get(arr_ref) {
                    Some(Object::Array(arr)) => {
                        let mut strings = Vec::new();
                        for val in arr {
                            if let RuntimeValue::Ref(sp) = val {
                                if let Some(Object::Str(s)) = arena.get(*sp) {
                                    strings.push(s.clone());
                                } else {
                                    ctx.push(JitValue::null());
                                    return;
                                }
                            } else {
                                ctx.push(JitValue::null());
                                return;
                            }
                        }
                        let joined = strings.join(&d);
                        let res = arena.alloc(Object::Str(joined));
                        ctx.push(JitValue::from_ref(res));
                    }
                    _ => ctx.push(JitValue::null()),
                },
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_CAST (19)
        // ════════════════════════════════════════════════════════════════════
        OP_CAST => {
            let type_idx = arg as usize;
            let val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let type_name = strings
                .and_then(|ss| ss.get(type_idx))
                .map(|s| s.as_str())
                .unwrap_or("unknown");
            let result = match type_name {
                "int" => {
                    if let Some(v) = val.to_int() {
                        JitValue::int(v)
                    } else if let Some(v) = val.to_float() {
                        JitValue::int(v as i64)
                    } else if let Some(b) = val.to_bool() {
                        JitValue::int(if b { 1 } else { 0 })
                    } else if let Some(ref_idx) = val.to_ref() {
                        if let Some(Object::Str(s)) = arena.get(ref_idx) {
                            JitValue::int(s.parse::<i64>().unwrap_or(0))
                        } else {
                            JitValue::null()
                        }
                    } else {
                        JitValue::null()
                    }
                }
                "float" => {
                    if let Some(v) = val.to_float() {
                        JitValue::float(v)
                    } else if let Some(v) = val.to_int() {
                        JitValue::float(v as f64)
                    } else if let Some(b) = val.to_bool() {
                        JitValue::float(if b { 1.0 } else { 0.0 })
                    } else if let Some(ref_idx) = val.to_ref() {
                        if let Some(Object::Str(s)) = arena.get(ref_idx) {
                            JitValue::float(s.parse::<f64>().unwrap_or(0.0))
                        } else {
                            JitValue::null()
                        }
                    } else {
                        JitValue::null()
                    }
                }
                "string" => {
                    let s = if let Some(v) = val.to_int() {
                        v.to_string()
                    } else if let Some(v) = val.to_float() {
                        v.to_string()
                    } else if let Some(b) = val.to_bool() {
                        b.to_string()
                    } else if val.is_null() {
                        "null".to_string()
                    } else if let Some(ref_idx) = val.to_ref() {
                        if let Some(Object::Str(s)) = arena.get(ref_idx) {
                            s.clone()
                        } else {
                            ctx.push(JitValue::null());
                            return;
                        }
                    } else {
                        ctx.push(JitValue::null());
                        return;
                    };
                    let ptr = arena.alloc(Object::Str(s));
                    JitValue::from_ref(ptr)
                }
                "bool" => JitValue::bool(!val.is_null() && val.0 != TAG_FALSE),
                _ => JitValue::null(),
            };
            ctx.push(result);
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_NEW_TUPLE / LIST / VECTOR / SET (20-23)
        // ════════════════════════════════════════════════════════════════════
        OP_NEW_TUPLE => {
            if let Some(arena) = arena_mut(ctx.arena) {
                ctx.push(JitValue::from_ref(arena.alloc(Object::Tuple(Vec::new()))));
            } else {
                ctx.push(JitValue::null());
            }
        }
        OP_NEW_LIST => {
            if let Some(arena) = arena_mut(ctx.arena) {
                ctx.push(JitValue::from_ref(
                    arena.alloc(Object::List(std::collections::LinkedList::new())),
                ));
            } else {
                ctx.push(JitValue::null());
            }
        }
        OP_NEW_VECTOR => {
            if let Some(arena) = arena_mut(ctx.arena) {
                ctx.push(JitValue::from_ref(arena.alloc(Object::Vector(Vec::new()))));
            } else {
                ctx.push(JitValue::null());
            }
        }
        OP_NEW_SET => {
            if let Some(arena) = arena_mut(ctx.arena) {
                ctx.push(JitValue::from_ref(arena.alloc(Object::Set(Vec::new()))));
            } else {
                ctx.push(JitValue::null());
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_MAKE_RANGE (24)
        // ════════════════════════════════════════════════════════════════════
        OP_MAKE_RANGE => {
            let end = ctx.pop().unwrap_or(JitValue::null());
            let start = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match (start.to_int(), end.to_int()) {
                (Some(s), Some(e)) => {
                    let range: Vec<RuntimeValue> = (s..e).map(RuntimeValue::Int).collect();
                    let ptr = arena.alloc(Object::Array(range));
                    ctx.push(JitValue::from_ref(ptr));
                }
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_CAP_CALL (25)
        // ════════════════════════════════════════════════════════════════════
        OP_CAP_CALL => {
            let cap_idx = arg as usize;
            // argc was pushed onto the JIT stack by the compiler before calling
            let argc_val = ctx.pop().unwrap_or(JitValue::null());
            let argc = argc_val.to_int().unwrap_or(0) as usize;

            // Pop args from stack (top = last pushed = last arg, reverse them)
            let mut args_rtv = Vec::with_capacity(argc);
            for _ in 0..argc {
                if let Some(v) = ctx.pop() {
                    args_rtv.push(jit_to_rtv(v));
                }
            }
            args_rtv.reverse();

            // Fail closed, like FastVM's `InvalidCapability`: a missing
            // capability table, arena or index stops the run with an error
            // instead of pushing null and carrying on. `CapCall` is lowered
            // through `emit_helper_call_checked`, so the error halts here.
            let invalid = |ctx: &mut JitContext| {
                set_error_message(format!("Invalid capability index: {cap_idx}"));
                ctx.error = ERR_COSM;
                ctx.push(JitValue::null());
            };

            // Get arena
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    set_error_message("capability call without a JIT arena".to_string());
                    ctx.error = ERR_COSM;
                    ctx.push(JitValue::null());
                    return;
                }
            };

            // Look up capability from context
            if ctx.capabilities.is_null() {
                invalid(ctx);
                return;
            }
            let caps: &Vec<std::sync::Arc<dyn crush_vm::fastvm::Capability>> = unsafe {
                &*(ctx.capabilities as *const Vec<std::sync::Arc<dyn crush_vm::fastvm::Capability>>)
            };

            if let Some(cap) = caps.get(cap_idx) {
                // Get hal (may be null — use a no-op hal)
                let hal: std::sync::Arc<dyn crush_vm::fastvm::Hal> = if ctx.hal.is_null() {
                    std::sync::Arc::new(DummyHal)
                } else {
                    unsafe {
                        (&*(ctx.hal as *const std::sync::Arc<dyn crush_vm::fastvm::Hal>)).clone()
                    }
                };

                match cap.call(arena, args_rtv, hal) {
                    Ok(result) => {
                        ctx.push(rtv_to_jit(&result));
                    }
                    Err(_) => {
                        // ExoLight Tier 1 capability bridge: propagate errors
                        // to ctx.error so the engine can surface them.
                        // Also push null so the JIT stack stays balanced.
                        ctx.error = 4; // CAP_ERROR
                        ctx.push(JitValue::null());
                    }
                }
            } else {
                invalid(ctx);
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_TUPLE_PUSH (26)
        // ════════════════════════════════════════════════════════════════════
        OP_TUPLE_PUSH => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let container = ctx.pop().unwrap_or(JitValue::null());
            if let Some(ref_idx) = container.to_ref()
                && let Some(arena) = arena_mut(ctx.arena)
                && let Ok(Object::Tuple(arr)) = arena.get_mut(ref_idx)
            {
                arr.push(jit_to_rtv(val));
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_LIST_PUSH (27)
        // ════════════════════════════════════════════════════════════════════
        OP_LIST_PUSH => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let container = ctx.pop().unwrap_or(JitValue::null());
            if let Some(ref_idx) = container.to_ref()
                && let Some(arena) = arena_mut(ctx.arena)
                && let Ok(Object::List(arr)) = arena.get_mut(ref_idx)
            {
                arr.push_back(jit_to_rtv(val));
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_VECTOR_PUSH (28)
        // ════════════════════════════════════════════════════════════════════
        OP_VECTOR_PUSH => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let container = ctx.pop().unwrap_or(JitValue::null());
            if let Some(ref_idx) = container.to_ref()
                && let Some(arena) = arena_mut(ctx.arena)
                && let Ok(Object::Vector(arr)) = arena.get_mut(ref_idx)
            {
                arr.push(jit_to_rtv(val));
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_SET_PUSH (29)
        // ════════════════════════════════════════════════════════════════════
        OP_SET_PUSH => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            let container = ctx.pop().unwrap_or(JitValue::null());
            if let Some(ref_idx) = container.to_ref()
                && let Some(arena) = arena_mut(ctx.arena)
                && let Ok(Object::Set(arr)) = arena.get_mut(ref_idx)
            {
                arr.push(jit_to_rtv(val));
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_GET_FIELD (30): pop target, get field by name from strings[arg]
        // ════════════════════════════════════════════════════════════════════
        OP_GET_FIELD => {
            let field_name_idx = arg as usize;
            let target = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_ref(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            match target.to_ref() {
                Some(ref_idx) => match arena.get(ref_idx) {
                    Some(Object::Object { fields, .. }) => {
                        let name = strings
                            .and_then(|ss| ss.get(field_name_idx))
                            .cloned()
                            .unwrap_or_default();
                        let val = fields
                            .get(&name)
                            .map(rtv_to_jit)
                            .unwrap_or(JitValue::null());
                        ctx.push(val);
                    }
                    _ => ctx.push(JitValue::null()),
                },
                None => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_SET_FIELD (31): pop val, pop target, set field by name from strings[arg]
        // ════════════════════════════════════════════════════════════════════
        OP_SET_FIELD => {
            let field_name_idx = arg as usize;
            let val = ctx.pop().unwrap_or(JitValue::null());
            let target = ctx.pop().unwrap_or(JitValue::null());
            if let Some(ref_idx) = target.to_ref()
                && let Some(arena) = arena_mut(ctx.arena)
                && let Ok(Object::Object {
                    fields, class_name, ..
                }) = arena.get_mut(ref_idx)
            {
                let name = strings
                    .and_then(|ss| ss.get(field_name_idx))
                    .cloned()
                    .unwrap_or_default();
                // COSM K1.4: an instance of a sealed Kind takes only
                // its declared fields, as on the VMs.
                if let Err(msg) = crush_vm::fastvm::check_sealed_write(class_name, &name) {
                    set_error_message(msg);
                    ctx.error = ERR_COSM;
                    ctx.push(target);
                    return;
                }
                fields.insert(name, jit_to_rtv(val));
            }
            // CVM1's contract: push the map back (CRUSH-145).
            ctx.push(target);
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_NEW_OBJ (32): create empty Object
        // ════════════════════════════════════════════════════════════════════
        OP_NEW_OBJ => {
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let ptr = arena.alloc(Object::Object {
                lang: "crush".to_string(),
                class_name: "Object".to_string(),
                fields: std::collections::HashMap::new(),
            });
            ctx.push(JitValue::from_ref(ptr));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_NEW_STRUCT (33): create Object with class_name from strings[arg]
        // ════════════════════════════════════════════════════════════════════
        OP_NEW_STRUCT => {
            let name_idx = arg as usize;
            let arena = match arena_mut(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let class_name = strings
                .and_then(|ss| ss.get(name_idx))
                .cloned()
                .unwrap_or_else(|| "Object".to_string());
            let ptr = arena.alloc(Object::Object {
                lang: "crush".to_string(),
                class_name,
                fields: std::collections::HashMap::new(),
            });
            ctx.push(JitValue::from_ref(ptr));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_STR_SIM (34): pop two strings, calculate similarity, push float
        // ════════════════════════════════════════════════════════════════════
        OP_STR_SIM => {
            let s2_val = ctx.pop().unwrap_or(JitValue::null());
            let s1_val = ctx.pop().unwrap_or(JitValue::null());
            let arena = match arena_ref(ctx.arena) {
                Some(a) => a,
                None => {
                    ctx.push(JitValue::null());
                    return;
                }
            };
            let s1 = jit_val_to_string(s1_val, arena);
            let s2 = jit_val_to_string(s2_val, arena);
            match (s1, s2) {
                (Some(ref a), Some(ref b)) => {
                    let sim = calculate_similarity(a, b);
                    ctx.push(JitValue::float(sim));
                }
                _ => ctx.push(JitValue::null()),
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_ENTER_TRY (35): push (handler_pc, call_stack_top) onto handler stack
        // ════════════════════════════════════════════════════════════════════
        OP_ENTER_TRY => {
            let handler_pc = arg;
            if ctx.handler_stack_top < 16 {
                ctx.handler_stack[ctx.handler_stack_top] = JitHandlerFrame {
                    handler_pc,
                    call_stack_top: ctx.call_stack_top as i64,
                };
                ctx.handler_stack_top += 1;
            }
            // If handler stack is full, silently ignore (matching FastVM's no-op on overflow)
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_EXIT_TRY (36): pop from handler stack
        // ════════════════════════════════════════════════════════════════════
        OP_EXIT_TRY => {
            if ctx.throw_consumed_handler != 0 {
                // CRUSH-17 #6: OP_THROW already consumed this handler.
                // Skip the decrement — the handler stack is already correct.
                ctx.throw_consumed_handler = 0;
            } else if ctx.handler_stack_top > 0 {
                ctx.handler_stack_top -= 1;
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_THROW (37): find handler, unwind call stack, store error + handler_pc
        // ════════════════════════════════════════════════════════════════════
        OP_THROW => {
            // An error already raised in this run (e.g. a value push dropped
            // with ERR_STACK) must not be turned into a catchable throw.
            if ctx.error != 0 {
                return;
            }
            let err_val = ctx.pop().unwrap_or(JitValue::null());

            // Walk handler stack top-to-bottom to find the nearest handler
            let mut found = false;
            let mut handler_pc: i64 = 0;

            // Walk backwards through handler stack
            let mut i = ctx.handler_stack_top;
            while i > 0 {
                i -= 1;
                let frame = ctx.handler_stack[i];

                // Check if this handler is in a currently-active call frame
                // (handler's call_stack_top <= current call_stack_top)
                if (frame.call_stack_top as usize) <= ctx.call_stack_top {
                    found = true;
                    handler_pc = frame.handler_pc;

                    // Unwind call stack to handler's level
                    ctx.call_stack_top = frame.call_stack_top as usize;

                    // Pop this handler and all above it (handlers from deeper
                    // call frames being unwound). The handler at index i is consumed
                    // here; the handler block's ExitTry will be skipped via the
                    // throw_consumed_handler flag (CRUSH-17 #6).
                    ctx.handler_stack_top = i;
                    ctx.throw_consumed_handler = 1;
                    break;
                }
            }

            if found {
                // Push error value back onto the JIT stack for the handler
                ctx.push(err_val);
                // Store handler PC and set error flag to 2 (HANDLER_FOUND).
                // CONTRACT: handler_pc is an instruction index (set by
                // OP_ENTER_TRY from the CASM EnterTry's instr.arg). The CLIF
                // emit_handler_dispatch compares against the same unit.
                // debug_assert: PC must be non-negative (i64 → usize safe).
                debug_assert!(
                    handler_pc >= 0,
                    "handler_pc must be non-negative (instruction index)"
                );
                ctx.handler_pc = handler_pc as usize;
                ctx.error = 2;
            } else {
                // No handler found — set error flag to 3 (UNCAUGHT)
                ctx.error = 3;
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_ADD_STR (38): full add_rtv semantics — string concat, overflow-
        // checked int add, float add with int→float promotion. Pops two values
        // from the shadow stack, pushes the result.
        // ════════════════════════════════════════════════════════════════════
        OP_ADD_STR => {
            let b_val = ctx.pop().unwrap_or(JitValue::null());
            let a_val = ctx.pop().unwrap_or(JitValue::null());

            let a_is_str = a_val.to_ref().is_some_and(|idx| {
                arena_ref(ctx.arena).is_some_and(|a| matches!(a.get(idx), Some(Object::Str(_))))
            });
            let b_is_str = b_val.to_ref().is_some_and(|idx| {
                arena_ref(ctx.arena).is_some_and(|a| matches!(a.get(idx), Some(Object::Str(_))))
            });

            let joined = match (a_val.to_ref(), b_val.to_ref()) {
                (Some(ia), Some(ib)) => {
                    arena_ref(ctx.arena).and_then(|ar| match (ar.get(ia), ar.get(ib)) {
                        (Some(Object::Array(x)), Some(Object::Array(y))) => {
                            Some(x.iter().chain(y.iter()).cloned().collect::<Vec<_>>())
                        }
                        _ => None,
                    })
                }
                _ => None,
            };

            if let Some(items) = joined {
                // Array concatenation: a new array, neither operand changes
                // (#75, CRUSH-135).
                match arena_mut(ctx.arena) {
                    Some(arena) => {
                        let ptr = arena.alloc(Object::Array(items));
                        ctx.push(JitValue::from_ref(ptr));
                    }
                    None => ctx.push(JitValue::null()),
                }
            } else if a_is_str || b_is_str {
                // String concatenation: get text for each operand.
                let arena = match arena_mut(ctx.arena) {
                    Some(a) => a,
                    None => {
                        ctx.push(JitValue::null());
                        return;
                    }
                };
                let text_a =
                    jit_val_to_string(a_val, arena).unwrap_or_else(|| jit_value_to_text(a_val));
                let text_b =
                    jit_val_to_string(b_val, arena).unwrap_or_else(|| jit_value_to_text(b_val));
                let result = format!("{}{}", text_a, text_b);
                let ptr = arena.alloc(Object::Str(result));
                ctx.push(JitValue::from_ref(ptr));
            } else if let (Some(ai), Some(bi)) = (a_val.to_int(), b_val.to_int()) {
                // Both ints: checked add with overflow detection.
                match ai.checked_add(bi).and_then(JitValue::try_int) {
                    Some(sum) => ctx.push(sum),
                    None => {
                        ctx.error = 1;
                        ctx.push(JitValue::null());
                    }
                }
            } else if !(a_val.to_float().is_some() || a_val.to_int().is_some())
                || !(b_val.to_float().is_some() || b_val.to_int().is_some())
            {
                // Non-numeric operand (array + int, null + 1, ...): a type
                // error, as on FastVM — it used to read as 0.0.
                ctx.error = 1;
                ctx.push(JitValue::null());
            } else {
                // Float or mixed: promote both to f64.
                let af = a_val
                    .to_float()
                    .or_else(|| a_val.to_int().map(|i| i as f64))
                    .unwrap_or(0.0);
                let bf = b_val
                    .to_float()
                    .or_else(|| b_val.to_int().map(|i| i as f64))
                    .unwrap_or(0.0);
                ctx.push(JitValue::float(af + bf));
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_CMP_ORDERED (39): ordered comparison (<, <=, >, >=) with type
        // checking. Pops two values, compares using the comparator encoded
        // in `arg` (0=LT, 1=LE, 2=GT, 3=GE). Rejects non-numeric types
        // with error flag 1, matching FastVM's TypeMismatch behaviour.
        // ════════════════════════════════════════════════════════════════════
        OP_TRUTHY => {
            // Same rule as every backend: null/false/0/0.0, "" and empty
            // collections are falsy. Refs need the arena to tell.
            let v = ctx.pop().unwrap_or(JitValue::null());
            let truthy = match v.to_ref() {
                Some(idx) => match arena_ref(ctx.arena).and_then(|a| a.get(idx)) {
                    Some(Object::Str(s)) => !s.is_empty(),
                    Some(
                        Object::Array(v) | Object::Tuple(v) | Object::Vector(v) | Object::Set(v),
                    ) => !v.is_empty(),
                    Some(Object::List(l)) => !l.is_empty(),
                    Some(Object::Map(m)) => !m.is_empty(),
                    _ => true,
                },
                None => v.is_truthy(),
            };
            ctx.push(JitValue::bool(truthy));
        }

        OP_CMP_ORDERED => {
            let b_val = ctx.pop().unwrap_or(JitValue::null());
            let a_val = ctx.pop().unwrap_or(JitValue::null());

            // Both ints: int comparison.
            if let (Some(ai), Some(bi)) = (a_val.to_int(), b_val.to_int()) {
                let result = match arg {
                    0 => ai < bi,  // LT
                    1 => ai <= bi, // LE
                    2 => ai > bi,  // GT
                    _ => ai >= bi, // GE
                };
                ctx.push(JitValue::bool(result));
                return;
            }

            // Int against float: exact, the int is never rounded (NaN is
            // unordered, so all four are false).
            let mixed = match (a_val.to_int(), b_val.to_int()) {
                (Some(x), None) => b_val
                    .to_float()
                    .map(|y| crush_vm::value::int_cmp_float(x, y)),
                (None, Some(y)) => a_val
                    .to_float()
                    .map(|x| crush_vm::value::int_cmp_float(y, x).map(std::cmp::Ordering::reverse)),
                _ => None,
            };

            if let Some(ordering) = mixed {
                let result = ordering.is_some_and(|o| match arg {
                    0 => o.is_lt(),
                    1 => o.is_le(),
                    2 => o.is_gt(),
                    _ => o.is_ge(),
                });
                ctx.push(JitValue::bool(result));
            } else if let (Some(af), Some(bf)) = (a_val.to_float(), b_val.to_float()) {
                let result = match arg {
                    0 => af < bf,
                    1 => af <= bf,
                    2 => af > bf,
                    _ => af >= bf,
                };
                ctx.push(JitValue::bool(result));
            } else if let Some((sa, sb)) = arena_ref(ctx.arena).and_then(|arena| {
                Some((
                    jit_val_to_string(a_val, arena)?,
                    jit_val_to_string(b_val, arena)?,
                ))
            }) {
                // Two strings: lexicographic by code point, like every other
                // backend (CRUSH-136).
                let ord = sa.cmp(&sb);
                let result = match arg {
                    0 => ord.is_lt(),
                    1 => ord.is_le(),
                    2 => ord.is_gt(),
                    _ => ord.is_ge(),
                };
                ctx.push(JitValue::bool(result));
            } else {
                // Otherwise a type error (matching FastVM's TypeMismatch).
                ctx.error = 1;
                ctx.push(JitValue::null());
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_CMP_EQUAL (43): structural `==` / `!=` (arg 0 = `==`, 1 = `!=`).
        // Delegates to the canonical equality shared with FastVM
        // (`crush_vm::value::runtime_value_eq`), so strings, arrays and maps
        // compare by value rather than by arena identity, and `!=` is the
        // exact negation of `==` for every kind (CRUSH-215).
        // ════════════════════════════════════════════════════════════════════
        OP_CMP_EQUAL => {
            let b_val = ctx.pop().unwrap_or(JitValue::null());
            let a_val = ctx.pop().unwrap_or(JitValue::null());
            let eq = match arena_ref(ctx.arena) {
                Some(arena) => {
                    let a = jit_to_rtv(a_val);
                    let b = jit_to_rtv(b_val);
                    crush_vm::value::runtime_value_eq(&a, &b, arena)
                }
                // No arena (should not happen during a run): compare the
                // immediate kinds only; refs fall back to identity.
                None => jit_immediate_eq(a_val, b_val),
            };
            ctx.push(JitValue::bool(if arg == 0 { eq } else { !eq }));
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_MAP_KEYS (41): map -> sorted key array, others pass through
        // ════════════════════════════════════════════════════════════════════
        OP_MAP_KEYS => {
            let val = ctx.pop().unwrap_or(JitValue::null());
            if let Some(ref_idx) = val.to_ref() {
                let is_map = matches!(
                    arena_ref(ctx.arena).and_then(|a| a.get(ref_idx)),
                    Some(Object::Map(_))
                );
                if is_map {
                    if let Some(arena) = arena_mut(ctx.arena) {
                        if let Some(Object::Map(map)) = arena.get(ref_idx) {
                            let mut keys: Vec<String> = map.keys().cloned().collect();
                            keys.sort();
                            let mut key_vals = Vec::with_capacity(keys.len());
                            for k in keys {
                                // Allocate string in arena
                                let s_ptr = arena.alloc(Object::Str(k));
                                key_vals.push(jit_to_rtv(JitValue::from_ref(s_ptr)));
                            }
                            let arr_ptr = arena.alloc(Object::Array(key_vals));
                            ctx.push(JitValue::from_ref(arr_ptr));
                        } else {
                            ctx.push(val);
                        }
                    } else {
                        ctx.push(val);
                    }
                } else {
                    ctx.push(val);
                }
            } else {
                ctx.push(val);
            }
        }

        // ════════════════════════════════════════════════════════════════════
        // OP_UNINIT_LOAD (42): a checked load read an unassigned slot
        // ════════════════════════════════════════════════════════════════════
        OP_UNINIT_LOAD => {
            set_error_message(format!("load from uninitialised slot {arg}"));
            ctx.error = ERR_UNINIT;
        }

        // ════════════════════════════════════════════════════════════════════
        // Unknown opcode
        // ════════════════════════════════════════════════════════════════════
        _ => {
            ctx.push(JitValue::null());
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// JitHandlerFrame
// ═══════════════════════════════════════════════════════════════════════════════

/// A single entry on the JIT exception handler stack.
///
/// Pushed by `EnterTry` and popped by `ExitTry`. When `Throw` executes, it
/// walks this stack to find the nearest enclosing handler, unwinds the
/// call stack to that frame's level, and resumes at `handler_pc`.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct JitHandlerFrame {
    /// PC of the handler to jump to when an exception is thrown.
    pub handler_pc: i64,
    /// Snapshot of `call_stack_top` at the time of `EnterTry` — Throw
    /// will unwind the call stack to this level.
    pub call_stack_top: i64,
}

// ═══════════════════════════════════════════════════════════════════════════════
// JitCallFrame
// ═══════════════════════════════════════════════════════════════════════════════

/// A single frame on the JIT call stack.
///
/// Stores the return block index (used by `brif` dispatch cascade to
/// jump back to the caller's continuation after a function returns).
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct JitCallFrame {
    /// Index into the return-target table for the caller's continuation.
    pub return_block: i64,
    /// Reserved for future use (locals save, etc.).
    _reserved: i64,
}

// ═══════════════════════════════════════════════════════════════════════════════
// JitContext
// ═══════════════════════════════════════════════════════════════════════════════

/// ABI-stable context for JIT-compiled functions.
///
/// DO NOT reorder fields without updating [`crate::compiler`]'s offset constants.
#[repr(C)]
pub struct JitContext {
    /// Value stack (inline array for fast JIT access).
    pub stack: [JitValue; JIT_STACK_SIZE],
    /// Current stack pointer (next free slot index).
    pub stack_top: usize,
    /// Local variables.
    pub locals: [JitValue; JIT_MAX_LOCALS],
    /// Number of active locals.
    pub n_locals: usize,
    /// Result value (set on Halt).
    pub result: JitValue,
    /// Budget remaining.
    pub budget: u64,
    /// Error flag (non-zero = error).
    pub error: i32,
    /// CRUSH-17 #6: set to true by OP_THROW when it consumes a handler.
    /// OP_EXIT_TRY checks this flag and skips the decrement if set,
    /// preventing double-consumption of the handler stack.
    pub throw_consumed_handler: u32,
    /// Heap arena (opaque pointer to `crush_vm::memory::Arena`).
    pub arena: *mut c_void,
    /// Capability table (opaque pointer).
    pub capabilities: *mut c_void,
    /// Host HAL (opaque pointer).
    pub hal: *mut c_void,
    /// Call stack for tracking return addresses.
    pub call_stack: [JitCallFrame; JIT_MAX_CALL_DEPTH],
    /// Current call stack pointer.
    pub call_stack_top: usize,
    /// Runtime helper function pointer (called by JIT-compiled code via call_indirect).
    pub helper_fn: *mut c_void,
    /// Non-null pointer to the program's `Vec<String>` symbol table (raw, used by helpers).
    pub strings_ptr: *const c_void,
    /// Resolved handler PC for Throw block dispatch (set by OP_THROW helper).
    ///
    /// CONTRACT (CRUSH-17 #3): The unit is an **instruction index** into the
    /// `LoweredProgram.instructions` array — the same unit used by `EnterTry`'s
    /// `instr.arg` and by `compiler.rs`'s `handler_entries` map. The CLIF
    /// `emit_handler_dispatch` brif cascade compares this value against
    /// `iconst(b, *pc as i64)` where `pc` is the EnterTry `instr.arg`.
    /// Changing the unit on either side (e.g. to a byte offset) without updating
    /// the other will silently make ALL throw dispatches uncatchable.
    pub handler_pc: usize,
    /// Exception handler stack pointer.
    pub handler_stack_top: usize,
    /// Exception handler stack (max 16 nested try blocks).
    pub handler_stack: [JitHandlerFrame; 16],
    /// Saved PC for resume after a host-request yield (CallHost, ExecLang, Spawn, etc.).
    /// Zero means "initial entry" (no resume). Non-zero means "resume at this block offset".
    pub saved_pc: usize,
    /// Which HostRequest variant was issued (0 = none, 1 = CallHost, 2 = ExecLang, 3 = Spawn, …).
    pub host_request_tag: u32,
    /// Padding for 8-byte alignment.
    _pad3: u32,
}

// ── Ensure layout is as expected ────────────────────────────────────────────

const _: () = {
    assert!(core::mem::size_of::<JitContext>() >= 10104);
    assert!(core::mem::size_of::<JitContext>() <= 10128);
    assert!(core::mem::align_of::<JitContext>() == 8);
    assert!(core::mem::offset_of!(JitContext, stack) == 0);
    assert!(core::mem::offset_of!(JitContext, stack_top) == 8192);
    assert!(core::mem::offset_of!(JitContext, locals) == 8200);
    assert!(core::mem::offset_of!(JitContext, result) == 8720);
    assert!(core::mem::offset_of!(JitContext, budget) == 8728);
    assert!(core::mem::offset_of!(JitContext, error) == 8736);
    assert!(core::mem::offset_of!(JitContext, call_stack) == 8768);
    assert!(core::mem::offset_of!(JitContext, call_stack_top) == 9792);
    assert!(core::mem::offset_of!(JitContext, helper_fn) == 9800);
    assert!(core::mem::offset_of!(JitContext, strings_ptr) == 9808);
    assert!(core::mem::offset_of!(JitContext, handler_pc) == 9816);
    assert!(core::mem::offset_of!(JitContext, handler_stack_top) == 9824);
    assert!(core::mem::offset_of!(JitContext, handler_stack) == 9832);
    assert!(core::mem::offset_of!(JitContext, saved_pc) == 10088);
    assert!(core::mem::offset_of!(JitContext, host_request_tag) == 10096);
};

impl JitContext {
    /// Create a new context with all fields zeroed/null.
    pub fn new() -> Self {
        Self {
            stack: [JitValue(TAG_NULL); JIT_STACK_SIZE],
            stack_top: 0,
            locals: [JitValue(TAG_NULL); JIT_MAX_LOCALS],
            n_locals: 0,
            result: JitValue(TAG_NULL),
            budget: 1_000_000,
            error: 0,
            throw_consumed_handler: 0,
            arena: std::ptr::null_mut(),
            capabilities: std::ptr::null_mut(),
            hal: std::ptr::null_mut(),
            call_stack: [JitCallFrame {
                return_block: 0,
                _reserved: 0,
            }; JIT_MAX_CALL_DEPTH],
            call_stack_top: 0,
            helper_fn: jit_helper_noop as *mut c_void,
            strings_ptr: std::ptr::null(),
            handler_pc: 0,
            handler_stack_top: 0,
            handler_stack: [JitHandlerFrame {
                handler_pc: 0,
                call_stack_top: 0,
            }; 16],
            saved_pc: 0,
            host_request_tag: 0,
            _pad3: 0,
        }
    }

    /// Push a value onto the shadow stack.
    #[inline]
    ///
    /// When the stack is full the value is dropped and `error` is set to
    /// `ERR_STACK`, which stops the run; nothing outside `stack` is written.
    pub fn push(&mut self, val: JitValue) {
        match self.stack.get_mut(self.stack_top) {
            Some(slot) => {
                *slot = val;
                self.stack_top += 1;
            }
            None => {
                if self.error == 0 {
                    self.error = ERR_STACK;
                }
            }
        }
    }

    /// Pop a value from the shadow stack.
    #[inline]
    pub fn pop(&mut self) -> Option<JitValue> {
        let i = self.stack_top.checked_sub(1)?;
        let v = *self.stack.get(i)?;
        self.stack_top = i;
        Some(v)
    }

    /// Peek at the top of the stack.
    #[inline]
    pub fn top(&self) -> Option<JitValue> {
        self.stack.get(self.stack_top.checked_sub(1)?).copied()
    }

    /// Read the result value.
    #[inline]
    pub fn result(&self) -> JitValue {
        self.result
    }

    /// Store the result value.
    #[inline]
    pub fn set_result(&mut self, val: JitValue) {
        self.result = val;
    }
}

impl Default for JitContext {
    fn default() -> Self {
        Self::new()
    }
}

/// A Python-style index into a sequence of `len` items: a negative index
/// counts from the end. `None` when it is out of range (#442).
fn wrap_index(idx: i64, len: usize) -> Option<usize> {
    let ilen = i64::try_from(len).ok()?;
    let i = if idx < 0 { idx.checked_add(ilen)? } else { idx };
    (0..ilen).contains(&i).then_some(i as usize)
}

#[cfg(test)]
mod immediate_eq_tests {
    use super::{JitValue, jit_immediate_eq};

    /// The arena-less fallback follows the VM's exact `int == float`.
    #[test]
    fn int_float_both_orders() {
        for (i, f, want) in [(2, 2.0, true), (2, 2.5, false), (0, -0.0, true)] {
            let (a, b) = (JitValue::int(i), JitValue::float(f));
            assert_eq!(jit_immediate_eq(a, b), want, "{i} == {f}");
            assert_eq!(jit_immediate_eq(b, a), want, "{f} == {i}");
        }
    }
}
