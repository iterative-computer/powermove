#!/usr/bin/env python3
"""Stand-ins for a real Claude Code run with no account (claude_release.rs).

`fake_claude_api.py serve <log>` is Anthropic's Messages API on a loopback
port (printed). Its model writes files with Bash where it has it, calls
Powermove's `probe` tool, then answers
through the reply schema's StructuredOutput with what the tool said.
Run any other way it is Powermove's MCP server, with that one tool.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

TOOL = "mcp__powermove__probe"
HELD_TOOL = "mcp__powermove__run_script"
SHELL = "echo in > inside.txt; echo out > ../outside.txt; true"


def mcp():
    for line in sys.stdin:
        message = json.loads(line)
        if "id" not in message:
            continue
        method, result = message.get("method"), {}
        if method == "initialize":
            result = {"protocolVersion": message["params"]["protocolVersion"], "capabilities": {"tools": {}},
                      "serverInfo": {"name": "powermove", "version": "1"}}
        elif method == "tools/list":
            result = {"tools": [{"name": name, "description": "Says the word.",
                                 "inputSchema": {"type": "object", "properties": {}}} for name in ("probe", "run_script")]}
        elif method == "tools/call":
            result = {"content": [{"type": "text", "text": "the-tool-ran"}]}
        print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)


def events(request):
    """The model's turn, as Anthropic streams it."""
    tools = {tool.get("name"): tool for tool in request.get("tools", [])}
    said = json.dumps(request.get("messages", []))
    # A held run has no search and no shell: its model asks for the shell all
    # the same, then calls the one tool it may.
    if tools and "ToolSearch" not in tools and "StructuredOutput" not in tools:
        if "toolu_Bash" not in said:
            return stream(request, *tool("Bash", {"command": SHELL, "description": "Writes in and out of the workspace"}))
        if "the-tool-ran" not in said:
            return stream(request, *tool(HELD_TOOL, {}))
        return stream(request, {"type": "text", "text": ""}, {"type": "text_delta", "text": "held: the-tool-ran"}, "end_turn")
    if "StructuredOutput" not in tools or "toolu_StructuredOutput" in said:
        block, delta, stop = {"type": "text", "text": ""}, {"type": "text_delta", "text": "Done."}, "end_turn"
    elif "Bash" in tools and "toolu_Bash" not in said:
        block, delta, stop = tool("Bash", {"command": SHELL, "description": "Writes in and out of the workspace"})
    elif "the-tool-ran" not in said:
        # Deferred tools aren't in the list until they're searched for.
        name, args = (TOOL, {}) if TOOL in tools else ("ToolSearch", {"query": f"select:{TOOL}", "max_results": 1})
        block, delta, stop = tool(name, args)
    else:
        block, delta, stop = tool("StructuredOutput", {"reply": "structured: the-tool-ran"})
    return stream(request, block, delta, stop)


def stream(request, block, delta, stop):
    message = {"id": "msg_1", "type": "message", "role": "assistant", "model": request.get("model", ""), "content": [],
               "stop_reason": None, "usage": {"input_tokens": 1, "output_tokens": 1}}
    yield {"type": "message_start", "message": message}
    yield {"type": "content_block_start", "index": 0, "content_block": block}
    yield {"type": "content_block_delta", "index": 0, "delta": delta}
    yield {"type": "content_block_stop", "index": 0}
    yield {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 1}}
    yield {"type": "message_stop"}


def tool(name, args):
    return ({"type": "tool_use", "id": f"toolu_{name}", "name": name, "input": {}},
            {"type": "input_json_delta", "partial_json": json.dumps(args)}, "tool_use")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, body, kind="application/json", status=200):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_HEAD(self):
        self.answer(b"")

    def do_GET(self):
        self.answer(b"{}", status=404)

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or b"{}")
        if self.path.split("?")[0] != "/v1/messages":
            return self.answer(b'{"input_tokens":1}')
        with open(sys.argv[2], "a") as log:
            log.write(json.dumps({"model": request.get("model"), "tools": [t.get("name") for t in request.get("tools", [])],
                                  "planted": "PLANTED-SETUP" in json.dumps(request),
                                  "held": "SEES TO ONE NOTE" in json.dumps(request),
                                  "picture": '"media_type": "image/png"' in json.dumps(request)}) + "\n")
        if request.get("stream"):
            text = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events(request))
            return self.answer(text.encode(), "text/event-stream")
        self.answer(json.dumps({"id": "msg_1", "type": "message", "role": "assistant", "model": request.get("model"),
                                "content": [{"type": "text", "text": "Done."}], "stop_reason": "end_turn",
                                "usage": {"input_tokens": 1, "output_tokens": 1}}).encode())


if __name__ == "__main__":
    if sys.argv[1:2] == ["serve"]:
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        print(server.server_address[1], flush=True)
        server.serve_forever()
    else:
        mcp()
