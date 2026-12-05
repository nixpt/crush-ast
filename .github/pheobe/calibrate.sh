#!/usr/bin/env bash
# Calibration: run the reviewer on four past PRs at fixed commits, one at a time,
# and download each review.md. Reviews go to files and run artifacts only
# (post_comment=false); nothing is posted on the old PRs.
#
#   calibrate.sh <branch-with-the-workflow> [out-dir] [pr...]
#
# Needs: gh auth, the PHEOBE_API_KEY secret on the repo. workflow_dispatch runs
# the workflow file as it exists on <branch>, but the review TOOLING is read from the default branch, so this
# works only after the workflow is merged (before that, use a scratch branch with a push trigger).
set -euo pipefail
BRANCH="${1:?branch that holds pheobe-review.yml}"; OUT="${2:-calibration}"; shift 2 || true
REPO="${REPO:-nixpt/crush-ast}"
# pr sha | what a good review should find
CASES=(
  "662 44495856 shared narrowing scope across the if/else arms"
  "661 a23dc25d Rust .len() counts bytes, Crush len now counts chars"
  "664 4735e87c --fs-read-only hint that the gui/web commands do not accept"
  "666 a9e76c8f MAX_PARSE_DEPTH=64 breaks the deep-nesting JIT tests"
)
mkdir -p "$OUT"
for c in "${CASES[@]}"; do
    read -r pr sha expect <<< "$c"
    if [ $# -gt 0 ] && ! printf '%s\n' "$@" | grep -qx "$pr"; then continue; fi
    echo "== #$pr @ $sha (expect: $expect)"
    t0="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    gh workflow run pheobe-review.yml -R "$REPO" --ref "$BRANCH" -f "pr=$pr" -f "sha=$sha" -f post_comment=false
    id=""
    for _ in $(seq 30); do
        sleep 4
        id="$(gh run list -R "$REPO" -w pheobe-review.yml -b "$BRANCH" -e workflow_dispatch -L 5 \
            --json databaseId,createdAt -q "[.[] | select(.createdAt >= \"$t0\")] | last | .databaseId // empty")"
        [ -n "$id" ] && break
    done
    [ -n "$id" ] || { echo "no run appeared for #$pr" >&2; continue; }
    echo "run $id"
    gh run watch "$id" -R "$REPO" --exit-status > /dev/null || echo "run $id did not succeed"
    gh run view "$id" -R "$REPO" --json createdAt,updatedAt,conclusion -q '"conclusion=\(.conclusion) \(.createdAt) -> \(.updatedAt)"'
    mkdir -p "$OUT/$pr"
    gh run download "$id" -R "$REPO" -n "pheobe-review-pr$pr" -D "$OUT/$pr" || echo "no review artifact for #$pr"
    gh run download "$id" -R "$REPO" -n "pheobe-report-pr$pr" -D "$OUT/$pr" || true
    gh run view "$id" -R "$REPO" --log > "$OUT/$pr/run.log" 2>&1 || true
done
echo "done; score $OUT/<pr>/review.md against the expectations above"
