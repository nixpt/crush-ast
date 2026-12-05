#!/usr/bin/env bash
# post-comment.sh edits a previous comment only if github-actions[bot] wrote it AND it starts with the marker.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
expr="$(sed -n "s/.*-q '\(\.\[\] | select(.*) | \.id\)'.*/\1/p" "$HERE/../post-comment.sh")"
[ -n "$expr" ] || { echo "FAIL could not extract the jq filter"; exit 1; }
M='<!-- pheobe-review -->'
json="$(jq -n --arg m "$M" '[
 {id:1,user:{login:"github-actions[bot]",type:"Bot"},body:($m+"\nold review")},
 {id:2,user:{login:"some-other-app[bot]",type:"Bot"},body:($m+"\nforged by another app")},
 {id:3,user:{login:"a-human",type:"User"},body:($m+"\nhuman with the marker")},
 {id:4,user:{login:"github-actions[bot]",type:"Bot"},body:("other workflow quoting "+$m+" in the middle")},
 {id:5,user:{login:"github-actions[bot]",type:"Bot"},body:"unrelated bot comment"}]')"
got="$(jq -r "$expr" <<< "$json" | tr '\n' ' ')"
if [ "$got" = "1 " ]; then echo "ok   only the github-actions[bot] comment that starts with the marker is edited"; else echo "FAIL got ids: $got"; exit 1; fi
