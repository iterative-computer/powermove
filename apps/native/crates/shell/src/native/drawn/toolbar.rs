//! The title bar's tools: what stands in it for the project, the window and
//! the extensions at hand, in which part of the bar, and what goes into the
//! menu at its end where the window is too narrow for all of it.
use super::super::{shared::*, toolbar_items, toolbar_style::*};
use crate::{
    agent_launcher::{Launcher, Tone, show_agent_button},
    control_plane::ToolbarOverride,
    menu,
};
use pm_design::{
    ControlMaterial, ControlShape, ControlStyle, ControlStyleRegistry, ResolvedControlStyle, Tokens, UiComponentMount, UiComponentSpec, UiMountMode,
    is_protected_command,
};
use serde_json::Value;
use std::collections::BTreeSet;

/// What a button does when it is chosen.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Act {
    Send(String, Vec<Value>),
    /// Opens its menu.
    Open,
    /// It only says something.
    Nothing,
}
/// A small mark on a button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Lead {
    Glyph,
    /// A ring in place of the glyph: the share done, or None while unknown.
    Ring(Option<f32>),
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Button {
    pub id: String,
    pub glyph: String,
    pub lead: Lead,
    /// What it is called where it is spoken of, and its row in the menu.
    pub name: String,
    /// The words beside its glyph, if it shows any.
    pub words: String,
    pub tip: String,
    pub lit: bool,
    pub enabled: bool,
    /// A dot that asks for a look.
    pub dot: bool,
    /// It stands on the accent.
    pub loud: bool,
    pub act: Act,
    /// Its menu: the whole of it (`Act::Open`), or variants of what it does,
    /// behind a chevron of their own.
    pub menu: Vec<MenuEntry>,
}
impl Button {
    pub fn new(id: &str, glyph: &str, name: &str) -> Self {
        Self {
            id: format!("shell.toolbar.{id}"),
            glyph: glyph.into(),
            lead: Lead::Glyph,
            name: name.into(),
            words: String::new(),
            tip: name.into(),
            lit: false,
            enabled: true,
            dot: false,
            loud: false,
            act: Act::Send(id.into(), vec![]),
            menu: vec![],
        }
    }
    /// It in words where its glyph has no picture here.
    fn told_apart(mut self) -> Self {
        if !crate::symbol::pictured(&self.glyph) {
            self.glyph.clear();
            if self.words.is_empty() {
                self.words = self.name.clone();
            }
        }
        self
    }
    /// It with an extension's or the agent's own name, glyph, badge and hint.
    fn patched(mut self, patch: Option<&ExtensionToolbarMod>) -> Self {
        let name = self.name.clone();
        if let Some(words) = toolbar_caption(patch, || name) {
            self.words = words;
        }
        let Some(patch) = patch else { return self };
        if let Some(label) = patch.label.as_ref().filter(|label| !label.is_empty()) {
            self.name = label.clone();
        }
        if let Some(icon) = patch.icon.as_ref().filter(|icon| crate::symbol::pictured(icon)) {
            self.glyph = icon.clone();
        }
        if let Some(tip) = patch.tooltip.as_ref().or(patch.label.as_ref()) {
            self.tip = tip.clone();
        }
        self
    }
}
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Item {
    /// The tabs, or the one project's name.
    Title,
    /// Buttons that belong together, side by side.
    Group { id: String, buttons: Vec<Button>, style: ResolvedControlStyle },
    Words { id: String, words: String, style: ResolvedControlStyle },
    /// What somebody mounted at `target`, in the place of the item `id` or
    /// beside it.
    Mount { id: String, target: String, spec: Box<UiComponentSpec> },
    Space,
}
impl Item {
    /// The toolbar item it is or belongs to.
    pub fn id(&self) -> &str {
        match self {
            Self::Title => "title",
            Self::Group { id, .. } | Self::Words { id, .. } | Self::Mount { id, .. } => id,
            Self::Space => SPACE,
        }
    }
    pub fn style(&self) -> Option<&ResolvedControlStyle> {
        match self {
            Self::Group { style, .. } | Self::Words { style, .. } => Some(style),
            _ => None,
        }
    }
}
fn mounted(id: &str, mount: &UiComponentMount) -> Item {
    Item::Mount { id: id.into(), target: mount.target.clone(), spec: Box::new(mount.component.clone()) }
}
/// `mounts` round `own`: one that replaces takes its place, the others stand
/// before or after it.
fn composed(id: &str, mounts: &[&UiComponentMount], own: Vec<Item>) -> Vec<Item> {
    let of = |mode| mounts.iter().filter(move |m| m.mode == mode).map(|m| mounted(id, m));
    let mut replaced: Vec<Item> = of(UiMountMode::Replace).collect();
    if replaced.is_empty() {
        replaced = own;
    }
    of(UiMountMode::Prepend).chain(replaced).chain(of(UiMountMode::Append)).collect()
}
/// The three parts of the bar.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Zones {
    pub leading: Vec<Item>,
    pub center: Vec<Item>,
    pub trailing: Vec<Item>,
}
impl Zones {
    pub fn all(&self) -> impl Iterator<Item = &Item> {
        self.leading.iter().chain(&self.center).chain(&self.trailing)
    }
}

