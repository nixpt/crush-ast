//! Instruction execution logic for FastVM.

use super::Capability;
use super::arithmetic::{
    add_rtv, compare_ordered, concat_arrays, div_rtv, mod_rtv, mul_rtv, neg_rtv, sub_rtv,
};
use super::instructions::SymbolTables;
use super::instructions::{FastInstr, FastOp};
use super::operations::{current_locals_base, is_truthy};
use super::similarity::calculate_similarity;
use super::types::{FastError, FastFrame, FastYield, HostRequest, ROOT_FRAME_PC, UNASSIGNED_LOCAL};
use crate::memory::{Arena, Object};
use crate::value::RuntimeValue;
use std::sync::Arc;

/// The innermost call frame with an active try handler, and that handler's
/// PC and saved stack height. Shared by `FastOp::Throw` and the run loop's fault recovery
/// (CRUSH-369) so a thrown value and a catchable fault unwind the same way —
/// cross-function walks included.
pub(crate) fn handler_frame(call_stack: &[FastFrame]) -> Option<(usize, (usize, usize))> {
    let index = call_stack
        .iter()
        .rposition(|frame| !frame.handlers.is_empty())?;
    Some((index, *call_stack[index].handlers.last()?))
}

/// Pop every frame above the handler's frame `frame_index`, dropping the
/// popped frames' locals with them — CVM1 frames own their locals, so a
/// caught throw or fault must not leave the callee's slots visible to the
/// handler (nor grow `locals` on every iteration of a `try { f() }` loop).
pub(crate) fn unwind_to_frame(
    frame_index: usize,
    call_stack: &mut Vec<FastFrame>,
    locals: &mut Vec<RuntimeValue>,
) {
    if let Some(popped) = call_stack.get(frame_index + 1) {
        locals.truncate(popped.locals_base);
    }
    call_stack.truncate(frame_index + 1);
}

/// Whether a `try` handler may catch this FastVM fault (CRUSH-369).
///
/// Catchable — the program-level faults FastVM actually raises with real
/// detail: `DivisionByZero`, `ArithmeticOverflow`, `TypeMismatch`/`TypeError`,
/// `ArrayBounds`, `BadIndex` (the counterparts of the CVM1 engines' catchable
/// `DivByZero` / `ArithmeticOverflow` / `TypeError` / `ArrayBounds` /
/// `BadIndex`; the last two since #445), and `CapTimedOut`, a granted
/// capability's own `timeout_ms` firing (#464). Everything else stays fatal:
/// `ResourceLimitExceeded` is the quota (never catchable, as on the CVM1
/// engines), `InvalidCapability` is a security decision, `CapFailed` is a
/// granted capability that failed (fatal by ruling 5, #464, as on the CVM1
/// engines), and
/// `StackUnderflow`/`InvalidLocal`/`InvalidFunction`/`InternalError` are
/// broken VM state; `Unimplemented`/`ExecutionError` are backend gaps, not
/// program faults.
pub(crate) fn is_catchable_fault(err: &FastError) -> bool {
    matches!(
        err,
        FastError::DivisionByZero
            | FastError::ArithmeticOverflow
            | FastError::TypeMismatch
            | FastError::TypeError { .. }
            | FastError::ArrayBounds { .. }
            | FastError::BadIndex(_)
            | FastError::CapTimedOut { .. }
    )
}

/// A caught fault's message — the text the handler's error variable binds
/// (CRUSH-369). Matches the CVM1 engines' wording where the fault has a
/// counterpart there (`DivisionByZero`/`ArithmeticOverflow`; `TypeError`,
/// `ArrayBounds` and `BadIndex` already display with that wording);
/// `TypeMismatch` carries no expected/got detail on FastVM, so it can only
/// bind the generic text (noted on the ticket).
pub(crate) fn fault_message(err: &FastError) -> String {
    match err {
        FastError::DivisionByZero => "division by zero".to_string(),
        FastError::ArithmeticOverflow => "arithmetic overflow".to_string(),
        FastError::TypeMismatch => "type mismatch".to_string(),
        other => other.to_string(),
    }
}

/// The CVM1 engines' name for a value's type (`Value::type_name`), so a
/// FastVM error can use their exact wording (#445). FastVM-only shapes get the
/// nearest CVM1 name.
fn cvm1_type_name(v: &RuntimeValue, arena: &Arena) -> &'static str {
    match v {
        RuntimeValue::Null => "null",
        RuntimeValue::Bool(_) => "bool",
        RuntimeValue::Int(_) => "int",
        RuntimeValue::Float(_) => "float",
        RuntimeValue::String(_) => "str",
        RuntimeValue::Ref(ptr) => match arena.get(*ptr) {
            Some(Object::Str(_)) => "str",
            Some(Object::Array(_)) => "array",
            Some(Object::Tuple(_)) => "tuple",
            Some(Object::List(_)) => "list",
            Some(Object::Vector(_)) => "vector",
            Some(Object::Set(_)) => "set",
            Some(Object::Map(_)) => "map",
            Some(Object::Bytes(_) | Object::Buffer(_)) => "bytes",
            Some(Object::Handle(_) | Object::InterfaceHandle(_)) => "handle",
            Some(Object::Object { .. } | Object::Tagged { .. }) => "record",
            Some(Object::Result { .. }) => "error",
            None => "null",
        },
    }
}

/// Read `s[idx]` with the CVM1 contract (#445): a negative index counts from
/// the end, out of range is `ArrayBounds`, a non-Int index is `BadIndex`.
fn index_str(s: &str, key: &RuntimeValue, arena: &mut Arena) -> Result<RuntimeValue, FastError> {
    let RuntimeValue::Int(idx) = *key else {
        return Err(FastError::BadIndex(cvm1_type_name(key, arena)));
    };
    let c = if s.is_ascii() {
        let len = s.len();
        let i = wrap_index(idx, len).ok_or(FastError::ArrayBounds { index: idx, len })?;
        (s.as_bytes()[i] as char).to_string()
    } else {
        let len = s.chars().count();
        let i = wrap_index(idx, len).ok_or(FastError::ArrayBounds { index: idx, len })?;
        s.chars().nth(i).map(|c| c.to_string()).unwrap_or_default()
    };
    Ok(RuntimeValue::Ref(arena.alloc(Object::Str(c))))
}

