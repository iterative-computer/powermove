//! Colours for the source the Store shows: a small lexer for what an
//! extension is written in (TypeScript, shaders, JSON, CSS, markup), in the
//! colours of Pierre's code theme (`@pierre/theme` 2.1.0, Apache-2.0).
use std::ops::Range;

/// What a piece of code is, by the colour it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ink {
    /// Comments and punctuation: the caller's muted ink.
    Quiet,
    Text,
    Regex,
    Number,
    Constant,
    Keyword,
    Variable,
    Function,
    Type,
    Key,
    Attribute,
    Decorator,
    Property,
}
impl Ink {
    /// The theme's colour, or none for the muted ink.
    pub(crate) fn color(self, dark: bool) -> Option<u32> {
        let (on_dark, on_light) = match self {
            Ink::Quiet => return None,
            Ink::Text => (0x5ecc71, 0x199f43),
            Ink::Regex => (0x64d1db, 0x17a5af),
            Ink::Number => (0x68cdf2, 0x1ca1c7),
            Ink::Constant => (0xffab16, 0xd5901c),
            Ink::Keyword => (0xff678d, 0xd32a61),
            Ink::Variable => (0xffa359, 0xd47628),
            Ink::Function => (0x9d6afb, 0x693acf),
            Ink::Type => (0xd568ea, 0xa631be),
            Ink::Key => (0xff855e, 0xd5512f),
            Ink::Attribute => (0x60d199, 0x18a46c),
            Ink::Decorator => (0x69b1ff, 0x1a85d4),
            Ink::Property => (0x08c0ef, 0x08c0ef),
        };
        Some(if dark { on_dark } else { on_light })
    }
}

pub(crate) type Spans = Vec<(Range<usize>, Ink)>;

/// Longer files read in one ink: colouring them would hold the page up.
const MOST: usize = 200 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Language {
    Script,
    Shader,
    Json,
}

/// `text`'s coloured spans, in order and never overlapping, by `path`'s
/// extension; none for a language it doesn't know.
pub(crate) fn highlight(path: &str, text: &str) -> Spans {
    let mut out = Spans::new();
    if text.len() > MOST {
        return out;
    }
    let extension = path.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    match extension.as_str() {
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => {
            code(text, 0, Language::Script, &mut out)
        }
        "glsl" | "frag" | "vert" | "comp" | "wgsl" | "metal" => {
            code(text, 0, Language::Shader, &mut out)
        }
        "json" | "jsonc" => code(text, 0, Language::Json, &mut out),
        "css" | "scss" => css(text, 0, &mut out),
        "html" | "svg" | "xml" | "svelte" | "vue" => markup(text, &mut out),
        _ => {}
    }
    out
}

fn push(out: &mut Spans, range: Range<usize>, ink: Ink) {
    if range.is_empty() {
        return;
    }
    match out.last_mut() {
        Some((last, was)) if *was == ink && last.end == range.start => last.end = range.end,
        _ => out.push((range, ink)),
    }
}

fn word_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}
fn word_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}
/// The end of the run from `at` whose characters all pass `test`.
fn run(text: &str, at: usize, test: impl Fn(char) -> bool) -> usize {
    text[at..].find(|c| !test(c)).map_or(text.len(), |n| at + n)
}
/// The end of a quoted string opening at `at`: past its closing quote, or
/// the end of its line.
fn quoted(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = at + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' => return i,
            b if b == bytes[at] => return i + 1,
            _ => i += 1,
        }
    }
    text.len()
}
/// Past `close` after `at`, or the end.
fn past(text: &str, at: usize, close: &str) -> usize {
    text[at..]
        .find(close)
        .map_or(text.len(), |n| at + n + close.len())
}
fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |n| at + n)
}
/// A regular expression's end from its opening slash, or none when its line
/// ends first (it was a division).
fn regex_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut i, mut class) = (at + 1, false);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'\n' => return None,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => return Some(run(text, i + 1, |c| c.is_ascii_alphabetic())),
            _ => {}
        }
        i += 1;
    }
    None
}
/// A template's text from `at` to its closing backtick or next `${`: where
/// it ends, and whether code follows.
fn template(text: &str, at: usize) -> (usize, bool) {
    let bytes = text.as_bytes();
    let mut i = at;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => return (i + 1, false),
            b'$' if bytes.get(i + 1) == Some(&b'{') => return (i, true),
            _ => i += 1,
        }
    }
    (text.len(), false)
}

