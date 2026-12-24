//! Node-free Svelte front end. Import resolution/runtime singleton binding remains
//! the module loader's job; this preserves the compiler output and diagnostics.
use crate::{CacheKey, CodeCache, Error, Realm, RealmKind, Result, RuntimePool, Ticket};
use serde_json::{Value, json};
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

pub const SVELTE_VERSION: &str = "5.56.10";
#[derive(Debug, Clone, Copy)]
pub enum SvelteUnit {
    Component,
    Module,
}
impl SvelteUnit {
    fn name(self) -> &'static str {
        match self {
            Self::Component => "component",
            Self::Module => "module",
        }
    }
}
#[derive(Debug, Clone)]
pub struct SvelteOutput {
    /// Raw ESM including source maps and warnings. Never executes extension code.
    pub compiled: Value,
    /// CSS acquisition matches v1.2.0's powermove:styles module contract.
    pub javascript: String,
    pub cache_hit: bool,
}
#[derive(Clone)]
pub struct SvelteCompiler {
    realm: Realm,
    cache: CodeCache,
    max_source: usize,
}
impl SvelteCompiler {
    pub fn new(pool: &RuntimePool, cache_bytes: usize, max_source: usize) -> Result<Self> {
        Ok(Self {
            realm: pool.realm(RealmKind::Compiler)?,
            cache: CodeCache::new(cache_bytes),
            max_source,
        })
    }
    /// TypeScript modules are parsed/transformed natively on the compiler owner;
    /// components use Svelte's own TypeScript support. Neither path executes source.
    pub fn compile(&self, source: &str, filename: &str, unit: SvelteUnit) -> Result<SvelteTicket> {
        if source.len() > self.max_source || filename.len() > 4096 {
            return Err(Error::Quota("Svelte source bytes"));
        }
        let identity = json!([
            filename,
            unit.name(),
            "client",
            "external",
            true,
            "oxc-0.152.0-es2022"
        ])
        .to_string();
        let key = CacheKey::new(
            SVELTE_VERSION,
            crate::vm::SVELTE.as_bytes(),
            source.as_bytes(),
            &identity,
        );
        let hit = self
            .cache
            .get(key)
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|e| Error::Host(e.to_string())));
        let pending = if hit.is_none() {
            Some(
                self.realm
                    .eval_svelte(source.into(), filename.into(), unit)?,
            )
        } else {
            None
        };
        Ok(SvelteTicket {
            pending,
            hit,
            key,
            cache: self.cache.clone(),
        })
    }
    pub fn realm(&self) -> &Realm {
        &self.realm
    }
}
pub struct SvelteTicket {
    pending: Option<Ticket<crate::Evaluation>>,
    hit: Option<Result<Value>>,
    key: CacheKey,
    cache: CodeCache,
}
impl SvelteTicket {
    fn output(&self, compiled: Value, hit: bool) -> Result<SvelteOutput> {
        if !compiled["diagnostic"].is_null() {
            return Err(Error::JavaScript(compiled["diagnostic"].to_string()));
        }
        let mut javascript = compiled["js"]["code"]
            .as_str()
            .ok_or(Error::Invalid("Missing Svelte JavaScript"))?
            .to_owned();
        if let Some(css) = compiled["css"]["code"].as_str().filter(|s| !s.is_empty()) {
            javascript.push_str(&format!(
                "\nimport {{ add as __powermoveCss }} from 'powermove:styles'; __powermoveCss({});",
                json!(css)
            ));
        }
        if !hit {
            self.cache.insert(
                self.key,
                serde_json::to_vec(&compiled).map_err(|e| Error::Host(e.to_string()))?,
            );
        }
        Ok(SvelteOutput {
            compiled,
            javascript,
            cache_hit: hit,
        })
    }
}
impl Future for SvelteTicket {
    type Output = Result<SvelteOutput>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(hit) = self.hit.take() {
            return Poll::Ready(hit.and_then(|v| self.output(v, true)));
        }
        let Some(ticket) = self.pending.as_mut() else {
            return Poll::Ready(Err(Error::Closed));
        };
        match Pin::new(ticket).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(result) => {
                self.pending = None;
                Poll::Ready(
                    result
                        .and_then(|v| {
                            serde_json::from_str(&v.value).map_err(|e| Error::Host(e.to_string()))
                        })
                        .and_then(|v| self.output(v, false)),
                )
            }
        }
    }
}