/// The string of a map key. Keys are strings only, so `1` and `"1"` cannot
/// collide; the error wording is CVM1's (`map_ops::map_key_string`).
fn map_key(key: &RuntimeValue, arena: &Arena) -> Result<String, FastError> {
    match key {
        RuntimeValue::String(s) => Ok(s.clone()),
        RuntimeValue::Ref(ptr) => match arena.get(*ptr) {
            Some(Object::Str(s)) => Ok(s.clone()),
            _ => Err(FastError::TypeError {
                expected: "string key",
                got: cvm1_type_name(key, arena),
            }),
        },
        _ => Err(FastError::TypeError {
            expected: "string key",
            got: cvm1_type_name(key, arena),
        }),
    }
}

/// `container[key]` with the CVM1 contract (scheduler.rs / portable_vm.rs
/// `ARR_GET`), shared by FastVM and the JIT. Out of range, a non-Int index, a
/// missing map key and a non-container receiver are catchable errors; they
/// used to read as null (#445, #710).
pub fn index_value(
    arena: &mut Arena,
    container: &RuntimeValue,
    key: &RuntimeValue,
) -> Result<RuntimeValue, FastError> {
    let not_a_container = |arena: &Arena| FastError::TypeError {
        expected: "array, map, or string",
        got: cvm1_type_name(container, arena),
    };
    match container {
        RuntimeValue::Ref(ptr) => match arena.get(*ptr) {
            Some(Object::Array(items)) => {
                let RuntimeValue::Int(idx) = *key else {
                    return Err(FastError::BadIndex(cvm1_type_name(key, arena)));
                };
                let len = items.len();
                let i = wrap_index(idx, len).ok_or(FastError::ArrayBounds { index: idx, len })?;
                Ok(items[i].clone())
            }
            // A struct instance reads its fields by name, as a map does.
            Some(Object::Map(map) | Object::Object { fields: map, .. }) => map
                .get(&map_key(key, arena)?)
                .cloned()
                .ok_or(FastError::TypeError {
                    expected: "present map key",
                    got: "absent key",
                }),
            Some(Object::Str(s)) => {
                let s = s.clone();
                index_str(&s, key, arena)
            }
            _ => Err(not_a_container(arena)),
        },
        RuntimeValue::String(s) => index_str(s, key, arena),
        _ => Err(not_a_container(arena)),
    }
}

/// `container[key] = val` with the CVM1 contract (`ARR_SET`), shared by
/// FastVM and the JIT. A write out of range or with a non-Int index is an
/// error (#442), and so is a write to anything but an array, map or struct
/// instance (it used to be dropped silently, #710).
pub fn set_index(
    arena: &mut Arena,
    container: &RuntimeValue,
    key: &RuntimeValue,
    val: RuntimeValue,
) -> Result<(), FastError> {
    // The key is resolved before the mutable borrow of `arena`.
    let name = map_key(key, arena);
    let key_type = cvm1_type_name(key, arena);
    let container_type = cvm1_type_name(container, arena);
    let not_an_array = FastError::TypeError {
        expected: "array",
        got: container_type,
    };
    let RuntimeValue::Ref(ptr) = container else {
        return Err(not_an_array);
    };
    match arena.get_mut(*ptr) {
        Ok(Object::Array(arr)) => {
            let RuntimeValue::Int(idx) = *key else {
                return Err(FastError::BadIndex(key_type));
            };
            let len = arr.len();
            let i = wrap_index(idx, len).ok_or(FastError::ArrayBounds { index: idx, len })?;
            arr[i] = val;
        }
        Ok(Object::Map(map)) => {
            map.insert(name?, val);
        }
        Ok(Object::Object {
            fields, class_name, ..
        }) => {
            let name = name?;
            crate::fastvm::check_sealed_write(class_name, &name)
                .map_err(FastError::ExecutionError)?;
            fields.insert(name, val);
        }
        _ => return Err(not_an_array),
    }
    Ok(())
}

