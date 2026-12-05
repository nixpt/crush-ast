#!/usr/bin/env bash
# Resolve the PR to review and save its text as DATA files. Everything arrives
# through the environment; nothing is interpolated into this script.
#
#   env: GH_TOKEN REPO PR_NUMBER INPUT_SHA(optional) CTX_DIR GITHUB_OUTPUT
#   writes: $CTX_DIR/pr-title.txt pr-body.txt; outputs head_sha base_sha
set -euo pipefail
: "${REPO:?}" "${PR_NUMBER:?}" "${CTX_DIR:?}"
OUT="${GITHUB_OUTPUT:-/dev/stdout}"
GH="${GH_BIN:-gh}"
[[ "$PR_NUMBER" =~ ^[0-9]+$ ]] || { echo "::error::pr must be a number" >&2; exit 1; }
mkdir -p "$CTX_DIR"
pr="$("$GH" api "repos/$REPO/pulls/$PR_NUMBER")"
head_repo="$(jq -r '.head.repo.full_name // ""' <<< "$pr")"
if [ "$head_repo" != "$REPO" ]; then
    echo "::error::PR #$PR_NUMBER head is not in $REPO (fork or deleted); same-repo PRs only" >&2
    exit 1
fi
head_sha="$(jq -r '.head.sha' <<< "$pr")"
base_sha="$(jq -r '.base.sha' <<< "$pr")"
if [ -n "${INPUT_SHA:-}" ]; then
    [[ "$INPUT_SHA" =~ ^[0-9a-fA-F]{7,40}$ ]] || { echo "::error::sha must be 7-40 hex characters" >&2; exit 1; }
    full="$("$GH" api "repos/$REPO/commits/$INPUT_SHA" -q .sha)"
    if ! "$GH" api --paginate "repos/$REPO/pulls/$PR_NUMBER/commits" -q '.[].sha' | grep -qx "$full"; then
        echo "::error::$full is not a commit of PR #$PR_NUMBER" >&2
        exit 1
    fi
    head_sha="$full"
fi
[[ "$head_sha" =~ ^[0-9a-f]{40}$ && "$base_sha" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::unexpected sha from the API" >&2; exit 1; }
jq -r '.title' <<< "$pr" > "$CTX_DIR/pr-title.txt"
jq -r '.body // ""' <<< "$pr" > "$CTX_DIR/pr-body.txt"
{ echo "head_sha=$head_sha"; echo "base_sha=$base_sha"; } >> "$OUT"
echo "resolve-pr: PR #$PR_NUMBER head=$head_sha base=$base_sha" >&2
