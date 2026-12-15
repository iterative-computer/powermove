import { useState, useEffect, useRef } from "preact/hooks";
import type { BuiltinEnv } from "powermove/builtin";
import type { FileUpload } from "./review";
import { baseURL, type Demo, type Action, type Cut } from "./aero";

export function useDemo(env: BuiltinEnv, active: boolean) {
  const [demo, set] = useState<Demo>();
  const [online, status] = useState(false);
  const current = useRef<Demo | undefined>(undefined);
  function accept(data: Demo) {
    if (
      data &&
      Array.isArray(data.history) &&
      Array.isArray(data.notes) &&
      (!current.current || data.revision > current.current.revision)
    ) {
      current.current = data;
      set(data);
    }
    status(true);
  }
  useEffect(() => {
    if (!active || !env.net) return;
    let dead = false,
      timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const res = await env.net!.fetch(baseURL + "/state", {
          timeoutMs: 2000,
        });
        if (!res.ok) throw Error();
        if (!dead) accept(JSON.parse(res.text));
      } catch {
        if (!dead) status(false);
      }
      if (!dead) timer = setTimeout(poll, 2200);
    };
    void poll();
    return () => {
      dead = true;
      clearTimeout(timer);
    };
  }, [active, env]);
  async function send(action: Action, files?: FileUpload[]) {
    if (!env.net || !current.current || !online)
      throw Error("Open the local Aero demo to reconnect.");
    const res = await env.net.fetch(baseURL + "/state", {
      method: "POST",
      timeoutMs: 3000,
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ revision: demo?.revision, action, files }),
    });
    const data = JSON.parse(res.text);
    if (!res.ok) throw Error(data.error || "Save failed.");
    accept(data);
    return data as Demo;
  }
  return { demo, online, send };
}

// Desktop only. A user action reads or applies the two title layers of the
// isolated sample. The web service cannot issue editor commands.
export async function localCut(
  env: BuiltinEnv,
  composition: string,
  apply?: Partial<Cut>,
  createBranch?: string,
): Promise<Cut> {
  if (!env.shell || !env.fs) throw Error("Open the desktop preview.");
  const root =
    (await env.fs.homeDir()) +
    "/Library/Application Support/Powermove Aero Studio/review-demo";
  const result = await env.shell.exec(
    "/usr/bin/python3",
    [root + "/native.py"],
    {
      stdin: JSON.stringify({ composition, apply, createBranch }),
      timeoutMs: 12000,
    },
  );
  if (result.code !== 0)
    throw Error(
      result.stderr.trim().split("\n").pop() ||
        "Open Launch Film in the preview.",
    );
  return JSON.parse(result.stdout);
}
