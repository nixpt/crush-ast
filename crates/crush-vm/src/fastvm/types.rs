//! Type definitions for FastVM execution.

use crate::value::RuntimeValue;
use std::collections::HashMap;

/// Sentinel return_pc value for the root frame pushed at VM startup.
///
/// When `Return` pops a frame with `return_pc == ROOT_FRAME_PC`, it knows
/// the call stack is exhausted and treats the return as "return from main" —
/// popping the value stack and yielding `Finished(result)`.
///
/// This root frame ensures that top-level `EnterTry` instructions have a
/// frame on which to register handlers, making FastVM's exception handling
/// consistent with the JIT backend.
pub const ROOT_FRAME_PC: usize = usize::MAX;

/// What a local slot holds until its first store (CRUSH-zorro-55).
///
/// Locals are one flat `Vec<RuntimeValue>`: a frame's slots start at its
/// `locals_base`, a store past the end pads the gap, and a return truncates
/// the frame away. A slot past the end is unassigned by construction; a
/// padded one holds this sentinel rather than `Null`, so `LoadLocalChecked`
/// can tell it from a stored `null`. No real arena index can be `usize::MAX`
/// (an arena that large can't be allocated), so the value can't collide; and
/// it never leaves its slot, because only a checked load reads a slot that
/// may hold it, and that load fails instead. (The collector's
/// `Arena::trace` ignores the out-of-range root.)
///
/// A sentinel in the value vector, rather than a parallel "assigned" bitset
/// or a new `RuntimeValue` variant: it costs nothing on the store path (the
/// padding write already happens), adds no state to thread through
/// `execute_one`, frames or the collector, and keeps a non-value out of
/// `RuntimeValue`'s matches everywhere else.
pub const UNASSIGNED_LOCAL: RuntimeValue = RuntimeValue::Ref(usize::MAX);

/// Execution result from FastVM
#[derive(Debug, Clone, PartialEq)]
pub enum FastYield {
    /// Completed successfully with optional return value
    Finished(Option<RuntimeValue>),
    /// Voluntary yield (cooperative multitasking)
    Yielded,
    /// Execution budget exhausted
    BudgetExhausted,
    /// Runtime error
    Error(FastError),
    /// Request to the host environment (syscall)
    Request(HostRequest),
    /// Yield with a value (used in some phases)
    Value(RuntimeValue),
}

/// Request for external action
#[derive(Debug, Clone, PartialEq)]
pub enum HostRequest {
    CallHost {
        capsule_name: String,
        method_name: String,
        ic_id: [u8; 32],
        args: Vec<RuntimeValue>,
    },
    CallInterface {
        handle: RuntimeValue,
        method_name: String,
        args: Vec<RuntimeValue>,
    },
    ExecLang {
        lang: String,
        code: String,
        variables: HashMap<String, RuntimeValue>,
    },
    Spawn {
        func: String,
    },
    Restart {
        task_id: usize,
    },
    Watchdog {
        task_id: usize,
        deadline: u64,
        action: String,
    },
    Gc,
    ImportVar {
        name: String,
    },
    ExportVar {
        name: String,
        value: RuntimeValue,
    },
    Await {
        event_id: String,
    },
    AiQuery {
        args: serde_json::Value,
    },
    AiToolchain {
        args: serde_json::Value,
    },
    AiAgentDelegation {
        args: serde_json::Value,
    },
    AiLearningLoop {
        args: serde_json::Value,
    },
    AiContextAware {
        args: serde_json::Value,
    },
    AiSemanticMatch {
        args: serde_json::Value,
    },
    AiSynthesize {
        args: serde_json::Value,
    },
    AiGoalDeclaration {
        args: serde_json::Value,
    },
    AiProgressUpdate {
        args: serde_json::Value,
    },
    AiKnowledgeSharing {
        args: serde_json::Value,
    },
    // CRUSH-33 follow-up: `args` is intentionally DROPPED at the
    // `resolve_host_request` seam (mirror of `AiX` above) because the
    // DOM stub returns the same deterministic `{ok, kind, echo}`
    // shape as AI (see `dom_native::stub_map` in
    // `crates/crush-lang-sdk/src/dom_native.rs`) and does not yet
    // consume its args. Revisit once a real DOM backend (browser /
    // jsdom / webview) needs to thread args through the cap gate.
    DomQuery {
        args: serde_json::Value,
    },
    DomGet {
        args: serde_json::Value,
    },
    DomSet {
        args: serde_json::Value,
    },
    DomCreate {
        args: serde_json::Value,
    },
    DomRemove {
        args: serde_json::Value,
    },
    DomChild {
        args: serde_json::Value,
    },
    DomParent {
        args: serde_json::Value,
    },
    DomAttr {
        args: serde_json::Value,
    },
    DomText {
        args: serde_json::Value,
    },
    DomEvent {
        args: serde_json::Value,
    },
}

