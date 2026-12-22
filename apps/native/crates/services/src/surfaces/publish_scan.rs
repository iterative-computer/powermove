//! What extension code uses that needs a permission: the Mac's publish check,
//! deciding as the Store's publish scan does (`packages/registry/src/scan.ts`;
//! both read the cases in `packages/registry/test/fixtures/scan-cases.json`).
//! It reads code, not comments, strings or prose: tokens, member chains through
//! aliases, destructuring and constant names, and the file's own bindings of
//! the web's names. Publish feedback only: the runtime gates every call.
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

/// The permissions code can be found to need (`assets` names no code).
const GATED: [&str; 4] = ["network", "clipboard", "project:write", "full-access"];

fn gated(name: &str) -> &'static str {
    GATED
        .into_iter()
        .find(|p| *p == name)
        .expect("a gated permission")
}

/// apiVersion 4 members by the permission their confined runtime checks
/// (`host.edit` is `ctx.host.edit`).
static V4: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let table: BTreeMap<String, Value> = serde_json::from_str(include_str!(
        "../../../../../../packages/registry/src/v4-permissions.json"
    ))
    .unwrap();
    GATED
        .into_iter()
        .flat_map(|permission| {
            let members = table[permission].as_array().cloned().unwrap_or_default();
            members
                .into_iter()
                .filter_map(move |m| Some((m.as_str()?.to_owned(), permission)))
        })
        .collect()
});
/// apiVersion 3 members: the methods the native runtime gates and the
/// aliases its API routes to them.
static V3: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let table: Value = serde_json::from_str(include_str!(
        "../../../../../../packages/registry/src/v3-permissions.json"
    ))
    .unwrap();
    let methods: Vec<(String, &'static str)> = table["methods"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(permission, list)| {
            let permission = gated(permission);
            list.as_array()
                .unwrap()
                .iter()
                .map(move |m| (m.as_str().unwrap().to_owned(), permission))
        })
        .collect();
    let mut members: HashMap<String, &'static str> = methods
        .iter()
        .filter(|(m, _)| m.contains('.'))
        .cloned()
        .collect();
    for (alias, method) in table["aliases"].as_object().unwrap() {
        let method = method.as_str().unwrap();
        members.insert(
            alias.clone(),
            methods.iter().find(|(m, _)| m == method).unwrap().1,
        );
    }
    members
});
/// The web's network and clipboard, in any apiVersion: the global names...
const WEB_GLOBALS: [&str; 4] = ["fetch", "XMLHttpRequest", "WebSocket", "EventSource"];
/// ...and their members.
fn web_member(member: &str) -> Option<&'static str> {
    match member {
        "navigator.sendBeacon" => Some("network"),
        "navigator.clipboard" => Some("clipboard"),
        _ => {
            let (root, name) = member.split_once('.')?;
            (["globalThis", "window", "self"].contains(&root) && WEB_GLOBALS.contains(&name))
                .then_some("network")
        }
    }
}
/// The web's names a file can bind for itself: a local of the same name is not the web's.
const WEB_ROOTS: [&str; 8] = [
    "fetch",
    "XMLHttpRequest",
    "WebSocket",
    "EventSource",
    "navigator",
    "globalThis",
    "window",
    "self",
];
const CONTROL_WORDS: [&str; 17] = [
    "if",
    "for",
    "while",
    "switch",
    "with",
    "return",
    "typeof",
    "await",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "in",
    "of",
    "instanceof",
    "yield",
];
/// After these words a `/` starts a regular expression, not a division.
const BEFORE_REGEX: [&str; 14] = [
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
];
const OPERATORS: &str = "=<>!+-*%&|^~?";

static SOURCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:[cm]?[jt]sx?|svelte|html?)$").unwrap());

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Name,
    Str,
    Number,
    Punct,
}
#[derive(Debug)]
struct Token {
    kind: Kind,
    text: String,
    line: u32,
}

