// The PyO3 bindings that used to live here (`mod python`, behind a `python`
// feature) moved to the `crush-vm-py` crate — gating them here forced this
// crate to be a cdylib, which broke `cargo test --workspace`. See the `[lib]`
// note in Cargo.toml and crates/crush-vm-py/README.md.

// CRUSH-20: the 4th, buckets-sandboxed EXEC_LANG execution path.
#[cfg(feature = "sandboxed-polyglot")]
mod bucket_exec;
#[cfg(all(feature = "zandbox-polyglot", target_os = "linux"))]
pub mod zandbox_exec;
#[cfg(all(feature = "zandbox-polyglot", not(target_os = "linux")))]
compile_error!("the `zandbox-polyglot` feature needs Linux (zandbox is Linux only)");

#[cfg(test)]
mod tests;

pub mod memory;
// FastVM bakes ai_optimizer::VmOptimizer into its state unconditionally —
// same gate as ai_optimizer. Neither needs native code any more (ort was
// removed, CRUSH-256); ungating them for wasm/no-default builds is a follow-up.
pub mod ai_args;
pub mod arithmetic;
pub mod assembler;
pub mod block_capture;
pub mod bytecode;
pub mod cap_inference;
pub mod caps;
pub mod cosm_gate;
pub mod cosm_rt;
pub mod debug;
pub mod dom_args;
#[cfg(feature = "native-plugins")]
pub mod fastvm;
pub mod float_text;
pub mod float_text_core;
pub mod host;
pub mod io_print;
pub mod io_read;
pub mod js_core;
pub mod js_ops;
pub mod lang_exec;
pub mod make_range;
pub mod map_ops;
pub mod marshal;
pub mod num_text;
pub mod parallel;
pub mod portable_vm;
pub mod receiver_builtins;
pub mod rust_debug;
pub mod rust_debug_core;
pub mod rust_methods;
pub mod rust_methods_core;
pub mod scheduler;
pub mod seq;
pub mod str_len;
pub mod value;
pub mod wall;
// CRUSH-165: hash-chained execution transcript (scheduler VM + PortableVm).
#[cfg(feature = "transcript")]
pub mod transcript;
pub mod vm;

pub use assembler::{AssemblyError, assemble, disassemble};
pub use bytecode::Program;
pub use cap_inference::capabilities_used;
pub use caps::{CapabilitySpec, capabilities, is_privileged as cap_is_privileged};
pub use debug::{
    DebugStop, DebugVisibility, FrameSnapshot, Redactor, StepMode, ValueView, WatchId, WatchScope,
};
pub use host::{
    HostCap, HostCapPoll, HostCapSpec, HostCaps, PendingCapOp, PendingPoll, polyglot_gate,
};
pub use io_read::InputSource;
pub use lang_exec::{
    PolyglotError, PolyglotExecutor, PolyglotRequest, SubprocessExecutor, polyglot_executor_fn,
};
pub use portable_vm::{Frame, LangExecutor, PortableVm, VmYield, value_to_text};
#[cfg(feature = "transcript")]
pub use scheduler::run_scheduled_with_transcript;
pub use scheduler::{polyglot_gate_name, resolve_lang_binary};
#[cfg(feature = "transcript")]
pub use transcript::{TRANSCRIPT_VERSION, Transcript, TranscriptDigest};
pub use vm::{
    LangFailurePhase, Quotas, VmError, VmResult, parse_quota_u64, parse_quota_usize, run,
    run_with_caps,
};

/// Whether this build runs `@lang[deps]` blocks in a buckets-provisioned bwrap
/// sandbox (cargo feature `sandboxed-polyglot`). Lets host tooling report it.
pub const SANDBOXED_POLYGLOT: bool = cfg!(feature = "sandboxed-polyglot");

/// Whether this build contains `@lang` blocks with zandbox by default (cargo
/// feature `zandbox-polyglot`, CRUSH-696).
pub const ZANDBOX_POLYGLOT: bool = cfg!(feature = "zandbox-polyglot");

#[cfg(feature = "native-plugins")]
pub use vm::{CrushResultExt, run_casm_json, run_fastvm, run_fastvm_with_caps};

pub use memory::{Arena, Object};
pub use value::RuntimeValue;

#[cfg(feature = "native-plugins")]
pub mod ai_optimizer;
#[cfg(feature = "native-plugins")]
pub mod plugin;
// cargo_cap needs a real `cargo` binary to spawn (std::process::Command) —
// no wasm32 story either way, folded into the same native-only gate.
#[cfg(feature = "native-plugins")]
pub mod cargo_cap;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("bad magic — not a CVM1 program")]
    BadMagic,
    #[error("unsupported CVM1 version: {0}")]
    UnsupportedVersion(u8),
    #[error("truncated blob")]
    Truncated,
    #[error("malformed manifest: {0}")]
    BadManifest(String),
    /// The version-3 kind-table section (COSM K1.3) is malformed.
    #[error("malformed kind table: {0}")]
    BadKindTable(String),
    /// The code section holds a byte that isn't an opcode of this
    /// format version (found while validating at load).
    #[error("unknown opcode {0:#04x} at code offset {1}")]
    UnknownOpcode(u8, usize),
}
