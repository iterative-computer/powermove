# Powermove Storyboard media (`pm-storyboard-media`)

`apps/native/crates/storyboard-media` turns the files on a Powermove Storyboard
board into pixels the canvas can paint: footage playing inline, posters and
hover-skimming strips, images at the size they are drawn, Quick Look
thumbnails for any other file, pictures of HTML pages, and YouTube videos
fetched with a managed yt-dlp. It has no GPUI dependency: the canvas
(`pm-storyboard-view`) wraps each `Picture` in GPUI's `NativeTexture` and
paints it with `Window::paint_texture`.

## The picture contract

Everything this crate makes is a `Picture { texture, event, value, lease }`:

- `texture`: a `BGRA8Unorm` Metal texture on the caller's device (the one GPUI
  renders with), premultiplied, display-encoded sRGB, top-down and upright.
- `event`, `value`: a plain `MTLEvent` from `device.new_event()` (one per
  `Media`), signalled to 1 by a command buffer when `Media` is made. Every
  picture carries `(event, 1)`, so GPUI never waits. A shared event
  (`new_shared_event`) reports no device, and GPUI refuses an event whose
  device isn't its texture's.
- `lease`: keeps the pixels alive (for video, the decoded `CVPixelBuffer` and
  its `CVMetalTexture`). Hand it to GPUI as the `NativeTexture`'s lease so a
  frame lives until the GPU has sampled it.

```rust
let media = pm_storyboard_media::Media::new(gpui_device); // once per process
// …per element, per frame:
let texture = gpui::NativeTexture::new(
    picture.texture.clone(),
    picture.event.clone(),
    picture.value,
    Arc::new(MediaLease(picture.lease.clone())), // impl gpui::TextureLease
)?;
window.paint_texture(bounds, texture);
```

Decoding, colour conversion, scaling and file IO run on this crate's threads.
On the canvas's main thread, `Player::poll`, `Ticket::try_take`,
`Images::cached` and `Images::request` only take finished pictures. They run
in constant time and never wait on a lock another thread holds across a
system call.

## Sizes: buckets of the long edge

`lod::bucket(drawn)` is the power-of-two long edge (64 to 8192) that covers the
device pixels an element is drawn at. `lod::fit` scales the source to it,
keeping the aspect and even sides, and never above the source. `lod::Lod` adds
hysteresis for zoom: it grows as soon as the element outgrows its bucket and
shrinks only once the next bucket down covers it with a fifth to spare.

## Footage: `player::Player`

`Player::open(&media, path, PlayerOptions { autoplay, muted, volume, looping,
exclusive_audio, range, drawn })` returns at once. `status()` goes from
`Opening` to `Ready` (`info()` gives duration, upright size, fps, audio, codec
and HDR) or to `Failed(Error)`, whose `Display` is a sentence for the person
(a missing file, a damaged file, HAP, a file with no picture).

- Each refresh the canvas calls `poll(host_time)`, passing the time the frame
  reaches the screen in `host_time()`'s clock (the display link's target
  timestamp). It returns the newest frame due then, if it is newer than the
  last one returned, as `Frame { picture, time }`. While `is_playing()`, draw
  every refresh. Otherwise the waker passed to `set_waker` says when
  something changed.
- `play`, `pause`, `seek(t, Seek::Exact | Seek::Fast)`, `set_rate`,
  `set_muted`, `set_volume`, `set_looping`, `set_exclusive_audio`,
  `set_range`, and `set_size(drawn)` to follow zoom. `time()`, `is_audible()`
  and `stats()` report back.
- Each player is an `AVPlayer` whose `AVPlayerItemVideoOutput` delivers BGRA
  frames in IOSurfaces, colour-matched to BT.709/sRGB. VideoToolbox tone-maps
  HLG, PQ and Dolby Vision on the way, as AVFoundation's own SDR rendering
  does. A clip with a rotation plays through a video composition, so frames
  arrive upright.
- Threads: the control thread owns every `AVPlayer` and runs commands. Clips
  load with AVFoundation's asynchronous loaders, so they never block it. The
  pump thread, while anything plays or waits for a frame, runs twice per 120 Hz
  refresh. It takes the frame due 40 ms ahead, wraps it as a Metal texture
  through a `CVMetalTextureCache` without copying, and publishes it with the
  player's clock. When a clip pauses or reaches its end, the pump publishes
  the clock stopped where the clip stopped before it rests, so `time()`
  holds still and the frames fetched ahead wait for playback to go on.
  AVFoundation needs the main run loop turning, as it always is in the app.
- Seeks while one is under way are chased, so only the latest one is made.
- Resizing does not stall. Adding an output to a playing item restarts it at
  a sync frame, so a new bucket gets a second player instead. That player
  seeks half a second ahead of the playhead and, once it and its item are
  ready, starts in step with the first (`setRate:time:atHostTime:`). The pump
  moves to it at its first frame that is due and follows the last frame
  shown, then the first player is released. Until then the first player's
  frames play, so no frame repeats or is skipped.
- Sound: with `exclusive_audio`, a player that starts playing or is unmuted
  silences the one that had the sound, so one is heard at a time. Without it,
  the player mixes with the others.
- Looping clips seek back to the in point each time the pump sees the out
  point, however short the range. Clips that don't loop stop there, and
  `is_playing()` turns false.

## Posters, frames and strips: `stills::Stills`

`Stills::new(&media, Some(cache))` decodes with `AVAssetImageGenerator` on two
workers, upright and tone-mapped as the player's frames are:

- `poster(path, time, drawn, priority, waker)` returns the exact frame at
  `time`, kept in the disk cache.
