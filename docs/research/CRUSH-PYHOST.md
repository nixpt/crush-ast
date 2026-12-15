# CRUSH-PYHOST: can the `crush_vm` wheel run `@python` blocks in the host interpreter?

Status: research + prototype. Branch `agent/bhasha/CRUSH-PYHOST`, draft PR only. Nothing here is
released, published or merged. **This document does not rate the design as safe**; section 3 lists
what a granted block can do, and the design is pending independent adversarial review.

Base: `origin/main` at `7db00b6c`. Machine: 32 CPUs, Python 3.14.10, CPython abi3 wheel
(`cp311-abi3`), rustc/cargo 1.100, CPU only, release build.

How to read the evidence tags: **[tested]** = I ran it and the output is quoted or reproducible
from a script in this branch. **[read]** = from reading source, not executed. **[reasoned]** = my
inference, not run.

## 0. Answer in one paragraph

Yes, it works, and it is cheap. A `PolyglotExecutor` that `exec`s the block in the importing
interpreter is about 290 lines of Rust, needs no change to `crush-vm`, and runs a block in **0.15 ms
instead of 20.3 ms (about 130x)** [tested]. Declared outputs come back through the existing
sentinel protocol, Python exceptions come back as the same `LangRuntimeError` a subprocess failure
gives, and the host process keeps its objects (a 1M-element numpy array is shared with no copy)
[tested]. The price is that the block is **not contained at all**: it is host code. `max_steps`
does not count inside it, the deadline is best-effort, and I could not find a restricted in-process
mode that is a boundary (each one I tried was bypassed in under 10 lines) [tested]. Separately, while
reviewing `run_blob` I found three ways a plain Crush program (no `@python`) kills the host
interpreter (SIGSEGV or allocation abort) [tested]; that affects the existing wheel and matters more
for a first release than the polyglot question.

## 1. Prototype: host-Python `PolyglotExecutor` inside the wheel

### 1.1 The hook [read]

* `crates/crush-vm/src/lang_exec.rs:144` `trait PolyglotExecutor { fn execute(&self, &PolyglotRequest) -> Result<String, PolyglotError> }`;
  request fields at `:48` (lang, code, vars, outputs, deps, gate, deadline_ms, crush_line).
* The grant check is never delegated: `crates/crush-vm/src/scheduler.rs:2037-2039` checks
  declared + `allowed_caps` + presence of the `polyglot.<lang>` host cap, then
  `lang_exec::run_block(executor, &request)` at `:2067`. The executor is whatever the embedder put
  in `HostCaps` (`set_polyglot_executor`), else `SubprocessExecutor` (`lang_exec.rs:174`).
* The wheel did not expose it: `crates/crush-vm-py/src/lib.rs` `run_blob` built `HostCaps::new()`
  and only registered `PyHostCap`s.

### 1.2 What I built

`crates/crush-vm-py/src/host_python.rs` (new) and additive changes in `lib.rs`. New kwargs on
`run_blob` (all default `None`, existing callers unaffected; `tests/test_wheel.py` still passes):