/// The file's code with everything else blanked, so lines keep their
/// numbers: Svelte and HTML carry code in `<script>` elements, and Svelte
/// markup in `{…}` expressions.
fn code_of(path: &str, text: &str) -> String {
    static MARKUP_FILE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\.(?:svelte|html?)$").unwrap());
    static SCRIPT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)(<script\b[^>]*>)(.*?)</script\s*>").unwrap());
    static STYLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<style\b.*?</style\s*>").unwrap());
    if !MARKUP_FILE.is_match(path) {
        return text.to_owned();
    }
    let svelte = path.to_ascii_lowercase().ends_with(".svelte");
    let blank = |part: &str| -> String {
        part.chars()
            .map(|c| if c == '\n' { c } else { ' ' })
            .collect()
    };
    let markup = |part: &str| -> String {
        if !svelte {
            return blank(part);
        }
        let styled = STYLE.replace_all(part, |c: &regex::Captures| blank(&c[0]));
        let (mut out, mut depth) = (String::new(), 0u32);
        for c in styled.chars() {
            if c == '}' && depth > 0 {
                depth -= 1;
            }
            out.push(if depth > 0 || c == '\n' { c } else { ' ' });
            if c == '{' {
                depth += 1;
            }
        }
        out
    };
    let (mut out, mut last) = (String::new(), 0);
    for caps in SCRIPT.captures_iter(text) {
        let (open, body) = (caps.get(1).unwrap(), caps.get(2).unwrap());
        out += &markup(&text[last..open.end()]);
        out += body.as_str();
        last = body.end();
    }
    out + &markup(&text[last..])
}

fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}
fn name_start(c: char) -> bool {
    c == '$' || c == '_' || unicode_ident::is_xid_start(c)
}
fn name_part(c: char) -> bool {
    c == '$' || c == '\u{200c}' || c == '\u{200d}' || unicode_ident::is_xid_continue(c)
}

struct Lexer {
    code: Vec<char>,
    i: usize,
    line: u32,
    braces: i64,
    templates: Vec<i64>,
    tokens: Vec<Token>,
}
impl Lexer {
    fn at(&self, k: usize) -> Option<char> {
        self.code.get(k).copied()
    }
    fn push(&mut self, kind: Kind, text: String, line: u32) {
        self.tokens.push(Token { kind, text, line });
    }
    fn regex_allowed(&self) -> bool {
        match self.tokens.last() {
            None => true,
            Some(t) if t.kind == Kind::Name => BEFORE_REGEX.contains(&t.text.as_str()),
            Some(t) if t.kind != Kind::Punct => false,
            Some(t) => ![")", "]", "}", "<"].contains(&t.text.as_str()),
        }
    }
    /// Template text from `i` to its end or its next `${`; one string token
    /// when the template is plain text.
    fn template(&mut self, plain: bool) {
        let at = self.line;
        let mut text = String::new();
        while let Some(c) = self.at(self.i) {
            if c == '\\' {
                if let Some(next) = self.at(self.i + 1) {
                    text.push(next);
                    if next == '\n' {
                        self.line += 1;
                    }
                }
                self.i += 2;
                continue;
            }
            if c == '`' {
                self.i += 1;
                let (kind, text) = if plain {
                    (Kind::Str, text)
                } else {
                    (Kind::Punct, "`".into())
                };
                return self.push(kind, text, at);
            }
            if c == '$' && self.at(self.i + 1) == Some('{') {
                self.i += 2;
                self.templates.push(self.braces);
                return self.push(Kind::Punct, "`".into(), at);
            }
            if c == '\n' {
                self.line += 1;
            }
            text.push(c);
            self.i += 1;
        }
    }
}

