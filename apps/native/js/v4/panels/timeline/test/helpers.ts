import { nativeExample } from "../../../eval/native-wire";
import { createRoot, type Commit } from "../../../src";
/** Local synthetic wire recorder; never an application host or model fallback. */
export function recorder() {
  const commits: Commit[] = [];
  const root = createRoot(async (commit) => {
    commits.push(structuredClone(commit));
    return { accepted: true, revision: commit.baseRevision + 1 };
  });
  return { root, commits };
}

// Built while this file loads: a cold build is not interaction time.
export const modelWire = nativeExample("pm-panel-timeline", "v4_timeline_wire");
