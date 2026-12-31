import type { ComponentChildren } from "preact";
import * as UI from "../../src/components";
const { token } = UI;

/** A card of rows with Settings' hairline between each two (inset both sides). */
export function Group(props: { label?: string; name?: string; children: ComponentChildren }) {
  const rows = (
    Array.isArray(props.children) ? props.children.flat() : [props.children]
  ).filter((row) => row !== null && row !== undefined && row !== false);
  return (
    <UI.FormGroup title={props.label} label={props.label ?? props.name}>
      {rows.flatMap((row, i) =>
        i === 0 ? [row] : [<Hairline key={`hairline.${i}`} />, row],
      )}
    </UI.FormGroup>
  );
}
function Hairline(_: { key?: string }) {
  return (
    <div
      style={{
        height: token("metrics.border"),
        marginLeft: token("metrics.inset"),
        marginRight: token("metrics.inset"),
        background: token("colors.separator"),
      }}
    />
  );
}
