# Moving from Powermove 1 to Powermove 2

## What happens to my Powermove 1 work?

The first time you open Powermove 2, it copies your Powermove 1 library: projects with their undo history, media, settings and extensions. Your Powermove 1 data is left as it was. Powermove 2 reads it and makes its own copy. It never changes or replaces the original.

In the app, Powermove 1 is called "the original app".

## What does the first launch look like?

A window called "Copying your library" lists each step and its progress: taking a snapshot of your library, checking your media, copying projects, media, settings and extensions. It says "Your original app stays unchanged, and this copy never replaces it."

When it finishes, you see "Your library is ready" and how many projects were copied. Choose Open Powermove. If anything needs a look, Show Report… lists it (see below).

## Can I stop it halfway?

Yes. Choose Pause, and Resume when you're ready. You can also quit. Next time, it picks up where it stopped.

## It says "Quit the original app to continue"

Powermove 2 copies your library while Powermove 1 is closed. Save your work in Powermove 1 and quit it. The copy starts on its own.

If it says "The original app might still be open", Powermove 1 may be using the library, possibly on another Mac. Close it there, then choose Check Again.

## It says "Not enough space"

Copying needs free disk space. The message shows how much Powermove needs and how much this Mac has. Nothing was deleted. Free up space, then choose Check Again.

## It asks to "Allow access to your media"

Some of your original media is in a folder macOS protects, such as Desktop, Documents, Downloads or iCloud Drive. Choose Continue, then choose Allow in the macOS dialog. If you don't see the dialog, it may be behind the Powermove window.

Choose Skip These Files to go on without them. Skipped files show as offline in your projects, and you can relink them later.

## It asks to "Keep your sign-ins"

Powermove can bring over your extension secrets and sign-ins. Choose Continue to allow one macOS Keychain request for "Powermove Safe Storage". Choose Not Now to skip it.

If you skip it, or macOS doesn't allow it, you can do it later in Settings › Extensions › Sign-Ins from the Original App › Bring Sign-Ins…. You can also just sign in again in Powermove 2.

## What is in the report?

Show Report… (also Window › Migration Report) can list:

- Projects Without Undo History
- Projects With Nothing Saved
- Waiting for Media, Proxy-Only Media and Media Not Reached, each with Relink…
- Kept Aside and Conflicts, with Show in Finder
- Sign-Ins Not Copied, with Set Up…

Proxy-only media means only the smaller proxy copy came across. Exports from it may be lower quality. Relink the originals for full quality.

## It says "Copying stopped"

Your original app and library weren't changed. Choose Try Again. If it keeps stopping, the Details can help the team. Tell Mallo the message you see.

## It says "Powermove can't start"

"Its library folder isn't usable. Your original app wasn't changed."

Version 2.0.2 fixed a cause of this on the first launch after updating from Powermove 1. Make sure you have the latest version. If you're on 2.0.0 or 2.0.1, download the latest version by hand from https://trypowermove.com (see "Installing and updating"). If it still happens on the latest version, Mallo hands this to the team.

## I kept using Powermove 1 after moving. Can I bring in the new work?

Yes. Open Settings › Storage › Original App:

- **Recent Work › Bring In Recent Work…** brings in projects and settings you changed in the original app since they came across. Powermove restarts to do it. If a project was changed in both apps, you keep both, as two projects.
- **Extensions › Bring In Extensions…** copies extensions you made or installed there since. It copies only extensions.

## Can I delete Powermove 1's data now?

Only when you're sure. Settings › Storage › Original App shows:

- **Media Your Projects Use:** if your Powermove 2 projects still read media from Powermove 1's folder, choose Move Into Library… first.
- **Backups, Recovery Files, Agent Work Folders:** you can delete these with Delete…. Removing them never touches Powermove 1's projects or the media they use. Quit Powermove 1 first.
- **Library and Media:** Powermove 1's projects and media. Keep them while you still use Powermove 1, or while your projects here read media from it.

If you're unsure, ask Mallo before deleting anything.

## Do my Powermove 1 extensions still work?

Powermove 1 extensions are copied over and run in a compatibility mode in Powermove 2. If one doesn't work as before, Mallo can file it for the team. Please say which extension it is.

## Where is each app's data?

- Powermove 1: `~/Library/Application Support/Powermove`
- Powermove 2: `~/Library/Application Support/com.zellzoi.powermove.native-beta`

The Powermove 2 folder has "native-beta" in its name. That is expected for the released app too.
