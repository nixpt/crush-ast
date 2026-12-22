# CRUSH-ZANDBOX: containing crush where crush's own model stops

Ticket CRUSH-696 (issue #696). Status: design note plus a prototype on a draft PR. Nothing here is released.
"RAN" marks a result measured on the box named in section 6; "REASONED" marks an argument not run.

## 1. Summary

crush's capability model decides which opcodes and host caps a program may use. It cannot constrain what a
granted `@lang` block does once an interpreter is running, nor what the embedding process suffers when the VM
crashes. [zandbox](https://crates.io/crates/zandbox) 0.2 (user, mount, pid, net, ipc and uts namespaces,
landlock, seccomp, cgroup v2) covers that gap on Linux. The prototype adds two opt-in features:

- `crush-vm/zandbox-polyglot`: a polyglot block runs in a zandbox sandbox whose profile is derived from the
  grants the VM resolved for the program. Strict: when a primitive is missing the block is refused.
- `crush-vm-py/sandbox`: the guest VM runs in a zandbox child (`run_blob_sandboxed`, `SandboxedWorker`).

The feature depends on zandbox 0.2 directly, not through buckets (the buckets pin predates the zandbox advisory
GHSA-3f3h-pqxc-9g5q). Default builds are unchanged.

## 2. Q1: polyglot blocks under zandbox

### Profile derivation (implemented, `crates/crush-vm/src/zandbox_exec.rs`)

Effective grants are `host-registered caps ∩ program-declared caps ∩ quota allow-list`, computed once in the VM
and passed to the executor on the request. The profile:

| Grant | Profile |
|---|---|
| any `fs.*` / `text.*` | read of the fs root (landlock) |
| a mutating `fs.*` (write, append, mkdir, rm, cp, mv, touch, symlink, chmod, temp_file) | write of the fs root |
| no `net`/`net.*` | new network namespace; with the grant, network on (no per-host filtering) |
| `env.*` | only the names the embedder allow-listed cross; otherwise cleared env |
| none of the above | nothing readable except the interpreter, system libraries and a private empty cwd |
| always | user, mount, pid, ipc, uts namespaces; no capabilities; seccomp default profile with EPERM as the deny action; `python -I`; reader output cap |
| quotas | cgroup `memory.max` and `pids.max`, wall-clock kill, `memory.swap.max=0` |

Fail closed: a missing primitive or an absent delegated cgroup parent refuses the block with a named reason.
Opting out of the cgroup is explicit (`without_cgroup`, `--polyglot-no-cgroup`). `deps` on a block are refused
rather than dropped.

### Results (RAN, real `crush-run` binaries, base vs zandbox)

| Finding | Without containment | With containment | Verdict |
|---|---|---|---|
| F7 detached grandchild outlives the run | survives the deadline | killed with the namespace; run ends at the deadline | closed |
| F10 ambient authority (environment, home, network, host filesystem) | all reachable | env reduced to PATH plus interpreter-set vars; no home; network and host paths denied; writes outside the granted root denied | closed |
| P2 module shadowing from the working directory | planted module imported | system module imported (isolated mode, empty cwd), also when the data dir is the granted root | closed |
| P1 planted cached helper binary | planted helper executes | without a grant: not found. With the data dir granted: still executes, side effects outside the root denied, its output is still trusted | blast radius closed, result integrity open |

Does containment alone neutralise the capsule-design issues (P1/P2)? Partly. P2 is closed by the interpreter
mode plus an empty cwd. P1 is not: landlock read rights include execute, so a binary inside a granted directory
runs, and the capsule then trusts its output. The capsule must verify what it executes (integrity), which is
outside any sandbox. Containment limits what a forged helper can touch.

Cost of strictness for capsules (REASONED from the runs): a contained capsule must declare and actually call the
caps it needs (env.get for its roots, fs.* for its work dir) and must find its toolchain under the readable
system paths. This is a design change for capsules that assumed ambient authority.

Tests: `crates/crush-vm/tests/zandbox_polyglot.rs` drives the real VM (9 tests: isolation, fs scoping, detached
child, slow exit holder, planted module and binary, memory quota, pids quota, strict refusal). They skip with a
message when the host cannot contain.

## 3. Q2: guest VM in a zandboxed child (Python wheel)

Prototype in `crates/crush-vm-py`: a `crush-vm-worker` binary (exec'd, so the child holds none of the host's
memory; fork without exec was rejected, REASONED: the child keeps the host heap and descriptors) speaks a small
length-prefixed protocol. The worker moves its control pipe off fd 0 and points fd 0 at /dev/null. It forks a
child per request, because PID 1 of a namespace does not die of its own SIGSEGV, and so a crash is reported as
`SandboxError` with the signal while the worker stays up. Host-cap callbacks cannot cross the process boundary
without an RPC channel, so the prototype is guest-only (matches the guest-only release shape).

### Cost (RAN, release build, medians; N = in-process 3000, spawn-per-call 300, persistent 3000)

| Case | tiny program | fib(18) program |
|---|---|---|
| in-process | 1.2 µs | 2.6 ms |
| spawn per call, no cgroup | 3.2 ms | 6.0-6.2 ms |
| spawn per call, cgroup | 3.4 ms (p90 12-13 ms) | 15-16 ms (p90 20-22 ms) |
| persistent worker | 0.21 ms | 2.9 ms |

The persistent worker costs about 0.2 ms per call over in-process, because each request forks a short-lived
child (kept for crash isolation and for leak isolation between runs); that is roughly 0.3 ms of fork cost
before the call, and the numbers are noisy on a loaded 32-core box (load about 7). Spawn per call costs 3-6 ms
more, with the cgroup teardown dominating the tail.

### Effects (RAN)

| Item | In-process | Sandboxed |
|---|---|---|
| F1 recursion crash | child process killed by SIGSEGV | `SandboxError`, host alive, next call works |
| F1 memory blow-up | abort after seconds, bounded only by an rlimit | OOM-killed in 0.2 s by the cgroup limit |
| F2 guest reads the host's stdin | guest consumed the host's line | guest sees EOF, host line intact |
| F6 GIL held during a run | other Python threads starve | other threads run (GIL released) |

Is it worth it? For a service embedding untrusted blobs, yes, and the persistent worker makes the cost small
for non-trivial programs (about 0.2 ms fixed). For tiny programs called in a hot loop, in-process remains
1000x faster, so it should stay the default and the sandboxed path an explicit call. Note: `memory.max` alone
did not bound memory on a host with swap (RAN: 512 MiB survived under a 64 MiB limit); `memory.swap.max=0`
fixed it.

## 4. Q3: can crush capsule-declared caps be the policy language for any tool?

Short answer: yes for the filesystem, network and environment axes, with two conditions. The grant vocabulary
(`fs.read`, `fs.write`, `net.*`, `env.get`, quotas) maps one to one onto landlock paths, a network namespace,
an env allow-list and cgroup limits, which is exactly the derivation above, and it is tool-agnostic: the
sandbox only needs the argv and the grants. The conditions: (1) the policy must be the user's, not the
program's. The manifest is self-declared, so the sandbox must take the intersection with an operator policy,
as it does with the quota allow-list; (2) the vocabulary has no per-host network, no per-syscall, and no
per-device axis. Those stay coarse (network on or off) until zandbox grows them.

## 5. Q4: what zandbox cannot do here, and how strict mode reports it

| Limit | Behaviour |
|---|---|
| The in-process `@python` host mode of the wheel | cannot be confined (it shares the process); only the sandboxed worker is containable |
| Non-Linux | the `zandbox-polyglot` feature is a `compile_error!`; fails closed at build time |
| Landlock missing | block refused: "landlock unavailable: kernel built without landlock (ENOSYS)" (RAN, via a seccomp-filtered launch) |
| User namespaces blocked | block refused: "user_ns unavailable: unshare(CLONE_NEWUSER) is refused (errno 1): ..." (RAN) |
| Seccomp unavailable | block refused: "spawn failed: Function not implemented" (RAN) |
| No delegated cgroup parent | block refused: "no delegated cgroup v2 parent (set ... or opt out with without_cgroup)" (RAN) |
| Bad cgroup parent | block refused naming the path (RAN) |
| Network | on or off only |
| /proc | not exposed (some interpreters probe it) |
| Execute rights follow read rights | a binary under a granted directory can run (P1) |

## 6. Box and caveats

Linux 7.3.8 x86_64, landlock ABI 11 (queried through the syscall), `kernel.unprivileged_userns_clone=1`, cgroup v2,
delegation through `systemd-run --user --scope -p Delegate=yes`. Python 3.14, node 26. Other kernels were not run.
Python wheel numbers are from a release build of the wheel; the polyglot tests ran in a debug build.

## 7. Recommendations

1. crush 0.14 polyglot default: contained, strict, deny-by-default, on Linux when the feature is on; an explicit
   opt-out flag for hosts without a delegated cgroup; bwrap/proot fallbacks and the bare Command with a warning
   (CRUSH-460) should go away or become an explicit unsafe flag. Capsules must declare env and fs needs.
2. Wheel first release: ship in-process guest-only as planned, and ship `SandboxedWorker` as an explicit opt-in
   (feature `sandbox`, a second binary). Do not make it the default until host caps have an RPC design.
3. Fix P1 in the capsule (verify what is executed). Containment does not.

## 8. Requests to other lanes (not made here)

- zandbox (yantra lane): a `swap_max` option on the cgroup profile, defaulting to 0 when `memory_max` is set; this
  prototype writes `memory.swap.max=0` on the delegated parent as a workaround. Optionally, report the fatal
  signal number of the child.
- buckets (borderland lane): consumers should depend on zandbox 0.2 directly; the buckets bump is separate.

## 9. Not done

Host-cap callbacks across the boundary; non-Linux; fork-without-exec measurements; running in CI (the
integration tests skip where the primitives are absent).
