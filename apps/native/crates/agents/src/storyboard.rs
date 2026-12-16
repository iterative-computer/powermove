//! Powermove Storyboard briefs. A storyboard is the person's plan for an
//! edit: footage, references, frames, arrows and comments laid out on a
//! canvas. Create Project hands it to an agent as the first turn of a new
//! project: a card in the conversation (its picture, name and counts) and
//! the brief below, which the agent receives in full while the conversation
//! shows the card and a one-line request. Boards are pm-storyboard's JSON;
//! this reads only what the card and the brief need, so it never depends on
//! the model crate's types.
use serde_json::{Value, json};
use std::path::Path;

/// The card's attachment type: a conversation draws it as a storyboard, and
/// opening it opens the board.
pub const ATTACHMENT_TYPE: &str = "application/vnd.powermove.storyboard";

/// What a storyboard card counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Footage and YouTube elements.
    pub clips: usize,
    pub frames: usize,
    /// Open comment threads (resolved ones are done with).
    pub comments: usize,
    /// Every element, arrows included.
    pub elements: usize,
}

/// The card's counts of `board` (a storyboard document).
pub fn counts(board: &Value) -> Counts {
    let elements = board["elements"].as_array().map_or(&[][..], Vec::as_slice);
    let of = |kinds: &[&str]| {
        elements
            .iter()
            .filter(|e| e["type"].as_str().is_some_and(|t| kinds.contains(&t)))
            .count()
    };
    Counts {
        clips: of(&["footage", "youtube"]),
        frames: of(&["frame"]),
        comments: board["comments"].as_array().map_or(0, |threads| {
            threads.iter().filter(|c| c["resolved"] != true).count()
        }),
        elements: elements.len(),
    }
}

