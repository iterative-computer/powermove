"""Read or update only the two title layers in the isolated Launch Film preview."""
from pathlib import Path
import json, re, subprocess, sys

profile = Path.home() / "Library/Application Support/Powermove Aero Studio"
app = str(profile / "Editor/Powermove.app/Contents/MacOS/Powermove")
sequence = 0


def rpc(method, params):
    global sequence
    sequence += 1
    print(json.dumps(dict(jsonrpc="2.0", method=method, params=params, id=sequence)),
          file=proc.stdin, flush=True)
    for line in proc.stdout:
        response = json.loads(line)
        if response.get("id") == sequence:
            return response["result"]
    raise RuntimeError("Preview closed.")


def call(name, **args):
    result = rpc("tools/call", {"name": name, "arguments": args})
    if result.get("isError"):
        raise RuntimeError(result["content"][0]["text"][:200])
    text = result["content"][0]["text"]
    try:
        return json.loads(text)
    except ValueError:
        return {}


def run():
    job = json.load(sys.stdin)
    comp = job["composition"]
    private = re.fullmatch(r"aero-private-[A-Za-z0-9_-]{1,80}", comp)
    if comp not in ("Camhnuvy", "sky-title") and not private:
        raise ValueError("Open the Launch Film sample.")
    rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                           clientInfo=dict(name="aero-preview", version="1")))
    print(json.dumps(dict(jsonrpc="2.0", method="notifications/initialized")),
          file=proc.stdin, flush=True)
    call("start_session", prompt="Read or apply a Launch Film demo version")
    success = False
    try:
        if call("list_projects")["currentProjectId"] != "Pbgbvovy":
            raise ValueError("Open the Launch Film demo.")
        if private and job.get("createBranch"):
            existing = call("get_project_state")["compositions"]
            if any(c["id"] == comp for c in existing):
                # Returning to a draft must preserve edits made in the regular editor.
                job.pop("apply", None)
            else:
                call("apply_commands", compositionId="Camhnuvy", atomic=True,
                     label="Create private branch",
                     commands=[dict(type="duplicate_composition", target="Camhnuvy", id=comp),
                               dict(type="rename_composition", target=comp, name=job["createBranch"][:55])])
        state = call("get_project_state", compositionId=comp)
        layers = {l["name"]: l for l in state["layers"]}
        title, kicker = layers["Headline"], layers["Kicker"]
        y = next(p["value"] for p in title["properties"] if p["path"] == "position.y")
        original = dict(title=title["content"]["text"], position=y,
                        size=title["content"]["size"], kicker=kicker["content"]["text"])
        if "apply" in job:
            cut = {**original, **job["apply"]}
            if not (90 <= cut["position"] <= 1010 and 32 <= cut["size"] <= 180
                    and all(isinstance(cut[k], str) and 0 < len(cut[k]) <= 70 for k in ("title", "kicker"))):
                raise ValueError("Invalid title settings.")
            cmds = []
            if original["position"] != cut["position"]:
                for layer, pos in [(title, cut["position"]), (kicker, cut["position"]-96)]:
                    cmds.append(dict(type="set_property", target=layer["id"], path="position.y", value=pos))
            if (original["title"], original["size"]) != (cut["title"], cut["size"]):
                cmds.append(dict(type="set_content",target=title["id"],patch=dict(text=cut["title"],size=cut["size"])))
            if original["kicker"] != cut["kicker"]:
                cmds.append(dict(type="set_content",target=kicker["id"],patch=dict(text=cut["kicker"])))
            if cmds:
                call("apply_commands", label="Apply Launch Film title version",
                     commands=cmds, compositionId=comp, atomic=True)
        success = True
        print(json.dumps(original))
    finally:
        call("finish_session", commit=success)


if __name__ == "__main__":
    with subprocess.Popen([app, "--powermove-mcp", "--profile", str(profile)],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            run()
        finally:
            proc.stdin.close()
