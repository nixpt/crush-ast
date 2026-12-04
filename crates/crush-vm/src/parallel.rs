//! `parallel_map(items, f)` — data parallelism (#175, CRUSH-251 step 5).
//!
//! Decided design (#185): **share-nothing**. Each item runs `f(item)` in its
//! own VM; the item and the closure's captured values are *moved* (deep-copied)
//! in and the result is moved back, so no `Rc` crosses a thread. Results come
//! back in input order, each item's printed output is emitted in input order,
//! and the first error **in item order** wins — so a run on threads and a
//! sequential run are indistinguishable. Inside a worker only non-privileged
//! capabilities are available, and a nested `parallel_map` runs sequentially.
//!
//! A captured variable (a cell) moves in as a copy of its current value, so a
//! closure can read it. Changing anything captured — a captured variable, one
//! captured by a closure it captured (transitively), or a captured array/map
//! in place — would be lost (nothing comes back from a worker), so such an
//! item fails loudly (`check_captured`), like a rayon closure that isn't `Fn`.
//! The item itself is the worker's own copy and may be changed freely.
//!
//! Budgets: each item runs with the caller's quotas — its own instruction and
//! output budget, independent of the other items and of the caller's own step
//! count; the items' output, appended to the caller's, counts against the
//! caller's output quota.
//!
//! The native scheduler runs the items on threads; the portable VM (wasm, no
//! threads) runs the same jobs one after another. This module is the part both
//! share: moving values, building each item's job, collecting the results.

use crate::vm::{FuncValue, Value, VmError};

/// A value that can cross a thread: an owned deep copy of a crush [`Value`].
/// Cells carry an id, so cells shared between captured closures (or a closure
/// that captures its own variable) are rebuilt shared — and cycles end.
#[derive(Debug, Clone, PartialEq)]
pub enum Moved {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<Moved>),
    Tuple(Vec<Moved>),
    List(Vec<Moved>),
    Vector(Vec<Moved>),
    Set(Vec<Moved>),
    Map(Vec<(String, Moved)>),
    Error(String),
    Bytes(Vec<u8>),
    Func {
        name: String,
        arity: u8,
        captured: Vec<Moved>,
    },
    /// A captured variable's cell, first time seen: its id and a copy of its value.
    Cell(usize, Box<Moved>),
    /// A cell already moved (by id).
    CellRef(usize),
    /// A COSM `Kind` handle (by kind name; rebuilt against the target VM's `KindTable`).
    Kind(String),
    /// A COSM `Record` (struct/class instance): kind name + fields in print order.
    Record {
        kind: String,
        fields: Vec<(String, Moved)>,
    },
}

/// Deep nesting beyond this (a cyclic array, say) is refused, not a crash.
const MAX_DEPTH: usize = 10_000;

/// Moves values out of one VM. One `Mover` per job, so cells shared between
/// the values it moves stay shared.
#[derive(Default)]
pub struct Mover {
    cells: std::collections::HashMap<*const std::cell::RefCell<Value>, usize>,
}

impl Mover {
    /// Deep-copy `v` for a worker; task and foreign handles belong to this VM
    /// and are refused.
    pub fn out(&mut self, v: &Value) -> Result<Moved, VmError> {
        self.out_at(v, 0)
    }