/// Runs on the compiler owner, never on the UI caller.
pub(crate) fn compile_expression(source: &str, filename: &str, unit: SvelteUnit) -> Result<String> {
    let source = if matches!(unit, SvelteUnit::Module) && filename.ends_with(".ts") {
        strip_typescript(source, filename)?
    } else {
        source.to_owned()
    };
    let options = match unit {
        SvelteUnit::Component => {
            json!({"filename":filename,"generate":"client","css":"external","runes":true})
        }
        SvelteUnit::Module => json!({"filename":filename,"generate":"client","runes":true}),
    };
    let method = match unit {
        SvelteUnit::Component => "compile",
        SvelteUnit::Module => "compileModule",
    };
    Ok(format!(
        "(()=>{{try{{return JSON.stringify(svelte.{method}({}, {options}))}}catch(e){{return JSON.stringify({{diagnostic:{{name:e.name,code:e.code,message:e.message,filename:e.filename,start:e.start,end:e.end,frame:e.frame}}}})}}}})()",
        json!(source)
    ))
}
/// One line per diagnostic, as an editor shows it: `file:line:column: message`.
/// A macro, since the diagnostic type lives in a crate this one does not name.
macro_rules! located {
    ($filename:expr, $source:expr, $diagnostics:expr) => {
        $diagnostics
            .iter()
            .map(|d| {
                let at = d
                    .labels
                    .iter()
                    .find(|l| l.primary())
                    .or(d.labels.first())
                    .map(|l| line_column($source, l.offset()))
                    .unwrap_or_default();
                let help = d
                    .help
                    .as_ref()
                    .map(|h| format!(" ({h})"))
                    .unwrap_or_default();
                format!("{}{at}: {}{help}", $filename, d.message)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
}
fn line_column(source: &str, offset: u32) -> String {
    let before = &source[..(offset as usize).min(source.len())];
    let line = before.matches('\n').count() + 1;
    let column = before[before.rfind('\n').map_or(0, |i| i + 1)..]
        .chars()
        .count()
        + 1;
    format!(":{line}:{column}")
}
/// How deep brackets may nest in one source. The deepest real code measured
/// (this repository, a set of extensions, minified bundles up to 15 MB) is 42
/// levels, and V8 stops parsing near 2,300 open parentheses.
const MAX_NESTING: usize = 1_000;
/// The longest source the native parser takes: the largest bundle an
/// extension may compile to.
const MAX_SOURCE: usize = 16 * 1024 * 1024;
/// Stack one parse gets for each byte of its source, and the least it gets.
/// The costliest text there is, a run of open brackets, takes under 4 KiB of
/// stack a byte across parse, transform and print, so no source can outgrow
/// its stack whatever it holds. The stack is address space: only the pages a
/// parse reaches are ever backed by memory.
const STACK_PER_BYTE: usize = 8192;
const STACK_FLOOR: usize = 16 * 1024 * 1024;

/// Runs one native parse of `source` where it cannot overflow a stack: on a
/// thread of its own, sized for the source. Brackets nested past
/// [`MAX_NESTING`] are refused before the parser sees the text.
pub(crate) fn parse<T: Send>(name: &str, source: &str, work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    if source.len() > MAX_SOURCE {
        return Err(Error::Quota("source bytes"));
    }
    if nesting(source) > MAX_NESTING {
        return Err(Error::JavaScript(format!(
            "{name}: code is nested more than {MAX_NESTING} levels deep"
        )));
    }
    on_parse_stack(name, source.len(), work)
}
fn on_parse_stack<T: Send>(
    name: &str,
    bytes: usize,
    work: impl FnOnce() -> Result<T> + Send,
) -> Result<T> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("pm-parse".into())
            .stack_size((bytes * STACK_PER_BYTE).max(STACK_FLOOR))
            .spawn_scoped(scope, work)
            .map_err(|e| Error::Host(format!("The parser could not start: {e}")))?
            .join()
            .unwrap_or_else(|_| Err(Error::JavaScript(format!("{name}: the parser stopped"))))
    })
}

