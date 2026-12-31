//! Host capability extension point for crush-vm.
//!
//! The built-in capability registry in [`crate::caps`] only contains portable
//! operations (I/O and string ops). Hosts that embed crush-vm can register
//! additional capabilities here without forking the VM.

use std::collections::HashMap;
use std::sync::Arc;

use crate::host_cost::HostCapCost;
use crate::lang_exec::PolyglotExecutor;
use crate::vm::Value;

/// Metadata describing a host-provided capability.
#[derive(Debug, Clone)]
pub struct HostCapSpec {
    pub name: String,
    /// Fixed argument count, or `None` if variadic.
    pub argc: Option<usize>,
    /// Does the capability push a result onto the stack?
    pub returns: bool,
}

/// Error from [`HostCap::call_with_deadline`] — distinguishes "self-enforced
/// wall-clock timeout" from an ordinary capability failure so `dispatch_cap`
/// can map it to `VmError::CapTimeout` instead of `VmError::CapDenied`.
///
/// It is also a `std::error::Error`, so a FastVM capability (which returns
/// `anyhow::Result`) can raise [`HostCapError::TimedOut`] and FastVM finds it
/// by downcasting (#464).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCapError {
    /// An ordinary failure message (same shape `call()` has always returned).
    /// The VM raises it as the fatal `VmError::CapFailed` (ruling 5).
    Message(String),
    /// The capability self-enforced `deadline_ms` from
    /// [`HostCap::call_with_deadline`] and gave up before completing: the
    /// VM's wall budget ran out. Fatal `VmError::CapTimeout`.
    Timeout,
    /// The call's own `timeout_ms` option fired (`tcp.recv(c, {timeout_ms})`,
    /// `net.http_get(url, {timeout_ms})`) before the VM's wall budget did.
    /// Not a refusal: the VM raises the catchable `VmError::CapTimedOut`
    /// (#464, captain's ruling on #507/#508). `message` is the cap's own text
    /// (`tcp.recv: timed out after 150 ms`), cap prefix included.
    TimedOut { timeout_ms: u64, message: String },
    /// The network itself failed: connection refused or reset, broken pipe,
    /// host unreachable, DNS resolution or TLS handshake (#808). Not a
    /// refusal: the VM raises the catchable `VmError::CapNetwork`. A missing
    /// grant, a sandbox denial or a bad argument must stay
    /// [`Message`](Self::Message). `message` is the cap's own text, cap prefix
    /// included.
    Network { message: String },
    /// The program asked to stop with this exit status (`sys.exit`). Not a
    /// failure: the VM ends the run with [`VmError::Exit`](crate::VmError::Exit)
    /// and the host decides what the status means (a CLI exits with it).
    Exit(i32),
}

impl std::fmt::Display for HostCapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostCapError::Message(m)
            | HostCapError::Network { message: m }
            | HostCapError::TimedOut { message: m, .. } => f.write_str(m),
            HostCapError::Timeout => f.write_str("timed out"),
            HostCapError::Exit(code) => write!(f, "exit({code})"),
        }
    }
}

impl std::error::Error for HostCapError {}

impl From<String> for HostCapError {
    fn from(msg: String) -> Self {
        HostCapError::Message(msg)
    }
}

/// Outcome of polling an in-flight non-blocking host capability.
pub enum PendingPoll {
    /// Operation finished (successfully or with an error/timeout).
    Ready(Result<Option<Value>, HostCapError>),
    /// Still waiting; scheduler may park until `wake_at` (if provided) before
    /// polling again.
    Pending { wake_at: Option<std::time::Instant> },
}

/// An in-flight non-blocking capability operation owned by a parked green thread.
///
/// Lives on the scheduler's OS thread alongside the `GreenThread`, so it does
/// not need to be `Send` and may return any [`Value`].
pub trait PendingCapOp {
    fn poll(&mut self) -> PendingPoll;
}

/// Result of [`HostCap::start_async`].
pub enum HostCapPoll {
    /// Completed synchronously.
    Ready(Result<Option<Value>, HostCapError>),
    /// Parked; the green thread yields so other tasks can run while waiting.
    Pending {
        op: Box<dyn PendingCapOp>,
        wake_at: Option<std::time::Instant>,
    },
}

/// Trait for host-provided capabilities.
pub trait HostCap: Send + Sync {
    /// Return this capability's metadata.
    fn spec(&self) -> HostCapSpec;

    /// Execute the capability with the given arguments.
    ///
    /// Returns `Ok(Some(value))` to push a result, `Ok(None)` for no result,
    /// or `Err(message)` to raise a VM error.
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String>;