/// Execute a single instruction
#[inline(always)]
#[allow(clippy::too_many_arguments)] // one VM dispatch signature; a params struct would obscure the opcode plumbing
pub fn execute_one(
    instr: FastInstr,
    pc: &mut usize,
    stack: &mut Vec<RuntimeValue>,
    locals: &mut Vec<RuntimeValue>,
    call_stack: &mut Vec<FastFrame>,
    symbols: &SymbolTables,
    capabilities: &[Arc<dyn Capability>],
    hal: &Arc<dyn crate::fastvm::Hal>,
    arena: &mut Arena,
) -> Result<Option<FastYield>, FastError> {
    match instr.op {
        // ===== Stack operations =====
        FastOp::PushInt => {
            stack.push(RuntimeValue::Int(instr.arg as i64));
        }

        FastOp::PushFloat => {
            stack.push(RuntimeValue::Float(f64::from_bits(instr.arg)));
        }

        FastOp::PushBool => {
            stack.push(RuntimeValue::Bool(instr.arg != 0));
        }

        FastOp::PushNull => {
            stack.push(RuntimeValue::Null);
        }

        FastOp::PushStr => {
            let s = &symbols.strings[instr.arg as usize];
            let ptr = arena.alloc(Object::Str(s.clone()));
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::Pop => {
            stack.pop().ok_or(FastError::StackUnderflow)?;
        }

        FastOp::Dup => {
            let val = stack.last().ok_or(FastError::StackUnderflow)?.clone();
            stack.push(val);
        }

        // ===== Local variable access =====
        FastOp::LoadLocal => {
            let base = current_locals_base(call_stack);
            let idx = base + instr.arg as usize;
            let val = locals.get(idx).cloned().unwrap_or(RuntimeValue::Null);
            stack.push(val);
        }

        FastOp::StoreLocal => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let base = current_locals_base(call_stack);
            let idx = base + instr.arg as usize;

            // Extend locals if needed. The gap is unassigned, not null
            // (CRUSH-zorro-55).
            while locals.len() <= idx {
                locals.push(UNASSIGNED_LOCAL);
            }
            locals[idx] = val;
        }

        FastOp::LoadLocalChecked => {
            let idx = current_locals_base(call_stack) + instr.arg as usize;
            match locals.get(idx) {
                Some(val) if *val != UNASSIGNED_LOCAL => stack.push(val.clone()),
                _ => {
                    return Err(FastError::ExecutionError(format!(
                        "load from uninitialised slot {}",
                        instr.arg
                    )));
                }
            }
        }

        // ===== Control flow =====
        FastOp::Jump => {
            *pc = instr.arg as usize;
        }

        FastOp::JumpIf => {
            let cond = stack.pop().ok_or(FastError::StackUnderflow)?;
            if is_truthy(&cond, arena) {
                *pc = instr.arg as usize;
            }
        }

        FastOp::JumpIfNot => {
            let cond = stack.pop().ok_or(FastError::StackUnderflow)?;
            if !is_truthy(&cond, arena) {
                *pc = instr.arg as usize;
            }
        }

        FastOp::Call => {
            let func_name = &symbols.strings[instr.arg as usize];
            let (target_pc, _, _arity) = symbols
                .functions
                .get(func_name)
                .copied()
                .ok_or(FastError::InvalidFunction(instr.arg as u32))?;

            let argc = instr.arg2 as usize;
            let locals_base = locals.len();

            // The arguments stay where the caller put them. The compiler pushes
            // them last-to-first, so the first argument is on top for the
            // callee's `store <param1>` — the same convention the CVM1 VMs and
            // AOT backends follow. FastVM used to reverse them again here, so
            // every multi-argument call bound its parameters backwards:
            // `sub(10, 3)` was -7 (CRUSH-138).
            if stack.len() < argc {
                return Err(FastError::StackUnderflow);
            }

            // Push call frame
            call_stack.push(FastFrame {
                return_pc: *pc,
                locals_base,
                locals_count: argc,
                handlers: Vec::new(),
            });

            *pc = target_pc;
        }

        FastOp::Return => {
            if let Some(frame) = call_stack.pop() {
                if frame.return_pc == ROOT_FRAME_PC {
                    // Root frame: return from main (value was left on stack by handler)
                    let result = stack.pop();
                    return Ok(Some(FastYield::Finished(result)));
                }
                // Normal return: pop frame, restore locals, jump back
                locals.truncate(frame.locals_base);
                *pc = frame.return_pc;
            } else {
                // No frame at all (shouldn't happen with root frame, but safety net)
                let result = stack.pop();
                return Ok(Some(FastYield::Finished(result)));
            }
        }

        // ===== Capability calls =====
        FastOp::CapCall => {
            let cap_idx = instr.arg as usize;
            let argc = instr.arg2 as usize;

            let cap = capabilities
                .get(cap_idx)
                .ok_or(FastError::InvalidCapability(cap_idx as u32))?
                .clone();

            // Collect args from stack
            let mut args = Vec::with_capacity(argc);
            for _ in 0..argc {
                args.push(stack.pop().ok_or(FastError::StackUnderflow)?);
            }
            args.reverse();

            // Call capability (this is where we exit the fast path to native code).
            // A failing capability is a fatal `CapFailed`, as on the CVM1
            // engines (ruling 5, #464): nothing is pushed, and `try` does not
            // catch it (`is_catchable_fault` leaves it out); a `timeout_ms`
            // that fired is the catchable `CapTimedOut`. FastVM used to push
            // the error text as the call's result and carry on.
            match cap.call(arena, args, hal.clone()) {
                Ok(result) => stack.push(result),
                Err(e) => {
                    let name = cap.name().to_string();
                    let message = crate::vm::strip_cap_prefix(&name, &e.to_string()).to_string();
                    // A capability raises a timeout by returning a
                    // `HostCapError::TimedOut` (it is a `std::error::Error`):
                    // catchable, unlike every other failure (#464).
                    if let Some(crate::host::HostCapError::TimedOut { timeout_ms, .. }) =
                        e.downcast_ref::<crate::host::HostCapError>()
                    {
                        return Err(FastError::CapTimedOut {
                            cap: name,
                            timeout_ms: *timeout_ms,
                            message,
                        });
                    }
                    return Err(FastError::CapFailed { cap: name, message });
                }
            }
        }

        // ===== Arithmetic =====
        FastOp::Add => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            let r = match concat_arrays(&a, &b, arena) {
                Some(r) => r,
                None => add_rtv(&a, &b, arena)?,
            };
            stack.push(r);
        }
        FastOp::Sub => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(sub_rtv(&a, &b)?);
        }
        FastOp::Mul => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(mul_rtv(&a, &b)?);
        }
        FastOp::Div => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(div_rtv(&a, &b)?);
        }
        FastOp::Mod => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(mod_rtv(&a, &b)?);
        }
        FastOp::Neg => {
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(neg_rtv(&a)?);
        }
        FastOp::MathPow => {
            let exponent = stack.pop().ok_or(FastError::StackUnderflow)?;
            let base = stack.pop().ok_or(FastError::StackUnderflow)?;
            let base_f = match base {
                RuntimeValue::Int(x) => x as f64,
                RuntimeValue::Float(x) => x,
                _ => return Err(FastError::TypeMismatch),
            };
            let exp_f = match exponent {
                RuntimeValue::Int(x) => x as f64,
                RuntimeValue::Float(x) => x,
                _ => return Err(FastError::TypeMismatch),
            };
            stack.push(RuntimeValue::Float(base_f.powf(exp_f)));
        }
        FastOp::MathSqrt
        | FastOp::MathAbs
        | FastOp::MathRound
        | FastOp::MathFloor
        | FastOp::MathCeil => {
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            let af = match a {
                RuntimeValue::Int(x) => x as f64,
                RuntimeValue::Float(x) => x,
                _ => return Err(FastError::TypeMismatch),
            };
            let res = match instr.op {
                FastOp::MathSqrt => af.sqrt(),
                FastOp::MathAbs => af.abs(),
                FastOp::MathRound => af.round(),
                FastOp::MathFloor => af.floor(),
                FastOp::MathCeil => af.ceil(),
                _ => unreachable!(),
            };
            stack.push(RuntimeValue::Float(res));
        }

        // ===== Comparison =====
        // EQ/NE use the canonical structural equality shared with the JIT
        // (CRUSH-215): strings/arrays/maps compare by value, not by arena
        // identity, and `!=` is the exact negation of `==` for every kind.
        FastOp::Eq => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            let eq = crate::value::runtime_value_eq(&a, &b, arena);
            stack.push(RuntimeValue::Bool(eq));
        }
        FastOp::Ne => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            let eq = crate::value::runtime_value_eq(&a, &b, arena);
            stack.push(RuntimeValue::Bool(!eq));
        }
        FastOp::Lt => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(compare_ordered(arena, &a, &b, |x, y| x < y)?);
        }
        FastOp::Le => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(compare_ordered(arena, &a, &b, |x, y| x <= y)?);
        }
        FastOp::Gt => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(compare_ordered(arena, &a, &b, |x, y| x > y)?);
        }
        FastOp::Ge => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(compare_ordered(arena, &a, &b, |x, y| x >= y)?);
        }

        // ===== Logical =====
        FastOp::And => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(RuntimeValue::Bool(
                is_truthy(&a, arena) && is_truthy(&b, arena),
            ));
        }
        FastOp::Or => {
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(RuntimeValue::Bool(
                is_truthy(&a, arena) || is_truthy(&b, arena),
            ));
        }
        FastOp::Not => {
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            stack.push(RuntimeValue::Bool(!is_truthy(&a, arena)));
        }

        // ===== Bitwise =====
        FastOp::BitAnd | FastOp::BitOr | FastOp::BitXor | FastOp::Shl | FastOp::Shr => {
            // Same semantics as CVM1 (#425, ruling H1): Int operands only,
            // shift count 0..=63, checked left shift. Shifts used to panic
            // (debug) or wrap (release) on a count >= 64 or < 0.
            use crate::arithmetic::{BitOp, int_bitwise};
            let b = stack.pop().ok_or(FastError::StackUnderflow)?;
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            let (RuntimeValue::Int(x), RuntimeValue::Int(y)) = (a, b) else {
                return Err(FastError::TypeMismatch);
            };
            let op = match instr.op {
                FastOp::BitAnd => BitOp::And,
                FastOp::BitOr => BitOp::Or,
                FastOp::BitXor => BitOp::Xor,
                FastOp::Shl => BitOp::Shl,
                _ => BitOp::Shr,
            };
            let r = int_bitwise(op, x, y).ok_or(FastError::ArithmeticOverflow)?;
            stack.push(RuntimeValue::Int(r));
        }
        FastOp::BitNot => {
            let a = stack.pop().ok_or(FastError::StackUnderflow)?;
            match a {
                RuntimeValue::Int(x) => stack.push(RuntimeValue::Int(!x)),
                _ => return Err(FastError::TypeMismatch),
            }
        }

        // ===== Stack manipulation =====
        FastOp::Swap => {
            let len = stack.len();
            if len < 2 {
                return Err(FastError::StackUnderflow);
            }
            stack.swap(len - 1, len - 2);
        }
        FastOp::Rot => {
            // Rotate top 3: [a, b, c] -> [b, c, a]
            let len = stack.len();
            if len < 3 {
                return Err(FastError::StackUnderflow);
            }
            stack.swap(len - 3, len - 2);
            stack.swap(len - 2, len - 1);
        }
        FastOp::Pick => {
            let n = instr.arg as usize;
            let len = stack.len();
            if n >= len {
                return Err(FastError::StackUnderflow);
            }
            let val = stack[len - 1 - n].clone();
            stack.push(val);
        }
        FastOp::Roll => {
            let n = instr.arg as usize;
            let len = stack.len();
            if n >= len {
                return Err(FastError::StackUnderflow);
            }
            let val = stack.remove(len - 1 - n);
            stack.push(val);
        }

        // ===== Loop control =====
        FastOp::Break => {
            // Break target should be patched by compiler to a jump target
            // If arg is set, jump there; otherwise treat as halt (shouldn't happen in valid code)
            if instr.arg != 0 {
                *pc = instr.arg as usize;
            }
        }
        FastOp::Continue => {
            if instr.arg != 0 {
                *pc = instr.arg as usize;
            }
        }

        // ===== Type operations =====
        FastOp::TypeOf => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let type_name = match &val {
                RuntimeValue::Int(_) => "int",
                RuntimeValue::Float(_) => "float",
                RuntimeValue::Bool(_) => "bool",
                RuntimeValue::Null => "null",
                RuntimeValue::Ref(ptr) => match arena.get(*ptr) {
                    Some(Object::Str(_)) => "string",
                    Some(Object::Array(_)) => "array",
                    Some(Object::Map(_)) => "map",
                    Some(Object::Object { .. }) => "object",
                    Some(Object::Bytes(_)) => "bytes",
                    Some(Object::Buffer(_)) => "buffer",
                    _ => "unknown",
                },
                _ => "unknown",
            };
            let ptr = arena.alloc(Object::Str(type_name.to_string()));
            stack.push(RuntimeValue::Ref(ptr));
        }
        FastOp::Cast => {
            let type_name = &symbols.strings[instr.arg as usize];
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let casted = match type_name.as_str() {
                "int" => match &val {
                    RuntimeValue::Int(_) => val,
                    RuntimeValue::Float(f) => RuntimeValue::Int(*f as i64),
                    RuntimeValue::Bool(b) => RuntimeValue::Int(if *b { 1 } else { 0 }),
                    RuntimeValue::Ref(ptr) => match arena.get(*ptr) {
                        Some(Object::Str(s)) => RuntimeValue::Int(s.parse::<i64>().unwrap_or(0)),
                        _ => return Err(FastError::TypeMismatch),
                    },
                    _ => return Err(FastError::TypeMismatch),
                },
                "float" => match &val {
                    RuntimeValue::Float(_) => val,
                    RuntimeValue::Int(i) => RuntimeValue::Float(*i as f64),
                    RuntimeValue::Bool(b) => RuntimeValue::Float(if *b { 1.0 } else { 0.0 }),
                    RuntimeValue::Ref(ptr) => match arena.get(*ptr) {
                        Some(Object::Str(s)) => {
                            RuntimeValue::Float(s.parse::<f64>().unwrap_or(0.0))
                        }
                        _ => return Err(FastError::TypeMismatch),
                    },
                    _ => return Err(FastError::TypeMismatch),
                },
                "string" => {
                    let s = match &val {
                        RuntimeValue::Int(i) => i.to_string(),
                        RuntimeValue::Float(f) => f.to_string(),
                        RuntimeValue::Bool(b) => b.to_string(),
                        RuntimeValue::Null => "null".to_string(),
                        RuntimeValue::Ref(ptr) => match arena.get(*ptr) {
                            Some(Object::Str(s)) => s.clone(),
                            _ => return Err(FastError::TypeMismatch),
                        },
                        _ => return Err(FastError::TypeMismatch),
                    };
                    let ptr = arena.alloc(Object::Str(s));
                    RuntimeValue::Ref(ptr)
                }
                "bool" => RuntimeValue::Bool(is_truthy(&val, arena)),
                _ => return Err(FastError::TypeMismatch),
            };
            stack.push(casted);
        }

        // ===== Structured data =====
        FastOp::MakeList => {
            let count = instr.arg as usize;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(stack.pop().ok_or(FastError::StackUnderflow)?);
            }
            items.reverse();
            let ptr = arena.alloc(Object::Array(items));
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::MakeMap => {
            let count = instr.arg as usize;
            let mut map = std::collections::HashMap::new();
            for _ in 0..count {
                let val = stack.pop().ok_or(FastError::StackUnderflow)?;
                let key = stack.pop().ok_or(FastError::StackUnderflow)?;
                if let RuntimeValue::Ref(ptr) = &key
                    && let Some(Object::Str(s)) = arena.get(*ptr)
                {
                    map.insert(s.clone(), val);
                }
            }
            let ptr = arena.alloc(Object::Map(map));
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::Index => {
            let key = stack.pop().ok_or(FastError::StackUnderflow)?;
            let container = stack.pop().ok_or(FastError::StackUnderflow)?;
            let val = index_value(arena, &container, &key)?;
            stack.push(val);
        }

        FastOp::Len => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = val {
                let len = match arena.get(ptr) {
                    Some(Object::Array(a)) => a.len(),
                    // A map is refused, as by CVM1's `ARR_LEN` (#710).
                    // CRUSH-114: shared byte-length semantics with every backend.
                    Some(Object::Str(s)) => crate::str_len::str_len(s) as usize,
                    Some(Object::Bytes(b)) => b.len(),
                    Some(Object::Buffer(b)) => b.len(),
                    _ => return Err(FastError::TypeMismatch),
                };
                stack.push(RuntimeValue::Int(len as i64));
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::MakeRange => {
            let end = stack.pop().ok_or(FastError::StackUnderflow)?;
            let start = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let (RuntimeValue::Int(s), RuntimeValue::Int(e)) = (start, end) {
                let range = (s..e).map(RuntimeValue::Int).collect();
                let ptr = arena.alloc(Object::Array(range));
                stack.push(RuntimeValue::Ref(ptr));
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::ArrayPop => {
            let arr_ref = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = arr_ref {
                let val = if let Ok(Object::Array(arr)) = arena.get_mut(ptr) {
                    arr.pop().unwrap_or(RuntimeValue::Null)
                } else {
                    return Err(FastError::TypeMismatch);
                };
                // Match CVM1's ARR_POP contract: return the mutated array
                // followed by the removed value.
                stack.push(RuntimeValue::Ref(ptr));
                stack.push(val);
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::ArrayPush => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let arr_ref = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = arr_ref {
                if let Ok(Object::Array(arr)) = arena.get_mut(ptr) {
                    arr.push(val);
                } else {
                    return Err(FastError::TypeMismatch);
                }
                // Array mutation is expression-valued in Crush. Preserve the
                // array reference so `acc = acc.push(item)` and chained push
                // expressions have the same stack contract as CVM1.
                stack.push(RuntimeValue::Ref(ptr));
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::ArrayPopValue => {
            // The cap_call "pop" contract (CRUSH-391): the removed element is
            // the expression's value, and nothing else is left on the stack —
            // unlike ARR_POP / ArrayPop, which keep [array, value] for the
            // compiler's swap+pop compensation on the `array.pop(a)` path.
            let arr_ref = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = arr_ref {
                let val = if let Ok(Object::Array(arr)) = arena.get_mut(ptr) {
                    arr.pop().unwrap_or(RuntimeValue::Null)
                } else {
                    return Err(FastError::TypeMismatch);
                };
                stack.push(val);
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::CallArrayMember => {
            let name = symbols.strings[instr.arg as usize].as_str();
            let argc = instr.arg2 as usize;
            let recv = stack.pop().ok_or(FastError::StackUnderflow)?;
            let mut args = Vec::with_capacity(argc);
            for _ in 0..argc {
                args.push(stack.pop().ok_or(FastError::StackUnderflow)?);
            }
            let result = exec_array_member(arena, name, recv, &args)?;
            stack.push(result);
        }

        FastOp::TuplePush => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let arr_ref = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = arr_ref {
                if let Ok(Object::Tuple(arr)) = arena.get_mut(ptr) {
                    arr.push(val);
                } else {
                    return Err(FastError::TypeMismatch);
                }
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::ListPush => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let arr_ref = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = arr_ref {
                if let Ok(Object::List(arr)) = arena.get_mut(ptr) {
                    arr.push_back(val);
                } else {
                    return Err(FastError::TypeMismatch);
                }
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::VectorPush => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let arr_ref = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = arr_ref {
                if let Ok(Object::Vector(arr)) = arena.get_mut(ptr) {
                    arr.push(val);
                } else {
                    return Err(FastError::TypeMismatch);
                }
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::SetPush => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let arr_ref = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = arr_ref {
                if let Ok(Object::Set(arr)) = arena.get_mut(ptr) {
                    arr.push(val);
                } else {
                    return Err(FastError::TypeMismatch);
                }
            } else {
                return Err(FastError::TypeMismatch);
            }
        }

        FastOp::MapKeys => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = val {
                if let Some(Object::Map(map)) = arena.get(ptr) {
                    let mut keys: Vec<String> = map.keys().cloned().collect();
                    keys.sort();
                    let mut key_vals = Vec::with_capacity(keys.len());
                    for k in keys {
                        let s_ptr = arena.alloc(Object::Str(k));
                        key_vals.push(RuntimeValue::Ref(s_ptr));
                    }
                    let arr_ptr = arena.alloc(Object::Array(key_vals));
                    stack.push(RuntimeValue::Ref(arr_ptr));
                } else {
                    // Not a map, push back unchanged
                    stack.push(RuntimeValue::Ref(ptr));
                }
            } else {
                // Not a ref, push back unchanged
                stack.push(val);
            }
        }

        // An object literal is a map, as on CVM1 (`NEW_OBJ`); struct instances
        // of a sealed Kind are `NewStruct` (#710).
        FastOp::NewObj => {
            let ptr = arena.alloc(Object::Map(std::collections::HashMap::new()));
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::NewStruct => {
            let name = &symbols.strings[instr.arg as usize];
            let ptr = arena.alloc(Object::Object {
                lang: "crush".to_string(),
                class_name: name.clone(),
                fields: std::collections::HashMap::new(),
            });
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::GetField => {
            let name = &symbols.strings[instr.arg as usize];
            let target = stack.pop().ok_or(FastError::StackUnderflow)?;
            if let RuntimeValue::Ref(ptr) = target {
                if let Some(Object::Map(fields) | Object::Object { fields, .. }) = arena.get(ptr) {
                    stack.push(fields.get(name).cloned().unwrap_or(RuntimeValue::Null));
                } else {
                    stack.push(RuntimeValue::Null);
                }
            } else {
                stack.push(RuntimeValue::Null);
            }
        }

        FastOp::SetField => {
            let name = &symbols.strings[instr.arg as usize];
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let target = stack.pop().ok_or(FastError::StackUnderflow)?;
            let RuntimeValue::Ref(ptr) = target else {
                return Err(FastError::TypeMismatch);
            };
            match arena.get_mut(ptr) {
                Ok(Object::Map(map)) => {
                    map.insert(name.clone(), val);
                }
                Ok(Object::Object {
                    fields, class_name, ..
                }) => {
                    // COSM K1.4: an instance of a sealed Kind takes only its
                    // declared fields, as on the VMs.
                    crate::fastvm::check_sealed_write(class_name, name)
                        .map_err(FastError::ExecutionError)?;
                    fields.insert(name.clone(), val);
                }
                _ => return Err(FastError::TypeMismatch),
            }
            // CVM1's contract: the map is pushed back (object literals chain
            // on it; `m.x = v` pops it). CRUSH-145.
            stack.push(target);
        }

        FastOp::NewArray => {
            let size = instr.arg as usize;
            let ptr = arena.alloc(Object::Array(Vec::with_capacity(size)));
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::ArrSet => {
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let key = stack.pop().ok_or(FastError::StackUnderflow)?;
            let container = stack.pop().ok_or(FastError::StackUnderflow)?;
            set_index(arena, &container, &key, val)?;
            // Indexed mutation is also expression-valued and must return
            // the container for assignment/chaining parity with CVM1.
            stack.push(container);
        }
        FastOp::NewTuple => {
            let size = instr.arg as usize;
            let ptr = arena.alloc(Object::Tuple(Vec::with_capacity(size)));
            stack.push(RuntimeValue::Ref(ptr));
        }
        FastOp::NewList => {
            let _size = instr.arg as usize;
            let ptr = arena.alloc(Object::List(std::collections::LinkedList::new()));
            stack.push(RuntimeValue::Ref(ptr));
        }
        FastOp::NewVector => {
            let size = instr.arg as usize;
            let ptr = arena.alloc(Object::Vector(Vec::with_capacity(size)));
            stack.push(RuntimeValue::Ref(ptr));
        }
        FastOp::NewSet => {
            let size = instr.arg as usize;
            let ptr = arena.alloc(Object::Set(Vec::with_capacity(size)));
            stack.push(RuntimeValue::Ref(ptr));
        }

        // ===== String Ops =====
        FastOp::StrContains | FastOp::StrStartsWith | FastOp::StrEndsWith => {
            let pattern_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let str_val = stack.pop().ok_or(FastError::StackUnderflow)?;

            let pattern = match pattern_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s.clone(),
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };

            let res = match str_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => match instr.op {
                        FastOp::StrContains => s.contains(&pattern),
                        FastOp::StrStartsWith => s.starts_with(&pattern),
                        FastOp::StrEndsWith => s.ends_with(&pattern),
                        _ => unreachable!(),
                    },
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };
            stack.push(RuntimeValue::Bool(res));
        }

        FastOp::StrToUpper | FastOp::StrToLower | FastOp::StrTrim => {
            let str_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let res = match str_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => match instr.op {
                        FastOp::StrToUpper => s.to_uppercase(),
                        FastOp::StrToLower => s.to_lowercase(),
                        FastOp::StrTrim => s.trim().to_string(),
                        _ => unreachable!(),
                    },
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };
            let ptr = arena.alloc(Object::Str(res));
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::StrSplit => {
            let delim_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let str_val = stack.pop().ok_or(FastError::StackUnderflow)?;

            // #444: both arguments render as text the way the scheduler VM
            // renders them (`Display`), through FastVM's io.print formatter,
            // which mirrors it; an empty delimiter splits into chars. Parity
            // only: whether non-strings should be refused is the open H4.
            let delim = crate::io_print::runtime_value_to_text(&delim_val, arena);
            let target_string = crate::io_print::runtime_value_to_text(&str_val, arena);

            let pieces: Vec<String> = if delim.is_empty() {
                target_string.chars().map(|c| c.to_string()).collect()
            } else {
                target_string.split(&delim).map(str::to_string).collect()
            };
            let parts: Vec<RuntimeValue> = pieces
                .into_iter()
                .map(|p| RuntimeValue::Ref(arena.alloc(Object::Str(p))))
                .collect();
            let ptr = arena.alloc(Object::Array(parts));
            stack.push(RuntimeValue::Ref(ptr));
        }

        FastOp::StrReplace => {
            let new_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let old_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let str_val = stack.pop().ok_or(FastError::StackUnderflow)?;

            let new_str = match new_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s.clone(),
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };

            let old_str = match old_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s.clone(),
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };

            let target_string = if let RuntimeValue::Ref(ptr) = str_val {
                if let Some(Object::Str(s)) = arena.get(ptr) {
                    s.clone()
                } else {
                    return Err(FastError::TypeMismatch);
                }
            } else {
                return Err(FastError::TypeMismatch);
            };

            let replaced = target_string.replace(&old_str, &new_str);
            let res_ptr = arena.alloc(Object::Str(replaced));
            stack.push(RuntimeValue::Ref(res_ptr));
        }

        FastOp::StrJoin => {
            let delim_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let arr_val = stack.pop().ok_or(FastError::StackUnderflow)?;

            let delim = match delim_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s.clone(),
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };

            let mut strings = Vec::new();
            if let RuntimeValue::Ref(ptr) = arr_val {
                if let Some(Object::Array(arr)) = arena.get(ptr) {
                    for val in arr {
                        if let RuntimeValue::Ref(sp) = val {
                            // Clone string content to avoid long borrow
                            if let Some(Object::Str(s)) = arena.get(*sp) {
                                strings.push(s.clone());
                            } else {
                                return Err(FastError::TypeMismatch);
                            }
                        } else {
                            return Err(FastError::TypeMismatch);
                        }
                    }
                } else {
                    return Err(FastError::TypeMismatch);
                }
            } else {
                return Err(FastError::TypeMismatch);
            };

            let joined = strings.join(&delim);
            let res_ptr = arena.alloc(Object::Str(joined));
            stack.push(RuntimeValue::Ref(res_ptr));
        }

        FastOp::StrSim => {
            let s2_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let s1_val = stack.pop().ok_or(FastError::StackUnderflow)?;

            let s1 = match s1_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s,
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };

            let s2 = match s2_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s,
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };

            let sim = calculate_similarity(s1, s2);
            stack.push(RuntimeValue::Float(sim));
        }

        // ===== Exceptions =====
        //
        // EnterTry registers the handler PC on the *current frame's* handler stack
        // (call_stack.last_mut().handlers). A root frame is always present on the
        // call stack (pushed by FastVM::new() with return_pc == ROOT_FRAME_PC), so
        // EnterTry at the top level always finds a frame and registers correctly.
        //
        //   • Handlers are scoped to their call frame — when the frame is popped
        //     (Return), its handlers vanish with it. This provides correct exception
        //     semantics for function-scoped try blocks.
        //
        //   • OP_Throw (below) walks call_stack from top to bottom looking for any
        //     frame with non-empty handlers, which correctly implements cross-function
        //     unwind. The root frame's handlers are reachable via this walk.
        //
        // See also: JIT tests in crates/crush-jit/src/lib.rs for extended exception
        // handling coverage that exercises both FastVM and JIT backends.
        FastOp::EnterTry => {
            let target_pc = instr.arg as usize;
            if let Some(frame) = call_stack.last_mut() {
                frame.handlers.push((target_pc, stack.len()));
            }
        }

        FastOp::ExitTry => {
            if let Some(frame) = call_stack.last_mut() {
                frame.handlers.pop();
            }
        }

        FastOp::Throw => {
            let err_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            match handler_frame(call_stack) {
                Some((frame_index, (target_pc, stack_len))) => {
                    unwind_to_frame(frame_index, call_stack, locals);
                    let frame = call_stack.last_mut().expect("frame just matched");
                    frame.handlers.pop();
                    *pc = target_pc;
                    stack.truncate(stack_len);
                    stack.push(err_val);
                }
                None => {
                    return Err(FastError::Unimplemented(
                        "Uncaught exception (no handler)".to_string(),
                    ));
                }
            }
        }

        // ===== VM control =====
        FastOp::Yield => {
            return Ok(Some(FastYield::Yielded));
        }

        FastOp::Halt => {
            let result = stack.pop();
            return Ok(Some(FastYield::Finished(result)));
        }

        FastOp::Nop => {}

        FastOp::Gc => return Ok(Some(FastYield::Request(HostRequest::Gc))),

        FastOp::Spawn => {
            let func_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let func_name = match func_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s.clone(),
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };
            return Ok(Some(FastYield::Request(HostRequest::Spawn {
                func: func_name,
            })));
        }

        FastOp::Restart => {
            let id_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let task_id = match id_val {
                RuntimeValue::Int(i) => i as usize,
                _ => return Err(FastError::TypeMismatch),
            };
            return Ok(Some(FastYield::Request(HostRequest::Restart { task_id })));
        }

        FastOp::Watchdog => {
            let action_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let deadline_val = stack.pop().ok_or(FastError::StackUnderflow)?;
            let task_id_val = stack.pop().ok_or(FastError::StackUnderflow)?;

            let task_id = match task_id_val {
                RuntimeValue::Int(i) => i as usize,
                _ => return Err(FastError::TypeMismatch),
            };
            let deadline = match deadline_val {
                RuntimeValue::Int(i) => i as u64,
                _ => return Err(FastError::TypeMismatch),
            };
            let action = match action_val {
                RuntimeValue::Ref(p) => match arena.get(p) {
                    Some(Object::Str(s)) => s.clone(),
                    _ => return Err(FastError::TypeMismatch),
                },
                _ => return Err(FastError::TypeMismatch),
            };

            return Ok(Some(FastYield::Request(HostRequest::Watchdog {
                task_id,
                deadline,
                action,
            })));
        }

        // Variables
        FastOp::ExportVar => {
            let name = symbols.strings[instr.arg as usize].clone();
            let val = stack.pop().ok_or(FastError::StackUnderflow)?;
            return Ok(Some(FastYield::Request(HostRequest::ExportVar {
                name,
                value: val,
            })));
        }

        FastOp::ImportVar => {
            let name = symbols.strings[instr.arg as usize].clone();
            return Ok(Some(FastYield::Request(HostRequest::ImportVar { name })));
        }

        // Host interaction
        FastOp::CallHost => {
            let site = &symbols.host_calls[instr.arg as usize];
            let capsule_name = symbols.strings[site.capsule_idx as usize].clone();
            let method_name = symbols.strings[site.method_idx as usize].clone();

            let mut args = Vec::with_capacity(site.argc as usize);
            for _ in 0..site.argc {
                args.push(stack.pop().ok_or(FastError::StackUnderflow)?);
            }
            args.reverse();

            return Ok(Some(FastYield::Request(HostRequest::CallHost {
                capsule_name,
                method_name,
                ic_id: site.ic_id,
                args,
            })));
        }

        FastOp::CallInterface => {
            let site = &symbols.interface_calls[instr.arg as usize];
            let method_name = symbols.strings[site.method_idx as usize].clone();

            // Get handle from local variable
            let locals_base = current_locals_base(call_stack);
            let handle_idx = locals_base + site.handle_var_idx as usize;
            let handle = locals
                .get(handle_idx)
                .cloned()
                .unwrap_or(RuntimeValue::Null);

            let mut args = Vec::with_capacity(site.argc as usize);
            for _ in 0..site.argc {
                args.push(stack.pop().ok_or(FastError::StackUnderflow)?);
            }
            args.reverse();

            return Ok(Some(FastYield::Request(HostRequest::CallInterface {
                handle,
                method_name,
                args,
            })));
        }

        FastOp::ExecLang => {
            let site = &symbols.exec_lang_calls[instr.arg as usize];
            let lang = symbols.strings[site.lang_idx as usize].clone();
            let code = symbols.strings[site.code_idx as usize].clone();

            // The compiler loaded each input's value just before this op, in
            // `var_names` order, so they're the top `n` stack entries. Pop
            // them (they used to be left behind) and pair them with their
            // names. Looking names up in `symbols.locals` instead found
            // nothing — that table only describes the last function lowered
            // (CRUSH-140).
            let n = site.var_names.len();
            if stack.len() < n {
                return Err(FastError::StackUnderflow);
            }
            let values = stack.split_off(stack.len() - n);
            let variables: std::collections::HashMap<String, RuntimeValue> = site
                .var_names
                .iter()
                .map(|idx| symbols.strings[*idx as usize].clone())
                .zip(values)
                .collect();

            return Ok(Some(FastYield::Request(HostRequest::ExecLang {
                lang,
                code,
                variables,
            })));
        }

        FastOp::AiQuery => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiQuery { args })));
        }
        FastOp::AiToolchain => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiToolchain { args })));
        }
        FastOp::AiAgentDelegation => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiAgentDelegation {
                args,
            })));
        }
        FastOp::AiLearningLoop => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiLearningLoop {
                args,
            })));
        }
        FastOp::AiContextAware => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiContextAware {
                args,
            })));
        }
        FastOp::AiSemanticMatch => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiSemanticMatch {
                args,
            })));
        }
        FastOp::AiSynthesize => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiSynthesize { args })));
        }
        FastOp::AiGoalDeclaration => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiGoalDeclaration {
                args,
            })));
        }
        FastOp::AiProgressUpdate => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiProgressUpdate {
                args,
            })));
        }
        FastOp::AiKnowledgeSharing => {
            let json_str = &symbols.strings[instr.arg as usize];
            let args = serde_json::from_str(json_str).unwrap_or(serde_json::Value::Null);
            return Ok(Some(FastYield::Request(HostRequest::AiKnowledgeSharing {
                args,
            })));
        }

        FastOp::Await => {
            // issue #161/#251: `await` on a non-handle (there is no `spawn` on
            // FastVM/JIT — that is refused at lowering) leaves the awaited
            // value in place: `await v` returns `v` (JS semantics), exactly
            // like the scheduler and portable VM, which never error on a
            // non-handle `await`.
        }

        FastOp::CrossLangCall => {
            let site = &symbols.cross_lang_calls[instr.arg as usize];
            let _target_lang = symbols.strings[site.target_lang_idx as usize].clone();
            let _function_name = symbols.strings[site.function_name_idx as usize].clone();

            // Pop arguments from stack (in reverse order)
            let mut args = Vec::new();
            for _ in 0..site.argc {
                let arg = stack.pop().ok_or(FastError::StackUnderflow)?;
                args.push(arg);
            }
            args.reverse();

            // Call the function via global registry
            // let result = crate::polyglot::call_function_global(&target_lang, &function_name, args);
            return Err(FastError::ExecutionError(
                "Polyglot execution not supported yet".into(),
            ));
        }
    }

    Ok(None)
}

