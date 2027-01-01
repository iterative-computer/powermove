//! Words and grammar: a small subset of JavaScript, the notation agents
//! already write. No imports, no strings as code, no way out of arithmetic.
use crate::{Error, Result};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Id(Rc<str>),
    Str(Rc<str>),
    Op(&'static str),
    End,
}
#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    at: u32,
    /// First on its line: a bare statement may start here.
    fresh: bool,
}
#[derive(Clone, Debug)]
pub struct X {
    pub e: E,
    pub at: u32,
}
#[derive(Clone, Debug)]
pub enum E {
    Num(f64),
    Str(Rc<str>),
    Var(Rc<str>),
    Neg(Box<X>),
    Not(Box<X>),
    Bin(&'static str, Box<X>, Box<X>),
    Pick(Box<X>, Box<X>, Box<X>),
    Call(Box<X>, Vec<X>),
    Member(Box<X>, Rc<str>),
    Index(Box<X>, Box<X>),
    /// `true` marks a spread element.
    List(Vec<(bool, X)>),
    /// An empty name marks a spread.
    Record(Vec<(Rc<str>, X)>),
    Fn(Rc<Func>),
}
#[derive(Clone, Debug)]
pub enum Param {
    Name(Rc<str>, Option<X>),
    Fields(Vec<(Rc<str>, Rc<str>, Option<X>)>),
}
#[derive(Debug)]
pub struct Func {
    pub params: Vec<Param>,
    pub body: Vec<S>,
}
#[derive(Clone, Debug)]
pub enum S {
    Let(Rc<str>, X),
    Unpack(Vec<Rc<str>>, bool, X),
    Set(X, Option<&'static str>, X),
    Range { var: Rc<str>, from: X, to: X, closed: bool, step: Option<X>, body: Vec<S> },
    Each(Rc<str>, X, Vec<S>),
    If(X, Vec<S>, Vec<S>),
    Return(Option<X>),
    Do(X),
}

const OPS: &[&str] = &[
    "...", "===", "!==", "**=", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "**", "+=", "-=", "*=", "/=", "%=",
    "++", "--", "?.", "..", "(", ")", "[", "]", "{", "}", ",", ";", ":", "?", ".", "=", "<", ">", "+", "-", "*", "/",
    "%", "!",
];

fn lex(src: &str) -> Result<Vec<Token>> {
    let b = src.as_bytes();
    let (mut i, mut fresh, mut out) = (0, true, Vec::new());
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            fresh = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"/*") {
            i = src[i..].find("*/").map_or(b.len(), |k| i + k + 2);
            continue;
        }
        let at = i as u32;
        let tok = if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
                i += 1;
            }
            // `0..9` is a range, `0.9` a number.
            if b.get(i) == Some(&b'.') && b.get(i + 1) != Some(&b'.') {
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if matches!(b.get(i), Some(b'e' | b'E'))
                && (b.get(i + 1).is_some_and(u8::is_ascii_digit)
                    || (matches!(b.get(i + 1), Some(b'-' | b'+')) && b.get(i + 2).is_some_and(u8::is_ascii_digit)))
            {
                i += 2;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let text: String = src[start..i].chars().filter(|c| *c != '_').collect();
            if b.get(i).is_some_and(|c| c.is_ascii_alphabetic()) {
                return Err(Error::at(src, at, "A number runs into a name; write 2*x"));
            }
            Tok::Num(text.parse().map_err(|_| Error::at(src, at, "Bad number"))?)
        } else if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            Tok::Id(src[start..i].into())
        } else if c == b'#' {
            let start = i;
            i += 1;
            while i < b.len() && b[i].is_ascii_hexdigit() {
                i += 1;
            }
            Tok::Str(src[start..i].into())
        } else if c == b'"' || c == b'\'' || c == b'`' {
            let start = i + 1;
            i += 1;
            while i < b.len() && b[i] != c && b[i] != b'\n' {
                i += 1;
            }
            if b.get(i) != Some(&c) {
                return Err(Error::at(src, at, "Unclosed text; write \\n for a new line"));
            }
            i += 1;
            Tok::Str(src[start..i - 1].replace("\\n", "\n").into())
        } else if let Some(op) = OPS.iter().find(|op| {
            // In `a?.5:1` the point belongs to the number, as in JavaScript.
            b[i..].starts_with(op.as_bytes()) && !(**op == "?." && b.get(i + 2).is_some_and(u8::is_ascii_digit))
        }) {
            i += op.len();
            Tok::Op(op)
        } else {
            let c = src[i..].chars().next().unwrap_or('?');
            return Err(Error::at(src, at, format!("Unexpected {c}")));
        };
        out.push(Token { tok, at, fresh });
        fresh = false;
    }
    out.push(Token { tok: Tok::End, at: src.len() as u32, fresh: true });
    Ok(out)
}

