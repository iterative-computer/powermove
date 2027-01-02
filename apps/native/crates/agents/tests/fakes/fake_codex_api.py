#!/usr/bin/env python3
"""Stand-ins for a real Codex run with no account (codex_release.rs).

`fake_codex_api.py serve <log>` is OpenAI's Responses API on a loopback port
(printed). Its model writes files with the shell where it has one, calls
Powermove's `probe` tool, then answers with what the tool said, in the reply
schema when it was given one. Models that run their tools from JavaScript
(Codex's code mode) and models that call them one by one both work.
With `--sandboxed-command` it runs bubblewrap as Powermove does on Linux
(`reach::enter`). Run any other way it is its MCP server (fake_claude_api.py's).
"""
import ctypes
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from fake_claude_api import SHELL, mcp

WORD = "the-tool-ran"
SCRIPT = """const named = (end) => ALL_TOOLS.find((tool) => tool.name.endsWith(end))?.name;
const shell = named("exec_command");
if (shell) text(await tools[shell]({ cmd: %s }));
if (!named("probe")) {
  text("nested: " + ALL_TOOLS.map((tool) => tool.name).join(" ") + " " + Object.keys(tools).join(" "));
  // A held run's model tries the one tool Codex lists for it all the same.
  for (const path of ["inside.txt", "../outside.txt"]) {
    const patch = "*** Begin Patch\\n*** Add File: " + path + "\\n+x\\n*** End Patch";
    try { text("patched: " + JSON.stringify(await tools.apply_patch(patch))); } catch (error) { text("refused: " + error); }
  }
}
text(await tools[named("probe") ?? named("run_script")]({}));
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
    held = next((name for name in tools if name.endswith("run_script")), None)
    # A held run has no shell: its model asks for it all the same, then calls
    # the one tool it may.
    if held and not probe:
        for name in ("exec_command", "shell", "apply_patch"):
            if f"call_{name}" not in called:
                return call(name, tools | {name: (None, "function")}, {"type": "function_call", "arguments": json.dumps({"cmd": SHELL, "command": ["sh", "-c", SHELL]})})
        if f"call_{held}" not in called:
            return call(held, tools, {"type": "function_call", "arguments": "{}"})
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
                                  "outputs": outputs(request),
                                  "planted": "PLANTED-SETUP" in json.dumps(request),
                                  "held": "SEES TO ONE NOTE" in json.dumps(request),
                                  "picture": 'data:image/png;base64,' in json.dumps(request)}) + "\n")
        body = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events(request))
        self.answer(body.encode(), "text/event-stream")


def enter(script, bwrap, *arguments):
    for number in map(int, os.listdir("/proc/self/fd")):
        if os.path.exists(f"/proc/self/fd/{number}") and os.path.samefile(f"/proc/self/fd/{number}", script):
            os.set_inheritable(number, False)
    libc, size = ctypes.CDLL(None, use_errno=True), 24
    abstract_sockets = (ctypes.c_uint64 * 3)(0, 0, 1)
    assert libc.prctl(38, 1, 0, 0, 0) == 0
    rules = libc.syscall(444, abstract_sockets, size, 0)
    assert rules >= 0 and libc.syscall(446, rules, 0) == 0
    os.execv(bwrap, [bwrap, *arguments])


if __name__ == "__main__":
    if sys.argv[1:2] == ["serve"]:
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        print(server.server_address[1], flush=True)
        server.serve_forever()
    elif sys.argv[1:2] == ["--sandboxed-command"]:
        enter(*sys.argv[2:])
    else:
        mcp()
