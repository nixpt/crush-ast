#!/usr/bin/env bash
# Post (or update) the one pheobe review comment on a PR, from a body FILE.
#
#   env: GH_TOKEN REPO PR_NUMBER MODEL HEAD_SHA RUN_URL
#        GATE   pass|fail|none  (did review.md pass check-review.sh)
#        REVIEW_FILE            path to review.md (may be missing)
#        GH_BIN (default gh)    DRY_RUN=1 prints the body and the action only
set -euo pipefail
: "${REPO:?}" "${PR_NUMBER:?}" "${MODEL:?}" "${HEAD_SHA:?}" "${RUN_URL:?}"
GATE="${GATE:-none}"; REVIEW_FILE="${REVIEW_FILE:-review.md}"
GH="${GH_BIN:-gh}"
MARK='<!-- pheobe-review -->'
body="$(mktemp)"; trap 'rm -f "$body"' EXIT
{
    echo "$MARK"
    echo "### pheobe review (trial)"
    echo "Model \`$MODEL\` · reviewed \`${HEAD_SHA:0:12}\` · [run]($RUN_URL)"
    echo
    if [ "$GATE" = pass ] && [ -s "$REVIEW_FILE" ]; then
        # model output is untrusted text: drop our marker, defuse @-mentions, cap the size
        sed -e 's/<!-- *pheobe-review *-->//g' -e 's/@\([A-Za-z0-9]\)/@\xe2\x80\x8b\1/g' "$REVIEW_FILE" | head -c 60000
        echo
        echo
        echo "_An AI review of the diff. It can be wrong; CI and humans decide. It never pushes or changes code._"
    else
        echo "pheobe did not produce a usable review for this commit (review.md missing, empty or without the four required headings, or the run failed). See the [run]($RUN_URL) for the log and report. Nothing was changed."
    fi
} > "$body"

id="$("$GH" api --paginate "repos/$REPO/issues/$PR_NUMBER/comments" \
    -q '.[] | select(.user.login=="github-actions[bot]" and (.body | startswith("<!-- pheobe-review -->"))) | .id' | tail -n 1)"
if [ -n "${DRY_RUN:-}" ]; then
    if [ -n "$id" ]; then act="edit comment $id"; else act="create a new comment"; fi
    echo "DRY_RUN: would $act on #$PR_NUMBER; body:"
    cat "$body"; exit 0
fi
if [ -n "$id" ]; then
    "$GH" api -X PATCH "repos/$REPO/issues/comments/$id" -F "body=@$body" > /dev/null
    echo "post-comment: edited comment $id" >&2
else
    "$GH" api -X POST "repos/$REPO/issues/$PR_NUMBER/comments" -F "body=@$body" > /dev/null
    echo "post-comment: created a comment" >&2
fi