/// What the toolbar was told.
#[derive(Default)]
pub(super) struct Bar {
    pub open_panels: BTreeSet<String>,
    pub export: Option<ExportActivity>,
    pub sync: Option<SyncStatus>,
    /// The project's branch, and whether its menu opens.
    pub branch: Option<(String, bool)>,
    pub launcher: Launcher,
    /// There is a project, and the Agent panel is in view.
    pub agent: (bool, bool),
    pub declaration: Option<Vec<Value>>,
    pub items: Vec<ExtensionToolbarItem>,
    pub mods: Vec<ExtensionToolbarMod>,
    pub add: Vec<ExtensionAddMenuItem>,
    pub over: ToolbarOverride,
    pub tool: String,
    pub timeline_tool: String,
    pub shape: String,
    pub task: Option<TaskStatus>,
    pub receiving: usize,
}
/// What of the window decides which tools there are.
pub(super) struct Around<'a> {
    /// Home or a page stands over the project.
    pub aside: bool,
    pub menu: Option<&'a MenuState>,
    pub now: u64,
    pub tokens: &'a Tokens,
    /// The styles and mounts, each control bound to a panel with its state.
    pub controls: &'a ControlStyleRegistry,
}

impl Bar {
    /// The changes to the stock items: the declaration's, the extensions' and
    /// the agent's, the last one winning.
    pub fn mods(&self, base: &[String]) -> Vec<ExtensionToolbarMod> {
        let declared = self.declaration.iter().flatten().filter_map(|item| {
            let target = toolbar_items::native_id(item);
            if toolbar_items::custom(item) || matches!(target, SPACE | FLEXIBLE | "settings") {
                return None;
            }
            let text = |key| toolbar_items::text(item, key).map(str::to_owned);
            Some(ExtensionToolbarMod {
                target: target.into(),
                label: text("label"),
                icon: text("icon"),
                tooltip: text("tooltip"),
                ..Default::default()
            })
        });
        let own = self.own_mods();
        let ext = self.mods.iter().filter(|m| {
            self.over.hide_extension_items != Some(true)
                && !own.iter().any(|own| own.target == m.target)
        });
        let all: Vec<_> = declared.chain(ext.cloned()).chain(own.iter().cloned()).collect();
        toolbar_mods_for(&all, base)
    }
    fn own_mods(&self) -> Vec<ExtensionToolbarMod> {
        let mut mods: Vec<ExtensionToolbarMod> = vec![];
        fn of<'a>(mods: &'a mut Vec<ExtensionToolbarMod>, target: &str) -> &'a mut ExtensionToolbarMod {
            let at = mods.iter().position(|m| m.target == target).unwrap_or_else(|| {
                mods.push(ExtensionToolbarMod { target: target.into(), ..Default::default() });
                mods.len() - 1
            });
            &mut mods[at]
        }
        for id in &self.over.hidden {
            of(&mut mods, id).hidden = Some(true);
        }
        for (id, patch) in &self.over.item_overrides {
            let own = of(&mut mods, id);
            own.label = patch.label.clone();
            own.icon = patch.icon.clone();
            own.tooltip = patch.tooltip.clone();
            own.badge = patch.badge.clone();
            own.hidden = patch.hidden.or(own.hidden);
        }
        if let Some(segments) = &self.over.tool_segments {
            of(&mut mods, "tools").segments = Some(
                segments
                    .iter()
                    .filter_map(|name| menu::tool_index(name))
                    .map(|i| menu::TOOLS[i].0.to_owned())
                    .collect(),
            );
        }
        mods
    }

    /// What the bar shows now, part by part.
    pub fn zones(&self, around: &Around) -> Zones {
        let base = toolbar_items::order(self.declaration.as_deref());
        let mods = self.mods(&base);
        let (own_items, spacers) = parse_control_custom_items(&self.over.custom_items);
        let extensions: Vec<(&str, Vec<&ExtensionToolbarItem>)> = EXT_TOOLBAR_ZONES
            .iter()
            .map(|(strip, zone)| {
                let theirs = self.items.iter().filter(|item| {
                    self.over.hide_extension_items != Some(true)
                        && !extension_hidden(&self.over.hidden, strip, item)
                });
                let mut items: Vec<_> =
                    theirs.chain(&own_items).filter(|item| item.zone == *zone).collect();
                items.sort_by_key(|item| item.order);
                (*strip, items)
            })
            .filter(|(strip, items)| !items.is_empty() || !self.strip_mounts(strip, around).is_empty())
            .collect();
        let present: Vec<String> = base
            .iter()
            .filter(|id| !matches!(id.as_str(), SPACE | FLEXIBLE))
            .cloned()
            .chain(extensions.iter().map(|(strip, _)| (*strip).to_owned()))
            .collect();
        let order = resolve_toolbar_order_from_base(
            &base,
            self.over.order.as_deref(),
            &mods,
            &spacers,
            &present,
        );
        let hidden = self.over.hidden.iter().map(|id| id.to_ascii_lowercase()).collect();
        let centered = self
            .over
            .centered
            .clone()
            .unwrap_or_else(|| toolbar_items::centered(self.declaration.as_deref(), &hidden));
        // With the bar's own items hidden, the tabs and Settings are left.
        let all = self.over.visible != Some(false);
        let mut parts: Vec<Vec<Item>> = vec![vec![]];
        let mut middle = vec![];
        for id in &order {
            if id == FLEXIBLE {
                parts.push(vec![]);
                continue;
            }
            if !all && !matches!(id.as_str(), "title" | "settings") {
                continue;
            }
            let items = self.items(id, &mods, &extensions, around);
            if centered.iter().any(|c| c == id) && id != "title" {
                middle.extend(items.into_iter().map(|item| (parts.len() - 1, item)));
            } else if let Some(part) = parts.last_mut() {
                part.extend(items);
            }
        }
        let trailing = if parts.len() > 1 { parts.pop().unwrap_or_default() } else { vec![] };
        let leading = parts.remove(0);
        // Those said to stand in the middle keep their place among what is
        // between the flexible spaces anyway.
        let mut center: Vec<Item> = vec![];
        let mut at = 0;
        for (i, part) in parts.into_iter().enumerate() {
            while middle.get(at).is_some_and(|(in_part, _)| *in_part <= i + 1) {
                center.push(middle[at].1.clone());
                at += 1;
            }
            center.extend(part);
        }
        center.extend(middle.drain(at..).map(|(_, item)| item));
        Zones { leading: tidy(leading), center: tidy(center), trailing: tidy(trailing) }
    }

    fn strip_mounts<'a>(&self, strip: &str, around: &Around<'a>) -> Vec<&'a UiComponentMount> {
        let zone = EXT_TOOLBAR_ZONES.iter().find(|(id, _)| *id == strip);
        zone.map_or_else(Vec::new, |(_, zone)| zone_component_mounts(around.controls, zone))
    }
    /// What stands for the item `id`: itself, styled, and what is mounted
    /// there. A mount goes with its item where that has no place now.
    fn items(
        &self,
        id: &str,
        mods: &[ExtensionToolbarMod],
        extensions: &[(&str, Vec<&ExtensionToolbarItem>)],
        around: &Around,
    ) -> Vec<Item> {
        if id == SPACE {
            return vec![Item::Space];
        }
        let (t, controls) = (around.tokens, around.controls);
        if id != "settings" && toolbar_hidden(mods, id) {
            return vec![];
        }
        if let Some((_, theirs)) = extensions.iter().find(|(strip, _)| *strip == id) {
            let own = self.strip(id, theirs, around);
            return composed(id, &self.strip_mounts(id, around), own);
        }
        let style = toolbar_style(t, controls, self.declaration.as_deref(), item_class(id), id);
        if style.hidden || id == "title" && resolve_tab_style(t, controls).hidden {
            return vec![];
        }
        let Some(mut own) = self.item(id, mods, around) else {
            return vec![];
        };
        if let Item::Group { style: own, .. } | Item::Words { style: own, .. } = &mut own {
            *own = style;
            // Only its glass is anybody's to take off Settings.
            if id == "settings" && self.over.settings.as_ref().and_then(|s| s.glass) == Some(false) {
                let bare = ControlStyle {
                    material: Some(ControlMaterial::Transparent),
                    shape: Some(ControlShape::Capsule),
                    ..Default::default()
                };
                own.overlay(&bare, t);
            }
        }
        let mount = controls.components.get(&format!("toolbar.{id}")).filter(|_| id != "settings");
        composed(id, &mount.into_iter().collect::<Vec<_>>(), vec![own])
    }
    /// The extensions' items of one strip: those of a group side by side, the
    /// others each on its own.
    fn strip(&self, id: &str, items: &[&ExtensionToolbarItem], around: &Around) -> Vec<Item> {
        let style = |class| toolbar_style(around.tokens, around.controls, self.declaration.as_deref(), class, "ext");
        let mut out: Vec<(Option<&str>, Vec<Button>)> = vec![];
        for item in items {
            let group = item.group.as_deref().filter(|group| !group.is_empty());
            match out.last_mut().filter(|(of, _)| group.is_some() && *of == group) {
                Some((_, buttons)) => buttons.push(self.extension(item)),
                None => out.push((group, vec![self.extension(item)])),
            }
        }
        out.into_iter()
            .map(|(group, buttons)| {
                let style = style(if group.is_some() { "segmented" } else { "button" });
                Item::Group { id: id.into(), buttons, style }
            })
            .filter(|item| item.style().is_none_or(|style| !style.hidden))
            .collect()
    }
    /// One of the toolbar's own items or the declaration's, if it has
    /// something to show now.
    fn item(&self, id: &str, mods: &[ExtensionToolbarMod], around: &Around) -> Option<Item> {
        let patch = mods.iter().find(|m| m.target == id);
        let group = |buttons: Vec<Button>| {
            let style = ResolvedControlStyle::unmodified(around.tokens);
            Some(Item::Group { id: id.into(), buttons, style })
        };
        let own = |button: Button| group(vec![button.patched(patch)]);
        let stock = |name: &str| {
            TOOLBAR_BUTTONS
                .iter()
                .find(|(id, ..)| *id == name)
                .map(|(id, glyph, label)| Button::new(id, glyph, label))
        };
        let named = self.over.display_mode.as_deref();
        let worded = |mut button: Button| {
            if matches!(named, Some("iconAndLabel" | "labelOnly")) && button.words.is_empty() {
                button.words = button.name.clone();
            }
            if named == Some("labelOnly") {
                button.glyph = String::new();
            }
            button
        };
        match id {
            "title" => Some(Item::Title),
            "tools" if !around.aside => group(self.tools(mods)),
            "add" if !around.aside => own(worded(Button {
                act: Act::Open,
                menu: self.add_menu(around),
                ..Button::new("add", "plus", "Add")
            })),
            "tasks" => {
                let task = self.task.clone().or_else(|| {
                    (self.receiving > 0).then(|| TaskStatus {
                        title: "Receiving dropped media".into(),
                        ..Default::default()
                    })
                })?;
                let mut menu = vec![MenuEntry::header(task.title.clone())];
                if !task.detail.is_empty() {
                    menu.push(MenuEntry::header(task.detail.clone()));
                }
                if let Some((label, command)) = &task.cancel {
                    menu.extend([MenuEntry::separator(), MenuEntry::item(label, command)]);
                }
                group(vec![Button {
                    lead: if task.finished { Lead::Glyph } else { Lead::Ring(task.progress) },
                    words: task.pill(),
                    tip: task.spoken(),
                    act: Act::Open,
                    menu,
                    ..Button::new("tasks", "sync.done", &task.title)
                }])
            }
            "sync" if !around.aside => {
                let status = self.sync.as_ref()?;
                own(Button {
                    lead: status.moving.map_or(Lead::Glyph, |share| {
                        Lead::Ring(share.map(|share| f32::from(share) / 100.))
                    }),
                    words: status.title.clone(),
                    tip: status.tooltip.clone(),
                    ..Button::new("sync", status.symbol, "Shared Project")
                })
            }
            "agent" => {
                let (project, visible) = self.agent;
                if !show_agent_button(project && !around.aside, visible) {
                    return None;
                }
                own(worded(Button {
                    tip: self.launcher.tooltip(around.now),
                    dot: self.launcher.toolbar_tone(false) == Tone::Attention,
                    ..stock("agent")?
                }))
            }
            "export" if !around.aside => {
                let mut button = stock("export")?;
                if named != Some("iconOnly") {
                    button.words = button.name.clone();
                }
                if named == Some("labelOnly") {
                    button.glyph = String::new();
                }
                let mut button = Button { loud: true, ..button.patched(patch) };
                if let Some(activity) = self.export {
                    button.lead = Lead::Ring(activity.percent.map(|share| f32::from(share) / 100.));
                    button.words = activity.title();
                    button.tip = activity.tooltip();
                }
                group(vec![button])
            }
            "panelLibrary" if !around.aside => own(worded(stock("panelLibrary")?)),
            "settings" => group(vec![stock("settings")?]),
            _ => self.declared(id, around),
        }
    }

    fn tools(&self, mods: &[ExtensionToolbarMod]) -> Vec<Button> {
        let button = |command: &str, glyph: &str, title: &str| Button {
            lit: self.tool == command,
            name: title.split(" (").next().unwrap_or(title).into(),
            tip: title.into(),
            ..Button::new(command, glyph, title)
        };
        // While a path is edited its own tools stand in their place.
        if VECTOR_TOOLS.iter().any(|(command, ..)| *command == self.tool) && self.tool != "toolPen" {
            let mut tools: Vec<_> =
                VECTOR_TOOLS.iter().map(|(command, glyph, title)| button(command, glyph, title)).collect();
            tools.push(Button {
                words: "Done".into(),
                act: Act::Send("toolSelect".into(), vec![]),
                ..Button::new("vectorDone", "", "Done")
            });
            return tools;
        }
        tool_segments(mods)
            .into_iter()
            .map(|segment| {
                let (command, glyph, title) = menu::TOOLS[segment as usize];
                let mut tool = button(command, glyph, title);
                match segment {
                    SELECT_SEGMENT => {
                        let held = format!("timeline.tool:{}", self.timeline_tool);
                        if let Some((_, label, key, glyph, _)) = menu::TIMELINE_TOOLS
                            .iter()
                            .find(|(command, ..)| *command == held && self.timeline_tool != "selection")
                        {
                            tool.glyph = (*glyph).into();
                            tool.tip = if key.is_empty() {
                                format!("Select: {label}")
                            } else {
                                format!("Select: {label} ({key})")
                            };
                        }
                        tool.menu = menu::TIMELINE_TOOLS
                            .iter()
                            .map(|(command, label, key, ..)| {
                                let mut row = MenuEntry::item(*label, *command).checked(*command == held);
                                row.shortcut = (!key.is_empty()).then(|| (*key).into());
                                row
                            })
                            .collect();
                    }
                    SHAPE_SEGMENT => {
                        if let Some((_, label, glyph)) =
                            SHAPES.iter().find(|(id, ..)| *id == self.shape && *id != "rect")
                        {
                            tool.glyph = (*glyph).into();
                            tool.tip = format!("{label} (Q)");
                        }
                        tool.menu = SHAPES
                            .iter()
                            .map(|(id, label, _)| {
                                MenuEntry::item(*label, format!("toolShape{COMMAND_ARGS}\"{id}\""))
                                    .checked(*id == self.shape)
                            })
                            .collect();
                    }
                    _ => {}
                }
                tool
            })
            .collect()
    }

    fn add_menu(&self, around: &Around) -> Vec<MenuEntry> {
        let spatial = around.menu.is_some_and(|menu| !menu.disabled.contains("studio.view"));
        let mut rows: Vec<MenuEntry> = ADD
            .iter()
            .chain(spatial.then_some(&ADD_3D).into_iter().flatten())
            .map(|(command, text)| match command.is_empty() {
                true => MenuEntry::separator(),
                false => {
                    // A key that isn't in the menu stands behind the label.
                    let (label, key) = text.trim_end_matches(')').split_once(" (").unzip();
                    MenuEntry {
                        enabled: !around.menu.is_some_and(|menu| menu.disabled.contains(*command)),
                        shortcut: menu::chord_for(command).or(key.map(str::to_owned)),
                        ..MenuEntry::item(label.unwrap_or(text), *command)
                    }
                }
            })
            .collect();
        let mut section = None;
        for (i, entry) in self.add.iter().enumerate() {
            if i == 0 || entry.section != section {
                rows.push(MenuEntry::separator());
                section = entry.section.clone();
                rows.extend(section.iter().filter(|s| !s.is_empty()).map(MenuEntry::header));
            }
            rows.push(MenuEntry::item(&entry.label, &entry.command));
        }
        rows
    }

    fn extension(&self, item: &ExtensionToolbarItem) -> Button {
        let (command, args) = command_and_args(&item.command);
        let words = match item.badge.as_deref().filter(|badge| !badge.is_empty()) {
            Some(badge) if item.label.is_empty() => badge.into(),
            Some(badge) => format!("{} ({badge})", item.label),
            None => item.label.clone(),
        };
        let name = if item.label.is_empty() { &item.tooltip } else { &item.label };
        Button {
            words,
            tip: if item.tooltip.is_empty() { name.clone() } else { item.tooltip.clone() },
            lit: extension_lit(item, &self.open_panels),
            enabled: !item.disabled,
            loud: matches!(item.variant.as_str(), "accent" | "primary"),
            act: match item.menu.is_empty() {
                false => Act::Open,
                true if is_protected_command(&command).is_some() => Act::Nothing,
                true => Act::Send(command, args),
            },
            menu: item.menu.iter().map(extension_row).collect(),
            ..Button::new(&item.id, item.icon.as_deref().unwrap_or_default(), name)
        }
        .told_apart()
    }

    /// An item the toolbar's own extension declares.
    fn declared(&self, id: &str, around: &Around) -> Option<Item> {
        let none = BTreeSet::new();
        let disabled = around.menu.map_or(&none, |menu| &menu.disabled);
        let desc = self
            .declaration
            .iter()
            .flatten()
            .find(|item| toolbar_items::native_id(item) == id && toolbar_items::custom(item))?;
        let text = |v: &Value, key| toolbar_items::text(v, key).unwrap_or_default().to_owned();
        let rows = || desc["items"].as_array().into_iter().flatten();
        let one = |v: &Value, id: &str| {
            let label = text(v, "label");
            let act = toolbar_items::command(v).map_or(Act::Nothing, |c| Act::Send(c.name, c.args));
            let mut button = Button::new(id, &text(v, "icon"), &label);
            button.tip = Some(text(v, "tooltip")).filter(|tip| !tip.is_empty()).unwrap_or(label);
            button.enabled = toolbar_items::enabled(desc, disabled) && toolbar_items::enabled(v, disabled);
            button.lit = toolbar_items::selected(v, &self.tool, around.menu).unwrap_or(false);
            button.act = act;
            button.told_apart()
        };
        let buttons = match toolbar_items::text(desc, "kind").unwrap_or_default() {
            "label" => {
                let style = ResolvedControlStyle::unmodified(around.tokens);
                return Some(Item::Words { id: id.into(), words: text(desc, "label"), style });
            }
            "menu" => {
                let menu = rows()
                    .filter_map(|row| {
                        let command = toolbar_items::command(row)?;
                        let mut entry = MenuEntry::item(text(row, "label"), with_args(&command))
                            .checked(
                                toolbar_items::selected(row, &self.tool, around.menu).unwrap_or(false),
                            );
                        entry.enabled = toolbar_items::enabled(row, disabled);
                        Some(entry)
                    })
                    .collect();
                vec![Button { act: Act::Open, menu, ..one(desc, id) }]
            }
            "segmented" | "group" => rows()
                .map(|row| one(row, &format!("{id}.{}", text(row, "id"))))
                .collect(),
            _ => vec![one(desc, id)],
        };
        Some(Item::Group { id: id.into(), buttons, style: ResolvedControlStyle::unmodified(around.tokens) })
    }
}

