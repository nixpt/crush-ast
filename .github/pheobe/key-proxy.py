#!/usr/bin/env python3
"""Loopback proxy that holds the real API key so pheobe never has it.

    key-proxy.py <port-file> <upstream-base-url> <local-token-file> [log-file]

The real key arrives on stdin (one line), never in argv or the environment.
pheobe is given a throwaway local token and this proxy's URL; the proxy checks
that token and forwards POST <path>/chat/completions upstream with the real key.

Why it exists: pheobe 1.4.1 hands its own environment to every command the
model runs and its `read` tool accepts `../` paths, so a key in pheobe's
environment is readable by the model. Here the key lives only in this process,
which marks itself non-dumpable (prctl PR_SET_DUMPABLE=0) so /proc/<pid>/environ,
/proc/<pid>/mem and ptrace by the same user are refused. That alone does not stop root, and pheobe's
`verify` tool runs commands on the host: the workflow runs pheobe as a different unprivileged user with
egress limited to this proxy's port (see isolate.sh), and this proxy is hardened for a hostile token holder:
exact path, pinned model (PROXY_MODEL), capped max_tokens (PROXY_MAX_TOKENS), n must be 1, a request
budget (PROXY_MAX_REQUESTS, PROXY_MAX_UPSTREAM) and one request at a time.
"""
import ctypes
import json
import os
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

try:
    ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)  # PR_SET_DUMPABLE = 4
except Exception:
    pass

PORT_FILE, UPSTREAM, TOKEN_FILE = sys.argv[1], sys.argv[2].rstrip("/"), sys.argv[3]
LOG = sys.argv[4] if len(sys.argv) > 4 else ""
KEY = sys.stdin.readline().strip()
TOKEN = open(TOKEN_FILE, encoding="utf-8").read().strip()
os.environ.pop("PHEOBE_API_KEY", None)
MAX_BODY = int(os.environ.get("PROXY_MAX_BODY") or str(2 * 1024 * 1024))  # about a model context
SOCKET_TIMEOUT = float(os.environ.get("PROXY_SOCKET_TIMEOUT") or "60")
EXTRA = json.loads(os.environ.get("PROXY_EXTRA_JSON") or "{}")
STREAM = os.environ.get("PROXY_STREAM") == "1"
TRIES = 3
FORCE_TOOLS = os.environ.get("PROXY_FORCE_TOOLS") == "1"
# The token holder is assumed hostile (the model can run commands as pheobe's user), so the proxy is
# not an open relay: one pinned model, capped output, a request budget, one request at a time.
PIN_MODEL = os.environ.get("PROXY_MODEL", "")
MAX_TOKENS = int(os.environ.get("PROXY_MAX_TOKENS") or "16384")
MAX_REQUESTS = int(os.environ.get("PROXY_MAX_REQUESTS") or "200")  # client requests per run
MAX_UPSTREAM = int(os.environ.get("PROXY_MAX_UPSTREAM") or "400")  # upstream calls incl. retries
ONE_AT_A_TIME = threading.Semaphore(1)
COUNT_LOCK = threading.Lock()
COUNTS = {"requests": 0, "upstream": 0}
PATH = "/v1/chat/completions"


def budget(kind, limit):
    with COUNT_LOCK:
        if COUNTS[kind] >= limit:
            return False
        COUNTS[kind] += 1
        return True


def read_stream(r):
    """Reassemble an OpenAI SSE chat stream into one non-stream response."""
    text, calls, finish, usage, model = [], {}, None, None, None
    for raw in r:
        line = raw.decode("utf-8", "replace").strip()
        if not line.startswith("data:"):
            continue
        d = line[5:].strip()
        if d == "[DONE]":
            break
        j = json.loads(d)
        model = j.get("model") or model
        usage = j.get("usage") or usage
        for ch in j.get("choices") or []:
            delta = ch.get("delta") or {}
            text.append(delta.get("content") or "")
            for tc in delta.get("tool_calls") or []:
                c = calls.setdefault(tc.get("index", 0), {"id": "", "type": "function", "function": {"name": "", "arguments": ""}})
                if tc.get("id"):
                    c["id"] = tc["id"]
                f = tc.get("function") or {}
                if f.get("name"):
                    c["function"]["name"] = f["name"]
                c["function"]["arguments"] += f.get("arguments") or ""
            finish = ch.get("finish_reason") or finish
    msg = {"role": "assistant", "content": "".join(text) or None}
    if calls:
        msg["tool_calls"] = [calls[i] for i in sorted(calls)]
    out = {"object": "chat.completion", "model": model, "choices": [{"index": 0, "message": msg, "finish_reason": finish}]}
    if usage:
        out["usage"] = usage
    return out