/// Words an operand follows: a `/` after one starts a regular expression.
const OPERAND_AFTER: [&str; 14] = [
    "return",
    "typeof",
    "void",
    "delete",
    "await",
    "yield",
    "new",
    "throw",
    "case",
    "do",
    "else",
    "in",
    "of",
    "instanceof",
];
fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | 0x80..)
}
/// The bytes up to and including the `quote` that ends a string or regular
/// expression whose text starts at `rest`, when it ends on its own line.
fn closing(rest: &[u8], quote: u8) -> Option<usize> {
    let mut class = false;
    let mut i = 0;
    while let Some(&byte) = rest.get(i) {
        match byte {
            b'\n' => return None,
            b'\\' => i += 1,
            b'[' if quote == b'/' => class = true,
            b']' => class = false,
            _ if byte == quote && !class => return Some(i + 1),
            _ => (),
        }
        i += 1;
    }
    None
}
/// Skips template text from `i`: to just past the closing backtick, or to
/// just past a `${`, which is `true`.
fn template(bytes: &[u8], mut i: usize) -> (usize, bool) {
    while let Some(&byte) = bytes.get(i) {
        i += 1;
        match byte {
            b'\\' => i += 1,
            b'`' => return (i, false),
            b'$' if bytes.get(i) == Some(&b'{') => return (i + 1, true),
            _ => (),
        }
    }
    (i, false)
}
/// How deep brackets nest in `source` (a template's `${` is one). Brackets in
/// strings, templates, comments and regular expressions are text and do not
/// count.
///
/// It reads characters, not grammar, so where the two disagree (JSX text, a
/// regular expression after `)`) the count is off by the brackets there. The
/// stack a parse runs on is sized without it.
fn nesting(source: &str) -> usize {
    let mut deepest = 0;
    tokens(source, |_, depth| deepest = deepest.max(depth));
    deepest
}
/// Where a statement of `source`'s own level may end: after a `;`, a `}` or
/// a line's last token, outside every bracket.
pub(crate) fn top_level_cuts(source: &str) -> Vec<usize> {
    let bytes = source.as_bytes();
    let mut cuts = Vec::new();
    tokens(source, |end, depth| {
        let ends = matches!(bytes[end - 1], b';' | b'}')
            || bytes[end..]
                .iter()
                .find(|b| !matches!(b, b' ' | b'\t' | b'\r'))
                == Some(&b'\n');
        if depth == 0 && ends {
            cuts.push(end);
        }
    });
    cuts
}
/// Calls `each` after every token of `source` with where it ends and how
/// deep brackets nest there.
fn tokens(source: &str, mut each: impl FnMut(usize, usize)) {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    // The depth inside each open `${`: the `}` at that depth resumes its text.
    let mut templates = Vec::new();
    // Whether the last token ended a value, so that a `/` divides.
    let (mut value, mut last) = (false, 0u8);
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let rest = &bytes[i + 1..];
        i += 1;
        value = match byte {
            _ if byte.is_ascii_whitespace() => continue,
            b'/' if rest.first() == Some(&b'/') => {
                i += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
                continue;
            }
            b'/' if rest.first() == Some(&b'*') => {
                let end = rest[1..].windows(2).position(|pair| pair == b"*/");
                i += end.map_or(rest.len(), |at| at + 3);
                continue;
            }
            b'`' | b'}' if byte == b'`' || templates.last() == Some(&depth) => {
                if byte == b'}' {
                    templates.pop();
                    depth -= 1;
                }
                let (end, substitution) = template(bytes, i);
                i = end;
                if substitution {
                    depth += 1;
                    templates.push(depth);
                }
                !substitution
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                false
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                // After a block a `/` starts a regular expression.
                byte != b'}'
            }
            b'\'' | b'"' => {
                i += closing(rest, byte).unwrap_or(0);
                true
            }
            // Not the `/` of a JSX closing tag.
            b'/' if !value && last != b'<' && rest.first() != Some(&b'>') => {
                let end = closing(rest, b'/');
                i += end.unwrap_or(0);
                end.is_some()
            }
            _ if word(byte) => {
                let end = rest.iter().position(|&b| !word(b)).unwrap_or(rest.len());
                i += end;
                !OPERAND_AFTER
                    .iter()
                    .any(|w| w.as_bytes() == &bytes[i - end - 1..i])
            }
            _ => false,
        };
        last = byte;
        each(i.min(bytes.len()), depth);
    }
}
/// Runtime imports of one JavaScript module, in the order the graph must load
/// them. Type-only imports were already removed by `strip_typescript`.
pub fn module_imports(source: &str) -> Result<Vec<String>> {
    Ok(module_links(source)?.imports)
}

