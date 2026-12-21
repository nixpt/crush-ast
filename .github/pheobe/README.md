# pheobe-review (trial)

`.github/workflows/pheobe-review.yml` runs [pheobe](https://github.com/nixpt/pheobe) 1.4.1 as a pull-request
reviewer. It reads the PR diff, writes `review.md`, and a second job posts that file as one comment (edited in
place on later runs, found by the hidden marker `<!-- pheobe-review -->` and its author `github-actions[bot]`).
It never pushes, opens a PR or changes code.

## Threat model

Assume the model is hostile: PR text, code, comments and fixtures are untrusted prompt input, and pheobe 1.4.1
lets the model run arbitrary commands on the host. Only its `bash` tool is in a sandbox; its `verify` tool and
the `done_when` command run with `sh -c` on the host (network, all processes), `write`/`edit` can leave the
worktree (`paths_allow` is a string prefix: `review.mdz/../../x` passes), and `read` follows `../`. On a hosted
runner the pheobe user has passwordless `sudo`, which would reach the key in the proxy's memory. So the design
makes "the model runs any command as the pheobe user" harmless.

### What the hosted image does to this (found in review, now handled)

GitHub's Ubuntu image makes `/usr/local/bin`, `/opt` and `/usr/share` world-writable (hundreds of thousands of
entries; the setup step prints the breakdown), puts `/usr/local/bin` before `/usr/bin` in `PATH`, and puts the
runner user in the `docker` group (docker is root). A model running as `pheobe-run` could therefore plant a `sudo`,
`jq` or `bash` that the runner user runs a moment later, or the runner could use docker to read the job's secrets.
Design points 9 to 12 close that.

## Design (review job)

1. **Tooling from the base ref.** On `pull_request` the scripts in `.github/pheobe/` are checked out from the PR's
   base sha (on dispatch: the default branch), then copied to a read-only directory. The code under review is
   checked out separately as data. A PR cannot change the scripts that handle the key or post the comment.
2. **A separate unprivileged user** `pheobe-run` (`isolate.sh setup`): no sudo, no login shell, no docker group,
   own home with its own copy of the checkout and the pinned pheobe at `/opt/pheobe/pheobe` (root-owned, 0555,
   verified against the pin and the release `SHA256SUMS`, no cache). The runner's home is closed (`go-rwx`),
   `ptrace_scope` is raised, `/proc` is remounted `hidepid=2` when the VM allows it.
3. **Egress** (`isolate.sh egress`): `iptables`/`ip6tables` owner rules let `pheobe-run` reach only
   `127.0.0.1:<proxy port>`; everything else, including the metadata endpoint and other loopback ports, is rejected.
4. **The key** lives only in `key-proxy.py` (stdin, non-dumpable, run as the runner user). pheobe gets a per-run
   random token and the proxy URL. The proxy serves exactly `POST /v1/chat/completions`, overwrites the model
   name with the pinned one, caps `max_tokens`, refuses `n>1`, bad or oversized `Content-Length`, counts requests
   (200) and upstream calls (400) per run, and serves one request at a time.
5. **The runner loses root** (`isolate.sh drop-sudo`): `/etc/sudoers.d/*` is replaced by one rule that lets the
   runner user start commands as `pheobe-run` only; `sudo -n true` is asserted to fail. This happens after setup
   and before the model runs.
6. **Nothing the model wrote is executed.** `done_when` is an inline `grep` chain (feedback for the model only).
   The real gate runs afterwards, from the frozen tooling, on `review.md` copied out by `safe-copy.py`: every path
   component opened with `O_NOFOLLOW`, regular files only (no FIFO, device, symlink), 200 000 byte cap, copied by
   file descriptor. All `pheobe-run` processes are killed before the copy. The comment job reads only the artifact.
7. Permissions: the review job has `contents: read, pull-requests: read`; only the `comment` job has
   `pull-requests: write` and it has no key and no model. The key exists only in the proxy step. No `${{ }}` in `run:`.
9. **Nothing outside its home is writable for `pheobe-run`.** `setup` (as root) removes world-write from every
   file and directory outside `/tmp`, `/var/tmp`, `/dev/shm`, `/run` (sticky or scratch areas), on every local
   mount, and `assert` re-checks as `pheobe-run` with `find -writable`, failing on any hit. `/opt/pheobe` cannot be
   renamed aside.
10. **No docker.** The runner user is removed from the docker group, docker and containerd are stopped and their
    sockets set `0600`; `docker info` is asserted to fail for the runner user and for `pheobe-run`, and neither may
    connect to the sockets. Other privileged groups, writable unit/cron/pam/sudoers directories and setuid
    binaries are listed in the job log; the groups and the writable directories are asserted.
