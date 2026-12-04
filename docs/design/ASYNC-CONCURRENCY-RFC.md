# RFC: Crush Async I/O & Share-Nothing Multithreading

- **Status:** Draft / Track A Prototype (`agent/vyoma/CRUSH-ASYNC-RFC`)
- **Author:** `vyoma`
- **Target:** Post-1.0 (or explicit feature-freeze exception approved by `altair` / captain)
- **Scope:** `crush-vm`, `crush-net`, `crush-lang-sdk`, `PortableVm` (WASM parity)

---

## 1. Motivation & Problem Statement

Crush already has three strong concurrency building blocks:

1. **Cooperative green threads** (`SPAWN = 0x80`, `YIELD = 0x81`, `AWAIT = 0x82`) in both
   `crush-vm::scheduler` and `crush-vm::portable_vm`, running round-robin in 50-instruction
   slices on a single OS thread with shared `Rc<RefCell<...>>` values.
2. **Share-nothing data parallelism** (`parallel_map(items, f)`) in `crush-vm::parallel`,
   which already implements `Moved` / `Mover` / `Unmover` deep-copy serialization across
   `std::thread::scope` (including closures and cyclic/shared cells) with inherited
   wall-clock deadlines (`wall::current()`).
3. **A std-only polling network reactor** in `crush-net::reactor` (`Source` + `Waker`),
   and a `Send + Sync` `HostCaps` registry in `crush-vm::host`.

However, two architectural gaps prevent Crush from running concurrent I/O workloads or
general multi-core programs:

1. **Blocking `HostCap` calls starve all green threads.**
   `HostCap::call()` and `HostCap::call_with_deadline()` are strictly synchronous. Calling
   `async.sleep(100)`, `time.sleep(100)`, `tcp.accept(...)`, `tcp.recv(...)`, or
   `net.http_get(...)` blocks the OS thread for the entire duration, preventing every other
   green thread from making progress. The scheduler also lacks channel primitives and idle
   parking (`!any_runnable` exits the program immediately).
2. **No general OS-thread concurrency or message passing.**
   `Value` uses `Rc<RefCell<...>>` (`!Send`) for Python/JS-compatible reference semantics
   and zero atomic-refcount overhead on single-threaded code. `parallel_map` only supports
   batch mapping over pure built-in capabilities (no long-lived workers, no cross-thread
   channels, no attenuated host capabilities, and `Record`/`Kind` values cannot cross).

---

## 2. Design Principles

1. **Keep `Value` single-threaded (`Rc<RefCell<...>>`).**
   Do **not** convert `Value` to `Arc<Mutex<...>>`. Single-threaded execution stays fast
   and lock-free; multi-threaded code uses explicit share-nothing message passing via
   `parallel::Moved` (Erlang/Elixir / JS `worker_threads` model).
2. **Zero external runtime dependencies.**
   No `tokio`, `async-std`, or `rayon` required in `crush-vm`. Everything builds on Rust
   `std` + `crush-net`'s std-only reactor, keeping compile times fast and WASM portable.
3. **100% backwards-compatible `HostCap` trait.**
   Existing synchronous `HostCap` implementations require zero changes; non-blocking
   capabilities opt in via a default-implemented `start_async` hook.
4. **Strict quota & capability invariants.**
   Every parked green thread and every OS worker inherits the enclosing run's wall-clock
   deadline (`Quotas::max_wall_time_ms`) and respects capability grants. Fatal vs.
   catchable error semantics (`CapTimeout` vs. `CapTimedOut` vs. `CapFailed`) are
   preserved identically.
5. **Native + `PortableVm` parity.**
   Green-thread channels and non-blocking capability polling work in both `scheduler.rs`
   and `portable_vm.rs`.

---

## 3. Phased Architecture

### Track A — Non-Blocking Async I/O, Timers & Channels (Green Threads)

#### A.1 Non-Blocking `HostCap` Polling (`crush-vm::host`)

