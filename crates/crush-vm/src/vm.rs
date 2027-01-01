//! CVM1 interpreter — sandboxed execution with hard quotas.
//!
//! The only way out of the sandbox is `CAP_CALL`. The program must declare
//! each cap in `manifest.permissions`; the host can further restrict via
//! `Quotas::allowed_caps`. Division and modulo truncate toward zero (matching
//! Python's `int(a/b)` for same-sign and `a//b` for same-sign).
//!
//! Array and map values use `Rc<RefCell<...>>` (shared reference semantics):
//! cloning a `Value::Array` or `Value::Map` produces an alias, not a copy.
//! This matches Python/JS list/dict behavior — a DUP followed by ARR_SET
//! mutates the same underlying storage as the original.

use std::collections::HashMap;

use crate::bytecode::Program;
use crate::host::HostCaps;

#[derive(Debug, thiserror::Error)]
pub enum VmError {
    #[error("stack underflow")]
    StackUnderflow,
    #[error("stack quota exceeded ({0})")]
    StackQuota(usize),
    #[error("instruction quota exceeded ({0})")]
    StepQuota(usize),
    #[error("output quota exceeded ({0})")]
    OutputQuota(usize),
    /// The run as a whole outlived `Quotas::max_wall_time_ms` (CRUSH-186).
    #[error("wall-clock quota exceeded ({0}ms)")]
    WallTimeQuota(u64),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("call depth quota exceeded ({0})")]
    CallDepthQuota(usize),
    #[error("unknown opcode {0:#04x} at {1}")]
    UnknownOpcode(u8, usize),
    #[error("truncated instruction at {0}")]
    TruncatedInstruction(usize),
    #[error("const index out of range: {0}")]
    ConstOutOfRange(usize),
    #[error("load from uninitialised slot {0}")]
    UninitSlot(u16),
    #[error("jump target {0} out of range")]
    BadJump(usize),
    #[error("call to unknown function: {0}")]
    UnknownFunction(String),
    /// `parallel_map` couldn't run an item, or an item failed (#175).
    #[error("parallel_map: {0}")]
    Parallel(String),
    /// A `parallel_map` item hit a fault that is fatal on the main VM too (a
    /// quota, `sys.exit`, a capability-security refusal, …). Same text as
    /// [`VmError::Parallel`], but not catchable: a `try` around `parallel_map`
    /// must not turn a worker's limit into a value (that let a loop of
    /// `try { parallel_map(..) }` outlive the wall-clock limit).
    #[error("parallel_map: {0}")]
    ParallelFatal(String),
    /// `CALL_VALUE` on something that isn't a function value (CRUSH-251).
    #[error("{0} is not callable: only functions can be called")]
    NotCallable(&'static str),
    #[error("function `{function}` takes {expected} argument(s), got {got}")]
    FuncArity {
        function: String,
        expected: usize,
        got: usize,
    },
    #[error("call_value_apply expects an array of arguments, got {0}")]
    ApplyArgsType(&'static str),
    /// A language-styled printer (`py.print`, `conv.text`) met a function
    /// value; its format isn't pinned by any corpus yet (CRUSH-251).
    #[error(
        "printing a function value (`{0}`) isn't supported in this language's print yet (CRUSH-251)"
    )]
    PrintFunc(String),
    #[error("type error: expected {expected}, got {got}")]
    TypeError {
        expected: &'static str,
        got: &'static str,
    },
    #[error("array index out of range: {index} (len {len})")]
    ArrayBounds { index: i64, len: usize },
    #[error("array index must be int, got {0}")]
    BadIndex(&'static str),
    #[error("division by zero")]
    DivByZero,
    /// `VEC_ADD` / `VEC_DOT` / `MAT_MUL` on operands with no exact result: an
    /// element that isn't a number, or lengths that don't match.
    #[error("{op}: {detail}")]
    VectorOp { op: &'static str, detail: String },
    #[error("arithmetic overflow")]
    ArithmeticOverflow,
    #[error("capability not declared in manifest: {0}")]
    CapNotDeclared(String),
    /// A language construct the runtime can't execute exactly yet (e.g. a
    /// JS `+` on an object, which needs ToPrimitive). Loud instead of wrong.
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("capability denied by host: {0}")]
    CapDenied(String),
    #[error("unknown capability: {0}")]
    UnknownCap(String),
    /// A **registered** capability ran and failed: its handler returned an
    /// error (a missing file, a rejected argument, …). Reported as
    /// `<cap>: <message>`, never as `UnknownCap` — the capability exists, it
    /// just didn't succeed (CRUSH-241 / GitHub #370).
    #[error("{cap}: {message}")]
    CapFailed { cap: String, message: String },
    /// A granted capability's own `timeout_ms` option fired before it
    /// finished (`tcp.recv(c, {timeout_ms: 150})`). Not a refusal: catchable
    /// (#464, captain's ruling on #507/#508), unlike `CapFailed` and unlike
    /// `CapTimeout` (the VM's wall budget ran out). Displays like
    /// `CapFailed`: `tcp.recv: timed out after 150 ms`.
    #[error("{cap}: {message}")]
    CapTimedOut {
        cap: String,
        timeout_ms: u64,
        message: String,
    },
    /// A granted capability hit a failure of the network itself: connection
    /// refused or reset, broken pipe, host unreachable, DNS resolution or TLS
    /// handshake failure (#808). Not a refusal: catchable, like
    /// `CapTimedOut`. A missing grant, a sandbox denial or a bad argument is
    /// not this; those stay fatal. Displays like `CapFailed`:
    /// `tcp.connect: Connection refused (os error 111)`.
    #[error("{cap}: {message}")]
    CapNetwork { cap: String, message: String },
    /// A `throw` that no enclosing `try` caught. The payload is the thrown
    /// value's text. (Was reported as `UnknownCap`, CRUSH-127.)
    #[error("uncaught error: {0}")]
    Uncaught(String),
    #[error("{cap} takes {expected} arg(s), got {got}")]
    CapArity {
        cap: String,
        expected: usize,
        got: usize,
    },
    /// A capability call (currently: an `EXEC_LANG` polyglot subprocess)
    /// exceeded `Quotas::max_wall_time_ms` and was killed. Named after the
    /// cap so a hang is diagnosable, not a silent freeze.
    #[error("'{cap}' exceeded its {limit_ms}ms wall-clock quota and was killed")]
    CapTimeout { cap: String, limit_ms: u64 },
    /// The program called `sys.exit(code)`. Ends the run on purpose; a CLI
    /// exits with `code`, everything printed before it already went out.
    #[error("program exited with status {0}")]
    Exit(i32),
    /// A `@python`/`@javascript`/`@bash` polyglot block's **guest program**
    /// raised its own runtime exception (non-zero exit, e.g. a Python
    /// `ZeroDivisionError` or a Node `TypeError`) — or, distinctly (CRUSH-20),
    /// the buckets-sandboxed provisioning/spawn step itself failed before the
    /// guest ever ran. `phase` tells the two apart: see [`LangFailurePhase`].
    /// Neither is a missing-capability problem (`UnknownCap`) or a crush-side
    /// VM bug — reserve those for their own failure classes (see CRUSH-18).
    /// `crush_line` is the `.crush`-source line of the `@lang { ... }` block
    /// itself, when the compiler had one to attach; the guest's own internal
    /// line numbers (e.g. Python's `line 1` in a `-c` string) are a separate,
    /// unmapped coordinate space and are not translated here.
    #[error("@{lang} block {phase}: {message}")]
    LangRuntimeError {
        lang: String,
        message: String,
        crush_line: Option<u32>,
        phase: LangFailurePhase,
    },
    /// A COSM object operation went wrong (COSM K1.4, CRUSH-zorro-43): an
    /// unknown member, a write to a sealed Kind, an ambiguous trait method, a
    /// malformed kind table.
    #[error("{0}")]
    Cosm(String),
}

/// Drop one leading `"{cap}: "` or `"{cap} "` from a host cap's error message
/// (#514). `VmError::CapFailed` already displays as `{cap}: {message}`, and most
/// caps start their own message with their name, so users saw it twice
/// (`tcp.recv: tcp.recv: timed out after 500 ms`).
///
/// Only the exact cap name followed by `": "` or `" "` is stripped: a longer
/// name that merely starts with it (`net.http` vs `net.http_get ...`) is left
/// alone, it is stripped once, matching is case-sensitive, and a message that
/// is only the cap name stays as is. Caps keep their own prefix, because the
/// direct `HostCap::call()` path has no wrapper to add the name.
pub fn strip_cap_prefix<'a>(cap: &str, message: &'a str) -> &'a str {
    message
        .strip_prefix(cap)
        .and_then(|rest| rest.strip_prefix(": ").or_else(|| rest.strip_prefix(' ')))
        .unwrap_or(message)
}

