# Troubleshooting: slow playback and performance

## Playback is choppy or slow

Try these, in order:

1. **Update Powermove.** Version 2.0.5 removed several causes of stalls during playback.
2. **Lower the preview resolution.** In the viewer, set Preview Resolution to Half or Quarter. Auto lowers it for you.
3. **Use proxies.** In Settings › Media, set Create Proxies to When Needed or For All Video. Use View › Toggle Proxies to switch between proxies and originals.
4. **Render the hard parts.** Use View › Render Selection, or turn on Background Rendering in Settings › General › Playback. It renders parts that can't play in real time while you're away, so they play smoothly at full quality.
5. **Give replays more memory.** Settings › General › Playback › Preview Memory Limit keeps frames in memory so replays are instant. It goes from Off to 2 GB. The default is 256 MB.
6. **Turn off what you don't need.** Heavy effects and 3D layers take more work. Turn off extensions you don't use in Settings › Extensions.

## Background rendering is paused

"Background rendering is paused: less than 20 GB is free on the disk that holds rendered frames." Free up space, or clear generated media in Settings › Storage.

## 3D layers are slow

In the 3D view, Fast Preview is the quickest. Rendered Preview and Quality Preview look better but take more work. For exports, a lower 3D Quality setting is faster.

## Powermove uses a lot of disk space

Open Settings › Storage. It shows Projects and Settings, Media, Generated Media (proxies, optimized media and renders, which Powermove can make again), and Downloaded Tools (agent and speech tools it downloads again when needed). You can also set a Media Cache Limit and Render Files Limit in Settings › Media.

If you came from Powermove 1, its data is listed separately under Original App. See "Moving from Powermove 1 to Powermove 2" before deleting anything there.

## Scrubbing on hover is distracting

Settings › General › Playback › Hover to Scrub shows the frame under the pointer as it moves over the timeline. Turn it off if you prefer to scrub only by dragging.

## Still slow?

Tell Mallo:

- your Mac model and memory,
- the media (camera, codec, resolution, frame rate),
- roughly how many layers and effects the project has,
- what you were doing (playing, scrubbing, dragging).

Mallo files it for the team. If you share usage data (Settings › Privacy), Powermove also sends anonymous speed summaries that help the team see slowdowns.