const SCRIPT_WORDS: &str = " abstract async await break case catch class const continue debugger declare default delete do else enum export extends finally for function if implements import in instanceof interface let namespace new override private protected public readonly return satisfies static switch throw try typeof var void while with yield ";
/// Keywords only where a name, a string or a bracket follows.
const SCRIPT_SOMETIMES: &str = " as from get is keyof of set type infer ";
const SCRIPT_TYPES: &str =
    " any bigint boolean never number object string symbol undefined unknown ";
const SHADER_WORDS: &str = " attribute break case const continue default discard do else flat for highp if in inout layout let lowp mediump out precision return smooth struct switch uniform var varying while fn ";
const SHADER_TYPES: &str = " bool bvec2 bvec3 bvec4 f32 float i32 int ivec2 ivec3 ivec4 mat2 mat3 mat4 sampler2D samplerCube texture_2d u32 uint uvec2 uvec3 uvec4 vec2 vec3 vec4 void float2 float3 float4 ";

fn listed(list: &str, word: &str) -> bool {
    list.split(' ').any(|w| w == word) && !word.is_empty()
}

fn word_ink(language: Language, word: &str, next: Option<char>, member: bool) -> Ink {
    let calls = next == Some('(');
    if !member {
        if matches!(
            word,
            "true" | "false" | "null" | "undefined" | "NaN" | "Infinity"
        ) {
            return Ink::Number;
        }
        let (words, types) = match language {
            Language::Shader => (SHADER_WORDS, SHADER_TYPES),
            _ => (SCRIPT_WORDS, SCRIPT_TYPES),
        };
        if listed(words, word) {
            return Ink::Keyword;
        }
        if language == Language::Script {
            if matches!(word, "this" | "super") {
                return Ink::Constant;
            }
            if listed(SCRIPT_SOMETIMES, word)
                && next.is_some_and(|c| word_start(c) || matches!(c, '"' | '\'' | '{' | '[' | '*'))
            {
                return Ink::Keyword;
            }
        }
        if listed(types, word) {
            return Ink::Type;
        }
    }
    let upper = word.chars().next().is_some_and(char::is_uppercase);
    if calls {
        Ink::Function
    } else if upper && word.chars().any(char::is_lowercase) {
        Ink::Type
    } else if upper && word.len() > 1 {
        Ink::Constant
    } else {
        Ink::Variable
    }
}

/// Script, shaders and JSON; spans are offset by `base`.
fn code(text: &str, base: usize, language: Language, out: &mut Spans) {
    let mut i = 0;
    // Each open template's braces: code inside `${}` ends at its own `}`.
    let mut templates: Vec<usize> = Vec::new();
    // Whether the last token was a value: a slash after one divides.
    let mut value = false;
    let mut member = false;
    while let Some(c) = text[i..].chars().next() {
        let rest = &text[i..];
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        let was_member = std::mem::take(&mut member);
        let mut take = |end: usize, ink: Ink| push(out, base + i..base + end, ink);
        if rest.starts_with("//") {
            let end = line_end(text, i);
            take(end, Ink::Quiet);
            i = end;
        } else if rest.starts_with("/*") {
            let end = past(text, i + 2, "*/");
            take(end, Ink::Quiet);
            i = end;
        } else if c == '"' || c == '\'' {
            let end = quoted(text, i).min(text.len());
            let key = language == Language::Json && text[end..].trim_start().starts_with(':');
            take(end, if key { Ink::Key } else { Ink::Text });
            (i, value) = (end, true);
        } else if c == '`' && language == Language::Script {
            let (end, open) = template(text, i + 1);
            let end = end.min(text.len());
            take(end, Ink::Text);
            i = end;
            if open {
                take_hole(out, base, &mut i, &mut templates);
            }
            value = !open;
        } else if c == '}' && templates.last() == Some(&0) {
            templates.pop();
            take(i + 1, Ink::Keyword);
            let (end, open) = template(text, i + 1);
            let end = end.min(text.len());
            push(out, base + i + 1..base + end, Ink::Text);
            i = end;
            if open {
                take_hole(out, base, &mut i, &mut templates);
            }
            value = !open;
        } else if c.is_ascii_digit()
            || (c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit()))
        {
            let mut end = run(text, i, |c| {
                c.is_ascii_alphanumeric() || c == '.' || c == '_'
            });
            let exponent = !rest.starts_with("0x") && text[i..end].ends_with(['e', 'E']);
            if exponent && text[end..].starts_with(['+', '-']) {
                end = run(text, end + 1, |c| c.is_ascii_digit());
            }
            take(end, Ink::Number);
            (i, value) = (end, true);
        } else if word_start(c) {
            let end = run(text, i, word_part);
            let next = text[end..].trim_start().chars().next();
            // `default:` in an object is a name, not the keyword.
            let named = next == Some(':') && text[..i].trim_end().ends_with(['{', ',']);
            let ink = word_ink(language, &text[i..end], next, was_member || named);
            take(end, ink);
            (i, value) = (end, ink != Ink::Keyword);
        } else if (c == '@' && language == Language::Script)
            || (c == '#' && language == Language::Shader)
        {
            let end = run(text, i + 1, word_part);
            take(
                end,
                if c == '@' {
                    Ink::Decorator
                } else {
                    Ink::Keyword
                },
            );
            (i, value) = (end, false);
        } else if c == '/'
            && language == Language::Script
            && !value
            && let Some(end) = regex_end(text, i)
        {
            take(end, Ink::Regex);
            (i, value) = (end, true);
        } else {
            match (c, templates.last_mut()) {
                ('{', Some(depth)) => *depth += 1,
                ('}', Some(depth)) => *depth -= 1,
                _ => {}
            }
            let end = i + c.len_utf8();
            take(end, Ink::Quiet);
            // A spread's dots name nothing.
            member = c == '.' && !text[..i].ends_with('.');
            value = matches!(c, ')' | ']' | '}');
            i = end;
        }
    }
}
/// The `${` that opens code in a template.
fn take_hole(out: &mut Spans, base: usize, i: &mut usize, templates: &mut Vec<usize>) {
    push(out, base + *i..base + *i + 2, Ink::Keyword);
    *i += 2;
    templates.push(0);
}

