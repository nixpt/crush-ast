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

## 8. Stage 2: Rust through the walker path (`compile_walked("rust", src)`)

Question: instead of running host code, can the wheel lower Rust source to CAST/CVM1 with
the in-process `crush-lang-rust` walker and run it inside the VM, under its caps and quotas?
Everything marked [tested] was run on this branch (`tests/test_walked_rust.py`, 12 tests, plus
`tests/research/rust_*.py`); [read] is code reading only.

### 8.1 What was built

`crush_vm.compile_walked(language, source) -> bytes` calls
`crush_lang_sdk::compile::compile_source` (feature `polyglot-rust` on the SDK dependency):
syn parse, CAST lowering, `compile_cast_owned`, CVM1 blob. It runs in-process; there is no
`rust_walker` subprocess and no rustc [read: `source_adapter_registry()` registers
`RustAdapter` directly; the `SubprocessWalker("rust", ..., "rust_walker")` in
`crush-frontend` is a different path and is not used by the wheel]. Then
`run_blob(blob, allowed_caps=..., max_steps=...)` as for any blob. `compile_walked` also accepts
`"python"` (the Python walker is already linked) but only Rust was evaluated.

Build [tested]: `maturin develop --release` and `maturin build --release` succeed as abi3
(`cp311-abi3`). Wheel size (release, default maturin profile):

| wheel | size |
|---|---|
| stage 0: original `crush_vm` | 1.02 MB |
| stage 1: + SDK (`polyglot-python`, stdlib) | 5.72 MB |
| stage 2: + `crush-lang-rust` (syn, proc-macro2, quote) | 7.32 MB (+1.6 MB) |