/// The card's second line: "12 clips · 4 frames · 3 comments", leaving out
/// what the board has none of.
pub fn caption(counts: &Counts) -> String {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let parts: Vec<String> = [
        count(counts.clips, "clip", "clips"),
        count(counts.frames, "frame", "frames"),
        count(counts.comments, "comment", "comments"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !parts.is_empty() {
        parts.join(" · ")
    } else {
        count(counts.elements, "element", "elements").unwrap_or_else(|| "Empty".into())
    }
}

/// The board's name, as its card and its project are named.
pub fn name(board: &Value) -> String {
    board["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("Untitled Storyboard")
        .to_owned()
}

/// The one line the conversation shows above the card: the person's request.
pub fn label(name: &str) -> String {
    format!("Build the edit from “{name}”.")
}

/// The first turn of a project made from a storyboard. `summary` is the
/// board as an agent reads it (pm-storyboard's describe, which
/// pm.storyboard.describe() returns too); `path` is the board's file.
pub fn kickoff(name: &str, path: &Path, summary: &str) -> String {
    let summary = summary.trim();
    format!(
        "Powermove Storyboard
This project was made from the storyboard “{name}” ({path}). The storyboard is the brief: the footage, references, frames, arrows and comments the person laid out for this edit. Build the edit it describes.

Read the whole board before deciding anything: pm.storyboard.get() is the whole document, every element, arrow and comment as its file holds it. pm.storyboard.describe() gives the outline below, pm.storyboard.flow() the order its arrows give, pm.storyboard.footage() every clip and downloaded YouTube video with its file and facts, and pm.storyboard.view() shows it as the person sees it (the board, {{ frame }}, {{ element }} or {{ region }}; pm.show the result). run_script types [\"storyboard\"] documents the calls.

Decide from the board, without asking, unless it contradicts itself:
- Format and aspect ratio: what the edit is for. Frames drawn as a phone, a note naming a platform, or the footage itself tell you. Set it with pm.project.settings.set before you cut.
- Frame rate: the footage's own rate, or the rate most of it shares, unless the board asks for another.
- Footage: what the frames, notes and arrows call for. Leave out what the board doesn't use.
- The cut: follow the arrows from the first element to the last. A frame is a scene and its contents read in order; text, notes and sketches describe what happens there; a comment is direction for the element it is on.

Watch and listen to the footage before you choose a take, a moment or a cut: pm.media.understand (its words, sound and shots) and pm.look.source frames. Never decide from thumbnails or the board's posters. A YouTube element still downloading has no file yet: use what is ready and say what was missing.

Leave the storyboard as the person made it. Change it, or comment on it (pm.storyboard.comment), only when they ask; put a question or a choice for them in this conversation. Making this project changed nothing on the board.

When the edit is built, report the format, frame rate and footage you chose and why, the order you cut, and anything on the board you could not follow.

STORYBOARD
{summary}",
        path = path.display(),
    )
}

/// The storyboard's card in the conversation: an attachment the panel draws
/// as a storyboard (picture, name, counts) that opens the board, carrying
/// the brief as its content. `id` is the attachment's id (letters, digits,
/// `-` and `_`); `thumbnail` the panel's thumbnail key for the board's picture.
pub fn card(id: &str, board: &Value, path: &Path, thumbnail: Option<&str>, brief: &str) -> Value {
    let counts = counts(board);
    let mut card = json!({
        "id": id,
        "name": name(board),
        "type": ATTACHMENT_TYPE,
        "sourcePath": path,
        "caption": caption(&counts),
        "storyboard": {
            "id": board["id"],
            "path": path,
            "clips": counts.clips,
            "frames": counts.frames,
            "comments": counts.comments,
        },
        "content": brief,
    });
    if let Some(key) = thumbnail {
        card["thumbnail"] = json!(key);
    }
    card
}

/// Whether an attachment record is a storyboard card.
pub fn is_card(record: &Value) -> bool {
    record["type"] == ATTACHMENT_TYPE
}

/// The brief a request's storyboard card carries, when one does.
pub fn brief_of(attached: &[Value]) -> Option<&str> {
    attached
        .iter()
        .filter(|record| is_card(record))
        .find_map(|record| record["content"].as_str())
        .filter(|brief| !brief.trim().is_empty())
}

/// A plain outline of `board` for a brief when the model crate's own
/// description is not to hand: its frames, footage and open comments.
pub fn outline(board: &Value) -> String {
    let elements = board["elements"].as_array().map_or(&[][..], Vec::as_slice);
    let mut out = format!("{} · {}", name(board), caption(&counts(board)));
    if let Some(model) = board["model"]["label"]
        .as_str()
        .or(board["model"]["model"].as_str())
        .filter(|model| !model.is_empty())
    {
        out.push_str(&format!("\nModel: {model}"));
    }
    let titled = |e: &Value| {
        e["title"]
            .as_str()
            .or(e["name"].as_str())
            .or(e["text"].as_str())
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    for e in elements.iter().filter(|e| e["type"] == "frame") {
        out.push_str(&format!(
            "\nFrame {}: {}",
            e["id"].as_str().unwrap_or(""),
            titled(e)
        ));
    }
    for e in elements {
        match e["type"].as_str() {
            Some("footage") => out.push_str(&format!(
                "\nFootage {}: {}{}",
                e["id"].as_str().unwrap_or(""),
                e["media"]["path"].as_str().unwrap_or(""),
                e["media"]["duration"]
                    .as_f64()
                    .map_or(String::new(), |d| format!(" ({d} s)")),
            )),
            Some("youtube") => out.push_str(&format!(
                "\nYouTube {}: {} ({})",
                e["id"].as_str().unwrap_or(""),
                e["title"].as_str().or(e["url"].as_str()).unwrap_or(""),
                e["download"].as_str().unwrap_or("none"),
            )),
            Some("text" | "note") if !titled(e).is_empty() => {
                out.push_str(&format!(
                    "\n{} {}: {}",
                    e["type"].as_str().unwrap_or(""),
                    e["id"].as_str().unwrap_or(""),
                    titled(e)
                ));
            }
            _ => {}
        }
    }
    for thread in board["comments"].as_array().into_iter().flatten() {
        if thread["resolved"] == true {
            continue;
        }
        let on = thread["on"]["element"]
            .as_str()
            .map_or(String::new(), |id| format!(" on {id}"));
        for message in thread["messages"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "\nComment{on} ({}): {}",
                message["author"]["name"].as_str().unwrap_or("Someone"),
                message["text"].as_str().unwrap_or("").trim(),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> Value {
        json!({
            "format": "powermove.storyboard", "version": 1, "id": "Sb4k9QzX", "name": "ENT",
            "model": {"provider": "aero", "model": "gpt-6.3-astra", "label": "GPT-6.3 Astra", "effort": "high"},
            "elements": [
                {"id": "F0rm1d00", "type": "frame", "x": 0, "y": 0, "w": 800, "h": 600, "title": "Scene 1 — Arrival"},
                {"id": "a1B2c3D4", "type": "footage", "x": 0, "y": 0, "w": 480, "h": 270, "frame": "F0rm1d00",
                 "media": {"path": "/Footage/arrival.mov", "duration": 12.48, "width": 3840, "height": 2160, "fps": 23.976, "audio": true}},
                {"id": "Yt000001", "type": "youtube", "x": 900, "y": 0, "w": 480, "h": 270, "url": "https://youtu.be/dQw4w9WgXcQ",
                 "video": "dQw4w9WgXcQ", "title": "Reference", "download": "ready"},
                {"id": "N0te0001", "type": "note", "x": 0, "y": 700, "w": 200, "h": 200, "text": "Vertical, for Reels", "color": "yellow"},
                {"id": "Arr0w001", "type": "arrow", "x": 0, "y": 0, "w": 1, "h": 1,
                 "from": {"element": "a1B2c3D4"}, "to": {"element": "Yt000001"}, "style": "curved"}
            ],
            "comments": [
                {"id": "C0mm3nt1", "on": {"element": "a1B2c3D4", "x": 0.9, "y": 0.1}, "resolved": false,
                 "messages": [{"id": "M1", "author": {"kind": "person", "name": "Jude"}, "text": "Open on the wide shot", "at": "2026-12-16T09:00:00Z"}]},
                {"id": "C0mm3nt2", "on": {"x": 10, "y": 10}, "resolved": true, "messages": []}
            ]
        })
    }

    #[test]
    fn a_card_counts_clips_frames_and_open_comments() {
        let counts = counts(&board());
        assert_eq!(
            counts,
            Counts {
                clips: 2,
                frames: 1,
                comments: 1,
                elements: 5
            }
        );
        assert_eq!(caption(&counts), "2 clips · 1 frame · 1 comment");
        let many = Counts {
            clips: 12,
            frames: 4,
            comments: 3,
            elements: 30,
        };
        assert_eq!(caption(&many), "12 clips · 4 frames · 3 comments");
        assert_eq!(
            caption(&Counts {
                elements: 2,
                ..Counts::default()
            }),
            "2 elements"
        );
        assert_eq!(caption(&Counts::default()), "Empty");
    }

    #[test]
    fn the_card_is_a_storyboard_attachment_carrying_the_brief() {
        let path = Path::new("/Movies/Powermove/ENT.pmstoryboard");
        let card = card(
            "storyboard-Sb4k9QzX",
            &board(),
            path,
            Some("agent-thumb/abc"),
            "BRIEF",
        );
        assert!(is_card(&card));
        assert_eq!(card["name"], "ENT");
        assert_eq!(card["sourcePath"], "/Movies/Powermove/ENT.pmstoryboard");
        assert_eq!(card["caption"], "2 clips · 1 frame · 1 comment");
        assert_eq!(card["storyboard"]["id"], "Sb4k9QzX");
        assert_eq!(card["thumbnail"], "agent-thumb/abc");
        assert_eq!(
            brief_of(&[json!({"type": "image/png", "content": "x"}), card]),
            Some("BRIEF")
        );
        assert_eq!(
            brief_of(&[json!({"type": "text/plain", "content": "x"})]),
            None
        );
        assert_eq!(name(&json!({"name": "  "})), "Untitled Storyboard");
    }

    #[test]
    fn the_kickoff_hands_over_the_board_and_how_to_build_from_it() {
        let path = Path::new("/Movies/Powermove/ENT.pmstoryboard");
        let text = kickoff("ENT", path, &outline(&board()));
        assert!(text.starts_with("Powermove Storyboard\nThis project was made from the storyboard “ENT” (/Movies/Powermove/ENT.pmstoryboard)."), "{text}");
        for decision in [
            "Format and aspect ratio",
            "Frame rate",
            "Footage:",
            "The cut: follow the arrows",
            "comment is direction",
        ] {
            assert!(text.contains(decision), "{decision}\n{text}");
        }
        for call in [
            "pm.storyboard.get()",
            "pm.storyboard.describe()",
            "pm.storyboard.flow()",
            "pm.storyboard.footage()",
            "pm.storyboard.view()",
            "pm.storyboard.comment",
            "types [\"storyboard\"]",
        ] {
            assert!(text.contains(call), "{call}\n{text}");
        }
        assert!(text.contains("Watch and listen to the footage"), "{text}");
        assert!(text.contains("Never decide from thumbnails"), "{text}");
        assert!(
            text.contains(
                "Leave the storyboard as the person made it. Change it, or comment on it (pm.storyboard.comment), only when they ask; put a question or a choice for them in this conversation."
            ),
            "{text}"
        );
        // Making the project never writes the board, a comment included.
        assert!(!text.contains("leave a comment"), "{text}");
        assert!(
            !text.contains("PowerMove")
                && !text.contains("StoryBoard")
                && !text.contains("story board")
        );
        let board = text.split("\nSTORYBOARD\n").nth(1).unwrap();
        assert!(
            board.starts_with("ENT · 2 clips · 1 frame · 1 comment\nModel: GPT-6.3 Astra"),
            "{board}"
        );
        assert!(
            board.contains("Frame F0rm1d00: Scene 1 — Arrival"),
            "{board}"
        );
        assert!(
            board.contains("Footage a1B2c3D4: /Footage/arrival.mov (12.48 s)"),
            "{board}"
        );
        assert!(
            board.contains("YouTube Yt000001: Reference (ready)"),
            "{board}"
        );
        assert!(
            board.contains("note N0te0001: Vertical, for Reels"),
            "{board}"
        );
        assert!(
            board.contains("Comment on a1B2c3D4 (Jude): Open on the wide shot"),
            "{board}"
        );
        assert_eq!(label("ENT"), "Build the edit from “ENT”.");
    }
}
