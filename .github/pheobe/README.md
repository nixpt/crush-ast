# pheobe-review (trial)

`.github/workflows/pheobe-review.yml` runs [pheobe](https://github.com/nixpt/pheobe)
(through `nixpt/run-pheobe`) as a pull-request reviewer. It reads the PR diff,
writes `review.md`, and a second job posts that file as one comment (edited in
place on later runs, found by the hidden marker `<!-- pheobe-review -->`).
It never pushes, opens a PR or changes code.

| file | role |
|---|---|
| `review-task.md` | the review prompt (checked in, used as the task text) |
| `resolve-pr.sh` | PR number to head/base sha; PR title and body saved as data files |
| `build-context.sh` | writes `.review-context/` (diff, file list, PR text) and commits it on a local throwaway branch so pheobe's worktree has it |
| `make-task.sh` | builds the pheobe task JSON (strict sandbox, `paths_allow: review.md`, 30 min, 24 turns) |
| `check-review.sh` | the done-when gate: `review.md` exists, is non-empty, is not a symlink, has the four headings |
| `key-proxy.py` | holds the API key so pheobe never has it (see below); also streams upstream, retries 5xx and forces a tool call when a reply has none (pheobe 1.4.1 ends the run on a text-only reply) |
| `post-comment.sh` | posts or updates the comment from a body file; `DRY_RUN=1` and `GH_BIN` for tests |
| `calibrate.sh` | the four calibration runs |
| `tests/` | `security.sh`, `e2e.sh`, `check-review-test.sh`, `proxy-test.sh`, `stub_server.py` |

## To switch it on

1. Repo secret `PHEOBE_API_KEY` (the model key).
2. A label named `pheobe-review`. Adding it to a same-repo PR starts a review; later pushes re-review while the label stays.
3. Manual runs: `gh workflow run pheobe-review.yml -f pr=<n> [-f sha=<commit>] [-f post_comment=true]`.

## Trust and key handling

- Trust gate: the label (triage rights) plus same-repo head. Fork PRs are skipped; there is no `pull_request_target`. A collaborator's branch can still carry hostile text in code, comments, PR title or body; all of it is passed as data files and the prompt says so, but a prompt is not a hard boundary.
- The model's shell runs in pheobe's `strict` tier (bubblewrap, network off, only the worktree writable).
- pheobe 1.4.1 does not scrub its environment for model-run commands and its `read` tool follows `../` out of the worktree, so a key in pheobe's environment is readable by the model (`tests/security.sh <pheobe> direct`). The workflow therefore gives pheobe a throwaway loopback token and keeps the real key in `key-proxy.py` (stdin only, non-dumpable process): `tests/security.sh <pheobe> proxy` shows no route to it.
- Upstream fixes that would make the proxy unnecessary: scrub the environment of model-run commands; reject `..` and symlink escapes in the read, write and edit tools; make `paths_allow` an exact-path match.
- The job that holds the key has `contents: read, pull-requests: read`. Only the `comment` job has `pull-requests: write`, and it never sees the model or the key.

## Model

The workflow hard-codes `nvidia-deepseek-v4-1-flash-nvfp4` at `https://api.packet.ai/v1`. The intended `redhatai-kimi-k3-nvfp4` did not answer on 2026-12-04 (HTTP 502 after 121 s, then silence) and is listed with `supports_tools: false`; pheobe needs tool calls. Change `PHEOBE_MODEL` at the top of the workflow when that model serves. The endpoint cuts a request at about 120 s without bytes, so the proxy streams upstream.

Runs take 10 to 25 minutes (a reasoning model and 20 to 50 turns); the job limit is 45 minutes and pheobe's own limit 30.