    fn out_at(&mut self, v: &Value, depth: usize) -> Result<Moved, VmError> {
        if depth > MAX_DEPTH {
            return Err(VmError::Parallel(
                "a value is nested too deeply (or is cyclic) to move into a parallel_map worker"
                    .to_string(),
            ));
        }
        let d = depth + 1;
        let seq = |m: &mut Self, xs: &[Value]| {
            xs.iter()
                .map(|x| m.out_at(x, d))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(match v {
            Value::Null => Moved::Null,
            Value::Bool(b) => Moved::Bool(*b),
            Value::Int(i) => Moved::Int(*i),
            Value::Float(f) => Moved::Float(*f),
            Value::Str(s) => Moved::Str(s.clone()),
            Value::Array(a) => Moved::Array(seq(self, &a.borrow())?),
            Value::Tuple(t) => Moved::Tuple(seq(self, t)?),
            Value::List(l) => Moved::List(
                l.borrow()
                    .iter()
                    .map(|x| self.out_at(x, d))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Vector(a) => Moved::Vector(seq(self, &a.borrow())?),
            Value::Set(a) => Moved::Set(seq(self, &a.borrow())?),
            Value::Map(m) => Moved::Map(
                m.borrow()
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), self.out_at(v, d)?)))
                    .collect::<Result<_, VmError>>()?,
            ),
            Value::Error(e) => Moved::Error(e.clone()),
            Value::Bytes(b) => Moved::Bytes(b.clone()),
            Value::Func(f) => Moved::Func {
                name: f.name.clone(),
                arity: f.arity,
                captured: seq(self, &f.captured)?,
            },
            Value::Cell(c) => {
                let key = std::rc::Rc::as_ptr(c);
                if let Some(&id) = self.cells.get(&key) {
                    return Ok(Moved::CellRef(id));
                }
                let id = self.cells.len();
                self.cells.insert(key, id);
                Moved::Cell(id, Box::new(self.out_at(&c.borrow(), d)?))
            }
            Value::Kind(k) => Moved::Kind(k.name().to_string()),
            Value::Record(r) => {
                let fields = r
                    .fields()
                    .into_iter()
                    .map(|(k, v)| Ok((k, self.out_at(&v, d)?)))
                    .collect::<Result<Vec<_>, VmError>>()?;
                Moved::Record {
                    kind: r.kind.name().to_string(),
                    fields,
                }
            }
            Value::Handle(_) | Value::Foreign(_) => {
                return Err(VmError::Parallel(format!(
                    "a {} can't be moved across threads",
                    v.type_name()
                )));
            }
        })
    }
}

/// Moves values into one VM (the inverse of [`Mover`]).
#[derive(Default)]
pub struct Unmover {
    cells: std::collections::HashMap<usize, std::rc::Rc<std::cell::RefCell<Value>>>,
}

impl Unmover {
    pub fn into_value(&mut self, m: Moved) -> Value {
        self.into_value_with_kinds(m, None)
            .expect("into_value without KindTable cannot fail on non-COSM values")
    }