/// JavaScript and TypeScript tokens, without comments, string contents (a
/// string is one token), regular expressions or template text.
fn tokenize(code: &str) -> Vec<Token> {
    let mut l = Lexer {
        code: code.chars().collect(),
        i: 0,
        line: 1,
        braces: 0,
        templates: vec![],
        tokens: vec![],
    };
    let n = l.code.len();
    while l.i < n {
        let (c, next) = (l.code[l.i], l.at(l.i + 1));
        if c == '\n' {
            l.line += 1;
            l.i += 1;
            continue;
        }
        if js_space(c) {
            l.i += 1;
            continue;
        }
        if c == '/' && next == Some('/') {
            while l.i < n && l.code[l.i] != '\n' {
                l.i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            let close =
                (l.i + 2..n.saturating_sub(1)).find(|&k| l.code[k] == '*' && l.code[k + 1] == '/');
            let stop = close.map_or(n, |k| k + 2);
            while l.i < stop {
                if l.code[l.i] == '\n' {
                    l.line += 1;
                }
                l.i += 1;
            }
            continue;
        }
        if c == '"' || c == '\'' {
            let (mut text, mut j) = (String::new(), l.i + 1);
            while j < n && l.code[j] != c && l.code[j] != '\n' {
                if l.code[j] == '\\' {
                    j += 1;
                    if l.at(j) == Some('\n') {
                        l.line += 1;
                    }
                }
                if let Some(ch) = l.at(j) {
                    text.push(ch);
                }
                j += 1;
            }
            l.push(Kind::Str, text, l.line);
            l.i = j + 1;
            continue;
        }
        if c == '`' {
            l.i += 1;
            l.template(true);
            continue;
        }
        if c == '}' && l.templates.last() == Some(&l.braces) {
            l.templates.pop();
            l.i += 1;
            l.template(false);
            continue;
        }
        if c == '/' && l.regex_allowed() {
            let (mut j, mut class) = (l.i + 1, false);
            while j < n && l.code[j] != '\n' {
                match l.code[j] {
                    '\\' => {
                        j += 2;
                        continue;
                    }
                    '[' => class = true,
                    ']' => class = false,
                    '/' if !class => break,
                    _ => {}
                }
                j += 1;
            }
            // A `/` with no closing one on its line is a division after all.
            if l.at(j) == Some('/') {
                l.i = j + 1;
                while l.i < n && name_part(l.code[l.i]) {
                    l.i += 1;
                }
                l.push(Kind::Punct, "/re/".into(), l.line);
                continue;
            }
        }
        if name_start(c) || c == '\\' {
            let mut j = l.i + 1;
            while j < n && name_part(l.code[j]) {
                j += 1;
            }
            let text = l.code[l.i..j].iter().collect();
            l.push(Kind::Name, text, l.line);
            l.i = j;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && next.is_some_and(|d| d.is_ascii_digit())) {
            let mut j = l.i + 1;
            while j < n
                && (l.code[j].is_ascii_alphanumeric() || l.code[j] == '_' || l.code[j] == '.')
            {
                j += 1;
            }
            let text = l.code[l.i..j].iter().collect();
            l.push(Kind::Number, text, l.line);
            l.i = j;
            continue;
        }
        if c == '?' && next == Some('.') && !l.at(l.i + 2).is_some_and(|d| d.is_ascii_digit()) {
            l.push(Kind::Punct, "?.".into(), l.line);
            l.i += 2;
            continue;
        }
        if c == '.' && next == Some('.') && l.at(l.i + 2) == Some('.') {
            l.push(Kind::Punct, "...".into(), l.line);
            l.i += 3;
            continue;
        }
        if OPERATORS.contains(c) {
            let mut j = l.i + 1;
            while j < n
                && OPERATORS.contains(l.code[j])
                && !(l.code[j] == '?' && l.at(j + 1) == Some('.'))
            {
                j += 1;
            }
            let text = l.code[l.i..j].iter().collect();
            l.push(Kind::Punct, text, l.line);
            l.i = j;
            continue;
        }
        if c == '{' {
            l.braces += 1;
        }
        if c == '}' {
            l.braces -= 1;
        }
        l.push(Kind::Punct, c.to_string(), l.line);
        l.i += 1;
    }
    l.tokens
}

fn text_at(tokens: &[Token], index: usize) -> Option<&str> {
    tokens.get(index).map(|t| t.text.as_str())
}
fn before(tokens: &[Token], index: usize) -> Option<&str> {
    index.checked_sub(1).and_then(|k| text_at(tokens, k))
}
fn is_member(tokens: &[Token], index: usize) -> bool {
    matches!(text_at(tokens, index), Some(".") | Some("?."))
}
fn is_open(text: Option<&str>) -> bool {
    matches!(text, Some("(") | Some("[") | Some("{"))
}
fn is_close(text: Option<&str>) -> bool {
    matches!(text, Some(")") | Some("]") | Some("}"))
}

/// Each `{` with its `}`, and for each token the innermost `{` around it.
fn blocks(tokens: &[Token]) -> (HashMap<usize, usize>, Vec<Option<usize>>) {
    let (mut closing, mut open, mut enclosing) = (HashMap::new(), Vec::new(), Vec::new());
    for (index, token) in tokens.iter().enumerate() {
        if token.text == "}" {
            if let Some(start) = open.pop() {
                closing.insert(start, index);
            }
        }
        enclosing.push(open.last().copied());
        if token.text == "{" {
            open.push(index);
        }
    }
    (closing, enclosing)
}

#[derive(Clone, Copy)]
struct Scope {
    from: usize,
    to: usize,
}

/// The tokens that name one of the web's names where the file binds that
/// name itself, so they are its own: a `function`, `class`, `const`, `let` or
/// `var` (destructured too) in the block that holds it, an import in the
/// whole file, and a parameter in its function's body. A method named like
/// one (`fetch() {}`) is a definition, not a use.
fn local_web_names(
    tokens: &[Token],
    closing: &HashMap<usize, usize>,
    enclosing: &[Option<usize>],
) -> HashSet<usize> {
    let n = tokens.len();
    // Each binding of a web name: the token that binds it, and where it holds.
    let mut scopes: Vec<(usize, Scope)> = Vec::new();
    let mut own = HashSet::new();
    let block = |index: usize| match enclosing[index] {
        None => Scope { from: 0, to: n },
        Some(open) => Scope {
            from: open,
            to: closing.get(&open).copied().unwrap_or(n),
        },
    };
    let matching = |open: usize| {
        let mut depth = 0i64;
        for index in open..n {
            if is_open(text_at(tokens, index)) {
                depth += 1;
            } else if is_close(text_at(tokens, index)) {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
        }
        n
    };
    let bind = |index: usize, scope: Scope, scopes: &mut Vec<(usize, Scope)>| {
        if WEB_ROOTS.contains(&tokens[index].text.as_str()) {
            scopes.push((index, scope));
        }
    };
    // The names a destructuring pattern binds (`{ a, b: c, d = e }` binds a, c and d).
    let pattern = |open: usize, scope: Scope, scopes: &mut Vec<(usize, Scope)>| {
        let close = matching(open);
        for index in open + 1..close {
            if tokens[index].kind != Kind::Name {
                continue;
            }
            let (b, a) = (before(tokens, index), text_at(tokens, index + 1));
            if matches!(b, Some("{" | "[" | "," | ":" | "..."))
                && matches!(a, Some("," | "}" | "]" | "="))
            {
                bind(index, scope, scopes);
            }
        }
        close
    };
    let body = |start: usize| {
        if text_at(tokens, start) == Some("{") {
            return Scope {
                from: start,
                to: closing.get(&start).copied().unwrap_or(n),
            };
        }
        let (mut depth, mut index) = (0i64, start);
        while index < n {
            let text = text_at(tokens, index);
            if is_open(text) {
                depth += 1;
            } else if is_close(text) {
                depth -= 1;
                if depth < 0 {
                    break;
                }
            } else if depth == 0 && matches!(text, Some("," | ";")) {
                break;
            }
            index += 1;
        }
        Scope {
            from: start,
            to: index,
        }
    };
    let member = |index: usize| index.checked_sub(1).is_some_and(|k| is_member(tokens, k));
    let mut index = 0;
    while index < n {
        let (token, next) = (&tokens[index], tokens.get(index + 1));
        let next_text = next.map(|t| t.text.as_str());
        if (token.kind != Kind::Name && token.text != "(")
            || (token.kind == Kind::Name && member(index))
        {
            index += 1;
            continue;
        }
        match token.text.as_str() {
            "const" | "let" | "var" => {
                if next.is_some_and(|t| t.kind == Kind::Name) {
                    bind(index + 1, block(index), &mut scopes);
                } else if matches!(next_text, Some("{" | "[")) {
                    pattern(index + 1, block(index), &mut scopes);
                }
            }
            "function" | "class" if next.is_some_and(|t| t.kind == Kind::Name) => {
                bind(index + 1, block(index), &mut scopes)
            }
            "import" if !matches!(next_text, Some("(" | ".")) => {
                let mut at = index + 1;
                while at < n && tokens[at].kind != Kind::Str && tokens[at].text != ";" {
                    let name = &tokens[at];
                    if name.kind == Kind::Name
                        && name.text != "from"
                        && matches!(text_at(tokens, at + 1), Some("," | "}" | "from"))
                    {
                        bind(at, Scope { from: 0, to: n }, &mut scopes);
                    }
                    if name.text == "from" {
                        break;
                    }
                    at += 1;
                }
            }
            _ if token.kind == Kind::Name && next_text == Some("=>") => bind(
                index,
                Scope {
                    from: index,
                    to: body(index + 2).to,
                },
                &mut scopes,
            ),
            "(" => {
                let close = matching(index);
                let after = text_at(tokens, close + 1);
                let prior = index.checked_sub(1).map(|k| &tokens[k]);
                let function = prior.is_some_and(|t| t.text == "function")
                    || (prior.is_some_and(|t| t.kind == Kind::Name)
                        && index >= 2
                        && tokens[index - 2].text == "function");
                // A method, or a `catch` clause: a name, then a parameter list, then a block.
                let method = prior.is_some_and(|t| {
                    t.kind == Kind::Name && !CONTROL_WORDS.contains(&t.text.as_str())
                }) && !function
                    && after == Some("{")
                    && !member(index - 1);
                let inner = if after == Some("=>") {
                    Some(body(close + 2))
                } else if function || method {
                    let mut start = close + 1;
                    while start < n && tokens[start].text != "{" {
                        start += 1;
                    }
                    Some(body(start))
                } else {
                    None
                };
                if let Some(inner) = inner {
                    // The parameters, bound there and in the body: a name before a
                    // `,`, `)`, `=`, `:` or `?` at the top, and every pattern.
                    let scope = Scope {
                        from: index,
                        to: inner.to,
                    };
                    let (mut at, mut skipping) = (index + 1, false);
                    while at < close {
                        let t = &tokens[at];
                        if t.text == "," {
                            skipping = false;
                        } else if skipping {
                            if is_open(Some(&t.text)) {
                                at = matching(at);
                            }
                        } else if t.text == ":" || t.text == "=" {
                            skipping = true;
                        } else if t.text == "{" || t.text == "[" {
                            at = pattern(at, scope, &mut scopes);
                        } else if t.kind == Kind::Name
                            && matches!(
                                text_at(tokens, at + 1).unwrap_or(")"),
                                "," | ")" | "=" | ":" | "?"
                            )
                        {
                            bind(at, scope, &mut scopes);
                        }
                        at += 1;
                    }
                    if method && WEB_ROOTS.contains(&tokens[index - 1].text.as_str()) {
                        own.insert(index - 1);
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == Kind::Name
            && WEB_ROOTS.contains(&token.text.as_str())
            && !member(index)
            && scopes
                .iter()
                .any(|(at, s)| tokens[*at].text == token.text && s.from <= index && index <= s.to)
        {
            own.insert(index);
        }
    }
    own
}

/// Member uses of a tokenized file, as `object.member` pairs with their lines
/// (scan.ts `memberUses`): `ctx.host.edit`, `ctx?.host?.edit`,
/// `ctx['host']['edit']`, `ctx.host['ed' + 'it']` and a chain split over
/// lines all use `host.edit`; aliases, `const` text and destructuring are
/// followed; a web name the file binds itself (`own`) is not the web's.
fn member_uses(
    tokens: &[Token],
    closing: &HashMap<usize, usize>,
    own: &HashSet<usize>,
) -> Vec<(String, u32)> {
    struct Walk<'a> {
        tokens: &'a [Token],
        own: &'a HashSet<usize>,
        aliases: HashMap<String, String>,
        constants: HashMap<String, String>,
        uses: Vec<(String, u32)>,
    }
    impl Walk<'_> {
        fn resolve(&self, name: &str) -> String {
            let mut name = name.to_owned();
            for _ in 0..8 {
                match self.aliases.get(&name) {
                    Some(next) => name = next.clone(),
                    None => break,
                }
            }
            name
        }
        /// A chain's first name: the web's own names stand for themselves, or
        /// for nothing where the file binds them.
        fn root(&self, index: usize) -> String {
            let name = &self.tokens[index].text;
            if self.own.contains(&index) {
                format!("#{name}")
            } else if WEB_ROOTS.contains(&name.as_str()) {
                name.clone()
            } else {
                self.resolve(name)
            }
        }
        /// Constant text from `start`: strings and constants joined by `+`.
        fn text(&self, start: usize) -> Option<(String, usize)> {
            let (mut value, mut index) = (String::new(), start);
            loop {
                let token = self.tokens.get(index)?;
                match token.kind {
                    Kind::Str => value += &token.text,
                    Kind::Name => value += self.constants.get(&token.text)?,
                    _ => return None,
                }
                index += 1;
                if text_at(self.tokens, index) != Some("+") {
                    return Some((value, index));
                }
                index += 1;
            }
        }
        /// A member named in brackets at `open` by constant text: its name,
        /// line and the index after its `]`.
        fn bracket(&self, open: usize) -> Option<(String, u32, usize)> {
            if text_at(self.tokens, open) != Some("[") {
                return None;
            }
            let (name, index) = self.text(open + 1)?;
            (text_at(self.tokens, index) == Some("]"))
                .then(|| (name, self.tokens[open + 1].line, index + 1))
        }
        /// The chain starting at `start`: its last segment, and the index after it.
        fn chain(&self, start: usize) -> (Option<String>, usize) {
            let mut index = start;
            if self.tokens.get(index).map(|t| t.kind) != Some(Kind::Name) {
                return (None, index);
            }
            let mut last = self.root(index);
            index += 1;
            loop {
                if is_member(self.tokens, index)
                    && self
                        .tokens
                        .get(index + 1)
                        .is_some_and(|t| t.kind == Kind::Name)
                {
                    last = self.tokens[index + 1].text.clone();
                    index += 2;
                    continue;
                }
                let open = if text_at(self.tokens, index) == Some("?.") {
                    index + 1
                } else {
                    index
                };
                if let Some((name, _, after)) = self.bracket(open) {
                    last = name;
                    index = after;
                    continue;
                }
                return (Some(last), index);
            }
        }
        /// From `index` to the next `,` or `}` of the current pattern.
        fn skip(&self, mut index: usize) -> usize {
            let mut depth = 0i64;
            while index < self.tokens.len() {
                let text = self.tokens[index].text.as_str();
                if depth == 0 && (text == "}" || text == ",") {
                    return if text == "," { index + 1 } else { index };
                }
                if matches!(text, "{" | "[" | "(") {
                    depth += 1;
                }
                if matches!(text, "}" | "]" | ")") {
                    depth -= 1;
                }
                index += 1;
            }
            index
        }
        /// The object pattern opening at `open`, whose object is `parent` when
        /// known; returns the index after its `}`.
        fn pattern(&mut self, open: usize, parent: Option<&str>, record: bool) -> usize {
            let mut index = open + 1;
            while index < self.tokens.len() && self.tokens[index].text != "}" {
                let key = &self.tokens[index];
                if key.text == "..." || (key.kind != Kind::Name && key.kind != Kind::Str) {
                    index = self.skip(index);
                    continue;
                }
                let (name, line) = (key.text.clone(), key.line);
                if let (Some(parent), true) = (parent, record) {
                    self.uses.push((format!("{parent}.{name}"), line));
                }
                index += 1;
                if text_at(self.tokens, index) == Some(":") {
                    match self.tokens.get(index + 1) {
                        Some(value) if value.text == "{" => {
                            index = self.pattern(index + 1, Some(&name), record)
                        }
                        Some(value) if value.kind == Kind::Name => {
                            self.aliases.insert(value.text.clone(), name);
                            index += 2;
                        }
                        _ => {}
                    }
                }
                index = self.skip(index);
            }
            index + 1
        }
        /// A chain ends its expression at a separator or a line break.
        fn ends(&self, index: usize) -> bool {
            match self.tokens.get(index) {
                None => true,
                Some(t) => {
                    matches!(t.text.as_str(), ";" | "," | ")" | "}" | "]")
                        || t.line > self.tokens[index - 1].line
                }
            }
        }
    }
    let mut w = Walk {
        tokens,
        own,
        aliases: HashMap::new(),
        constants: HashMap::new(),
        uses: Vec::new(),
    };
    // Bindings first, so a use before its binding (a hoisted function) still resolves.
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == Kind::Name
            && text_at(tokens, index + 1) == Some("=")
            && !(index > 0 && is_member(tokens, index - 1))
        {
            if before(tokens, index) == Some("const") {
                if let Some((value, end)) = w.text(index + 2) {
                    if w.ends(end) {
                        w.constants.insert(token.text.clone(), value);
                        continue;
                    }
                }
            }
            let (last, end) = w.chain(index + 2);
            if let Some(last) = last {
                if last != token.text && w.ends(end) {
                    w.aliases.insert(token.text.clone(), last);
                }
            }
        } else if token.text == "{" {
            let close = closing.get(&index).copied().unwrap_or(tokens.len());
            let assigned = text_at(tokens, close + 1) == Some("=");
            let parent = if assigned { w.chain(close + 2).0 } else { None };
            w.pattern(index, parent.as_deref(), assigned);
        }
    }
    let mut segment: Option<String> = None;
    let mut index = 0;
    while index < tokens.len() {
        let (token, next) = (&tokens[index], tokens.get(index + 1));
        if token.kind == Kind::Name {
            segment = Some(w.root(index));
            index += 1;
            continue;
        }
        if is_member(tokens, index) && next.is_some_and(|t| t.kind == Kind::Name) {
            let next = next.unwrap();
            if let Some(segment) = &segment {
                w.uses.push((format!("{segment}.{}", next.text), next.line));
            }
            segment = Some(next.text.clone());
            index += 2;
            continue;
        }
        if let Some(current) = &segment {
            let open = if token.text == "?." { index + 1 } else { index };
            if let Some((name, line, after)) = w.bracket(open) {
                w.uses.push((format!("{current}.{name}"), line));
                segment = Some(name);
                index = after;
                continue;
            }
        }
        // A TypeScript non-null assertion keeps the chain going.
        if token.text == "!"
            && segment.is_some()
            && (is_member(tokens, index + 1) || text_at(tokens, index + 1) == Some("["))
        {
            index += 1;
            continue;
        }
        segment = None;
        index += 1;
    }
    w.uses
}

/// What a file's code uses that needs a permission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    pub path: String,
    pub line: u32,
    pub permission: &'static str,
    /// The name the code uses: `fetch`, `host.edit`.
    pub name: String,
}

fn scanned(path: &str, text: &str) -> bool {
    SOURCE.is_match(path) && !text.chars().take(8192).any(|c| c == '\0')
}

/// What the code uses that needs a permission (scan.ts `scanCapabilities`):
/// the web's network and clipboard, and the members the runtime of
/// `api_version` gates; by file, then line, then permission.
pub fn capabilities(files: &[(String, String)], api_version: u64) -> Vec<Capability> {
    let members = if api_version >= 4 { &*V4 } else { &*V3 };
    let mut out = Vec::new();
    for (path, text) in files.iter().filter(|(path, text)| scanned(path, text)) {
        let tokens = tokenize(&code_of(path, text));
        let (closing, enclosing) = blocks(&tokens);
        let own = local_web_names(&tokens, &closing, &enclosing);
        let mut found: BTreeMap<u32, Vec<(&'static str, String)>> = BTreeMap::new();
        let mut add = |line: u32, permission: Option<&'static str>, name: &str| {
            if let Some(permission) = permission {
                let entry = found.entry(line).or_default();
                if !entry.iter().any(|(p, _)| *p == permission) {
                    entry.push((permission, name.to_owned()));
                }
            }
        };
        for (index, token) in tokens.iter().enumerate() {
            // A global by name, called or passed on; not a member of something
            // else, nor an object key.
            if token.kind == Kind::Name
                && !(index > 0 && is_member(&tokens, index - 1))
                && text_at(&tokens, index + 1) != Some(":")
                && !own.contains(&index)
                && WEB_GLOBALS.contains(&token.text.as_str())
            {
                add(token.line, Some("network"), &token.text);
            }
        }
        for (member, line) in member_uses(&tokens, &closing, &own) {
            add(
                line,
                web_member(&member).or_else(|| members.get(&member).copied()),
                &member,
            );
        }
        for (line, permissions) in found {
            for permission in GATED {
                if let Some((_, name)) = permissions.iter().find(|(p, _)| *p == permission) {
                    out.push(Capability {
                        path: path.clone(),
                        line,
                        permission,
                        name: name.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Imports made at run time (`import(…)`), one per line (scan.ts
/// `scanDynamicImports`): what they load is out of the scan's reach, so they
/// are named apart, as publish feedback, not as a capability.
pub fn dynamic_imports(files: &[(String, String)]) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    for (path, text) in files.iter().filter(|(path, text)| scanned(path, text)) {
        let tokens = tokenize(&code_of(path, text));
        for (index, token) in tokens.iter().enumerate() {
            if token.text == "import"
                && text_at(&tokens, index + 1) == Some("(")
                && !(index > 0 && is_member(&tokens, index - 1))
                && out.last() != Some(&(path.clone(), token.line))
            {
                out.push((path.clone(), token.line));
            }
        }
    }
    out
}

/// Code that needs a permission the manifest doesn't declare: (path, line,
/// permission, sentence). Below apiVersion 3 a manifest declares none.
pub fn permission_findings(
    files: &[(String, String)],
    manifest: &Value,
) -> Vec<(String, u32, &'static str, String)> {
    let api = manifest["apiVersion"].as_u64().unwrap_or(1);
    let declared: Vec<&str> = if api < 3 {
        Vec::new()
    } else {
        manifest["permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect()
    };
    let hint = |permission: &str| {
        let list = format!("`permissions: [\"{permission}\"]`");
        if api < 3 {
            format!("Set `apiVersion: 3` and add {list} to manifest.json.")
        } else {
            format!("Add {list} to manifest.json.")
        }
    };
    capabilities(files, api)
        .into_iter()
        .filter(|c| !declared.contains(&c.permission))
        .map(|c| {
            let sentence = format!(
                "Uses {} at {}:{} but doesn't declare the {} permission. {}",
                c.name,
                c.path,
                c.line,
                c.permission,
                hint(c.permission)
            );
            (c.path, c.line, c.permission, sentence)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases the Store's scan (scan.ts, test/scan.test.ts) reads too.
    #[test]
    fn the_mac_and_the_store_scan_the_shared_cases_alike() {
        let doc: Value = serde_json::from_str(include_str!(
            "../../../../../../packages/registry/test/fixtures/scan-cases.json"
        ))
        .unwrap();
        let strings = |v: &Value| -> Vec<String> {
            v.as_array()
                .into_iter()
                .flatten()
                .map(|s| s.as_str().unwrap().to_owned())
                .collect()
        };
        for case in doc["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let files: Vec<(String, String)> = case["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    (
                        f["path"].as_str().unwrap().to_owned(),
                        strings(&f["lines"]).join("\n"),
                    )
                })
                .collect();
            let found: Vec<String> = capabilities(&files, case["apiVersion"].as_u64().unwrap())
                .into_iter()
                .map(|c| format!("{}:{} {}", c.path, c.line, c.permission))
                .collect();
            assert_eq!((name, found), (name, strings(&case["capabilities"])));
            let imports: Vec<String> = dynamic_imports(&files)
                .into_iter()
                .map(|(path, line)| format!("{path}:{line}"))
                .collect();
            assert_eq!((name, imports), (name, strings(&case["dynamicImports"])));
        }
    }

    #[test]
    fn findings_name_what_the_code_uses_and_how_to_declare_it() {
        let files = vec![(
            "index.ts".to_owned(),
            "await fetch(url)\nnavigator.clipboard.writeText(x)\npm?.project?.apply(cmds)"
                .to_owned(),
        )];
        let findings = permission_findings(
            &files,
            &serde_json::json!({"apiVersion":3,"permissions":["clipboard"]}),
        );
        let named: Vec<_> = findings.iter().map(|f| (f.1, f.2)).collect();
        assert_eq!(named, [(1, "network"), (3, "project:write")]);
        assert_eq!(
            findings[1].3,
            "Uses project.apply at index.ts:3 but doesn't declare the project:write permission. Add `permissions: [\"project:write\"]` to manifest.json."
        );
        // A legacy manifest declares nothing, so even a listed permission counts.
        let legacy = permission_findings(
            &files,
            &serde_json::json!({"apiVersion":1,"permissions":["clipboard"]}),
        );
        assert_eq!(legacy.len(), 3);
        assert!(
            legacy[0].3.starts_with("Uses fetch at index.ts:1")
                && legacy[0].3.ends_with(
                    "Set `apiVersion: 3` and add `permissions: [\"network\"]` to manifest.json."
                )
        );
    }
}
