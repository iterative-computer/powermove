//! `JSON.parse` semantics.

use core::{fmt, ops::Range};

use super::string::Wtf8Builder;
use super::{JsString, Map, Value};

/// Maximum nesting depth. Project documents nest about 15 levels; the limit
/// keeps recursion (here, in serialization, and in drop) bounded on every
/// target, including WebAssembly's 1 MiB stack.
pub const MAX_DEPTH: usize = 512;

/// A JSON syntax error with its byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub offset: usize,
    pub message: &'static str,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for ParseError {}

/// What the parser builds: a [`Value`] tree, or another tree the same
/// parse can produce directly (the revisioned document, without the
/// intermediate `Value` a large document would need memory for twice).
pub trait TreeBuilder {
    type Out;
    fn null(&mut self) -> Self::Out;
    fn bool(&mut self, b: bool) -> Self::Out;
    fn number(&mut self, n: f64) -> Self::Out;
    fn string(&mut self, s: JsString) -> Self::Out;
    fn array(&mut self, items: Vec<Self::Out>) -> Self::Out;
    /// The object of `members[start..]`, in source order (the last duplicate
    /// key wins), which it moves out; earlier members stay.
    fn object(&mut self, members: &mut Vec<(JsString, Self::Out)>, start: usize) -> Self::Out;
    /// The value at byte `pos` when it was built ahead of this parse, with the
    /// offset just past its text (the last pass of [`parse_bytes_parallel`]).
    #[inline(always)]
    fn prebuilt(&mut self, _pos: usize) -> Option<(Self::Out, usize)> {
        None
    }
    /// Optionally parse a large container slice (`layers` / `comps`) in parallel.
    #[inline(always)]
    fn parse_parallel_slice(
        &mut self,
        _text: &str,
        _depth: usize,
        _units: &[Unit],
    ) -> Option<Self::Out> {
        None
    }
}

#[derive(Clone)]
struct ValueBuilder;

impl TreeBuilder for ValueBuilder {
    type Out = Value;
    fn null(&mut self) -> Value {
        Value::Null
    }
    fn bool(&mut self, b: bool) -> Value {
        Value::Bool(b)
    }
    fn number(&mut self, n: f64) -> Value {
        Value::Number(n)
    }
    fn string(&mut self, s: JsString) -> Value {
        Value::String(s)
    }
    fn array(&mut self, items: Vec<Value>) -> Value {
        Value::Array(items)
    }
    fn object(&mut self, members: &mut Vec<(JsString, Value)>, start: usize) -> Value {
        Value::Object(Map::from_members(members, start))
    }
    fn parse_parallel_slice(&mut self, text: &str, depth: usize, units: &[Unit]) -> Option<Value> {
        parse_value_slice_parallel(text, depth, units)
    }
}

/// Parses JSON text exactly as `JSON.parse` does for a JavaScript string with
/// the same code points: RFC 8259 grammar, the last duplicate key wins, numbers
/// are correctly rounded `f64`s (overflow becomes ±Infinity), and `\uXXXX`
/// escapes may produce lone surrogates.
pub fn parse(text: &str) -> Result<Value, ParseError> {
    parse_with(text, &mut ValueBuilder)
}

/// [`parse`] into the tree `builder` makes.
pub fn parse_with<B: TreeBuilder>(text: &str, builder: &mut B) -> Result<B::Out, ParseError> {
    let mut parser = Parser::new_str(text, 0, 0);
    parser.skip_whitespace();
    let value = parser.value(builder)?;
    parser.skip_whitespace();
    if parser.pos != parser.bytes.len() {
        return Err(parser.error("unexpected data after JSON value"));
    }
    Ok(value)
}

/// [`parse_bytes`] into the tree `builder` makes.
pub fn parse_bytes_with<B: TreeBuilder>(
    bytes: &[u8],
    builder: &mut B,
) -> Result<B::Out, ParseError> {
    let text = core::str::from_utf8(bytes).map_err(|e| ParseError {
        offset: e.valid_up_to(),
        message: "invalid UTF-8",
    })?;
    parse_with(text, builder)
}

/// Inputs smaller than this parse on one thread.
const PARALLEL_MIN_BYTES: usize = 8 << 20;
/// The containers a parallel parse hands to its workers: the outermost whose
/// text is at most `UNIT_MAX_BYTES` long, if it is at least `UNIT_MIN_BYTES`.
const UNIT_MAX_BYTES: usize = 1 << 20;
const UNIT_MIN_BYTES: usize = 16 << 10;

/// A container a worker parses: its text is `start..end`, inside `depth`
/// enclosing containers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    pub start: usize,
    pub end: usize,
    pub depth: usize,
}

