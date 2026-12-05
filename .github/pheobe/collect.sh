#!/usr/bin/bash
# Runner-side, after pheobe: turn the pheobe report into (review.md, gate result, step summary).
#
#   collect.sh <pheobe-report.json> <out-dir>
#
# Runs from the frozen tooling copy, with a pinned PATH (nothing in /usr/local or /opt is consulted)
# and without ever executing anything the model wrote. review.md is copied out as data.
# Env: PHEOBE_MODEL, PHEOBE_T0 (epoch), HEAD_SHA (optional), GITHUB_OUTPUT, GITHUB_STEP_SUMMARY.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
PH="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
report="${1:?report}"; out="${2:?out dir}"
mkdir -p "$out"
[ -f "$report" ] || echo '{"ok":false,"blocked":"pheobe did not run"}' > "$report"
wt="$(jq -r '.worktree // ""' "$report" 2> /dev/null || true)"
status="$(jq -r 'if .ok == true then "success" elif (.worktree // "") != "" then "failed" else "blocked" end' "$report" 2> /dev/null || echo blocked)"
gate=none
phome="$(getent passwd pheobe-run | cut -d: -f6)"
# a live process of the pheobe user could still rewrite review.md: no gate then. The check runs where it can see
# (as the runner with the hidepid gid, and as pheobe-run itself); it fails closed if it cannot run at all.
if ! /usr/bin/bash "$PH/isolate.sh" none-left > /dev/null 2>&1; then wt=""; echo "::error::pheobe-run still has processes (or the check could not run); not reading review.md" >&2; fi
if [ -n "$wt" ] && [ -n "$phome" ] && /usr/bin/python3 "$PH/safe-copy.py" "$wt/review.md" "$out/review.md" 200000 "$phome/"; then
    if /usr/bin/bash "$PH/check-review.sh" "$out/review.md"; then gate=pass; else gate=fail; fi
fi
[ "$gate" = pass ] || rm -f "$out/review.md"
secs=$(( $(date +%s) - ${PHEOBE_T0:-$(date +%s)} ))
echo "gate=$gate" >> "${GITHUB_OUTPUT:-/dev/null}"
{
    echo "### pheobe review"
    echo
    echo "| | |"
    echo "|---|---|"
    echo "| model | \`${PHEOBE_MODEL:-unknown}\` |"
    echo "| reviewed sha | \`${HEAD_SHA:-unknown}\` |"
    echo "| pheobe status | \`$status\` |"
    echo "| review.md gate | \`$gate\` |"
    echo "| runtime | ${secs}s |"
    if [ "$gate" != pass ]; then
        echo
        echo "**No usable review.md.** See the step log and the \`pheobe-report\` artifact."
    fi
} >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