impl VmError {
    /// Build a [`VmError::CapFailed`] from a host cap's error `message`, with
    /// the cap's own leading name stripped (see [`strip_cap_prefix`]). Every
    /// engine builds `CapFailed` through this so the rule lives in one place.
    pub fn cap_failed(cap: impl Into<String>, message: impl AsRef<str>) -> Self {
        let cap = cap.into();
        let message = strip_cap_prefix(&cap, message.as_ref()).to_string();
        VmError::CapFailed { cap, message }
    }

    /// Build a [`VmError::CapTimedOut`] from a cap's own `timeout_ms` firing,
    /// with the cap's leading name stripped from `message` as for
    /// [`VmError::cap_failed`], so all engines show the same text.
    pub fn cap_timed_out(
        cap: impl Into<String>,
        timeout_ms: u64,
        message: impl AsRef<str>,
    ) -> Self {
        let cap = cap.into();
        let message = strip_cap_prefix(&cap, message.as_ref()).to_string();
        VmError::CapTimedOut {
            cap,
            timeout_ms,
            message,
        }
    }

    /// Build a [`VmError::CapNetwork`] from a cap's transport failure, with
    /// the cap's leading name stripped from `message` as for
    /// [`VmError::cap_failed`].
    pub fn cap_network(cap: impl Into<String>, message: impl AsRef<str>) -> Self {
        let cap = cap.into();
        let message = strip_cap_prefix(&cap, message.as_ref()).to_string();
        VmError::CapNetwork { cap, message }
    }

    /// Whether a `try` frame may catch this fault (CRUSH-369). A catchable
    /// fault raised while a `try` handler is active in the current task
    /// unwinds to that handler as a caught `Value::Error` (see
    /// [`raise_fault_to_handler`]) instead of aborting the run.
    ///
    /// The classification, fault site by fault site:
    ///
    /// **Catchable — program-level faults a program can plausibly report and
    /// recover from:**
    /// - `ArrayBounds` / `BadIndex` — index or slice out of range (`a[99]`),
    ///   a non-int index;
    /// - `DivByZero` / `ArithmeticOverflow` — `/`, `%`, `<<`, negation;
    /// - `TypeError` — an operand of the wrong type at run time;
    /// - `NotCallable` / `FuncArity` / `ApplyArgsType` — calling a non-function
    ///   or a function with the wrong argument count;
    /// - `CapArity` — a registered capability was given the wrong argument
    ///   count (a program bug, like `FuncArity`);
    /// - `CapTimedOut` — a granted capability's own `timeout_ms` option fired
    ///   (`tcp.recv`, `tcp.accept`, `net.*`). A timeout is not a refusal
    ///   (#464, captain's ruling on #507/#508): the handler binds
    ///   `<cap>: timed out after N ms` and the program can retry;
    /// - `CapNetwork` — the network itself failed under a granted capability
    ///   (refused, reset, DNS, TLS; #808). The handler binds `<cap>: <cause>`;
    /// - `Io` — a capability's I/O failed;
    /// - `Parallel` — a `parallel_map` worker or item failed (#175) with a
    ///   fault that is itself catchable (`ParallelFatal` is the rest);
    /// - `PrintFunc` — printing a function value in a language-styled printer.
    ///
    /// **Fatal — still aborts the run even inside `try`:**
    /// - the quotas (`StackQuota`, `StepQuota`, `OutputQuota`,
    ///   `WallTimeQuota`, `CallDepthQuota`) — the sandbox's own limits, not
    ///   the program's;
    /// - `UnknownCap` / `CapDenied` / `CapNotDeclared` — capability-security
    ///   decisions (an ungranted or undeclared name);
    /// - `CapFailed` — a **registered, granted** capability ran and refused
    ///   or failed (`fs.read` of a missing file, an fs-sandbox refusal, a bad
    ///   option). Ruling 5 (#427, #464): a capability or sandbox refusal is
    ///   fatal, like `CapDenied`, and is never swallowed by `try`. This
    ///   reverses #369, which made `CapFailed` catchable; a program that must
    ///   survive a missing file checks first (`fs.exists`);
    /// - `CapTimeout` — a capability ran past the VM's wall budget
    ///   (`max_wall_time_ms`): the sandbox's limit, like the quotas;
    /// - `ParallelFatal` — any fatal fault from inside a `parallel_map` item;
    /// - `Exit` — a deliberate `sys.exit(code)` must end the run: a CLI's
    ///   own exit status is not trappable;
    /// - broken VM/bytecode state (`StackUnderflow`, `UnknownOpcode`,
    ///   `TruncatedInstruction`, `ConstOutOfRange`, `UninitSlot`, `BadJump`,
    ///   `UnknownFunction`, `Unsupported`) — a compiler or VM bug, not a
    ///   program fault;
    /// - `Uncaught` — a `THROW` that found no handler at the throw site
    ///   (a catch block rethrowing to no outer handler aborts);
    /// - `LangRuntimeError` — a polyglot block's failure is fatal by the #312
    ///   contract (its partial output is dropped); guest exceptions are the
    ///   guest's own to catch;
    /// - `Cosm` — COSM kind-table failures stay fatal (CRUSH-zorro-43's
    ///   own design).
    pub fn is_catchable(&self) -> bool {
        matches!(
            self,
            VmError::Io(_)
                | VmError::Parallel(_)
                | VmError::NotCallable(_)
                | VmError::FuncArity { .. }
                | VmError::ApplyArgsType(_)
                | VmError::PrintFunc(_)
                | VmError::TypeError { .. }
                | VmError::ArrayBounds { .. }
                | VmError::BadIndex(_)
                | VmError::DivByZero
                | VmError::VectorOp { .. }
                | VmError::ArithmeticOverflow
                | VmError::CapArity { .. }
                | VmError::CapTimedOut { .. }
                | VmError::CapNetwork { .. }
        )
    }
}

/// Distinguishes the two ways an `EXEC_LANG` polyglot block can fail at
/// runtime (CRUSH-20). Both surface as `VmError::LangRuntimeError` — the
/// ticket's own guidance was to extend that variant rather than invent a
/// parallel error type, since both are "the polyglot block didn't complete
/// successfully," just at different stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LangFailurePhase {
    /// The guest program actually ran (in a real or sandboxed interpreter)
    /// and exited non-zero on its own — a bug in the guest's own code.
    GuestException,
    /// The guest ran and exited successfully, but a declared output came
    /// back as a value the Crush value model cannot hold (JS `undefined` or
    /// a function, a Python set or custom object, …), so the block could not
    /// hand its output back (#646). Still a polyglot-block failure — not a
    /// missing capability, which is what `UnknownCap` means.
    OutputMarshalling,
    /// The buckets-sandboxed provisioning/spawn step (CRUSH-20's 4th
    /// execution path) failed before the guest program ever started:
    /// dependency resolution/fetch failed (network, unknown package,
    /// resolve deadline, a rejected dep spec such as scoped npm — see
    /// `bucket_exec::validate_deps`), or the sandboxed command itself could
    /// not be built or spawned. Not the guest's fault.
    SandboxSetup,
}

impl std::fmt::Display for LangFailurePhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LangFailurePhase::GuestException => write!(f, "raised a runtime error"),
            LangFailurePhase::OutputMarshalling => write!(f, "could not hand back its output"),
            LangFailurePhase::SandboxSetup => write!(f, "sandbox setup failed"),
        }
    }
}

/// A function used as a value (CRUSH-251): a program function plus the values
/// its lambda captured. Called with `CALL_VALUE`; made by `MAKE_CLOSURE`.
#[derive(Debug)]
pub struct FuncValue {
    /// The program function to call (`fib`, `__lambda_3_h`).
    pub name: String,
    /// The arity callers see (the function's parameters minus `captured`).
    pub arity: u8,
    /// Captured values, passed ahead of the call's arguments (empty until
    /// captures land in CRUSH-251 step 3).
    pub captured: Vec<Value>,
}

impl FuncValue {
    /// The name users see: `h` for `__lambda_3_h`, `lambda` for `__lambda_3`.
    pub fn display_name(&self) -> &str {
        match self.name.strip_prefix("__lambda_") {
            Some(rest) => match rest.split_once('_') {
                Some((_, hint)) => hint,
                None => "lambda",
            },
            None => &self.name,
        }
    }
}

/// `CALL_VALUE`'s callee check: only a function value is callable, and only
/// with the arity it was made with.
pub fn callable(callee: &Value, argc: usize) -> Result<std::rc::Rc<FuncValue>, VmError> {
    match callee {
        Value::Func(f) if f.arity as usize == argc => Ok(f.clone()),
        Value::Func(f) => Err(VmError::FuncArity {
            function: f.display_name().to_string(),
            expected: f.arity as usize,
            got: argc,
        }),
        other => Err(VmError::NotCallable(other.type_name())),
    }
}

