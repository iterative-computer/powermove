import { initialNotes, type Note } from "./review";
export const baseURL = "http://127.0.0.1:47833";
export const sample = "Pbgbvovy";
export const main = "Camhnuvy";
export const props = ["title", "position", "size", "kicker"] as const;
export type Key = (typeof props)[number];
export type Cut = {
  title: string;
  position: number;
  size: number;
  kicker: string;
};
export const original: Cut = {
  title: "A F T E R I M A G E",
  position: 948,
  size: 108,
  kicker: "A   S H O R T   F I L M",
};
export type Version = {
  id: string;
  name: string;
  author: string;
  cut: Cut;
  remote?: boolean;
};
export type BranchComment = Pick<Note, "id" | "frame" | "text">;
export type Branch = {
  id: string;
  name: string;
  cut: Cut;
  base: Cut;
  status: "Private" | "In review" | "Changes requested" | "Merged";
  feedback: string;
  previous?: Cut;
  submitted?: Cut;
};
export type Page = {
  heading: string;
  note: string;
  vote: boolean;
  download: boolean;
  deadline: string;
  dark: boolean;
};
export const roles = [
  "Can view",
  "Can comment",
  "Can suggest",
  "Can edit",
  "Can merge",
] as const;
export type Role = (typeof roles)[number];
export type ProjectSync = {
  enabled: boolean;
  status: string;
  hash: string;
  files: number;
  bytes: number;
  compositions: number;
};
export type Demo = {
  revision: number;
  notes: Note[];
  history: Version[];
  branches: Branch[];
  people: { name: string; role: Role }[];
  access: Role | "Restricted";
  page: Page;
  votes: Record<string, string>;
  shared: { tool: string; name: string }[];
  installed: string[];
  projectSync: ProjectSync;
};
export function initial(): Demo {
  const page = {
    heading: "Launch Film",
    note: "",
    vote: false,
    download: false,
    deadline: "",
    dark: true,
  };
  return {
    revision: 0,
    notes: initialNotes({
      project: sample,
      composition: { id: main, name: "Main", fps: 30, duration: 15 },
      time: 0,
      layers: [],
    }),
    history: [
      {
        id: "14",
        name: "Headline in Helvetica Neue",
        author: "You · Mac",
        cut: { ...original },
      },
      {
        id: "13",
        name: "Larger title on the reveal",
        author: "Mara",
        cut: { ...original, size: 124 },
      },
      {
        id: "12",
        name: "First pass on the beat grid",
        author: "You · iPad",
        cut: { ...original, position: 560, size: 94 },
      },
    ],
    branches: [
      {
        id: "ipad",
        name: "iPad cut",
        base: { ...original, size: 124 },
        cut: { ...original, size: 92, position: 216 },
        status: "In review",
        feedback: "",
        submitted: { ...original, size: 92, position: 216 },
      },
      {
        id: "placement",
        name: "Title placement",
        base: { ...original },
        cut: { ...original, position: 280 },
        status: "Private",
        feedback: "",
      },
    ],
    people: [
      { name: "Mara", role: "Can suggest" },
      { name: "Jude", role: "Can merge" },
    ],
    access: "Can suggest",
    page,
    votes: {},
    shared: [],
    installed: [],
    projectSync: {
      enabled: true,
      status: "Syncing",
      hash: "",
      files: 0,
      bytes: 0,
      compositions: 0,
    },
  };
}
export type Action = { backup?: Cut; fromWeb?: boolean } & (
  | { type: "comment"; note: Note }
  | { type: "reply"; id: string; text: string }
  | { type: "resolve"; id: string; resolved: boolean }
  | { type: "save"; name: string; cut: Cut; author: string; remote?: boolean }
  | { type: "sync" }
  | { type: "projectSync"; enabled: boolean }
  | { type: "restore"; id: string }
  | { type: "branch"; name: string; id: string; cut: Cut }
  | { type: "edit"; id: string; cut: Cut }
  | { type: "suggest"; id: string; comments?: BranchComment[]; cut?: Cut }
  | { type: "request"; id: string; message: string; frame?: number }
  | { type: "merge"; id: string; choices: Partial<Record<Key, boolean>> }
  | { type: "access"; role: Demo["access"] }
  | { type: "invite"; name: string; role: Role | "Remove" }
  | { type: "publish"; page: Page }
  | { type: "vote"; name: string; choice: string }
  | { type: "share"; tool: string; name: string }
  | { type: "install"; tool: string }
);
export function conflicts(b: Branch, current: Cut) {
  const proposed = b.submitted ?? b.cut;
  return props.filter(
    (k) =>
      current[k] !== b.base[k] &&
      proposed[k] !== b.base[k] &&
      current[k] !== proposed[k],
  );
}
export function combined(
  b: Branch,
  current: Cut,
  choices: Partial<Record<Key, boolean>>,
) {
  const proposed = b.submitted ?? b.cut;
  const result = { ...current };
  for (const k of conflicts(b, current))
    if (typeof choices[k] !== "boolean")
      throw Error("Choose a version for each conflict.");
  for (const k of props)
    if (choices[k] ?? proposed[k] !== b.base[k])
      Object.assign(result, { [k]: proposed[k] });
  return result;
}
function clean(value: string, max = 600) {
  if (typeof value !== "string" || !value.trim() || value.length > max)
    throw Error("Enter a shorter, non-empty value.");
  return value.trim();
}
function cut(c: Cut): Cut {
  if (
    !(
      c.position >= 90 &&
      c.position <= 1010 &&
      c.size >= 32 &&
      c.size <= 180 &&
      Number.isFinite(c.position) &&
      Number.isFinite(c.size)
    )
  )
    throw Error("Check title size and position.");
  return {
    title: clean(c.title, 64),
    kicker: clean(c.kicker, 70),
    position: c.position,
    size: c.size,
  };
}
function frame(n: number) {
  if (!Number.isInteger(n) || n < 0 || n > 450) throw Error("Invalid frame.");
  return n;
}
export function update(prev: Demo, a: Action): Demo {
  const s: Demo = JSON.parse(JSON.stringify(prev));
  s.revision++;
  const head = s.history[0].cut;
  const version = (
    name: string,
    c: Cut,
    author = "You · Mac",
    remote = false,
  ) =>
    s.history.unshift({
      id: "v" + s.revision,
      name: clean(name, 100),
      cut: cut(c),
      author: clean(author, 70),
      remote,
    });
  const branch = (id: string) => {
    const b = s.branches.find((b) => b.id === id);
    if (!b || b.status === "Merged")
      throw Error("This branch is no longer editable.");
    return b;
  };
  switch (a.type) {
    case "comment": {
      const n = a.note;
      if (s.notes.some((x) => x.id === n.id))
        throw Error("Comment already saved.");
      if (n.image && !/^[a-f0-9-]{36}$/.test(n.image))
        throw Error("Invalid capture.");
      if (n.branchId && !branch(n.branchId).submitted)
        throw Error("Submit this branch first.");
      s.notes.unshift({
        ...(n.branchId ? { branchId: n.branchId } : {}),
        id: clean(n.id, 80),
        author: clean(n.author, 60),
        frame: frame(n.frame),
        text: clean(n.text, 4000),
        source: n.source === "In app" ? "In app" : "Web review",
        ...(n.image ? { image: n.image } : {}),
        ...(n.layer ? { layer: clean(n.layer, 80) } : {}),
      });
      break;
    }
    case "reply":
    case "resolve": {
      const n = s.notes.find((n) => n.id === a.id);
      if (!n) throw Error("Comment not found.");
      if (a.type === "reply") (n.replies ??= []).push(clean(a.text, 4000));
      else n.resolved = !!a.resolved;
      break;
    }
    case "projectSync":
      s.projectSync.enabled = !!a.enabled;
      s.projectSync.status = a.enabled ? "Syncing" : "Paused";
      break;
    case "save":
      version(a.name, a.cut, a.author, !!a.remote);
      break;
    case "sync":
      s.history.forEach((v) => (v.remote = false));
      break;
    case "restore": {
      const v = s.history.find((v) => v.id === a.id);
      if (!v) throw Error("Missing version.");
      version("Restored " + v.name.slice(0, 86), v.cut);
      break;
    }
    case "branch":
      if (s.branches.some((b) => b.id === a.id))
        throw Error("Branch already exists.");
      s.branches.unshift({
        id: clean(a.id, 80),
        name: clean(a.name, 55),
        cut: cut(a.cut),
        base: cut(a.cut),
        feedback: "",
        status: "Private",
      });
      break;
    case "edit": {
      const b = branch(a.id);
      b.cut = cut(a.cut);
      break;
    }
    case "suggest": {
      const b = branch(a.id);
      if (a.cut) b.cut = cut(a.cut);
      if (props.every((k) => b.cut[k] === (b.submitted ?? b.base)[k]))
        throw Error("Make a change before sending.");
      b.previous = b.submitted;
      b.submitted = { ...b.cut };
      b.status = "In review";
      if (a.comments && (!Array.isArray(a.comments) || a.comments.length > 100))
        throw Error("Too many branch comments.");
      for (const comment of a.comments ?? []) {
        const id = clean(comment.id, 80);
        if (s.notes.some((n) => n.id === id))
          throw Error("Duplicate branch comment.");
        s.notes.unshift({
          id,
          branchId: b.id,
          frame: frame(comment.frame),
          text: clean(comment.text, 4000),
          author: "You",
          source: a.fromWeb ? "Web review" : "In app",
        });
      }
      b.feedback = "";
      break;
    }
    case "request": {
      const b = branch(a.id);
      if (b.status !== "In review") throw Error("Open a suggestion first.");
      b.feedback = clean(a.message);
      s.notes.unshift({
        id: "request-" + s.revision,
        branchId: b.id,
        frame: frame(a.frame ?? 0),
        text: b.feedback,
        author: "Owner",
        source: a.fromWeb ? "Web review" : "In app",
      });
      b.status = "Changes requested";
      break;
    }
    case "merge": {
      const b = branch(a.id);
      if (b.status !== "In review" || !b.submitted)
        throw Error("Only submitted changes can merge.");
      version("Merged " + b.name, combined(b, head, a.choices));
      b.status = "Merged";
      break;
    }
    case "invite": {
      const name = clean(a.name, 80);
      s.people = s.people.filter((p) => p.name !== name);
      if (a.role !== "Remove" && roles.includes(a.role))
        s.people.push({ name, role: a.role });
      break;
    }
    case "access":
      if (a.role !== "Restricted" && !roles.includes(a.role))
        throw Error("Unknown role.");
      s.access = a.role;
      break;
    case "publish": {
      const p = a.page;
      s.page = {
        heading: clean(p.heading, 90),
        note: String(p.note).slice(0, 600),
        deadline: String(p.deadline).slice(0, 10),
        vote: !!p.vote,
        download: !!p.download,
        dark: !!p.dark,
      };
      break;
    }
    case "vote":
      if (!s.page.vote) throw Error("Voting is closed.");
      s.votes[clean(a.name, 60)] = clean(a.choice, 72);
      break;
    case "share":
    case "install": {
      const tool = clean(a.tool, 50);
      if (a.type === "install") {
        if (!s.installed.includes(tool)) s.installed.push(tool);
      } else {
        const name = clean(a.name, 80);
        if (!s.shared.some((i) => i.tool === tool && i.name === name))
          s.shared.push({ tool, name });
      }
      break;
    }
    default:
      throw Error("Unknown action.");
  }
  if (a.fromWeb && (a.type === "merge" || a.type === "restore")) {
    s.history[0].remote = true;
    s.history[0].author = "You · Web";
  }
  if (a.backup && ["merge", "restore", "sync"].includes(a.type)) {
    const before = cut(a.backup);
    if (!s.history.some((v) => props.every((k) => before[k] === v.cut[k])))
      s.history.splice(1, 0, {
        id: "backup" + s.revision,
        name: "Before " + a.type,
        author: "You · Mac",
        cut: before,
      });
  }
  return s;
}