- `frame(...)` returns an exact frame decoded afresh.
- `strip(path, count, drawn, …)` returns `count` frames spread over the clip,
  each within a quarter second of the middle of its stretch, at no more than
  `STRIP_MAX_BUCKET` (1024). `Strip::at(fraction)` picks the frame under the
  pointer. Strips are kept on disk as one JPEG atlas (8 frames a row) plus
  JSON.

## Images: `images::Images`

`Images::new(&media)` uses ImageIO to decode every format macOS reads (HEIC,
AVIF, JPEG, PNG, WebP, GIF's first frame, TIFF, PSD…). Each image is decoded
at its bucket, upright by its EXIF orientation and colour-matched to sRGB, on
two to four workers.

- `request(path, drawn, Priority, waker)` answers from memory at once.
  Otherwise one decode per file and bucket runs, however many ask, the most
  wanted first: `Priority::Now`, then `Visible`, then `Prefetch`. Dropping
  the ticket gives the request up, and a decode nobody waits for is skipped.
- `cached(path, drawn)` returns the nearest bucket in memory to draw
  meanwhile.
- Pictures stay within a byte budget (`DEFAULT_BUDGET`, 512 MiB of BGRA),
  and the least recently used leave first. `forget(path)` drops a file that
  changed. A decode of it already under way decodes it again, so the pixels
  it read before the change never return to memory or reach a request.

## Other files: `files::Files`

`thumbnail(path, drawn, …)` returns Quick Look's best representation
(`QLThumbnailGenerator`): a PDF's first page, a Keynote deck, a 3D model. It
falls back to Finder's icon (`icon: true`). Thumbnails, not icons, are kept in
the disk cache. `info(path)` gives Finder's kind ("PDF document") and the size.

## HTML pages: `html`

`snapshot(mtm, &media, path, Viewport { width, height, scale }, waker)` runs on
the main thread. It lays the page out in an offscreen, borderless window and
pictures it at `scale` once it has loaded, its web fonts are ready and two
frames have drawn, with the page's `<title>`. It never waits: an `NSTimer`
in the common modes moves it on as the run loop turns. It gives up after 20 s,
and dropping the ticket stops the page. The window is ordered in, far off
screen, so WebKit draws, but never while the app is hidden.
`live_view(mtm, path, viewport)` returns a `WKWebView` for the canvas to place
over the element while the person uses the page.

Page policy: JavaScript is on. The page has read access to its own folder,
so relative stylesheets, scripts, images and fonts load. It uses a
non-persistent data store, so nothing is kept between loads. **The network is
open**: a page loads web fonts and scripts from the internet as it would in a
browser.

## YouTube: `youtube`

`YouTube::new(Runtime::new(<profile>/runtimes/yt-dlp)).with_cache(<profile>/caches/yt-dlp)`
blocks the calling thread, so call it on a background thread with a
`Cancel`. Cancelling stops yt-dlp's whole process group.

- `metadata(link, progress, cancel)` gives the id, title, channel, duration,
  thumbnail, whether it is live, and the formats.
- `thumbnail(&metadata, folder, cancel)` downloads the thumbnail.
- `download(&metadata, folder, progress, cancel)` writes `<folder>/<id>.mp4`.
  The video is H.264 at no more than 1080 lines on its short side, with AAC
  sound. When YouTube serves picture and sound apart, `youtube::mux` combines
  them with an AVFoundation passthrough export, without re-encoding. No
  FFmpeg runs. Each download keeps its pieces in a folder of its own, so two
  downloads of one video never remove each other's, and the last to finish
  is the file kept. Thumbnails and the runtime download to temporary files of
  their own too.
- The runtime is the official `yt-dlp_macos` release `2026.12.12`, pinned by
  size and SHA-256. It is downloaded over `NSURLSession` on first use and
  checked before it is made executable. A download that doesn't match the pin
  is deleted. `Runtime::with_path(true)` lets development builds use a yt-dlp
  on PATH.

## Disk cache

`cache::DiskCache::new(<profile>/caches/storyboard)` keeps `posters/`,
`strips/` and `thumbnails/`. Entries are named by a SHA-256 of the file's
absolute path, size and modification time and of what was made, so an edited
file is never shown stale. Each write goes to a temporary file of its own and
is renamed into place, so two workers writing one entry never mix their bytes,
and the last to finish wins.

## Measurements

`cargo run --release -p pm-storyboard-media --bin storyboard-media-bench [files…]`
measures the engine's fixtures, or the files it is given. On an M4 Max
(macOS 27, 2026-12-16):

| Clip | Ready | First frame | `poll` p99 | 32-frame strip |
| --- | --- | --- | --- | --- |
| h264-aac.mp4 (first player in the process) | 19 ms | 219 ms | 49 µs | 38 ms |
| hevc.mov | 14 ms | 43 ms | 30 µs | 48 ms |
| prores422.mov | 3 ms | 45 ms | 34 µs | 22 ms |

`poll` is the canvas's whole per-element cost each refresh while a clip
plays, well inside the 0.2 ms a frame the main thread allows media. Image
decodes of the 160×90 fixtures take 0.3 to 5 ms on a worker.

## Tests

```sh
cargo +1.96.1 test --release -p pm-storyboard-media --no-fail-fast
```

The `media` test binary runs on real AVFoundation, ImageIO, Quick Look and
WebKit, with the main thread turning its run loop as the app's does. It uses
the engine's fixtures (`engine/fixtures`) and footage FFmpeg generates into a
temporary folder that is removed at the end of the run: HLG and PQ patterns,
a rotated clip, and a 720p count. Filter tests by name, for example
`--test media -- player::`.