/// `CELL_GET` / `CELL_SET`'s operand check.
pub fn cell(v: &Value) -> Result<std::rc::Rc<std::cell::RefCell<Value>>, VmError> {
    match v {
        Value::Cell(c) => Ok(c.clone()),
        other => Err(VmError::TypeError {
            expected: "cell",
            got: other.type_name(),
        }),
    }
}

/// The first function value inside `v` (itself or any element), for the
/// language-styled printers, which reject them (`VmError::PrintFunc`).
pub fn find_func(v: &Value) -> Option<std::rc::Rc<FuncValue>> {
    match v {
        Value::Func(f) => Some(f.clone()),
        Value::Array(a) | Value::Vector(a) | Value::Set(a) => a.borrow().iter().find_map(find_func),
        Value::Tuple(t) => t.iter().find_map(find_func),
        Value::List(l) => l.borrow().iter().find_map(find_func),
        Value::Map(m) => m.borrow().values().find_map(find_func),
        Value::Record(r) => r.fields().iter().find_map(|(_, v)| find_func(v)),
        _ => None,
    }
}

/// `Err(PrintFunc)` if any of `args` holds a function value.
pub fn reject_func_print(args: &[Value]) -> Result<(), VmError> {
    match args.iter().find_map(find_func) {
        Some(f) => Err(VmError::PrintFunc(f.display_name().to_string())),
        None => Ok(()),
    }
}

/// Stack value — the types the CVM1 supports.
/// The storage behind `Value::Map`. Insertion-ordered, like Python dicts and
/// JS objects: iteration and printing follow the order keys were added
/// (`HashMap` gave arbitrary order, which `map_keys` papered over by sorting).
pub type MapStore = indexmap::IndexMap<String, Value>;

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// Shared array (reference semantics via Rc<RefCell<...>>).
    Array(std::rc::Rc<std::cell::RefCell<Vec<Value>>>),
    /// Fixed-length heterogeneous sequence
    Tuple(Vec<Value>),
    /// Shared list
    List(std::rc::Rc<std::cell::RefCell<std::collections::LinkedList<Value>>>),
    /// Shared vector
    Vector(std::rc::Rc<std::cell::RefCell<Vec<Value>>>),
    /// Shared set (using Vec for uniqueness since Value doesn't impl Hash)
    Set(std::rc::Rc<std::cell::RefCell<Vec<Value>>>),
    /// Shared string-keyed map (reference semantics via Rc<RefCell<...>>).
    Map(std::rc::Rc<std::cell::RefCell<MapStore>>),
    /// Error value (carries a message string).
    Error(String),
    /// Binary blob data.
    Bytes(Vec<u8>),
    /// Green thread handle — returned by spawn, consumed by await.
    Handle(u64),
    /// Foreign object handle — opaque reference to an external environment object.
    Foreign(u64),
    /// A function value (CRUSH-251).
    Func(std::rc::Rc<FuncValue>),
    /// A box for a variable that closures capture by reference (CRUSH-251):
    /// the variable's slot holds the cell; reads and writes go through
    /// `CELL_GET` / `CELL_SET`. Never visible to programs — a cell reaching a
    /// printer or an operator means an unboxing path was missed.
    Cell(std::rc::Rc<std::cell::RefCell<Value>>),
    /// An instance of a Kind (COSM K1.4, CRUSH-zorro-43): a struct value.
    /// Shared like a map; a `value(…)` Kind is copied by `COPY`.
    Record(std::rc::Rc<crate::cosm_rt::RecordValue>),
    /// A Kind used as a value: the receiver of a `bound_cls` method.
    Kind(std::rc::Rc<crate::cosm_rt::Kind>),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            // Cross-type numeric equality: `2 == 2.0` is `true`, matching
            // chroma's Python VM (Python's `2 == 2.0` is `True`). Bool is
            // deliberately NOT coerced here -- only Int<->Float. `Value`
            // does not implement `Eq`/`Hash` (see the `Set` variant's doc
            // comment: it uses a linear-scan `Vec` for uniqueness precisely
            // because `Value` isn't hash-keyed), so widening `PartialEq`
            // does not violate the Eq/Hash consistency contract anywhere in
            // this crate. The comparison is exact (`int_eq_float`), as
            // Python's `int == float` is: the int is never rounded to `f64`.
            (Value::Int(i), Value::Float(f)) | (Value::Float(f), Value::Int(i)) => {
                crate::value::int_eq_float(*i, *f)
            }
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => *a.borrow() == *b.borrow(),
            (Value::Tuple(a), Value::Tuple(b)) => a == b,
            (Value::List(a), Value::List(b)) => *a.borrow() == *b.borrow(),
            (Value::Vector(a), Value::Vector(b)) => *a.borrow() == *b.borrow(),
            (Value::Set(a), Value::Set(b)) => *a.borrow() == *b.borrow(),
            (Value::Map(a), Value::Map(b)) => *a.borrow() == *b.borrow(),
            (Value::Error(a), Value::Error(b)) => a == b,
            (Value::Bytes(a), Value::Bytes(b)) => a == b,
            (Value::Handle(a), Value::Handle(b)) => a == b,
            (Value::Foreign(a), Value::Foreign(b)) => a == b,
            (Value::Func(a), Value::Func(b)) => {
                a.name == b.name && a.arity == b.arity && a.captured == b.captured
            }
            // Two closures over the same variable share its cell.
            (Value::Cell(a), Value::Cell(b)) => std::rc::Rc::ptr_eq(a, b),
            (Value::Record(_), Value::Record(_) | Value::Map(_))
            | (Value::Map(_), Value::Record(_)) => crate::cosm_rt::record_eq(self, other),
            (Value::Kind(a), Value::Kind(b)) => a.name() == b.name(),
            _ => false,
        }
    }
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "str",
            Value::Array(_) => "array",
            Value::Tuple(_) => "tuple",
            Value::List(_) => "list",
            Value::Vector(_) => "vector",
            Value::Set(_) => "set",
            Value::Map(_) => "map",
            Value::Error(_) => "error",
            Value::Bytes(_) => "bytes",
            Value::Handle(_) => "handle",
            Value::Foreign(_) => "foreign",
            Value::Func(_) => "function",
            Value::Cell(_) => "cell",
            Value::Record(_) => "record",
            Value::Kind(_) => "kind",
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Array(a) => !a.borrow().is_empty(),
            Value::Tuple(t) => !t.is_empty(),
            Value::List(l) => !l.borrow().is_empty(),
            Value::Vector(v) => !v.borrow().is_empty(),
            Value::Set(s) => !s.borrow().is_empty(),
            Value::Map(m) => !m.borrow().is_empty(),
            Value::Error(_) => true,
            Value::Bytes(b) => !b.is_empty(),
            Value::Handle(_) => true,
            Value::Foreign(_) => true,
            Value::Func(_) => true,
            Value::Cell(_) => true,
            Value::Record(_) | Value::Kind(_) => true,
        }
    }

    pub(crate) fn as_text(&self) -> String {
        // **Single source of truth** lives on the `impl Display for Value`
        // below. Kept as a `pub(crate)` one-line delegation so internal
        // VM call sites (e.g. the green-thread `out_parts` formatter)
        // stay stable when the Display impl evolves. Edit the Display
        // block; do NOT reintroduce the 30-line match body here.
        self.to_string()
    }

    pub(crate) fn is_numeric(&self) -> bool {
        matches!(self, Value::Int(_) | Value::Float(_))
    }
}

