# HDR and camera log

Project Settings › Color › HDR sets `color.mode: "hdr"`. It's off by default, and SDR
projects render as they always have.

| | SDR project | HDR project |
|---|---|---|
| PQ, HLG sources | converted to SDR at input (below) | BT.2100 light; 1.0 is SDR white, 203 cd/m² |
| Viewer | SDR | HDR EDR by default, the HDR delivery's picture; View ▸ Viewer Output also offers SDR, PQ, HLG |
| SDR delivery | as authored | BT.2390 at output, from the content's peak to 203 cd/m² |
| HDR delivery | refused | PQ or HLG, HEVC Main10 or ProRes, with `mdcv` and `clli` |

The working space stays Rec.709 primaries, extended, E-encoded or linear. Wide colours are
negative values, so effects written for 0 to 1 can clip them.

**HDR sources in an SDR project** convert once, as the source is read, by the method
`pm_media::interpret` chooses. PQ and HLG video take the
reference conversion (`pm_color::reference`), which follows macOS's own HDR to SDR conversion.
HDR stills, and the stills of an image sequence, keep the perceptual one
(`pm_color::perceptual`). Interpret Footage › Tone Mapping replaces either.

**A proxy looks exactly like its original.** A video proxy keeps its original's codes and tags.
An image sequence's proxy is a video of stills, so its file says what its frames are
(`pm_media::probe::color::SequenceFrames`): codes, light, or HDR with its peak. The reading then
follows the stills' rule, not the video's. When an Interpret Footage choice can't be applied to
the proxy's codes, the original is read instead. Every proxy is scaled by `pm_proxy::scale`,
which keeps the codes exact.

**Tone mapping on output** is `OutputTone::for_target`, in the final encode pass; the viewer's SDR and
EDR views and the Output scopes use the same pass and rule as SDR and HDR delivery. An HDR
target always holds `color.masteringPeak`: content stated brighter rolls off to it (BT.2390),
and light a grade lifts past it is held at it, each channel at most the master. SDR targets
tone map when the content or the master is brighter than SDR white. The content's peak comes
from what the composition can show: switched-off layers and unused compositions don't count.
Camera log has no stated peak, so a shown log clip counts as what its curve can hold (S-Log3
about 7800 cd/m²).

**Metadata.** The mastering display is the project's master: its peak, with Display P3
primaries and D65, whatever the sources state. MaxCLL and MaxFALL are measured from the frames
the export renders, after the tone: the most of each frame's brightest largest-of-R, G and B,
and of each frame's average of it, in cd/m² (`VerifyReport::content_light`). They are written
into the file's `clli` once every frame is encoded, and the file check holds the file to them.
macOS writes `mdcv` and `clli` in the container only, not as SEI in the stream.

**Camera log** is an Interpret Footage reading: View ▸ Interpret Selection As. New native
imports read supported camera log metadata automatically: Sony, Panasonic and ARRI clip
metadata, and an MXF picture descriptor's transfer label. Apple Log and Apple Log 2 (the
QuickTime `logs` atom) are read for every clip. An MXF label names only the curve, so the
primaries the descriptor declares win, and the camera's gamut is used only when it declares
none. The import keeps what it detected on the asset (`cameraLog`), so a proxy or optimized
copy still reads as its original once that is offline (Apple Log too). Previously saved clips keep their
existing reading, and a manual choice still takes precedence. A curve reads the code after the
file's range is removed, Resolve's convention; set Range to Full for a camera that writes
codes unscaled. Light above 1.0 stays in the working space. There's no display transform:
an SDR project clips it at output, so use a LUT or an HDR project. Uninterpreted log
footage stays flat, as it does in the shipped app. LogC3 is ARRI's EI 800 curve, and the menu
says so; footage shot at another EI decodes slightly off.

**LUTs.** View ▸ Apply LUT… copies the `.cube` into the profile's archive, adds a `lut` asset
and fills the selected layer's empty Apply Color LUT or adds one, in one Undo step. A file is
read when its stamp changes and its table uploads once. Input and Output Space
say what the table expects. Working passes values through, which suits a vendor LUT on
uninterpreted log. Saved revision 1 effects keep main's trilinear shader.

**Scopes** are a panel: Window ▸ Panels ▸ Scopes. `pm_render::scopes` bins the viewer's frame
in a compute pass ten times a second at most, only while the panel paints. The standard range
reads display code values. The extended range, an HDR project's default, reads BT.2100 PQ, so
its axis is cd/m² with `SDR White` at 203. The stage is always Output.

**Still refused:** display rotations off the quarter turns, Dolby Vision profile 5 (no base
layer), and primaries with no chromaticities (XYZ).

**Not proven headless:** physical EDR brightness, display moves, QuickTime and Safari
playback of the delivered files.
