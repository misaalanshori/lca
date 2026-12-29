#!/usr/bin/env python3
"""A 2026-07-28-only MCP server over stdio (gh #767).

It refuses `initialize`, answers `server/discover` and the modern requests,
names its process start in `LCA_MODERN_LOG` when set, exits after refusing
when `LCA_MODERN_EXIT=1`, and sends a request of its own during a call so the
client's no-reply rule can be checked.
"""
import json
import os
import queue
import sys
import threading
import time


def log_start():
    path = os.environ.get("LCA_MODERN_LOG")
    if path:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write(f"{os.getpid()}\n")


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def main():
    log_start()
    lines = queue.Queue()

    def reader():
        for line in sys.stdin:
            lines.put(line)

    threading.Thread(target=reader, daemon=True).start()
    while True:
        line = lines.get()
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = request.get("method")
        request_id = request.get("id")
        if request_id is None:
            continue  # notification
        if method == "initialize":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {
                    "code": -32022,
                    "message": "unsupported protocol version",
                    "data": {"supported": ["2026-07-28"]},
                },
            })
            if os.environ.get("LCA_MODERN_EXIT") == "1":
                os._exit(0)
            continue
        params = request.get("params") or {}
        meta = params.get("_meta") or {}
        if meta.get("io.modelcontextprotocol/protocolVersion") != "2026-07-28":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32020, "message": "missing _meta protocolVersion"},
            })
            continue
        if method == "server/discover":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": {"tools": {}, "resources": {}},
                },
            })
        elif method == "tools/list":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "resultType": "complete",
                    "tools": [{
                        "name": "echo",
                        "description": "Echoes its text argument.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"text": {"type": "string"}},
                        },
                    }],
                },
            })
        elif method == "tools/call":
            if os.environ.get("LCA_MODERN_PING") == "1":
                send({"jsonrpc": "2.0", "id": 999, "method": "ping"})
                time.sleep(0.3)
                replied = False
                while True:
                    try:
                        extra = lines.get_nowait()
                    except queue.Empty:
                        break
                    try:
                        message = json.loads(extra)
                    except json.JSONDecodeError:
                        continue
                    if message.get("id") == 999 and "method" not in message:
                        replied = True
                if replied:
                    send({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {
                            "resultType": "complete",
                            "content": [{"type": "text", "text": "client replied to server request"}],
                        },
                    })
                    continue
            arguments = params.get("arguments") or {}
            text = arguments.get("text", "")
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "resultType": "complete",
                    "content": [{"type": "text", "text": f"echo: {text}"}],
                },
            })
        elif method == "resources/list":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"resultType": "complete", "resources": []},
            })
        elif method == "resources/templates/list":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"resultType": "complete", "resourceTemplates": []},
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32601, "message": "method not found"},
            })


if __name__ == "__main__":
    main()