fn css(text: &str, base: usize, out: &mut Spans) {
    let name = |c: char| word_part(c) || c == '-';
    let mut i = 0;
    let mut setting = false;
    while let Some(c) = text[i..].chars().next() {
        let rest = &text[i..];
        let (end, ink) = if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        } else if rest.starts_with("/*") {
            (past(text, i + 2, "*/"), Ink::Quiet)
        } else if c == '"' || c == '\'' {
            (quoted(text, i).min(text.len()), Ink::Text)
        } else if c == '@' {
            (run(text, i + 1, name), Ink::Keyword)
        } else if setting && c == '#' {
            (run(text, i + 1, name), Ink::Number)
        } else if c.is_ascii_digit() {
            let end = run(text, i, |c| {
                c.is_ascii_alphanumeric() || c == '.' || c == '%'
            });
            (end, Ink::Number)
        } else if matches!(c, '.' | '#') && rest[1..].starts_with(name) {
            (run(text, i + 1, name), Ink::Attribute)
        } else if name(c) {
            let end = run(text, i, name);
            let after = &text[end..];
            let ink = if rest.starts_with("--") {
                Ink::Variable
            } else if after.starts_with('(') {
                Ink::Function
            } else if setting {
                Ink::Constant
            } else if after.trim_start().starts_with(':')
                && after
                    .find([';', '{', '}'])
                    .is_none_or(|n| !after[n..].starts_with('{'))
            {
                Ink::Property
            } else {
                Ink::Key
            };
            (end, ink)
        } else {
            match c {
                // A property's colon, not a selector's.
                ':' => {
                    setting = out.last().is_some_and(|(range, ink)| {
                        range.end <= base + i && matches!(ink, Ink::Property | Ink::Variable)
                    })
                }
                ';' | '{' | '}' => setting = false,
                _ => {}
            }
            (i + c.len_utf8(), Ink::Quiet)
        };
        push(out, base + i..base + end, ink);
        i = end;
    }
}