/// Canonical text rendering — the **single source of truth** for how
/// every CVM1 value surfaces as a string. Used by `io.print`,
/// `str.concat`, `conv.to_str`, `str.format`, `str.join`, all `path.*`
/// caps, the host's `caps::value_as_text`, and the VM's own internals.
///
/// Properties worth preserving when editing:
///
/// - `Value::Null` renders as the literal four-char `"null"` (matches
///   Python/JSON/JS repr and what `io.print` has always emitted). The
///   earlier pre-reconciliation behavior of `"".to_string()` was a bug
///   that the `crush-lang-sdk` E2E test caught empirically.
/// - `Value::Str(s)` emits `s` verbatim with no quoting — `io.print`'s
///   rendering is intentionally not JSON-style, so substring equality
///   on a printed value `"hello"` finds the literal `hello`, not
///   `"hello"` (with quotes). The `crush-lang-sdk` integration
///   `codebase_definition_surfaces_errors_weighted...` test pins this.
/// - `Value::Int(n)` and `Value::Bool(b)` emit Rust's `Display` for
///   the inner primitive — bare digits, `true`/`false`.
/// - `Value::Float(f)` emits `f64`'s `Display` **unless** `f` has no
///   fractional part, in which case it gets a `.0` suffix (e.g.
///   `3.0` not `3`) so integer and float values round-trip with
///   distinguishable representations.
/// - `Value::Error(e)` / `Value::Bytes(b)` / `Value::Handle(h)`
///   emit tagged prefixes (`error(...)`, `<N bytes>`, `<handle N>`)
///   so consumers can see the variant without a separate `type_of`
///   probe.
impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Null => f.write_str("null"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(v) => f.write_str(&crate::float_text::crush_float_to_text(*v)),
            Value::Str(s) => f.write_str(s),
            Value::Array(a) => {
                // `Rc<RefCell<...>>` reference semantics means a single
                // borrow is enough — no risk of conflicting borrows.
                let inner: Vec<String> = a.borrow().iter().map(|v| v.to_string()).collect();
                write!(f, "[{}]", inner.join(", "))
            }
            Value::Tuple(t) => {
                let inner: Vec<String> = t.iter().map(|v| v.to_string()).collect();
                write!(f, "({})", inner.join(", "))
            }
            Value::List(l) => {
                let inner: Vec<String> = l.borrow().iter().map(|v| v.to_string()).collect();
                write!(f, "List[{}]", inner.join(", "))
            }
            Value::Vector(v) => {
                let inner: Vec<String> = v.borrow().iter().map(|v| v.to_string()).collect();
                write!(f, "Vector[{}]", inner.join(", "))
            }
            Value::Set(s) => {
                let inner: Vec<String> = s.borrow().iter().map(|v| v.to_string()).collect();
                write!(f, "Set{{{}}}", inner.join(", "))
            }
            Value::Map(m) => {
                let inner: Vec<String> = m
                    .borrow()
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v))
                    .collect();
                write!(f, "{{{}}}", inner.join(", "))
            }
            Value::Error(e) => write!(f, "error({e})"),
            Value::Bytes(b) => write!(f, "<{} bytes>", b.len()),
            Value::Handle(id) => write!(f, "<handle {id}>"),
            Value::Foreign(id) => write!(f, "<foreign {id}>"),
            Value::Func(func) => write!(f, "<fn {}>", func.display_name()),
            Value::Cell(_) => write!(f, "<cell>"),
            // Crush's struct print: the map the struct used to be.
            Value::Record(r) => {
                let inner: Vec<String> = r
                    .fields()
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect();
                write!(f, "{{{}}}", inner.join(", "))
            }
            Value::Kind(k) => write!(f, "<kind {}>", k.name()),
        }
    }
}

