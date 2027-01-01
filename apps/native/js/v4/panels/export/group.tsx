import type { ComponentChildren } from "preact";
import * as UI from "../../src/components";

// The sheet's settings are AppKit's own form, as Settings' page is: these say
// what each part is, and the window makes the cards, rows and controls.

/** A card of rows, with a note under it. */
export function Group(props: {
  label: string;
  note?: string;
  children: ComponentChildren;
}) {
  return (
    <div role="group" label={props.label} metadata={{ settingsLayout: "group" }}>
      <UI.FormGroup label={props.label}>{props.children}</UI.FormGroup>
      {props.note ? (
        <div metadata={{ settingsLayout: "note" }}>
          <text metadata={{ settingsLayout: "secondary" }}>{props.note}</text>
        </div>
      ) : null}
    </div>
  );
}
/** One row: its name, and what sets it. */
export function Row(props: {
  key?: string | number;
  id?: string;
  label: string;
  /** Said under the name: what changes with the choice. */
  detail?: string;
  /** What it is, on ⓘ. */
  help?: string;
  error?: string | null;
  /** A long name takes a second line. */
  wraps?: boolean;
  children?: ComponentChildren;
}) {
  return (
    <div
      id={props.id}
      role="group"
      label={props.label}
      metadata={{ settingsLayout: "row" }}
    >
      <div
        metadata={{
          settingsLayout: "copy",
          ...(props.wraps ? { wrapTitle: 2 } : {}),
        }}
      >
        <text>{props.label}</text>
        {props.help ? (
          <text metadata={{ settingsLayout: "help" }}>{props.help}</text>
        ) : null}
        {props.detail ? (
          <text metadata={{ settingsLayout: "footer" }}>{props.detail}</text>
        ) : null}
        {props.error ? (
          <div
            role="status"
            label={props.error}
            metadata={{ settingsLayout: "error" }}
          >
            {props.error}
          </div>
        ) : null}
      </div>
      {props.children ? (
        <div metadata={{ settingsLayout: "line" }}>{props.children}</div>
      ) : null}
    </div>
  );
}
/** A row that opens the rows after it. `value` says what is folded away. */
export function More(props: {
  key?: string;
  id: string;
  label: string;
  value?: string;
  open: boolean;
  onChange: (open: boolean) => void;
}) {
  const { label, value, open } = props;
  return (
    <UI.PushButton
      id={props.id}
      label={value ? `${label}, ${value}` : label}
      attr={{ "aria-expanded": open }}
      metadata={{
        settingsLayout: "disclosureRow",
        plain: true,
        title: label,
        value: value ?? "",
        expanded: open,
      }}
      onClick={() => props.onChange(!open)}
    >
      {label}
    </UI.PushButton>
  );
}
