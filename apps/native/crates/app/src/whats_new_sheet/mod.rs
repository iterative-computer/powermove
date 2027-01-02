//! The What's New sheet (`Powermove ▸ What’s New…` and post-update).
//!
//! Two layouts from the same sheet recipe:
//! - **With cover image**: full-bleed hero cover at the top with a smooth
//!   multi-stop gradient melting directly into the sheet surface, a floating
//!   version pill at top-right, and the title block pulled gently into the fade.
//! - **Without cover image**: compact header with the Powermove App Icon tile,
//!   title + subtitle, and a subtle version pill on the right.
//!
//! Both share the grouped highlights card (monochrome symbol tiles, title +
//! subtitle, inset hairline dividers) and the quiet footer (`Release Notes ↗`
//! on the left, accent `Continue` push button on the right).
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;

use pm_services::surface_backing::maintenance::Release;

const SHEET_WIDTH: f64 = 456.;
const HERO_HEIGHT: f64 = 228.;
const HERO_OVERLAP: f64 = 52.;
const SIDE_INSET: f64 = 20.;
const TITLE_INSET: f64 = 10.;
const CARD_RADIUS: f64 = 12.;
const ROW_PAD_X: f64 = 12.;
const ROW_PAD_Y: f64 = 10.;
const ICON_BOX: f64 = 26.;
const ICON_GAP: f64 = 11.;
const APP_TILE: f64 = 34.;
const FOOTER_HEIGHT: f64 = 28.;

const V2_HERO_JPEG: &[u8] = include_bytes!("../../assets/whats-new-hero.jpg");
#[cfg(target_os = "macos")]
const V2_SUMMARY: &str = "Rebuilt natively on Rust, Metal, and GPUI — without Electron.";
#[cfg(target_os = "macos")]
const V2_PLAYBACK: &str = "Native Rust & Metal playback and lower memory use";
#[cfg(target_os = "macos")]
const V2_INTERFACE: &str = "Native macOS controls, typography, and motion";
#[cfg(not(target_os = "macos"))]
const V2_SUMMARY: &str = "Rebuilt natively on Rust, Vulkan, and GPUI — without Electron.";
#[cfg(not(target_os = "macos"))]
const V2_PLAYBACK: &str = "Native Rust & Vulkan playback and lower memory use";
#[cfg(not(target_os = "macos"))]
const V2_INTERFACE: &str = "Controls, typography, and motion of Powermove’s own";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Highlight {
    pub symbol: String,
    pub title: String,
    pub subtitle: String,
}

#[derive(Clone, Debug)]
pub struct WhatsNewContent {
    pub version_badge: String,
    pub title: String,
    pub summary: String,
    pub cover_image: Option<Vec<u8>>,
    pub highlights: Vec<Highlight>,
    pub releases_url: String,
}

impl WhatsNewContent {
    /// Built-in Powermove 2.0 release log (used when opened from the menu
    /// without a local release feed fixture, or when a v2.0 release has no
    /// structured highlights).
    pub fn v2_default(version: &str, releases_url: &str) -> Self {
        let badge = format_version_badge(version, true);
        Self {
            version_badge: badge,
            title: "Powermove, rewritten in Rust".into(),
            summary: V2_SUMMARY.into(),
            cover_image: Some(V2_HERO_JPEG.to_vec()),
            highlights: vec![
                Highlight {
                    symbol: "gauge.with.needle".into(),
                    title: "Significantly better performance".into(),
                    subtitle: V2_PLAYBACK.into(),
                },
                Highlight {
                    symbol: "sparkles".into(),
                    title: "Introducing Powermove Aerolite".into(),
                    subtitle: "Built-in agent with inference included".into(),
                },
                Highlight {
                    symbol: "macwindow".into(),
                    title: "Refined user interface".into(),
                    subtitle: V2_INTERFACE.into(),
                },
            ],
            releases_url: releases_url.into(),
        }
    }