/// Canonical JSON / serde wire-format for CVM1 values — the **single
/// source of truth** for every consumer that wants a structured
/// `serde::Serialize` representation (json.stringify, json.stringify_pretty,
/// the `db` SQL binding layer, the `bus` message-payload layer, and any
/// future JSON-API surface).
///
/// Properties worth preserving when editing:
///
/// - `Value::Str(s)` is rendered **JSON-quoted** (with proper escape
///   sequences) on this path, intentionally divergent from the
///   `Display` impl's unquoted form. `io.print` uses `Display` and
///   produces bare tokens; `json.stringify` uses `Serialize` and
///   produces JSON strings. Drift between the two is **by design** —
///   the two formatters serve different consumers.
/// - `Value::Float(f)` with non-finite values (`NaN`, `±Inf`) is
///   lossily converted to `0` because `serde_json` does not allow
///   non-finite floats. Pre-existing call sites in `util::value_to_json`
///   (now removed) handled this via `Number::from_f64(...).unwrap_or(0)`.
/// - Opaque variants (`Value::Error`, `Value::Bytes`, `Value::Handle`)
///   are serialised as **string-wrapped tagged forms** matching their
///   `Display` shape verbatim: `"error(msg)"`, `"<N bytes>"`, `"<handle N>"`.
///   This is the lockstep-with-Display contract — any future drift
///   in the tagged-prefix texts must update BOTH `impl Display` and
///   `impl Serialize`.
/// - `Value::Array` and `Value::Map` recurse through the `Serialize`
///   trait (via the inner `Vec<Value>` / `HashMap<String, Value>`),
///   so nested values fold through this impl naturally without
///   allocating intermediate `serde_json::Value` trees.
impl serde::Serialize for Value {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        match self {
            Value::Null => serializer.serialize_unit(),
            Value::Bool(b) => serializer.serialize_bool(*b),
            Value::Int(i) => serializer.serialize_i64(*i),
            Value::Float(f) => {
                if f.is_finite() {
                    serializer.serialize_f64(*f)
                } else {
                    // serde_json::Number cannot represent NaN/Inf — the
                    // pre-existing util::value_to_json lossy default was
                    // `0`. Mirror it here for behavioural continuity.
                    serializer.serialize_i64(0)
                }
            }
            Value::Str(s) => serializer.serialize_str(s),
            Value::Array(a) => {
                // Recurse through `Vec<Value>` — every element runs
                // through this same impl, no manual nesting needed.
                a.borrow().serialize(serializer)
            }
            Value::Tuple(t) => t.serialize(serializer),
            Value::List(l) => {
                let vec: Vec<_> = l.borrow().iter().cloned().collect();
                vec.serialize(serializer)
            }
            Value::Vector(v) => v.borrow().serialize(serializer),
            Value::Set(s) => s.borrow().serialize(serializer),
            Value::Map(m) => {
                // `Rc<RefCell<HashMap<String, Value>>>` — single borrow
                // at serialise time. HashMap iteration order is
                // documented as unspecified by serde_json (objects
                // are unordered in JSON itself), so non-deterministic
                // key order is acceptable.
                let b = m.borrow();
                let mut map = serializer.serialize_map(Some(b.len()))?;
                for (k, v) in b.iter() {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
            Value::Error(e) => serializer.serialize_str(&format!("error({e})")),
            Value::Bytes(b) => serializer.serialize_str(&format!("<{} bytes>", b.len())),
            Value::Handle(id) => serializer.serialize_str(&format!("<handle {id}>")),
            Value::Foreign(id) => serializer.serialize_str(&format!("<foreign {id}>")),
            Value::Func(func) => serializer.serialize_str(&format!("<fn {}>", func.display_name())),
            Value::Cell(_) => serializer.serialize_str("<cell>"),
            Value::Record(r) => {
                let fields = r.fields();
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for (k, v) in &fields {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
            Value::Kind(k) => serializer.serialize_str(&format!("<kind {}>", k.name())),
        }
    }
}

/// Canonical JSON inverse — the **single source of truth** for unpacking
/// serde forms back into CVM1 values. Acts as the exact canonical inverse
/// of the `impl serde::Serialize for Value` above. Used by
/// `json.parse`, `db.query` row hydration, the `message_bus.recv`
/// inverse path, and any future JSON-input consumer.
///
/// Properties worth preserving when editing (mirrors the Serialize impl):
///
/// - **Tagged-form precedence in `visit_str` / `visit_string`**: strings
///   that carry opaque payloads are recognised by exact prefix/suffix
///   and routed to the typed variant. Order matters:
///   1. `"<handle N>"` (angle-bracket + `handle` literal) — exact prefix.
///   2. `"<N bytes>"` (angle-bracket + ` bytes>` suffix) — exact suffix.
///   3. `"error(msg)"` (literal prefix + literal suffix) — the
///      visitor slice `v[6..v.len() - 1]` strips ONE outer wrap on
///      each side; this is **NOT** a balanced-paren walk. Boundary
///      inputs like `error((foo)` parse to `Error("(foo")` (4 chars,
///      inner-most opening paren preserved) and `error(foo))` parse
///      to `Error("foo)")` (4 chars, one trailing close preserved)
///      — asymmetries caused by the exact prefix/suffix strip.
///      Pinned CI-side at
///      `crush-lang-sdk/src/stdlib.rs::tests::test_json_parse_tagged_forms`
///      fixtures 4 and 5.
///   4. Fallback: `Value::Str(content)` — no disambiguation.
///
///   Specifying `<handle ` BEFORE `<... bytes>` resolves the
///   `<handle N>` vs `<N bytes>` overlap cleanly, because the `handle `
///   literal token is more specific than the generic `<` prefix.
///
/// - **Bytes round-trip**: `visit_str("\"<N bytes>\"")` reconstructs
///   zero-filled `Vec<u8>` of length N (same caveat as the Display /
///   Serialize impls — actual byte contents are not preserved through
///   the JSON wire format). Pinned CI-side at
///   `crush-vm/src/tests.rs::test_json_parse_bytes_lossy_round_trip_inline`
///   (cap-layer mirror at
///   `crush-lang-sdk/src/stdlib.rs::tests::test_json_parse_tagged_forms::fixture 6`).
///
/// - **`visit_map` builds a `HashMap<String, Value>`** with String
///   keys; serde-json ONLY emits String keys for objects, so no
///   type-mismatch possible. **This is the implicit fix for the
///   pre-existing `stdlib::json_to_value` bug** that mapped any JSON
///   Object to `Value::Null` — the canonical Deserialize impl routes
///   objects to `Value::Map` correctly.
///
/// - **Floats receive `visit_f64``; serde-json rejects non-finite
///   (NaN/Inf) at parse time, so the inverse of the Serialize lossy
///   `NaN/Inf → 0` map is unreachable from a valid input.
///   Serialize-side emits finite floats; Deserialize-side accepts
///   finite floats. Round-trip identity holds.
///
/// - **`deserialize_any`**: uses visitor type-erasure so the JSON
///   deserializer chooses the right `visit_*` method per token. This
///   is the canonical serde pattern — relying on `deserialize_any`
///   means the visitor handles ALL inputs uniformly without per-format
///   branching.
impl<'de> serde::Deserialize<'de> for Value {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct ValueVisitor;

        impl<'de> serde::de::Visitor<'de> for ValueVisitor {
            type Value = Value;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                // Short hint — full enumeration lives in the
                // impl-level doc-comment above. Trim that redundancy
                // here so that serde error messages citing
                // `expecting()` stay readable when the deserializer
                // can't classify the input.
                formatter.write_str("any CVM1 value")
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Value::Null)
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(Value::Bool(v))
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(Value::Int(v))
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                // `serde_json` only emits `visit_u64` for positive
                // integers exceeding i64::MAX — guard against overflow.
                if v <= i64::MAX as u64 {
                    Ok(Value::Int(v as i64))
                } else {
                    // `E::custom(...)` is the canonical serde idiom
                    // (use the bound `E` rather than `serde::de::Error::custom(...)`
                    // which relies on Rust inferring `Self` — sometimes
                    // fragile across inference versions).
                    Err(E::custom(format!("Value: u64 {v} exceeds i64::MAX")))
                }
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(Value::Float(v))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                // Tagged-form disambiguation — order matters:
                //   1. `<handle N>` (most specific prefix)
                //   2. `<N bytes>`   (general `<...>` shape)
                //   3. `error(msg)`
                //   4. Str fallback
                if v.starts_with("<handle ") && v.ends_with('>') {
                    if let Ok(id) = v[8..v.len() - 1].parse::<u64>() {
                        return Ok(Value::Handle(id));
                    }
                } else if v.starts_with("<foreign ") && v.ends_with('>') {
                    if let Ok(id) = v[9..v.len() - 1].parse::<u64>() {
                        return Ok(Value::Foreign(id));
                    }
                } else if v.starts_with('<') && v.ends_with(" bytes>") {
                    if let Ok(n) = v[1..v.len() - 7].parse::<usize>() {
                        // Documented caveat: Display/Serialize also
                        // preserve only length; reconstructed is
                        // zero-filled.
                        return Ok(Value::Bytes(vec![0; n]));
                    }
                } else if v.starts_with("error(") && v.ends_with(')') {
                    return Ok(Value::Error(v[6..v.len() - 1].to_string()));
                }
                Ok(Value::Str(v.to_string()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                // Defer to visit_str so the tagged-form logic stays
                // in one place. serde_json calls visit_string for
                // owned strings; routing through visit_str keeps the
                // disambiguation precedence consistent.
                self.visit_str(&v)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut vec = Vec::new();
                while let Some(elem) = seq.next_element::<Value>()? {
                    vec.push(elem);
                }
                Ok(Value::new_array(vec))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut out = MapStore::new(); // document key order
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    out.insert(key, value);
                }
                Ok(Value::new_map(out))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

/// An active `try` block: where its handler starts, and the call depth and
/// operand-stack height to unwind to when a `THROW` reaches it. A throw from a
/// callee must run the handler in the frame that entered the `try`, not in the
/// callee's — otherwise the callee later returns into code that already ran
/// (CRUSH-126).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TryHandler {
    pub handler_ip: usize,
    pub call_depth: usize,
    pub stack_len: usize,
}

/// Raise a VM fault at the innermost active `try` handler (CRUSH-369): a
/// catchable fault ([`VmError::is_catchable`]) becomes a caught
/// `Value::Error` carrying the fault's message, and execution resumes at the
/// handler — exactly the unwind a `THROW` of that value would do, including
/// catching a fault raised in a callee at the caller's `try` (CRUSH-126).
///
/// One shared implementation so the scheduler and the PortableVm cannot drift
/// on which faults are catchable or how the unwind works — the same rule that
/// keeps `io_print`/`io_read` and the polyglot-capture contract one shared
/// source of truth.
///
/// `Ok(handler_ip)` — the fault was caught: the handler was popped, the call
/// stack and operand stack truncated to where `ENTER_TRY` ran, and the error
/// value pushed. The caller only sets the next IP to `handler_ip`.
///
/// `Err(err)` — the fault stays fatal: either the fault kind is not
/// catchable, or no handler was active (`err` is the original fault), or the
/// unwind would escape an inline-lowered polyglot block, which fails the
/// block (`err` is that `LangRuntimeError`, partial output dropped — #312).
pub fn raise_fault_to_handler<F>(
    err: VmError,
    try_stack: &mut Vec<TryHandler>,
    call_stack: &mut Vec<F>,
    stack: &mut Vec<Value>,
    captures: &mut Vec<crate::block_capture::OutputCapture>,
) -> Result<usize, VmError> {
    if !err.is_catchable() {
        return Err(err);
    }
    let handler_depth = try_stack.last().map(|h| h.call_depth);
    if let Some(block_failed) = crate::block_capture::escaping_throw(
        captures,
        handler_depth,
        &Value::Error(err.to_string()),
    ) {
        return Err(block_failed);
    }
    if let Some(handler) = try_stack.pop() {
        // Unwind to the frame and stack height that entered the try.
        call_stack.truncate(handler.call_depth);
        stack.truncate(handler.stack_len);
        stack.push(Value::Error(err.to_string()));
        return Ok(handler.handler_ip);
    }
    Err(err)
}

/// Deliver a scope-registered child's captured failure in the parent task
/// (#176): the nearest `try` handler catches it as `Value::Error(<text>)`;
/// with no handler the run fails with the child's original error. Returns
/// the handler ip to jump to, or `Err` when the run must fail. Shared by the
/// scheduler and PortableVm (one implementation, both engines call into it).
///
/// A child's `throw` is a [`VmError::Uncaught`], which
/// [`VmError::is_catchable`] excludes, so it cannot go through
/// [`raise_fault_to_handler`] — it is delivered like a `throw` instead
/// (same `escaping_throw` check for inline-lowered polyglot blocks, same
/// unwind). Catchable VM faults go through `raise_fault_to_handler`.
pub fn deliver_child_error<F>(
    try_stack: &mut Vec<TryHandler>,
    call_stack: &mut Vec<F>,
    stack: &mut Vec<Value>,
    captures: &mut Vec<crate::block_capture::OutputCapture>,
    err: VmError,
    thrown: Option<Value>,
) -> Result<usize, (VmError, Option<Value>)> {
    // The error path carries the original thrown value too, so it survives
    // any number of scope boundaries (the caller re-captures the pair).
    match err {
        VmError::Uncaught(text) => {
            // Keep the child's ORIGINAL thrown value when known; fall back to
            // the text form only if it was not captured.
            let value = thrown.unwrap_or_else(|| Value::Error(text.clone()));
            let handler_depth = try_stack.last().map(|h| h.call_depth);
            if let Some(block_failed) =
                crate::block_capture::escaping_throw(captures, handler_depth, &value)
            {
                return Err((block_failed, None));
            }
            if let Some(handler) = try_stack.pop() {
                call_stack.truncate(handler.call_depth);
                stack.truncate(handler.stack_len);
                stack.push(value);
                Ok(handler.handler_ip)
            } else {
                Err((VmError::Uncaught(text), Some(value)))
            }
        }
        err => raise_fault_to_handler(err, try_stack, call_stack, stack, captures)
            .map_err(|e| (e, None)),
    }
}

/// Why a green thread is currently parked in the scheduler.
pub enum WaitState {
    None,
    /// Parked in `AWAIT` waiting for green thread `id` to finish.
    Task(u64),
    /// Parked in `SCOPE_END`/`SCOPE_DRAIN` waiting for green thread `id`
    /// (the first unfinished child of the innermost scope frame) to finish
    /// (#176). Unlike [`WaitState::Task`], waking this wait pushes NOTHING:
    /// the scope op re-runs and collects the children's results itself.
    Scope(u64),
    /// Parked on a non-blocking host capability (`HostCap::start_async`).
    Cap {
        cap_name: String,
        #[cfg(feature = "transcript")]
        recorded_args: Vec<Value>,
        op: Box<dyn crate::host::PendingCapOp>,
        wake_at: Option<std::time::Instant>,
    },
}

impl WaitState {
    pub fn is_none(&self) -> bool {
        matches!(self, WaitState::None)
    }
}

/// One live `scope { ... }` frame on a task's runtime scope stack (#176).
/// `spawn` while this frame is innermost registers the child here, so tasks
/// spawned by helper functions or lambdas called from inside the scope are
/// joined by that scope. Frames are strictly nested: only the innermost
/// frame receives registrations.
#[derive(Debug)]
pub struct ScopeFrame {
    /// Child task handles in spawn order.
    pub children: Vec<u64>,
}

/// Per-thread execution state for the green-thread scheduler.
pub struct GreenThread {
    pub ip: usize,
    pub stack: Vec<Value>,
    pub call_stack: Vec<Frame>,
    pub try_stack: Vec<TryHandler>,
    pub steps: usize,
    pub done: bool,
    pub yielded: bool,
    pub wait: WaitState,
    pub return_value: Option<Value>,
    pub out_parts: Vec<String>,
    pub out_len: usize,
    /// Open `lang.capture_begin`s of inline-lowered polyglot blocks (#312).
    pub captures: Vec<crate::block_capture::OutputCapture>,
    /// Runtime scope stack for `scope { ... }` (#176): one frame per live
    /// scope on this task. A child task starts with an empty stack — its own
    /// spawns are its own, not its parent scope's.
    pub scope_stack: Vec<ScopeFrame>,
    /// True when this task was spawned while its spawner had a scope frame
    /// open (#176): its unhandled catchable faults are captured for the
    /// enclosing scope instead of aborting the run.
    pub in_scope: bool,
    /// A catchable fault this task died with, captured for its enclosing
    /// scope (#176). Taken (`.take()`) by the scope join that throws it, so
    /// it is delivered exactly once. A direct `await` on a failed child
    /// does NOT take it (it yields `Null`, as for any dead task); the scope
    /// join still throws it at exit. `None` for a task that finished
    /// normally (or whose failure was already delivered).
    pub error: Option<VmError>,
    /// The ORIGINAL value of an unhandled `throw` in this task, stashed by
    /// `THROW` just before it returns [`VmError::Uncaught`] (whose payload is
    /// only text). Taken when the fault is captured for the enclosing scope
    /// so the scope end rethrows the same value, not `Value::Error(text)`.
    pub last_thrown: Option<Value>,
    /// The original thrown value of the captured `error` (#176), when the
    /// child died by `throw`. Delivered, then cleared, by the scope join.
    pub error_value: Option<Value>,
}

impl GreenThread {
    pub fn new(ip: usize) -> Self {
        Self {
            ip,
            stack: Vec::new(),
            call_stack: vec![Frame {
                return_ip: None,
                memory: FrameSlots::new(),
                on_ret: RetValue::Keep,
            }],
            try_stack: Vec::new(),
            steps: 0,
            done: false,
            yielded: false,
            wait: WaitState::None,
            return_value: None,
            out_parts: Vec::new(),
            out_len: 0,
            captures: Vec::new(),
            scope_stack: Vec::new(),
            in_scope: false,
            error: None,
            last_thrown: None,
            error_value: None,
        }
    }

    /// Create a new green thread with pre-loaded arguments on the stack.
    pub fn with_args(ip: usize, args: Vec<Value>) -> Self {
        Self {
            ip,
            stack: args,
            call_stack: vec![Frame {
                return_ip: None,
                memory: FrameSlots::new(),
                on_ret: RetValue::Keep,
            }],
            try_stack: Vec::new(),
            steps: 0,
            done: false,
            yielded: false,
            wait: WaitState::None,
            return_value: None,
            out_parts: Vec::new(),
            out_len: 0,
            captures: Vec::new(),
            scope_stack: Vec::new(),
            in_scope: false,
            error: None,
            last_thrown: None,
            error_value: None,
        }
    }
}

impl Value {
    pub fn new_array(v: Vec<Value>) -> Self {
        crate::cycles::tracked(Value::Array(std::rc::Rc::new(std::cell::RefCell::new(v))))
    }

    pub fn new_tuple(v: Vec<Value>) -> Self {
        Value::Tuple(v)
    }

    pub fn new_list(v: Vec<Value>) -> Self {
        Value::list_from(v.into_iter().collect())
    }

    pub fn new_vector(v: Vec<Value>) -> Self {
        crate::cycles::tracked(Value::Vector(std::rc::Rc::new(std::cell::RefCell::new(v))))
    }

    pub fn new_set(v: Vec<Value>) -> Self {
        crate::cycles::tracked(Value::Set(std::rc::Rc::new(std::cell::RefCell::new(v))))
    }

    /// A list from an existing list.
    pub fn list_from(l: std::collections::LinkedList<Value>) -> Self {
        crate::cycles::tracked(Value::List(std::rc::Rc::new(std::cell::RefCell::new(l))))
    }

    /// A map from an existing map store, without rebuilding it.
    pub fn map_from(m: MapStore) -> Self {
        crate::cycles::tracked(Value::Map(std::rc::Rc::new(std::cell::RefCell::new(m))))
    }

    /// A function value.
    pub fn new_func(f: FuncValue) -> Self {
        crate::cycles::tracked(Value::Func(std::rc::Rc::new(f)))
    }

    /// A box for a captured variable.
    pub fn new_cell(v: Value) -> Self {
        crate::cycles::tracked(Value::Cell(std::rc::Rc::new(std::cell::RefCell::new(v))))
    }

    /// An instance of a Kind.
    pub fn new_record(r: crate::cosm_rt::RecordValue) -> Self {
        crate::cycles::tracked(Value::Record(std::rc::Rc::new(r)))
    }

    /// A map from any key/value pairs (kept in the order given).
    pub fn new_map(m: impl IntoIterator<Item = (String, Value)>) -> Self {
        Value::map_from(m.into_iter().collect())
    }
}

/// Execution resource limits.
#[derive(Debug, Clone)]
pub struct Quotas {
    /// Step budget. An instruction is one step; a host capability call also
    /// counts what it declares through [`HostCap::cost`](crate::HostCap::cost).
    pub max_steps: usize,
    pub max_stack: usize,
    pub max_output: usize,
    pub max_call_depth: usize,
    /// If set, further restricts the program's declared permissions.
    ///
    /// Entries are exact capability names (`fs.read`) or `prefix.*` patterns
    /// (`fs.*` covers `fs.read`/`fs.list`, not `fsx.read` and not `fs`
    /// itself). A bare `*` entry grants nothing unless [`allow_any_cap`] is
    /// set. Always test through [`Quotas::cap_allowed`], never `contains`.
    ///
    /// [`allow_any_cap`]: Quotas::allow_any_cap
    pub allowed_caps: Option<Vec<String>>,
    /// Explicit opt-in that lets a bare `*` entry in `allowed_caps` match
    /// every capability. Without it a `*` entry is inert.
    pub allow_any_cap: bool,
    /// Optional expiry per `allowed_caps` entry (keyed by the entry text). An
    /// entry whose instant has passed matches nothing.
    pub allowed_caps_expiry: Vec<(String, std::time::Instant)>,
    /// Wall-clock bound (milliseconds) for a single `EXEC_LANG` polyglot
    /// subprocess. `max_steps` bounds *instructions*, not real time — a
    /// capability that blocks on I/O (a hung `python3 -c`, a slow network
    /// call in a future capability) never executes another instruction to
    /// trip that quota, so it was previously unbounded. See
    /// `scheduler::run_with_wall_clock_limit` for the enforcement.
    ///
    /// `EXEC_LANG` enforces this by killing an OS subprocess at the deadline
    /// (see `scheduler::run_with_wall_clock_limit`) — true external
    /// preemption, possible because it owns a killable process.
    ///
    /// `CAP_CALL`'s generic `HostCap::call()` dispatch cannot be preempted
    /// the same way: `Value`'s `Rc<RefCell<...>>` fields aren't `Send`, so an
    /// arbitrary trait call can't safely be moved onto a watchdog thread
    /// without a much larger refactor (`Value` would need to become
    /// `Send`). Instead it is passed to `HostCap::call_with_deadline` so a
    /// capability that can legitimately block (network, provisioning)
    /// self-enforces this budget internally; a `HostCap` that never
    /// overrides `call_with_deadline` gets no bound at all (see CRUSH-19).
    pub max_wall_time_ms: u64,
}

impl Default for Quotas {
    fn default() -> Self {
        Self {
            max_steps: 1_000_000,
            max_stack: 4096,
            max_output: 1 << 20,
            max_call_depth: 256,
            allowed_caps: None,
            allow_any_cap: false,
            allowed_caps_expiry: Vec::new(),
            max_wall_time_ms: 30_000,
        }
    }
}

/// Parse a `--max-*` quota value from a CLI (#505): a non-negative integer,
/// or the word `unlimited` for no limit (`u64::MAX`). `0` is a zero budget,
/// not "no limit": the run is stopped at the first check (fail closed). Only
/// the explicit word lifts a limit.
pub fn parse_quota_u64(s: &str) -> Result<u64, String> {
    if s.eq_ignore_ascii_case("unlimited") {
        return Ok(u64::MAX);
    }
    s.parse::<u64>()
        .map_err(|_| format!("expected a non-negative integer or `unlimited`, got `{s}`"))
}

/// [`parse_quota_u64`] for `usize` quotas (`--max-steps`): `unlimited` is
/// `usize::MAX`.
pub fn parse_quota_usize(s: &str) -> Result<usize, String> {
    if s.eq_ignore_ascii_case("unlimited") {
        return Ok(usize::MAX);
    }
    s.parse::<usize>()
        .map_err(|_| format!("expected a non-negative integer or `unlimited`, got `{s}`"))
}

impl Quotas {
    /// Add an `allowed_caps` entry that stops matching at `until` (CRUSH-164).
    pub fn allow_cap_until(mut self, entry: impl Into<String>, until: std::time::Instant) -> Self {
        let entry = entry.into();
        self.allowed_caps
            .get_or_insert_with(Vec::new)
            .push(entry.clone());
        self.allowed_caps_expiry.push((entry, until));
        self
    }

    /// THE matcher for `allowed_caps` (CRUSH-164): every check site goes
    /// through here. A `None` allowlist permits everything. Exact names hit
    /// the same equality test as before; pattern and expiry work only runs
    /// for non-exact entries / when expiries are configured.
    pub fn cap_allowed(&self, cap: &str) -> bool {
        let Some(list) = &self.allowed_caps else {
            return true;
        };
        list.iter().any(|entry| self.entry_matches(entry, cap))
    }

    fn entry_matches(&self, entry: &str, cap: &str) -> bool {
        let hit = if entry == cap {
            true
        } else if entry == "*" {
            self.allow_any_cap
        } else if let Some(prefix) = entry.strip_suffix('*') {
            // `fs.*`: the dot stays in the prefix, so `fs` and `fsx.read` miss.
            prefix.ends_with('.') && cap.len() > prefix.len() && cap.starts_with(prefix)
        } else {
            false
        };
        if !hit || self.allowed_caps_expiry.is_empty() {
            return hit;
        }
        let now = std::time::Instant::now();
        !self
            .allowed_caps_expiry
            .iter()
            .any(|(e, until)| e == entry && now >= *until)
    }
}

/// Result of a successful run (no VmError).
#[derive(Debug, Default)]
pub struct VmResult {
    pub output: String,
    /// Everything the program wrote to stderr (`io.eprint`), in print order.
    /// Kept separate from `output` so a host can redirect the two streams
    /// independently (CRUSH-241).
    pub stderr: String,
    /// Steps used: instructions executed, plus the declared cost of the host
    /// capability calls among them ([`HostCap::cost`](crate::HostCap::cost)).
    pub steps: usize,
    pub halted: bool,
    pub stack: Vec<Value>,
    /// Value returned by the program's entry function, if it used `return`.
    /// HALT-based programs and older bytecode without a return value yield `None`.
    pub return_value: Option<Value>,
}

/// Dense-fast local variable storage for a VM call frame.
///
/// Slots `0..INLINE_SLOTS` live in a flat `Vec<Option<Value>>` so `LOAD` and
/// `STORE` compile to a bounds-checked array index with zero hashing. Higher
/// sparse slot numbers (e.g. hand-written `.casm` `STORE 65000`) fall back to
/// a lazy `HashMap<u16, Value>` without allocating a 65k-element table.
#[derive(Debug, Clone, Default)]
pub struct FrameSlots {
    inline: Vec<Option<Value>>,
    sparse: Option<HashMap<u16, Value>>,
}

impl FrameSlots {
    const INLINE_LIMIT: usize = 256;

    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn get(&self, slot: &u16) -> Option<&Value> {
        let idx = *slot as usize;
        if idx < Self::INLINE_LIMIT {
            self.inline.get(idx).and_then(|v| v.as_ref())
        } else {
            self.sparse.as_ref().and_then(|m| m.get(slot))
        }
    }

    #[inline]
    pub fn insert(&mut self, slot: u16, value: Value) {
        let idx = slot as usize;
        if idx < Self::INLINE_LIMIT {
            if idx >= self.inline.len() {
                self.inline.resize(idx + 1, None);
            }
            self.inline[idx] = Some(value);
        } else {
            self.sparse
                .get_or_insert_with(HashMap::new)
                .insert(slot, value);
        }
    }

    pub fn keys_sorted(&self) -> Vec<u16> {
        let mut out: Vec<u16> = self
            .inline
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.as_ref().map(|_| i as u16))
            .collect();
        if let Some(m) = &self.sparse {
            let mut extra: Vec<u16> = m.keys().copied().collect();
            extra.sort_unstable();
            out.extend(extra);
        }
        out
    }
}

pub struct Frame {
    pub return_ip: Option<usize>,
    pub memory: FrameSlots,
    /// What this frame's `RET` does with the callee's return value.
    /// Ordinary calls keep it (it is the call's result). An accessor
    /// call — run as an ordinary call on the same stack since the
    /// CRUSH-285 review — is a member operation wearing a call's
    /// clothes: a setter's value is dropped, an indexed write's is
    /// replaced by the record written.
    pub on_ret: RetValue,
}

/// What a frame's `RET` does with the callee's return value.
#[derive(Debug, Clone, Default)]
pub enum RetValue {
    /// The value is the operation's result (an ordinary call, a getter).
    #[default]
    Keep,
    /// Discard it (a setter: the write is the result).
    Drop,
    /// Discard it and leave this instead (an indexed write leaves the
    /// record).
    Replace(Value),
}

/// Run a program with the built-in portable capability registry only.
pub fn run(program: &Program, quotas: &Quotas) -> Result<VmResult, VmError> {
    run_with_caps(program, quotas, None)
}

/// Run a program with optional host-provided capabilities.
pub fn run_with_caps(
    program: &Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
) -> Result<VmResult, VmError> {
    crate::scheduler::run_scheduled(program, quotas, host_caps)
}

/// [`run_with_caps`], handing each piece of output to `sink` as soon as it is
/// printed (see [`crate::scheduler::run_scheduled_streaming`]).
pub fn run_with_caps_streaming(
    program: &Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    sink: &mut dyn FnMut(&str),
) -> Result<VmResult, VmError> {
    crate::scheduler::run_scheduled_streaming(program, quotas, host_caps, Some(sink))
}

/// [`run_with_caps_streaming`], with stderr as its own stream (CRUSH-241):
/// `out_sink` sees everything printed to stdout, `err_sink` everything
/// `io.eprint` wrote. Both are still accumulated in the returned
/// [`VmResult`].
pub fn run_with_caps_streaming_split(
    program: &Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    out_sink: &mut dyn FnMut(&str),
    err_sink: &mut dyn FnMut(&str),
) -> Result<VmResult, VmError> {
    crate::scheduler::run_scheduled_streaming_split(
        program,
        quotas,
        host_caps,
        Some(out_sink),
        Some(err_sink),
    )
}

/// Run a program using the optimized FastVM architecture with empty capabilities.
#[cfg(feature = "native-plugins")]
pub fn run_fastvm(
    casm_program: &casm::Program,
) -> Result<crate::fastvm::FastYield, crate::fastvm::FastError> {
    run_fastvm_with_caps(casm_program, vec![])
}

/// Run a program using the optimized FastVM architecture with specified capabilities.
#[cfg(feature = "native-plugins")]
pub fn run_fastvm_with_caps(
    casm_program: &casm::Program,
    capabilities: Vec<std::sync::Arc<dyn crate::fastvm::Capability>>,
) -> Result<crate::fastvm::FastYield, crate::fastvm::FastError> {
    use std::sync::Arc;
    let lowered = crate::fastvm::lower_program(casm_program)
        .map_err(|e| crate::fastvm::FastError::ExecutionError(e.to_string()))?;

    // Create dummy HAL for now (since host calls are stubbed)
    let hal = Arc::new(DummyHal {});

    let mut vm = crate::fastvm::FastVM::new(lowered, capabilities, hal);

    // Install a wall-clock guard (inheriting any stricter enclosing deadline),
    // covering `run_fastvm`, `run_fastvm_with_caps`, and `run_casm_json`.
    let _wall_guard = crate::wall::effective_deadline(Quotas::default().max_wall_time_ms)
        .map(|(deadline, limit_ms)| crate::wall::enter(deadline, limit_ms));

    // Give it a large budget to run to completion
    Ok(vm.run(1_000_000))
}

#[cfg(feature = "native-plugins")]
#[derive(Debug)]
struct DummyHal;
#[cfg(feature = "native-plugins")]
impl crate::fastvm::Hal for DummyHal {}

/// Deserialize CASM JSON bytes and execute via FastVM.
///
/// This is the entry point used by the `crush!` and `crush_file!` proc macros
/// from `crush-macros`. It takes pre-compiled CASM JSON bytes (embedded at
/// Rust compile time) and runs them through the FastVM hot path.
#[cfg(feature = "native-plugins")]
pub fn run_casm_json(
    json_bytes: &[u8],
) -> Result<crate::fastvm::FastYield, crate::fastvm::FastError> {
    let casm_program: casm::Program = serde_json::from_slice(json_bytes)
        .map_err(|e| crate::fastvm::FastError::ExecutionError(e.to_string()))?;
    run_fastvm(&casm_program)
}

// ── Convenience extractors for FastYield results ───────────────────────────

/// Extension trait providing ergonomic unwrap methods for Crush execution results.
///
/// Import this trait to call `.crush_unwrap_int()`, `.crush_unwrap_float()`, etc.
/// on `Result<FastYield, FastError>`:
///
/// ```ignore
/// use crush_vm::CrushResultExt;
/// let val: i64 = result.crush_unwrap_int();
/// ```
#[cfg(feature = "native-plugins")]
pub trait CrushResultExt {
    fn crush_unwrap_int(self) -> i64;
    fn crush_unwrap_float(self) -> f64;
    fn crush_unwrap_bool(self) -> bool;
    fn crush_unwrap_string(self) -> String;
    fn crush_is_null(&self) -> bool;
}

#[cfg(feature = "native-plugins")]
impl CrushResultExt for Result<crate::fastvm::FastYield, crate::fastvm::FastError> {
    fn crush_unwrap_int(self) -> i64 {
        match self.expect("Crush execution failed") {
            crate::fastvm::FastYield::Finished(Some(crate::RuntimeValue::Int(v))) => v,
            crate::fastvm::FastYield::Value(crate::RuntimeValue::Int(v)) => v,
            other => panic!("Expected Crush int, got {:?}", other),
        }
    }

    fn crush_unwrap_float(self) -> f64 {
        match self.expect("Crush execution failed") {
            crate::fastvm::FastYield::Finished(Some(crate::RuntimeValue::Float(v))) => v,
            crate::fastvm::FastYield::Value(crate::RuntimeValue::Float(v)) => v,
            other => panic!("Expected Crush float, got {:?}", other),
        }
    }

    fn crush_unwrap_bool(self) -> bool {
        match self.expect("Crush execution failed") {
            crate::fastvm::FastYield::Finished(Some(crate::RuntimeValue::Bool(v))) => v,
            crate::fastvm::FastYield::Value(crate::RuntimeValue::Bool(v)) => v,
            other => panic!("Expected Crush bool, got {:?}", other),
        }
    }

    fn crush_unwrap_string(self) -> String {
        match self.expect("Crush execution failed") {
            crate::fastvm::FastYield::Finished(Some(crate::RuntimeValue::String(v))) => v,
            crate::fastvm::FastYield::Value(crate::RuntimeValue::String(v)) => v,
            other => panic!("Expected Crush string, got {:?}", other),
        }
    }

    fn crush_is_null(&self) -> bool {
        matches!(
            self,
            Ok(crate::fastvm::FastYield::Finished(None))
                | Ok(crate::fastvm::FastYield::Finished(Some(
                    crate::RuntimeValue::Null
                )))
        )
    }
}

#[cfg(test)]
mod quota_parse_tests {
    use super::{parse_quota_u64, parse_quota_usize};

    #[test]
    fn quota_values_parse_and_only_the_word_lifts_a_limit() {
        assert_eq!(parse_quota_u64("30000"), Ok(30_000));
        assert_eq!(parse_quota_u64("0"), Ok(0));
        assert_eq!(parse_quota_u64("unlimited"), Ok(u64::MAX));
        assert_eq!(parse_quota_usize("Unlimited"), Ok(usize::MAX));
        assert!(parse_quota_u64("-1").is_err());
        assert!(
            parse_quota_usize("inf")
                .unwrap_err()
                .contains("`unlimited`")
        );
    }
}

#[cfg(test)]
mod cap_prefix_tests {
    use super::{VmError, strip_cap_prefix};

    #[test]
    fn strips_the_issue_examples() {
        assert_eq!(
            VmError::cap_failed(
                "tcp.recv",
                "tcp.recv: utf8: incomplete utf-8 byte sequence from index 16383"
            )
            .to_string(),
            "tcp.recv: utf8: incomplete utf-8 byte sequence from index 16383"
        );
        assert_eq!(
            VmError::cap_failed(
                "net.http_get",
                "net.http_get http://x.test/: timed out after 300 ms"
            )
            .to_string(),
            "net.http_get: http://x.test/: timed out after 300 ms"
        );
        assert_eq!(
            VmError::cap_failed("tcp.recv", "tcp.recv: timed out after 500 ms").to_string(),
            "tcp.recv: timed out after 500 ms"
        );
    }

    #[test]
    fn strips_colon_space_or_space() {
        assert_eq!(strip_cap_prefix("a.b", "a.b: oops"), "oops");
        assert_eq!(strip_cap_prefix("a.b", "a.b oops"), "oops");
    }

    #[test]
    fn a_longer_name_that_starts_with_the_cap_is_not_stripped() {
        assert_eq!(
            strip_cap_prefix("net.http", "net.http_get x: failed"),
            "net.http_get x: failed"
        );
        assert_eq!(strip_cap_prefix("a.b", "a.bc: oops"), "a.bc: oops");
    }

    #[test]
    fn strips_once_only() {
        assert_eq!(strip_cap_prefix("a.b", "a.b: a.b: oops"), "a.b: oops");
        assert_eq!(strip_cap_prefix("a.b", "a.b a.b oops"), "a.b oops");
    }

    #[test]
    fn a_message_that_is_just_the_cap_name_stays() {
        assert_eq!(strip_cap_prefix("a.b", "a.b"), "a.b");
    }

    #[test]
    fn matching_is_case_sensitive_and_leading_only() {
        assert_eq!(strip_cap_prefix("a.b", "A.B: oops"), "A.B: oops");
        assert_eq!(
            strip_cap_prefix("a.b", "while a.b: oops"),
            "while a.b: oops"
        );
        assert_eq!(strip_cap_prefix("a.b", "a.b:oops"), "a.b:oops");
    }

    #[test]
    fn a_message_without_the_prefix_is_untouched_and_kind_is_cap_failed() {
        let e = VmError::cap_failed("fs.read", "No such file");
        assert!(
            matches!(&e, VmError::CapFailed { cap, message } if cap == "fs.read" && message == "No such file")
        );
        assert_eq!(e.to_string(), "fs.read: No such file");
    }

    #[test]
    fn frame_slots_handles_dense_and_sparse_slots() {
        use super::{FrameSlots, Value};
        let mut slots = FrameSlots::new();
        assert!(slots.get(&0).is_none());
        slots.insert(3, Value::Int(30));
        slots.insert(0, Value::Int(10));
        slots.insert(60_000, Value::Int(99));
        assert_eq!(slots.get(&0), Some(&Value::Int(10)));
        assert_eq!(slots.get(&3), Some(&Value::Int(30)));
        assert_eq!(slots.get(&60_000), Some(&Value::Int(99)));
        assert_eq!(slots.keys_sorted(), vec![0, 3, 60_000]);
    }
}

/// Drop `values`, the cycle collector's garbage. A container that is about
/// to be freed (nothing else holds it) has its contents moved onto a work
/// list first; a shared container just loses one reference.
pub fn drop_values(values: Vec<Value>) {
    use std::rc::Rc;
    let mut work = values;
    while let Some(v) = work.pop() {
        match v {
            Value::Array(a) | Value::Vector(a) | Value::Set(a) => {
                if let Ok(cell) = Rc::try_unwrap(a) {
                    work.extend(cell.into_inner());
                }
            }
            Value::List(l) => {
                if let Ok(cell) = Rc::try_unwrap(l) {
                    work.extend(cell.into_inner());
                }
            }
            Value::Map(m) => {
                if let Ok(cell) = Rc::try_unwrap(m) {
                    work.extend(cell.into_inner().into_values());
                }
            }
            Value::Cell(c) => {
                if let Ok(cell) = Rc::try_unwrap(c) {
                    work.push(cell.into_inner());
                }
            }
            Value::Func(f) => {
                if let Ok(f) = Rc::try_unwrap(f) {
                    work.extend(f.captured);
                }
            }
            Value::Record(r) => {
                if let Ok(r) = Rc::try_unwrap(r) {
                    r.gc_clear(&mut work);
                }
            }
            Value::Tuple(t) => work.extend(t),
            other => drop(other),
        }
    }
}