/// Scans a single JSON container starting at `start` (`{` or `[`), returning
/// its exclusive end offset and parallel parse units (offsets relative to
/// `start`) in ONE pass. Returns `None` if malformed or depth exceeds `MAX_DEPTH`.
fn scan_value_units(bytes: &[u8], start: usize) -> Option<(usize, Vec<Unit>)> {
    let first = *bytes.get(start)?;
    if first != b'{' && first != b'[' {
        return None;
    }
    let mut open: Vec<usize> = Vec::with_capacity(16);
    let mut pending: Vec<Unit> = Vec::new();
    let mut in_string = false;
    let mut escape = false;
    open.push(0);
    let mut i = start + 1;
    while i < bytes.len() {
        if in_string {
            if escape {
                escape = false;
                i += 1;
                continue;
            }
            i = string_stop(bytes, i);
            if i == bytes.len() {
                return None;
            }
            if bytes[i] == b'"' {
                in_string = false;
            } else {
                escape = true;
            }
            i += 1;
            continue;
        }
        i = skip_value_stop(bytes, i);
        if i == bytes.len() {
            return None;
        }
        match bytes[i] {
            b'"' => in_string = true,
            b'{' | b'[' => {
                if open.len() >= MAX_DEPTH {
                    return None;
                }
                open.push(i - start);
            }
            b'}' | b']' => {
                let Some(open_rel) = open.pop() else {
                    return None;
                };
                let end_rel = i - start + 1;
                if end_rel - open_rel <= UNIT_MAX_BYTES {
                    while pending.last().is_some_and(|unit| unit.start > open_rel) {
                        pending.pop();
                    }
                    if end_rel - open_rel >= UNIT_MIN_BYTES {
                        pending.push(Unit {
                            start: open_rel,
                            end: end_rel,
                            depth: open.len(),
                        });
                    }
                }
                if open.is_empty() {
                    return Some((i + 1, pending));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The units of a parallel parse, in source order, found by one pass over
/// the text that follows only strings and brackets. `None` when that pass
/// finds the text malformed (the sequential parse reports how).
fn units(bytes: &[u8]) -> Option<Vec<Unit>> {
    let mut scanner = UnitScanner::default();
    let mut units = scanner.feed(bytes);
    units.extend(scanner.finish()?);
    Some(units)
}

/// The units of a parallel parse found as the text arrives: bytes are fed in
/// order, in pieces of any size, and a unit is handed out once no container
/// still open could hold it. Together with [`UnitScanner::finish`], exactly
/// the units of the whole text, in source order.
#[derive(Default)]
pub struct UnitScanner {
    /// Bytes fed so far.
    pos: usize,
    /// Where the containers still open start, outermost first.
    open: Vec<usize>,
    /// Units a container still open may yet hold, in source order.
    pending: Vec<Unit>,
    string: bool,
    escape: bool,
    broken: bool,
}

impl UnitScanner {
    /// Scans the next bytes; the units that became final, in source order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Unit> {
        if self.broken {
            return Vec::new();
        }
        let base = self.pos;
        let mut i = 0;
        let mut closed = false;
        while i < bytes.len() {
            if self.string {
                if self.escape {
                    self.escape = false;
                    i += 1;
                    continue;
                }
                // Most of a project's text is inside strings: passed eight
                // bytes at a time to the next quote or backslash.
                i = string_stop(bytes, i);
                if i == bytes.len() {
                    break;
                }
                if bytes[i] == b'"' {
                    self.string = false;
                } else {
                    self.escape = true;
                }
                i += 1;
                continue;
            }
            i = skip_value_stop(bytes, i);
            if i == bytes.len() {
                break;
            }
            match bytes[i] {
                b'"' => self.string = true,
                b'{' | b'[' => {
                    if self.open.len() >= MAX_DEPTH {
                        self.broken = true;
                        return Vec::new();
                    }
                    self.open.push(base + i);
                }
                b'}' | b']' => {
                    let Some(start) = self.open.pop() else {
                        self.broken = true;
                        return Vec::new();
                    };
                    let end = base + i + 1;
                    if end - start <= UNIT_MAX_BYTES {
                        // It contains the units found since it opened.
                        while self.pending.last().is_some_and(|unit| unit.start > start) {
                            self.pending.pop();
                        }
                        if end - start >= UNIT_MIN_BYTES {
                            self.pending.push(Unit {
                                start,
                                end,
                                depth: self.open.len(),
                            });
                        }
                    }
                    closed = true;
                }
                _ => {}
            }
            i += 1;
        }
        self.pos = base + bytes.len();
        if !closed && self.pending.is_empty() {
            return Vec::new();
        }
        // A unit is final once the innermost open container around it is
        // already longer than a unit may be (or none is open around it).
        let mut done = 0;
        while let Some(unit) = self.pending.get(done) {
            let around = self.open.partition_point(|&start| start < unit.start);
            if around > 0 && self.pos - self.open[around - 1] <= UNIT_MAX_BYTES {
                break;
            }
            done += 1;
        }
        self.pending.drain(..done).collect()
    }

    /// The first byte a unit not yet handed out can start at: the text
    /// before it is no longer needed for units.
    #[cfg(test)]
    pub fn needed_from(&self) -> usize {
        let open = self
            .open
            .iter()
            .copied()
            .find(|&start| self.pos - start <= UNIT_MAX_BYTES)
            .unwrap_or(self.pos);
        self.pending
            .first()
            .map_or(open, |unit| unit.start.min(open))
    }

    /// After the last byte: the units still held, or `None` when the text is
    /// malformed (the sequential parse reports how).
    pub fn finish(self) -> Option<Vec<Unit>> {
        (!self.broken && !self.string && self.open.is_empty()).then_some(self.pending)
    }
}

/// The first index from `i` of a `"` or `\\` in `bytes` (`bytes.len()` when
/// there is none), eight bytes at a time.
fn string_stop(bytes: &[u8], mut i: usize) -> usize {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    // The high bit of each byte equal to `b`, exact up to the first one.
    let equal = |word: u64, b: u8| {
        let x = word ^ (ONES * u64::from(b));
        x.wrapping_sub(ONES) & !x & HIGH
    };
    while i + 8 <= bytes.len() {
        let word = u64::from_le_bytes(bytes[i..i + 8].try_into().expect("8 bytes"));
        let found = equal(word, b'"') | equal(word, b'\\');
        if found != 0 {
            return i + (found.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < bytes.len() && bytes[i] != b'"' && bytes[i] != b'\\' {
        i += 1;
    }
    i
}

/// First byte at or after `i` that is `"`, `\`, or a control character (< 0x20).
#[inline]
fn string_token_stop(bytes: &[u8], mut i: usize) -> usize {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    const CTRL: u64 = ONES * 0x20;
    let equal = |word: u64, b: u8| {
        let x = word ^ (ONES * u64::from(b));
        x.wrapping_sub(ONES) & !x & HIGH
    };
    while i + 8 <= bytes.len() {
        let word = u64::from_le_bytes(bytes[i..i + 8].try_into().expect("8 bytes"));
        // Any byte < 0x20 (without borrow from high-bit bytes >= 0x80):
        // `(word.wrapping_sub(CTRL) & !word & HIGH)` sets bit 7 iff byte < 0x20.
        let found = equal(word, b'"')
            | equal(word, b'\\')
            | (word.wrapping_sub(CTRL) & !word & HIGH);
        if found != 0 {
            return i + (found.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\\' || b < 0x20 {
            return i;
        }
        i += 1;
    }
    i
}

/// First byte at or after `i` that is `"`, `{`, `[`, `}`, or `]`.
#[inline]
fn skip_value_stop(bytes: &[u8], mut i: usize) -> usize {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let equal = |word: u64, b: u8| {
        let x = word ^ (ONES * u64::from(b));
        x.wrapping_sub(ONES) & !x & HIGH
    };
    while i + 8 <= bytes.len() {
        let word = u64::from_le_bytes(bytes[i..i + 8].try_into().expect("8 bytes"));
        let found = equal(word, b'"')
            | equal(word, b'{')
            | equal(word, b'[')
            | equal(word, b'}')
            | equal(word, b']');
        if found != 0 {
            return i + (found.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < bytes.len()
        && !matches!(bytes[i], b'"' | b'{' | b'[' | b'}' | b']')
    {
        i += 1;
    }
    i
}

/// A unit's value, parsed from its own text ahead of the parse of the whole
/// (as the text arrives), and the SHA-256 of that text. The whole parse uses
/// it only where the bytes there have the same digest.
pub struct Prebuilt<T> {
    pub unit: Unit,
    pub digest: [u8; 32],
    pub value: T,
}

/// Parses the text of one unit (`text`, inside `depth` enclosing containers)
/// as [`parse_bytes_parallel`]'s workers do; `None` when it is not exactly one
/// well-formed UTF-8 JSON value.
pub fn parse_unit_with<B: TreeBuilder>(
    text: &[u8],
    depth: usize,
    builder: &mut B,
) -> Option<B::Out> {
    core::str::from_utf8(text).ok()?;
    let mut parser = Parser::new(text, 0, depth);
    let value = parser.value(builder).ok()?;
    (parser.pos == text.len()).then_some(value)
}

/// The skeleton pass of a parallel parse: `inner` builds everything but the
/// units, which come from `parsed`.
struct Assemble<'u, B: TreeBuilder> {
    inner: &'u mut B,
    units: core::iter::Peekable<
        core::iter::Zip<core::slice::Iter<'u, Unit>, std::vec::IntoIter<B::Out>>,
    >,
}

impl<B: TreeBuilder> TreeBuilder for Assemble<'_, B> {
    type Out = B::Out;
    fn null(&mut self) -> B::Out {
        self.inner.null()
    }
    fn bool(&mut self, b: bool) -> B::Out {
        self.inner.bool(b)
    }
    fn number(&mut self, n: f64) -> B::Out {
        self.inner.number(n)
    }
    fn string(&mut self, s: JsString) -> B::Out {
        self.inner.string(s)
    }
    fn array(&mut self, items: Vec<B::Out>) -> B::Out {
        self.inner.array(items)
    }
    fn object(&mut self, members: &mut Vec<(JsString, B::Out)>, start: usize) -> B::Out {
        self.inner.object(members, start)
    }
    fn prebuilt(&mut self, pos: usize) -> Option<(B::Out, usize)> {
        let (unit, _) = self.units.peek()?;
        if unit.start != pos {
            return None;
        }
        let (unit, value) = self.units.next()?;
        Some((value, unit.end))
    }
}

/// [`parse_bytes_with`] on several threads ([`crate::parallel`]) for a large
/// input: the same tree, built by the same builder calls, and the same
/// errors. Containers of up to a mebibyte of text are parsed by workers, then
/// one pass parses the rest around them. Anything unexpected (malformed text)
/// parses again on one thread, which reports exactly what
/// [`parse_bytes_with`] would.
pub fn parse_bytes_parallel<B: TreeBuilder + Clone + Send + Sync>(
    bytes: &[u8],
    builder: &mut B,
) -> Result<B::Out, ParseError>
where
    B::Out: Send,
{
    parse_bytes_parallel_prebuilt(bytes, builder, Vec::new(), false)
}

/// [`parse_bytes_parallel`] with units already parsed as the text arrived
/// ([`UnitScanner`], [`parse_unit_with`]). With `complete`, `prebuilt` are
/// every unit of the text, so it is not scanned again. A unit whose text is
/// not exactly the bytes at its place is parsed again here; any unit set the
/// whole parse cannot place falls back to one thread, as malformed text does.
pub fn parse_bytes_parallel_prebuilt<B: TreeBuilder + Clone + Send + Sync>(
    bytes: &[u8],
    builder: &mut B,
    prebuilt: Vec<Prebuilt<B::Out>>,
    complete: bool,
) -> Result<B::Out, ParseError>
where
    B::Out: Send,
{
    let text = core::str::from_utf8(bytes).map_err(|e| ParseError {
        offset: e.valid_up_to(),
        message: "invalid UTF-8",
    })?;
    parse_text_parallel(text, builder, prebuilt, complete)
}

/// [`parse_bytes_parallel_prebuilt`] of text already known to be UTF-8.
fn parse_text_parallel<B: TreeBuilder + Clone + Send + Sync>(
    text: &str,
    builder: &mut B,
    prebuilt: Vec<Prebuilt<B::Out>>,
    complete: bool,
) -> Result<B::Out, ParseError>
where
    B::Out: Send,
{
    let bytes = text.as_bytes();
    if prebuilt.is_empty() && (bytes.len() < PARALLEL_MIN_BYTES || crate::parallel::workers() < 2) {
        return parse_with(text, builder);
    }
    let units = if complete {
        Some(prebuilt.iter().map(|p| p.unit).collect::<Vec<_>>())
    } else {
        units(bytes)
    };
    let Some(units) = units.filter(|units| units.len() > 1) else {
        return parse_with(text, builder);
    };
    // The prebuilt value of each unit, where its text is the text there.
    let mut given: Vec<Option<B::Out>> = (0..units.len()).map(|_| None).collect();
    let mut digests: Vec<Option<[u8; 32]>> = vec![None; units.len()];
    let mut next = 0;
    for p in prebuilt {
        while next < units.len() && units[next].start < p.unit.start {
            next += 1;
        }
        if next < units.len() && units[next] == p.unit {
            given[next] = Some(p.value);
            digests[next] = Some(p.digest);
        }
    }
    let exact = crate::parallel::map(units.len(), |i| {
        let unit = &units[i];
        digests[i].is_some_and(|digest| {
            unit.end <= bytes.len() && digest == crate::hash::sha256(&bytes[unit.start..unit.end])
        })
    });
    let shared = &*builder;
    let parsed = crate::parallel::map(units.len(), |i| {
        if exact[i] {
            return Some(None);
        }
        let unit = &units[i];
        if unit.end > bytes.len() {
            return None;
        }
        let mut parser = Parser::new_str(text, unit.start, unit.depth);
        let value = parser.value(&mut shared.clone()).ok()?;
        (parser.pos == unit.end).then_some(Some(value))
    });
    let Some(parsed) = parsed.into_iter().collect::<Option<Vec<_>>>() else {
        return parse_with(text, builder);
    };
    let values: Vec<B::Out> = parsed
        .into_iter()
        .zip(given)
        .zip(exact)
        .map(|((parsed, given), exact)| {
            if exact {
                given.expect("exact units are given")
            } else {
                parsed.expect("parsed here")
            }
        })
        .collect();
    let mut assemble = Assemble {
        inner: builder,
        units: units.iter().zip(values).peekable(),
    };
    match parse_with(text, &mut assemble) {
        Ok(value) if assemble.units.peek().is_none() => Ok(value),
        _ => parse_with(text, builder),
    }
}

/// Parses a trusted-UTF-8 JSON container slice (`layers` or `comps`) in parallel
/// starting at nesting depth `base_depth`, using pre-scanned `units`. Returns
/// `None` on any unexpected structure or syntax error so the caller falls back
/// to exact serial parsing.
fn parse_value_slice_parallel(text: &str, base_depth: usize, units: &[Unit]) -> Option<Value> {
    if units.len() <= 1 {
        return None;
    }
    let bytes = text.as_bytes();
    let parsed = crate::parallel::map(units.len(), |i| {
        let unit = &units[i];
        if unit.end > bytes.len() || base_depth + unit.depth > MAX_DEPTH {
            return None;
        }
        let mut parser = Parser::new_str(text, unit.start, base_depth + unit.depth);
        let value = parser.value(&mut ValueBuilder).ok()?;
        (parser.pos == unit.end).then_some(value)
    });
    let values: Vec<Value> = parsed.into_iter().collect::<Option<Vec<_>>>()?;
    let mut inner = ValueBuilder;
    let mut assemble = Assemble {
        inner: &mut inner,
        units: units.iter().zip(values).peekable(),
    };
    let mut parser = Parser::new_str(text, 0, base_depth);
    parser.skip_whitespace();
    let value = parser.value(&mut assemble).ok()?;
    parser.skip_whitespace();
    (parser.pos == bytes.len() && assemble.units.peek().is_none()).then_some(value)
}

/// Validates a trusted-UTF-8 JSON container slice (such as `history`) in parallel
/// with exact RFC 8259 grammar and depth checks, using pre-scanned `units`.
/// Returns `false` on any error or mismatch so the caller falls back to serial `discard()`.
fn validate_json_slice_parallel(bytes: &[u8], base_depth: usize, units: &[Unit]) -> bool {
    if units.len() <= 1 {
        return false;
    }
    let ok = crate::parallel::map(units.len(), |i| {
        let unit = &units[i];
        if unit.end > bytes.len() || base_depth + unit.depth > MAX_DEPTH {
            return false;
        }
        let mut parser: Parser<'_, ()> = Parser::new(bytes, unit.start, base_depth + unit.depth);
        parser.discard().is_ok() && parser.pos == unit.end
    });
    if !ok.into_iter().all(|v| v) {
        return false;
    }
    let mut iter = units.iter().peekable();
    let mut parser: Parser<'_, ()> = Parser::new(bytes, 0, base_depth);
    parser.skip_whitespace();
    if parser.discard_with_skip(&mut iter).is_err() {
        return false;
    }
    parser.skip_whitespace();
    parser.pos == bytes.len() && iter.peek().is_none()
}

/// Parses UTF-8 bytes; invalid sequences fail (use [`parse_file_text`] for
/// `TextDecoder` behaviour).
pub fn parse_bytes(bytes: &[u8]) -> Result<Value, ParseError> {
    let text = core::str::from_utf8(bytes).map_err(|e| ParseError {
        offset: e.valid_up_to(),
        message: "invalid UTF-8",
    })?;
    parse(text)
}

/// Decodes bytes the way the app reads files (`new TextDecoder().decode`: a
/// leading UTF-8 byte order mark is dropped and invalid sequences become
/// U+FFFD), then parses.
/// [`parse`] on several threads for a large input ([`parse_bytes_parallel`]):
/// the same value and the same errors.
pub fn parse_parallel(text: &str) -> Result<Value, ParseError> {
    parse_text_parallel(text, &mut ValueBuilder, Vec::new(), false)
}

/// A large file parses on several threads ([`parse_bytes_parallel`]): the
/// same value and the same errors.
pub fn parse_file_text(bytes: &[u8]) -> Result<Value, ParseError> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    parse_parallel(&String::from_utf8_lossy(bytes))
}

/// Read a project container, retiring the obsolete migration recovery archive.
/// Its raw value is scanned only; it is never expanded into a model tree.
/// Active undo lives in the envelope's bounded `history`, not this member.
pub fn parse_project_file(bytes: &[u8]) -> Result<Value, ParseError> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let text = String::from_utf8_lossy(bytes);
    parse_project_text(&text, false, false).map(|(document, _, _)| document)
}

pub(crate) struct ParsedProjectAssets {
    pub proj_assets: Option<Vec<JsString>>,
    pub root_assets: Option<Vec<JsString>>,
    pub doc_proj_assets: Option<Vec<JsString>>,
    pub doc_assets: Option<Vec<JsString>>,
}

impl ParsedProjectAssets {
    fn empty() -> Self {
        Self {
            proj_assets: None,
            root_assets: None,
            doc_proj_assets: None,
            doc_assets: None,
        }
    }

    pub(crate) fn for_pmv4(self) -> Option<Vec<JsString>> {
        self.proj_assets.or(self.root_assets)
    }

    pub(crate) fn for_pmv3(self) -> Option<Vec<JsString>> {
        self.doc_proj_assets.or(self.doc_assets)
    }
}

fn parse_project_text(
    text: &str,
    extract_history: bool,
    pmv3: bool,
) -> Result<(Value, Option<Range<usize>>, ParsedProjectAssets), ParseError> {
    let mut parser = Parser::new_str(text, 0, 0);
    parser.retire_archive = true;
    parser.extract_history = extract_history;
    parser.extract_history_pmv3 = pmv3;
    parser.parallel = text.len() >= PARALLEL_MIN_BYTES && crate::parallel::workers() >= 2;
    parser.skip_whitespace();
    let value = parser.value(&mut ValueBuilder)?;
    parser.skip_whitespace();
    if parser.pos != parser.bytes.len() {
        return Err(parser.error("unexpected data after JSON value"));
    }
    Ok((value, parser.history_range, parser.assets))
}

/// The validated top-level history in an owned document buffer.
pub struct RawHistory {
    text: String,
    range: Range<usize>,
}

impl RawHistory {
    pub fn json(&self) -> JsonSlice<'_> {
        JsonSlice(&self.text[self.range.clone()])
    }
}

/// A slice of a previously validated JSON value. The shallow scans here
/// locate children without allocating their trees or validating them again.
#[derive(Clone, Copy)]
pub struct JsonSlice<'a>(&'a str);

impl<'a> JsonSlice<'a> {
    pub fn as_str(self) -> &'a str {
        self.0
    }

    pub fn parse(self) -> Value {
        parse(self.0).expect("validated JSON slice")
    }

    pub fn members(self) -> Option<Vec<(JsString, Self)>> {
        let mut scan = Scan {
            bytes: self.0.as_bytes(),
            pos: 0,
        };
        let mut members = Vec::new();
        scan.members(|scan, key| {
            let value = self.take_value(scan)?;
            members.push((key, value));
            Some(true)
        })?;
        Some(members)
    }

    pub fn items(self) -> Option<Vec<Self>> {
        let mut scan = Scan {
            bytes: self.0.as_bytes(),
            pos: 0,
        };
        scan.eat(b'[')?;
        let mut items = Vec::new();
        if scan.eat(b']').is_some() {
            return Some(items);
        }
        loop {
            items.push(self.take_value(&mut scan)?);
            if scan.eat(b']').is_some() {
                return Some(items);
            }
            scan.eat(b',')?;
        }
    }

    fn take_value(self, scan: &mut Scan<'_>) -> Option<Self> {
        scan.whitespace();
        let start = scan.pos;
        scan.skip_value()?;
        let value = self.0[start..scan.pos].trim_end_matches([' ', '\t', '\r', '\n']);
        Some(Self(value))
    }
}

/// Result of parsing a project file's text in place without taking ownership,
/// allowing callers (like `read_pmv4`) to run SHA-256 verification in parallel.
pub(crate) struct ParsedProjectStr {
    pub document: Value,
    pub history_range: Option<Range<usize>>,
    pub asset_order: Option<Vec<JsString>>,
    pub pmv3: bool,
}

pub(crate) fn parse_project_str(
    text: &str,
    extract_history: bool,
    pmv3: bool,
) -> Result<ParsedProjectStr, ParseError> {
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    let base = text.len() - content.len();
    let (document, range, assets) = parse_project_text(content, extract_history, pmv3)?;
    let asset_order = if pmv3 {
        assets.for_pmv3()
    } else {
        assets.for_pmv4()
    };
    let history_range = range.map(|r| base + r.start..base + r.end);
    Ok(ParsedProjectStr {
        document,
        history_range,
        asset_order,
        pmv3,
    })
}

impl ParsedProjectStr {
    pub(crate) fn finish_history_text(
        self,
        history_text: Option<String>,
    ) -> (Value, Option<RawHistory>, Option<Vec<JsString>>) {
        let mut document = self.document;
        let Some(text) = history_text else {
            return (document, None, self.asset_order);
        };
        let range = 0..text.len();
        if self.pmv3 {
            let is_wrapped = document
                .get("document")
                .and_then(|d| d.get("proj"))
                .is_some_and(Value::is_truthy);
            if !is_wrapped {
                if let Some(doc_obj) = document
                    .as_object_mut()
                    .and_then(|m| m.get_mut("document"))
                    .and_then(Value::as_object_mut)
                {
                    doc_obj.insert("history", JsonSlice(&text).parse());
                }
                return (document, None, self.asset_order);
            }
            return (document, Some(RawHistory { text, range }), self.asset_order);
        }
        if !document.get("proj").is_some_and(Value::is_truthy) {
            document
                .as_object_mut()
                .unwrap()
                .insert("history", JsonSlice(&text).parse());
            return (document, None, self.asset_order);
        }
        (document, Some(RawHistory { text, range }), self.asset_order)
    }

    pub(crate) fn finish(self, text: String) -> (Value, Option<RawHistory>, Option<Vec<JsString>>) {
        let mut document = self.document;
        let Some(range) = self.history_range else {
            return (document, None, self.asset_order);
        };
        if self.pmv3 {
            let is_wrapped = document
                .get("document")
                .and_then(|d| d.get("proj"))
                .is_some_and(Value::is_truthy);
            if !is_wrapped {
                if let Some(doc_obj) = document
                    .as_object_mut()
                    .and_then(|m| m.get_mut("document"))
                    .and_then(Value::as_object_mut)
                {
                    doc_obj.insert("history", JsonSlice(&text[range]).parse());
                }
                return (document, None, self.asset_order);
            }
            return (document, Some(RawHistory { text, range }), self.asset_order);
        }
        if !document.get("proj").is_some_and(Value::is_truthy) {
            document
                .as_object_mut()
                .unwrap()
                .insert("history", JsonSlice(&text[range]).parse());
            return (document, None, self.asset_order);
        }
        (document, Some(RawHistory { text, range }), self.asset_order)
    }
}

#[cfg(test)]
pub(crate) fn parse_project_file_with_history(
    bytes: Vec<u8>,
) -> Result<(Value, Option<RawHistory>), ParseError> {
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    let parsed = parse_project_str(&text, true, false)?;
    let (doc, history, _) = parsed.finish(text);
    Ok((doc, history))
}

/// `Object.keys` of the object at `path` in JSON text this module already
/// accepted, or `None` when there is none. A tree's objects are sorted, so a
/// caller that needs authored member order reads it here. Skips everything
/// else without building it: a project's layers cost no allocation.
pub fn member_order(bytes: &[u8], path: &[&str]) -> Option<Vec<JsString>> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let mut scan = Scan { bytes, pos: 0 };
    for name in path {
        scan.enter_member(name)?;
    }
    let mut keys = Vec::new();
    let mut seen = std::collections::HashSet::new();
    scan.members(|scan, key| {
        // `JSON.parse` keeps a repeated key at its first position.
        if seen.insert(key.clone()) {
            keys.push(key);
        }
        scan.skip_value().map(|()| true)
    })?;
    Some(order_object_keys(keys))
}

fn order_object_keys(mut keys: Vec<JsString>) -> Vec<JsString> {
    // Integer keys come first, ascending, whatever the text's order was.
    let index = |key: &JsString| {
        let text = key.as_str()?;
        let plain = !text.is_empty()
            && text.bytes().all(|b| b.is_ascii_digit())
            && (text == "0" || !text.starts_with('0'));
        plain
            .then(|| text.parse::<u64>().ok())
            .flatten()
            .filter(|n| *n < u32::MAX as u64)
    };
    let mut integers: Vec<_> = keys
        .iter()
        .filter_map(|key| index(key).map(|n| (n, key.clone())))
        .collect();
    if integers.is_empty() {
        return keys;
    }
    integers.sort_by_key(|(n, _)| *n);
    keys.retain(|key| index(key).is_none());
    let mut ordered: Vec<_> = integers.into_iter().map(|(_, key)| key).collect();
    ordered.extend(keys);
    ordered
}

struct Scan<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Scan<'_> {
    fn whitespace(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }
    fn eat(&mut self, byte: u8) -> Option<()> {
        self.whitespace();
        (*self.bytes.get(self.pos)? == byte).then(|| self.pos += 1)
    }
    fn skip_string(&mut self) -> Option<()> {
        self.pos += 1;
        loop {
            self.pos = string_stop(self.bytes, self.pos);
            match *self.bytes.get(self.pos)? {
                b'"' => {
                    self.pos += 1;
                    return Some(());
                }
                _ => self.pos += 2,
            }
        }
    }
    fn skip_value(&mut self) -> Option<()> {
        self.whitespace();
        let mut depth = 0usize;
        loop {
            if depth > 0 {
                self.pos = skip_value_stop(self.bytes, self.pos);
            }
            match *self.bytes.get(self.pos)? {
                b'"' => {
                    self.skip_string()?;
                    if depth == 0 {
                        return Some(());
                    }
                }
                b'{' | b'[' => {
                    depth += 1;
                    self.pos += 1;
                }
                b'}' | b']' => {
                    // At depth 0 a number or literal just ended.
                    if depth == 0 {
                        return Some(());
                    }
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                b',' if depth == 0 => return Some(()),
                _ => self.pos += 1,
            }
        }
    }
    /// Visits an object's members. `visit` consumes each value, or returns
    /// false to stop there with the cursor where it left it.
    fn members(
        &mut self,
        mut visit: impl FnMut(&mut Self, JsString) -> Option<bool>,
    ) -> Option<()> {
        self.eat(b'{')?;
        self.whitespace();
        if *self.bytes.get(self.pos)? == b'}' {
            self.pos += 1;
            return Some(());
        }
        loop {
            self.whitespace();
            let start = self.pos;
            self.skip_string()?;
            let token = core::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
            let key = match parse(token).ok()? {
                Value::String(key) => key,
                _ => return None,
            };
            self.eat(b':')?;
            if !visit(self, key)? {
                return Some(());
            }
            self.whitespace();
            match *self.bytes.get(self.pos)? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(());
                }
                _ => return None,
            }
        }
    }
    /// Leaves the cursor on the value of the first `name` member. Stops there:
    /// the writers repeat no key, and the rest of a project need not be read.
    fn enter_member(&mut self, name: &str) -> Option<()> {
        let mut found = false;
        self.members(|scan, key| {
            found = key.as_str() == Some(name);
            if found {
                return Some(false);
            }
            scan.skip_value().map(|()| true)
        })?;
        found.then_some(())
    }
}

struct Parser<'a, O> {
    bytes: &'a [u8],
    str_ref: Option<&'a str>,
    pos: usize,
    depth: usize,
    /// The members and elements of the containers being parsed, innermost
    /// last. Each container's move out at its end into a vector of exactly
    /// their number (an object's, its values): one allocation, where growing
    /// one vector per container reallocated, and an object's pairs had a
    /// vector of their own besides its values'.
    members: Vec<(JsString, O)>,
    items: Vec<O>,
    retire_archive: bool,
    extract_history: bool,
    extract_history_pmv3: bool,
    parallel: bool,
    history_range: Option<Range<usize>>,
    path: Vec<JsString>,
    assets: ParsedProjectAssets,
}