11. **Runner-side commands after the model are not found by name.** The steps use
    `shell: /usr/bin/bash --noprofile --norc -eo pipefail {0}`, `PATH=/usr/sbin:/usr/bin:/sbin:/bin`, absolute
    paths for `sudo`, `kill`, `pgrep`, `python3`, `cat`; the post-run work is `collect.sh` from the frozen tooling.
12. **The kill is fail-closed.** `kill -s KILL -- -1` (and a direct `kill(2)`) as `pheobe-run`, repeated until `ps -U pheobe-run` shows no live process (zombies are dead);
    if it never is, the run is discarded and `review.md` is not read. `pheobe-run` is in `cron.deny` and `at.deny`.
    Unix sockets (not covered by iptables): daemons nothing needs are stopped (snapd, multipathd, iscsid, uuidd),
    other path sockets are made root-only, and `assert` lists every listening socket, tries to connect as
    `pheobe-run`, and fails on anything outside a small allowlist (D-Bus system bus, journal, resolver, userdb).
13. **No DNS for the model.** systemd-resolved answers any user that can reach its sockets or `resolve1` on the D-Bus
    system bus, and sends the queries upstream: a data channel (and it shows every query on the box). `setup` makes
    every path socket root-and-runner-group only (`chgrp <runner gid>`, `0660`) except the journal ones, so
    `pheobe-run` cannot reach resolved, userdb or the system bus; `assert` proves no name lookup, no
    `resolvectl query`, no D-Bus `ResolveHostname` works for it, and (with `ISOLATE_EXPECT_DNS=1`) that the runner user
    still resolves names, which the key proxy needs for its upstream. `pheobe-run` needs no DNS: its only
    destination is the proxy's literal loopback address. Socket connects are tried as STREAM, DGRAM and SEQPACKET.
14. **The kill check is not blind.** `/proc` is mounted `hidepid=2,gid=<runner gid>` so the runner sees every
    process, and the check also runs as `pheobe-run` itself (`ps -U`, real uid, zombies ignored). A positive control in `assert`
    starts a `pheobe-run` sleeper, requires the check to see it, and requires the kill to remove it.
15. Smaller: both sudo implementations (sudo.ws, sudo-rs; `/etc/sudoers-rs*` removed) are asserted to fail for both
    users; the setuid bit is removed from everything but the sudo that starts `pheobe-run` and asserted;
    file capabilities are listed; docker and containerd units are masked; only sticky DIRECTORIES are exempt from the
    sweep, and none of those `pheobe-run` can write into may be on the original `PATH` or the runner home.
