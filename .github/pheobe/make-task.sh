#!/usr/bin/env bash
# Write the pheobe task JSON for the review run.
#   make-task.sh <repo-dir> <check-review.sh path> <out.json>
set -euo pipefail
repo="$(realpath "${1:?repo dir}")"; check="$(realpath "${2:?check script}")"; out="${3:?out}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
jq -n --rawfile task "$here/review-task.md" --arg repo "$repo" --arg run "bash '$check' review.md" '{
  task: $task,
  done_when: {type: "command", run: $run},
  repo: $repo,
  paths_allow: ["review.md"],
  ttl: "30m",
  budget: {max_iterations: 24},
  sandbox: "strict"
}' > "$out"
