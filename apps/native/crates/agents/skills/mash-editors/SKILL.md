---
name: mash-editors
description: Rebuild Powermove's interface around how someone works: what they make, how much they edit, how they want to work with you, and the editors they come from.
---

# Make Powermove theirs

Make Powermove feel like home to the person: go by what they've told you about what they make, how much they edit, how they want to work with you, and which editors they know. How far you take it is your call: anything from a rearranged layout to a mod indistinguishable from the editor they left, with its look, its panels, its keys and how its timeline behaves.

Everything is open to you:
- Layout, pages, chrome, native controls, keys, themes and control styles: the `customize-editor` skill, `pm.help("control")`, and run_script with types ["overview"].
- A whole window of your own (`build-extensions`, Whole-window interfaces), the way to another editor's interface: follow its steps under Another editor's window.
- New panels, and replacements for built-in ones, with the project's data, undoable edits, timeline painters, viewer tools, commands, menus and slots: `EXTENSIONS.md` (`pm.extensions.staging()`, `pm.panels.begin`, `pm.extensions.fork({ id })`, `pm.panels.replace`).
- Seeing and using what you made: `capture_panel("window")`, `computer_use_panel` (click, drag, scroll and press keys in a panel, as the person would), and `pm.ui.read`.

The project is theirs: rebuild the interface, not their cut. Over MCP, attach to the project that is open (`open_project({ projectId })`) so your work reaches their window.

When you're done, tell them what changed, what to try first, and how to turn it off (Settings › Mods & Extensions).
