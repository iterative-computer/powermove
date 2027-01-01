"""The FFmpeg notice shared by desktop packages."""


def notice(sources, build="third_party/ffmpeg", licenses="share/licenses/"):
    shipped = [s for s in sources if s.get("role") == "shipped"]
    ff = next(s for s in shipped if s["name"] == "ffmpeg")
    lines = [
        f"Powermove uses FFmpeg {ff['version']} (https://ffmpeg.org) under the GNU Lesser General",
        "Public License, version 2.1 or later. The FFmpeg libraries in lib/ are dynamically",
        "linked and can be replaced.",
        "",
        f"FFmpeg source: {ff['url']}",
        f"SHA-256: {ff['sha256']}",
        "Build script and configuration:",
        f"https://github.com/iterative-computer/powermove/tree/main/engine/{build}",
        "",
        "Components built into these libraries (license texts and patent grants in",
        f"{licenses}):",
        "",
    ]
    for s in shipped:
        lines.append(f"  {s['name']} {s['version']}  {s['license']}")
        lines.append(f"    {s['url']}")
        lines.append(f"    SHA-256 {s['sha256']}")
    return "\n".join(lines) + "\n"
