---
name: build-extensions
description: Write an effect, transition, layer type, panel, tool or theme for Powermove: where the files go, the native look, and what to check before saying it works.
---

# Build an extension

Read the types of "extensions" first: they have a working effect and panel to start from. `pm.extensions.write` and publish in one script, use it in the next. `EXTENSIONS.md` and the API types in the staging folder's `apiPackDirectory` have the rest. Never invent a host service.

## How
- Write with `pm.extensions.write/read/files` (or the folder from `pm.extensions.staging()`), folder name = manifest id, then `pm.extensions.publish()`, which checks, compiles and loads it. Never edit the app, its source or the person's live extensions folder. No restart, reload or new window.
- Add rather than replace: `slots.contribute`, `slots.inspectorSection`, `panelHeader/toolbar/menuBar.contribute`, `tools.register`, `menus.contribute`, `commands.register`, `themes.register` keep working through app updates. Fork a built-in (`pm.extensions.fork`) when that cannot do it.
- Extensions can also paint clips (`timeline.paint`), draw on the viewer (`overlays.viewer`), open files and dialogs, keep state, fetch, use the clipboard and run commands. If something seems missing, look at the live tree with `pm.panels.inspectTree(panelId)` before saying it can't be done.
- Commands an extension registers are callable: `pm.agentTools.list` / `call`.

## Effects, transitions, layers
- Use an installed effect when one fits. A new one belongs in Effects & Presets with keyframeable parameters and a plain name, never the project's; its group is Blur & Sharpen, Light & Shadow, Color, Stylize, Distort or Generate. An effect request never makes a panel.
- Draft with the render_effect_lab tool, check the whole definition with `pm.extensions.validateEffect`.
- backdrop: true reads u_backdrop. Offsets are u_effectScale * u_texel, noise uses effectPixel(), never screen coordinates, so the preview, zoom and export match. Declare viewportPadding before viewportSafe.

## Blending in an effect
Colours are premultiplied, so keep the alpha. light is the colour to lay over (0-1), u_amount its strength (your own parameter):
- Screen: `vec4 s = texture(u_tex, v_st); vec3 l = light * u_amount; o = vec4(s.rgb + l * (s.a - s.rgb), s.a);`
- Add: `o = vec4(min(s.rgb + l * s.a, vec3(s.a)), s.a);` Multiply: `o = vec4(s.rgb * mix(vec3(1.0), light, u_amount), s.a);`
- Screen the layer onto what is below it: backdrop: true, then `vec4 s = texture(u_tex, v_st); vec4 b = bd(v_st); o = vec4(s.rgb + b.rgb * (s.a - s.rgb), s.a);`
- A written effect draws its light itself; it can't take another layer as input. To screen footage or a picture, put it on a layer above with `blend: "screen"`, or use the installed `calculations` effect: `{ map: otherLayer, mode: 2 }` is Screen. The installed Blend effect has no Screen.

## Panels
- Unless the person asked for another style, it looks as if it shipped with the app. The host draws the frame, header and scrolling: no second card or title bar. Use `powermove/ui` (Row, Section, NumField, SliderField, SelectField, ToggleField), the design tokens, light and dark. No own palette, gradients, big headings or raised buttons.
- About five main controls, the rest under More. Controls edit the real layers, with keyframes and Undo.
- `pm.panels.begin` before a new panel, `pm.panels.build` as parts are ready, and its ready step with the panel's id once published, or the cancel step with the error.

## Themes
Undo them on disable, removal and reload without touching later edits: `themes.register/activate` and `timeline.chrome`, cleaned up once in `hot.dispose`.

## Check
Compiling is not proof. After publishing read the health it returns, then use it: the rendered frames for an effect, `capture_panel("window")` for anything in the interface. Fix what fails. Say what you couldn't check.
