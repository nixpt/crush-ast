#!/usr/bin/env bash
# done-when gate: review.md exists, is non-empty and has the four headings.
#   check-review.sh [file]      (default: review.md)
set -euo pipefail
f="${1:-review.md}"
[ ! -L "$f" ] || { echo "check-review: $f is a symlink" >&2; exit 1; }
[ -f "$f" ] || { echo "check-review: $f does not exist" >&2; exit 1; }
[ -s "$f" ] || { echo "check-review: $f is empty" >&2; exit 1; }
missing=0
for h in "## Summary" "## Findings" "## API changes" "## Suggested tests"; do
    if ! grep -qxF "$h" "$f"; then
        echo "check-review: missing heading: $h" >&2
        missing=1
    fi
done
[ "$missing" -eq 0 ] || exit 1
echo "check-review: ok ($(wc -c < "$f") bytes)"
