# Troubleshooting: launching, crashes and hangs

Start here: make sure you have the latest version (Powermove › Check for Updates…). Many problems are fixed in updates. If you're on 2.0.0 or 2.0.1, download the latest version by hand from https://trypowermove.com, because those versions can't update themselves to the fix.

## Powermove crashes as soon as it opens

- On macOS 15, version 2.0.5 fixed a crash at launch. Download the latest version from https://trypowermove.com and replace the app in Applications.
- Check that your Mac has Apple silicon and macOS 14 or later.

If it still crashes on the latest version, tell Mallo your macOS version and Mac model. Mallo files it for the team.

## "Powermove can't start"

The full message is "Its library folder isn't usable. Your original app wasn't changed." Version 2.0.2 fixed a cause of this on the first launch after updating from Powermove 1. Install the latest version by hand (see above). If it still appears, Mallo hands this to the team. Please don't delete or move library folders to work around it.

## "Your library couldn't open"

"Nothing was changed. If Powermove is open in another window or on another account, quit it, then try again."

Only one copy of Powermove can use the library at a time. Quit any other copy, including one open under another user account on this Mac, then choose Try Again.

## The first launch is stuck copying my Powermove 1 library

See "Moving from Powermove 1 to Powermove 2". The most common causes are Powermove 1 still being open, not enough disk space, or a macOS access dialog hidden behind the window.

## Powermove quit unexpectedly

Open Powermove again. If a project had unsaved changes, you see "Powermove quit unexpectedly while" your project "had unsaved changes." Choose:

- **Recover** to open your latest edits.
- **Open as Copy** to keep the saved project unchanged and open the edits beside it.
- **Discard Edits** to throw the unsaved edits away.

The last few seconds of edits may be missing.

If you share usage data (Settings › Privacy), the crash is reported to the team automatically, without your project or its contents. It still helps to tell Mallo what you were doing.

## Powermove stops responding (beach ball)

- Update to the latest version. Version 2.0.5 removed several causes of hangs during effect scanning, media import and playback.
- Wait a little. Long imports and first-time loads can take a moment.
- If it doesn't recover, force quit (Apple menu › Force Quit) and open Powermove again. It offers to recover unsaved changes.

If you share usage data, a hang report says what the app was doing, such as the last command, whether it was playing, and the project's size, so the team can find the cause. Tell Mallo what you were doing when it froze.

## A crash when choosing RGB Parade or Vectorscope

This was fixed in 2.0.1. Update to the latest version.

## "Undo history from the last session couldn't be restored."

The project opened, but its undo history from last time didn't come back. Your saved project is still there. If you see this often, Mallo can file it for the team.

## A project opened as "a copy"

The window says "Copy of" your file, "the file is open elsewhere". Powermove opened a copy because the file is open in another window, in another copy of Powermove, or Powermove 1 is running. Your changes are kept in your projects. Use Save As to write them to a file. Close the other window or app to edit the original.

## Where is the error log?

Choose Window › Error Log. It lists problems Powermove noticed. After a crash it says "Powermove quit unexpectedly last time."

To help the team, choose Save Diagnostics…. It saves a file called "Powermove Diagnostics.json" with error levels, codes and crash kinds, but not the text of each entry. The team may ask you for it.

## Where are Powermove's files on my Mac?

- Your library: `~/Library/Application Support/com.zellzoi.powermove.native-beta` (the "native-beta" name is expected for the released app).
- Window layouts: `~/Library/Application Support/Powermove Native`
- macOS crash reports: `~/Library/Logs/DiagnosticReports`

To open the library in Finder, use Settings › Storage › Folder › Show in Finder. Please don't delete or edit files there unless the team asks you to.

## Is there a safe mode or a way to reset?

There is no safe mode. You can:

- reset your panels with Reset Workspace (in the workspace menu),
- reset shortcuts in Settings › Shortcuts (Reset All),
- turn off extensions in Settings › Extensions, one at a time, to find one causing trouble,
- clear what Powermove can make again in Settings › Storage.

If nothing helps, Mallo hands this to the team.

## Help › Powermove Help is greyed out

In-app help isn't available yet. The help center is at https://support.trypowermove.com, and you can ask Mallo at https://support.trypowermove.com/support. In Powermove releases after 2.0.5, Help › Contact Support… (and Settings › About › Get Help) opens it signed in to your Powermove Account, so Mallo can look at your plan and billing.