    /// Builds sheet content from one or more GitHub-style `Release` objects.
    pub fn from_releases(releases: &[Release], current: &str, releases_url: &str) -> Self {
        let Some(latest) = releases.first() else {
            return Self::v2_default(current, releases_url);
        };
        let meta = &latest.metadata;
        let body = meta["body"].as_str().unwrap_or("");
        let cover_image = meta["cover_image"]
            .as_str()
            .and_then(|path| std::fs::read(path).ok())
            .or_else(|| {
                let tag = latest.version.trim_start_matches('v');
                (tag == "2.0" || tag == "2.0.0").then(|| V2_HERO_JPEG.to_vec())
            });
        let has_image = cover_image.is_some();
        let version_badge = format_version_badge(
            if latest.version.is_empty() {
                current
            } else {
                &latest.version
            },
            has_image,
        );
        let title = meta["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "What’s New in Powermove".into());

        let (parsed_summary, parsed_highlights) = parse_release_body(body);
        let summary = meta["summary"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or(parsed_summary)
            .unwrap_or_else(|| "Fixes and performance improvements".into());

        let highlights = meta["highlights"]
            .as_array()
            .and_then(|arr| {
                let list: Vec<Highlight> = arr
                    .iter()
                    .filter_map(|item| {
                        let title = item["title"].as_str()?.trim().to_owned();
                        if title.is_empty() {
                            return None;
                        }
                        let subtitle = item["subtitle"]
                            .as_str()
                            .map(str::trim)
                            .unwrap_or("")
                            .to_owned();
                        let symbol = item["symbol"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| infer_symbol(&title, &subtitle));
                        Some(Highlight {
                            symbol,
                            title,
                            subtitle,
                        })
                    })
                    .collect();
                (!list.is_empty()).then_some(list)
            })
            .unwrap_or_else(|| {
                if !parsed_highlights.is_empty() {
                    parsed_highlights
                } else {
                    vec![Highlight {
                        symbol: "checkmark.circle".into(),
                        title: "Fixes and improvements".into(),
                        subtitle: "Updated to the latest release of Powermove".into(),
                    }]
                }
            });

        let url = meta["html_url"]
            .as_str()
            .filter(|s| s.starts_with("https://"))
            .unwrap_or(releases_url)
            .to_owned();

        Self {
            version_badge,
            title,
            summary,
            cover_image,
            highlights,
            releases_url: url,
        }
    }
}

fn format_version_badge(version: &str, long: bool) -> String {
    let trimmed = version.trim().trim_start_matches('v');
    let display = if trimmed.is_empty() {
        "2.0"
    } else if let Some(short) = trimmed.strip_suffix(".0") {
        // Keep "2.0" instead of stripping to "2", strip "2.0.0" -> "2.0".
        if short.contains('.') { short } else { trimmed }
    } else {
        trimmed
    };
    if long {
        format!("Version {display}")
    } else {
        format!("v{display}")
    }
}

/// Parses an optional lead summary paragraph and up to 5 bullet highlights
/// from standard Markdown release notes (`- **Title** — Subtitle`, `- Title:
/// Subtitle`, or plain `- Title`).
pub(crate) fn parse_release_body(body: &str) -> (Option<String>, Vec<Highlight>) {
    let mut summary = None;
    let mut highlights = Vec::new();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("![") {
            continue;
        }
        let bullet = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("• "));
        if let Some(item) = bullet {
            if highlights.len() >= 5 {
                continue;
            }
            let (title, subtitle) = split_highlight(item.trim());
            if !title.is_empty() {
                let symbol = infer_symbol(&title, &subtitle);
                highlights.push(Highlight {
                    symbol,
                    title,
                    subtitle,
                });
            }
        } else if summary.is_none() && highlights.is_empty() {
            summary = Some(strip_markdown_inline(line));
        }
    }
    (summary, highlights)
}

fn split_highlight(item: &str) -> (String, String) {
    // Handle `**Title** — Subtitle` or `**Title**: Subtitle`.
    if let Some(rest) = item.strip_prefix("**")
        && let Some((bold, tail)) = rest.split_once("**")
    {
        let title = bold.trim().to_owned();
        let subtitle = tail
            .trim()
            .trim_start_matches([':', '—', '–', '-'])
            .trim();
        return (title, strip_markdown_inline(subtitle));
    }
    for sep in [" — ", " – ", ": ", " - "] {
        if let Some((left, right)) = item.split_once(sep) {
            return (
                strip_markdown_inline(left.trim()),
                strip_markdown_inline(right.trim()),
            );
        }
    }
    (strip_markdown_inline(item), String::new())
}

fn strip_markdown_inline(s: &str) -> String {
    s.replace("**", "").replace('`', "").trim().to_owned()
}

fn infer_symbol(title: &str, subtitle: &str) -> String {
    let hay = format!("{title} {subtitle}").to_ascii_lowercase();
    if hay.contains("aerolite") || hay.contains("agent") || hay.contains("ai ") {
        "sparkles"
    } else if hay.contains("performance") || hay.contains("playback") || hay.contains("memory") {
        "gauge.with.needle"
    } else if hay.contains("export") || hay.contains("render") {
        "arrow.up.circle"
    } else if hay.contains("shader") || hay.contains("faster") || hay.contains("speed") {
        "bolt"
    } else if hay.contains("3d") || hay.contains("mesh") || hay.contains("camera") {
        "cube"
    } else if hay.contains("interface")
        || hay.contains("macos")
        || hay.contains("window")
        || hay.contains("sidebar")
        || hay.contains("ui")
    {
        "macwindow"
    } else if hay.contains("audio") || hay.contains("speech") || hay.contains("caption") {
        "waveform"
    } else {
        "checkmark.circle"
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::{WhatsNewContent, format_version_badge, parse_release_body};
    use pm_services::surface_backing::maintenance::Release;
    use serde_json::json;

    #[test]
    fn parses_markdown_bullets_and_summary_into_highlights() {
        let body = "Rebuilt natively on Rust, Metal, and GPUI.\n\n\
            - **Significantly better performance** — Native Rust & Metal playback\n\
            - **Introducing Powermove Aerolite**: Aero, our built-in agent, with inference included\n\
            - Live export progress - Toolbar ring while rendering";
        let (summary, highlights) = parse_release_body(body);
        assert_eq!(
            summary.as_deref(),
            Some("Rebuilt natively on Rust, Metal, and GPUI.")
        );
        assert_eq!(highlights.len(), 3);
        assert_eq!(highlights[0].title, "Significantly better performance");
        assert_eq!(highlights[0].subtitle, "Native Rust & Metal playback");
        assert_eq!(highlights[0].symbol, "gauge.with.needle");
        assert_eq!(highlights[1].symbol, "sparkles");
        assert_eq!(highlights[2].symbol, "arrow.up.circle");
    }

    #[test]
    fn builds_text_only_variant_for_minor_releases_without_image() {
        let release = Release {
            version: "v2.1.0".into(),
            draft: false,
            prerelease: false,
            metadata: json!({
                "tag_name": "v2.1.0",
                "name": "What’s New in Powermove",
                "body": "Fixes and performance improvements\n- **Live export progress** — Toolbar ring and percentage"
            }),
        };
        let content = WhatsNewContent::from_releases(&[release], "2.1.0", "https://example.com");
        assert!(content.cover_image.is_none());
        assert_eq!(content.version_badge, "v2.1");
        assert_eq!(content.highlights.len(), 1);
        assert_eq!(format_version_badge("2.0.0", true), "Version 2.0");
    }
}
