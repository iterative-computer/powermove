import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import { clockDate } from "../../src/clock";
import { Group } from "./group";
import { ends, type ReviewLink } from "./link";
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

/** "Launch Film · V3", with its day where two have the name. */
const called = (link: ReviewLink, all: ReviewLink[]) => {
  const twice = all.filter((one) => one.name === link.name).length > 1;
  const day = twice
    ? ` · ${clockDate(Date.parse(link.made), { month: "short", day: "numeric" })}`
    : "";
  return `${link.name}${day} · V${link.next}`;
};
/** Which link the video goes to: the rows under Send To. */
export function linkRows(model: ExportModel, busy: boolean) {
  const { link } = model;
  const { bindings, send } = model.state;
  const { links, title } = send!;
  return [
    links.length ? (
      <UI.FormRow
        key="link"
        id="export.row.link"
        label="Link"
        control={
          <UI.PopUpButton
            id="export.link"
            binding={bindings.link}
            label="Link"
            value={link.to?.id ?? (link.makes ? "" : "choose")}
            disabled={busy}
            options={[
              ...(link.to || link.makes
                ? []
                : [{ v: "choose", label: "Choose a Link", disabled: true }]),
              ...links.map((one) => ({ v: one.id, label: called(one, links) })),
              { separator: true as const },
              { v: "", label: "New Link" },
            ]}
            onChange={(e) => model.draft(() => link.choose(String(e.value)))}
          />
        }
      />
    ) : null,
    link.makes ? (
      <UI.FormRow
        key="name"
        id="export.row.linkTitle"
        label="Name"
        control={
          <UI.TextField
            id="export.link.title"
            label="Name"
            title="What the page calls the video."
            binding={bindings.linkTitle}
            value={link.title ?? title}
            disabled={busy}
            style={{ width: token("metrics.value_column") }}
            metadata={{ placeholder: title }}
            onInput={(e) =>
              model.draft(
                () => (link.title = String(e.value ?? "").slice(0, 120)),
              )
            }
          />
        }
      />
    ) : null,
    link.makes ? (
      <UI.FormRow
        key="download"
        label="Allow Download"
        control={
          <UI.Switch
            id="export.link.download"
            binding={bindings.linkDownload}
            label="Allow Download"
            value={link.download}
            disabled={busy}
            onChange={(e) => model.draft(() => (link.download = !!e.value))}
          />
        }
      />
    ) : null,
  ];
}
/** What a new link can be made with, or what an old one says is done. */
export function LinkMore({ model, busy }: { model: ExportModel; busy: boolean }) {
  const [open, setOpen] = useState(false);
  const { link } = model;
  const { bindings } = model.state;
  if (!link.makes) {
    const { to } = link;
    if (!to?.done.length) return null;
    const count = to.done.filter((note) => link.tells(note.id)).length;
    return (
      <UI.DisclosureGroup
        id="export.link.done"
        label={`Say What’s Done in V${to.next} · ${count}`}
        open={open}
        onChange={setOpen}
        alwaysShowChevron
      >
        <Group name="Done">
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
      </UI.DisclosureGroup>
    );
  }
  return (
    <UI.DisclosureGroup
      id="export.link.options"
      label="Link Options"
      open={open}
      onChange={setOpen}
      alwaysShowChevron
    >
      <Group name="Link Options">
        <UI.FormRow
          label="Password"
          control={
            <UI.TextField
              id="export.link.password"
              label="Password"
              binding={bindings.linkPassword}
              value={link.password}
              disabled={busy}
              style={{ width: token("metrics.value_column") }}
              metadata={{ placeholder: "None" }}
              onInput={(e) =>
                model.draft(() => (link.password = String(e.value ?? "")))
              }
            />
          }
        />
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
      </Group>
    </UI.DisclosureGroup>
  );
}
/** What stands in the way and the ways out, or what will be sent. */
export function LinkLine({
  model,
  summary,
  warns,
  watch,
}: {
  model: ExportModel;
  /** The video, or why it can't be made. */
  summary: string;
  warns: boolean;
  watch: Watch;
}) {
  const facts = model.state.send!;
  const problem = model.linkProblem;
  const said = facts.refused ?? problem?.title ?? summary;
  const note = facts.refused
    ? undefined
    : (problem?.note ??
      (warns
        ? undefined
        : "The link is copied right away. The video plays there once it’s sent."));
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
        <text
          style={
            facts.refused || (warns && !problem)
              ? { ...detail, color: token("colors.warning") }
              : problem
                ? text
                : { ...detail, color: token("colors.secondary") }
          }
        >
          {said}
        </text>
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
