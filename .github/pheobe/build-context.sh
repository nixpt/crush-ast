#!/usr/bin/env bash
# Build .review-context/ in the current checkout (at the PR head) and commit it
# on a LOCAL throwaway branch, so pheobe's worktree (cut from HEAD) contains it.
# Nothing here is pushed.
#
#   env: BASE_SHA HEAD_SHA CTX_DIR(holds pr-title.txt, pr-body.txt)
set -euo pipefail
: "${BASE_SHA:?}" "${HEAD_SHA:?}" "${CTX_DIR:?}"
MAX_DIFF="${MAX_DIFF_BYTES:-1500000}"
D=.review-context
[ ! -e "$D" ] || { echo "build-context: $D already exists in the repo" >&2; exit 1; }
git cat-file -e "$BASE_SHA^{commit}" 2> /dev/null || git fetch --no-tags --quiet origin "$BASE_SHA"
MB="$(git merge-base "$BASE_SHA" "$HEAD_SHA")"
mkdir "$D"
cp "$CTX_DIR/pr-title.txt" "$CTX_DIR/pr-body.txt" "$D/"
git diff --no-color "$MB" "$HEAD_SHA" > "$D/diff.full"
if [ "$(wc -c < "$D/diff.full")" -gt "$MAX_DIFF" ]; then
    head -c "$MAX_DIFF" "$D/diff.full" > "$D/diff.patch"
    printf '\n[diff truncated at %s bytes; read the changed files directly]\n' "$MAX_DIFF" >> "$D/diff.patch"
else
    cp "$D/diff.full" "$D/diff.patch"
fi
rm "$D/diff.full"
git diff --no-color --name-status "$MB" "$HEAD_SHA" > "$D/files.txt"
git diff --no-color --stat "$MB" "$HEAD_SHA" > "$D/stat.txt"
printf 'base: %s\nmerge-base: %s\nhead: %s\n' "$BASE_SHA" "$MB" "$HEAD_SHA" > "$D/meta.txt"
git checkout -q -B pheobe-review-context
git add "$D"
git -c user.name=pheobe-review -c user.email=pheobe-review@users.noreply.github.com \
    commit -q -m "review context (local, never pushed)"
echo "build-context: $(wc -l < "$D/files.txt") changed files, diff $(wc -c < "$D/diff.patch") bytes, merge-base $MB" >&2
