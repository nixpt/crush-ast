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
# hardening for a hostile token holder
echo '[{"tool":"read","args":{"path":"README.md"}}]' > "$W/s.json"
start g STUB_FAIL=0; proxy g PROXY_MODEL=pinned-model PROXY_MAX_TOKENS=100 PROXY_MAX_REQUESTS=4
check "suffix path /v1/anything/chat/completions -> 404" '[ "$(post g "$BODY" "$TOK" /v1/anything/chat/completions)" = 404 ]'
check "GET-style other path /v1/chat/completions/x -> 404" '[ "$(post g "$BODY" "$TOK" /v1/chat/completions/x)" = 404 ]'
check "client model name is overwritten by the pinned one" '[ "$(post g "$BODY")" = 200 ] && jq -s -e "last.model==\"pinned-model\"" "$W/g.log" >/dev/null'
check "max_tokens absent -> capped value sent" 'jq -s -e "last.max_tokens==100" "$W/g.log" >/dev/null'
check "max_tokens above the cap is clamped" '[ "$(post g "{\"model\":\"m\",\"max_tokens\":999999,\"messages\":[]}")" = 200 ] && jq -s -e "last.max_tokens==100" "$W/g.log" >/dev/null'
check "n>1 is refused" '[ "$(post g "{\"model\":\"m\",\"n\":5,\"messages\":[]}")" = 400 ]'
check "non-JSON body is refused" '[ "$(post g "not json")" = 400 ]'
check "negative Content-Length is refused" '[ "$(curl -sS -m 5 -o /dev/null -w "%{http_code}" -H "Authorization: Bearer $TOK" -H "Content-Length: -1" -X POST --data-binary "" "http://127.0.0.1:$(cat "$W/g.pp")/v1/chat/completions")" = 411 ]'
check "oversized Content-Length is refused" '[ "$(curl -sS -m 5 -o /dev/null -w "%{http_code}" -H "Authorization: Bearer $TOK" -H "Content-Length: 99999999" -X POST --data-binary "" "http://127.0.0.1:$(cat "$W/g.pp")/v1/chat/completions")" = 413 ]'
# 4 budgeted requests: the model one, the clamp one, n>1 and non-JSON each took one
check "request budget: further requests get 429" '[ "$(post g "$BODY")" = 429 ]'
check "budget refusals reach the log, no key in it" 'grep -q "request budget" "$W/g.plog" && ! grep -q "$CANARY" "$W/g.plog"'
# body bound and socket timeout
start h STUB_FAIL=0; proxy h PROXY_MAX_BODY=2000 PROXY_SOCKET_TIMEOUT=1
BIG="$(python3 -c 'print("{\"model\":\"m\",\"messages\":[{\"role\":\"user\",\"content\":\"" + "a"*3000 + "\"}]}")')"
check "a body above PROXY_MAX_BODY is refused (413)" '[ "$(post h "$BIG")" = 413 ]'
check "the default body cap is about a model context (2 MB), not 8 MB" 'grep -q "2 \* 1024 \* 1024" "$P" && ! grep -q "8 \* 1024 \* 1024" "$P"'
check "an idle client is cut off after the socket timeout" 'python3 -c "
import socket,time
s=socket.create_connection((\"127.0.0.1\",$(cat "$W/h.pp")),3); s.settimeout(6)
s.sendall(b\"POST /v1/chat/completions HTTP/1.1\\r\\nHost: x\\r\\n\")
t=time.time()
try: d=s.recv(10)
except Exception: raise SystemExit(1)
raise SystemExit(0 if d==b\"\" and time.time()-t<5 else 1)"'
exit $fail
