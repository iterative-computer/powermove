# Installing and updating Powermove

## Where do I download Powermove?

From the website, https://trypowermove.com. The download button gets the latest release from GitHub. You can also download it from the releases page: https://github.com/iterative-computer/powermove/releases/latest

The file is named like `Powermove-2.0.5-mac-arm64.dmg`. Only download Powermove from these two places.

## How do I install it?

1. Open the downloaded `.dmg` file.
2. In the window that opens, drag Powermove onto the Applications folder.
3. Eject the Powermove disk in Finder.
4. Open Powermove from your Applications folder.

Open it from Applications, not from the disk image.

## macOS says Powermove can't be opened, or is damaged

Powermove is signed with Iterative Computer's Apple Developer ID. If macOS still refuses to open it:

- Make sure you downloaded it from trypowermove.com or the GitHub releases page.
- Delete the copy you have, download it again, and drag the new copy to Applications.
- Check your Mac has Apple silicon and macOS 14 or later. See "System requirements".

Please don't use workarounds you find online to force the app open. If it still won't open, tell Mallo the exact message macOS shows. Mallo hands this to the team.

## How do updates work?

Powermove updates itself with Sparkle, a standard Mac updater.

- Powermove checks for a new version about once a day.
- When there is one, it shows an update window with the release notes. It never installs without asking.
- Every update is signed, and Powermove checks the signature before installing it.
- The new version replaces the old one when you quit or relaunch Powermove. If a project has unsaved changes, Powermove asks you first, as it normally does.

To check now, choose Powermove › Check for Updates….

On Linux, Powermove downloads a new version by itself, checks its signature and puts it in place when you quit. Turn that off with Settings › General › Download Updates Automatically, and it asks you first. If Powermove's folder isn't yours to change, for example because your system's package manager installed it, Check for Updates… tells you about a new version and opens the releases page.

Powermove › What's New… shows what's new in Powermove 2, with a link to the release notes for each version on GitHub.

## Which version do I have?

Choose Powermove › About Powermove.

The latest version is listed at https://github.com/iterative-computer/powermove/releases

## I'm on 2.0.0 or 2.0.1. How do I get the latest version?

Download the latest version by hand. Versions 2.0.0 and 2.0.1 can't update themselves to the fix, so Check for Updates won't get you there.

1. Quit Powermove.
2. Download the latest `.dmg` from https://trypowermove.com
3. Open it and drag Powermove to Applications. Choose Replace when macOS asks.
4. Open Powermove again.

Your library, projects and settings are kept in a separate folder, so replacing the app doesn't remove them.

## Check for Updates says "This build of Powermove doesn't update itself"

That copy was not built to update itself, for example a copy you built from source. Download the release from the website to get automatic updates.

## How do I update from Powermove 1?

Powermove 1 offers the update to Powermove 2 through its own updater, or you can download Powermove 2 from the website and install it as above. On first launch, Powermove 2 copies your library over. See "Moving from Powermove 1 to Powermove 2".

## Can I go back to an older version?

Older releases are on the GitHub releases page. Powermove doesn't offer a way to go back from inside the app. If you need an older version for a specific reason, ask Mallo first. Mallo hands this to the team.

## How do I uninstall Powermove?

Quit Powermove and drag it from Applications to the Trash.

Your library is not inside the app. It stays in `~/Library/Application Support/com.zellzoi.powermove.native-beta`. Delete that folder only if you're sure you no longer need any projects or media in it. If you're unsure, ask Mallo before deleting anything.
