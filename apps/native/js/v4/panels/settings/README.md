# Settings built-in v4 panel

The content of the Settings window (panel `settings`). Settings is protected: its source is shipped for reference only. It cannot be forked, replaced, or customized through extensions.

- `catalogue.ts`: the sections, the General rows and their copy. `model.ts`: `SettingsModel` and the `Publication` it draws. `index.tsx`: the pages.
- The host publishes accounts, extensions, speech models, shortcuts and the project's rows; the model rejects a publication older than the one it shows. Actions go to the `panel.settings` command with the revision they were made against.
- Profile settings are read and written with `profile.get` and `profile.set`. A row changes only once the host has accepted the write.
- The window, its sidebar, its title and the search field are native (`settings.title`, `settings.scroll`, `settings.present`, `settings.close`).