    /// Like `call`, but the capability is told the wall-clock budget
    /// (milliseconds, from `Quotas::max_wall_time_ms`) it should self-enforce
    /// if it can legitimately block (network I/O, cold resource
    /// provisioning, ...).
    ///
    /// `CAP_CALL`'s generic dispatch cannot preempt an arbitrary
    /// `HostCap::call()` from the *outside*: `Value` carries
    /// `Rc<RefCell<...>>` fields that aren't `Send`, so the call can't
    /// safely be moved onto a watchdog thread and killed on timeout the way
    /// `EXEC_LANG`'s OS subprocess can (see
    /// `scheduler::run_with_wall_clock_limit`). Bounding is therefore
    /// cooperative: a `HostCap` that can block overrides this method and
    /// enforces `deadline_ms` internally (e.g. a bucket-provisioning cap
    /// wrapping a subprocess reuses `run_with_wall_clock_limit`'s own
    /// poll-against-a-deadline shape). The default delegates straight to
    /// `call()` — existing capabilities that can't block need no change.
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        let _ = deadline_ms;
        self.call(args).map_err(HostCapError::Message)
    }

    /// Non-blocking entry point used by the green-thread scheduler.
    ///
    /// The default implementation delegates straight to
    /// [`call_with_deadline`](Self::call_with_deadline), so existing
    /// capabilities keep working unchanged. Capabilities that wait on timers
    /// or I/O override this to return [`HostCapPoll::Pending`] instead of
    /// blocking the OS thread.
    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        HostCapPoll::Ready(self.call_with_deadline(args, deadline_ms))
    }

    /// What the capability touches outside the VM, as `"<resource>/<action>"`
    /// labels (`"fs/read"`, `"env/read"`, `"time/sleep"`, `"net/http"`, …),
    /// so tooling — capability inference, audit, grant review — can ask
    /// without running it (CRUSH-155).
    ///
    /// `Some(&[])` declares a pure capability; the default `None` means the
    /// capability has not declared its effects, which a cautious caller should
    /// treat as "could touch anything". Purely informational: the VM never
    /// consults it to allow or refuse a call.
    fn effects(&self) -> Option<&'static [&'static str]> {
        None
    }

    /// What one call costs, in steps charged against `Quotas::max_steps` on
    /// top of `CAP_CALL`'s own (CRUSH-800): a fixed part, charged before the
    /// call runs, plus a rate for the size of its result. See
    /// [`crate::host_cost`].
    ///
    /// The default is [`HostCapCost::FREE`], so a capability that declares
    /// nothing costs one step, as it always has. The VM may ask more than once
    /// per call: return the same answer every time. A handler that wraps
    /// another must forward this, like [`effects`](Self::effects).
    fn cost(&self) -> HostCapCost {
        HostCapCost::FREE
    }
}

/// Registry of host-provided capabilities.
///
/// Cloning is cheap and shares the handler instances (CRUSH-157): a clone is
/// a snapshot of which capabilities are granted, not a copy of their state —
/// `ai_native.toolchain` dispatches its steps through one.
///
/// It also carries the embedder's optional [`PolyglotExecutor`] (CRUSH-271),
/// which a clone shares too.
#[derive(Default, Clone)]
pub struct HostCaps {
    handlers: HashMap<String, Arc<dyn HostCap>>,
    polyglot_executor: Option<Arc<dyn PolyglotExecutor>>,
}

impl HostCaps {
    /// Create an empty host-capability registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a capability handler.
    /// Grant polyglot execution for the given canonical languages ("python"/"javascript"/"bash").
    /// Registers a `polyglot.<lang>` gate whose PRESENCE authorizes exec_lang to spawn that
    /// interpreter. This is the crush-vm-native grant; higher layers (the sdk builder, exo-light's
    /// Enforcer) funnel through it. Off by default — polyglot is not ambient.
    pub fn grant_polyglot(&mut self, langs: &[&str]) -> &mut Self {
        for &lang in langs {
            self.register(polyglot_gate(lang));
        }
        self
    }

    /// Run granted `@lang` blocks through `executor` instead of the built-in
    /// [`SubprocessExecutor`](crate::SubprocessExecutor) (CRUSH-271), on both
    /// VM engines. It only decides *how* a block runs: a block still needs its
    /// `polyglot.<lang>` grant ([`grant_polyglot`](Self::grant_polyglot)), and
    /// one without it is refused before the executor is called.
    pub fn set_polyglot_executor(&mut self, executor: Arc<dyn PolyglotExecutor>) -> &mut Self {
        self.polyglot_executor = Some(executor);
        self
    }