Extend `HostCap` with an opt-in non-blocking entry point:

```rust
pub enum PendingPoll {
    Ready(Result<Option<Value>, HostCapError>),
    Pending { wake_at: Option<std::time::Instant> },
}

pub trait PendingCapOp {
    fn poll(&mut self) -> PendingPoll;
}

pub enum HostCapPoll {
    Ready(Result<Option<Value>, HostCapError>),
    Pending {
        op: Box<dyn PendingCapOp>,
        wake_at: Option<std::time::Instant>,
    },
}

pub trait HostCap: Send + Sync {
    // existing: spec(), call(), call_with_deadline(), effects()

    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        HostCapPoll::Ready(self.call_with_deadline(args, deadline_ms))
    }
}
```

- `PendingCapOp` is owned by the parked `GreenThread` on the scheduler's OS thread, so it
  does **not** need to be `Send` and can return any `Value`.
- When `CAP_CALL` invokes a host capability:
  1. Compute remaining wall budget `deadline_ms` from `wall::remaining()` (or
     `quotas.max_wall_time_ms`).
  2. Call `handler.start_async(args, deadline_ms)`.
  3. On `HostCapPoll::Ready(res)`: handle immediately (identical to today).
  4. On `HostCapPoll::Pending { op, wake_at }`: advance `thread.ip = next_ip`, store
     `WaitState::Cap { cap_name, returns, op, wake_at }` on the thread, and yield the
     slice immediately so other green threads run.

#### A.2 Unified `WaitState` & Idle Parking (`crush-vm::scheduler` & `portable_vm`)

Replace `GreenThread::waiting_for: Option<u64>` with `WaitState`:

```rust
pub enum WaitState {
    None,
    Task(u64),
    Cap {
        cap_name: String,
        returns: bool,
        op: Box<dyn PendingCapOp>,
        wake_at: Option<std::time::Instant>,
    },
    ChanRecv(u64),
    ChanSend {
        chan_id: u64,
        value: Value,
    },
}
```

Scheduler loop behavior:
1. During round-robin scan, check each parked thread:
   - `WaitState::Task(id)`: if target finished, wake and push `return_value`.
   - `WaitState::Cap { .. }`: call `op.poll()`. On `Ready(Ok(val))`, clear wait and push
     `val` (if `returns`); on `Ready(Err(err))`, map to `VmError` and route through
     `raise_fault_to_handler` so `try`/`catch` catches `CapTimedOut` identically to the
     synchronous path.
2. If **no** thread is runnable:
   - If at least one thread is parked in `WaitState::Cap`:
     - Enforce `wall::check(deadline, limit_ms)?`.
     - Sleep the OS thread for `min(earliest_wake_at - now, wall_remaining, 5ms)` (or
       park on a condvar when reactor wakers are attached), then loop.
   - Otherwise (all threads done, or deadlocked on `Task`/`Chan*`): return main thread's
     `VmResult`.

#### A.3 Green-Thread Channels (`crush-vm::channel`)

Built-in, non-privileged, portable capabilities (`privileged: false`):

| Capability | Signature | Semantics |
|---|---|---|
| `chan.new` | `chan.new(cap?) -> int` | Create a channel (`cap = 0` unbuffered rendezvous by default, or `cap > 0` bounded FIFO buffer). Returns channel id. |
| `chan.send` | `chan.send(ch, val) -> bool` | Delivers `val` directly to a waiting receiver, or enqueues if buffer has space, or parks in `WaitState::ChanSend`. Errors if channel is closed. |
| `chan.recv` | `chan.recv(ch) -> value` | Pops buffered value (waking a parked sender if any), or receives directly from a parked sender, or parks in `WaitState::ChanRecv`. Returns `null` if closed and empty. |
| `chan.try_recv` | `chan.try_recv(ch) -> map` | Non-blocking receive: `{ ok: true, value: v, closed: false }` or `{ ok: false, value: null, closed: bool }`. |
| `chan.close` | `chan.close(ch) -> null` | Closes channel: wakes all parked receivers with `null`, fails all parked senders with `CapFailed`. |

