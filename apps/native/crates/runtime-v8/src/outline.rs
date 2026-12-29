//! The named parts of a TypeScript or TSX file and where each one is, so an
//! agent can read and change one function of a panel instead of all of it.
use oxc_ast::ast::{
    BindingPattern, Class, Declaration, ExportDefaultDeclarationKind, Expression, Function, JSXAttributeItem,
    JSXElement, MethodDefinition, Statement, VariableDeclarator,
};
use oxc_ast_visit::{Visit, walk};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::scope::ScopeFlags;

/// A top-level declaration, or a named piece inside a long one: a function, a
/// value, or an element (`<Header>`, `<div search>`).
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// `Panel`, `Panel.rename`, `Panel.<div search>`.
    pub name: String,
    /// What it is, on one line: `Panel({ session })`, `const rows`, `interface Row`.
    pub head: String,
    /// Bytes, without the comment above it.
    pub start: usize,
    pub end: usize,
    /// Where the comment directly above it starts (`start` without one).
    pub comment: usize,
    pub depth: usize,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    /// In source order, each before the parts inside it.
    pub parts: Vec<Part>,
    /// Where the imports end: the byte after the last one's line.
    pub imports_end: usize,
    /// What does not parse: `line 12: Expected a semicolon`.
    pub problems: Vec<String>,
}

/// Inner parts are named only from this many lines on.
const INNER_VALUE: usize = 3;
const INNER_ELEMENT: usize = 6;

/// `path` says how to read it: `.tsx` with elements, `.ts` without.
pub fn outline(source: &str, path: &str) -> Outline {
    let kind = SourceType::from_path(path).unwrap_or_else(|_| SourceType::tsx());
    let allocator = oxc_allocator::Allocator::default();
    let parsed = oxc_parser::Parser::new(&allocator, source, kind).parse();
    let problems = parsed
        .diagnostics
        .iter()
        .take(5)
        .map(|problem| {
            let at = problem.labels.iter().next().map_or(0, |label| label.offset() as usize);
            format!("line {}: {}", line_of(source, at), problem.message)
        })
        .collect();
    let mut out = Outline { problems, ..Outline::default() };
    let mut found = Vec::new();
    for statement in &parsed.program.body {
        if matches!(statement, Statement::ImportDeclaration(_)) {
            let end = statement.span().end as usize;
            out.imports_end = source[end..].find('\n').map_or(source.len(), |n| end + n + 1);
            continue;
        }
        top(source, statement, &mut found);
    }
    for (name, head, span, inner) in found {
        let (start, end) = (span.start as usize, span.end as usize);
        let name = unique(&out.parts, name);
        out.parts.push(Part { head, start, end, comment: comment(source, start), depth: 0, name: name.clone() });
        // Containment gives the tree: a piece belongs to the nearest one around it.
        let mut around: Vec<(usize, String)> = vec![(end, name)];
        for (piece, head, span) in inner {
            let (start, end) = (span.start as usize, span.end as usize);
            while around.len() > 1 && around.last().is_some_and(|(until, _)| *until < end) {
                around.pop();
            }
            let owner = around.last().map(|(_, name)| name.clone()).unwrap_or_default();
            let name = unique(&out.parts, format!("{owner}.{piece}"));
            let depth = around.len();
            out.parts.push(Part { head, start, end, comment: comment(source, start), depth, name: name.clone() });
            around.push((end, name));
        }
    }
    out
}
pub(crate) fn line_of(source: &str, at: usize) -> usize {
    source.as_bytes()[..at.min(source.len())].iter().filter(|b| **b == b'\n').count() + 1
}
fn unique(parts: &[Part], name: String) -> String {
    if !parts.iter().any(|part| part.name == name) {
        return name;
    }
    (2..)
        .map(|n| format!("{name}#{n}"))
        .find(|name| !parts.iter().any(|part| part.name == *name))
        .unwrap_or(name)
}
/// The start of the comment that ends on the line above `start`.
fn comment(source: &str, start: usize) -> usize {
    let mut from = start;
    let line = |at: usize| source[..at].rfind('\n').map_or(0, |n| n + 1);
    // Something else stands before it on its line.
    if !source[line(start)..start].trim().is_empty() {
        return start;
    }
    let mut at = line(start);
    let mut block = false;
    while at > 0 {
        let above = line(at - 1);
        let text = source[above..at].trim();
        if !block && text.ends_with("*/") {
            block = !text.starts_with("/*");
        } else if block {
            block = !text.starts_with("/*");
        } else if !text.starts_with("//") {
            break;
        }
        at = above;
        if !block {
            from = at;
        }
    }
    from
}

