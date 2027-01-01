#!/usr/bin/python3
"""A persistent provider. Only a user message or turn/start can produce an answer."""
import json
import os
from pathlib import Path
import re
import sys
import time

codex = "app-server" in sys.argv
session = "fixture-thread"

def record(event):
    with open("log", "a") as f:
        print(os.getpid(), event, file=f)

def send(**event):
    print(json.dumps(event), flush=True)

def connect(server):
    Path("key").write_text(server["args"][-1])

if not codex:
    config = Path(sys.argv[sys.argv.index("--mcp-config") + 1])
    connect(json.loads(config.read_text())["mcpServers"]["powermove"])
    folder = Path(os.environ["CLAUDE_CONFIG_DIR"], "projects", re.sub("[^A-Za-z0-9]", "-", os.getcwd()))
    folder.mkdir(parents=True, exist_ok=True)
    record("resume" if "--resume" in sys.argv else "start")

turn = 0
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    if codex:
        if method == "initialize":
            Path("initialized").write_text(str(os.getpid()))
            send(id=request["id"], result={})
        if method in ("thread/start", "thread/resume"):
            connect(request["params"]["config"]["mcp_servers"]["powermove"])
            record(method.split("/")[1])
            send(id=request["id"], result={"thread": {"id": session}})
        if method != "turn/start":
            continue
        assert request["params"]["threadId"] == session
        prompt = request["params"]["input"][0]["text"]
        send(id=request["id"], result={"turn": {"id": str(turn)}})
    else:
        if request["type"] != "user":
            continue
        prompt = request["message"]["content"][0]["text"]
        with (folder / (session + ".jsonl")).open("a") as f:
            print(json.dumps({"sessionId": session, **request}), file=f)
    record(prompt.splitlines()[-1])
    if Path("hold").exists():
        while Path("hold").exists():
            time.sleep(.01)
    if codex:
        send(method="item/completed", params={"threadId": session, "turnId": str(turn),
             "item": {"type": "agentMessage", "id": "a", "text": '{"reply":"Done."}'}})
        send(method="turn/completed", params={"threadId": session, "turn": {"id": str(turn), "status": "completed"}})
    else:
        send(type="result", subtype="success", session_id=session, result="Done.", usage={"output_tokens": 20 * (turn + 1)})
    turn += 1