    pub fn into_value_with_kinds(
        &mut self,
        m: Moved,
        kinds: Option<&crate::cosm_rt::KindTable>,
    ) -> Result<Value, VmError> {
        let shared = |u: &mut Self, xs: Vec<Moved>| -> Result<_, VmError> {
            let mut out = Vec::with_capacity(xs.len());
            for x in xs {
                out.push(u.into_value_with_kinds(x, kinds)?);
            }
            Ok(std::rc::Rc::new(std::cell::RefCell::new(out)))
        };
        Ok(match m {
            Moved::Null => Value::Null,
            Moved::Bool(b) => Value::Bool(b),
            Moved::Int(i) => Value::Int(i),
            Moved::Float(f) => Value::Float(f),
            Moved::Str(s) => Value::Str(s),
            Moved::Array(xs) => Value::Array(shared(self, xs)?),
            Moved::Tuple(xs) => {
                let mut out = Vec::with_capacity(xs.len());
                for x in xs {
                    out.push(self.into_value_with_kinds(x, kinds)?);
                }
                Value::Tuple(out)
            }
            Moved::List(xs) => {
                let mut out = std::collections::LinkedList::new();
                for x in xs {
                    out.push_back(self.into_value_with_kinds(x, kinds)?);
                }
                Value::List(std::rc::Rc::new(std::cell::RefCell::new(out)))
            }
            Moved::Vector(xs) => Value::Vector(shared(self, xs)?),
            Moved::Set(xs) => Value::Set(shared(self, xs)?),
            Moved::Map(entries) => {
                let mut out = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    out.push((k, self.into_value_with_kinds(v, kinds)?));
                }
                Value::new_map(out)
            }
            Moved::Error(e) => Value::Error(e),
            Moved::Bytes(b) => Value::Bytes(b),
            Moved::Func {
                name,
                arity,
                captured,
            } => {
                let mut caps = Vec::with_capacity(captured.len());
                for x in captured {
                    caps.push(self.into_value_with_kinds(x, kinds)?);
                }
                Value::Func(std::rc::Rc::new(FuncValue {
                    name,
                    arity,
                    captured: caps,
                }))
            }
            Moved::Cell(id, value) => {
                // Registered before its value is rebuilt, so a reference back to
                // it (a closure capturing its own variable) finds it.
                let cell = std::rc::Rc::new(std::cell::RefCell::new(Value::Null));
                self.cells.insert(id, cell.clone());
                *cell.borrow_mut() = self.into_value_with_kinds(*value, kinds)?;
                Value::Cell(cell)
            }
            Moved::CellRef(id) => Value::Cell(
                self.cells
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| std::rc::Rc::new(std::cell::RefCell::new(Value::Null))),
            ),
            Moved::Kind(name) => {
                let Some(table) = kinds else {
                    return Err(VmError::Parallel(format!(
                        "kind `{name}` cannot be rebuilt without a KindTable"
                    )));
                };
                Value::Kind(table.get(&name)?.clone())
            }
            Moved::Record { kind, fields } => {
                let Some(table) = kinds else {
                    let mut out = Vec::with_capacity(fields.len());
                    for (k, v) in fields {
                        out.push((k, self.into_value_with_kinds(v, None)?));
                    }
                    return Ok(Value::new_map(out));
                };
                let k = table.get(&kind)?;
                let rec = crate::cosm_rt::RecordValue::new(k);
                for (name, val) in fields {
                    let v = self.into_value_with_kinds(val, kinds)?;
                    rec.set_field(&name, v)?;
                }
                Value::Record(std::rc::Rc::new(rec))
            }
        })
    }
}

/// One-off deep copy (a result coming back from a worker).
pub fn move_out(v: &Value) -> Result<Moved, VmError> {
    Mover::default().out(v)
}

/// One-off rebuild.
pub fn move_in(m: Moved) -> Value {
    Unmover::default().into_value(m)
}

/// One-off rebuild with COSM [`KindTable`] support (preserves `Record` & `Kind`).
pub fn move_in_with_kinds(
    m: Moved,
    kinds: &crate::cosm_rt::KindTable,
) -> Result<Value, VmError> {
    Unmover::default().into_value_with_kinds(m, Some(kinds))
}

/// The work of one `parallel_map` call. The function's captured values are
/// moved **once** (shared read-only by every worker thread), each item on its
/// own: capturing a big table and mapping over many items costs one copy of
/// the table per worker thread, not per item.
#[derive(Debug)]
pub struct Jobs {
    pub function: String,
    /// In parameter order; also the snapshot [`Worker::check`] compares with.
    pub captured: Vec<Moved>,
    pub items: Vec<Moved>,
}

/// What a worker reports for one item.
pub type ItemResult = Result<(String, Moved), VmError>;

/// Check `parallel_map`'s arguments and move the work out of the caller.
pub fn jobs(args: &[Value]) -> Result<Jobs, VmError> {
    let [items, f] = args else {
        return Err(VmError::CapArity {
            cap: "parallel_map".to_string(),
            expected: 2,
            got: args.len(),
        });
    };
    let items: Vec<Value> = match items {
        Value::Array(a) | Value::Vector(a) => a.borrow().clone(),
        Value::Tuple(t) => t.clone(),
        other => {
            return Err(VmError::TypeError {
                expected: "array",
                got: other.type_name(),
            });
        }
    };
    let func = crate::vm::callable(f, 1)?;
    let mut mover = Mover::default();
    let captured = func
        .captured
        .iter()
        .map(|c| mover.out(c))
        .collect::<Result<Vec<_>, _>>()?;
    let items = items.iter().map(move_out).collect::<Result<Vec<_>, _>>()?;
    Ok(Jobs {
        function: func.name.clone(),
        captured,
        items,
    })
}