fn markup(text: &str, out: &mut Spans) {
    let name = |c: char| word_part(c) || matches!(c, '-' | ':' | '.');
    let mut i = 0;
    while let Some(open) = text[i..].find('<') {
        i += open;
        if text[i..].starts_with("<!--") {
            let end = past(text, i, "-->");
            push(out, i..end, Ink::Quiet);
            i = end;
            continue;
        }
        let bracket = i + 1 + usize::from(text[i + 1..].starts_with(['/', '!', '?']));
        push(out, i..bracket, Ink::Quiet);
        let end = run(text, bracket, name);
        let tag = &text[bracket..end];
        let opens = bracket == i + 1;
        push(out, bracket..end, Ink::Key);
        i = end;
        while let Some(c) = text[i..].chars().next() {
            let (end, ink) = match c {
                '>' => {
                    push(out, i..i + 1, Ink::Quiet);
                    i += 1;
                    break;
                }
                '"' | '\'' => (past(text, i + 1, &c.to_string()), Ink::Text),
                c if name(c) => (run(text, i, name), Ink::Attribute),
                c if c.is_whitespace() => {
                    i += c.len_utf8();
                    continue;
                }
                c => (i + c.len_utf8(), Ink::Quiet),
            };
            push(out, i..end, ink);
            i = end;
        }
        if opens && matches!(tag, "script" | "style") {
            let end = text[i..]
                .find(&format!("</{tag}"))
                .map_or(text.len(), |n| i + n);
            if tag == "script" {
                code(&text[i..end], i, Language::Script, out);
            } else {
                css(&text[i..end], i, out);
            }
            i = end;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_keyword_naming_a_property_is_a_name() {
        let text = "x = { default: 1, for: 2 }; switch (y) { case 1: }";
        let inks = super::highlight("a.ts", text);
        let ink = |word: &str| {
            let at = text.find(word).unwrap();
            inks.iter().find(|(r, _)| r.start == at).unwrap().1
        };
        assert_eq!(ink("default"), super::Ink::Variable);
        assert_eq!(ink("for"), super::Ink::Variable);
        assert_eq!(ink("case"), super::Ink::Keyword);
    }

    use super::*;

    fn inks(path: &str, text: &str) -> Vec<(String, Ink)> {
        let spans = highlight(path, text);
        let mut last = 0;
        for (range, _) in &spans {
            assert!(
                range.start >= last && range.end <= text.len(),
                "{range:?} in {text}"
            );
            assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
            last = range.end;
        }
        spans
            .into_iter()
            .map(|(range, ink)| (text[range].to_owned(), ink))
            .collect()
    }
    fn has(all: &[(String, Ink)], piece: &str, ink: Ink) {
        assert!(
            all.contains(&(piece.to_owned(), ink)),
            "{piece:?} {ink:?} in {all:?}"
        );
    }

    #[test]
    fn script_tells_words_names_calls_and_types_apart() {
        let all = inks(
            "index.ts",
            "import type { Effect } from \"pm\"; // é\nconst MAX = 0x1F; pm.type = go(true) as Effect;",
        );
        has(&all, "import", Ink::Keyword);
        has(&all, "from", Ink::Keyword);
        has(&all, "\"pm\"", Ink::Text);
        has(&all, "// é", Ink::Quiet);
        has(&all, "MAX", Ink::Constant);
        has(&all, "0x1F", Ink::Number);
        has(&all, "type", Ink::Variable);
        has(&all, "go", Ink::Function);
        has(&all, "true", Ink::Number);
        has(&all, "Effect", Ink::Type);
    }

    #[test]
    fn a_slash_divides_after_a_value_and_a_template_holds_code() {
        let all = inks(
            "a.ts",
            "x = a / b / c; y = /[/]x/g; `é ${f({a: 1})} z`; done",
        );
        assert!(all.iter().filter(|(_, ink)| *ink == Ink::Regex).count() == 1);
        has(&all, "/[/]x/g", Ink::Regex);
        has(&all, "f", Ink::Function);
        has(&all, " z`", Ink::Text);
        has(&all, "done", Ink::Variable);
    }

    #[test]
    fn json_css_shaders_and_markup_read_as_themselves() {
        let json = inks("manifest.json", r#"{"id": "glow", "n": 1}"#);
        has(&json, "\"id\"", Ink::Key);
        has(&json, "\"glow\"", Ink::Text);
        let css = inks("a.css", ".row a:hover { color: #fff; width: calc(1px) }");
        has(&css, ".row", Ink::Attribute);
        has(&css, "color", Ink::Property);
        has(&css, "#fff", Ink::Number);
        has(&css, "calc", Ink::Function);
        let shader = inks("glow.frag", "#version 300\nuniform vec2 size;");
        has(&shader, "#version", Ink::Keyword);
        has(&shader, "vec2", Ink::Type);
        let html = inks("a.html", "<a href=\"x\">it's</a><script>let a</script>");
        has(&html, "href", Ink::Attribute);
        has(&html, "let", Ink::Keyword);
        assert!(highlight("notes.md", "# Hi").is_empty());
    }

    /// Whatever a published file holds, unfinished or not, it colours
    /// without a panic.
    #[test]
    fn unfinished_code_never_panics() {
        for path in ["a.ts", "a.json", "a.css", "a.html", "a.frag"] {
            for text in [
                "'\\",
                "`${",
                "`\\",
                "/*",
                "/[",
                "}",
                "}}`",
                "\"é",
                "<",
                "</",
                "<a '",
                "@",
                "#",
                ".",
                "é.é",
                "1e",
                "`${`${a}`}`",
            ] {
                inks(path, text);
            }
        }
    }
}