Because `ChannelTable` lives inside each VM instance (`scheduler.rs` and `portable_vm.rs`)
and uses only `std::collections::VecDeque`, it is 100% deterministic and WASM-compatible.

#### A.4 Non-Blocking Capabilities Wired in Track A

1. **`time.sleep` & `async.sleep`** (`crush-lang-sdk::host_caps`):
   - `start_async` returns `HostCapPoll::Pending` with a `SleepOp { wake_at, timed_out_by_wall }`.
   - Two green threads calling `async.sleep(100)` now complete in ~100ms total instead of
     ~200ms, while honoring `Quotas::max_wall_time_ms` (`VmError::CapTimeout`).
2. **`tcp.accept`, `tcp.recv`, `tcp.recv_bytes` & `tcp.tls_accept`** (`crush-net::caps`):
   - `TcpAcceptCap::start_async` polls `TcpListener` non-blockingly (`try_accept`),
     returning `Pending` on `WouldBlock` instead of blocking the OS thread.
   - `TcpRecvCap::start_async` and `TcpRecvBytesCap::start_async` poll non-blocking socket
     reads (both plain TCP and client/server TLS streams), preserving partial UTF-8 bytes
     across polls for `tcp.recv` and honoring both `opts.timeout_ms` (catchable
     `CapTimedOut`) and VM wall budget (fatal `CapTimeout`).
   - `TcpTlsAcceptCap::start_async` drives `rustls::ServerConnection::complete_io` on a
     non-blocking socket, returning `Pending` on `WouldBlock` while honoring the wall budget.
   - Enables a single Crush VM to run a concurrent multi-client TCP/TLS server using `spawn`.

---

### Track B — Share-Nothing Multithreading (Post-1.0, Feature-Gated)

Track B is **post-1.0**, gated behind a `threads` cargo feature and an explicit runtime grant
(`privileged: true` for `thread.*` and `xchan.*`). It builds on `crush-vm::parallel::Moved`
and `HostCaps: Send + Sync`, and must satisfy the following hardening requirements before
landing:

1. **Privileged capability gating & worker pool bound:** `thread.*` and `xchan.*` require an
   explicit grant (`missing_grants` / `crush-pkg check`), and active OS workers are capped by
   a configurable pool limit (default `available_parallelism()`), including nested spawns.
2. **Polyglot sandbox preservation:** `HostCaps::attenuate` must preserve `polyglot_executor`
   (or refuse `polyglot.*` inside workers) so a worker can never escape an embedder's custom
   executor to `SubprocessExecutor`.
3. **Unforgeable channel handles:** `xchan` handles must be unforgeable capability tokens
   (not sequential integers in a global registry) so a worker cannot drain channels it was not
   explicitly passed.
4. **Worker cancellation on parent exit:** Dropping the worker table or an in-flight join must
   signal cooperative cancellation rather than hanging until the wall-clock budget expires.
5. **Streamed worker output & unified join errors:** Worker stdout/stderr must stream to the
   host sink (never dropped on `Pending` joins), and worker errors must take one consistent
   catchable error path across `Ready` and `Pending` joins.
6. **Shared step budget:** Workers must draw from a shared atomic step budget rather than each
   receiving a fresh `max_steps` quota.
7. **Record/Kind fidelity:** Sending a `Record` over `xchan` or `chan` must preserve its
   `Kind` and methods (avoiding `cap_args` flattening to a plain map).

---

### Track C — Unified M:N Runtime (A + B Combined)

With Track A and Track B in place, each OS worker thread runs a full green-thread
scheduler + non-blocking I/O loop, and `thread.join` / `xchan.*` integrate seamlessly with
`WaitState::Cap`.

---

## 4. Transcripts, PortableVm, Cancellation & Compatibility

