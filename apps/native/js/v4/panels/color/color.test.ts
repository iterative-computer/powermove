import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { ACTIONS, coverage, grade } from "./contract";
import type { Projection } from "./model";

const published = (path: string) =>
  readFileSync(
    new URL(`../../../../crates/mcp/${path}`, import.meta.url),
    "utf8",
  );
const catalog = JSON.parse(
  published("fixtures/catalog-main-c7f46a056.json"),
) as { tools: { name: string }[]; commandFields: Record<string, unknown> };
/** The native tools served beside main's catalog. */
const native = JSON.parse(published("fixtures/native-tools.json")) as {
  name: string;
}[];
/** What `run_command` takes, from the API agents are given. */
const commands = [
  ...published("src/script/api.d.ts")
    .match(/type ScriptCommandId = (.*);/)![1]
    .matchAll(/"([^"]+)"/g),
].map((m) => m[1]);

test("every panel action names agent tools and operations that exist", () => {
  const known = [
    ...catalog.tools.map((t) => t.name),
    ...Object.keys(catalog.commandFields),
    ...native.map((t) => t.name),
    ...commands,
  ];
  for (const { action, agent } of ACTIONS) {
    expect(agent, action).not.toBeEmpty();
    expect(
      agent.filter((name) => !known.includes(name)),
      action,
    ).toEqual([]);
  }
});

const header = (
  id: string,
  definition: string,
  grade: boolean,
  expanded = true,
) => ({
  kind: "effect" as const,
  id,
  definition,
  grade,
  label: definition,
  enabled: true,
  expanded,
  missing: false,
  selected: false,
  ordinal: 0,
  effectCount: 3,
});
const row = (effect: string, key: string, value: unknown) => ({
  kind: "parameter" as const,
  id: `parameter:${effect}.${key}`,
  effectLabel: effect,
  enabled: true,
  parameter: {
    id: `${effect}.${key}`,
    effect,
    key,
    label: key,
    binding: `b:${effect}.${key}`,
    value,
    control: "number" as const,
    animated: false,
    keyAtPlayhead: false,
    mixed: false,
    readonly: false,
  },
});
const projection = (rows: any[], range: [number, number], count: number) =>
  ({
    version: 1,
    target: "Layer",
    layer: "L",
    name: "Clip",
    typeLabel: "Video",
    locked: false,
    revision: 3,
    documentId: 1,
    count,
    effectCount: 3,
    selectedCount: 0,
    range,
    rows,
    focus: null,
    focusLabel: null,
    clipboardCount: 0,
  }) as Projection;

test("the panel lists grading effects only, an extension's included", () => {
  const p = projection(
    [
      header("w", "colorWheels", true),
      row("w", "gainMaster", 1),
      header("b", "blur", false),
      row("b", "radius", 4),
      header("x", "ext.filmLook", true),
      row("x", "strength", 0.5),
    ],
    [0, 6],
    6,
  );
  const tools = grade(p);
  expect(tools.map((g) => g.header.definition)).toEqual([
    "colorWheels",
    "ext.filmLook",
  ]);
  expect(tools[1].parameters.map((r) => r.parameter.key)).toEqual(["strength"]);
});

test("the panel asks for every row and opens every grading tool", () => {
  const partial = projection([header("w", "colorWheels", true)], [0, 1], 40);
  expect(coverage(partial)).toEqual([{ type: "range", range: [0, 40] }]);
  const closed = projection(
    [
      header("w", "colorWheels", true, false),
      header("b", "blur", false, false),
    ],
    [0, 2],
    2,
  );
  expect(coverage(closed)).toEqual([{ type: "disclose", id: "w", open: true }]);
});
