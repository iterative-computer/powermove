//! A release's Markdown as the Store reads it: the README under a listing's
//! table and a `.md` file opened from its files. Parsed once into flat blocks;
//! HTML is left out and nothing remote is loaded (an image is a link to it).
use super::{Code, StoreWindow};
use gpui::{prelude::*, *};
use pm_design::Text;
use pm_services::surfaces::agent_reply::safe_link;
use pm_shell::kit::Recipes;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// Longer Markdown stays source text.
const MOST: usize = 128 * 1024;

#[derive(Clone, Copy, Default, PartialEq)]
struct Marks {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}
/// One run of wrapped text with its marks and links.
#[derive(Clone, Default)]
pub(super) struct Rich {
    pub(super) text: String,
    marks: Vec<(Range<usize>, Marks)>,
    links: Vec<(Range<usize>, String)>,
}
impl Rich {
    fn push(&mut self, text: &str, marks: Marks) {
        let start = self.text.len();
        self.text.push_str(text);
        if marks != Marks::default() && !text.is_empty() {
            self.marks.push((start..self.text.len(), marks));
        }
    }
}
#[derive(Clone)]
pub(super) enum Block {
    Heading(HeadingLevel, Rich),
    Text {
        rich: Rich,
        /// How many lists it stands in, and its bullet or number.
        depth: usize,
        marker: Option<String>,
        quote: bool,
    },
    Code(Code),
    Table(Vec<Vec<Rich>>),
    Rule,
}

/// `text`'s blocks; none for a file that isn't Markdown or is too long.
pub(super) fn parse(path: &str, text: &str) -> Vec<Block> {
    let markdown = path
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"));
    if !markdown || text.len() > MOST {
        return Vec::new();
    }
    let mut blocks = Vec::new();
    let mut rich = Rich::default();
    let mut marks = Marks::default();
    let (mut lists, mut quotes, mut marker) = (Vec::<Option<u64>>::new(), 0usize, None);
    let mut link: Option<(usize, String)> = None;
    let mut fence: Option<(String, String)> = None;
    let mut table: Vec<Vec<Rich>> = Vec::new();
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // Ends the running paragraph: at its own end, or where a list item's
    // text meets a block inside the item.
    macro_rules! flush {
        () => {
            if !rich.text.trim().is_empty() {
                blocks.push(Block::Text {
                    rich: std::mem::take(&mut rich),
                    depth: lists.len(),
                    marker: marker.take(),
                    quote: quotes > 0,
                });
            }
            rich = Rich::default();
        };
    }
    for event in Parser::new_ext(text, options) {
        match event {
            Event::Text(words) => match &mut fence {
                Some((_, code)) => code.push_str(&words),
                None => rich.push(&words, marks),
            },
            Event::Code(words) => rich.push(
                &words,
                Marks {
                    code: true,
                    ..marks
                },
            ),
            Event::SoftBreak => rich.push(" ", marks),
            Event::HardBreak => rich.push("\n", marks),
            Event::Rule => blocks.push(Block::Rule),
            Event::TaskListMarker(done) => marker = Some(if done { "☑" } else { "☐" }.to_owned()),
            Event::Start(tag) => match tag {
                Tag::Strong => marks.bold = true,
                Tag::Emphasis => marks.italic = true,
                Tag::Strikethrough => marks.strike = true,
                Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }
                    if link.is_none() && safe_link(&dest_url) =>
                {
                    marks.link = true;
                    link = Some((rich.text.len(), dest_url.into_string()));
                }
                Tag::List(first) => {
                    flush!();
                    lists.push(first);
                }
                Tag::Item => {
                    marker = Some(match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{}.", *n - 1)
                        }
                        _ => "•".to_owned(),
                    });
                }
                Tag::BlockQuote(_) => {
                    flush!();
                    quotes += 1;
                }
                Tag::CodeBlock(kind) => {
                    flush!();
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split([' ', ','])
                            .next()
                            .unwrap_or_default()
                            .to_lowercase(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    fence = Some((language, String::new()));
                }
                Tag::Table(_) => table.clear(),
                Tag::TableHead | Tag::TableRow => table.push(Vec::new()),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Strong => marks.bold = false,
                TagEnd::Emphasis => marks.italic = false,
                TagEnd::Strikethrough => marks.strike = false,
                TagEnd::Link | TagEnd::Image => {
                    // A picture inside a link ends first: the link is whole
                    // at the outer end, with the picture's words in it.
                    if tag == TagEnd::Link
                        || link.as_ref().is_some_and(|(at, _)| *at < rich.text.len())
                    {
                        if let Some((start, url)) = link.take()
                            && start < rich.text.len()
                        {
                            rich.links.push((start..rich.text.len(), url));
                        }
                        marks.link = false;
                    }
                }
                TagEnd::Heading(level) => {
                    let heading = std::mem::take(&mut rich);
                    if !heading.text.trim().is_empty() {
                        blocks.push(Block::Heading(level, heading));
                    }
                }
                TagEnd::Paragraph | TagEnd::Item => {
                    flush!();
                }
                TagEnd::List(_) => {
                    lists.pop();
                }
                TagEnd::BlockQuote(_) => quotes = quotes.saturating_sub(1),
                TagEnd::CodeBlock => {
                    if let Some((language, code)) = fence.take() {
                        blocks.push(Block::Code(Code::new(&format!("code.{language}"), &code)));
                    }
                }
                TagEnd::TableCell => {
                    if let Some(row) = table.last_mut() {
                        row.push(std::mem::take(&mut rich));
                    }
                }
                TagEnd::Table => blocks.push(Block::Table(std::mem::take(&mut table))),
                _ => {}
            },
            _ => {}
        }
    }
    blocks
}