struct P<'a> {
    src: &'a str,
    t: Vec<Token>,
    i: usize,
    depth: usize,
}

pub fn parse(src: &str) -> Result<Vec<S>> {
    if src.len() > crate::MAX_SOURCE {
        return Err(Error::plain("3D code is limited to 32 KB"));
    }
    let mut p = P { src, t: lex(src)?, i: 0, depth: 0 };
    let mut out = Vec::new();
    while p.peek() != &Tok::End {
        p.statement(&mut out)?;
    }
    Ok(out)
}

impl P<'_> {
    fn peek(&self) -> &Tok {
        &self.t[self.i].tok
    }
    fn ahead(&self, n: usize) -> &Tok {
        &self.t[(self.i + n).min(self.t.len() - 1)].tok
    }
    fn at(&self) -> u32 {
        self.t[self.i].at
    }
    fn is(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }
    fn word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Id(o) if &**o == w)
    }
    fn next(&mut self) -> Tok {
        let t = self.t[self.i].tok.clone();
        if self.i + 1 < self.t.len() {
            self.i += 1;
        }
        t
    }
    fn eat(&mut self, op: &str) -> bool {
        let yes = self.is(op);
        if yes {
            self.next();
        }
        yes
    }
    fn fail<T>(&self, m: impl Into<String>) -> Result<T> {
        Err(Error::at(self.src, self.at(), m))
    }
    fn need(&mut self, op: &str) -> Result<()> {
        if self.eat(op) {
            return Ok(());
        }
        let found = match self.peek() {
            Tok::End => "the end".into(),
            Tok::Num(n) => n.to_string(),
            Tok::Id(s) | Tok::Str(s) => s.to_string(),
            Tok::Op(o) => (*o).to_string(),
        };
        self.fail(format!("Expected {op} before {found}"))
    }
    fn name(&mut self) -> Result<Rc<str>> {
        match self.next() {
            Tok::Id(s) => Ok(s),
            _ => {
                self.i = self.i.saturating_sub(1);
                self.fail("Expected a name")
            }
        }
    }
    fn block(&mut self) -> Result<Vec<S>> {
        self.depth += 1;
        if self.depth > 64 {
            return self.fail("Too deeply nested");
        }
        let mut out = Vec::new();
        if self.eat("{") {
            while !self.eat("}") {
                if self.peek() == &Tok::End {
                    return self.fail("Expected }");
                }
                self.statement(&mut out)?;
            }
        } else {
            self.statement(&mut out)?;
        }
        self.depth -= 1;
        Ok(out)
    }
    fn statement(&mut self, out: &mut Vec<S>) -> Result<()> {
        if self.eat(";") {
            return Ok(());
        }
        let at = self.at();
        let word = match self.peek() {
            Tok::Id(w) => w.clone(),
            _ => "".into(),
        };
        match &*word {
            "let" | "const" | "var" => {
                self.next();
                loop {
                    self.binding(out)?;
                    if !self.eat(",") {
                        break;
                    }
                }
            }
            "function" => {
                self.next();
                let name = self.name()?;
                let f = self.function()?;
                out.push(S::Let(name, X { e: E::Fn(Rc::new(f)), at }));
            }
            "return" => {
                self.next();
                let bare = self.is(";") || self.is("}") || self.t[self.i].fresh;
                let value = if bare { None } else { Some(self.expr()?) };
                out.push(S::Return(value));
            }
            "if" => {
                self.next();
                self.need("(")?;
                let c = self.expr()?;
                self.need(")")?;
                let a = self.block()?;
                self.eat(";");
                let b = if self.word("else") {
                    self.next();
                    self.block()?
                } else {
                    vec![]
                };
                out.push(S::If(c, a, b));
            }
            "for" => {
                self.next();
                self.for_loop(out)?;
            }
            "while" | "do" | "class" | "async" | "await" | "import" | "export" | "new" | "try" | "throw" | "switch" => {
                return self.fail(format!("{word} is not part of 3D code; use for (let i=0;i<n;i++)"));
            }
            _ => {
                let x = self.expr()?;
                let op = match self.peek() {
                    Tok::Op(o @ ("=" | "+=" | "-=" | "*=" | "/=" | "%=" | "**=" | "++" | "--")) => Some(*o),
                    _ => None,
                };
                match op {
                    Some("=") => {
                        self.next();
                        let v = self.expr()?;
                        out.push(match &x.e {
                            E::Var(n) => S::Set(X { e: E::Var(n.clone()), at: x.at }, None, v),
                            E::Member(..) | E::Index(..) => S::Set(x, None, v),
                            _ => return Err(Error::at(self.src, x.at, "Only a name can be set")),
                        });
                    }
                    Some(o @ ("++" | "--")) => {
                        self.next();
                        out.push(S::Set(x, Some(&o[..1]), X { e: E::Num(1.), at }));
                    }
                    Some(o) => {
                        self.next();
                        let v = self.expr()?;
                        out.push(S::Set(x, Some(&o[..o.len() - 1]), v));
                    }
                    None => out.push(S::Do(x)),
                }
            }
        }
        let ended = self.i > 0 && matches!(self.t[self.i - 1].tok, Tok::Op(";" | "}"));
        if !self.eat(";") && !self.is("}") && !self.t[self.i].fresh && !ended {
            return self.fail("Expected a new line or ;");
        }
        Ok(())
    }
    fn binding(&mut self, out: &mut Vec<S>) -> Result<()> {
        for (open, close, fields) in [("[", "]", false), ("{", "}", true)] {
            if self.eat(open) {
                let mut names = Vec::new();
                while !self.eat(close) {
                    names.push(self.name()?);
                    if !self.eat(",") && !self.is(close) {
                        return self.fail(format!("Expected {close}"));
                    }
                }
                self.need("=")?;
                out.push(S::Unpack(names, fields, self.expr()?));
                return Ok(());
            }
        }
        let name = self.name()?;
        let at = self.at();
        let v = if self.eat("=") { self.expr()? } else { X { e: E::Num(0.), at } };
        out.push(S::Let(name, v));
        Ok(())
    }
    /// `for (let i=0; i<n; i++)`, `for (const x of list)` or `for i in 0..n`.
    fn for_loop(&mut self, out: &mut Vec<S>) -> Result<()> {
        let paren = self.eat("(");
        if ["let", "const", "var"].iter().any(|w| self.word(w)) {
            self.next();
        }
        let var = self.name()?;
        if self.word("of") || self.word("in") {
            self.next();
            let from = self.expr()?;
            if self.eat("..") {
                let to = self.expr()?;
                if paren {
                    self.need(")")?;
                }
                let body = self.block()?;
                out.push(S::Range { var, from, to, closed: false, step: None, body });
                return Ok(());
            }
            if paren {
                self.need(")")?;
            }
            let body = self.block()?;
            out.push(S::Each(var, from, body));
            return Ok(());
        }
        self.need("=")?;
        let from = self.expr()?;
        self.need(";")?;
        if self.name()? != var {
            return self.fail(format!("Write for (let {var}=0; {var}<n; {var}++)"));
        }
        let closed = self.eat("<=");
        if !closed {
            self.need("<")?;
        }
        let to = self.expr()?;
        self.need(";")?;
        self.name()?;
        let step = if self.eat("++") {
            None
        } else {
            self.need("+=")?;
            Some(self.expr()?)
        };
        if paren {
            self.need(")")?;
        }
        let body = self.block()?;
        out.push(S::Range { var, from, to, closed, step, body });
        Ok(())
    }
    /// `(a, {b, c=1}) => …` with the opening parenthesis next.
    fn function(&mut self) -> Result<Func> {
        self.need("(")?;
        let params = self.params()?;
        let body = self.block()?;
        Ok(Func { params, body })
    }
    fn params(&mut self) -> Result<Vec<Param>> {
        let mut out = Vec::new();
        while !self.eat(")") {
            if self.eat("{") {
                let mut fields = Vec::new();
                while !self.eat("}") {
                    let key = self.name()?;
                    let name = if self.eat(":") { self.name()? } else { key.clone() };
                    let default = if self.eat("=") { Some(self.expr()?) } else { None };
                    fields.push((key, name, default));
                    if !self.eat(",") && !self.is("}") {
                        return self.fail("Expected }");
                    }
                }
                if self.eat("=") {
                    self.expr()?;
                }
                out.push(Param::Fields(fields));
            } else {
                let name = self.name()?;
                let default = if self.eat("=") { Some(self.expr()?) } else { None };
                out.push(Param::Name(name, default));
            }
            if !self.eat(",") && !self.is(")") {
                return self.fail("Expected )");
            }
        }
        Ok(out)
    }
    /// Whether the parenthesis at the cursor opens an arrow function's parameters.
    fn arrow_ahead(&self) -> bool {
        let mut depth = 0;
        for k in self.i..self.t.len() {
            match &self.t[k].tok {
                Tok::Op("(" | "[" | "{") => depth += 1,
                Tok::Op(")" | "]" | "}") => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(self.t.get(k + 1).map(|t| &t.tok), Some(Tok::Op("=>")));
                    }
                }
                Tok::End => return false,
                _ => {}
            }
        }
        false
    }
    fn arrow(&mut self, params: Vec<Param>, at: u32) -> Result<X> {
        self.need("=>")?;
        // `=> {at: …, size}` can only mean a set of fields, so brackets around
        // it are not missed.
        let fields = self.is("{") && matches!(self.ahead(1), Tok::Id(_)) && matches!(self.ahead(2), Tok::Op(":"));
        let body = if self.is("{") && !fields {
            // The last value is the answer, with `return` or without.
            let mut body = self.block()?;
            if let Some(last) = body.pop() {
                body.push(match last {
                    S::Do(x) => S::Return(Some(x)),
                    other => other,
                });
            }
            body
        } else {
            let x = self.expr()?;
            vec![S::Return(Some(x))]
        };
        Ok(X { e: E::Fn(Rc::new(Func { params, body })), at })
    }
    pub fn expr(&mut self) -> Result<X> {
        self.depth += 1;
        if self.depth > 64 {
            return self.fail("Too deeply nested");
        }
        let at = self.at();
        let c = self.binary(0)?;
        let x = if self.eat("?") {
            let a = self.expr()?;
            self.need(":")?;
            let b = self.expr()?;
            X { e: E::Pick(Box::new(c), Box::new(a), Box::new(b)), at }
        } else {
            c
        };
        self.depth -= 1;
        Ok(x)
    }
    fn binary(&mut self, min: u8) -> Result<X> {
        let mut left = self.unary()?;
        loop {
            let Tok::Op(op) = *self.peek() else { break };
            let level = match op {
                "??" | "||" => 1,
                "&&" => 2,
                "==" | "!=" | "===" | "!==" => 3,
                "<" | ">" | "<=" | ">=" => 4,
                "+" | "-" => 5,
                "*" | "/" | "%" => 6,
                "**" => 8,
                _ => break,
            };
            // `-x` on a new line starts a statement unless a bracket is open.
            if level < min || (op == "-" && self.t[self.i].fresh && self.depth <= 1) {
                break;
            }
            let at = self.at();
            self.next();
            let right = self.binary(if op == "**" { level } else { level + 1 })?;
            let op = match op {
                "===" => "==",
                "!==" => "!=",
                o => o,
            };
            left = X { e: E::Bin(op, Box::new(left), Box::new(right)), at };
        }
        Ok(left)
    }
    fn unary(&mut self) -> Result<X> {
        let at = self.at();
        if self.eat("-") {
            let x = self.binary(7)?;
            return Ok(X { e: if let E::Num(n) = x.e { E::Num(-n) } else { E::Neg(Box::new(x)) }, at });
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Ok(X { e: E::Not(Box::new(self.unary()?)), at });
        }
        let mut x = self.atom()?;
        loop {
            let at = self.at();
            if self.is(".") || self.is("?.") {
                self.next();
                x = X { e: E::Member(Box::new(x), self.name()?), at };
            } else if self.is("(") && !self.t[self.i].fresh {
                self.next();
                let mut args = Vec::new();
                while !self.eat(")") {
                    args.push(self.expr()?);
                    if !self.eat(",") && !self.is(")") {
                        self.need(")")?;
                    }
                }
                let whole = x.at;
                x = X { e: E::Call(Box::new(x), args), at: whole };
            } else if self.is("[") && !self.t[self.i].fresh {
                self.next();
                let k = self.expr()?;
                self.need("]")?;
                x = X { e: E::Index(Box::new(x), Box::new(k)), at };
            } else {
                return Ok(x);
            }
        }
    }
    fn atom(&mut self) -> Result<X> {
        let at = self.at();
        if self.is("(") {
            if self.arrow_ahead() {
                self.next();
                let params = self.params()?;
                return self.arrow(params, at);
            }
            self.next();
            let x = self.expr()?;
            self.need(")")?;
            return Ok(x);
        }
        if self.eat("[") {
            let mut items = Vec::new();
            while !self.eat("]") {
                let spread = self.eat("...");
                items.push((spread, self.expr()?));
                if !self.eat(",") && !self.is("]") {
                    self.need("]")?;
                }
            }
            return Ok(X { e: E::List(items), at });
        }
        if self.eat("{") {
            let mut fields = Vec::new();
            while !self.eat("}") {
                if self.eat("...") {
                    fields.push(("".into(), self.expr()?));
                } else {
                    let at = self.at();
                    let key: Rc<str> = match self.next() {
                        Tok::Id(s) | Tok::Str(s) => s,
                        _ => {
                            self.i = self.i.saturating_sub(1);
                            return self.fail("Expected a field name");
                        }
                    };
                    let value = if self.eat(":") {
                        self.expr()?
                    } else if self.is("(") {
                        self.next();
                        let params = self.params()?;
                        let body = self.block()?;
                        X { e: E::Fn(Rc::new(Func { params, body })), at }
                    } else {
                        X { e: E::Var(key.clone()), at }
                    };
                    fields.push((key, value));
                }
                if !self.eat(",") && !self.is("}") {
                    self.need("}")?;
                }
            }
            return Ok(X { e: E::Record(fields), at });
        }
        match self.next() {
            Tok::Num(n) => Ok(X { e: E::Num(n), at }),
            Tok::Str(s) => Ok(X { e: E::Str(s), at }),
            Tok::Id(s) => {
                if self.is("=>") {
                    return self.arrow(vec![Param::Name(s, None)], at);
                }
                if &*s == "function" {
                    let f = self.function()?;
                    return Ok(X { e: E::Fn(Rc::new(f)), at });
                }
                // if(a, b, c) as a value, as in a spreadsheet.
                if &*s == "if" && self.eat("(") {
                    let test = self.expr()?;
                    self.need(",")?;
                    let yes = self.expr()?;
                    self.need(",")?;
                    let no = self.expr()?;
                    self.need(")")?;
                    return Ok(X { e: E::Pick(Box::new(test), Box::new(yes), Box::new(no)), at });
                }
                Ok(X { e: E::Var(s), at })
            }
            _ => {
                self.i = self.i.saturating_sub(1);
                let _ = self.ahead(0);
                self.fail("Expected a value")
            }
        }
    }
}

