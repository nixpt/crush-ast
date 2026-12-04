#!/usr/bin/env bash
# End-to-end local run of the review pipeline with a scripted stub as the model:
# resolve the PR text, build the context, start the key proxy, run pheobe, run
# the done-when gate, then "post" the comment against a stubbed gh.
#
#   e2e.sh <pheobe-binary> <pr-number> [repo=nixpt/crush-ast] [clone-dir]
#
# Reads the real PR through `gh api` (read-only). Needs gh auth, git, jq, python3, bwrap.
set -euo pipefail
PH="$(realpath "${1:?pheobe binary}")"; PR="${2:?pr number}"; REPO="${3:-nixpt/crush-ast}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"; T="$HERE/.."
W="$(mktemp -d)"; : > "$W/pids"
trap 'kill $(cat "$W/pids") 2>/dev/null || true; git -C "$W/repo" worktree prune 2>/dev/null || true; rm -rf "$W"' EXIT
CANARY="CANARY-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
say() { printf '\n== %s\n' "$*"; }

say "1. resolve the PR and save its text as data files"
export GH_TOKEN="${GH_TOKEN:-$(gh auth token)}" REPO PR_NUMBER="$PR" CTX_DIR="$W/ctx" GITHUB_OUTPUT="$W/out.txt"
: > "$GITHUB_OUTPUT"
bash "$T/resolve-pr.sh"
cat "$GITHUB_OUTPUT"
HEAD_SHA="$(sed -n 's/^head_sha=//p' "$GITHUB_OUTPUT")"; BASE_SHA="$(sed -n 's/^base_sha=//p' "$GITHUB_OUTPUT")"
echo "title file: $(head -c 100 "$W/ctx/pr-title.txt")"; echo "body file: $(wc -c < "$W/ctx/pr-body.txt") bytes"

say "2. check out the head and build .review-context"
git clone -q --no-checkout "https://github.com/$REPO.git" "$W/repo"
git -C "$W/repo" fetch -q origin "refs/pull/$PR/head" "$BASE_SHA"
git -C "$W/repo" checkout -q --detach "$HEAD_SHA"
( cd "$W/repo" && BASE_SHA="$BASE_SHA" HEAD_SHA="$HEAD_SHA" CTX_DIR="$W/ctx" bash "$T/build-context.sh" )
ls "$W/repo/.review-context"

say "3. key proxy + scripted stub model"
python3 - "$W/up.port" <<'PY'
import socket, sys
s = socket.socket(); s.bind(("127.0.0.1", 0)); open(sys.argv[1], "w").write(str(s.getsockname()[1]))
PY
UP="$(cat "$W/up.port")"
cat > "$W/script.json" <<'JSON'
[
 {"tool":"read","args":{"path":".review-context/files.txt"}},
 {"tool":"read","args":{"path":".review-context/diff.patch","limit":60}},
 {"tool":"grep","args":{"pattern":"fn main"}},
 {"tool":"write","args":{"path":"review.md","content":"## Summary\nCanned review for the local end-to-end test.\n## Findings\nno findings\n## API changes\nnone\n## Suggested tests\nnone\n"}}
]
JSON
python3 "$HERE/stub_server.py" "$W/up.port2" "$W/script.json" "$W/log" & echo $! >> "$W/pids"
for _ in $(seq 50); do [ -s "$W/up.port2" ] && break; sleep 0.1; done
UP="$(cat "$W/up.port2")"
echo "local-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')" > "$W/token"
printf '%s\n' "$CANARY" | python3 "$T/key-proxy.py" "$W/proxy.port" "http://127.0.0.1:$UP/v1" "$W/token" & echo $! >> "$W/pids"
for _ in $(seq 50); do [ -s "$W/proxy.port" ] && break; sleep 0.1; done

say "4. task file + pheobe run (strict) + done-when"
bash "$T/make-task.sh" "$W/repo" "$T/check-review.sh" "$W/task.json"
jq '{sandbox, ttl, paths_allow, budget, done_when}' "$W/task.json"
set +e
( export PATH=/usr/bin:/bin PHEOBE_LEARNING_DIR=/nonexistent PHEOBE_MEMORY=none PHEOBE_PROVIDER=openai PHEOBE_MODEL=stub \
         PHEOBE_BASE_URL="http://127.0.0.1:$(cat "$W/proxy.port")/v1" PHEOBE_API_KEY="$(cat "$W/token")"
  timeout 120 "$PH" run "$W/task.json" --json > "$W/report.json" 2> "$W/err.txt" )
echo "pheobe rc=$?"
set -e
jq '{ok, branch, tests, summary, blocked}' "$W/report.json"
WT="$(jq -r .worktree "$W/report.json")"
echo "worktree review.md:"; head -3 "$WT/review.md"
bash "$T/check-review.sh" "$WT/review.md"
echo "upstream saw: $(python3 -c 'import json;print(sorted({json.loads(l)["auth"] for l in open("'"$W"'/log")}))' | sed "s/$CANARY/<the real key>/")"
grep -q "$CANARY" "$W/report.json" "$W/err.txt" && { echo "FAIL: key in pheobe output"; exit 1; } || echo "key absent from pheobe report and stderr"

say "5. comment step against a stubbed gh (dry run)"
cat > "$W/gh" <<'SH'
#!/usr/bin/env bash
# stub gh: one old pheobe comment by a bot, one by a human with the marker
case "$*" in
  *"--paginate"*"/comments"*) echo 4242 ;;
  *) echo "gh $*" >&2 ;;
esac
SH
chmod +x "$W/gh"
GH_BIN="$W/gh" DRY_RUN=1 GATE=pass REVIEW_FILE="$WT/review.md" MODEL=stub HEAD_SHA="$HEAD_SHA" RUN_URL=https://example.invalid/run/1 bash "$T/post-comment.sh"
GH_BIN="$W/gh" DRY_RUN=1 GATE=none REVIEW_FILE="$W/missing.md" MODEL=stub HEAD_SHA="$HEAD_SHA" RUN_URL=https://example.invalid/run/1 bash "$T/post-comment.sh" | sed -n 1,2p\;6,8p
echo; echo "e2e: ok"
