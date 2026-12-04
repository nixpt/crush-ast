#!/usr/bin/env python3
"""Loopback proxy that holds the real API key so pheobe never has it.

    key-proxy.py <port-file> <upstream-base-url> <local-token-file>

The real key arrives on stdin (one line), never in argv or the environment.
pheobe is given a throwaway local token and this proxy's URL; the proxy checks
that token and forwards POST <path>/chat/completions upstream with the real key.

Why it exists: pheobe 1.4.1 hands its own environment to every command the
model runs and its `read` tool accepts `../` paths, so a key in pheobe's
environment is readable by the model. Here the key lives only in this process,
which marks itself non-dumpable (prctl PR_SET_DUMPABLE=0) so /proc/<pid>/environ,
/proc/<pid>/mem and ptrace by the same user are refused.
"""
import ctypes
import json
import os
import sys
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

try:
    ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)  # PR_SET_DUMPABLE = 4
except Exception:
    pass

PORT_FILE, UPSTREAM, TOKEN_FILE = sys.argv[1], sys.argv[2].rstrip("/"), sys.argv[3]
KEY = sys.stdin.readline().strip()
TOKEN = open(TOKEN_FILE, encoding="utf-8").read().strip()
os.environ.pop("PHEOBE_API_KEY", None)
MAX_BODY = 8 * 1024 * 1024


class H(BaseHTTPRequestHandler):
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
        if not self.path.endswith("/chat/completions"):
            return self._send(404, b'{"error":{"message":"only chat/completions"}}')
        n = int(self.headers.get("Content-Length", "0"))
        if n > MAX_BODY:
            return self._send(413, b'{"error":{"message":"too large"}}')
        body = self.rfile.read(n)
        req = urllib.request.Request(
            UPSTREAM + "/chat/completions",
            data=body,
            method="POST",
            headers={"Content-Type": "application/json", "Authorization": "Bearer " + KEY},
        )
        try:
            with urllib.request.urlopen(req, timeout=600) as r:
                self._send(r.status, r.read(), r.headers.get("Content-Type", "application/json"))
        except urllib.error.HTTPError as e:
            self._send(e.code, e.read()[:65536])
        except Exception as e:  # network trouble: report the class only
            self._send(502, json.dumps({"error": {"message": "upstream: " + type(e).__name__}}).encode())


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
with open(PORT_FILE, "w", encoding="utf-8") as f:
    f.write(str(srv.server_address[1]))
srv.serve_forever()