impl<'a, O> Parser<'a, O> {
    fn new(bytes: &'a [u8], pos: usize, depth: usize) -> Self {
        Parser {
            bytes,
            str_ref: None,
            pos,
            depth,
            members: Vec::new(),
            items: Vec::new(),
            retire_archive: false,
            extract_history: false,
            extract_history_pmv3: false,
            parallel: false,
            history_range: None,
            path: Vec::new(),
            assets: ParsedProjectAssets::empty(),
        }
    }

    fn new_str(text: &'a str, pos: usize, depth: usize) -> Self {
        let mut p = Self::new(text.as_bytes(), pos, depth);
        p.str_ref = Some(text);
        p
    }

    fn error(&self, message: &'static str) -> ParseError {
        ParseError {
            offset: self.pos,
            message,
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect_literal(&mut self, literal: &'static [u8]) -> Result<(), ParseError> {
        if self.bytes[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err(self.error("unexpected token"))
        }
    }

    fn value<B: TreeBuilder<Out = O>>(&mut self, b: &mut B) -> Result<O, ParseError> {
        if let Some((value, end)) = b.prebuilt(self.pos) {
            self.pos = end;
            return Ok(value);
        }
        match self.peek() {
            None => Err(self.error("unexpected end of JSON input")),
            Some(b'{') => self.object(b),
            Some(b'[') => self.array(b),
            Some(b'"') => {
                let s = self.string()?;
                Ok(b.string(s))
            }
            Some(b't') => self.expect_literal(b"true").map(|()| b.bool(true)),
            Some(b'f') => self.expect_literal(b"false").map(|()| b.bool(false)),
            Some(b'n') => self.expect_literal(b"null").map(|()| b.null()),
            Some(b'-' | b'0'..=b'9') => {
                let n = self.number()?;
                Ok(b.number(n))
            }
            Some(_) => Err(self.error("unexpected token")),
        }
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error("JSON nests too deeply"));
        }
        Ok(())
    }