def note(line):
    """One line per request: time, upstream status, seconds, sizes. Never headers or bodies."""
    if LOG:
        with open(LOG, "a", encoding="utf-8") as f:
            f.write("%s %s\n" % (time.strftime("%H:%M:%S"), line))


def ask(body, streamed, n):
    """POST body upstream with retries; returns (status, bytes)."""
    last = (502, b"{}")
    for attempt in range(1, TRIES + 1):
        if not budget("upstream", MAX_UPSTREAM):
            note("upstream call budget (%d) spent" % MAX_UPSTREAM)
            return 429, b'{"error":{"message":"upstream call budget spent"}}'
        t0 = time.time()
        req = urllib.request.Request(
            UPSTREAM + "/chat/completions",
            data=body,
            method="POST",
            headers={"Content-Type": "application/json", "Authorization": "Bearer " + KEY},
        )
        try:
            with urllib.request.urlopen(req, timeout=900) as r:
                data = json.dumps(read_stream(r)).encode() if streamed else r.read()
                note("try %d: upstream %d in %.1fs, request %d bytes, reply %d bytes" % (attempt, r.status, time.time() - t0, n, len(data)))
                return r.status, data
        except urllib.error.HTTPError as e:
            data = e.read()[:65536]
            note("try %d: upstream HTTP %d in %.1fs, request %d bytes: %s" % (attempt, e.code, time.time() - t0, n, data[:120].decode("utf-8", "replace").replace("\n", " ")))
            last = (e.code, data)
            if e.code < 500:
                break
        except Exception as e:  # network trouble: report the class only
            note("try %d: upstream error %s in %.1fs, request %d bytes" % (attempt, type(e).__name__, time.time() - t0, n))
            last = (502, json.dumps({"error": {"message": "upstream: " + type(e).__name__}}).encode())
        time.sleep(2)
    return last


def has_tool_call(data):
    try:
        return bool(json.loads(data)["choices"][0]["message"].get("tool_calls"))
    except Exception:
        return False



class H(BaseHTTPRequestHandler):
    timeout = SOCKET_TIMEOUT  # an idle or slow client cannot hold a thread for ever

    def log_message(self, *_a):  # never log request lines
        pass

    def _send(self, code, raw, ctype="application/json"):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        if self.headers.get("Authorization") != "Bearer " + TOKEN:
            return self._send(401, b'{"error":{"message":"bad local token"}}')
        if self.path != PATH:
            return self._send(404, b'{"error":{"message":"only POST /v1/chat/completions"}}')
        try:
            n = int(self.headers.get("Content-Length", ""))
        except ValueError:
            n = -1
        if n < 0:
            return self._send(411, b'{"error":{"message":"a valid Content-Length is required"}}')
        if n > MAX_BODY:
            return self._send(413, b'{"error":{"message":"too large"}}')
        if not budget("requests", MAX_REQUESTS):
            note("request budget (%d) spent" % MAX_REQUESTS)
            return self._send(429, b'{"error":{"message":"request budget spent"}}')
        body = self.rfile.read(n)
        try:
            obj = json.loads(body)
            if not isinstance(obj, dict):
                raise ValueError("not an object")
        except ValueError:
            return self._send(400, b'{"error":{"message":"body must be a JSON object"}}')
        if (obj.get("n") or 1) != 1:
            return self._send(400, b'{"error":{"message":"n must be 1"}}')
        obj.pop("n", None)
        obj.update(EXTRA)
        if PIN_MODEL:
            obj["model"] = PIN_MODEL
        for k in ("max_tokens", "max_completion_tokens"):
            if isinstance(obj.get(k), int) and obj[k] > MAX_TOKENS:
                obj[k] = MAX_TOKENS
        if not isinstance(obj.get("max_tokens"), int) and not isinstance(obj.get("max_completion_tokens"), int):
            obj["max_tokens"] = MAX_TOKENS
        streamed = False
        if STREAM:
            obj["stream"] = True
            obj["stream_options"] = {"include_usage": True}
            streamed = True
        body = json.dumps(obj).encode()
        with ONE_AT_A_TIME:
            status, data = ask(body, streamed, n)
            if FORCE_TOOLS and status == 200 and obj.get("tools") and not has_tool_call(data):
                forced = dict(obj, tool_choice="required")
                note("reply had no tool call; asking again with tool_choice=required")
                st2, d2 = ask(json.dumps(forced).encode(), streamed, n)
                if st2 == 200 and has_tool_call(d2):
                    status, data = st2, d2
        self._send(status, data)


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
with open(PORT_FILE, "w", encoding="utf-8") as f:
    f.write(str(srv.server_address[1]))
srv.serve_forever()
