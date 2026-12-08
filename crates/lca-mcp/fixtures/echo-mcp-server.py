#!/usr/bin/env python3
"""A one-tool MCP server over newline-delimited stdio JSON-RPC (gh #53).

Phase-1 fixture only: `initialize`, `tools/list` (one `echo` tool), and
`tools/call`. Unknown methods answer a JSON-RPC error; anything
unparseable is ignored, the way a tolerant server treats line noise.

Knobs for the lifecycle rows (gh #632), all optional:
  `--delay <seconds>`  wait before answering `initialize` (a slow handshake).
  `--tag <word>`       name the listed tool `<word>` (which generation landed).
  `--pidfile <path>`   write this process's pid first (a kill receipt).
  `--fail-initialize`  answer `initialize` with a JSON-RPC error, then keep
                       running (the handshake-failure leak receipt: the child
                       must be killed, so the pid must be gone).
  `--crash-on-call`    handshake and list normally, then **exit** when a
                       `tools/call` arrives without answering it (the runtime
                       crash receipt: the row must stop claiming connected).
"""
import json
import os
import sys
import time

ARGS = sys.argv[1:]
DELAY = 0.0
TAG = "echo"
if "--delay" in ARGS:
    DELAY = float(ARGS[ARGS.index("--delay") + 1])
if "--tag" in ARGS:
    TAG = ARGS[ARGS.index("--tag") + 1]
FAIL_INIT = "--fail-initialize" in ARGS
CRASH_ON_CALL = "--crash-on-call" in ARGS
if "--pidfile" in ARGS:
    with open(ARGS[ARGS.index("--pidfile") + 1], "w", encoding="utf-8") as handle:
        handle.write(str(os.getpid()))


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = request.get("method")
        request_id = request.get("id")
        if method == "initialize":
            if DELAY:
                time.sleep(DELAY)
            if FAIL_INIT and request_id is not None:
                send({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32603, "message": "handshake refused"},
                })
                # Stay alive: a server that dies on its own proves nothing about
                # whether the host killed it.
                time.sleep(60)
                return
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}, "resources": {}},
                    "serverInfo": {"name": "echo", "version": "0.1.0"},
                },
            })
        elif method == "tools/list":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "tools": [
                        {
                            "name": TAG,
                            "description": "Echoes its text argument back.",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "text": {"type": "string"}
                                },
                            },
                            "annotations": {"readOnlyHint": True},
                        }
                    ]
                },
            })
        elif method == "resources/list":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "resources": [
                        {
                            "uri": "echo://greeting",
                            "name": "greeting",
                            "description": "A hello.",
                            "mimeType": "text/plain",
                        },
                        {
                            "uri": "echo://bytes",
                            "name": "bytes",
                            "mimeType": "application/octet-stream",
                        },
                    ]
                },
            })
        elif method == "resources/templates/list":
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "resourceTemplates": [
                        {"uriTemplate": "echo://{name}", "name": "named"}
                    ]
                },
            })
        elif method == "resources/read":
            uri = request.get("params", {}).get("uri", "")
            if uri == "echo://greeting":
                content = [{"uri": uri, "mimeType": "text/plain", "text": "hello, resource"}]
            elif uri == "echo://bytes":
                content = [{"uri": uri, "mimeType": "application/octet-stream",
                             "blob": "YmluYXJ5LWJ5dGVz"}]
            elif uri.startswith("echo://"):
                content = [{"uri": uri, "mimeType": "text/plain",
                             "text": "hello, {0}".format(uri[len("echo://"):])}]
            else:
                send({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32002, "message": "unknown resource"},
                })
                continue
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"contents": content},
            })
        elif method == "tools/call":
            if CRASH_ON_CALL:
                # Die the way a crashing server does: the reply never comes and
                # the pipe closes (gh #632's runtime terminal class).
                os._exit(1)
            params = request.get("params", {})
            arguments = params.get("arguments", {})
            text = arguments.get("text", "")
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "content": [{"type": "text", "text": "echo: {0}".format(text)}]
                },
            })
        elif request_id is not None:
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32601, "message": "unknown method: {0}".format(method)},
            })


if __name__ == "__main__":
    main()