    fn object<B: TreeBuilder<Out = O>>(&mut self, b: &mut B) -> Result<O, ParseError> {
        // Members are collected, then sorted once into a map.
        let base = self.members.len();
        let track_assets = self.retire_archive
            && self.depth <= 3
            && self.depth == self.path.len()
            && self.path.last().and_then(JsString::as_str) == Some("assets");
        let mut asset_keys = if track_assets { Some(Vec::new()) } else { None };
        let mut asset_seen = if track_assets {
            Some(std::collections::HashSet::new())
        } else {
            None
        };
        self.object_members(|parser| {
            let key = parser.string()?;
            parser.property_separator()?;
            if let (Some(keys), Some(seen)) = (&mut asset_keys, &mut asset_seen)
                && seen.insert(key.clone())
            {
                keys.push(key.clone());
            }
            let at_top_path = parser.retire_archive && parser.depth == parser.path.len() + 1;
            let project = at_top_path
                && (parser.path.is_empty()
                    || parser.path.iter().map(|k| k.as_str()).eq([Some("proj")])
                    || parser
                        .path
                        .iter()
                        .map(|k| k.as_str())
                        .eq([Some("document")])
                    || parser
                        .path
                        .iter()
                        .map(|k| k.as_str())
                        .eq([Some("document"), Some("proj")]));
            let is_history = parser.extract_history
                && key.as_str() == Some("history")
                && if parser.extract_history_pmv3 {
                    parser.depth == 2
                        && parser
                            .path
                            .iter()
                            .map(|k| k.as_str())
                            .eq([Some("document")])
                } else {
                    parser.depth == 1
                };
            if project && key.as_str() == Some("native3dHistoryArchive") {
                let mut scan = Scan {
                    bytes: parser.bytes,
                    pos: parser.pos,
                };
                scan.skip_value()
                    .ok_or_else(|| parser.error("unterminated migration archive"))?;
                parser.pos = scan.pos;
            } else if is_history {
                let start = parser.pos;
                parser.discard_value_fast()?;
                parser.history_range = Some(start..parser.pos);
            } else {
                let push_path = parser.retire_archive && parser.depth <= 3;
                if push_path {
                    parser.path.push(key.clone());
                }
                let value = if parser.parallel
                    && parser.depth <= 3
                    && matches!(key.as_str(), Some("layers" | "comps"))
                    && matches!(parser.peek(), Some(b'[' | b'{'))
                    && let Some(full_str) = parser.str_ref
                {
                    let start = parser.pos;
                    if let Some((end, scanned_units)) = scan_value_units(parser.bytes, start)
                        && end - start >= PARALLEL_MIN_BYTES
                        && let Some(val) = b.parse_parallel_slice(
                            &full_str[start..end],
                            parser.depth,
                            &scanned_units,
                        )
                    {
                        parser.pos = end;
                        val
                    } else {
                        parser.value(b)?
                    }
                } else {
                    parser.value(b)?
                };
                if push_path {
                    parser.path.pop();
                }
                parser.members.push((key, value));
            }
            Ok(())
        })?;
        if let Some(keys) = asset_keys {
            let ordered = order_object_keys(keys);
            let p: Vec<Option<&str>> = self.path.iter().map(|k| k.as_str()).collect();
            match p.as_slice() {
                [Some("proj"), Some("assets")] if self.assets.proj_assets.is_none() => {
                    self.assets.proj_assets = Some(ordered);
                }
                [Some("assets")] if self.assets.root_assets.is_none() => {
                    self.assets.root_assets = Some(ordered);
                }
                [Some("document"), Some("proj"), Some("assets")]
                    if self.assets.doc_proj_assets.is_none() =>
                {
                    self.assets.doc_proj_assets = Some(ordered);
                }
                [Some("document"), Some("assets")] if self.assets.doc_assets.is_none() => {
                    self.assets.doc_assets = Some(ordered);
                }
                _ => {}
            }
        }
        Ok(b.object(&mut self.members, base))
    }

