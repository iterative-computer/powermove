import { fileURLToPath } from "node:url";
import { test, expect } from "bun:test";
import ts from "typescript";
import { runExtension, consultations } from "./extensions";
import { tasks } from "./tasks";
import { Evaluation } from "./harness";
import { surfaceWire } from "./native-wire";
const wire = surfaceWire();
for (const task of tasks.filter((task) => task.group !== "owner")) {
  test(`independent extension ${task.id}`, async () => {
    const result = await runExtension(task.id, wire);
    if (task.status === "pending-owner") {
      expect(result.status).toBe("pending-owner");
      expect("lines" in result).toBe(false);
    } else expect(result.status, JSON.stringify(result)).toBe("pass");
  });
}
test("unknown spec cannot become a fabricated pass", async () => {
  await expect(runExtension("unknown", wire)).rejects.toThrow("Unknown task");
});
test("all independent public briefs have explicit public reference consultations", () => {
  expect(Object.keys(consultations).sort()).toEqual(
    tasks
      .filter((task) => task.status === "ready" && task.group !== "owner")
      .map((task) => task.id)
      .sort(),
  );
});
test("atomic invalid tail keeps the full Rust tree and revision unchanged", async () => {
  const e = new Evaluation(wire);
  try {
    await e.render("accepted");
    await e.rejectTail();
    e.compareNative();
  } finally {
    await e.dispose();
  }
});
test("negative protocol checks build and use the real validator without an explicit wire", async () => {
  const result = await runExtension("held-out-10");
  expect(result.status, JSON.stringify(result)).toBe("pass");
});
test("extensions import package exports, never implementation files or scaffold", async () => {
  const files = [
    ...new Bun.Glob("../examples/**/*.tsx").scanSync(import.meta.dir),
  ];
  expect(files).toHaveLength(33);
  for (const file of files) {
    const source = await Bun.file(`${import.meta.dir}/${file}`).text();
    expect(
      ts
        .preProcessFile(source)
        .importedFiles.map(({ fileName }) => fileName)
        .filter(
          (name) =>
            !/^powermove-v4(\/|$)/.test(name) && name !== "../../eval/harness",
        ),
      file,
    ).toEqual([]);
  }
});
test("Refresh evaluation initializes the public dev entry before roots", async () => {
  const child = Bun.spawnSync(
    [
      process.execPath,
      "-e",
      `import "powermove-v4/refresh"; import {runExtension} from "./eval/extensions"; const r=await runExtension("held-out-07",${JSON.stringify(wire)}); console.log(JSON.stringify(r)); process.exitCode=r.status==="pass"?0:1;`,
    ],
    { cwd: fileURLToPath(new URL("..", import.meta.url)) },
  );
  expect(child.exitCode, new TextDecoder().decode(child.stderr)).toBe(0);
  expect(JSON.parse(new TextDecoder().decode(child.stdout)).status).toBe(
    "pass",
  );
});

for (const task of tasks.filter((task) => task.group === "owner")) {
  test(`owner default evaluation ${task.id} exercises data service and keeps production gates visible`, async () => {
    const result = await runExtension(task.id);
    expect(result).toMatchObject({
      id: task.id,
      status: "pass",
      fixtureStatus: "pass",
      serviceStatus: "pass",
      productionReady: false,
      wire: false,
    });
    expect("integrationGates" in result && result.integrationGates).toEqual(
      task.behavior!.apiGaps,
    );
    expect("commits" in result && result.commits).toBeGreaterThan(0);
  });
}
