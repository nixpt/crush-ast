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
8. One run per PR at a time (`cancel-in-progress: false`: a push while a review runs queues one follow-up).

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
  proves the proxy did use it. Run against a deliberately disabled isolation the same probe fails (negative control).
- Not testable on a developer box without root: the hosted-runner properties (sudoers, iptables, hidepid) are only
  tested in that CI job (and in a container with `NET_ADMIN` for development).

## Residual risks

- Same-repo only. A collaborator's branch can still carry hostile text; the label (triage rights) is the trust gate.
  The workflow file itself comes from the PR's ref on `pull_request` (GitHub's model: anyone who can push a branch can
  change it and reach repo secrets). If that matters, put the key in an environment with required reviewers.
- The model can read any file `pheobe-run` can read (the checkout, world-readable system files) and can talk to the
  proxy: it can spend the key through the proxy, within the request, token and model caps above.
- The kernel and unix sockets are shared: a local kernel exploit, or a world-accessible daemon socket (D-Bus system
  bus), is outside this design. The VM is throwaway and the job token is read-only.
- `actions/checkout` and `upload/download-artifact` are pinned by sha; nothing else third-party runs in the review job.
- Rendered markdown from the model can contain links and images; `@`-mentions are defused, size is capped.

## Upstream pheobe changes that would still be welcome

- run `verify` and `done_when` through the same sandbox ladder as `bash` (they run on the host today);
- resolve every file-tool path, relative ones too, beneath the worktree (reject `..` and symlink escapes, e.g. `openat2` `RESOLVE_BENEATH`);
- `paths_allow` as an exact or `/`-boundary match, not a string prefix;
- scrub the environment of model-run commands; replace the `"sudo "` substring guard with the sandbox;
- treat a text-only reply as a nudge, not the end of the run (reported as `max_turns`).

## To switch it on

1. Repo secret `PHEOBE_API_KEY` (the model key).
2. A label named `pheobe-review`. Adding it to a same-repo PR starts a review; later pushes re-review while the label stays.
3. Manual runs: `gh workflow run pheobe-review.yml -f pr=<n> [-f sha=<commit>] [-f post_comment=true]`.
4. The workflow has to be on the default branch first: the tooling is read from the base ref.

## Model

The workflow hard-codes `nvidia-deepseek-v4-1-flash-nvfp4` at `https://api.packet.ai/v1`. The intended
`redhatai-kimi-k3-nvfp4` did not answer on 2026-12-04 (HTTP 502 after 121 s, then silence) and is listed with
`supports_tools: false`; pheobe needs tool calls. Change `PHEOBE_MODEL` at the top of the workflow when that model
serves. The endpoint cuts a request at about 120 s without bytes, so the proxy streams upstream.
Runs take 10 to 25 minutes; the job limit is 45 minutes and pheobe's own limit 30.
