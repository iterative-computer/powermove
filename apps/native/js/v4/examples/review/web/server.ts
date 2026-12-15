// A single-project, local preview. Never accepts a filesystem path, shell
// command or Powermove operation from the browser.
import { checkAttachments, type FileUpload } from "../review";
import { geist, revisionPreview, theme, wordmark } from "./revision-preview";
import { mirrorProject } from "./project";
import { join } from "node:path";
import { homedir } from "node:os";
import { mkdirSync, renameSync, writeFileSync } from "node:fs";
import { initial, update, type Action, type Demo } from "../aero";
const profile = join(
  homedir(),
  "Library/Application Support/Powermove Aero Studio",
);
const root = process.env.AERO_DEMO_DATA || join(profile, "review-demo");
mkdirSync(root, { recursive: true, mode: 0o700 });
const db = join(root, "launch.json");
const port = Number(process.env.AERO_DEMO_PORT || 47833);
const host = "127.0.0.1:" + port;
const data = Bun.file(db);
let state: Demo = (await data.exists()) ? await data.json() : initial();
function persist(next: Demo) {
  writeFileSync(db + ".tmp", JSON.stringify(next), { mode: 0o600 });
  renameSync(db + ".tmp", db);
  state = next;
}
// Refresh only the unchanged sample thread in existing preview profiles.
const sampleNote = state.notes.find(
  (n) =>
    n.id === "kicker" &&
    n.text === "Hold the kicker 6 frames longer before Headline fades in.",
);
if (sampleNote) {
  const updated = initial().notes.find((n) => n.id === sampleNote.id);
  if (updated) {
    sampleNote.text = updated.text;
    persist({ ...state, revision: state.revision + 1 });
  }
}
// The sample title comment now carries the change it asks for.
const sampleTitle = state.notes.find(
  (n) => n.id === "title" && !n.change && !n.resolved,
);
const proposed = initial().notes.find((n) => n.id === "title");
if (sampleTitle && sampleTitle.text === proposed?.text) {
  sampleTitle.change = proposed.change;
  persist({ ...state, revision: state.revision + 1 });
}
// Preserve messages from the first demo as comments on their submitted branches.
for (const b of state.branches) {
  if ("message" in b) {
    if (typeof b.message === "string" && b.message.trim() && b.submitted)
      state.notes.push({
        id: "legacy-" + b.id,
        branchId: b.id,
        frame: 0,
        text: b.message,
        source: "In app",
        author: "You",
      });
    delete b.message;
    persist({ ...state, revision: state.revision + 1 });
  }
}
function syncProject() {
  const old = state.projectSync ?? initial().projectSync;
  const next = mirrorProject(profile, root, old);
  if (
    !state.projectSync ||
    next.status !== old.status ||
    next.hash !== old.hash
  ) {
    persist({
      ...state,
      projectSync: next,
      revision: state.revision + (state.projectSync?.hash ? 1 : 0),
    });
  }
}
syncProject();
setInterval(syncProject, 2500);
const bundle = await Bun.build({
  entrypoints: [join(import.meta.dir, "app.ts")],
  target: "browser",
});
if (!bundle.success) throw Error(bundle.logs.join("\n"));
function answer(body: unknown, status = 200) {
  return Response.json(body, {
    status,
    headers: { "Cache-Control": "no-store" },
  });
}
function asset(file: string, type: string) {
  return new Response(Bun.file(file), {
    headers: {
      "Content-Type": type,
      "X-Content-Type-Options": "nosniff",
      "Cache-Control": "no-store",
      "Content-Security-Policy":
        "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'",
    },
  });
}
Bun.serve({
  hostname: "127.0.0.1",
  port,
  maxRequestBodySize: 9_000_000,
  async fetch(req) {
    const url = new URL(req.url),
      path = url.pathname;
    if (
      req.headers.get("host") !== host ||
      (req.headers.has("origin") &&
        req.headers.get("origin") !== "http://" + host) ||
      (req.headers.get("sec-fetch-site") === "cross-site" &&
        req.headers.get("sec-fetch-mode") !== "navigate")
    )
      return new Response(null, { status: 403 });
    if (req.method === "GET") {
      if (path === "/launch-film/revisions") return revisionPreview();
      if (path === "/wordmark.svg") return asset(wordmark, "image/svg+xml");
      if (path === "/wordmark-light.svg")
        return asset(wordmark.replace("-dark", "-light"), "image/svg+xml");
      if (path === "/geist.woff2") return asset(geist, "font/woff2");
      if (path === "/state") return answer(state);
      if (path === "/app.js")
        return new Response(bundle.outputs[0], {
          headers: { "Content-Type": "text/javascript" },
        });
      if (path === "/app.css")
        return asset(join(import.meta.dir, "app.css"), "text/css");
      if (path === "/theme.css") return asset(theme, "text/css");
      if (path === "/film.jpg")
        return asset(join(profile, "Atmosphere.jpg"), "image/jpeg");
      if (/^\/file\/[0-9a-f-]{36}$/.test(path)) {
        const id = path.slice(6);
        const info = state.notes
          .flatMap((n) => n.files ?? [])
          .find((f) => f.id === id);
        if (!info) return new Response(null, { status: 404 });
        return new Response(Bun.file(join(root, id + ".bin")), {
          headers: {
            "Content-Type": "application/octet-stream",
            "X-Content-Type-Options": "nosniff",
            "Cache-Control": "no-store",
            "Content-Disposition":
              "attachment; filename*=UTF-8''" +
              encodeURIComponent(info.name).replace(/'/g, "%27"),
          },
        });
      }
      if (/^\/image\/[a-f0-9-]{36}$/.test(path))
        return asset(join(root, path.slice(7) + ".png"), "image/png");
      if (
        path === "/" ||
        path === "/launch-film" ||
        path === "/owner" ||
        path === "/x/beat-markers" ||
        path === "/x/liquid-chrome"
      )
        return asset(join(import.meta.dir, "index.html"), "text/html");
    }
    if (
      req.method === "POST" &&
      req.headers.get("content-type")?.startsWith("application/json")
    ) {
      try {
        if (path === "/image") {
          const { image } = await req.json();
          if (
            typeof image !== "string" ||
            !/^data:image\/png;base64,iVBORw0KGgo[A-Za-z0-9+/=]+$/.test(image)
          )
            throw Error("Invalid capture");
          const id = crypto.randomUUID();
          writeFileSync(
            join(root, id + ".png"),
            Buffer.from(image.split(",")[1], "base64"),
            { mode: 0o600 },
          );
          return answer({ id });
        }
        if (path === "/state") {
          const { revision, action, files } = (await req.json()) as {
            revision: number;
            action: Action;
            files?: (FileUpload & { commentId?: string })[];
          };
          if (revision !== state.revision)
            return answer(
              {
                error:
                  "This view has changed. Review the latest version and try again.",
              },
              409,
            );
          const next = update(state, action);
          if (
            (action.type === "comment" || action.type === "suggest") &&
            files?.length
          ) {
            if (!Array.isArray(files) || files.length > 6)
              throw Error("Invalid attachments.");
            const parts = files.map(({ name, data, commentId }) => {
              const noteId =
                action.type === "comment" ? action.note.id : commentId;
              if (
                action.type === "suggest" &&
                !action.comments?.some((n) => n.id === noteId)
              )
                throw Error("Invalid branch attachment.");
              const note = next.notes.find((n) => n.id === noteId);
              if (!note) throw Error("Missing comment.");
              if (
                typeof name !== "string" ||
                !name.trim() ||
                name.length > 255 ||
                /[\x00-\x1f/\\]/.test(name) ||
                typeof data !== "string" ||
                !/^([A-Za-z0-9+/]*={0,2})$/.test(data)
              )
                throw Error("Invalid attachment.");
              const bytes = Buffer.from(data, "base64");
              if (bytes.toString("base64") !== data)
                throw Error("Invalid attachment.");
              return {
                id: crypto.randomUUID(),
                note,
                name,
                bytes,
                size: bytes.length,
              };
            });
            checkAttachments(parts);
            parts.forEach(({ id, name, bytes, note }) => {
              writeFileSync(join(root, id + ".bin"), bytes, {
                mode: 0o600,
                flag: "wx",
              });
              (note.files ??= []).push({ id, name });
            });
          }
          persist(next);
          if (action.type === "projectSync") syncProject();
          return answer(state);
        }
      } catch (e) {
        return answer(
          { error: e instanceof Error ? e.message : "Invalid request" },
          400,
        );
      }
    }
    return new Response("Not found", { status: 404 });
  },
});
console.log("Aero review ready on http://" + host + "/launch-film");

// When the local preview launcher starts the demo, close the companion
// service with that specific preview process.
const editorPid = Number(process.env.AERO_EDITOR_PID);
if (Number.isInteger(editorPid) && editorPid > 1) {
  setInterval(() => {
    try {
      process.kill(editorPid, 0);
    } catch {
      process.exit(0);
    }
  }, 5000);
}