impl FastYield {
    pub fn is_err(&self) -> bool {
        matches!(self, FastYield::Error(_))
    }
}

/// Minimal error type for fast path
#[derive(Debug, Clone, PartialEq)]
pub enum FastError {
    StackUnderflow,
    InvalidLocal(u32),
    InvalidCapability(u32),
    InvalidFunction(u32),
    TypeMismatch,
    /// A typed type error with the CVM1 engines' wording (`VmError::TypeError`),
    /// for sites that know what they expected — e.g. indexing a non-container (#445).
    TypeError {
        expected: &'static str,
        got: &'static str,
    },
    /// An index out of range — `VmError::ArrayBounds`'s counterpart and wording (#445).
    ArrayBounds {
        index: i64,
        len: usize,
    },
    /// A non-Int array/string index — `VmError::BadIndex`'s counterpart and wording (#445).
    BadIndex(&'static str),
    DivisionByZero,
    ArithmeticOverflow,
    Unimplemented(String),
    InternalError(String),
    ExecutionError(String),
    ResourceLimitExceeded,
    /// A granted capability ran and failed: `VmError::CapFailed`'s counterpart
    /// and wording (`{cap}: {message}`, the cap's own leading name stripped).
    /// Fatal, never caught by `try` (ruling 5, #464).
    CapFailed {
        cap: String,
        message: String,
    },
    /// `VmError::CapNetwork`'s counterpart and wording. Catchable (#808).
    CapNetwork {
        cap: String,
        message: String,
    },
    /// A granted capability's own `timeout_ms` fired:
    /// `VmError::CapTimedOut`'s counterpart and wording. Catchable (#464).
    CapTimedOut {
        cap: String,
        timeout_ms: u64,
        message: String,
    },

    FunctionNotFound,
    InvalidSession,
    InvalidAgent,
}

impl std::fmt::Display for FastError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FastError::StackUnderflow => write!(f, "Stack underflow"),
            FastError::InvalidLocal(i) => write!(f, "Invalid local index: {}", i),
            FastError::InvalidCapability(i) => write!(f, "Invalid capability index: {}", i),
            FastError::InvalidFunction(i) => write!(f, "Invalid function index: {}", i),
            FastError::TypeMismatch => write!(f, "Type mismatch"),
            FastError::TypeError { expected, got } => {
                write!(f, "type error: expected {expected}, got {got}")
            }
            FastError::ArrayBounds { index, len } => {
                write!(f, "array index out of range: {index} (len {len})")
            }
            FastError::BadIndex(got) => write!(f, "array index must be int, got {got}"),
            FastError::DivisionByZero => write!(f, "Division by zero"),
            FastError::ArithmeticOverflow => write!(f, "Arithmetic overflow"),
            FastError::Unimplemented(msg) => write!(f, "Unimplemented: {}", msg),
            FastError::InternalError(msg) => write!(f, "Internal error: {}", msg),
            FastError::ExecutionError(msg) => write!(f, "Execution error: {}", msg),
            FastError::ResourceLimitExceeded => write!(f, "Resource limit exceeded"),
            FastError::CapFailed { cap, message } => write!(f, "{cap}: {message}"),
            FastError::CapTimedOut { cap, message, .. } => write!(f, "{cap}: {message}"),
            FastError::CapNetwork { cap, message } => write!(f, "{cap}: {message}"),
            FastError::FunctionNotFound => write!(f, "Function not found"),
            FastError::InvalidSession => write!(f, "Invalid session"),
            FastError::InvalidAgent => write!(f, "Invalid agent"),
        }
    }
}

/// Call frame for the fast VM
#[derive(Debug, Clone)]
pub struct FastFrame {
    pub return_pc: usize,
    pub locals_base: usize, // Start index in locals vec
    #[allow(dead_code)]
    pub locals_count: usize, // Number of locals in this frame
    /// Active try handlers, innermost last: the handler PC and the operand
    /// stack height at `EnterTry`, which a caught throw or fault restores
    /// (CRUSH-369; CVM1's `TryHandler::stack_len`).
    pub handlers: Vec<(usize, usize)>,
}