/// The README at the top of a release's files.
pub(super) fn find<'a>(paths: impl Iterator<Item = &'a String>) -> Option<&'a String> {
    paths
        .filter(|path| {
            let path = path.to_lowercase();
            path == "readme.md" || path == "readme.markdown"
        })
        .min()
}

impl StoreWindow {
    /// Markdown on the page's ground, without a first heading that only
    /// repeats `title`.
    pub(super) fn prose(&self, blocks: &[Block], title: Option<&str>) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let repeats = matches!((blocks.first(), title), (Some(Block::Heading(_, h)), Some(title))
            if h.text.trim().eq_ignore_ascii_case(title.trim()));
        let blocks = &blocks[usize::from(repeats)..];
        let mut page = div()
            .flex()
            .flex_col()
            .p(px(t.space.lg))
            .text_role(t, Text::Reading)
            .text_color(rgb(c.text));
        // Boxes inside the card are concentric with it.
        let corner = t.radius.nested(t.metrics.group_radius, t.space.lg);
        let mut listed = false;
        for (i, block) in blocks.iter().enumerate() {
            // A heading stands off what it closes; a list's items keep close.
            let item = matches!(block, Block::Text { depth, .. } if *depth > 0);
            let gap = match block {
                _ if i == 0 => 0.,
                Block::Heading(..) => t.space.xl,
                _ if item && listed => t.space.xs,
                _ => t.space.lg,
            };
            listed = item;
            let body = match block {
                Block::Heading(level, rich) => div()
                    .text_role(
                        t,
                        match level {
                            HeadingLevel::H1 => Text::Headline,
                            HeadingLevel::H2 => Text::Heading,
                            _ => Text::Title,
                        },
                    )
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.rich(format!("store-prose-{i}"), rich)),
                Block::Text {
                    rich,
                    depth,
                    marker,
                    quote,
                } => {
                    let words = div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(self.rich(format!("store-prose-{i}"), rich));
                    div()
                        .flex()
                        .when(*quote, |d| {
                            d.pl(px(t.space.md))
                                .border_l_2()
                                .border_color(rgb(c.separator))
                                .text_color(rgb(c.secondary))
                        })
                        .when(*depth > 0, |d| {
                            d.pl(px((*depth - 1) as f32 * t.space.xl)).child(
                                div()
                                    .flex_none()
                                    .min_w(px(t.space.xl))
                                    .pr(px(t.space.xs))
                                    .text_color(rgb(c.secondary))
                                    .children(marker.clone()),
                            )
                        })
                        .child(words)
                }
                Block::Code(code) => div().child(
                    div()
                        .id(SharedString::from(format!("store-prose-{i}")))
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .px(px(t.space.md))
                        .py(px(t.space.sm))
                        .corner(t, corner)
                        .bg(rgb(c.fill))
                        .child(self.code_text(code)),
                ),
                Block::Table(rows) => {
                    self.outline_card()
                        .corner(t, corner)
                        .children(rows.iter().enumerate().map(|(r, row)| {
                            div()
                                .flex()
                                .when(r > 0, |d| d.border_t_1().border_color(rgb(c.hairline)))
                                .when(r == 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .children(row.iter().enumerate().map(|(n, cell)| {
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .px(px(t.space.md))
                                        .py(px(t.space.sm))
                                        .child(self.rich(format!("store-prose-{i}-{r}-{n}"), cell))
                                }))
                        }))
                }
                Block::Rule => self.kit().separator(),
            };
            page = page.child(div().mt(px(gap)).child(body));
        }
        page
    }

    fn rich(&self, id: String, rich: &Rich) -> AnyElement {
        let c = &self.tokens.colors;
        let ink = |color: u32| gpui::rgb_to_hsla(rgb(color));
        let highlights = rich.marks.iter().map(|(range, marks)| {
            let style = HighlightStyle {
                font_weight: marks.bold.then_some(FontWeight::SEMIBOLD),
                font_style: marks.italic.then_some(FontStyle::Italic),
                background_color: marks.code.then(|| ink(c.fill)),
                strikethrough: marks.strike.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                }),
                color: marks.link.then(|| ink(c.accent_text)),
                ..Default::default()
            };
            (range.clone(), style)
        });
        let code = rich
            .marks
            .iter()
            .filter(|(_, marks)| marks.code)
            .map(|(range, _)| (range.clone(), pm_design::CODE_FONT.into()));
        let text = StyledText::new(rich.text.clone())
            .with_highlights(highlights)
            .with_font_family_overrides(code);
        if rich.links.is_empty() {
            return text.into_any_element();
        }
        // Not `InteractiveText`: that turns the pointer into a hand.
        let (layout, links) = (text.layout().clone(), rich.links.clone());
        div()
            .id(SharedString::from(id))
            .child(text)
            .on_click(move |event, _, _| {
                let Ok(at) = layout.index_for_position(event.position()) else {
                    return;
                };
                if let Some((_, url)) = links.iter().find(|(range, _)| range.contains(&at)) {
                    crate::platform::open_url(url);
                }
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn markdown_reads_as_blocks_and_only_web_links_open() {
        let blocks = parse(
            "README.md",
            "# Glow\n\nA **soft** `bloom`, [site](https://example.com) and [file](./index.ts).\n\n\
             1. One\n2. Two\n   - Nested\n\n> Quoted\n\n```ts\nconst a = 1;\n```\n\n\
             | A | B |\n|---|---|\n| 1 | 2 |\n\n<script>x</script>\n\n![Shot](https://example.com/a.png)\n",
        );
        let mut seen = Vec::new();
        for block in &blocks {
            seen.push(match block {
                Block::Heading(level, rich) => format!("{level} {}", rich.text),
                Block::Text {
                    rich,
                    depth,
                    marker,
                    quote,
                } => format!(
                    "{depth}{}{} {} {}",
                    marker.as_deref().unwrap_or("-"),
                    if *quote { ">" } else { "" },
                    rich.text,
                    rich.links.len()
                ),
                Block::Code(code) => format!("code {}", code.lines),
                Block::Table(rows) => format!("table {}x{}", rows.len(), rows[0].len()),
                Block::Rule => "rule".into(),
            });
        }
        assert_eq!(
            seen,
            [
                "h1 Glow",
                "0- A soft bloom, site and file. 1",
                "11. One 0",
                "12. Two 0",
                "2• Nested 0",
                "0-> Quoted 0",
                "code 1",
                "table 2x2",
                "0- Shot 1",
            ]
        );
        assert!(parse("index.ts", "# not").is_empty());
        let paths = ["docs/README.md", "index.ts", "Readme.md"].map(String::from);
        assert_eq!(find(paths.iter()).unwrap(), "Readme.md");
    }
}