/// A command and its arguments as one menu row carries them.
pub(super) fn with_args(command: &Command) -> String {
    if command.args.is_empty() {
        command.name.clone()
    } else {
        format!("{}{COMMAND_ARGS}{}", command.name, Value::from(command.args.clone()))
    }
}
fn extension_row(item: &ExtensionMenuItem) -> MenuEntry {
    if item.separator {
        return MenuEntry::separator();
    }
    MenuEntry {
        enabled: !item.disabled,
        shortcut: item.key.clone(),
        children: item.submenu.iter().map(extension_row).collect(),
        ..MenuEntry::item(&item.label, item.command.clone().unwrap_or_default()).checked(item.checked)
    }
}
/// No space first or last, and never two.
pub(super) fn tidy(items: Vec<Item>) -> Vec<Item> {
    let mut out: Vec<Item> = vec![];
    for item in items {
        if item != Item::Space || !matches!(out.last(), None | Some(Item::Space)) {
            out.push(item);
        }
    }
    if out.last() == Some(&Item::Space) {
        out.pop();
    }
    out
}

/// A hint with its Mac shortcut spelled as this keyboard has it.
pub(super) fn spelled(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('(') {
        out.push_str(before);
        out.push('(');
        let Some((inside, after)) = after.split_once(')') else {
            rest = after;
            break;
        };
        if inside.contains(['⌘', '⌥', '⌃', '⇧']) {
            out.push_str(&crate::keymap::shortcut_label(inside));
        } else {
            out.push_str(inside);
        }
        out.push(')');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// How readily an item goes into the menu at the bar's end: the lowest goes
/// first. The title, Settings and the work under way always stay.
fn keeps(id: &str) -> Option<u8> {
    Some(match id {
        "title" | "settings" | "tasks" => return None,
        "panelLibrary" => 1,
        "sync" => 2,
        "agent" => 3,
        "add" => 4,
        "export" => 5,
        "tools" => 6,
        _ => 0,
    })
}
/// Which of `items` (id and width) go into the menu so that the rest is no
/// wider than `room`, the menu's own button of `more` included.
pub(super) fn folded(items: &[(&str, f32)], room: f32, more: f32) -> Vec<bool> {
    let mut out = vec![false; items.len()];
    let mut wide: f32 = items.iter().map(|(_, width)| width).sum();
    if wide <= room {
        return out;
    }
    wide += more;
    let mut order: Vec<(u8, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, (id, _))| Some((keeps(id)?, i)))
        .collect();
    // Of two alike the one further back goes first.
    order.sort_by_key(|(rank, i)| (*rank, std::cmp::Reverse(*i)));
    for (_, i) in order {
        if wide <= room {
            break;
        }
        out[i] = true;
        wide -= items[i].1;
    }
    out
}
/// The rows of the items that were folded away, a mount's as `mounted` has
/// them.
pub(super) fn rows<'a>(
    items: impl IntoIterator<Item = &'a Item>,
    mounted: impl Fn(&UiComponentSpec) -> Vec<MenuEntry>,
) -> Vec<MenuEntry> {
    let mut rows = vec![];
    for item in items {
        let buttons = match item {
            Item::Group { buttons, .. } => buttons,
            Item::Mount { spec, .. } => {
                let own = mounted(spec);
                if !rows.is_empty() && own.len() > 1 {
                    rows.push(MenuEntry::separator());
                }
                rows.extend(own);
                continue;
            }
            _ => continue,
        };
        if !rows.is_empty() && buttons.len() > 1 {
            rows.push(MenuEntry::separator());
        }
        for button in buttons {
            let mut row = match &button.act {
                Act::Open => MenuEntry::submenu(button.name.clone(), button.menu.clone()),
                Act::Send(name, args) => MenuEntry::item(
                    button.name.clone(),
                    with_args(&Command { name: name.clone(), args: args.clone(), token: None }),
                ),
                Act::Nothing => continue,
            };
            row.enabled = button.enabled && !item.style().is_some_and(|style| style.disabled);
            row.checked = button.lit;
            rows.push(row);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_design::{Accessibility, Scheme};
    use serde_json::json;
    use std::sync::LazyLock;

    fn around(aside: bool) -> Around<'static> {
        static STOCK: LazyLock<(Tokens, ControlStyleRegistry)> = LazyLock::new(|| {
            (Tokens::new(Scheme::Dark, Accessibility::default()), ControlStyleRegistry::default())
        });
        Around { aside, menu: None, now: 0, tokens: &STOCK.0, controls: &STOCK.1 }
    }
    fn ids(items: &[Item]) -> Vec<&str> {
        items
            .iter()
            .map(|item| match item {
                Item::Mount { target, .. } => target,
                Item::Space => " ",
                _ => item.id(),
            })
            .collect()
    }
    fn buttons(items: &[Item], group: &str) -> Vec<Button> {
        items
            .iter()
            .find_map(|item| match item {
                Item::Group { id, buttons, .. } if id == group => Some(buttons.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn the_stock_bar_has_the_tools_in_its_middle() {
        let bar = Bar::default();
        let zones = bar.zones(&around(false));
        assert_eq!(ids(&zones.leading), ["title"]);
        assert_eq!(ids(&zones.center), ["tools", "add"]);
        assert_eq!(ids(&zones.trailing), ["export", " ", "panelLibrary", "settings"]);
        let zones = bar.zones(&around(true));
        assert_eq!(ids(&zones.center), [""; 0], "Home has no tools");
        assert_eq!(ids(&zones.trailing), ["settings"]);
    }

    #[test]
    fn a_task_stands_apart_from_what_follows() {
        let bar = Bar {
            task: Some(TaskStatus { title: "Proxies".into(), ..Default::default() }),
            ..Default::default()
        };
        let trailing = bar.zones(&around(false)).trailing;
        assert_eq!(ids(&trailing), ["tasks", " ", "export", " ", "panelLibrary", "settings"]);
        assert_eq!(buttons(&trailing, "tasks")[0].lead, Lead::Ring(None));
    }

    #[test]
    fn a_path_being_edited_has_its_own_tools() {
        let mut bar = Bar { tool: "toolBend".into(), ..Default::default() };
        let tools = buttons(&bar.zones(&around(false)).center, "tools");
        assert_eq!(tools.len(), 5);
        assert!(tools[2].lit);
        assert_eq!(tools[4].act, Act::Send("toolSelect".into(), vec![]));
        bar.tool = "toolPen".into();
        assert_eq!(buttons(&bar.zones(&around(false)).center, "tools").len(), STOCK_TOOLS);
    }

    #[test]
    fn select_and_shape_show_the_variant_in_hand() {
        let bar = Bar { timeline_tool: "split".into(), shape: "star".into(), ..Default::default() };
        let tools = buttons(&bar.zones(&around(false)).center, "tools");
        assert_eq!((&*tools[0].glyph, &*tools[0].tip), ("timeline.blade", "Select: Blade (C)"));
        assert_eq!(tools[2].glyph, "star");
        let star = tools[2].menu.iter().find(|row| row.checked).unwrap();
        assert_eq!(command_and_args(&star.command), ("toolShape".into(), vec![json!("star")]));
    }

    #[test]
    fn a_glyph_without_a_picture_is_its_name() {
        let button = |glyph: &str| Button::new("one", glyph, "One").told_apart();
        assert_eq!((button("star").words.as_str(), button("star").glyph.as_str()), ("", "star"));
        assert_eq!((button("no.such").words.as_str(), button("no.such").glyph.as_str()), ("One", ""));
        assert_eq!(Button { words: "Two".into(), ..Button::new("one", "no.such", "One") }.told_apart().words, "Two");
    }
    #[test]
    fn hidden_and_renamed_items_and_extensions_are_heard() {
        let bar = Bar {
            over: ToolbarOverride {
                hidden: vec!["add".into(), "settings".into()],
                custom_items: vec![json!({"id": "grade", "icon": "sparkles", "zone": "trailing", "command": "grade.open"})],
                ..Default::default()
            },
            mods: vec![ExtensionToolbarMod {
                target: "export".into(),
                label: Some("Deliver".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let zones = bar.zones(&around(false));
        assert_eq!(ids(&zones.center), ["tools"]);
        assert!(ids(&zones.trailing).contains(&"settings"), "Settings always stays");
        assert_eq!(buttons(&zones.trailing, "export")[0].words, "Deliver");
        assert_eq!(
            buttons(&zones.trailing, "extToolbarTrailing")[0].act,
            Act::Send("grade.open".into(), vec![])
        );
    }

    #[test]
    fn mounts_stand_before_after_or_in_place_of_an_item() {
        let mut controls = ControlStyleRegistry::default();
        let mut mount = |target: &str, mode| {
            let spec = serde_json::from_value(json!({"id": target, "kind": "label", "label": "A"})).unwrap();
            controls.mount(target, mode, spec).unwrap();
        };
        mount("toolbar.tools", UiMountMode::Prepend);
        mount("toolbar.add", UiMountMode::Replace);
        mount("toolbar.trailing.a", UiMountMode::Append);
        mount("toolbar.trailing.b", UiMountMode::Prepend);
        mount("toolbar.sync", UiMountMode::Append);
        let item = |id: &str, group: Option<&str>| ExtensionToolbarItem {
            id: id.into(),
            zone: "trailing".into(),
            group: group.map(str::to_owned),
            ..Default::default()
        };
        let mut bar = Bar {
            items: vec![item("one", None), item("two", Some("g")), item("three", Some("g"))],
            ..Default::default()
        };
        let zones = bar.zones(&Around { controls: &controls, ..around(false) });
        assert_eq!(ids(&zones.center), ["toolbar.tools", "tools", "toolbar.add"]);
        let strip = ["toolbar.trailing.b", "extToolbarTrailing", "extToolbarTrailing", "toolbar.trailing.a"];
        assert!(ids(&zones.trailing).windows(4).any(|ids| ids == strip), "{:?}", ids(&zones.trailing));
        assert!(!ids(&zones.trailing).contains(&"toolbar.sync"), "it goes with its item");
        bar.over.hidden = vec!["extensions".into()];
        let zones = bar.zones(&Around { controls: &controls, ..around(false) });
        assert!(!ids(&zones.trailing).contains(&"extToolbarTrailing"), "only what is mounted is left");
        assert!(ids(&zones.trailing).contains(&"toolbar.trailing.a"));
    }

    #[test]
    fn a_narrow_bar_folds_the_least_needed_first() {
        let items = [("tools", 160.), ("add", 28.), ("export", 80.), ("panelLibrary", 40.), ("settings", 28.)];
        assert_eq!(folded(&items, 336., 28.), [false; 5]);
        assert_eq!(folded(&items, 335., 28.), [false, false, false, true, false]);
        assert_eq!(folded(&items, 300., 28.), [false, true, false, true, false]);
        assert_eq!(folded(&items, 0., 28.), [true, true, true, true, false]);
    }

    #[test]
    fn a_folded_group_is_rows_and_a_menu_a_submenu() {
        let zones = Bar::default().zones(&around(false));
        let rows = rows(&zones.center, |_| vec![]);
        assert_eq!(rows.len(), STOCK_TOOLS + 1);
        assert_eq!(rows[STOCK_TOOLS].label, "Add");
        assert!(rows[STOCK_TOOLS].children.iter().any(|row| row.command == "import"));
    }

    #[test]
    fn a_key_behind_a_label_is_the_rows_own() {
        let state = MenuState::default();
        let rows = Bar::default().add_menu(&Around { menu: Some(&state), ..around(false) });
        let row = rows.iter().find(|row| row.command == "studio.addMenu").unwrap();
        assert_eq!((row.label.as_str(), row.shortcut.as_deref()), ("Add 3D Object…", Some("⇧A")));
        assert_eq!(menu::glyphs("⇧A"), "Shift+A");
    }

    #[test]
    fn shortcuts_in_hints_are_this_keyboards() {
        assert_eq!(spelled("Text (⌘T)"), "Text (Ctrl+T)");
        assert_eq!(spelled("Shape (Q)"), "Shape (Q)");
        assert_eq!(spelled("Agent is working, running 5s"), "Agent is working, running 5s");
    }
}
