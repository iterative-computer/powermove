import { createContext, h, type ComponentChildren } from "preact";
import {
  useCallback,
  useContext,
  useId,
  useLayoutEffect,
  useState,
} from "preact/hooks";
import type { HostClient } from "./host-api";
import type { Json } from "./protocol";
import {
  DEFAULT_TOOL_STATE,
  normalizeToolState,
  type ToolDefaults,
  type ToolKind,
  type ToolState,
} from "./builtin";

export {
  useState,
  useReducer,
  useRef,
  useMemo,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useId,
  useImperativeHandle,
  useErrorBoundary,
} from "preact/hooks";

export const ToolHostContext = createContext<HostClient | null>(null);

export function ToolHostProvider({
  host,
  children,
}: {
  host: HostClient | null;
  children?: ComponentChildren;
}) {
  return h(ToolHostContext.Provider, { value: host }, children);
}

export interface ToolStateHook extends ToolState {
  ready: boolean;
  setDefaults<K extends ToolKind>(
    tool: K,
    patch: Partial<ToolDefaults[K]>,
  ): Promise<ToolState>;
}

/**
 * Reactively subscribes to the active tool, `toolShape`, and pre-placement tool
 * creation defaults (`Text`, `Shape`, `Pen`), and provides `setDefaults(tool, patch)`.
 */
export function useToolState(explicitHost?: HostClient): ToolStateHook {
  const contextHost = useContext(ToolHostContext);
  const client =
    explicitHost ??
    contextHost ??
    ((globalThis as Record<string, unknown>).__pmToolHost as
      | HostClient
      | undefined) ??
    ((globalThis as Record<string, unknown>).__pmHost as
      | HostClient
      | undefined) ??
    null;
  const subId = useId();
  const [state, setState] = useState<ToolState>(DEFAULT_TOOL_STATE);
  const [ready, setReady] = useState(false);

  useLayoutEffect(() => {
    if (!client) {
      setReady(false);
      return;
    }
    let alive = true;
    let stop: (() => Promise<void>) | undefined;
    void client
      .subscribe(
        `tool-state:${subId}`,
        "project",
        (value) => {
          if (!alive) return;
          if (value && typeof value === "object") {
            setState(normalizeToolState(value));
          }
          setReady(true);
        },
        ["tool"],
      )
      .then((unsub) => {
        if (alive) {
          stop = unsub;
        } else {
          void unsub().catch(() => {});
        }
      })
      .catch(() => {
        if (alive) setReady(false);
      });
    return () => {
      alive = false;
      if (stop) void stop().catch(() => {});
    };
  }, [client, subId]);

  const setDefaults = useCallback(
    async <K extends ToolKind>(
      tool: K,
      patch: Partial<ToolDefaults[K]>,
    ): Promise<ToolState> => {
      if (!client) {
        throw new Error("Host client unavailable for tool defaults");
      }
      const ack = await client.command("tool.setDefaults", {
        tool,
        patch: patch as unknown as Json,
      });
      const next =
        ack.value && typeof ack.value === "object"
          ? normalizeToolState(ack.value)
          : normalizeToolState({
              ...state,
              defaults: {
                ...state.defaults,
                [tool]: { ...state.defaults[tool], ...patch },
              },
            });
      setState(next);
      return next;
    },
    [client, state],
  );

  return {
    ...state,
    ready,
    setDefaults,
  };
}