    /// Fast parallel-capable validation for a discarded JSON value (such as the
    /// multi-hundred-megabyte `history` envelope). Falls back to serial
    /// `discard()` if anything looks non-standard or malformed so error
    /// messages and byte offsets remain identical.
    fn discard_value_fast(&mut self) -> Result<(), ParseError> {
        if self.parallel && self.peek() == Some(b'{') {
            let start = self.pos;
            if let Some((end, scanned_units)) = scan_value_units(self.bytes, start)
                && end - start >= PARALLEL_MIN_BYTES
                && validate_json_slice_parallel(
                    &self.bytes[start..end],
                    self.depth,
                    &scanned_units,
                )
            {
                self.pos = end;
                return Ok(());
            }
        }
        self.discard()
    }

    fn array<B: TreeBuilder<Out = O>>(&mut self, b: &mut B) -> Result<O, ParseError> {
        let base = self.items.len();
        self.container_items(b']', "expected ',' or ']'", |parser| {
            let item = parser.value(b)?;
            parser.items.push(item);
            Ok(())
        })?;
        Ok(b.array(self.items.drain(base..).collect()))
    }

    fn object_members(
        &mut self,
        mut member: impl FnMut(&mut Self) -> Result<(), ParseError>,
    ) -> Result<(), ParseError> {
        self.container_items(b'}', "expected ',' or '}'", |parser| {
            if parser.peek() != Some(b'"') {
                return Err(parser.error("expected a property name"));
            }
            member(parser)
        })
    }

