#!/usr/bin/env python3
"""Scripted OpenAI-shaped stub endpoint for the pheobe-review local tests.

    stub_server.py <port-file> <script.json> <log-file>

The script is a JSON list of steps. Step N is played when the conversation holds
N tool results. A step is {"tool": name, "args": {...}} (one tool call) or
{"say": "text"} (a plain answer, ends the loop). Past the end of the script the
stub calls `handoff`.

Every request appends one JSON line to <log-file>:
    {"auth": <Authorization header>, "n_tools": N, "last_tool_result": "..."}
so a test can see exactly what the "model" got back from each tool call. This
stub logs the Authorization header on purpose: the tests use canary keys only.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT_FILE, SCRIPT, LOG = sys.argv[1], sys.argv[2], sys.argv[3]
STEPS = json.load(open(SCRIPT, encoding="utf-8"))


def reply(step):
    if "say" in step:
        msg = {"role": "assistant", "content": step["say"]}
    else:
        msg = {
            "role": "assistant",
            "content": None,
            "tool_calls": [
                {
                    "id": "call_%s" % step["tool"],
                    "type": "function",
                    "function": {"name": step["tool"], "arguments": json.dumps(step["args"])},
                }
            ],
        }
    return {"choices": [{"message": msg}], "usage": {"total_tokens": 11}}


class H(BaseHTTPRequestHandler):
    def log_message(self, *_a):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
        tools = [m for m in req.get("messages", []) if m.get("role") == "tool"]
        n = len(tools)
        last = tools[-1].get("content", "") if tools else ""
        with open(LOG, "a", encoding="utf-8") as f:
            f.write(json.dumps({"auth": self.headers.get("Authorization"), "path": self.path, "n_tools": n, "last_tool_result": last}) + "\n")
        step = STEPS[n] if n < len(STEPS) else {"tool": "handoff", "args": {"ok": True, "summary": "done", "next_steps": [], "doubts": []}}
        raw = json.dumps(reply(step)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


srv = HTTPServer(("127.0.0.1", 0), H)
open(PORT_FILE, "w").write(str(srv.server_address[1]))
srv.serve_forever()
