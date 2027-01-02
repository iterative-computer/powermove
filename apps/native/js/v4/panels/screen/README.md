# Application screens

## Customizing a fork

Edit `ScreenView` in `mount.tsx` and publish. Return any v4 JSX tree. Keep either of the two optional native placeholders once, or remove both for a fully custom screen. The container fills the area below the toolbar. Use live tokens from `powermove/components`. Disable the fork to return to the native screen.

A `home` fork covers both project sections. A `recents` or `trash` fork overrides it for just that section. A `store` fork covers browsing, details, creator profiles and publishing. Read `state.page` to vary the design. Keep `screen.content` on pages where you want the native forms and verified install or publishing flows.

- Project pages are `recents` and `trash`. Use `act("retry")` to reload unavailable projects, `act("recents")`, `act("trash")`, `act("store")`, `act("newProject")`, `act("openFile")`, `act("sort", "name" | "recent")`, `act("layout", "list" | "grid")`. Project actions take an item id as the second argument. Use `select`, `open`, `rename`, `duplicate`, `moveToTrash` or `restore` where applicable.
- Store pages are `extensions`, `installed`, `updates`, `madeByYou`, `detail`, `profile` and `publish`. Navigate with the first four page names as actions, `act("open", item.id)` on a row with `openable: true`, `act("back")` on details, profiles or publishing, and `act("more")` for more catalogue results. On `profile`, `state.profile` is the creator's handle and `state.items` their extensions. Use `act("home")` to return to projects.
- Both support `act("search", text)`. The first 200 matching rows are provided as `state.items`. Use `state.total` for the count. Retain native content for very large lists or offer search. Empty data is normal before first display.
- Use `state.busy` for loading or work in progress and `state.error` for project or Store load failures. A rejected action goes to the error log and leaves the screen active.