/// Static links in the compiled JavaScript, after erasing type-only exports.
pub struct ModuleLinks {
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub star_exports: Vec<String>,
}

pub fn module_links(source: &str) -> Result<ModuleLinks> {
    parse("compiled module", source, || links(source))
}
fn links(source: &str) -> Result<ModuleLinks> {
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
    if !parsed.diagnostics.is_empty() {
        return Err(Error::JavaScript(located!(
            "compiled module",
            source,
            &parsed.diagnostics
        )));
    }
    let mut imports: Vec<String> = parsed
        .module_record
        .requested_modules
        .keys()
        .map(|name| name.as_str().to_owned())
        .collect();
    imports.sort();
    for dynamic in &parsed.module_record.dynamic_imports {
        let request =
            &source[dynamic.module_request.start as usize..dynamic.module_request.end as usize];
        // A computed specifier stays a runtime refusal, as the frozen compiler leaves it.
        let literal = request
            .strip_prefix(['"', '\''])
            .and_then(|rest| rest.strip_suffix(['"', '\'']))
            .filter(|text| !text.contains(['\\', '"', '\'']));
        if let Some(name) = literal.filter(|name| !imports.iter().any(|i| i == name)) {
            imports.push(name.to_owned());
        }
    }
    let record = &parsed.module_record;
    Ok(ModuleLinks {
        imports,
        exports: record.exported_bindings.keys().map(|name| name.as_str().to_owned()).collect(),
        star_exports: record.star_export_entries.iter()
            .filter_map(|entry| entry.module_request.as_ref().map(|r| r.name.as_str().to_owned()))
            .collect(),
    })
}

