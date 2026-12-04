#!/usr/bin/env bash
# key-proxy.py: auth check, path allowlist, extra-body merge, stream reassembly, 5xx retry.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"; P="$HERE/../key-proxy.py"
W="$(mktemp -d)"; : > "$W/pids"; trap 'kill $(cat "$W/pids") 2>/dev/null; rm -rf "$W"' EXIT
CANARY="CANARY-$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')"; TOK="local-tok"
echo '[{"tool":"read","args":{"path":"README.md"}}]' > "$W/s.json"; echo "$TOK" > "$W/tok"
fail=0; check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }
start() { # name extra-env... ; sets URL
    local n=$1; shift
    env "$@" python3 "$HERE/stub_server.py" "$W/$n.sp" "$W/s.json" "$W/$n.log" & echo $! >> "$W/pids"
    for _ in $(seq 50); do [ -s "$W/$n.sp" ] && break; sleep 0.1; done
}
proxy() { # name envs...
    local n=$1; shift
    printf '%s\n' "$CANARY" | env "$@" python3 "$P" "$W/$n.pp" "http://127.0.0.1:$(cat "$W/$n.sp")/v1" "$W/tok" "$W/$n.plog" & echo $! >> "$W/pids"
    for _ in $(seq 50); do [ -s "$W/$n.pp" ] && break; sleep 0.1; done
}
post() { curl -sS -m 20 -o "$W/out" -w '%{http_code}' -H "Authorization: Bearer ${3:-$TOK}" -H 'Content-Type: application/json' -d "$2" "http://127.0.0.1:$(cat "$W/$1.pp")${4:-/v1/chat/completions}"; }
BODY='{"model":"m","messages":[{"role":"user","content":"hi"}]}'

start a STUB_FAIL=0; proxy a PROXY_STREAM=1 'PROXY_EXTRA_JSON={"reasoning_effort":"low"}'
check "wrong local token -> 401" '[ "$(post a "$BODY" wrong)" = 401 ]'
check "other path -> 404" '[ "$(post a "$BODY" "$TOK" /v1/models)" = 404 ]'
check "stream reassembled into one tool call" '[ "$(post a "$BODY")" = 200 ] && jq -e ".choices[0].message.tool_calls[0].function | (.name==\"read\" and (.arguments|fromjson).path==\"README.md\")" "$W/out" >/dev/null'
check "upstream got stream:true, the extra field and the real key" 'jq -e ".stream==true and .reasoning_effort==\"low\" and .auth==\"Bearer $CANARY\"" "$W/a.log" >/dev/null'
check "usage carried over" 'jq -e ".usage.total_tokens==11" "$W/out" >/dev/null'
check "proxy log has no key" '! grep -q "$CANARY" "$W/a.plog"'

start b STUB_FAIL=2; proxy b
check "two 502s are retried, third try served" '[ "$(post b "$BODY")" = 200 ] && [ "$(wc -l < "$W/b.log")" = 3 ]'
start c STUB_FAIL=9; proxy c
check "persistent 502 is passed through after 3 tries" '[ "$(post c "$BODY")" = 502 ] && [ "$(wc -l < "$W/c.log")" = 3 ]'
echo '[{"say":"I will now look at the diff."}]' > "$W/say.json"
cp "$W/say.json" "$W/s.json"; start e STUB_FAIL=0
proxy e PROXY_FORCE_TOOLS=1
TBODY='{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}]}'
check "text-only reply with tools -> asked again with tool_choice=required, tool call returned" \
    '[ "$(post e "$TBODY")" = 200 ] && jq -e ".choices[0].message.tool_calls[0].function.name==\"handoff\"" "$W/out" >/dev/null && jq -s -e "length==2 and .[1].tool_choice==\"required\"" "$W/e.log" >/dev/null'
check "same text-only reply without tools is left alone" '[ "$(post e "$BODY")" = 200 ] && jq -e ".choices[0].message.content!=null" "$W/out" >/dev/null'
exit $fail