### 4.1 CRUSH-165 Transcript Semantics
- **Single-task `start_async` runs are deterministic:** Both `HostCapPoll::Ready` and
  `HostCapPoll::Pending` completions record their `Event::Cap` entry into the CRUSH-165
  transcript with the original call arguments and mapped outcome, yielding identical digests
  across repeated runs.
- **Multi-task timing:** When multiple green threads race on wall-clock timers or live I/O,
  completion order depends on real time and is inherently non-deterministic across runs.
  Deterministic replay for multi-task and multi-thread runs (e.g. virtualized clock/reactor
  scheduling) is deferred to a dedicated post-1.0 transcript RFC.

### 4.2 `PortableVm` Fallback
- `PortableVm` intentionally dispatches host capabilities synchronously via
  `HostCap::call_with_deadline` rather than `start_async`. It targets single-threaded and
  `wasm32-unknown-unknown` environments without an OS thread-parking scheduler loop.
- Any `HostCap` implementing `start_async` must keep `call_with_deadline` behaviorally
  equivalent for single-task execution so `PortableVm` remains a valid fallback.

### 4.3 Cancellation, Structured Concurrency, `select` & Timeouts
- **Track A Core (PR #1 — this PR):** Ships `HostCap::start_async`, `PendingCapOp`,
  `WaitState::Cap`, idle parking, and non-blocking `time.sleep` / `async.sleep` /
  `tcp.accept` / `tcp.recv` / `tcp.recv_bytes` / `tcp.tls_accept` / `term.read_key`.
  Note: built-in line readers `io.read` and `io.read_line` remain blocking synchronous reads.
- **Green `chan.*` (PR #2):** Ships cooperative green-thread channels with `chan.select`,
  `recv` with timeout, catchable send-on-closed, deadlock reported as a `VmError`,
  closed-channel reclamation, and `Record` method preservation.
- **Cancellation & structured concurrency:**
  - **Lexical `scope { ... }` (part of #176, PR #656):** Joins every `spawn` written
    directly inside the `scope { ... }` block before scope exit (normal exit, `throw`,
    `return`, `break`, `continue`) and evaluates to their results in spawn order.
    *Known limits (lexical v1):* only `spawn` calls written directly inside the scope
    block are joined — tasks spawned by a helper function or lambda called from inside
    the scope are not joined, and a child's `throw` is not caught by a `try` around the
    scope (same as plain `await`).
  - **Remaining (#176 follow-up):** Dynamic (runtime) per-task scope membership,
    child-error propagation, and cooperative task cancellation (`task.cancel`) building
    on `WaitState` (and `AtomicBool` for OS workers).

### 4.4 Release Note — `spawn` + `time.sleep` Output Order
- With non-blocking `time.sleep` / `async.sleep`, spawned green threads now overlap while
  sleeping instead of blocking the OS thread serially. Programs that combine `spawn` with
  `time.sleep` will observe interleaved output (e.g., `a1 b1 b2 a2` rather than serial
  `a1 a2 b1 b2`).

### 4.5 Track A Core Verification Gates
1. **Concurrent `async.sleep`:** Two spawned tasks sleeping 80ms each finish in `< 150ms`
   (proving overlap, not 160ms+ serial blocking).
2. **Wall-clock timeout during `async.sleep`:** `async.sleep(60000)` under a 100ms wall
   quota raises fatal `VmError::CapTimeout` promptly.
3. **Catchable async errors:** `PendingCapOp` returning an error routes through
   `raise_fault_to_handler` so `try`/`catch` catches it identically to synchronous caps.
4. **Concurrent `tcp.accept` + `tcp.recv`:** A spawned server task accepts and echoes a
   client running on the main green thread in the same VM without deadlocking.
5. **CRUSH-165 transcript determinism:** Single-task `start_async` (both `Ready` and
   `Pending`) records both calls and produces identical transcript digests across runs.
6. **`PortableVm` fallback parity:** `PortableVm` executes `start_async`-capable host caps
   via `call_with_deadline` and matches single-task output.
