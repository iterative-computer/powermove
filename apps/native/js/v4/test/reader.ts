/**
 * Reads a rendered panel the way a person or a screen reader does: one line for
 * each thing on it, in order, from the native accessibility answer.
 *
 *     ComboBox "Quality" = "High": Draft | High
 *     Switch "Include Audio" on
 *     Button "Export" disabled (Start exporting)
 *     "300 frames · 10 s"
 *
 * A menu's choices follow the colon; a tooltip is in brackets. Styles, icons and
 * layout boxes are left out, and so is a name that only repeats its neighbour.
 */
import { expect } from "bun:test";
import { replay } from "../eval/native-wire";
import type { Commit } from "../src";

interface Line {
  /** Role and name: what the line is about. */
  what: string;
  /** Its value, whether it is on, selected, open or disabled, its tooltip. */
  state: string;
  menu: string;
}
export interface Reading {
  lines: string[];
  /** The names Tab stops at, in order. */
  tabStops: string[];
  parts: Line[];
}

/** They name something and do nothing. */
const PASSIVE = new Set(["Label", "Group", "Heading"]);
const TOGGLED: Record<string, string> = {
  None: "",
  "Some(True)": " on",
  "Some(False)": " off",
  "Some(Mixed)": " mixed",
};

function choice(option: any): string {
  if (typeof option === "string") return option;
  if (option.separator) return "—";
  const keys = option.keyEquivalent ? ` ${option.keyEquivalent}` : "";
  return `${option.label}${keys}${option.disabled ? " (disabled)" : ""}`;
}
function line({ props }: any, ax: any, above: string): Line {
  const name = ax.label ? JSON.stringify(ax.label) : "";
  const help = ax.help ?? props.title;
  const tip = help && help !== ax.label && help !== above ? ` (${help})` : "";
  if (ax.role === "Label") return { what: name, state: tip, menu: "" };
  const value = ax.value === null ? ax.numericValue : JSON.stringify(ax.value);
  const menu = props.metadata?.pmKit?.menu ?? props.options ?? [];
  const state = [
    TOGGLED[ax.toggled],
    ax.toggled === "None" && value !== null && ` = ${value}`,
    ax.selected && " selected",
    ax.expanded !== null && (ax.expanded ? " open" : " closed"),
    ax.disabled && " disabled",
    ax.rowCount && ` of ${ax.rowCount}`,
    tip,
  ];
  return {
    what: `${ax.role} ${name}`.trimEnd(),
    state: state.filter(Boolean).join(""),
    menu: menu.length ? `: ${menu.map(choice).join(" | ")}` : "",
  };
}
/** What encloses a line, and whether anything inside it was said yet. */
interface Enclosing {
  names: string[];
  quiet: boolean;
}
function parts(answer: any): Line[] {
  const spoken = new Map(answer.accessibility.map((ax: any) => [ax.id, ax]));
  let above = "";
  const visit = (
    id: number,
    enclosing: readonly Enclosing[],
  ): { name: string; line: Line }[] => {
    const node = answer.nodes[id];
    const ax: any = spoken.get(id);
    const name = ax.label ?? "";
    const children = (around: readonly Enclosing[]) =>
      node.children.flatMap((child: number) => visit(child, around));
    if (!name && ["GenericContainer", "Pane"].includes(ax.role))
      return children(enclosing);
    const own = { name, line: line(node, ax, above) };
    // Words have to come first to pass as the name of what encloses them.
    const repeats = enclosing.some(
      (e) => (e.quiet || ax.role === "Group") && e.names.includes(name),
    );
    if (!repeats) for (const e of enclosing) e.quiet = false;
    above = name;
    const inside: { name: string; line: Line }[] = children([
      ...enclosing,
      { names: [name, ax.value], quiet: true },
    ]);
    const said =
      !own.line.state &&
      (!name || repeats || inside.some((l) => l.name === name));
    return PASSIVE.has(ax.role) && said ? inside : [own, ...inside];
  };
  return visit(0, []).map(({ line }) => line);
}
const text = ({ what, state, menu }: Line) => (what + state + menu).trim();

/** Checks every commit with the native validator, then reads the last one. */
export function read(commits: readonly Commit[]): Reading {
  const answers = replay(commits.map((commit) => ({ commit, glass: true })));
  for (const answer of answers) {
    expect(answer.accepted).toBe(true);
    expect(answer.diagnostics).toEqual([]);
    expect(answer.wireDiagnostics).toEqual([]);
    expect(answer.accessibility).toHaveLength(Object.keys(answer.nodes).length);
  }
  const last = answers.at(-1);
  if (!last) return { lines: [], tabStops: [], parts: [] };
  const names = new Map(last.accessibility.map((ax: any) => [ax.id, ax.label]));
  const all = parts(last);
  return {
    lines: all.map(text),
    tabStops: last.focusOrder.map((id: number) => names.get(id)),
    parts: all,
  };
}

/**
 * What a reading has that the usual one has not, in order: `+` new, `-` gone,
 * `~` still there but reading differently. A moved line is both `-` and `+`.
 */
export function changes(usual: Reading, now: Reading): string[] {
  const [a, b] = [usual.parts, now.parts];
  const same = (i: number, j: number) => text(a[i]) === text(b[j]);
  const kept = Array.from({ length: a.length + 1 }, () =>
    new Array<number>(b.length + 1).fill(0),
  );
  for (let i = a.length - 1; i >= 0; i--)
    for (let j = b.length - 1; j >= 0; j--)
      kept[i][j] = same(i, j)
        ? kept[i + 1][j + 1] + 1
        : Math.max(kept[i + 1][j], kept[i][j + 1]);
  const gone: Line[] = [];
  const out: (string | Line)[] = [];
  for (let i = 0, j = 0; i < a.length || j < b.length; )
    if (i < a.length && j < b.length && same(i, j)) (i++, j++);
    else if (
      j === b.length ||
      (i < a.length && kept[i + 1][j] >= kept[i][j + 1])
    )
      (gone.push(a[i]), out.push(a[i++]));
    else {
      const now = b[j++];
      const was = gone.find(
        (l) => l.what === now.what && text(l) !== text(now),
      );
      if (!was) out.push(`+ ${text(now)}`);
      else {
        gone.splice(gone.indexOf(was), 1);
        out.splice(out.indexOf(was), 1);
        const menu = was.menu === now.menu ? "" : now.menu;
        out.push(`~ ${now.what}${now.state}${menu}`);
      }
    }
  return out.map((l) => (typeof l === "string" ? l : `- ${l.what}`));
}
