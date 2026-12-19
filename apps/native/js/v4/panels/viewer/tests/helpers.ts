import { nativeExample, replay as validate } from "../../../eval/native-wire";
import {
  createRoot,
  type Commit,
  type HostAck,
  type HostRequest,
} from "../../../src";
import type { ViewerSnapshot } from "../contract";

export function fixture(): ViewerSnapshot {
  return {
    model: {
      ticket: "1",
      project: "p",
      composition: "c",
      name: "Launch Film",
      fit: true,
      shownZoom: 0.54,
      quality: "auto",
      effectiveQuality: 0.5,
      canvasLost: false,
      showControls: true,
      empty: false,
      selectionCount: 2,
    },
    host: {
      presentation: "Docked",
      frame: { resource: "synthetic:last-good", loading: false, failed: false },
      source: null,
      interaction: "idle",
      transport: {
        time: 2.75,
        timecode: "00:00:02:22",
        spokenTime: "2 seconds, 22 frames",
        duration: "00:00:20:00",
        playing: false,
        looping: false,
      },
    },
  };
}
export function recorder() {
  const commits: Commit[] = [];
  const root = createRoot(async (c) => {
    commits.push(structuredClone(c));
    return { accepted: true, revision: c.baseRevision + 1 };
  });
  return { root, commits };
}
export const binaries = () => ({
  ui: nativeExample("pm-panel-viewerchrome", "v4_panel_wire"),
  model: nativeExample("pm-panel-viewerchrome", "v4_wire"),
});
export const replay = (commits: Commit[]) =>
  validate(commits, { program: binaries().ui });
export function ack(r: HostRequest, value?: HostAck["value"]): HostAck {
  return { ...r, revision: r.expectedRevision, accepted: true, value };
}
export async function modelWorker() {
  const proc = Bun.spawn([binaries().model], {
    stdin: "pipe",
    stdout: "pipe",
    stderr: "pipe",
  });
  const reader = proc.stdout.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = "";
  async function line(): Promise<any> {
    while (!buffer.includes("\n")) {
      const next = await reader.read();
      if (next.done)
        throw new Error(
          `Model wire stopped: ${await new Response(proc.stderr).text()}`,
        );
      buffer += next.value;
    }
    const at = buffer.indexOf("\n");
    const result = JSON.parse(buffer.slice(0, at));
    buffer = buffer.slice(at + 1);
    return result;
  }
  const model = await line();
  return {
    model,
    async request(value: unknown) {
      proc.stdin.write(JSON.stringify(value) + "\n");
      proc.stdin.flush();
      return line();
    },
    async close() {
      proc.stdin.end();
      await proc.exited;
      reader.releaseLock();
    },
  };
}