/// Shared built-in array `call_member` implementation for FastVM and the JIT
/// (#559). Runs the array operation when `recv` is an arena `Object::Array`;
/// refuses loudly on any non-array receiver (maps/objects, ints, etc.) so a
/// map receiver never silently indexes or drops a call.
pub fn exec_array_member(
    arena: &mut Arena,
    name: &str,
    recv: RuntimeValue,
    args: &[RuntimeValue],
) -> Result<RuntimeValue, FastError> {
    let ptr = match recv {
        RuntimeValue::Ref(ptr) if matches!(arena.get(ptr), Some(Object::Array(_))) => ptr,
        _ => {
            return Err(FastError::ExecutionError(format!(
                "`.{name}(…)` on a {}: member calls on non-array values need Kinds/maps \
                 (run on the scheduler VM or PortableVm)",
                cvm1_type_name(&recv, arena)
            )));
        }
    };
    let arity_err = |expected: usize| {
        Err(FastError::ExecutionError(format!(
            "array.{name} expects {expected} argument(s), got {}",
            args.len()
        )))
    };
    match name {
        "append" | "push" => {
            if args.len() != 1 {
                return arity_err(1);
            }
            if let Ok(Object::Array(arr)) = arena.get_mut(ptr) {
                arr.push(args[0].clone());
                Ok(RuntimeValue::Ref(ptr))
            } else {
                Err(FastError::TypeMismatch)
            }
        }
        "pop" => {
            if !args.is_empty() {
                return arity_err(0);
            }
            if let Ok(Object::Array(arr)) = arena.get_mut(ptr) {
                Ok(arr.pop().unwrap_or(RuntimeValue::Null))
            } else {
                Err(FastError::TypeMismatch)
            }
        }
        "arr_get" => {
            if args.len() != 1 {
                return arity_err(1);
            }
            let RuntimeValue::Int(idx) = args[0] else {
                return Err(FastError::BadIndex(cvm1_type_name(&args[0], arena)));
            };
            let Some(Object::Array(arr)) = arena.get(ptr) else {
                return Err(FastError::TypeMismatch);
            };
            let len = arr.len();
            let i = wrap_index(idx, len).ok_or(FastError::ArrayBounds { index: idx, len })?;
            Ok(arr[i].clone())
        }
        "arr_set" => {
            if args.len() != 2 {
                return arity_err(2);
            }
            let RuntimeValue::Int(idx) = args[0] else {
                return Err(FastError::BadIndex(cvm1_type_name(&args[0], arena)));
            };
            let Ok(Object::Array(arr)) = arena.get_mut(ptr) else {
                return Err(FastError::TypeMismatch);
            };
            let len = arr.len();
            let i = wrap_index(idx, len).ok_or(FastError::ArrayBounds { index: idx, len })?;
            arr[i] = args[1].clone();
            Ok(RuntimeValue::Ref(ptr))
        }
        "arr_slice" => {
            if args.is_empty() || args.len() > 2 {
                return arity_err(2);
            }
            let bound = |v: &RuntimeValue| match v {
                RuntimeValue::Int(i) => Ok(Some(*i)),
                RuntimeValue::Null => Ok(None),
                _ => Err(FastError::TypeMismatch),
            };
            let start = bound(&args[0])?;
            let end = match args.get(1) {
                Some(v) => bound(v)?,
                None => None,
            };
            let sliced: Vec<RuntimeValue> = {
                let Some(Object::Array(arr)) = arena.get(ptr) else {
                    return Err(FastError::TypeMismatch);
                };
                let indices = crate::seq::slice_indices(arr.len() as i64, start, end, 1);
                indices
                    .into_iter()
                    .map(|i| arr[i as usize].clone())
                    .collect()
            };
            let new_ptr = arena.alloc(Object::Array(sliced));
            Ok(RuntimeValue::Ref(new_ptr))
        }
        _ => Err(FastError::ExecutionError(format!(
            "`.{name}(…)` on an array: unsupported member call"
        ))),
    }
}

/// A Python-style index into a sequence of `len` items: a negative index
/// counts from the end. `None` when it is out of range (#442).
fn wrap_index(idx: i64, len: usize) -> Option<usize> {
    let ilen = i64::try_from(len).ok()?;
    let i = if idx < 0 { idx.checked_add(ilen)? } else { idx };
    (0..ilen).contains(&i).then_some(i as usize)
}