| kwarg | meaning |
|---|---|
| `polyglot_python=None` | `None`: no grant, `@python` refused (today's behaviour). `"subprocess"`: grant + `SubprocessExecutor`. `"host"`: grant + in-process, fresh namespace. `"host-shared"`: grant + in-process, namespace starts as a shallow copy of `host_globals`; also needs the exact entry `"polyglot.python.host"` in `allowed_caps`. |
| `host_globals=None` | dict for `"host-shared"`; rejected with any other mode. |
| `max_wall_time_ms=None` | maps to `Quotas::max_wall_time_ms` (was not exposed; default 30 000). |

How a block runs (`host_python.rs`, `HostPythonExecutor::run`):

1. `globals` = new dict (or `host_globals.copy()`), `__builtins__` set.
2. **Inputs.** The compiler's prologue reads `os.environ[name]` (`crates/crush-lang-sdk/src/compile.rs:1306`).
   In-process that would mean mutating the process-global environment, so when the first line is the
   known prologue (`import json as __crush_json...`) the executor `json.loads` each input straight into
   the globals and replaces that line with a bare `import json as __crush_json` (line numbers
   unchanged). Any other first line falls back to setting and restoring `os.environ`.
3. `compile(code, "<crush @python block>", "exec")` then `exec` in the globals; the source is put in
   `linecache` so tracebacks show the offending line as `python3 -c` does.
4. `sys.stdout`/`sys.stderr` are swapped for `io.StringIO` for the duration; restored on every exit path.
5. A watchdog thread raises `TimeoutError` in the block's thread via `PyThreadState_SetAsyncExc` after
   `deadline_ms`; reported as `CapTimeout`.
6. Outputs: the block's own epilogue prints the sentinel line; the VM's existing parser reads it.
   Nothing about the output protocol changed.
7. `SystemExit(0/None)` = normal end; any other exit or exception = `PolyglotError::Guest(stderr+traceback)`,
   i.e. the same `VmError::LangRuntimeError` a failing subprocess produces.

Tests: `crates/crush-vm-py/tests/test_pyhost.py`, 20 tests, **20/20 pass** [tested]
(`python -I crates/crush-vm-py/tests/test_pyhost.py`). Parity with the subprocess executor
[tested]: round-tripped types (int, float, str, bool, null, array, map), unbound output, an
unmarshalable output (`{1,2}` gives "output `y` is a set"), `sys.exit(0)`, exception to
`LangRuntimeError` with the same `(at .crush line N)` and traceback line. Known differences: the
subprocess message for `sys.exit(3)` is empty and the host one says `exit status 3`; traceback frame
file name is `<crush @python block>` vs `<string>`.

Build: `maturin develop --release` from `crates/crush-vm-py` in a venv, with
a dedicated `CARGO_TARGET_DIR`. Only that crate and its path deps built
(no `--workspace`, no crush-aot).

### 1.3 Overhead vs `SubprocessExecutor` [tested]

`tests/research/bench_pyhost.py`, same machine, same wheel, Python 3.14.10, N = 101, wall clock per
`run_blob` call, one trivial block (`y = n * n`):

| case | median | p10 | p90 |
|---|---|---|---|
| no block (VM start + run) | 0.002 ms | 0.001 | 0.002 |
| 1 block, host executor, fresh namespace | **0.148 ms** | 0.144 | 0.164 |
| 1 block, `SubprocessExecutor` (`python3 -c`) | **20.322 ms** | 20.290 | 20.366 |
| 200 blocks in one run, host (N = 21) | 29.09 ms (145 us/block) | 28.74 | 30.38 |
| 200 blocks in one run, subprocess (N = 7) | 4062 ms (20.3 ms/block) | 4061.7 | 4079.6 |

Per-block overhead above baseline: 0.146 ms vs 20.32 ms = **139x** (single run), **140x** (200-block
loop). A later re-run at N = 21 gave 126x and 117x (noisier, same order). The host path is dominated by
`json.loads` per input plus `compile()`; the subprocess path is dominated by interpreter start-up.

Not measured: a block that imports heavy modules (the subprocess pays the import every time, the host
pays it once, so the gap widens); the cost under a busy host (GIL contention with other Python
threads); anything on macOS or Windows.

## 2. What in-process opens up, and the default I propose

### 2.1 Measured [tested]

* **Large inputs.** `@python` with a 100 000-element Crush array as input: host 7.3 ms. Subprocess:
  `UnknownCap("exec_lang(python): Argument list too long (os error 7)")`, because inputs travel as
  environment variables (E2BIG). So in-process also removes a real size ceiling.
* **Host objects, no copy.** `host_globals={"arr": np.arange(1_000_000, dtype=float64)}`, block
  `float((arr * k).sum())` returned `1499998500000.0` in 2.97 ms total, `k` a Crush input.
* **Mutation leaks to the host, rebinding does not** (shallow copy): `data.append(99)` in a block
  changed the host's `data`; `counter = 5` did not change the host's `counter`
  (`test_shared_namespace_is_read_write_on_objects_but_rebinding_stays_local`).
* **Fresh does not mean isolated.** A fresh namespace hides the host's global *names* only. The block
  still reads `sys.modules['__main__'].host_secret` (`test_fresh_namespace_hides_host_globals_but_not_the_process`).

### 2.2 Limits of the output side [read/tested]

Outputs stay JSON-only (null, bool, number, string, array, object): the marshaling epilogue
(`compile.rs:1298`) is unchanged, so a numpy array or a DataFrame cannot be returned as a Crush
value. Passing a Crush value to a host cap is also lossy: an array argument arrives as a Rust `Debug`
string (`'Array(RefCell { value: [Int(1), ...`) [tested]. A real "share objects" feature would need an
out-of-band handle table; not designed here.

### 2.3 Proposed default and grant expression (proposal; the prototype implements the first two rows)

The program cannot choose where it runs: the compiler declares `polyglot.python` for every block
(`scheduler.rs:2037` gate name), and which executor serves it is the *embedder's* call. So the
namespace choice must be an embedder argument, and the grant string only expresses *consent*:

| grant (embedder passes it in `allowed_caps`) | executor | namespace |
|---|---|---|
| none | `@python` refused | n/a (today's wheel default; keep it) |
| `polyglot.python` + `polyglot_python="subprocess"` | `python3 -c` | separate process (today) |
| `polyglot.python` + `polyglot_python="host"` | in-process | **fresh dict per block (proposed default for in-process)** |
| `polyglot.python` + `polyglot.python.host` + `host_globals=` | in-process | shallow copy of the supplied dict |

Why fresh is the default: it is the least surprising (matches the subprocess model: a block sees its
inputs and nothing else), it cannot leak a host name by accident, and it needs no extra argument.
The shared mode requires an exact second key because a compiled program can never emit
`polyglot.python.host` (the compiler only emits `polyglot.<lang>`), so a capsule cannot ask for it;
a wildcard such as `polyglot.*` does **not** satisfy it (`test_shared_namespace_needs_the_second_key`).
Open: whether `"host"` itself should also demand a distinct key, because in-process is strictly
stronger than subprocess (section 3.1). I lean yes: `polyglot.python` should keep meaning "a
separate interpreter process" and `polyglot.python.host` should mean "this process".

## 3. Security

**Do not read this section as "the design is safe". It is a list of what I could and could not
stop.** An independent adversarial review is pending.

### 3.1 What a granted in-process block can reach

A block runs with the full authority, memory and interpreter state of the host process. Specifically
[tested unless marked]:

| reaches | evidence |
|---|---|
| any module: `import os, subprocess, socket, ctypes, ...` | blocks import `os` and read the pid (`test_host_block_runs_in_this_process`) |
| the host's pid, env, cwd, credentials; run shell commands | `os.getpid()` equals the host's; a thread started by the block ran `os.system('echo thread-ran')` (`tests/research/escape_lab.py` A3) and `_posixsubprocess.fork_exec` ran `id` (A2) |
| the host's open file descriptors and sockets | A1: `os.write(<pre-opened fd>, ...)` wrote 23 bytes with no audit event |
| kill the host | `os._exit(42)` ends the interpreter, exit code 42 (`test_block_can_do_anything_the_host_can`) |
| the host's modules, globals and objects | `sys.modules['__main__'].host_secret` readable from a "fresh" block |
| the host's Python callables, bypassing `allowed_caps` | C1: a block called `sys.modules['__main__'].secret(...)` directly although `allowed_caps` excluded the cap that wraps it |
| the VM itself, with new quotas | C2: a block imported `crush_vm` and ran a 3M-iteration program with `max_steps=10**9` inside an outer run with `max_steps=1000` |
| threads that outlive the block | D2: a thread started by the block wrote a file after `run_blob` returned |
| other threads' stdout, and the reverse | an unrelated host thread's `print` appeared in the block's captured output (`test_other_threads_prints_land_in_the_block_output`); it could print the result sentinel and forge outputs [reasoned for the forgery] |
| hang the host | a block holding the GIL in C code (see 3.3) |

What stays Crush-enforced [read]: the `polyglot.python` grant (declared in the manifest, inside
`allowed_caps`, host cap present) is checked before the executor runs; the declared outputs are the
only values that re-enter the Crush program (JSON, parsed by the VM); `max_output` is checked after
the block returns. Nothing else.

The honest comparison with today: `SubprocessExecutor` is also not sandboxed (a block can `os.system`;
the buckets/bwrap path exists only under the `sandboxed-polyglot` feature, which the wheel builds
without). What in-process adds is access to the *host's memory, fds, state and lifetime*, and the loss
of the one thing the subprocess has: a process the VM can kill.

### 3.2 `max_steps` and the other quotas

[tested] `max_steps=50` does not stop `sum(range(2_000_000))` inside a block
(`test_max_steps_does_not_count_inside_a_block`); the same quota does stop the equivalent Crush loop
(`StepQuota`). `max_output` is enforced after the block returns, so a block that prints 50 MB is
buffered whole first (quota_lab: `OutputQuota(1000)` raised, peak RSS 161 MB). There is no memory quota
anywhere in the VM (3.5).

### 3.3 The deadline

[tested] A pure-Python loop is interrupted: `while True: y += 1` with `max_wall_time_ms=300` returned
`CapTimeout` in under 3 s and the host stayed healthy. It is not a bound:

* A blocking C call is not interrupted: `time.sleep(1.5)` under a 200 ms deadline ran to completion and
  was reported late (`test_deadline_does_NOT_interrupt_a_blocking_c_call`). The same applies to a
  numpy kernel, a blocking socket read, a lock.
* The block can swallow it: D1, a `while` loop wrapping `except BaseException: pass`, ran 4.0 s under a
  0.3 s deadline.
* There is no equivalent of the subprocess's kill. Only an out-of-process executor can kill.

### 3.4 Is any restricted mode a boundary? (be skeptical)

I tried the three mechanisms people usually reach for. None is a boundary; each failure is a script
in `tests/research/escape_lab.py`.

1. **Audit hooks (`sys.addaudithook`).** These are an observation facility (the CPython docs say they
   are not a sandbox), and in practice:
   * They are **process-global and irrevocable**: one hook for the host and every block. A hook that
     denies `open` also broke the executor's own lazy imports in my first attempt (`PermissionError:
     audit hook denied open` raised from `host-python setup`), so the executor has to pre-import
     everything the hook would deny.
   * Events exist only where the CPython authors placed them. With a hook denying `os.system`,
     `subprocess.Popen`, `os.exec`, `os.posix_spawn`, `os.fork`, `os.forkpty`, `ctypes.dlopen`, `open`:
     (a) the direct routes were denied, but (b) `os.write` on an inherited fd raised no event (A1), and
     (c) calling the private `_posixsubprocess.fork_exec(...)` directly **ran `/usr/bin/id` and returned
     its output** (A2; Python 3.14.10).
   * Scoping a hook to "only while a block is on the stack" fails: a block that starts a
     `threading.Thread(target=os.system, ...)` ran the command, because the new thread's stack has no
     block frame (A3: `thread-ran`).
2. **Restricted builtins (`exec(code, {"__builtins__": {}})`).** The classic subclass walk reaches `os`
   without any builtin: `().__class__.__base__.__subclasses__()`, pick `_wrap_close`,
   `__init__.__globals__['getpid']()` returned the host pid (B). No amount of builtin pruning fixes
   that, because the object graph itself is the capability.
3. **Sub-interpreters (PEP 734, `concurrent.interpreters`, 3.14).** The best of the three at what it
   does: separate module state, so `hasattr(sys.modules['__main__'], 'secret')` was `False` in the
   sub-interpreter; create 9.4 ms, trivial exec 2.4 ms [tested in pure Python, not built into the
   wheel]. But it is not authority isolation: the same pid, `os.system('echo ...')` ran, and numpy
   refused to import (`ImportError`) because it is not multi-interpreter safe. Useful as a cleaner
   "fresh namespace", not as a sandbox.
4. [reasoned, not tested] AST filtering / RestrictedPython: same class of problem as 2 (an allowlist
   over a language with this much reflection); per-process mechanisms (seccomp, Landlock, namespaces)
   apply to the whole host, not to one block.

The only boundary I can point at is the process: `SubprocessExecutor` plus the bwrap path
(`sandboxed-polyglot`, `crates/crush-vm/src/bucket_exec.rs`, `scheduler.rs:402`). In-process mode
should therefore be described as **"the Crush program is trusted as host code"**, never as sandboxed.

### 3.5 Findings in the existing `run_blob` (no `@python` involved)

These come from the quota/escape review (4c). All [tested] with `tests/research/quota_lab.py`
(children run under `RLIMIT_AS = 3 GiB` so they cannot take the box down; the crush-vm code is
untouched by this branch). A program that is hostile or just buggy can end the host interpreter:

| program | result |
|---|---|
| `let a = []; a.push(a); print(a)` (cyclic array) | child **SIGSEGV** (rc -11) |
| same, comparing two self-containing arrays (`a == b`) | **SIGSEGV** |
| a 1 000 000-deep nested array `a = [a]` built in a loop (step count 1e7 allowed) | **SIGSEGV** at 0.6 s (stack overflow on drop or recursion, not diagnosed) |
| `s = s + s` forty times (about 40 steps) | **abort**, `memory allocation of 536870912 bytes failed` |
| `make_range(0, 4_000_000_000)` | **abort**, `memory allocation of 4294967296 bytes failed` |

Without the rlimit the memory cases would try to take all RAM. `max_steps` counts instructions, not
bytes, so it is not a memory quota. Also: no wall-clock bound for a pure-Crush loop other than
`max_steps` (`max_wall_time_ms` only bounds polyglot subprocesses and host caps, per the field's own
doc comment at `vm.rs:1074`).

Good news [tested]: parallel tasks are charged to the same budget (`parallel_map` of 8 x 400k-step
tasks with `max_steps=1M` gave `ParallelFatal("item 0: instruction quota exceeded")`), and a mutation
fuzz of the blob loader plus VM (`tests/research/blob_fuzz.py`, 3 seeds x 4 000 mutations of a 290-byte
program, `max_steps=20000`) produced only `ok` / `ValueError` / `RuntimeError`, **0 panics, 0
crashes**. That is a small corpus; it is not a fuzzing campaign.

### 3.6 Escape review of `host_caps` + `allowed_caps` (4c)

Question: can a guest exceed quotas or reach caps not in `allowed_caps` through `host_caps`?

At the dispatch layer, no [read + tested]: `dispatch_cap` (`scheduler.rs:2688`) calls
`check_cap_permitted(declared, allowed_caps)` first for every cap, host or built-in, and the builtin
registry is consulted before `host_caps`.

* `allowed_caps=['io.print']` gave `CapDenied("x.secret")`; `['*']` is inert (`CapDenied`); `['x.*']`
  allows it. Built-ins win over a same-named host cap (a host `io.print` was never called).
* An undeclared cap is `CapNotDeclared`, but **the declaration comes from the blob's own manifest**
  (`Program::from_blob`), so for an untrusted blob the manifest proves nothing. The only host-controlled
  gate is `allowed_caps`, and **its default is `None` = everything declared and registered is allowed**
  (`vm.rs:1148`). A host that registers a powerful cap and runs an untrusted blob with
  `allowed_caps=None` has granted that cap. Recommend default-deny for new entry points.
* **Name collision grants polyglot.** Registering a host cap *named* `polyglot.python` (any callable)
  satisfies the presence-only gate and then runs the unsandboxed `python3 -c` path: tested, the block
  printed the real pid. The existing wheel API cannot distinguish "a host cap" from "a gate".
* `PyHostCap` type handling [tested]: a Python `list` return is silently turned into `Value::Bytes`
  (`[1]` printed as `<1 bytes>`); an int above i64 becomes a float (`2**70` printed as
  `1180591620717411303424.0`); a Python exception text is carried in `CapFailed` and is a trap, not
  catchable by the guest's `try/catch` (so no leak to the guest, but the text reaches the Python caller).
* Callables reach into Python state through whatever the host closes over; allowed_caps does not
  constrain that (and in `host` mode the block can call the callable directly: 3.1).

Not tested: `max_stack`, `max_call_depth` and `max_output` on `run_blob` beyond the cases above;
topic-scoped permission tokens; concurrent `run_blob` from multiple threads; a free-threaded
(`3.14t`) interpreter (abi3 wheels are not built for it today).

## 4. Compile source and run registry capsules from Python

### 4.1 (a) Compile Crush SOURCE from Python [tested]

New in `lib.rs`, backed by `crush-lang-sdk` with `default-features = false`, features
`polyglot-python` and `stdlib` (no net/tcp/term/repl/gpu; no `crush-aot`):

* `compile_source(source, polyglot_lower=False) -> bytes` (a CVM1 blob, same bytes `run_blob` takes).
* `compile_file(path, lib_paths=None) -> bytes`, resolving `import`s against the file's directory and
  `lib_paths`. It deliberately uses `ImportOptions::new`, **not** `with_crush_path`, which reads the
  `CRUSH_PATH` environment variable (`import_system.rs:187`); import resolution should come from the
  caller, not the environment.
* `blob_caps(blob) -> (declared, used)`: manifest permissions and what the bytecode can actually
  request (`capabilities_used`).

Cost [tested]: wheel size **1.02 MB -> 5.72 MB** (release `maturin build`, manylinux_2_39 on this box),
because the SDK drags in the frontend, the python walker's parser and the stdlib caps. Compiling
`yaml-crush`'s 1 100-line library plus its test took about 17-20 ms.

### 4.2 (b) Running published capsules from Python [tested]

`nixpt/yaml-crush` v0.2.0 and `nixpt/jsonq-crush` v0.3.0 (and `nixpt/facet` v0.3.1, jsonq's git dep,
pinned by its `capsule.lock` rev `1af8fab6`) were cloned into a scratch directory as untrusted
data and only read and compiled; their code runs in the VM, which has no `@python` in either.

New `run_capsule(blob, grants, args=None, fs_root=None, ...)`: `grants` is the capsule's
`[capabilities] required` list from `capsule.toml`; it
1. registers the SDK's real host caps (`HostCapsBuilder`): `sys.args`, `sys.exit`, pure stdlib caps, and
   a **read-only** filesystem rooted at `fs_root` only when `grants` contains `fs.*`;
2. sets `Quotas::allowed_caps = grants + ambient caps` (ambient = built-ins/stdlib/`always`, from
   `effects::catalog()`), so the VM refuses anything else even if registered;
3. refuses to start when the SDK's preflight (`Runtime::missing_grants`) or the declaration check
   (`effects::undeclared`, what `crush-pkg check` does) says the bytecode can request something not
   granted (`ValueError`, before anything runs);
4. returns output even when the program ends in `sys.exit(n)` (`exit_code`).

Results (`tests/research/capsule_yaml.py`, `capsule_jsonq.py`):

* **yaml v0.2.0, zero caps**: its own `tests/test_yaml.crush` compiled with `lib_paths=[src]` and run with
  `grants=[]`: output `all yaml tests passed`, 189 933 VM steps, 10 ms.
* **jsonq v0.3.0, caps `fs.read, io.print, io.read_line, sys.args, sys.exit`**: `[".users[].name",
  "d.json", "--raw"]` gave `ada\nbob\n`; `--compact` worked; a bad query printed
  `jsonq: ... trailing input` and `exit_code == 1`.
* Negative controls, each refused as intended: removing `fs.read` from the grants raised
  `not granted: the program can request fs.read`; `fs.read("../../../../etc/hostname")` gave
  `CapFailed ... path escapes sandbox root`; `/etc/hostname` gave `absolute paths are not allowed`.
* `io.read_line` reads **the interpreter's own fd 0** (verified: piping a JSON document into the
  Python process fed jsonq). It is classed ambient (`portable`), so there is no grant to withhold. For
  an embedding in a server or notebook that is a host-input leak to the guest; flagged for review.

Not done: running the capsules' shell tests (`run-tests.sh` needs the `crush-run`/`crush-pkg`
binaries, and building the SDK's binaries is outside the build rule), `crush-pkg` dependency
resolution (the `-L` paths were given by hand), signature/registry-index verification of the capsules
(the Python side trusts whatever bytes it is given).

## 5. Recommendation for the first PyPI release (recommendation only; the release is on hold)

Facts that bear on it: no workflow in this repo builds or publishes the wheel (grep of
`publish.yml`/`release.yml` finds nothing for `crush-vm-py`; the README says CI does not run the wheel
test, CRUSH-285); `pyproject.toml` says `requires-python = ">=3.9"` but the wheel is `abi3-py311` and
tags as `cp311-abi3`, so it installs nowhere below 3.11; the local build tags `manylinux_2_39`, which
a user on an older distro cannot install. The PyPI project names `crush-vm`, `crush_vm`,
`noonoo-crush` and `crush-lang` all returned HTTP 404 today (a read-only GET; nothing was claimed).
I did not review PR #680 and did not touch it; the advice below is about the pattern, not that code.

**Should include (crush-vm, first release):**
* `run_blob` as it is today, with its smoke test run in CI.
* Optionally `compile_source` only if a parser fuzz run says its failure modes are `ValueError`
  (the loader fuzz above is small and the parser is untested; `blob_caps` is cheap and useful).
* A documented statement of the trust model: the VM is not a boundary for untrusted programs until the
  3.5 crashers are fixed.

**Should not include:**
* **Any in-process polyglot executor** (`polyglot_python="host"` or `"host-shared"`), and no
  `polyglot_python="subprocess"` default either. If a polyglot knob ships, it should refuse `@python`
  unless the caller names the mode, and docs must say "full authority of this process".
* `run_capsule`, filesystem caps and the SDK dependency (+4.7 MB) until a capsule trust policy exists
  (who may run a registry capsule with which grants; what to do with a capsule that declares
  `polyglot.*`; stdin and `io.read_line`).
* The `host_caps` default of "allow everything declared"; use default-deny, and reserve names with the
  `polyglot.` prefix so a host cap cannot grant polyglot by name.
* `max_steps`-only quota advice: document that there is no memory or wall-clock quota for pure Crush.

**Before publishing anything:** fix `requires-python` to `>=3.11`, build with a manylinux policy
(e.g. `maturin build --manylinux 2_28`), add the wheel build and smoke test to CI, and triage the
SIGSEGV/abort cases (cyclic value printing and equality, deep-nest drop, unbounded allocation) because a
Python host cannot recover from them. For `noonoo-crush`, the same: the first release should be the
guest-only surface, no polyglot.

## 6. Open security questions for the reviewer

1. Is "the Crush program is host code" an acceptable stated trust model for `host` mode, or should
   in-process polyglot not exist in a published wheel at all?
2. The watchdog uses `PyThreadState_SetAsyncExc` against a thread id read from `threading.get_ident()`
   (pyo3's abi3 `ffi` does not bind `PyThread_get_thread_ident`). Races: the async exception being
   delivered after the block ends (cleared with a second `SetAsyncExc(tid, NULL)`, not proven
   airtight), delivery inside a `finally` or a host callback invoked by the block.
3. stdout capture swaps `sys.stdout` process-wide: cross-thread capture and sentinel forgery (3.1).
   Is a per-thread capture (a custom `sys.stdout` that routes by thread id) enough, or does the
   marshaling protocol need an authenticated side channel instead of a stdout sentinel?
4. `Python::with_gil` is re-entered from the VM while `run_blob` holds the GIL for the whole run (the
   VM is never run inside `allow_threads`): other Python threads only progress when Python bytecode
   executes. Any deadlock or starvation vector, and any issue under a free-threaded build?
5. The `polyglot.python` gate is presence-only (`HostCaps::grant_polyglot`), and a host cap with that
   name satisfies it. Should the gate be an unforgeable type rather than a name?
6. The first-line prologue rewrite (`PROLOGUE_HEAD`) couples the executor to the compiler's emitted
   text. Is the `os.environ` fallback acceptable, given it is process-global?
7. Whether `io.read_line` on the interpreter's fd 0 and ambient `sys.args`/`sys.exit` are acceptable
   as "ambient" for a library embedding.
8. Impact assessment of 3.5: are the SIGSEGV/abort cases reachable from a published capsule (compiled
   by the frontend) or only from hand-built blobs? I built them from source with the normal compiler.

## 7. What is tested vs only reasoned

**Tested (reproducible from this branch):** everything tagged [tested] above, via
`tests/test_pyhost.py` (20 tests) and `tests/research/{bench_pyhost,escape_lab,quota_lab,blob_fuzz,capsule_yaml,capsule_jsonq}.py`;
the existing `tests/test_wheel.py` still passes. **Read only:** the scheduler/VM gate flow and
`PyHostCap` conversion code paths cited with file:line; PR #680's existence and draft state (not its code).
**Reasoned only:** AST filtering and per-process sandboxes (3.4.4), sentinel forgery from another thread,
free-threaded behaviour, Windows/macOS, sub-interpreters inside the Rust executor (measured only from
Python), a persistent notebook-style shared namespace, an out-of-band handle table for non-JSON values.

Not covered by CI: `crates/crush-vm-py` is excluded from the workspace and no workflow builds it, so
none of this is gated by public CI; I ran it locally (`maturin develop --release`) only.
