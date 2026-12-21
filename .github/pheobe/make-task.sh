#!/usr/bin/env bash
# Write the pheobe task JSON for the review run.
#   make-task.sh <repo-dir> <out.json>
# done_when is an inline command with no file in the writable tree to tamper with. It only gives
# pheobe feedback (retry until the four headings exist). It is NOT the gate: the workflow re-checks the
# copied-out review.md with check-review.sh from the trusted tooling copy.
set -euo pipefail
repo="$(realpath "${1:?repo dir}")"; out="${2:?out}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
check="test -f review.md && test ! -L review.md && test -s review.md"
for h in "## Summary" "## Findings" "## API changes" "## Suggested tests"; do check="$check && grep -qxF '$h' review.md"; done
jq -n --rawfile task "$here/review-task.md" --arg repo "$repo" --arg run "$check" '{
  task: $task,
  done_when: {type: "command", run: $run},
  repo: $repo,
  paths_allow: ["review.md"],
  ttl: "30m",
  budget: {max_iterations: 24},
  sandbox: "strict"
}' > "$out"