/// One worker thread's side of a `parallel_map`: the captured values, rebuilt
/// once for all the items this thread runs. Reusing them is sound because an
/// item that changes anything captured fails ([`Worker::check`]) — and the
/// items a thread takes come in increasing order, so no later item's result
/// is ever used after that failure (the first error in item order wins).
pub struct Worker<'a> {
    jobs: &'a Jobs,
    captured: Vec<Value>,
    /// How many times this worker rebuilt the captured values.
    pub rebuilds: usize,
}

impl<'a> Worker<'a> {
    pub fn new(jobs: &'a Jobs) -> Self {
        let mut worker = Worker {
            jobs,
            captured: Vec::new(),
            rebuilds: 0,
        };
        worker.rebuild();
        worker
    }

    fn rebuild(&mut self) {
        let mut unmover = Unmover::default();
        self.captured = self
            .jobs
            .captured
            .iter()
            .cloned()
            .map(|c| unmover.into_value(c))
            .collect();
        self.rebuilds += 1;
    }

    /// Item `i`'s starting stack (bottom → top: the item — the worker's own
    /// copy — then the captured values, the first one on top).
    pub fn stack(&self, i: usize) -> Vec<Value> {
        let mut stack = vec![move_in(self.jobs.items[i].clone())];
        stack.extend(self.captured.iter().rev().cloned());
        stack
    }

    /// After an item ran: did it change anything it captured — a captured
    /// variable, one captured by a closure it captured (transitively), or a
    /// captured array or map in place? Nothing comes back from a worker, so
    /// the change would be lost: that is an error, not a silent difference
    /// from a sequential map. Compares in place, without copying.
    pub fn check(&mut self) -> Result<(), VmError> {
        let mut cells = std::collections::HashMap::new();
        let unchanged = self.captured.len() == self.jobs.captured.len()
            && self
                .captured
                .iter()
                .zip(&self.jobs.captured)
                .all(|(v, m)| same(v, m, &mut cells, 0));
        if unchanged {
            return Ok(());
        }
        self.rebuild(); // the next item this thread runs starts clean
        Err(VmError::Parallel(
            "the function changed something it captured (a variable it or a function it calls \
             captured, or a captured array/map); a parallel_map worker shares nothing, so the \
             change would be lost — return the value instead"
                .to_string(),
        ))
    }
}