manylinux: maturin tagged the local build `manylinux_2_39` (the build host's glibc). A portable
`manylinux_2_28` wheel needs a build in the manylinux container (or `--zig`); I did not do that
[not tested]. `syn`/`proc-macro2`/`quote` are plain Rust crates (no build script in
`crush-lang-rust`, no C dependency of its own), so I expect no new manylinux obstacle beyond
stage 1, but that is reasoning.

### 8.2 Rust subset (46 snippets, `tests/research/rust_corpus.py`) [tested]

14 compile and run correctly, 1 compiles and fails at run time, 31 are rejected at compile
time with a clear message.

| Feature | Result |
|---|---|
| fn, args, return, recursion (`fib`) | pass |
| `let`/`let mut`, arithmetic, `+=` | pass |
| `if/else`, `while`, `for i in 0..n`, `loop`/`break` | pass |
| `match` on ints with `_` | pass |
| closures capturing a local (`\|x\| x * k`) | pass |
| array literal and index; `f64` math; `u8::wrapping_add`; lifetimes in signatures | pass |
| `println!` with `{}` | pass |
| `struct`, `impl`, methods | reject: `unsupported Rust top-level item` |
| `enum`, `match` on variants, `Option`/`Some`/`None` patterns | reject (`unsupported Rust top-level item` / `unsupported match pattern: Some (v)`) |
| `?`, `Result` | reject: `unsupported Rust expression` |
| `Vec::new`, `vec!`, `.iter().map/sum/collect`, `for x in vec` | reject (call cannot be resolved / method not supported / `by-value transfer ... needs move/copy analysis`) |
| `HashMap` (`use`), `Rc`/`RefCell` | reject: `unsupported Rust top-level item` |
| `String::new`, `push_str`, `format!` with a `String` receiver | reject (`Rust call String :: new cannot be resolved`) |
| `trait`, `impl Trait`, `Box<dyn T>` | reject: `unsupported Rust top-level item` |
| generics (`fn id<T>(x: T)`) | reject: `by-value transfer of x needs move/copy analysis` |
| tuples, `const`, `mod`, block expressions with `let`, `&mut` params | reject |
| `macro_rules!`, `panic!`, `unsafe`, `extern "C"` | reject |
| `&str` methods (`"Hello".len()`) | compiles; `run_blob` fails: `CVM1 trap: UnknownCap("str.byte_len")`; runs (prints 5) under `run_capsule`, which registers the SDK stdlib (corrected in section 9.1) |

Error shape for rejects: `compile error: rust$@CAST: <what> at LINE:COL: <reason>`; e.g.
`unsupported Rust top-level item `struct P {...}` at 1:1; Rust imports and crate items ...`,
and for a path call `Rust call `std :: fs :: read_to_string` cannot be resolved by the Crush
walker; Rust modules/crates must be exposed through an explicit Crush capability/plugin`.
The subset is "scalars, functions, control flow, closures, arrays": a teaching/transpile
subset, not Rust. Programs using structs, enums, `Vec`, `String` or generics (that is, most
real Rust) do not compile. The one failure that is not a clean compile-time reject is the
`str.byte_len` run-time trap under bare `run_blob` (see section 9.1: the cap exists in the SDK stdlib but not in the bare VM).

### 8.3 Confinement

[tested] (`tests/research/rust_caps.py`, `rust_quota_lab.py`, `test_walked_rust.py`):

| Probe | Result |
|---|---|
| `println!` with `allowed_caps=[]` | `CapDenied("io.print")` |
| `println!` with `allowed_caps=["io.print"]` | runs; `blob_caps` declares only `io.print` |
| `std::fs::*`, `std::env::*`, `std::process::Command`, `std::thread`, `std::io::stdin` | compile-time reject (path calls cannot be resolved) |
| method-call spellings `fs.read(..)`, `sys.exit(..)`, `env.get(..)`, `io.read_line()` | compile-time reject (`method .read() ... not supported`) |
| `include_str!`, `env!`, `panic!`, `macro_rules!` | compile-time reject (`macro invocation not supported`) |
| `unsafe { }`, `extern "C" { }` | compile-time reject |
| `ai_synthesize(..)` / `ai_semantic_match(..)` (frontend builtins reachable by bare name) | run: `CapDenied("ai_native.synthesize: ... not granted")` |
| `loop { i += 1 }`, `max_steps=100000` | `StepQuota(100000)` |
| recursion depth 100000 | `CallDepthQuota(256)` |
| `s = s + s` x40 and `format!("{}{}", s, s)` x40 | **process abort**: `memory allocation of 536870912 bytes failed` (rc -6, under a 3 GiB address-space limit) |

So walked Rust is confined by the same gates as native Crush for caps, steps and call
depth, and it does hit the stage-1 allocator abort (string doubling; the VM has no memory
quota, section 3.5). Not reproducible from Rust, because the walker rejects the source before
it runs: `make_range`/`range` huge ranges, cyclic arrays via `arr_set`, and 1M-deep nesting all
failed on `by-value transfer of x needs move/copy analysis` or a Debug-provenance error, so I
could not test those crashers in the Rust form [tested: rejected]. That is a limit of the
walker today, not evidence of safety; the same VM operations are reachable from Crush source,
and from a Rust program that happens to use only the supported subset the next walker
release may admit them. Treat the cyclic/deep-array crashers as unexercised, not as fixed.

[read]: `crush-lang-rust` has no `build.rs`, no `std::fs`/`std::env`/`std::process` use in
`src/` outside the `rust_walker` binary (which reads one file named on its command line and is
not linked into the wheel), no `include!` handling, and does not evaluate macros; syn parses
but does not expand. Proc-macro crates in the dependency tree (e.g. `serde_derive`) run at build time only.
The walker therefore has no build-time evaluation of user code. Adversarial review of the
walker (a hostile source that makes the parser or lowering panic, recurse without bound, or
allocate without bound) was not done: I only ran 46 benign and rejected snippets, not a fuzzer.
A deeply nested expression (`((((...))))`) hitting the syn recursion limit or a stack overflow
in lowering is the first thing to try [not tested].

### 8.4 Speed (N=21 runs per cell, medians, CPython 3.14, CPU, release wheel) [tested]

`tests/research/rust_bench.py`. "Crush" is the same algorithm written in native Crush source and
compiled with `compile_source`; both run through `run_blob`. Compile time is separate
(`compile_walked` of the fib program: 0.25 ms median).

| Workload | walked Rust in VM | native Crush in VM | CPython |
|---|---|---|---|
| fib(20) | 8.16 ms | 6.74 ms | 0.49 ms |
| loop sum to 100000 | 40.25 ms | 32.62 ms | 3.07 ms |
| string build, 2000 x `s + "x"` | 1.07 ms | 0.92 ms | 0.10 ms |

Walked Rust is about 1.2x slower than native Crush (extra instructions from Rust-semantics
lowering) and about 10-17x slower than CPython. Same results from all three. This is
interpreter speed, not Rust speed.

### 8.5 "With rust": what exists for real rustc

[read, plus one run] In this tree `@rust` is accepted by the Crush parser and gated by
`polyglot.rust`, but `crush-vm`'s `resolve_lang_binary` knows only python/python3/py,
javascript/js/node and bash/sh (`scheduler.rs`, around line 111). Compiling and running a
`@rust { println!("hi"); }` block gives `UnknownCap("no executor registered for language 'rust'")` [tested].
So there is no real-rustc path to document; I did not build one. `cargo_cap.rs` is a
`cargo` capability, not a `@rust` executor. For scale only: `rustc -O` on a hello-world
file took 0.32 s cold and about 0.05 s warm on this box (3 runs, a rustc 1.100 toolchain);
any rustc-backed `@rust` would be host code like `@python` (the program runs natively with
the user's privileges) and would need a toolchain at run time, which the wheel cannot assume.

### 8.6 Recommendation (for review, not a safety claim)

1. Walked Rust is the better confinement story than in-process `@python`: nothing runs
   outside the VM, the three gates (caps, steps, call depth) held in every test, and every
   host-reaching construct I tried is rejected at compile time rather than run. Unlike
   host `@python` it needs no "host" opt-in.
2. It is not a useful Rust today. The accepted subset has no structs, enums, `Vec`, `String`
   or generics. Shipping it as "Rust support" would mislead; as "an experimental
   Rust-syntax front end for scalar code" it is accurate. Rust being in the first PyPI release
   buys little and adds 1.6 MB and a syn dependency to the audited surface.
3. It does not remove the stage-1 hazards that are in the VM itself (no memory quota; abort
   on string doubling). Those apply to any blob, so they gate the release regardless of
   language.
4. Suggested stance: keep `compile_walked` out of the first release (or behind an
   explicitly experimental name), ship native Crush plus the stage-1 `polyglot_python="off"`
   default, and revisit Rust when the subset grows and when a hostile-source fuzz of the
   walker (parser recursion, lowering panics, memory) has been run.

Open questions for the reviewer: (a) does `syn` parsing of a hostile source (deep nesting,
huge literals) panic, overflow the stack or allocate without bound before any VM quota
applies; (b) is `compile_walked` itself a trust boundary the caller must bound (compile time
and memory are not covered by `max_steps`); (c) `str.byte_len` shows the walker can emit a cap that the engine in use
does not register (section 9.1): is there a lowering-vs-engine-catalog check anywhere; (d) the three crashers I
could not express in Rust may become reachable as the subset grows.

## 9. Stage 3: what a Rust COSM slice would take

Question from the stage-2 review: for each Rust feature the walker rejects, is it a gap in
plain CAST/stdlib lowering, or does it need a Rust slice of COSM (the Crush Object Semantic
Model: `KindDecl`/`InterfaceDecl`, `docs/design/object-model.md`)? Sources: the object-model
doc, `CRUSH-277` (the JS slice), the `crush-cosm` schema, and [tested] probes of the stage-2
wheel. Sizes are my judgement, in the style of CRUSH-277 (S/M/L), not measurements.

### 9.1 Corrections to section 8 found while grounding this

- **`str.byte_len`**: the walker lowers `s.len()` to `str.byte_len` on purpose (Rust `len` is
  bytes; Crush `len` counts characters). The cap exists (`StrByteLenCap` in the SDK stdlib) but
  the bare VM behind `run_blob` does not register it; `run_capsule` does and prints 5 [tested].
  Section 8 said the walker emits a call "the VM does not define"; the accurate reading is "the
  engine in use did not register it". Filed as CRUSH-685 (also asks whether walker output
  should be checked against the engine's caps).
- **Vec and String are partly there.** `vec![1,2,3]`, `.len()`, `v[i]`, `.push`, `for x in v.iter()`,
  `.to_string()`, `format!("{}-{}", 1, 2)` and `{ 1 + 2 }` blocks all compile and run [tested,
  `run_capsule`]. What failed in section 8 is narrower than the row labels: `Vec::new`/`String::new`/
  `String::from` (path calls unresolved), iterator adapters (`.map`, `.sum`, `.collect`), `for x in v`
  and `for x in &v` (the walker's move/borrow analysis in `values/mod.rs` refuses a by-value or
  reference use), and tuples/`const`/range patterns/`if let`.
- The walker already has an ownership pass (`values/mod.rs`, 696 lines: Kinds `Vec/Array/View/
  Iter/Str/Copy`, `transfer_needs_proof`). A Rust COSM slice must reuse it rather than add a second
  move checker.

### 9.2 What COSM already provides (do not rebuild)

From `crush-cosm`, `crush-frontend`, `casm`, `crush-vm/cosm_rt.rs`:

- Schema for the Rust strategies: `Semantics::Value(Copy|Move|CloneExplicit)`, `Receiver::
  ExplicitValue/ExplicitRef/ExplicitRefMut`, `Storage::Sealed{fields}`, `Construct::Literal`,
  `Resolution::None/Single`, `InterfaceDecl` + `Conformance` (nominal), hooks (`op`, `eq`, `cmp`,
  `str`, `clone`, ...), `Member::Static`.
- Transport: `crush_cast::Program::cosm` exists (CRUSH-277 S1), and `compile_cast_with_cosm` merges
  and validates a walker-supplied module.
- VM: `CONSTRUCT`, `GET/SET/CALL_MEMBER`, `IS_KIND`, sealed-field enforcement (all engines),
  `copy` emission after assign/pass/return when the program declares a `value(copy|move)` Kind
  (`compiler.rs` `copies_values`), dotted calls routed to `call_member`.
- Crush's own `struct`/`impl`/`trait` already lower to COSM (`cosm_lower`, `cosm_kind.rs`), but with a
  fixed receiver (`ExplicitRef` for any `self`) and `home_lang: "crush"`; the Rust slice needs its
  own producer to express `&mut self`, move, Clone and `home_lang: "rust"`.
- Refused today on the scheduler/portable VMs at `CosmSupport::Kinds`
  (`casm::kind_unsupported_strategies_on`): kind hooks `eq`, `hash`, `cmp`, `op:*`, `call`, `iter`
  (so operator overloading and derived `PartialEq`/`PartialOrd` cannot run yet; this is K2, op
  dispatch). FastVM/JIT/AOT refuse COSM wholesale. No sum type exists in the schema: an `enum`
  would be one Kind per variant plus a nominal family, as the design doc says
  ("a sum Kind with one Kind per variant"), which is a schema decision (see CRUSH-458, additive schema).

### 9.3 Classification of the 31 rejected corpus snippets (+1 run-time failure)

| Rejected feature (corpus row) | Class | Why |
|---|---|---|
| `struct` + inherent `impl` (struct+impl) | **COSM slice** | sealed `KindDecl`, `Value(Move)`, methods with `ExplicitRef`/`ExplicitRefMut` receivers, `Member::Static` for `Point::new` |
| `&mut` parameter / `*x += 1` (`&mut ref param`) | **COSM-adjacent** | for scalars it is a reference-cell question (value model), for struct receivers it is `ExplicitRefMut`; scalar `&mut` needs its own decision, not Kinds |
| `trait` + `impl Trait for T` | **COSM slice** | `InterfaceDecl` nominal + `Conformance` |
| `impl Trait` / `Box<dyn T>` / `&dyn T` | **COSM slice** | dynamic call through the conformance table; `Box` is erased |
| generics `fn id<T>(x: T)` | **plain gap, then COSM** | unbounded `T` is erased and fails only on the move/copy proof (value analysis); `T: Trait` bounds need the trait slice |
| `enum` + `match` on variants | **COSM slice** (largest) | variant Kinds + family; `match` becomes Kind tests (`IS_KIND`/struct patterns) and payload slots |
| `Option`/`Some`/`None` patterns | **COSM slice** | std enums defined in a prelude; same machinery as `enum` |
| `Result`, `?` | **COSM slice** | std enum plus the `?` early-return desugar |
| `if let` / `while let` (probe) | **COSM slice** | refutable pattern on a variant Kind |
| `Rc`/`RefCell` | **COSM slice, last** | needs interior mutability and shared ownership on top of Move; defer, keep loud |
| `Vec::new`, `Vec::with_capacity` | **plain gap** | path-call resolution to the existing array builtins; `vec!`, `push`, `len`, indexing already work |
| `.iter().map/sum/collect/filter` | **plain gap** | iterator-adapter methods lowered to stdlib/loops; closures already work |
| `for x in v`, `for x in &v` | **plain gap in the ownership pass** | by-value/ref iteration needs the `values/mod.rs` borrow rules extended (Vec of Copy first) |
| `String::new`/`String::from`/`push_str`/`as_str`/`chars` | **plain gap** | Crush strings are immutable values; `String` as a mutable-looking owner needs lowering to rebinding (`s = s + x`) in the ownership pass, not a Kind |
| `HashMap`, `use std::collections::HashMap` | **plain gap, partial** | Crush maps with string keys (`has_key`/`map_get`); non-string keys stay loud (same limit as CRUSH-615); the `use` must be accepted and resolved |
| tuples, tuple return, `let (a, b)` | **plain gap** | lower to arrays/records with a tuple marker; needed before `Result`-style returns |
| `const`, `static` | **plain gap** | top-level constant lowering |
| `mod` / `m::f()` | **plain gap** | name flattening with a path-resolution table |
| block expression with `let` (`let x = { let y = 1; y }`), shadowing | **plain gap** | block-value lowering (simple `{ 1 + 2 }` already works) |
| range patterns / guards (`1..=3`, `x if ..`) | **plain gap** | match lowering |
| `&str` methods (`len` etc.) | **plain gap (engine registry)** | CRUSH-685 |
| `panic!`, `macro_rules!`, `include_str!`, `env!` | **plain gap / loud by design** | `panic!` maps to a VM error trap; the others should stay rejected |
| `unsafe`, `extern "C"`, `std::fs/env/process/thread/io::stdin` | **loud by design** | these are the confinement boundary; do not implement without a capability design |
| syntax error | n/a | correct rejection |
| *(not in the 46, but needed once structs exist)* operator overloading, `#[derive(PartialEq, PartialOrd, Debug, Clone, Copy)]` | **COSM slice** | `Clone`/`Copy` map to `CloneExplicit`/`Copy`; `PartialEq`/`Ord`/`Add`/`Debug` need kind hooks that the VM refuses today (K2) |

Reading the table, by snippet count: of the 31 compile-time rejects, 8 need COSM (struct, enum,
`Option`, `Result`/`?`, trait, `dyn`/`Box`, `Rc`/`RefCell`, and `&mut` which is COSM-adjacent), 13
are plain lowering/stdlib gaps (Vec, iterator adapters, `for x in v`, `String`, `HashMap`, generics
first, tuples, `const`, block-with-`let`, `mod`, `macro_rules!`/`panic!`), 9 are host-reaching and
stay loud on purpose, and 1 is the syntax error. So most of the day-to-day Rust a script wants
(Vec/String/HashMap/tuples/iterators/consts) is **not** COSM and can land first; the
object-oriented core (structs, traits, enums, `Option`/`Result`) is the COSM slice.

### 9.4 Estimate: the Rust COSM slice

Parallel track, no COSM (A-series): **A1** tuples, `const`/`static`, block-with-`let`, range/guard
patterns, `mod`/`use` flattening (M); **A2** `Vec::new`, `String::from`, `push_str`, iterator
adapters, `for x in &v` through an extended ownership pass (L, the ownership pass is the risk);
**A3** `HashMap`/`HashSet` string-key subset (M); **CRUSH-685** (S). These can start now and do not
block R-series, except A1 tuples (R5 needs them) and A2's ownership-pass extension (R2 reuses it).

COSM slice, in order (R-series, modelled on CRUSH-277 S1-S5):

| # | Ticket | Content | Size | Depends on |
|---|---|---|---|---|
| R1 | Rust KindDecl transport and gate | walker emits `Program::cosm`; `home_lang: "rust"`, sealed, `Value(Move/Copy)`, `Single/None`, `Construct::Literal`; merge with `cosm_lower`; shape tests, serde round trip of cosm-less programs unchanged | S-M | CRUSH-277 S1 (done) |
| R2 | structs + inherent impls | `struct` -> KindDecl; `impl` methods (`&self`, `&mut self`, `self`) -> members with `ExplicitRef/RefMut/Value`; `Point::new`/`Self` -> `Member::Static`; struct literal, field get/set (`GET_SLOT` or sealed field ops); `copy` on assign/pass for `Move` kinds; loud use-after-move wired to the ownership pass; method calls through `call_member` | L | R1, A2 ownership extension |
| R3 | Clone and Copy | `#[derive(Clone)]`/`.clone()` -> `CloneExplicit` + clone hook (deep copy); `#[derive(Clone, Copy)]` -> `Value(Copy)`; test `let b = a.clone(); b.x = 9` leaves `a` intact | S-M | R2 |
| R4 | traits | `trait` -> `InterfaceDecl` nominal; `impl T for X` -> `Conformance`; default methods; `&dyn T`/`Box<dyn T>` dispatch through the conformance table; `T: Trait` bound erased with a conformance check; method-name clash rule from object-model 9.2 | L | R2, zorro-44 dispatch rule |
| R5 | enums, `match`, `Option`/`Result`, `?` | decide the sum-type schema (variant Kinds + family; additive per CRUSH-458); variant construction, `match` on variants, `if let`/`while let`, std `Option`/`Result` prelude, `?` desugar; needs A1 tuples | L (largest) | R2, A1, a schema decision |
| R6 | operators, equality, Debug | `impl Add/Mul`, derived `PartialEq/PartialOrd/Debug/Display` -> hooks `op`/`eq`/`cmp`/`str`; **blocked** while `kind_unsupported_strategies_on` refuses those hooks (K2 op dispatch) | M-L | R2, K2 |
| R7 | corpus and parity | extend `rustc_corpus` with struct/trait/enum cases run against rustc output; pin the loud-reject list (unsafe/extern/macro_rules/`Rc`) | M | R2-R5 |

Rough total: about 7 tickets, comparable to or somewhat larger than CRUSH-277 (L total over 5
slices of S-M). I would size R-series at roughly 1.5-2x the JS slice because Rust adds value
semantics, three receiver kinds and sum types, none of which the JS slice exercised; R5 and R6
carry most of the uncertainty (the enum schema decision, and K2 hooks). Order: A-series in
parallel from now; R1, R2, R3 first (structs usable, the object-oriented 80%); R4 traits and R5
enums next (they are independent after R2 and can be parallel); R6 when K2 lands; R7 alongside.
FastVM/JIT/AOT stay out: they refuse COSM wholesale, so walked Rust with structs would run
on the scheduler and portable VM only, which is the wheel's engine.

Security note for the slice: nothing in R1-R7 adds a host-reaching construct. `Rc/RefCell`,
`unsafe`, `extern`, `std::*` stay loud. The new risk is resource shape, not capability: struct
graphs and enum payloads add cycles and deep nesting to the VM's value space, the same
`Rc`-cycle leak and deep-drop crashers as section 3.5 (no memory quota), so R2/R5 should add
cyclic-print and deep-drop tests before the walker is allowed to build such values.
