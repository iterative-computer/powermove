import { createRoot, type Commit } from "../../src";
import { AgentView } from "./view";
import { mkdirSync, writeFileSync } from "node:fs";
const [modPath, outDir, only] = process.argv.slice(2);
const mod = await import(modPath!);
mkdirSync(outDir!, { recursive: true });
for (const [name, make] of Object.entries(mod.states as Record<string, () => any>)) {
  if (only && !name.includes(only)) continue;
  const commits: Commit[] = [];
  const root = createRoot(async (c) => { commits.push(structuredClone(c)); return { accepted: true, revision: c.baseRevision + 1 }; });
  await root.render(<AgentView publication={make()} send={() => {}} />);
  writeFileSync(`${outDir}/${name}.json`, JSON.stringify(commits));
  root.dispose();
}
console.log("ok");
