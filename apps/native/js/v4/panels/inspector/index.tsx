import type { EffectsController } from "../effect-controls/controller";
import { createRoot } from "../../src";
import type { Json, Transport } from "../../src/protocol";
import { InspectorPanel } from "./view";
import { InspectorSession } from "./session";
export * from "./contracts";
export { InspectorPanel, InspectorSession };

export async function mountInspector(
  session: InspectorSession,
  transport: Transport,
  options: {
    retire: (generation: number) => Promise<void>;
    effects?: { controller: EffectsController; rowHeight: number };
    command?: (name: string, args: Json[]) => void;
  },
) {
  const root = createRoot(transport, session.onError, {
    generation: session.host.identity.generation,
    retire: async (generation) => {
      try {
        await session.dispose();
      } finally {
        await options.retire(generation);
      }
    },
  });
  try {
    await session.start();
    await root.render(
      <InspectorPanel
        session={session}
        effects={options.effects}
        command={options.command}
      />,
    );
  } catch (error) {
    try {
      await root.dispose();
    } catch (cleanupError) {
      throw new AggregateError(
        [error, cleanupError],
        "Inspector startup and retirement failed",
      );
    } finally {
      await session.dispose();
    }
    throw error;
  }
  return {
    root,
    async dispose() {
      try {
        await root.dispose();
      } finally {
        await session.dispose();
      }
    },
  };
}