/// Every function the code calls by name.
pub(crate) fn calls(code: &[S], seen: &mut dyn FnMut(&str, &[X])) {
    fn stmts(code: &[S], out: &mut dyn FnMut(&str, &[X])) {
        for s in code {
            match s {
                S::Let(_, x) | S::Unpack(_, _, x) | S::Return(Some(x)) | S::Do(x) => expr(x, out),
                S::Set(a, _, b) => [a, b].into_iter().for_each(|x| expr(x, out)),
                S::Range { from, to, body, .. } => {
                    [from, to].into_iter().for_each(|x| expr(x, out));
                    stmts(body, out);
                }
                S::Each(_, x, body) => {
                    expr(x, out);
                    stmts(body, out);
                }
                S::If(x, a, b) => {
                    expr(x, out);
                    stmts(a, out);
                    stmts(b, out);
                }
                S::Return(None) => {}
            }
        }
    }
    fn expr(x: &X, out: &mut dyn FnMut(&str, &[X])) {
        match &x.e {
            E::Neg(a) | E::Not(a) | E::Member(a, _) => expr(a, out),
            E::Bin(_, a, b) | E::Index(a, b) => [a, b].into_iter().for_each(|x| expr(x, out)),
            E::Pick(a, b, c) => [a, b, c].into_iter().for_each(|x| expr(x, out)),
            E::Call(f, args) => {
                if let E::Var(name) = &f.e {
                    out(name, args);
                }
                expr(f, out);
                args.iter().for_each(|x| expr(x, out));
            }
            E::List(items) => items.iter().for_each(|(_, x)| expr(x, out)),
            E::Record(items) => items.iter().for_each(|(_, x)| expr(x, out)),
            E::Fn(f) => stmts(&f.body, out),
            E::Num(_) | E::Str(_) | E::Var(_) => {}
        }
    }
    stmts(code, seen);
}
/// Names given to `layer("…")` anywhere in the code.
pub fn layers(code: &[S]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    calls(code, &mut |name, args| {
        if let ("layer", Some(E::Str(layer))) = (name, args.first().map(|a| &a.e))
            && !out.iter().any(|n| **n == **layer)
        {
            out.push(layer.to_string());
        }
    });
    out
}
pub fn paints_sky(code: &[S]) -> bool {
    let mut found = false;
    calls(code, &mut |name, _| found |= name == "sky");
    found
}