/// Is `v` still what `m` was moved from? Cells are matched by identity (the
/// first time a cell id is seen it binds that cell), floats bit for bit.
fn same(
    v: &Value,
    m: &Moved,
    cells: &mut std::collections::HashMap<*const std::cell::RefCell<Value>, usize>,
    depth: usize,
) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let d = depth + 1;
    let seq = |xs: &[Value], ms: &[Moved], cells: &mut _| {
        xs.len() == ms.len() && xs.iter().zip(ms).all(|(x, m)| same(x, m, cells, d))
    };
    match (v, m) {
        (Value::Null, Moved::Null) => true,
        (Value::Bool(a), Moved::Bool(b)) => a == b,
        (Value::Int(a), Moved::Int(b)) => a == b,
        (Value::Float(a), Moved::Float(b)) => a.to_bits() == b.to_bits(),
        (Value::Str(a), Moved::Str(b)) => a == b,
        (Value::Array(a), Moved::Array(b))
        | (Value::Vector(a), Moved::Vector(b))
        | (Value::Set(a), Moved::Set(b)) => seq(&a.borrow(), b, cells),
        (Value::Tuple(a), Moved::Tuple(b)) => seq(a, b, cells),
        (Value::List(a), Moved::List(b)) => {
            let a = a.borrow();
            a.len() == b.len() && a.iter().zip(b).all(|(x, m)| same(x, m, cells, d))
        }
        (Value::Map(a), Moved::Map(b)) => {
            let a = a.borrow();
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((ka, va), (kb, vb))| ka == kb && same(va, vb, cells, d))
        }
        (Value::Error(a), Moved::Error(b)) => a == b,
        (Value::Bytes(a), Moved::Bytes(b)) => a == b,
        (
            Value::Func(f),
            Moved::Func {
                name,
                arity,
                captured,
            },
        ) => &f.name == name && f.arity == *arity && seq(&f.captured, captured, cells),
        (Value::Cell(c), Moved::Cell(id, inner)) => match cells.get(&std::rc::Rc::as_ptr(c)) {
            Some(seen) => seen == id,
            None => {
                cells.insert(std::rc::Rc::as_ptr(c), *id);
                same(&c.borrow(), inner, cells, d)
            }
        },
        (Value::Cell(c), Moved::CellRef(id)) => cells.get(&std::rc::Rc::as_ptr(c)) == Some(id),
        (Value::Kind(a), Moved::Kind(b)) => a.name() == b,
        (Value::Record(a), Moved::Record { kind, fields }) => {
            if a.kind.name() != kind {
                return false;
            }
            let cur = a.fields();
            cur.len() == fields.len()
                && cur
                    .iter()
                    .zip(fields)
                    .all(|((ka, va), (kb, vb))| ka == kb && same(va, vb, cells, d))
        }
        _ => false,
    }
}

/// A worker's error, as the caller sees it.
pub fn worker_error(error: VmError) -> VmError {
    match error {
        // Workers get no host capabilities (fs, net, process, …) and no
        // privileged ones: the main VM may well have them, so say where the
        // capability is missing rather than "unknown capability".
        VmError::UnknownCap(cap) => VmError::Parallel(format!(
            "`{cap}` isn't available inside parallel_map workers (only the VM's built-in, pure \
             capabilities run there; host capabilities such as fs, net and process run only on \
             the main VM)"
        )),
        VmError::CapNotDeclared(cap) if crate::caps::is_privileged(&cap) => {
            VmError::Parallel(format!(
                "`{cap}` isn't available inside parallel_map workers (privileged capabilities run \
             only on the main VM)"
            ))
        }
        other => other,
    }
}

/// Results in input order: the first error *in item order* wins; otherwise
/// the items' output (concatenated in order) and their results as an array.
pub fn collect(results: Vec<ItemResult>) -> Result<(String, Value), VmError> {
    let mut output = String::new();
    let mut values = Vec::with_capacity(results.len());
    for (index, result) in results.into_iter().enumerate() {
        match result {
            Ok((out, value)) => {
                output.push_str(&out);
                values.push(move_in(value));
            }
            Err(error) => {
                // Catchability is the worker's own fault's, decided before
                // `worker_error` rewords it: a worker's quota, exit or
                // security refusal stays fatal on the main VM (#369 review).
                let catchable = error.is_catchable();
                let message = format!("item {index}: {}", worker_error(error));
                return Err(if catchable {
                    VmError::Parallel(message)
                } else {
                    VmError::ParallelFatal(message)
                });
            }
        }
    }
    Ok((output, Value::new_array(values)))
}

/// The program a worker runs: the same code, but only non-privileged
/// capabilities declared (no fs / net / process inside a worker yet).
pub fn worker_program(program: &crate::bytecode::Program) -> crate::bytecode::Program {
    let mut program = program.clone();
    program
        .manifest
        .permissions
        .retain(|cap| !crate::caps::is_privileged(cap));
    program
}

