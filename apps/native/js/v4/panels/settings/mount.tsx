import { SettingsPanel, SettingsModel, type Publication } from "./index";
import { generalRows, sectionCopy, sections } from "./catalogue";
import type { BuiltinEnv, Mounted } from "../../src/builtin";
import type { Json } from "../../src/protocol";

function settingsSection(value?: string) {
  const page =
    value === "accounts" ? "account" : value;
  return sections.find((section) => section === page);
}

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const { platform, host, command, fields, report, root } = env;
  const settingsPublication = (publication: Publication) => {
    const general = generalRows(publication.multiWindow, publication.updates);
    const leases = fields(
      general.filter((row) => row.profileKey).map((row) => row.id),
    );
    return {
      ...publication,
      interfaceMods: publication.interfaceMods && {
        ...publication.interfaceMods,
        keepBinding: fields(["keepPanels"]).keepPanels,
        tweaks: publication.interfaceMods.tweaks?.map((item) => {
          const key = "settings.tweaks." + item.id + ".";
          const leases = fields(["toggle", "menu", "name"].map(field => key + field));
          return { ...item, fields: {
            toggle: leases[key + "toggle"]!, menu: leases[key + "menu"]!, name: leases[key + "name"]!,
          }};
        }),
      },
      rows: [
        ...(publication.rows ?? []),
        ...general
          .filter((row) => row.profileKey)
          .map((row) => ({ ...row, binding: leases[row.id] })),
      ],
    };
  };
  const model = new SettingsModel(
    host,
    settingsPublication(
      (await host.query("project", ["settings"]))
        .value as unknown as Publication,
    ),
    {
      present: (section) => {
        void platform("settings.present", section).catch(report);
      },
      closeAndRestoreFocus: () => {
        void platform("settings.close").catch(report);
      },
      title: (section) => {
        void platform("settings.title", section).catch(report);
      },
      scrollTo: (section, options) => {
        void platform("settings.scroll", { section, options }).catch(report);
      },
      focusSearch: () => {
        void platform("focus", "settings.search").catch(report);
      },
      announce: (message) => {
        void platform("announce", message).catch(report);
      },
    },
    {
      perform: async (action, revision) =>
        settingsPublication(
          await command<Publication>("panel.settings", {
            action,
            revision,
          }),
        ),
    },
    {
      scope: "kernel-profile",
      getSetting: async (key) => ({
        ...host.identity,
        version: 1,
        requestId: 0,
        revision: 0,
        accepted: true,
        ...(await command<{ value?: Json; stateRevision: number }>(
          "profile.get",
          { key },
        )),
      }),
      setSetting: async (key, value) => ({
        ...host.identity,
        version: 1,
        requestId: 0,
        revision: 0,
        accepted: true,
        ...(await command<{ stateRevision: number }>("profile.set", {
          key,
          value,
        })),
      }),
    },
  );
  await model.hydrate();
  const r = root();
  await r.render(
    <SettingsPanel
      model={model}
      bindings={fields([
        "search",
        "extensionSearch",
        "effectScope",
        "extensionType",
        "extensionPlace",
        "project",
        "commandSearch",
      ])}
      window={{
        project: (id) => {
          void platform("settings.project", id).catch(report);
        },
        reveal: () => {
          void platform("settings.reveal").catch(report);
        },
      }}
    />,
  );
  const mounted: Mounted = {
    root: r,
    async dispose() {
      model.dispose();
      await r.dispose();
    },
  };
  const stop = await host.subscribe(
    "settings",
    "project",
    (p) => model.publish(settingsPublication(p as unknown as Publication)),
    ["settings"],
  );
  const dispose = mounted.dispose.bind(mounted);
  mounted.dispose = async () => {
    await stop();
    await dispose();
  };
  mounted.show = async (target?: string) => {
    // `extension:<id>`: that extension's page (the Store's clash message
    // leads to its History).
    const extension = target?.startsWith("extension:") ? target.slice("extension:".length) : undefined;
    // `extensions:<workspace>`: the list with that workspace's.
    const place = target?.startsWith("extensions:") ? target.slice("extensions:".length) : undefined;
    if (target?.startsWith("settings.") && model.showRow(target)) {
      await r.flush();
      return;
    }
    if (extension) model.openExtension(extension);
    else if (place) model.openExtensions(place);
    else model.show(settingsSection(target));
    await r.flush();
  };
  // The window's sidebar and search field are AppKit's: they act on the
  // model, and are told what it shows.
  mounted.act = async (intent: Json) => {
    const {
      select,
      search,
      tell: again,
      escape,
    } = (intent ?? {}) as {
      select?: string;
      search?: string;
      tell?: boolean;
      escape?: boolean;
    };
    const section = settingsSection(select);
    if (section) model.select(section);
    if (escape) model.key({ key: "Escape" });
    if (typeof search === "string") await model.search(search);
    // A window that just opened asks for what to show.
    if (again) {
      told = "";
      tell();
    }
    await r.flush();
  };
  let told = "";
  const tell = () => {
    if (!model.open) return;
    const query = model.query.trim();
    const sidebar = {
      sections: model.availableSections.map((id) => ({
        id,
        title: sectionCopy[id].title,
        dim: !!query && !model.matches.sections.has(id),
      })),
      accountName: model.publication.accountName,
      accountEmail: model.publication.accountEmail,
      // The app draws it; a new one is told as a new name is.
      accountAvatar: model.publication.accountAvatar,
      active: model.active,
      query: model.query,
    };
    const text = JSON.stringify(sidebar);
    if (text === told) return;
    told = text;
    void platform("settings.sidebar", sidebar as unknown as Json).catch(report);
  };
  const untell = model.subscribe(tell);
  const close = mounted.dispose.bind(mounted);
  mounted.dispose = async () => {
    untell();
    await close();
  };
  return mounted;
}
