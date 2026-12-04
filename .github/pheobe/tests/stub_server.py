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

Also: a request with "stream": true gets an SSE reply (the tool call split over
several chunks); the environment variable STUB_FAIL=N makes the first N requests
answer HTTP 502, to exercise retries.
"""
import os
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT_FILE, SCRIPT, LOG = sys.argv[1], sys.argv[2], sys.argv[3]
FAIL = int(os.environ.get("STUB_FAIL", "0"))
SEEN = [0]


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
        STEPS = json.load(open(SCRIPT, encoding="utf-8"))  # re-read: a test may swap the script between runs
        tools = [m for m in req.get("messages", []) if m.get("role") == "tool"]
        n = len(tools)
        last = tools[-1].get("content", "") if tools else ""
        with open(LOG, "a", encoding="utf-8") as f:
            f.write(json.dumps({"auth": self.headers.get("Authorization"), "path": self.path, "n_tools": n, "last_tool_result": last,
                                "stream": bool(req.get("stream")), "reasoning_effort": req.get("reasoning_effort"), "tool_choice": req.get("tool_choice"), "model": req.get("model"), "max_tokens": req.get("max_tokens"), "n": req.get("n")}) + "\n")
        SEEN[0] += 1
        if SEEN[0] <= FAIL:
            self.send_response(502)
            self.send_header("Content-Length", "14")
            self.end_headers()
            self.wfile.write(b"error code: 502")
            return
        step = STEPS[n] if n < len(STEPS) else {"tool": "handoff", "args": {"ok": True, "summary": "done", "next_steps": [], "doubts": []}}
        if "say" in step and req.get("tool_choice") == "required":
            step = {"tool": "handoff", "args": {"ok": True, "summary": "forced", "next_steps": [], "doubts": []}}
        if req.get("stream"):
            msg = reply(step)["choices"][0]["message"]
            chunks = []
            if msg.get("tool_calls"):
                tc = msg["tool_calls"][0]
                a = tc["function"]["arguments"]
                chunks.append({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": tc["id"], "type": "function", "function": {"name": tc["function"]["name"], "arguments": ""}}]}}]})
                for i in range(0, len(a), 7):
                    chunks.append({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": a[i:i + 7]}}]}}]})
                chunks.append({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})
            else:
                chunks.append({"choices": [{"delta": {"content": msg["content"]}, "finish_reason": "stop"}]})
            chunks.append({"choices": [], "usage": {"total_tokens": 11}})
            raw = ("".join("data: %s\n\n" % json.dumps(c) for c in chunks) + "data: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return
        raw = json.dumps(reply(step)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


srv = HTTPServer(("127.0.0.1", 0), H)
open(PORT_FILE, "w").write(str(srv.server_address[1]))
srv.serve_forever()
