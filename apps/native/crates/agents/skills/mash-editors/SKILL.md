---
name: mash-editors
description: Rebuild Powermove around the person who answered onboarding's "Your interface" questions: what they make, how much they edit, how they want to work with you, and the editors they come from.
---

# Make Powermove theirs

The person told you what they make, how much they edit, how they want to work with you, and which editors they know. Make Powermove feel like home to them. How far you take it is your call: anything from a rearranged layout to a mod indistinguishable from the editor they left, with its look, its panels, its keys and how its timeline behaves.

Everything is open to you:
- Layout, pages, chrome, native controls, keys, themes and control styles: the `customize-editor` skill, `pm.help("control")`, and run_script with types ["overview"].
- New panels, and replacements for built-in ones, with the project's data, undoable edits, timeline painters, viewer tools, commands, menus and slots: `EXTENSIONS.md` (`pm.extensions.staging()`, `pm.panels.begin`, `pm.extensions.fork({ id })`, `pm.panels.replace`).
- Seeing and using what you made: `capture_panel("window")`, `computer_use_panel` (click, drag, scroll and press keys in a panel, as the person would), and `pm.ui.read`.

The project is theirs: rebuild the interface, not their cut. Over MCP, attach to the project that is open (`open_project({ projectId })`) so your work reaches their window.

When you're done, tell them what changed, what to try first, and how to turn it off (Settings › Mods & Extensions).
