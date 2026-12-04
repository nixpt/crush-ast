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
2. **`tcp.accept` & `tcp.recv`** (`crush-net::caps`):
   - `TcpAcceptCap::start_async` polls `TcpListener` non-blockingly (`try_accept`),
     returning `Pending` on `WouldBlock` instead of blocking the OS thread.
   - `TcpRecvCap::start_async` polls non-blocking socket reads, preserving partial UTF-8
     bytes across polls and honoring both `opts.timeout_ms` (catchable `CapTimedOut`) and
     VM wall budget (fatal `CapTimeout`).
   - Enables a single Crush VM to run a concurrent multi-client TCP server using `spawn`.

---

### Track B — Share-Nothing Multithreading (OS Workers + Cross-Thread Channels)

Track B builds directly on `crush-vm::parallel::Moved` and `HostCaps: Send + Sync`:

#### B.1 Extend `parallel::Moved` for Full Value Coverage
- Add `Moved::Record { kind: String, slots: Vec<Moved> }` and `Moved::Kind(String)` so
  COSM structs can be sent between OS worker threads (reconstructed via each worker's
  `KindTable::load(program)`).

#### B.2 OS Worker Tasks (`thread.*`)
- `thread.spawn(fn, args?, opts?) -> int`:
  - Deep-copies `fn` (and its read-only captures) + `args` via `parallel::Mover`.
  - Spawns a fresh VM on an OS thread (bounded by a configurable worker pool, default
    `available_parallelism()`).
  - Inherits the parent's `wall::current()` deadline and quotas.
  - **Capability attenuation:** By default, workers get only pure built-ins (same as
    `parallel_map`). An explicit `opts.caps: ["net.http_get", ...]` allows delegating a
    strict subset of the parent's already-granted `HostCaps` (impossible to escalate
    privilege because `HostCaps` is cloned and filtered to the intersection).
- `thread.join(handle) -> value`:
  - Implemented via `HostCap::start_async` so joining an OS worker **parks only the
    calling green thread**, not the parent OS thread.
  - Unmoves the worker's `Moved` return value back into the caller's VM.

#### B.3 Cross-Thread Channels (`xchan.*`)
- `xchan.new(cap?)`, `xchan.send(ch, val)`, `xchan.recv(ch)`, `xchan.close(ch)`.
- Backed by `Arc<(Mutex<VecDeque<Moved>>, Condvar)>` (zero external deps).
- Channel handles (`Int` or `Foreign`) can be moved across `thread.spawn` via a shared
  host registry, allowing MPSC/MPMC actor pipelines across CPU cores with zero data races.
- `xchan.recv` / `xchan.send` implement `start_async` so green threads inside any OS
  worker park cooperatively while waiting on cross-thread messages.

---

### Track C — Unified M:N Runtime (A + B Combined)

With Track A and Track B in place, each OS worker thread runs a full green-thread
scheduler + non-blocking I/O loop, and `thread.join` / `xchan.*` integrate seamlessly with
`WaitState::Cap`. No new VM architecture is needed — Track C emerges directly from
composing A and B.

---

## 4. Compatibility, Safety & Testing Plan

- **Backwards compatibility:** All existing `crush-vm`, `crush-net`, and `crush-lang-sdk`
  tests must pass unmodified.
- **Track A verification gates:**
  1. Concurrent `async.sleep`: two spawned tasks sleeping 80ms each finish in `< 140ms`
     (proving overlap, not 160ms+ serial blocking).
  2. Wall-clock timeout during `async.sleep`: `async.sleep(60000)` under a 100ms wall
     quota still raises fatal `VmError::CapTimeout` promptly.
  3. Green-thread channels: unbuffered rendezvous, bounded FIFO backpressure, multiple
     producers/consumers, `try_recv`, and `chan.close` wakeups in both `scheduler.rs` and
     `portable_vm.rs`.
  4. Concurrent `tcp.accept` + `tcp.recv`: a spawned server task accepts and echoes two
     simultaneous clients (or a server + client in the same VM!) without deadlocking the
     OS thread, and `opts.timeout_ms` stays catchable via `try`/`catch`.
