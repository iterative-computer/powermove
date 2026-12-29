import { ToolbarItem } from "../../src/components";
import type { Intent, TimelineFrame } from "./model";

export const defaultColumns = [
  "visibility",
  "solo",
  "lock",
  "effects",
  "motionBlur",
  "threeD",
  "parent",
];

/** How the timeline shows its layers. The host lists the choices in a system
 * menu at this button. */
export function TimelineOptions({
  frame,
  send,
}: {
  frame: TimelineFrame;
  send: (intent: Intent) => unknown;
}) {
  return (
    <ToolbarItem
      id="timeline:options"
      label="Timeline Options"
      title="Timeline Options"
      metadata={{ requiredSymbol: "ellipsis" }}
      aria-haspopup="menu"
      onClick={(event) => {
        event.stopPropagation();
        send({
          type: "optionsMenu",
          columns: frame.columns ?? defaultColumns,
          anchor: event.currentTarget,
        });
      }}
    />
  );
}
