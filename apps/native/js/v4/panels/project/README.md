# Project built-in v4 panel

The project's media, folders and compositions as a grid or a list (panel `assets`).

- `contract.ts`: what the host publishes (`Projection`: one window of rows, the selection, the drag, the folder path) and every `Input` the panel can send. `presentation.ts`: names, statuses and menu entries. `index.tsx`: the view.
- The model is native. `ProjectService` subscribes to it, asks for pages of rows and sends each input as the `panel.project` command; selection, marquee, drag and Undo are the model's, so the view never edits a row itself.
- `mount.tsx` uses `project.layout` (columns and row height), `project.view` (grid or list, kept per project) and `project.menu` (the context menu). Posters are host pictures named by key.
- A row is not draggable or previewable until the host says its file is ready. Keep rows windowed: a project can hold tens of thousands of items.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"assets"}` to copy this panel into your extension staging directory. Edit index.tsx (project header, grid/list rows, empty states and actions); keep ProjectService and its host operations for media data.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"assets-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
