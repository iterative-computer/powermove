# Troubleshooting: media, import and export

## A clip says "Media Offline" or "Missing"

Powermove can't find the file. The viewer shows a Media Offline card, the timeline clip is hatched, and the status bar says how many files are offline.

To fix it:

1. Open the Project panel. Missing items say "Missing".
2. Select one and choose Locate File….
3. Pick the original file.

If other missing files are in the same folder, Powermove relinks them too ("Relinked N more from the same folder"). If it says "The file chosen is not the one that went missing", pick the right file.

Files on an unplugged drive come back when you plug the drive in. Files offloaded to iCloud or another cloud service can be downloaded with Retry Download, or turn on Settings › Media › Automatically Download Cloud Media.

## Powermove isn't allowed to open a file or folder

You may see "Powermove isn't allowed to open" a file, and "macOS refused access to the folder it's in."

To allow it: Apple menu › System Settings › Privacy & Security › Files & Folders, turn on that folder for Powermove, then try again.

## Import says "Not a video, audio, image or 3D model file Powermove can read"

That file type isn't supported. See "What Powermove can do" for the formats it imports. Some specific cases:

- **Camera raw:** "Camera raw files can't be imported yet". Export TIFF or EXR from your raw developer and import that.
- **Blender, and some other 3D formats:** export as glTF (`.glb`) and import that.
- **"Missing model file":** keep the model, its `.bin`, materials and textures together in one folder.
- **"This media's format isn't supported."** The codec inside the file isn't supported. Convert it to a common format such as ProRes or H.264, then import.

## Image sequence import messages

- "Choose at least 2 numbered image frames."
- "Choose frames numbered the same way (for example frame_0001.png)."

## Export says clips are offline

"1 clip is offline" (or N clips), with their names. Relink the originals, or choose Export Without Them. The result then says which clips were left out.

"Audio media is missing for" a clip means the same for audio. Relink or import it again before exporting.

## Export stopped because the disk is almost full

"The export stopped because the destination disk is almost full. Free some space and export again." Exports need about 2 GB free on the destination disk.

If rendering stopped for the same reason, free space on the disk that holds rendered frames. You can clear generated media (proxies, optimized media, renders) in Settings › Storage. Powermove can make them again.

"Kept rendered frames fill the Render Files Limit." Raise the limit in Settings › Media, or delete rendered frames.

## "Can't export with these settings"

That combination of format and options can't be exported. The message says why. Try another format or option.

If it says parts of the project "can't be rendered natively yet", that project uses something the export can't draw yet. Mallo can file it for the team, with the names the message lists.

## An effect "isn't installed" during export

The project uses an extension's effect that this Mac doesn't have. Install that extension, or turn the effect off, then export again. If the effect "was saved by a newer Powermove", update Powermove. If it "is still loading", wait for the project's extensions to load and try again.

## "The renderer stopped unexpectedly"

Try again. If it stops again, turn on Render at 75% Size or pick a smaller size in the export settings. If it keeps happening, Mallo files it for the team.

## "Rendering stopped because the fonts on this Mac changed."

A font was added, removed or changed while rendering. Try again.

## Exported video looks lower quality

- If the export used proxy-only media (for example media that came from Powermove 1 as a proxy only), relink the originals.
- Check Use Proxies (Draft) is off in the export settings.
- Check the Quality setting.

## Colours look different from what I expected

- For log footage, set the right camera log with View › Interpret Selection As, or Interpret Footage….
- Check the viewer's Output (SDR or HDR) and the export's Dynamic Range (SDR, HDR PQ or HDR HLG).
- Version 2.0.5 fixed several colour pipeline issues. Update to the latest version.

If colours still look wrong, tell Mallo the camera, the log or colour space, and the export format. Mallo files it for the team.

## Where did my export go?

The export saves where you chose in the export settings. When it's done, the export panel says "Export complete" with a Show in Finder button.

## Do I get told when an export finishes?

If Powermove is in the background, it sends a notification: "Export complete" or "Export failed". Exports also show in Window › Background Tasks (⌘9).