/// TypeScript to ES2022 module text, with the native parser. No source executes.
pub fn strip_typescript(source: &str, filename: &str) -> Result<String> {
    transpile(source, filename, false).map(|(code, _)| code)
}
/// [`strip_typescript`], plus where each output position came from: sorted
/// `(output line, output column, source line)`, all zero-based, so an error
/// in the output names the line the author wrote.
pub fn strip_typescript_mapped(source: &str, filename: &str) -> Result<Transpiled> {
    transpile(source, filename, true)
}
/// Module text and its line map (see [`strip_typescript_mapped`]).
pub type Transpiled = (String, Vec<(u32, u32, u32)>);
fn transpile(source: &str, filename: &str, mapped: bool) -> Result<Transpiled> {
    parse(filename, source, || transpiled(source, filename, mapped))
}
fn transpiled(source: &str, filename: &str, mapped: bool) -> Result<Transpiled> {
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_semantic::SemanticBuilder;
    use oxc_span::SourceType;
    use oxc_transformer::{TransformOptions, Transformer};
    let allocator = Allocator::default();
    let jsx = filename.ends_with(".tsx");
    let kind = if jsx {
        SourceType::tsx()
    } else {
        SourceType::ts()
    };
    let parsed = Parser::new(&allocator, source, kind).parse();
    if !parsed.diagnostics.is_empty() {
        return Err(Error::JavaScript(located!(
            filename,
            source,
            &parsed.diagnostics
        )));
    }
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new()
        .with_excess_capacity(2.0)
        .with_enum_eval(true)
        .build(&program);
    if !semantic.diagnostics.is_empty() {
        return Err(Error::JavaScript(located!(
            filename,
            source,
            &semantic.diagnostics
        )));
    }
    let mut options =
        TransformOptions::from_target("es2022").map_err(|e| Error::JavaScript(e.to_string()))?;
    if jsx {
        // v4 surfaces: the published `powermove` JSX aliases.
        options.jsx.runtime = oxc_transformer::JsxRuntime::Automatic;
        options.jsx.import_source = Some("powermove".into());
    }
    let transformed = Transformer::new(&allocator, std::path::Path::new(filename), &options)
        .build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    if !transformed.diagnostics.is_empty() {
        return Err(Error::JavaScript(located!(
            filename,
            source,
            &transformed.diagnostics
        )));
    }
    let options = oxc_codegen::CodegenOptions {
        source_map_path: mapped.then(|| std::path::PathBuf::from(filename)),
        ..Default::default()
    };
    let built = oxc_codegen::Codegen::new()
        .with_options(options)
        .build(&program);
    let mut lines: Vec<_> = built
        .map
        .iter()
        .flat_map(|map| map.get_tokens())
        .map(|t| (t.get_dst_line(), t.get_dst_col(), t.get_src_line()))
        .collect();
    lines.sort_unstable();
    Ok((built.code, lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both(source: &str) -> [Result<()>; 2] {
        [
            strip_typescript(source, "deep.ts").map(drop),
            module_links(source).map(drop),
        ]
    }

    #[test]
    fn nesting_past_the_bound_is_refused_before_the_parser() {
        for (open, close) in [
            ("(", ")"),
            ("[", "]"),
            ("{", "}"),
            ("x=`${", "}`"),
            ("f(()=>{", "})"),
        ] {
            let source = format!("{}{}", open.repeat(200_000), close.repeat(200_000));
            for refused in both(&source) {
                let error = refused.unwrap_err().to_string();
                assert!(error.contains("nested more than"), "{open}: {error}");
            }
        }
    }

    #[test]
    fn nesting_at_the_bound_compiles() {
        let deep = |open: &str, close: &str, levels: usize| {
            format!("x={}1{};", open.repeat(levels), close.repeat(levels))
        };
        for source in [
            deep("(", ")", MAX_NESTING),
            deep("[", "]", MAX_NESTING),
            deep("{a:", "}", MAX_NESTING),
            deep("`${", "}`", MAX_NESTING),
            deep("f(()=>{return ", "})", MAX_NESTING / 2),
            deep("class{m(){return ", "}}", MAX_NESTING / 2),
            format!("{}{}", "{".repeat(MAX_NESTING), "}".repeat(MAX_NESTING)),
        ] {
            assert_eq!(nesting(&source), MAX_NESTING, "{}", &source[..24]);
            let code = strip_typescript(&source, "deep.ts").unwrap();
            module_links(&code).unwrap();
        }
    }

    /// Operators and arrows nest without a bracket, so the bound does not
    /// see them: they parse on the stack sized for their source.
    #[test]
    fn long_chains_without_brackets_parse() {
        for source in [
            format!("{}a", "a=".repeat(50_000)),
            format!("{}a", "a=>".repeat(30_000)),
            format!("{}a", "a?a:".repeat(30_000)),
            format!("{}a", "!".repeat(50_000)),
            format!("a{}", ".a".repeat(50_000)),
            format!("a{}", "+a".repeat(50_000)),
        ] {
            for parsed in both(&source) {
                parsed.unwrap_or_else(|e| panic!("{}: {e}", &source[..8]));
            }
        }
    }

    /// The bound aside, the stack alone holds a source that opens a bracket
    /// in every byte, in the forms that cost the most stack.
    #[test]
    fn no_source_outgrows_its_stack() {
        for (lead, open, name) in [
            ("", "(", "a.ts"),
            ("", "[", "a.ts"),
            ("", "{", "a.ts"),
            ("type X=", "[", "a.ts"),
            ("type X=", "(", "a.ts"),
            ("x=", "<>", "a.tsx"),
        ] {
            let source = format!("{lead}{}", open.repeat(40_000 / open.len()));
            let unclosed = on_parse_stack(name, source.len(), || {
                transpiled(&source, name, false)
                    .map(drop)
                    .and(links(&source).map(drop))
            });
            assert!(unclosed.is_err(), "{lead}{open}");
        }
    }

    #[test]
    fn brackets_in_text_are_not_nesting() {
        assert_eq!(nesting("f([{x}])"), 3);
        let text = [
            r#"const a = "((((" + '[[[[' + `{{{{ ${ f(`((${ 1 })`) } ((((`;"#,
            "// ((((",
            "/* [[[[ */",
            r#"const c = /[(]{2}\(/.test(s) ? s.replace(/\[/g, "(").split("(") : x / y / z;"#,
            "if (c) return /\\{/;",
        ]
        .join("\n");
        assert_eq!(nesting(&text), 3);
        assert_eq!(nesting(&format!("{text}\n").repeat(2_000)), 3);
        // JSX text and tags neither open a string nor hide a closing bracket.
        let jsx = "x = <div>{open && <span a={b} />}{open && <p>can't undo</p>}</div>;\n";
        assert_eq!(nesting(&jsx.repeat(2_000)), 2);
    }
}