16. **Sockets are only ever narrowed (hardening round).** The original mode, owner and group of every path socket are
    recorded before setup touches it. A world-writable socket (resolved, userdb, the system bus) becomes
    `root:<runner group> 0660` (the runner had access through "other" and keeps it); every other socket loses only its
    "other" bits (and its group bits if the group is one of pheobe-run's). The assert compares before/after for the
    runner, pheobe-run and an unrelated uid and fails if any got MORE access or an owner changed.
17. **No file capabilities, and a sudo pheobe-run cannot execute.** `setcap -r` on every binary that has one
    (snap-confine, gst-ptp-helper, ping ...); asserted none is runnable by pheobe-run. The sudo that stays is
    `root:<runner group> 4750`: pheobe-run cannot exec it, the runner still starts pheobe-run through it.
18. **The process check counts threads and fails closed.** `ps -L`: a zombie leader whose other threads keep running
    (main thread called `SYS_exit`) is alive. A missing user, a `ps` error or a failing sudo hop is "no answer" (exit
    3), never "0 processes". Positive controls in `assert`: a zombie-leader-with-live-thread fixture must be counted
    and killed; `none-left` must fail for a missing user and for a failing hop. `kill_all` runs Python with `-I -S`.
    pheobe runs with RLIMIT_NPROC 4096 (hard limit too). Own cgroup + `cgroup.kill` is NOT done: root is dropped
    before pheobe starts, and moving processes into a root-created cgroup needs write access to the root cgroup;
    the kill loop stays the mechanism.
19. **no_new_privs on the whole pheobe tree.** `run` starts pheobe as `setpriv --no-new-privs bash -c 'ulimit -u N && exec ...'`:
    every descendant (the model's `verify` commands, the bwrap sandbox of its `bash` tool, anything it forks)
    inherits the flag, so no setuid, setgid or file-capability binary gains anything, on any mount (squashfs `/snap`,
    `/var`, a home tree) and on any image a later runner version ships. The strip of setuid bits (item 15) and
    capabilities (item 17) stays as a second layer. Probe checks, read from the REAL pheobe process's
    `/proc/<pid>/status` and `limits` (found by walking up from a `verify` command): `NoNewPrivs: 1`; the same inside
    the sandboxed `bash` tool; a setuid-root and a setgid-shadow fixture (copies of `id`) that give euid 0 / egid
    shadow outside the wrapper give nothing inside it; `Max processes 4096 4096`; bwrap still starts and runs a command
    in its own mount namespace under it. **setgid (round-4 N6) is therefore moot**: the setgid-shadow fixture is the
    assert that backs that. The `ulimit` is chained with `&&`, so a failing `ulimit` aborts instead of running
    unlimited.
20. **The process count excludes by pid, not by name** (the hop's own shell and its direct child), is bounded in time
    and fails closed on timeout (a stopped or hung hop is "no answer"); the hosted assert runs a hop that sleeps
    longer than the timeout and requires `none-left` to fail.
21. One run per PR at a time (`cancel-in-progress: false`: a push while a review runs queues one follow-up).

| file | role |
|---|---|
| `isolate.sh` | user, egress, sudo removal, assertions, running pheobe as `pheobe-run` |
| `install-pheobe.sh` | pinned release, sha256 checked twice, installed root-owned |
| `key-proxy.py` | the key holder and hardened relay; also streams upstream, retries 5xx, forces a tool call when a reply has none (pheobe 1.4.1 ends a run on a text-only reply) |
| `safe-copy.py` | non-following copy-out of `review.md` |
| `check-review.sh` | the gate: regular non-empty file with the four headings |
| `resolve-pr.sh`, `build-context.sh`, `make-task.sh` | PR text as data, `.review-context/`, the task JSON |
| `post-comment.sh` | posts or edits the comment (author `github-actions[bot]` and marker at the start) |
| `review-task.md` | the review prompt |
| `calibrate.sh` | the four calibration runs by dispatch (after merge) |
| `tests/` | `isolation-probe.sh` (hostile-model probe), `proxy-test.sh`, `safe-copy-test.sh`, `comment-filter-test.sh`, `check-review-test.sh`, `e2e.sh`, `stub_server.py` |

## Proof

- Job `pheobe-isolation-selftest` (runs on every PR that touches `.github/pheobe/` or the workflow, no key, no
  secrets) does the same setup on a hosted runner and runs `tests/isolation-probe.sh`: a scripted model uses
  pheobe's own `verify`, `write`, `edit` tools to try `sudo` (obfuscated past pheobe's substring guard), the
  internet, the metadata endpoint, the upstream behind the proxy, process memory (as itself and via sudo), the
  runner's file-command files (`GITHUB_ENV`, `GITHUB_OUTPUT`, `GITHUB_PATH`), the frozen tooling, and leaves a
  symlink, a huge file and a FIFO where `review.md` should be. A canary key sits in the proxy; the probe also
  proves the proxy did use it. It also PLANTS look-alike `sudo`, `jq`, `pkill`, `pgrep`, `bash`, `python3`, `cat`
  in every `PATH` directory, `/opt` and `/usr/share`, leaves a forking respawner behind, and then runs the real
  post-run step (`collect.sh`) with a hostile `PATH`: the probe fails if a write succeeded or a planted file ran.
  The job log also shows what the image looked like.
- Which defence does each check exercise? `tests/negative-controls.sh <control> <pheobe-bin>` removes ONE defence
  from a patched copy and requires the probe to go red on exactly the expected check(s), nothing else; the CI job
  `pheobe-isolation-controls` runs both on a hosted runner:
  - `pinning-off`: `collect.sh` without its `PATH` pin, sweep on. The model plants look-alikes in a sticky `/tmp`
    directory (the sweep cannot reach it); only the pin stops the runner-side steps from running them. Red:
    "no planted binary ran in the post-run steps (PATH pinning)" only.
  - `nnp-off`, `sudo-open` (kept sudo left 4755), `nproc-off`, `pth-off` (plain `python3 -c` in `kill_all`, with a
    model-written `.pth` that the assert first proves a plain python would run): each red on exactly its own check.
  - `socket-widen`, `caps-left`, `zombie-leader`: the old widening socket loop, no `setcap -r`, and the thread-blind
    process check. Each must turn the probe red on exactly one `isolate assert FAILED:` line (the controls compare
    those lines as well as the red probe checks).
  - `sweep-off`: sweep removed, pin on. Red: the `assert` (pheobe-run can write /usr/local/bin ...) and "the model
    could not write a look-alike ..." only.
- Not testable on a developer box without root: the hosted-runner properties (sudoers, iptables, hidepid) are only
  tested in that CI job (and in a container with `NET_ADMIN` for development).

## Residual risks

- **The isolation protects the key from the MODEL, not from people who can push a branch.** On `pull_request` the
  workflow YAML comes from the PR's merge ref, so anyone who can push a branch to this repo can rewrite it (drop the
  label condition, change `TOOLING_REF`, add a step that prints the secret) and receive `secrets.PHEOBE_API_KEY`
  without any label. Mitigation, in place: the `review` job declares `environment: pheobe`, the key is an
  environment secret of `pheobe`, and that environment requires a reviewer's approval before the job starts. A PR
  that drops the `environment:` line gets no key (an environment secret is only given to jobs that name the
  environment), and one that keeps it waits for approval. The approver must read the workflow and `.github/pheobe`
  diff of the PR before approving, since approving releases the key to whatever that YAML runs; the environment
  does not restrict branches or forbid self-review, so the gate is that approval step.
- Same-repo only (the `scope` and `review` jobs skip fork PRs). A collaborator's branch can still carry hostile text.
- The model can read any file `pheobe-run` can read (the checkout, world-readable system files) and can talk to the
  proxy: it can spend the key through the proxy, within the request, token and model caps above.
- The sweep is also what protects the actions' own post steps (`actions/checkout`'s post step finds `git` by name on
  the job's unpinned `PATH`); the pin only covers our steps.
- OPEN, out of scope here: N5 (the sweep and writability assert do not scan tmpfs: `/run`, `/dev/shm`), pheobe in its
  own cgroup with `cgroup.kill`, any tunnel or base-URL change. The key's exposure to workflow-YAML writers is gated
  behind the `pheobe` environment.
- Unprivileged user namespaces stay enabled (bubblewrap needs them): a kernel residual.
- The kernel is shared and some root daemons remain reachable by every user: the D-Bus system bus (polkit-gated),
  the journal, systemd-resolved and userdb varlink sockets are allowlisted. A local kernel exploit, or a polkit or
  D-Bus service bug, is outside this design. The VM is throwaway and the job token is read-only.
- `actions/checkout` and `upload/download-artifact` are pinned by sha; nothing else third-party runs in the review job.
- Rendered markdown from the model can contain links and images; `@`-mentions are defused, size is capped.

## Upstream pheobe changes that would still be welcome

- run `verify` and `done_when` through the same sandbox ladder as `bash` (they run on the host today);
- resolve every file-tool path, relative ones too, beneath the worktree (reject `..` and symlink escapes, e.g. `openat2` `RESOLVE_BENEATH`);
- `paths_allow` as an exact or `/`-boundary match, not a string prefix;
- scrub the environment of model-run commands; replace the `"sudo "` substring guard with the sandbox;
- treat a text-only reply as a nudge, not the end of the run (reported as `max_turns`).

## To switch it on

1. Environment `pheobe` with a required reviewer, and the secret `PHEOBE_API_KEY` (the model key) stored as an
   environment secret of `pheobe`, not a repo secret. Only the `review` job uses the environment; the `scope`,
   `pheobe-isolation-selftest` and `pheobe-isolation-controls` jobs need no key and run without approval.
2. A label named `pheobe-review`. Adding it to a same-repo PR queues a review, which then waits for the reviewer's
   approval of the `pheobe` environment and runs once approved. Later pushes queue another review (and another
   approval) while the label stays.
3. Manual runs: `gh workflow run pheobe-review.yml -f pr=<n> [-f sha=<commit>] [-f post_comment=true]`.
4. The workflow has to be on the default branch first: the tooling is read from the base ref.

## Model

The workflow hard-codes `nvidia-deepseek-v4-1-flash-nvfp4` at `https://api.packet.ai/v1`. The intended
`redhatai-kimi-k3-nvfp4` did not answer on 2026-12-04 (HTTP 502 after 121 s, then silence) and is listed with
`supports_tools: false`; pheobe needs tool calls. Change `PHEOBE_MODEL` at the top of the workflow when that model
serves. The endpoint cuts a request at about 120 s without bytes, so the proxy streams upstream.
Runs take 10 to 25 minutes; the job limit is 45 minutes and pheobe's own limit 30.
