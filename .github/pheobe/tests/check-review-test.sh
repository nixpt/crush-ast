#!/usr/bin/env bash
# check-review.sh must pass a good review.md and fail empty / missing / headless / symlinked ones.
set -uo pipefail
C="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/check-review.sh"
D="$(mktemp -d)"; trap 'rm -rf "$D"' EXIT
good=$'## Summary\nx\n## Findings\nno findings\n## API changes\nnone\n## Suggested tests\nnone\n'
printf '%s' "$good" > "$D/good.md"
: > "$D/empty.md"
printf "%s" "$good" | sed "s/^## API changes/## API/" > "$D/missing-heading.md"
printf '## Summary\n## Findings\n## API changes\n' > "$D/three.md"
printf '%s' "$good" > "$D/real.md"; ln -s real.md "$D/link.md"
fail=0
expect() { # want-rc file
    "$C" "$2" > /dev/null 2> "$D/err"; rc=$?
    if { [ "$1" = 0 ] && [ $rc -eq 0 ]; } || { [ "$1" = 1 ] && [ $rc -ne 0 ]; }; then
        echo "ok   rc=$rc  $(basename "$2")  $(head -c 70 "$D/err" | tr '\n' ' ')"
    else echo "FAIL rc=$rc  $(basename "$2")"; fail=1; fi
}
expect 0 "$D/good.md"; expect 1 "$D/empty.md"; expect 1 "$D/missing-heading.md"
expect 1 "$D/three.md"; expect 1 "$D/absent.md"; expect 1 "$D/link.md"
exit $fail