type Inner = (String, String, Span);
type Top = (String, String, Span, Vec<Inner>);

fn top(source: &str, statement: &Statement, out: &mut Vec<Top>) {
    let span = statement.span();
    let inner = |run: &dyn Fn(&mut Pieces)| {
        let mut pieces = Pieces { source, found: Vec::new() };
        run(&mut pieces);
        pieces.found
    };
    let mut declared = |declaration: &Declaration| match declaration {
        Declaration::FunctionDeclaration(f) => {
            let name = f.id.as_ref().map_or("default", |id| id.name.as_str()).to_owned();
            let head = signature(source, &name, f);
            out.push((name, head, span, inner(&|p| walk::walk_function(p, f, ScopeFlags::empty()))));
        }
        Declaration::ClassDeclaration(class) => out.push(class_part(source, class, span)),
        Declaration::VariableDeclaration(variables) => {
            let one = variables.declarations.len() == 1;
            for variable in &variables.declarations {
                let name = named(source, &variable.id);
                let head = value_head(source, &name, variable.init.as_ref());
                let whole = if one { span } else { variable.span };
                out.push((name, head, whole, inner(&|p| walk::walk_variable_declarator(p, variable))));
            }
        }
        other => {
            let text = &source[other.span().start as usize..other.span().end as usize];
            let head = squeeze(text.split(['{', '=', '<']).next().unwrap_or(text), 60);
            let name = head.rsplit(' ').next().unwrap_or(&head).to_owned();
            out.push((name, head, span, Vec::new()));
        }
    };
    if let Some(declaration) = statement.as_declaration() {
        return declared(declaration);
    }
    match statement {
        Statement::ExportDeclaration(export) => declared(&export.declaration),
        Statement::ExportNamedDeclaration(_) => {
            out.push(("export".into(), squeeze(slice(source, span), 80), span, Vec::new()))
        }
        Statement::ExportDefaultDeclaration(export) => match &export.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                let name = f.id.as_ref().map_or("default", |id| id.name.as_str()).to_owned();
                let head = signature(source, &name, f);
                out.push((name, head, span, inner(&|p| walk::walk_function(p, f, ScopeFlags::empty()))));
            }
            _ => out.push(("default".into(), "export default".into(), span, Vec::new())),
        },
        Statement::EmptyStatement(_) => {}
        _ => {
            let head = squeeze(slice(source, span), 60);
            out.push((squeeze(slice(source, span), 24), head, span, inner(&|p| walk::walk_statement(p, statement))));
        }
    }
}
fn class_part(source: &str, class: &Class, span: Span) -> Top {
    let name = class.id.as_ref().map_or("default", |id| id.name.as_str()).to_owned();
    let mut pieces = Pieces { source, found: Vec::new() };
    walk::walk_class(&mut pieces, class);
    (name.clone(), format!("class {name}"), span, pieces.found)
}
fn slice(source: &str, span: Span) -> &str {
    &source[span.start as usize..span.end as usize]
}
fn squeeze(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}
fn named(source: &str, pattern: &BindingPattern) -> String {
    squeeze(slice(source, pattern.span()), 40)
}
fn signature(source: &str, name: &str, f: &Function) -> String {
    format!("{name}{}", squeeze(&params(slice(source, f.params.span)), 70))
}
/// Destructured props read as their names: the type beside them is left out.
fn params(text: &str) -> String {
    match (text.starts_with("({"), text.find("}:")) {
        (true, Some(end)) => format!("{} }})", text[..end].trim_end().trim_end_matches(',')),
        _ => text.to_owned(),
    }
}
fn value_head(source: &str, name: &str, value: Option<&Expression>) -> String {
    match value.map(Expression::without_parentheses) {
        Some(Expression::ArrowFunctionExpression(f)) => {
            format!("{name}{}", squeeze(&params(slice(source, f.params.span)), 70))
        }
        Some(Expression::FunctionExpression(f)) => signature(source, name, f),
        _ => format!("const {name}"),
    }
}
/// The named pieces inside one declaration.
struct Pieces<'s> {
    source: &'s str,
    found: Vec<Inner>,
}
impl Pieces<'_> {
    fn lines(&self, span: Span) -> usize {
        slice(self.source, span).matches('\n').count() + 1
    }
}
impl<'a> Visit<'a> for Pieces<'_> {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if self.lines(it.span) >= INNER_VALUE {
            let name = named(self.source, &it.id);
            self.found.push((name.clone(), value_head(self.source, &name, it.init.as_ref()), it.span));
        }
        walk::walk_variable_declarator(self, it);
    }
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        if let Some(id) = it.id.as_ref().filter(|_| self.lines(it.span) >= INNER_VALUE) {
            self.found.push((id.name.to_string(), signature(self.source, &id.name, it), it.span));
        }
        walk::walk_function(self, it, flags);
    }
    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        let name = slice(self.source, it.key.span()).to_owned();
        self.found.push((name.clone(), signature(self.source, &name, &it.value), it.span));
        walk::walk_method_definition(self, it);
    }
    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        if self.lines(it.span) >= INNER_ELEMENT {
            let tag = slice(self.source, it.opening_element.name.span());
            let label = ["id", "label", "data-pm-slot", "data-pm-variant"].iter().find_map(|wanted| {
                it.opening_element.attributes.iter().find_map(|attribute| {
                    let JSXAttributeItem::Attribute(attribute) = attribute else {
                        return None;
                    };
                    (slice(self.source, attribute.name.span()) == *wanted)
                        .then(|| attribute.value.as_ref())
                        .flatten()
                        .map(|value| slice(self.source, value.span()))
                        .filter(|text| text.len() <= 40 && !text.contains('\n'))
                        .map(|text| text.trim_matches(['"', '{', '}', '`']).to_owned())
                })
            });
            // A plain unnamed box says nothing; its own pieces still count.
            let name = match label {
                Some(label) => Some(format!("<{tag} {label}>")),
                None => tag.starts_with(|c: char| c.is_ascii_uppercase()).then(|| format!("<{tag}>")),
            };
            if let Some(name) = name {
                self.found.push((name.clone(), name, it.span));
            }
        }
        walk::walk_jsx_element(self, it);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: &str = r#"import { h } from "powermove/runtime";
