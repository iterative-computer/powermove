# Real-footage frames

Eight frames per set, sampled evenly across a span at the size the app reads
for picture analysis (384² pixels at the source's aspect, here 512×288), as
JPEG. Excerpts of public footage from Wikimedia Commons:

- `none-station`: "Nichole Ayers Talks with the Space and Solutions Conference
  in Seville" (NASA Johnson, public domain), 122–336 s of the original.
- `none-wall-photo`: "Bob Hines – NASA 2017 Astronaut Candidate" (NASA,
  public domain), 111.6–151.6 s: a still webcam room with a framed picture,
  and a cut to a title card.
- `none-subtitles`: "Wikimedia CEO Maryana Iskander Interview by Delwar"
  (Delwar, CC BY 4.0), 60–70 s: burnt-in two-language subtitles and a tag.
- `inset-cuts`: the Bob Hines film (with its own cuts) laid as a
  picture-in-picture at the lower right over "Quickshot: New NASA Mission
  Launching Soon To Study Earth's Space Weather Shield" (NASA SVS, public
  domain).
- `inset-still`: the Iskander interview (CC BY 4.0, Delwar) laid as a
  picture-in-picture at the top left over the Bob Hines film's opening.

## Backdrops

`backdrops/` holds single frames (512×288 JPEG) of the picture that caption
contrast is judged against, from the same public-domain NASA films:

- `light-suit.jpg`: the Nichole Ayers film at 272 s: a white spacesuit and
  stowage bags (light).
- `mid-jacket.jpg`: "Quickshot: New NASA Mission Launching Soon To Study
  Earth's Space Weather Shield" (NASA SVS, public domain) at 18 s: a grey
  tweed jacket in a lit studio (mid-grey).
- `dark-room.jpg`: the Bob Hines film at 14.6 s: a dim room (dark).
- `busy-tarmac.jpg`: the Bob Hines film at 41.6 s: people on a sunlit tarmac
  (busy).

## Banner wipe

`banner-wipe/` holds eight frames (512×288 JPEG) of the Iskander interview
(CC BY 4.0, Delwar) at 120.06, 120.14, 120.18, 120.22, 120.26, 120.30, 120.34
and 120.50 s: a name banner's plate wiping in from the left over the same
camera.