    /// The executor set with [`set_polyglot_executor`](Self::set_polyglot_executor), if any.
    pub fn polyglot_executor(&self) -> Option<&Arc<dyn PolyglotExecutor>> {
        self.polyglot_executor.as_ref()
    }

    /// Remove and return the executor, so `@lang` blocks go back to the
    /// built-in runner.
    pub fn take_polyglot_executor(&mut self) -> Option<Arc<dyn PolyglotExecutor>> {
        self.polyglot_executor.take()
    }

    /// Grant a debug client `level` (CRUSH-160): registers the
    /// presence-only `debug.*` gates that make it up (see
    /// [`DebugVisibility::grants`](crate::debug::DebugVisibility::grants)).
    /// Program code can't use them: calling one is an error.
    pub fn grant_debug(&mut self, level: crate::debug::DebugVisibility) -> &mut Self {
        for &name in level.grants() {
            self.register(Box::new(DebugGate { name }));
        }
        self
    }

    pub fn register(&mut self, handler: Box<dyn HostCap>) -> &mut Self {
        let name = handler.spec().name.clone();
        self.handlers.insert(name, Arc::from(handler));
        self
    }

    /// Register a handler that is already shared, e.g. one taken out of
    /// another registry with [`HostCaps::into_handlers`].
    pub fn register_shared(&mut self, handler: Arc<dyn HostCap>) -> &mut Self {
        let name = handler.spec().name.clone();
        self.handlers.insert(name, handler);
        self
    }

    /// Look up a handler by capability name.
    pub fn get(&self, name: &str) -> Option<&dyn HostCap> {
        self.handlers.get(name).map(|b| b.as_ref())
    }

    /// Return the names of all registered capabilities.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.handlers.keys().map(|s| s.as_str())
    }

    /// Return a cloned spec for a registered capability, if any.
    pub fn spec(&self, name: &str) -> Option<HostCapSpec> {
        self.handlers.get(name).map(|h| h.spec())
    }

    /// Take every registered handler out of the registry, e.g. to wrap or
    /// re-register them into another one. The polyglot executor is not a
    /// handler: take it first with
    /// [`take_polyglot_executor`](Self::take_polyglot_executor) to keep it.
    pub fn into_handlers(self) -> impl Iterator<Item = Arc<dyn HostCap>> {
        self.handlers.into_values()
    }
}

impl std::fmt::Debug for HostCaps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostCaps")
            .field("caps", &self.handlers.keys().collect::<Vec<_>>())
            .field("polyglot_executor", &self.polyglot_executor.is_some())
            .finish()
    }
}

/// Construct a single polyglot gate handler for one canonical language ("python"/"javascript"/
/// "bash"). This is the seam higher layers plug into: exo-light's `Enforcer::derive` turns a
/// `Named("polyglot.<lang>")` capability from a CapabilitySet into `polyglot_gate("<lang>")` and
/// pushes it, so a capsule's declared polyglot grant becomes a live gate with no crush-vm change.
pub fn polyglot_gate(lang: &str) -> Box<dyn HostCap> {
    Box::new(PolyglotGate {
        lang: lang.to_string(),
    })
}

/// Presence-only `debug.*` grant. A debugger checks for its registration;
/// a program that declares and calls it gets an error, not a no-op.
struct DebugGate {
    name: &'static str,
}

impl HostCap for DebugGate {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: self.name.to_string(),
            argc: None,
            returns: false,
        }
    }
    fn call(&self, _args: Vec<crate::vm::Value>) -> Result<Option<crate::vm::Value>, String> {
        Err(format!(
            "{} authorizes a debugger; program code can't call it",
            self.name
        ))
    }
}

/// Presence-only capability gate for `@<lang>` polyglot blocks. exec_lang checks
/// `host_caps.get("polyglot.<lang>")` before spawning; this handler's mere registration is the
/// authorization. `call()` is never reached through normal execution.
struct PolyglotGate {
    lang: String,
}

impl HostCap for PolyglotGate {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: format!("polyglot.{}", self.lang),
            argc: None,
            returns: false,
        }
    }
    fn call(&self, _args: Vec<crate::vm::Value>) -> Result<Option<crate::vm::Value>, String> {
        Ok(None)
    }
    fn effects(&self) -> Option<&'static [&'static str]> {
        Some(&["process/spawn"])
    }
}
