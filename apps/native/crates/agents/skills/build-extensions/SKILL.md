---
name: build-extensions
description: Write an effect, transition, layer type, panel, tool or theme for Powermove: where the files go, the native look, and what to check before saying it works.
---

# Build an extension

For a panel or an interface read `types ["panel-api"]`: the whole panel API on two pages. For an effect read the types of "extensions". That is enough to write; `EXTENSIONS.md` in the staging folder's `apiPackDirectory` is the reference behind them: search it, don't read it through. Never invent a host service.

## Few steps
What you read and write is paid for again at every later step. A whole interface is about ten (one like an editor they named takes more: see Another editor's window):
1. One script writes every file (`pm.extensions.write({ path: text })`) and ends with `pm.extensions.publish()`, which takes all you changed and answers when the panels run, with what is wrong. What failed stays staged.
2. One script puts it in place (a whole interface with `pm.chrome.window.set`, a panel with `pm.panels.replace` or `pm.layout`) and names the interface: `pm.chrome.name.set("After Effects")`.
3. One `capture_panel("window")`. List all that is wrong, mend it in one script of `pm.extensions.edit(path, [{ find, replace }])`, look once more. What runs already updates as the script ends (`live` in its result).
- Live values come from `powermove/live`; write no bindings, subscriptions or polling for them.
- Never read a whole built-in or write a file twice: `pm.extensions.outline(path)`, then `read(path, ["Header"])`, then `edit`. Fork a built-in (`pm.extensions.fork`) only to keep most of it; a new panel is shorter.
- No sleeps or loops: `pm.ui.act(panel, "click", { control })` answers once the panel has settled.

## Effects, transitions, layers
- Use an installed effect when one fits. A new one belongs in Effects & Presets with keyframeable parameters and a plain name, never the project's; its group is Blur & Sharpen, Light & Shadow, Color, Stylize, Distort or Generate. An effect request never makes a panel.
- Draft with render_effect_lab, check with `pm.extensions.validateEffect`. backdrop: true reads u_backdrop. Offsets are u_effectScale * u_texel, noise uses effectPixel(), never screen coordinates. Declare viewportPadding before viewportSafe.

## Blending in an effect
Colours are premultiplied, so keep the alpha. light is the colour to lay over (0-1), u_amount its strength (your own parameter):
- Screen: `vec4 s = texture(u_tex, v_st); vec3 l = light * u_amount; o = vec4(s.rgb + l * (s.a - s.rgb), s.a);`
- Add: `o = vec4(min(s.rgb + l * s.a, vec3(s.a)), s.a);` Multiply: `o = vec4(s.rgb * mix(vec3(1.0), light, u_amount), s.a);`
- Screen the layer onto what is below it: backdrop: true, then `vec4 s = texture(u_tex, v_st); vec4 b = bd(v_st); o = vec4(s.rgb + b.rgb * (s.a - s.rgb), s.a);`
- A written effect draws its light itself; it can't take another layer as input. To screen footage or a picture, put it on a layer above with `blend: "screen"`, or use the installed `calculations` effect: `{ map: otherLayer, mode: 2 }` is Screen. The installed Blend effect has no Screen.

## Panels
- Unless the person asked for another style or named an editor, it looks as if it shipped with the app: design tokens, light and dark, no second card or title bar, own palette, gradients, big headings or raised buttons.
- About five main controls, the rest under More. Controls edit the real layers, with keyframes and Undo.
- Make new panels adaptive by default with native controls and live theme tokens for colors, spacing and type. Keep user colors and artwork intact.
- For one new panel, `pm.panels.begin` first, `pm.panels.build` as parts are ready, then its ready step with the panel's id, or cancel with the error.
- Add rather than replace where that does it: slots, toolbar, panelHeader, menuBar, tools, menus, commands, themes.

## Whole-window interfaces
- Asked for an interface ("like After Effects", "a mockup tool"), make one extension that is the whole window, its files one per area, `"apiVersion": 4, "contributes": ["window"]` in its manifest: declared so, anyone who installs it finds it in Settings beside the other interfaces. Parts swapped into Powermove's docks and toolbar still look like Powermove: only for a change to the standard interface.
- `pm.chrome.window.set({ panel: id })` makes it the window; the person's layout waits, and Settings > Mods & Extensions turns yours off (add no rollback of your own).
- `<Viewer fit="contain" inset={24} />` is the live composition with its handles, one per window. Put panels beside or over it; never rebuild the picture.
- Check `await pm.ui.read("workspace")` and `await pm.panels.listRegistered()` before taking over the window. Give open user panels a tab or dock with `<Panel id={panelId} />` using the existing registered id. Mount each at most once and preserve the original extension.
- `<Panel id="timeline" />` is Powermove's own panel (timeline, inspector, assets, mixer, agent …) in a box of yours. In a window like another editor, draw your own instead.
- Give what finishes the job: play, scrub, undo, export, all through the same commands.
- The top 52 points are for getting around: the app draws Home and the project's name at the left, Agent and Settings at the right. Between them go your pages and one main action, each running a real command. `navigation: false` only when you draw Home and the project menu yourself.
- A control you draw on a canvas needs role, label, aria-valuenow/min/max and arrow keys.

## Another editor's window
"Like After Effects", "make it Premiere", "1:1" all ask the same: someone who knows that editor should take yours for it. Its look wins over Powermove's in every part.
1. See it first. Find a picture of its default workspace in its current version. A search that is refused or limited: wait as long as it says and ask again, then open the maker's own help pages or a review and look at the pictures there. Only when all of that fails go by memory, and say so in your answer.
2. List what you see, part by part: tool bar, every panel and its tabs, the timeline's columns and rows, the right side, the bottom edge; with sizes as shares of the window, colours, type size, icons in their order.
3. Draw every part yourself, the timeline, properties and project panels too: a `<Panel>` of Powermove's looks like Powermove. `<Viewer>` and the person's own extension panels stay. Rows are as dense as the original's, icons as fine.
4. Capture the window and go down the list against the picture. Mend all that differs, capture again, and repeat until nothing on the list does. Quick is not the aim here: the first capture is never the last.

## Check
Compiling is not proof. Use it: the rendered frames for an effect; for an interface a few controls that matter, in one script, then the project for what changed. Fix what fails. Say what you couldn't check.
