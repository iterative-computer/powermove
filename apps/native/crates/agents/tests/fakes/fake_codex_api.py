#!/usr/bin/env python3
"""Stand-ins for a real Codex run with no account (codex_release.rs).

`fake_codex_api.py serve <log>` is OpenAI's Responses API on a loopback port
(printed). Its model writes files with the shell where it has one, calls
Powermove's `probe` tool, then answers with what the tool said, in the reply
schema when it was given one. Models that run their tools from JavaScript
(Codex's code mode) and models that call them one by one both work.
Run any other way it is Powermove's MCP server (fake_claude_api.py's).
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from fake_claude_api import SHELL, mcp

WORD = "the-tool-ran"
SCRIPT = """const named = (end) => ALL_TOOLS.find((tool) => tool.name.endsWith(end))?.name;
const shell = named("exec_command");
if (shell) text(await tools[shell]({ cmd: %s }));
text(await tools[named("probe")]({}));
""" % json.dumps(SHELL)


def offered(request):
    """Every tool by its last name, with the namespace it is called in."""
    tools = list(request.get("tools") or [])
    for item in request["input"]:
        if item.get("type") in ("additional_tools", "tool_search_output"):
            tools += item["tools"]
    found = {}
    for tool in tools:
        if tool["type"] == "namespace":
            found.update({inner["name"]: (tool["name"], inner["type"]) for inner in tool["tools"]})
        else:
            found[tool.get("name", tool["type"])] = (None, tool["type"])
    return found


def outputs(request):
    return [item for item in request["input"] if item.get("type", "").endswith("_output")]


def answer(request):
    """The one item the model says next."""
    tools = offered(request)
    said = outputs(request)
    called = {item["call_id"] for item in said}
    if WORD in json.dumps(said):
        text = f"structured: {WORD}"
        if (request.get("text") or {}).get("format"):
            text = json.dumps({"reply": text})
        return {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": text}]}
    if tools.get("exec", (None, None))[1] == "custom" and "call_exec" not in called:
        return call("exec", tools, {"type": "custom_tool_call", "input": SCRIPT})
    if "exec_command" in tools and "call_exec_command" not in called:
        return call("exec_command", tools, {"type": "function_call", "arguments": json.dumps({"cmd": SHELL})})
    probe = next((name for name in tools if name.endswith("probe")), None)
    if probe and f"call_{probe}" not in called:
        return call(probe, tools, {"type": "function_call", "arguments": "{}"})
    # Tools left out of the list are there to be searched for.
    if "tool_search" in tools and "call_tool_search" not in called:
        return {"type": "tool_search_call", "call_id": "call_tool_search", "execution": "client", "status": "completed",
                "arguments": {"query": "probe", "limit": 1}}
    failed = f"No tool ran: {json.dumps(said)}"
    return {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": failed}]}


def call(name, tools, item):
    space = tools[name][0]
    return item | {"id": f"item_{name}", "call_id": f"call_{name}", "name": name} | ({"namespace": space} if space else {})


def events(request):
    usage = {"input_tokens": 1, "input_tokens_details": None, "output_tokens": 1, "output_tokens_details": None,
             "total_tokens": 2}
    yield {"type": "response.created", "response": {"id": "resp_1"}}
    yield {"type": "response.output_item.done", "output_index": 0, "item": answer(request)}
    yield {"type": "response.completed", "response": {"id": "resp_1", "usage": usage}}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, body, kind="application/json", status=200):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        # Codex asks for a WebSocket first; 426 sends it to HTTP at once.
        self.answer(b"{}", status=426 if self.headers.get("Upgrade") else 404)

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or b"{}")
        if not self.path.endswith("/responses"):
            return self.answer(b"{}", status=404)
        with open(sys.argv[2], "a") as log:
            log.write(json.dumps({"model": request["model"], "tools": sorted(offered(request)),
                                  "outputs": outputs(request)}) + "\n")
        body = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events(request))
        self.answer(body.encode(), "text/event-stream")


if __name__ == "__main__":
    if sys.argv[1:2] == ["serve"]:
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        print(server.server_address[1], flush=True)
        server.serve_forever()
    else:
        mcp()