    fn container_items(
        &mut self,
        end: u8,
        missing_separator: &'static str,
        mut item: impl FnMut(&mut Self) -> Result<(), ParseError>,
    ) -> Result<(), ParseError> {
        self.enter()?;
        self.pos += 1;
        self.skip_whitespace();
        if self.peek() != Some(end) {
            loop {
                item(self)?;
                self.skip_whitespace();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                        self.skip_whitespace();
                    }
                    Some(byte) if byte == end => break,
                    _ => return Err(self.error(missing_separator)),
                }
            }
        }
        self.pos += 1;
        self.depth -= 1;
        Ok(())
    }

    fn property_separator(&mut self) -> Result<(), ParseError> {
        self.skip_whitespace();
        if self.peek() != Some(b':') {
            return Err(self.error("expected ':' after a property name"));
        }
        self.pos += 1;
        self.skip_whitespace();
        Ok(())
    }

    /// Validate a value with the same grammar and depth as `value`, without
    /// building a tree or converting its numbers and strings.
    fn discard(&mut self) -> Result<(), ParseError> {
        match self.peek() {
            Some(b'{') => self.object_members(|parser| {
                parser.string_token::<false>()?;
                parser.property_separator()?;
                parser.discard()
            }),
            Some(b'[') => self.container_items(b']', "expected ',' or ']'", Self::discard),
            Some(b'"') => self.string_token::<false>().map(|_| ()),
            Some(b't') => self.expect_literal(b"true"),
            Some(b'f') => self.expect_literal(b"false"),
            Some(b'n') => self.expect_literal(b"null"),
            Some(b'-' | b'0'..=b'9') => self.number_token(),
            None => Err(self.error("unexpected end of input")),
            Some(_) => Err(self.error("unexpected token")),
        }
    }

    fn discard_with_skip(&mut self, units: &mut core::iter::Peekable<core::slice::Iter<'_, Unit>>) -> Result<(), ParseError> {
        if let Some(&unit) = units.peek()
            && unit.start == self.pos
        {
            units.next();
            self.pos = unit.end;
            return Ok(());
        }
        match self.peek() {
            Some(b'{') => self.object_members(|parser| {
                parser.string_token::<false>()?;
                parser.property_separator()?;
                parser.discard_with_skip(units)
            }),
            Some(b'[') => self.container_items(b']', "expected ',' or ']'", |parser| {
                parser.discard_with_skip(units)
            }),
            Some(b'"') => self.string_token::<false>().map(|_| ()),
            Some(b't') => self.expect_literal(b"true"),
            Some(b'f') => self.expect_literal(b"false"),
            Some(b'n') => self.expect_literal(b"null"),
            Some(b'-' | b'0'..=b'9') => self.number_token(),
            None => Err(self.error("unexpected end of input")),
            Some(_) => Err(self.error("unexpected token")),
        }
    }

    fn hex4(&mut self) -> Result<u16, ParseError> {
        let digits = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| self.error("bad Unicode escape"))?;
        let mut value = 0u16;
        for &d in digits {
            let v = (d as char)
                .to_digit(16)
                .ok_or_else(|| self.error("bad Unicode escape"))?;
            value = value * 16 + v as u16;
        }
        self.pos += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<JsString, ParseError> {
        Ok(self.string_token::<true>()?.expect("string requested"))
    }

    fn string_token<const BUILD: bool>(&mut self) -> Result<Option<JsString>, ParseError> {
        self.pos += 1; // opening quote
        let start = self.pos;
        // Fast path: 8-byte SWAR scan for `"`, `\`, or control chars (< 0x20).
        self.pos = string_token_stop(self.bytes, self.pos);
        if let Some(&b) = self.bytes.get(self.pos) {
            if b == b'"' {
                let value = if BUILD {
                    let text = match self.str_ref {
                        Some(s) => &s[start..self.pos],
                        None => core::str::from_utf8(&self.bytes[start..self.pos])
                            .map_err(|_| self.error("invalid UTF-8"))?,
                    };
                    Some(JsString::from(text))
                } else {
                    None
                };
                self.pos += 1;
                return Ok(value);
            } else if b < 0x20 {
                return Err(self.error("bad control character in string literal"));
            }
        }
        let mut builder = BUILD.then(|| Wtf8Builder::with_capacity(self.pos - start + 16));
        if let Some(builder) = &mut builder {
            let text = match self.str_ref {
                Some(s) => &s[start..self.pos],
                None => core::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| self.error("invalid UTF-8"))?,
            };
            builder.push_str(text);
        }
        loop {
            let Some(&b) = self.bytes.get(self.pos) else {
                return Err(self.error("unterminated string"));
            };
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(builder.map(Wtf8Builder::finish));
                }
                b'\\' => {
                    self.pos += 1;
                    let Some(&escape) = self.bytes.get(self.pos) else {
                        return Err(self.error("unterminated string"));
                    };
                    self.pos += 1;
                    let unit = match escape {
                        b'"' | b'\\' | b'/' => u16::from(escape),
                        b'b' => 8,
                        b'f' => 12,
                        b'n' => 10,
                        b'r' => 13,
                        b't' => 9,
                        b'u' => self.hex4()?,
                        _ => {
                            self.pos -= 1;
                            return Err(self.error("bad escaped character"));
                        }
                    };
                    if let Some(builder) = &mut builder {
                        if escape == b'u' {
                            builder.push_unit(unit);
                        } else {
                            builder
                                .push_char(char::from_u32(u32::from(unit)).expect("ASCII escape"));
                        }
                    }
                }
                0x00..=0x1f => return Err(self.error("bad control character in string literal")),
                _ => {
                    // Copy one UTF-8 scalar (the input is valid UTF-8).
                    let len = utf8_len(b);
                    if let Some(builder) = &mut builder {
                        let chunk = self
                            .bytes
                            .get(self.pos..self.pos + len)
                            .and_then(|c| core::str::from_utf8(c).ok())
                            .ok_or_else(|| self.error("invalid UTF-8"))?;
                        builder.push_str(chunk);
                    }
                    self.pos += len;
                }
            }
        }
    }

    fn number(&mut self) -> Result<f64, ParseError> {
        let start = self.pos;
        self.number_token()?;
        let text = core::str::from_utf8(&self.bytes[start..self.pos]).expect("ASCII");
        // Correctly rounded; out-of-range magnitudes become ±inf or ±0 as in JS.
        text.parse().map_err(|_| self.error("bad number"))
    }

    fn number_token(&mut self) -> Result<(), ParseError> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.error("no number after minus sign")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("unterminated fractional number"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("exponent part is missing a number"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Ok(())
    }
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_the_last_envelope_history() {
        let raw =
            r#"{"entries":[ "escaped \"quote\" and } ]", {"history":"nested"}, -0, "\ud800" ]}"#;
        let bytes = format!(
            "\u{feff} {{ \"history\": false, \"proj\": {{\"layers\":[{{\"history\":[1]}}]}}, \"hi\\u0073tory\" : {raw}  , \"ws\": null }}"
        ).into_bytes();
        let mut expected = parse_project_file(&bytes).unwrap();
        let expected_history = expected.as_object_mut().unwrap().remove("history").unwrap();
        let (document, history) = parse_project_file_with_history(bytes).unwrap();
        assert_eq!(document, expected);
        let history = history.unwrap();
        let history = history.json();
        assert_eq!(history.as_str(), raw);
        assert_eq!(history.parse(), expected_history);
        let members = history.members().unwrap();
        let items = members[0].1.items().unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(
            items[1].parse().get("history").and_then(Value::as_str),
            Some("nested")
        );
        assert!(items[2].parse().as_f64().unwrap().is_sign_negative());
        assert_eq!(items[3].as_str(), r#""\ud800""#);
    }

    #[test]
    fn skipped_history_preserves_json_errors_and_ordinary_documents() {
        for text in [
            r#"{"proj":{},"history":{"entries":[1,]}}"#,
            r#"{"proj":{},"history":{"entries":[] ,}}"#,
            r#"{"proj":{},"history":"invalid \q","history":null}"#,
            r#"{"proj":{},"history":[00]}"#,
            r#"{"proj":{},"history":[1e+]}"#,
            r#"{"proj":{},"history":[0},"ws":{}}"#,
            r#"{"proj":{},"history":[] ,}"#,
            r#"{"proj":{},"history":[] } garbage"#,
        ] {
            let expected = parse_project_file(text.as_bytes()).unwrap_err();
            let actual = parse_project_file_with_history(text.as_bytes().to_vec())
                .err()
                .unwrap();
            assert_eq!(actual, expected, "{text}");
        }
        let deep = format!(
            "{{\"proj\":{{}},\"history\":{}}}",
            "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH)
        );
        assert!(parse_project_file_with_history(deep.into_bytes()).is_err());
        for bytes in [
            br#"{"proj":{"history":[true]}}"#.as_slice(),
            br#"{"proj":null,"history":0}"#,
            br#"{"name":"bare","history":[{"data":"unchanged"}]}"#,
        ] {
            let (document, history) = parse_project_file_with_history(bytes.to_vec()).unwrap();
            assert_eq!(document, parse_project_file(bytes).unwrap());
            assert!(history.is_none());
        }
        let bytes = b"{\"proj\":{},\"history\":\"\xff\"}";
        let (_, history) = parse_project_file_with_history(bytes.to_vec()).unwrap();
        assert_eq!(
            history.unwrap().json().parse(),
            parse_project_file(bytes)
                .unwrap()
                .get("history")
                .unwrap()
                .clone()
        );
    }

    #[test]
    fn member_order_is_object_keys_of_the_named_object() {
        let text = br#" {"v":"1","proj":{"layers":[{"assets":{"x":1}}],"name":"a\"}","assets":{"z":{"a":[1,"}"]},"m":1, "\u0061":null,"7":true,"m":2,"03":0,"1":-1.5e3}},"assets":{"no":1}} "#;
        let names = |path: &[&str]| {
            member_order(text, path).map(|keys| {
                keys.iter()
                    .map(|k| k.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            names(&["proj", "assets"]).unwrap(),
            ["1", "7", "z", "m", "a", "03"]
        );
        assert_eq!(names(&["assets"]).unwrap(), ["no"]);
        assert_eq!(names(&["proj", "missing"]), None);
        assert_eq!(names(&["v", "assets"]), None);
        assert_eq!(member_order(b"{}", &[]).unwrap(), Vec::<JsString>::new());
    }

    #[test]
    fn parses_javascript_values() {
        let v = parse(
            r#" {"a": [1, -0, 2.5e3, true, false, null], "b": "x\u00e9\ud83d\ude00", "a": 7} "#,
        )
        .unwrap();
        assert_eq!(v.get("a"), Some(&Value::Number(7.0))); // last duplicate wins
        assert_eq!(v.get("b").unwrap().as_str(), Some("xé😀"));
        let arr = parse("[-0, 1e400, -1e400, 1e-400]").unwrap();
        let arr = arr.as_array().unwrap();
        assert!(arr[0].as_f64().unwrap().is_sign_negative());
        assert_eq!(arr[1], Value::Number(f64::INFINITY));
        assert_eq!(arr[2], Value::Number(f64::NEG_INFINITY));
        assert_eq!(arr[3], Value::Number(0.0));
    }

    #[test]
    fn keeps_lone_surrogates() {
        let v = parse(r#""a\ud800b""#).unwrap();
        let s = v.as_js_string().unwrap();
        assert!(s.has_lone_surrogates());
        assert_eq!(
            s.utf16_units().collect::<Vec<_>>(),
            vec![0x61, 0xd800, 0x62]
        );
    }

    #[test]
    fn rejects_what_json_parse_rejects() {
        for text in [
            "",
            " ",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "01",
            "1.",
            ".5",
            "+1",
            "-",
            "1e",
            "NaN",
            "Infinity",
            "'a'",
            "\"\t\"",
            "\"\\x\"",
            "\"\\u12\"",
            "[1 2]",
            "{\"a\" 1}",
            "{a:1}",
            "tru",
            "nul",
            "1 2",
            "\u{feff}1",
            "[\"\u{1}\"]",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn file_text_drops_bom_and_replaces_invalid_utf8() {
        let v = parse_file_text(b"\xef\xbb\xbf\"a\xffb\"").unwrap();
        assert_eq!(v.as_str(), Some("a\u{fffd}b"));
        assert!(parse_bytes(b"\"a\xffb\"").is_err());
    }

    /// About 12 MB of layers of keyframes: units on both sides of their
    /// bounds, duplicate keys, escapes, and text outside any unit.
    fn large_document() -> String {
        let layer = |i: usize| {
            let frames: Vec<String> = (0..[3, 400, 9000][i % 3])
                .map(|k| format!(r#"{{"t":{k},"v":[{k}.25,-{i}e-3,"a\"\\\u00e9\ud800"],"t":{k}}}"#))
                .collect();
            format!(
                r#"{{"id":"L{i}","keys":[{}],"id":"M{i}","x":{{"y":[[],{{}}]}}}}"#,
                frames.join(",")
            )
        };
        let layers: Vec<String> = (0..60).map(layer).collect();
        format!(
            r#" {{ "name" : "p\n", "comps":{{"c":{{"layers":[ {} ]}}}}, "tail": [1, 2, 3] }} "#,
            layers.join(" , ")
        )
    }

    #[test]
    fn parallel_parsing_builds_the_same_tree() {
        let text = large_document();
        assert!(text.len() > PARALLEL_MIN_BYTES);
        assert!(units(text.as_bytes()).is_some_and(|units| units.len() > 8));
        let parallel = parse_bytes_parallel(text.as_bytes(), &mut ValueBuilder).unwrap();
        assert!(parallel == parse(&text).unwrap());
        assert_eq!(
            parallel
                .get("comps")
                .unwrap()
                .get("c")
                .unwrap()
                .get("layers")
                .unwrap()
                .as_array()
                .unwrap()[4]
                .get("id")
                .unwrap()
                .as_str(),
            Some("M4")
        );
    }

    /// The scan's word-at-a-time search finds the first quote or backslash
    /// a byte-by-byte search finds, whatever surrounds it.
    #[test]
    fn a_string_stops_at_its_first_quote_or_backslash() {
        let naive = |bytes: &[u8], i: usize| {
            (i..bytes.len()).find(|&k| bytes[k] == b'"' || bytes[k] == b'\\').unwrap_or(bytes.len())
        };
        let fill = [b'a', 0x00, 0x7f, 0x80, 0xff, b'!', b'#', b'[', 0xe9, b'\x01'];
        for len in 0..40 {
            for at in 0..=len {
                for stop in [b'"', b'\\'] {
                    let mut bytes: Vec<u8> = (0..len).map(|k| fill[k % fill.len()]).collect();
                    if at < len {
                        bytes[at] = stop;
                        // A second one later never wins.
                        if at + 3 < len {
                            bytes[at + 3] = b'"';
                        }
                    }
                    for from in 0..=len.min(at) {
                        assert_eq!(super::string_stop(&bytes, from), naive(&bytes, from), "{bytes:?} from {from}");
                    }
                }
            }
        }
    }

    /// A large file reads as the same value on several threads, with a byte
    /// order mark and with invalid UTF-8 decoded as `TextDecoder` does.
    #[test]
    fn a_large_file_parses_to_the_same_value() {
        let text = large_document();
        let mut file = vec![0xef, 0xbb, 0xbf];
        file.extend_from_slice(text.as_bytes());
        assert!(parse_file_text(&file).unwrap() == parse(&text).unwrap());
        // An invalid byte inside a string becomes U+FFFD.
        let at = text.find("\"M4\"").unwrap() + 2;
        let mut broken = text.clone().into_bytes();
        broken[at] = 0xff;
        let lossy = String::from_utf8_lossy(&broken).into_owned();
        assert!(parse_file_text(&broken).unwrap() == parse(&lossy).unwrap());
        // A malformed file reports the sequential parse's error.
        let cut = &text.trim_end().as_bytes()[..text.trim_end().len() - 1];
        assert_eq!(
            parse_file_text(cut).unwrap_err(),
            parse(core::str::from_utf8(cut).unwrap()).unwrap_err()
        );
    }

    /// Feeds `text` to a scanner in pieces of the given sizes, keeping only
    /// the bytes it still needs, as a stream reader does: every unit, and the
    /// text each one had when it was handed out.
    fn scan_in_pieces(text: &[u8], sizes: &[usize]) -> Option<Vec<(Unit, Vec<u8>)>> {
        let mut scanner = UnitScanner::default();
        let (mut kept, mut base, mut at, mut out) = (Vec::new(), 0, 0, Vec::new());
        let mut take = |units: Vec<Unit>, kept: &Vec<u8>, base: usize| {
            for unit in units {
                assert!(unit.start >= base, "a unit's text was dropped");
                out.push((unit, kept[unit.start - base..unit.end - base].to_vec()));
            }
        };
        for &size in sizes.iter().cycle() {
            if at >= text.len() {
                break;
            }
            let piece = &text[at..(at + size).min(text.len())];
            at += piece.len();
            kept.extend_from_slice(piece);
            let units = scanner.feed(piece);
            take(units, &kept, base);
            let from = scanner.needed_from();
            kept.drain(..from - base);
            base = from;
        }
        let rest = scanner.finish()?;
        take(rest, &kept, base);
        Some(out)
    }

    #[test]
    fn units_found_as_the_text_arrives_are_the_units_of_the_whole_text() {
        let text = large_document();
        let whole = units(text.as_bytes()).unwrap();
        for sizes in [
            &[7usize, 1 << 12, 1, 3][..],
            &[1 << 20],
            &[text.len()],
            &[65_537, 13],
        ] {
            let scanned = scan_in_pieces(text.as_bytes(), sizes).unwrap();
            assert_eq!(
                scanned.iter().map(|(unit, _)| *unit).collect::<Vec<_>>(),
                whole,
                "{sizes:?}"
            );
            for (unit, kept) in &scanned {
                assert_eq!(kept.as_slice(), &text.as_bytes()[unit.start..unit.end]);
            }
        }
        // Malformed text: no units at the end.
        assert!(scan_in_pieces(&text.as_bytes()[..text.len() - 3], &[1 << 16]).is_none());
        assert!(scan_in_pieces(b"[1]]", &[1]).is_none());
    }

    #[test]
    fn prebuilt_units_build_the_same_tree_and_mismatched_ones_are_parsed_again() {
        let text = large_document();
        let bytes = text.as_bytes();
        let expected = parse(&text).unwrap();
        let prebuilt = |change: &dyn Fn(usize, &mut Prebuilt<Value>)| -> Vec<Prebuilt<Value>> {
            scan_in_pieces(bytes, &[1 << 16])
                .unwrap()
                .into_iter()
                .enumerate()
                .map(|(i, (unit, text))| {
                    let value = parse_unit_with(&text, unit.depth, &mut ValueBuilder).unwrap();
                    let digest = crate::hash::sha256(&text);
                    let mut p = Prebuilt {
                        unit,
                        digest,
                        value,
                    };
                    change(i, &mut p);
                    p
                })
                .collect()
        };
        // Every unit given: the text is not scanned again.
        assert!(
            parse_bytes_parallel_prebuilt(bytes, &mut ValueBuilder, prebuilt(&|_, _| {}), true)
                .unwrap()
                == expected
        );
        // A unit whose text was not the bytes there (another file, a changed
        // byte) is never used, though its value would place.
        let stale = prebuilt(&|i, p| {
            if i == 3 {
                p.digest[5] ^= 1;
                p.value = Value::Null;
            }
        });
        assert!(
            parse_bytes_parallel_prebuilt(bytes, &mut ValueBuilder, stale, true).unwrap()
                == expected
        );
        // Some units given, the rest scanned and parsed here.
        let some: Vec<_> = prebuilt(&|_, _| {}).into_iter().step_by(3).collect();
        assert!(
            parse_bytes_parallel_prebuilt(bytes, &mut ValueBuilder, some, false).unwrap()
                == expected
        );
        // A unit list that cannot be placed falls back to one thread.
        let mut moved = prebuilt(&|_, _| {});
        moved[2].unit.start += 1;
        assert!(
            parse_bytes_parallel_prebuilt(bytes, &mut ValueBuilder, moved, true).unwrap()
                == expected
        );
        // A unit's own text must be one whole value.
        assert!(parse_unit_with(b"[1,2] ", 0, &mut ValueBuilder).is_none());
        assert!(parse_unit_with(b"[\"\xff\"]", 0, &mut ValueBuilder).is_none());
    }

    #[test]
    fn parallel_parsing_reports_the_sequential_error() {
        let text = large_document();
        let at = |needle: &str, nth: usize| text.match_indices(needle).nth(nth).unwrap().0;
        let mut broken = Vec::new();
        // Inside a unit: a bad token, a control character, a mismatched
        // bracket, an unterminated document.
        for (needle, nth, with) in [
            (r#""t":7,"#, 25, "\"t\":07,"),
            (r#""t":8,"#, 30, "\"t\":\"\u{1}\","),
            ("]}", 50, "}}"),
            ("]", 30, "]]"),
        ] {
            let mut t = text.clone();
            let i = at(needle, nth);
            t.replace_range(i..i + needle.len(), with);
            broken.push(t);
        }
        // In the text around the units.
        let mut t = text.clone();
        t.replace_range(at(r#""tail""#, 0)..at(r#""tail""#, 0) + 6, "tail");
        broken.push(t);
        broken.push(text[..text.len() - 3].to_owned());
        broken.push(text.replacen(
            r#""keys":["#,
            &format!(r#""keys":{}["#, "[".repeat(MAX_DEPTH)),
            1,
        ));
        for t in broken {
            let sequential = parse(&t).unwrap_err();
            assert_eq!(
                parse_bytes_parallel(t.as_bytes(), &mut ValueBuilder).unwrap_err(),
                sequential
            );
        }
    }

    #[test]
    fn bounds_nesting() {
        let deep = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(parse(&deep).is_ok());
        let deeper = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert_eq!(parse(&deeper).unwrap_err().message, "JSON nests too deeply");
    }
}