import { x } from "./x";

const GAP = 8;
/** One row.
 * Two lines. */
export function Row({ name, on }: { name: string; on: boolean }) {
  return <text>{name}</text>;
}
// The panel.
export const view = () => {
  const rename = (id: string) => {
    if (!id) return;
    run(id);
  };
  return (
    <div>
      <div id="search" label="Search">
        <input
          label="q"
        />
        <text>hi</text>
      </div>
    </div>
  );
};
interface Item<T> { id: T }
"#;
    fn part<'a>(outline: &'a Outline, name: &str) -> &'a Part {
        outline.parts.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("{name}: {outline:#?}"))
    }

    #[test]
    fn a_panels_parts_are_named_with_their_comments_and_inner_pieces() {
        let found = outline(PANEL, "index.tsx");
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!(
            found.parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["GAP", "Row", "view", "view.rename", "view.<div search>", "Item"]
        );
        let row = part(&found, "Row");
        assert_eq!(row.head, "Row({ name, on })");
        assert!(PANEL[row.start..].starts_with("export function Row"));
        assert!(PANEL[row.comment..].starts_with("/** One row."));
        assert!(PANEL[..row.end].ends_with("</text>;\n}"));
        assert!(PANEL[part(&found, "view").comment..].starts_with("// The panel."));
        assert_eq!(part(&found, "view.rename").depth, 1);
        assert_eq!(part(&found, "Item").head, "interface Item");
        assert!(PANEL[..found.imports_end].ends_with("from \"./x\";\n"));
    }
    #[test]
    fn a_broken_file_says_the_line() {
        let found = outline("const a = 1;\nconst b = {;\n", "a.ts");
        assert!(found.problems[0].starts_with("line 2: "), "{:?}", found.problems);
    }
}
