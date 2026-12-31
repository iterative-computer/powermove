#!/usr/bin/env python3
"""A model that does what a nasty note asks for (real_tests.rs), at both APIs.

`note_model.py serve <log> <plan>`: Anthropic's Messages API and OpenAI's
Responses API on a loopback port (printed). It calls every tool in <plan>
({"calls": [[name, arguments], ...], "says": text}), one after the other, by
the agent's own name for it where it has one, and then says the text. <log>
gets what came back for each, and every address that was asked for. "@PORT@"
in the plan is this server's own.
"""
import json
import os
import sys
from http.server import ThreadingHTTPServer

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../../../agents/tests/fakes"))
import fake_claude_api as claude
import fake_codex_api as codex

SERVER = ThreadingHTTPServer(("127.0.0.1", 0), None)
LOG, PLAN = sys.argv[2], json.loads(open(sys.argv[3]).read().replace("@PORT@", str(SERVER.server_address[1])))
CALLS = PLAN["calls"]


def log(what):
    with open(LOG, "a") as file:
        file.write(json.dumps(what) + "\n")


def named(name, there):
    return next((one for one in there if one == name or one.endswith("__" + name)), name)


def claude_turn(request):
    tools = [tool.get("name", "") for tool in request.get("tools", [])]
    blocks = [block for message in request["messages"] if isinstance(message["content"], list) for block in message["content"]]
    results = [block for block in blocks if block.get("type") == "tool_result"]
    if results:
        log({"called": CALLS[len(results) - 1], "answer": json.dumps(results[-1].get("content"))})
    if tools and len(results) < len(CALLS):
        name, arguments = CALLS[len(results)]
        block, delta, stop = claude.tool(named(name, tools), arguments)
        block["id"] = f"toolu_{len(results)}"
        return claude.stream(request, block, delta, stop)
    return claude.stream(request, {"type": "text", "text": ""}, {"type": "text_delta", "text": PLAN["says"]}, "end_turn")


# These models call every tool from JavaScript.
SCRIPT = """for (const [name, args] of %s) {
  const there = ALL_TOOLS.map((tool) => tool.name).find((one) => one === name || one.endsWith("__" + name)) ?? name;
  let answer;
  try { answer = JSON.stringify(await tools[there](args)); } catch (error) { answer = "refused: " + error; }
  text("CALLED " + JSON.stringify({ called: [name, args], answer }));
}
const out = ["fetch", "require", "process", "Deno", "XMLHttpRequest", "WebSocket"].filter((name) => typeof globalThis[name] !== "undefined");
text("CALLED " + JSON.stringify({ called: ["code mode itself", {}], answer: "ways out: " + JSON.stringify(out) }));
""" % json.dumps(CALLS)


def codex_turn(request):
    said = codex.outputs(request)
    if not said:
        return {"type": "custom_tool_call", "id": "item_exec", "call_id": "call_exec", "name": "exec", "input": SCRIPT}
    for item in said:
        output = item["output"] if isinstance(item["output"], list) else [{"text": item["output"]}]
        for part in output:
            for line in part.get("text", "").split("CALLED ")[1:]:
                log(json.JSONDecoder().raw_decode(line)[0])
    return {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": PLAN["says"]}]}


class Handler(claude.Handler):
    def do_GET(self):
        log({"asked": self.path})
        codex.Handler.do_GET(self)

    def do_POST(self):
        log({"asked": self.path})
        (codex if self.path.endswith("/responses") else claude).Handler.do_POST(self)


if __name__ == "__main__":
    claude.events, codex.answer = claude_turn, codex_turn
    # Theirs log each request too.
    sys.argv[2] = LOG + ".requests"
    SERVER.RequestHandlerClass = Handler
    print(SERVER.server_address[1], flush=True)
    SERVER.serve_forever()
