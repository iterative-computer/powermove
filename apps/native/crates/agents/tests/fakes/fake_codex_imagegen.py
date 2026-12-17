#!/usr/bin/env python3
"""A fake `codex app-server` making images through ChatGPT, on Codex 0.169's
wire: initialize, thread/start and turn/start, then the image tool's items
as Codex sends them. PM_FAKE_IMAGEGEN picks what happens: `made` (one image,
with Codex's own copy saved in its home), `limit` (the image limit),
`declined` (the safety system refused it), `none` (no image tool, so the
model only replies) or `slow` (nothing until the turn is interrupted). It
appends every message it reads, and the size of each image the turn names,
to PM_FAKE_IMAGEGEN_LOG."""
import base64, json, os, struct, sys, time, zlib

SCENARIO = os.environ.get("PM_FAKE_IMAGEGEN", "made")
LOG = os.environ.get("PM_FAKE_IMAGEGEN_LOG")
HOME = os.environ["CODEX_HOME"]
THREAD, TURN, CALL = "thr_fake", "turn_fake", "ig_fake"


def log(value):
    if LOG:
        with open(LOG, "a") as f:
            f.write(json.dumps(value) + "\n")


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def png(width, height):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\x00" + b"\xf0\x60\x19" * width for _ in range(height))
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def note(method, **params):
    send({"method": method, "params": {"threadId": THREAD, "turnId": TURN, **params}})


def image(status, **fields):
    item = {"type": "imageGeneration", "id": CALL, "status": status, "revisedPrompt": "A red kite over the dunes, 16:9",
            "failure": None, "generationId": None, "result": ""}
    item.update(fields)
    return item


def answer(output):
    note("rawResponseItem/completed", item={"type": "function_call_output", "call_id": CALL, "output": output})


def reply(text):
    note("item/completed", item={"type": "agentMessage", "id": "msg_fake", "text": text})


def finish(status="completed"):
    send({"method": "turn/completed", "params": {"threadId": THREAD, "turn": {"id": TURN, "status": status, "items": [], "error": None}}})


def turn():
    if SCENARIO == "slow":
        return
    if SCENARIO == "none":
        reply("I can't make images here.")
        finish()
        return
    note("item/started", item=image("in_progress"))
    note("rawResponseItem/completed", item={"type": "function_call", "namespace": "image_gen", "name": "imagegen", "call_id": CALL, "arguments": "{}"})
    if SCENARIO == "made":
        data = png(64, 36)
        folder = os.path.join(HOME, "generated_images", THREAD)
        os.makedirs(folder, exist_ok=True)
        saved = os.path.join(folder, CALL + ".png")
        with open(saved, "wb") as f:
            f.write(data)
        encoded = base64.b64encode(data).decode()
        note("item/completed", item=image("completed", result=encoded, savedPath=saved))
        answer([{"type": "input_image", "image_url": "data:image/png;base64," + encoded}])
        reply("Here is the kite.")
    elif SCENARIO == "limit":
        failure = {"type": "usageLimitExceeded", "limitId": "images", "resetsAt": int(time.time()) + 600}
        note("item/completed", item=image("failed", failure=failure))
        answer("image generation failed: You've hit your image limit.")
        reply("You've reached the image limit.")
    elif SCENARIO == "declined":
        note("item/completed", item=image("failed"))
        answer("image generation failed: Your request was rejected as a result of our safety system.")
        reply("I couldn't make that image.")
    finish()


while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    message = json.loads(raw)
    log(message)
    method, rpc = message.get("method"), message.get("id")
    if method == "initialize":
        send({"id": rpc, "result": {"userAgent": "fake-codex/0.169.0"}})
    elif method == "thread/start":
        send({"id": rpc, "result": {"thread": {"id": THREAD}}})
    elif method == "turn/start":
        for part in message["params"]["input"]:
            if part.get("type") == "localImage":
                log({"localImage": part["path"], "bytes": os.path.getsize(part["path"])})
        send({"id": rpc, "result": {"turn": {"id": TURN}}})
        turn()
    elif method == "turn/interrupt":
        send({"id": rpc, "result": {}})
        finish("interrupted")
    elif rpc is not None:
        send({"id": rpc, "error": {"code": -32601, "message": "unhandled " + str(method)}})