thread_local! {
    /// Set while this thread runs a parallel_map item: a nested parallel_map
    /// runs its items sequentially instead of starting more threads.
    pub static IN_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_privileged_capability_in_a_worker_says_why() {
        let e = worker_error(VmError::UnknownCap("fs.cat".to_string())).to_string();
        assert!(
            e.contains("`fs.cat` isn't available inside parallel_map workers"),
            "{e}"
        );
        let e = worker_error(VmError::DivByZero).to_string();
        assert_eq!(e, "division by zero");
    }

    #[test]
    fn shared_and_self_referencing_cells_survive_a_move() {
        let cell = std::rc::Rc::new(std::cell::RefCell::new(Value::Null));
        let f = Value::Func(std::rc::Rc::new(FuncValue {
            name: "f".into(),
            arity: 0,
            captured: vec![Value::Cell(cell.clone())],
        }));
        *cell.borrow_mut() = f.clone(); // f captures a cell holding f
        let mut mover = Mover::default();
        let moved = vec![
            mover.out(&f).unwrap(),
            mover.out(&Value::Cell(cell)).unwrap(),
        ];
        let mut unmover = Unmover::default();
        let back: Vec<Value> = moved.into_iter().map(|m| unmover.into_value(m)).collect();
        let (Value::Func(f2), Value::Cell(c2)) = (&back[0], &back[1]) else {
            panic!("{back:?}")
        };
        let Value::Cell(inner) = &f2.captured[0] else {
            panic!()
        };
        assert!(
            std::rc::Rc::ptr_eq(inner, c2),
            "the shared cell must stay shared"
        );
    }

    #[test]
    fn a_fatal_item_fault_stays_fatal_through_collect() {
        // #369 review: a worker's quota must not become a catchable
        // `Parallel` error; a catchable fault stays catchable. Same text.
        let fatal = collect(vec![Err(VmError::StepQuota(10))]).unwrap_err();
        assert!(matches!(fatal, VmError::ParallelFatal(_)), "{fatal:?}");
        assert!(!fatal.is_catchable());
        assert!(
            fatal.to_string().starts_with("parallel_map: item 0: "),
            "{fatal}"
        );
        let caught = collect(vec![Err(VmError::DivByZero)]).unwrap_err();
        assert!(matches!(caught, VmError::Parallel(_)), "{caught:?}");
        assert!(caught.is_catchable());
        // An unavailable capability is reworded, but its kind decides: fatal.
        let cap = collect(vec![Err(VmError::UnknownCap("fs.read".into()))]).unwrap_err();
        assert!(!cap.is_catchable(), "{cap:?}");
        assert!(
            cap.to_string()
                .contains("isn't available inside parallel_map workers")
        );
    }

    #[test]
    fn a_worker_cap_failure_is_parallel_fatal() {
        // Ruling 5 (#464): a granted capability that fails inside a worker
        // is fatal on the main VM too, not the catchable `Parallel`.
        let err = collect(vec![Err(VmError::cap_failed(
            "fs.read",
            "fs.read missing.txt: not found",
        ))])
        .unwrap_err();
        assert!(matches!(err, VmError::ParallelFatal(_)), "{err:?}");
        assert!(!err.is_catchable());
        assert_eq!(
            err.to_string(),
            "parallel_map: item 0: fs.read: missing.txt: not found"
        );
    }

    #[test]
    fn a_worker_timeout_is_the_catchable_parallel() {
        // #464: a cap's own `timeout_ms` firing in a worker is not a
        // refusal; it stays catchable on the main VM as `Parallel`.
        let err = collect(vec![Err(VmError::cap_timed_out(
            "tcp.recv",
            150,
            "tcp.recv: timed out after 150 ms",
        ))])
        .unwrap_err();
        assert!(matches!(err, VmError::Parallel(_)), "{err:?}");
        assert!(err.is_catchable());
        assert_eq!(
            err.to_string(),
            "parallel_map: item 0: tcp.recv: timed out after 150 ms"
        );
    }
}
