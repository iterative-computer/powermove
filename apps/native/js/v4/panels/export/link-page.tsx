import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import { Group } from "./group";
import { ends, type ClientLink } from "./link";
import type { ExportModel } from "./model";
const { token } = UI;
const row = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
  gap: token("metrics.gap"),
} as const;
const text = {
  color: token("colors.text"),
  fontSize: token("typography.body"),
};
const detail = {
  color: token("colors.muted"),
  fontSize: token("typography.minimum"),
};
const oneLine = {
  whiteSpace: "nowrap",
  overflow: "hidden",
  textOverflow: "ellipsis",
} as const;
type Watch = (job: Promise<unknown>) => void;

/** A link there is already. One press sends the next video to it. */
function Client(props: {
  key?: string;
  link: ClientLink;
  chosen: boolean;
  disabled: boolean;
  onChoose: () => void;
}) {
  const { link, chosen } = props;
  return (
    <UI.ListItem
      id={`export.link.${link.id}`}
      label={link.client}
      title={link.client}
      selected={chosen}
      disabled={props.disabled}
      onSelect={props.onChoose}
      style={{
        ...row,
        height: token("metrics.form_row"),
      }}
    >
      <text style={{ ...text, ...oneLine, flexGrow: 1, flexShrink: 1 }}>
        {link.client}
      </text>
      <text style={{ ...detail, flexShrink: 0 }}>{`V${link.next}`}</text>
    </UI.ListItem>
  );
}
/** What a new link is made with, which hardly anybody changes. */
function Options({ model, busy }: { model: ExportModel; busy: boolean }) {
  const [open, setOpen] = useState(false);
  const { link } = model;
  const { bindings } = model.state;
  const field = (
    id: "title" | "password",
    label: string,
    value: string,
    placeholder: string,
    set: (value: string) => void,
  ) => (
    <UI.FormRow
      label={label}
      control={
        <UI.TextField
          id={`export.link.${id}`}
          label={label}
          binding={id === "title" ? bindings.linkTitle : bindings.linkPassword}
          value={value}
          disabled={busy}
          style={{ width: token("metrics.value_column") }}
          metadata={{ placeholder }}
          onInput={(e) => model.draft(() => set(String(e.value ?? "")))}
        />
      }
    />
  );
  return (
    <UI.DisclosureGroup
      id="export.link.options"
      label="Options"
      open={open}
      onChange={setOpen}
      alwaysShowChevron
    >
      <Group name="Options">
        {field(
          "title",
          "Title on the Page",
          link.title ?? model.state.send!.title,
          model.state.send!.title,
          (title) => (link.title = title),
        )}
        {field(
          "password",
          "Password",
          link.password,
          "None",
          (password) => (link.password = password),
        )}
        <UI.FormRow
          label="Link Ends"
          control={
            <UI.PopUpButton
              id="export.link.ends"
              binding={bindings.linkEnds}
              label="Link Ends"
              value={link.ends}
              options={ends}
              disabled={busy}
              onChange={(e) => model.draft(() => (link.ends = Number(e.value)))}
            />
          }
        />
        <UI.FormRow
          label="Allow Download"
          control={
            <UI.Checkbox
              id="export.link.download"
              binding={bindings.linkDownload}
              label="Allow Download"
              value={link.download}
              disabled={busy}
              style={{
                ...row,
                width: token("metrics.hit"),
                height: token("metrics.row"),
                justifyContent: "end",
              }}
              onChange={(e) => model.draft(() => (link.download = !!e.value))}
            />
          }
        />
      </Group>
    </UI.DisclosureGroup>
  );
}
/** The sheet when the video goes to a client. */
export function LinkOptions({
  model,
  busy,
}: {
  model: ExportModel;
  busy: boolean;
}) {
  const { link } = model;
  const { bindings, send } = model.state;
  const facts = send!;
  const { to } = link;
  return (
    <>
      <Group label={facts.links.length ? "For" : undefined} name="For">
        {facts.links.length ? (
          <UI.List
            id="export.link.clients"
            label="Clients"
            metadata={{ scrollOwner: "parent" }}
            style={{
              paddingTop: token("metrics.gap"),
              paddingBottom: token("metrics.gap"),
            }}
          >
            {facts.links.map((one) => (
              <Client
                key={one.id}
                link={one}
                chosen={to?.id === one.id}
                disabled={busy}
                onChoose={() => model.draft(() => link.choose(one.id))}
              />
            ))}
          </UI.List>
        ) : null}
        <UI.FormRow
          id="export.row.client"
          label={facts.links.length ? "Someone Else" : "For"}
          detail="Only you see this name."
          control={
            <UI.TextField
              id="export.link.client"
              binding={bindings.linkClient}
              label="Client"
              value={link.client}
              disabled={busy}
              style={{ width: token("metrics.value_column") }}
              metadata={{ placeholder: "Client name" }}
              onInput={(e) =>
                model.draft(
                  () => (link.client = String(e.value ?? "").slice(0, 60)),
                )
              }
            />
          }
        />
      </Group>
      {to?.done.length ? (
        <Group label={`Done in V${to.next}`}>
          {to.done.map((note) => (
            <div
              key={note.id}
              style={{
                ...row,
                paddingLeft: token("metrics.inset"),
                paddingRight: token("metrics.inset"),
                minHeight: token("metrics.form_row"),
              }}
            >
              <UI.Checkbox
                id={`export.done.${note.id}`}
                binding={bindings.linkDone}
                label={note.text}
                title={note.text}
                value={link.tells(note.id)}
                disabled={busy}
                onChange={(e) =>
                  model.draft(() => link.tell(note.id, !!e.value))
                }
              />
              <text style={{ ...text, ...oneLine, flexGrow: 1, flexShrink: 1 }}>
                {note.text}
              </text>
              <text style={{ ...detail, flexShrink: 0 }}>{note.by}</text>
            </div>
          ))}
        </Group>
      ) : null}
      {facts.most || facts.part ? (
        <Group label="Video">
          {facts.most ? (
            <UI.FormRow
              label="Resolution"
              control={
                <UI.SegmentedControl
                  id="export.link.size"
                  label="Resolution"
                  value={link.size}
                  disabled={busy}
                  options={[
                    { id: "hd", label: "1080p" },
                    { id: "most", label: facts.most },
                  ]}
                  onChange={(size) =>
                    model.draft(() => (link.size = size as "hd" | "most"))
                  }
                />
              }
            />
          ) : null}
          {facts.part ? (
            <UI.FormRow
              label="Range"
              control={
                <UI.PopUpButton
                  id="export.link.part"
                  binding={bindings.linkPart}
                  label="Range"
                  value={link.part}
                  disabled={busy}
                  options={[
                    { v: false, label: "Whole composition" },
                    { v: true, label: `Work area · ${facts.part}` },
                  ]}
                  onChange={(e) => model.draft(() => (link.part = !!e.value))}
                />
              }
            />
          ) : null}
        </Group>
      ) : null}
      {to ? null : <Options model={model} busy={busy} />}
    </>
  );
}
/** What stands in the way and the ways out, or what Send does. */
export function LinkLine({
  model,
  watch,
}: {
  model: ExportModel;
  watch: Watch;
}) {
  const facts = model.state.send!;
  const problem = model.link.problem;
  const said = facts.refused ?? problem?.title;
  const note = facts.refused
    ? undefined
    : (problem?.note ??
      `The link is copied when you send. The video follows once it’s made.${facts.hdr ? " HDR is sent as standard color." : ""}`);
  return (
    <div
      id="export.link.line"
      role="status"
      label={[said, note].filter(Boolean).join(" ")}
      style={{
        ...row,
        justifyContent: "space-between",
        gap: token("space.md"),
        flexShrink: 0,
      }}
    >
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          flexGrow: 1,
          flexShrink: 1,
          overflow: "hidden",
        }}
      >
        {said ? (
          <text
            style={{
              ...text,
              color: token(facts.refused ? "colors.warning" : "colors.text"),
            }}
          >
            {said}
          </text>
        ) : null}
        {note ? (
          <text style={{ ...detail, color: token("colors.secondary") }}>
            {note}
          </text>
        ) : null}
      </div>
      {!facts.refused && problem?.actions.length ? (
        <div style={{ ...row, flexShrink: 0 }}>
          {problem.actions.map((action) => (
            <UI.PushButton
              key={action.id}
              id={`export.link.${action.id}`}
              label={action.label}
              disabled={model.pending || facts.waits}
              onClick={() => watch(model.pressLink(action.id))}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}
