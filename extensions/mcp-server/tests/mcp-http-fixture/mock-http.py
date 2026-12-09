#!/usr/bin/env python3
"""A streamable-HTTP MCP server for the gh #645 phase-2 pane receipt.

Not a test double for the suite (the suite's mock is raw TCP in Rust, so it can
split frames and hold streams open). This one exists so a *human* can install the
extension against something real and call it from a pane:

    python3 extensions/mcp-server/tests/mcp-http-fixture/mock-http.py 8765
    LCA_MCP_SERVER_URL=http://127.0.0.1:8765/mcp lca

Answers `initialize`, `notifications/initialized`, `tools/list` and `tools/call`
as `text/event-stream` frames written **four bytes at a time**, then holds the
connection open - the shape a compliant streamable server may take, and the one
the guest must not stall on. The session id it mints is `pane-session`.
"""

import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SESSION = "pane-session"
TOOLS = [
    {
        "name": "echo",
        "description": "Echoes its text argument back.",
        "inputSchema": {
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
        },
    },
    {
        "name": "add",
        "description": "Adds two numbers.",
        "inputSchema": {
            "type": "object",
            "properties": {"a": {"type": "number"}, "b": {"type": "number"}},
            "required": ["a", "b"],
        },
    },
]


def answer(message):
    method = message.get("method", "")
    params = message.get("params") or {}
    if method == "initialize":
        return {
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "pane-mock-http", "version": "0.1.0"},
        }
    if method == "tools/list":
        return {"tools": TOOLS}
    if method == "tools/call":
        name = params.get("name")
        arguments = params.get("arguments") or {}
        if name == "echo":
            text = str(arguments.get("text", ""))
            return {
                "content": [{"type": "text", "text": f"echo: {text}"}],
                "structuredContent": {"echoed": text},
            }
        if name == "add":
            total = arguments.get("a", 0) + arguments.get("b", 0)
            return {
                "content": [{"type": "text", "text": f"{total}"}],
                "structuredContent": {"sum": total},
            }
        return {"content": [{"type": "text", "text": f"no tool {name}"}], "isError": True}
    raise KeyError(method)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):  # keep the pane quiet unless something breaks
        sys.stderr.write("mock-http: " + (fmt % args) + "\n")

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(length)
        self.log_message("%s %s", "POST", self.path)
        try:
            message = json.loads(body or b"{}")
        except json.JSONDecodeError:
            message = {}
        method = message.get("method")
        if method == "notifications/initialized":
            self.send_response(202)
            self.send_header("mcp-session-id", SESSION)
            self.send_header("content-length", "0")
            self.end_headers()
            return
        try:
            result = answer(message)
        except KeyError:
            self.send_response(200)
            payload = json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": message.get("id"),
                    "error": {"code": -32601, "message": f"no {method}"},
                }
            ).encode()
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return

        frame = (
            "data: "
            + json.dumps({"jsonrpc": "2.0", "id": message.get("id"), "result": result})
            + "\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("mcp-session-id", SESSION)
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        # Four bytes at a time: a guest that resets its frame parser per read
        # cannot reassemble this, and neither can one that expects a whole frame.
        for offset in range(0, len(frame), 4):
            piece = frame[offset : offset + 4]
            self.wfile.write(b"%x\r\n%s\r\n" % (len(piece), piece))
            self.wfile.flush()
        # The answer is complete; the stream stays open, which is allowed and is
        # exactly what the guest must not wait on. No terminal chunk.
        time.sleep(1.5)
        self.close_connection = True


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8765
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    print(f"mock-http: http://127.0.0.1:{port}/mcp", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
