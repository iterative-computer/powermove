---
name: mash-editors
description: Reshape Powermove's interface around the person (onboarding's "Your interface" request): the one editor they know, how much they have edited, what they make. Layout, pages, tools and keys only; its look never changes.
---

# Fit Powermove to the person

Change what is where and how it works, radically; never how it looks. Powermove's theme, colours, control styles, radii and type stay exactly as they are: no `pm.theme.patch`, no `pm.controls.preset`, no style on what you mount. It is not a copy of their editor: it is Powermove, shaped so they find their way of working. Read customize-editor for the calls.

**Plan first** (your plan tool if any): a task per change, then "Check it".

**Their level decides how much is there:**
- New to editing: their agent is their editor. The Agent panel ("agent") is the first tab on the right, tabbed with Properties (`pm.layout.tabWith("agent", "inspector")`, Agent showing), so they ask for what they want. Around it one simple page: a big viewer, the timeline in tracks, the Project panel; Effects, Easing, Color and Scopes closed (`pm.layout.close`); the essentials as toolbar buttons (`pm.chrome.toolbar.set({ customItems: [{ id, label, icon, command }] })`: Import, Split, Captions, Export); Powermove's keys.
- A few projects: the Agent panel beside Properties; two or three pages; the panels their work needs a click away.
- Regular or "it's my job": the Agent a key away; every page and panel a key or a click away; full keymaps; every trim tool on keys (`timeline.tool:ripple`, `timeline.tool:roll`, `timeline.tool:slip`, `timeline.tool:slide`, `timeline.tool:split`).

**Their editor decides where things are:**
- DaVinci Resolve: pages that switch, a workspace each (`pm.workspace.create({ name, layout })`: Media, Edit with a full-width tracks timeline, Color with Scopes, Deliver), its page bar (`pm.controls.mount("chrome.bottomBar", { id, kind: "tabBar", options: [{ id: <workspace id>, label, icon, command: "workspace.activate" }, …] })`), its panel buttons along the top (`pm.controls.mount("chrome.topBar", { id, kind: "row", children: [{ id, kind: "button", label: "Media Pool", icon, command: "panel.toggle", commandArgs: ["assets"] }, … Effects "fxbrowser", { id, kind: "spacer" }, Mixer "mixer", Inspector "inspector"] })`), its names (`pm.chrome.panelHeaders.set("assets", { title: "Media Pool" })`), track headers and tall tracks that show each video clip as a filmstrip (`pm.chrome.timeline.set({ showTrackHeaders: true, rowHeight: 48, gutterWidth: 240 })`: a row of 40 or more draws filmstrips; keep the header column wide enough for track names), keys `pm.keymap.setPreset("davinci-resolve")`.
- After Effects: a layers timeline with switch columns and headers (`pm.chrome.timeline.set({ columns, showColumnHeaders: true })`), Effect Controls tabbed with the Project panel, Effects & Presets and Easing stacked on the right, its tool row (`pm.chrome.toolbar.set({ toolSegments })`), keys "after-effects".
- Premiere: Import, Edit and Export pages, tracks, its keys. Final Cut: its Browser (a fork of "assets": Libraries and Smart Collections down the side, each clip a filmstrip row you skim), Effects beside the timeline, a headerless storyline (the timeline in tracks, `showTrackHeaders: false`, filmstrip rows, `magneticStyle`), a compact toolbar, its keys. CapCut: a big preview, its category tab bar over the left panel (Media, Audio, Text, Effects, Captions) and its cut actions in a row above the timeline. Blender: a left tool rail (`chrome.leftRail`), dense panels.

**Build what the stock panels can't, in Powermove's kit:** at least one panel per person that works like their editor, not a renamed stock one. Fork the built-in that holds the data (`pm.extensions.fork({ id: "assets" })` keeps the Project panel's media, posters and actions: make it Resolve's Media Pool with bins down the side and a big thumbnail grid, or Final Cut's browser of filmstrips; the timeline, Properties ("inspector") and viewer fork the same way), or write a new panel for what has no stock home (a beginner's storyboard of clip cards, CapCut's big-button deck, a podcast's speaker strip). Draw with `powermove/components` (PushButton, SegmentedControl, List, Glass) and colour tokens so it stays Powermove, never flat coloured tiles; fill it with the project's real media, folders and counts, no empty or clipped parts; a host poster draws with `<img resource={poster}>`; a button that asks the Agent runs `workspace.runCommand("agent.ask", [prompt])`, never copy-and-paste. Follow `EXTENSIONS.md` (start_session with includeExtensionStaging, pm.panels.begin, publish, ready); `pm.panels.replace(builtinId, panelId)` puts a fork in the built-in's place.

**Land it in one swap:** the person watches the window, so it changes once. The Agent panel stays open and visible on every page (the first tab of its group, never behind another). Build off screen first: publish panels and make each page with `pm.workspace.create({ name, layout })` without activating it. Then ONE final script does the rest together, so it lands as one swap: the keys, bars, toolbar and timeline, then `pm.workspace.update(id, { captureInterface: true, agentStarters })` for every page (three `{ label, prompt }` the Agent panel offers there, written for this person and page: a colourist's Color page "Match these shots", a beginner "Make it a TikTok"), then activates the first page.

**Timeline:** shown track headers are at least 200 wide (`gutterWidth`); a cutting timeline is in tracks, never a staircase of layers.

**What they make decides what is one click away:** short-form a 9:16 workflow; motion graphics the layers timeline, Pre-compose and the Graph Editor on the toolbar; podcasts and interviews the Transcript and Captions panels; film the tracks timeline and Scopes.

**Interface only:** never touch layers, media or compositions.

**Check behaviour without flipping pages:** read each page back with `pm.workspace.get(id)`, and read back `pm.workspace.get()`, `pm.controls.get("chrome.bottomBar")`, `pm.keymap.get()`, `pm.timelineUi.get()` and the toolbar; capture `"window"` once before and once after. Then read `(await pm.ui.read("workspace")).fit`: its `problems` (this page) and each `otherPages[].problems` name squeezed panels, cut-short tabs and crowded headers. Fix every one and read again until all are empty. Then look at the after capture: every track shows without scrolling, track names whole, no row sliced at a panel edge, no big empty area.

**Reply plainly:** what moved, what works differently, the keys and buttons to try first, how to undo it (Settings › Mods & Extensions).
