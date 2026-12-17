//! JSON handling that reproduces the exact bytes Go's `encoding/json`
//! produces for this CLI: `json.Indent`, `json.Valid`, `json.Marshal` of
//! strings and raw messages, and the `map[string]any` round trip.
//!
//! Responses are passed through as raw bytes; only the few documents the CLI
//! inspects are parsed into [`Value`].

/// Go's scanner rejects documents nested deeper than this.
const MAX_DEPTH: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// The number's literal text, unchanged.
    Num(String),
    Str(String),
    Arr(Vec<Value>),
    /// Members in document order; duplicates are kept.
    Obj(Vec<(String, Value)>),
}

impl Value {
    /// The last member named `key`, as Go's decoders keep the last duplicate.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(m) => m.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The JSON type name Go uses in unmarshal errors.
    pub fn go_kind(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Arr(_) => "array",
            Value::Obj(_) => "object",
        }
    }
}

#[inline]
fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

#[inline]
fn skip_ws(src: &[u8], mut i: usize) -> usize {
    while i < src.len() && is_ws(src[i]) {
        i += 1;
    }
    i
}

/// Returns the index after a valid string starting at `i` (which must be `"`).
#[inline]
fn scan_string(src: &[u8], mut i: usize) -> Option<usize> {
    i += 1;
    loop {
        let c = *src.get(i)?;
        match c {
            b'"' => return Some(i + 1),
            b'\\' => {
                let e = *src.get(i + 1)?;
                match e {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => i += 2,
                    b'u' => {
                        let h = src.get(i + 2..i + 6)?;
                        if !h.iter().all(u8::is_ascii_hexdigit) {
                            return None;
                        }
                        i += 6;
                    }
                    _ => return None,
                }
            }
            0..=0x1f => return None,
            _ => i += 1,
        }
    }
}

/// Returns the index after a valid number starting at `i`.
#[inline]
fn scan_number(src: &[u8], mut i: usize) -> Option<usize> {
    if src.get(i) == Some(&b'-') {
        i += 1;
    }
    match src.get(i)? {
        b'0' => i += 1,
        b'1'..=b'9' => {
            i += 1;
            while i < src.len() && src[i].is_ascii_digit() {
                i += 1;
            }
        }
        _ => return None,
    }
    if src.get(i) == Some(&b'.') {
        i += 1;
        if !src.get(i)?.is_ascii_digit() {
            return None;
        }
        while i < src.len() && src[i].is_ascii_digit() {
            i += 1;
        }
    }
    if matches!(src.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(src.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !src.get(i)?.is_ascii_digit() {
            return None;
        }
        while i < src.len() && src[i].is_ascii_digit() {
            i += 1;
        }
    }
    Some(i)
}

#[inline]
fn scan_literal(src: &[u8], i: usize) -> Option<usize> {
    let lit: &[u8] = match src[i] {
        b't' => b"true",
        b'f' => b"false",
        _ => b"null",
    };
    if src.get(i..i + lit.len())? == lit {
        Some(i + lit.len())
    } else {
        None
    }
}

/// Receives the structure of a document as it is validated.
trait Sink {
    fn open(&mut self, c: u8);
    /// Called for the first member/element of a non-empty container.
    fn first(&mut self, depth: usize);
    fn comma(&mut self, depth: usize);
    fn colon(&mut self);
    fn close(&mut self, c: u8, depth: usize, empty: bool);
    fn scalar(&mut self, bytes: &[u8]);
}

struct NoSink;
impl Sink for NoSink {
    fn open(&mut self, _: u8) {}
    fn first(&mut self, _: usize) {}
    fn comma(&mut self, _: usize) {}
    fn colon(&mut self) {}
    fn close(&mut self, _: u8, _: usize, _: bool) {}
    fn scalar(&mut self, _: &[u8]) {}
}

/// Validates one JSON value starting at `start` (after optional whitespace)
/// and returns the index after it. Whitespace after it is not consumed.
fn walk<S: Sink>(src: &[u8], start: usize, sink: &mut S) -> Option<usize> {
    let mut stack: Vec<u8> = Vec::new();
    let mut i = skip_ws(src, start);
    'value: loop {
        // Parse one value at i.
        let c = *src.get(i)?;
        match c {
            b'{' | b'[' => {
                if stack.len() >= MAX_DEPTH {
                    return None;
                }
                stack.push(c);
                sink.open(c);
                i = skip_ws(src, i + 1);
                let close = if c == b'{' { b'}' } else { b']' };
                if src.get(i) == Some(&close) {
                    stack.pop();
                    sink.close(close, stack.len(), true);
                    i += 1;
                } else {
                    sink.first(stack.len());
                    if c == b'{' {
                        i = member_key(src, i, sink)?;
                    }
                    continue 'value;
                }
            }
            b'"' => {
                let end = scan_string(src, i)?;
                sink.scalar(&src[i..end]);
                i = end;
            }
            b't' | b'f' | b'n' => {
                let end = scan_literal(src, i)?;
                sink.scalar(&src[i..end]);
                i = end;
            }
            b'-' | b'0'..=b'9' => {
                let end = scan_number(src, i)?;
                sink.scalar(&src[i..end]);
                i = end;
            }
            _ => return None,
        }
        // After a value: close containers or move to the next element.
        loop {
            let Some(&top) = stack.last() else {
                return Some(i);
            };
            i = skip_ws(src, i);
            let c = *src.get(i)?;
            let close = if top == b'{' { b'}' } else { b']' };
            if c == b',' {
                sink.comma(stack.len());
                i = skip_ws(src, i + 1);
                if top == b'{' {
                    i = member_key(src, i, sink)?;
                }
                continue 'value;
            } else if c == close {
                stack.pop();
                sink.close(close, stack.len(), false);
                i += 1;
            } else {
                return None;
            }
        }
    }
}

/// Parses `"key"` `:` at `i` and returns the index of the member value.
fn member_key<S: Sink>(src: &[u8], i: usize, sink: &mut S) -> Option<usize> {
    if src.get(i) != Some(&b'"') {
        return None;
    }
    let end = scan_string(src, i)?;
    sink.scalar(&src[i..end]);
    let j = skip_ws(src, end);
    if src.get(j) != Some(&b':') {
        return None;
    }
    sink.colon();
    Some(skip_ws(src, j + 1))
}

/// Go's `json.Valid`.
pub fn valid(src: &[u8]) -> bool {
    match walk(src, 0, &mut NoSink) {
        Some(end) => skip_ws(src, end) == src.len(),
        None => false,
    }
}

struct IndentSink<'a> {
    out: &'a mut Vec<u8>,
}

impl IndentSink<'_> {
    #[inline]
    fn newline(&mut self, depth: usize) {
        self.out.push(b'\n');
        for _ in 0..depth {
            self.out.extend_from_slice(b"  ");
        }
    }
}

impl Sink for IndentSink<'_> {
    fn open(&mut self, c: u8) {
        self.out.push(c);
    }
    fn first(&mut self, depth: usize) {
        self.newline(depth);
    }
    fn comma(&mut self, depth: usize) {
        self.out.push(b',');
        self.newline(depth);
    }
    fn colon(&mut self) {
        self.out.extend_from_slice(b": ");
    }
    fn close(&mut self, c: u8, depth: usize, empty: bool) {
        if !empty {
            self.newline(depth);
        }
        self.out.push(c);
    }
    fn scalar(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
}

/// Go's `json.Indent(dst, src, "", "  ")`, appending to `out`. On invalid
/// input `out` is left unchanged and `false` is returned.
pub fn indent_into(src: &[u8], out: &mut Vec<u8>) -> bool {
    let len = out.len();
    let ok = {
        let mut sink = IndentSink { out };
        match walk(src, 0, &mut sink) {
            Some(end) if skip_ws(src, end) == src.len() => {
                // Like json.Indent, discard leading whitespace but keep the suffix.
                sink.out.extend_from_slice(&src[end..]);
                true
            }
            _ => false,
        }
    };
    if !ok {
        out.truncate(len);
    }
    ok
}

/// Copies valid JSON without insignificant whitespace, as Go does when it
/// marshals a `json.RawMessage`. With `html`, `<`, `>`, `&`, U+2028 and
/// U+2029 are escaped as `json.Marshal` does.
pub fn compact_into(src: &[u8], out: &mut Vec<u8>, html: bool) {
    let mut in_str = false;
    let mut i = 0;
    while i < src.len() {
        let c = src[i];
        if in_str {
            match c {
                b'\\' => {
                    out.push(c);
                    if let Some(&n) = src.get(i + 1) {
                        out.push(n);
                    }
                    i += 2;
                    continue;
                }
                b'"' => in_str = false,
                b'<' | b'>' | b'&' if html => {
                    push_u00(out, c);
                    i += 1;
                    continue;
                }
                0xE2 if html
                    && src.get(i + 1) == Some(&0x80)
                    && matches!(src.get(i + 2), Some(0xA8 | 0xA9)) =>
                {
                    out.extend_from_slice(b"\\u202");
                    out.push(HEX[(src[i + 2] & 0xF) as usize]);
                    i += 3;
                    continue;
                }
                _ => {}
            }
            out.push(c);
        } else if !is_ws(c) {
            if c == b'"' {
                in_str = true;
            }
            out.push(c);
        }
        i += 1;
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn push_u00(out: &mut Vec<u8>, b: u8) {
    out.extend_from_slice(b"\\u00");
    out.push(HEX[(b >> 4) as usize]);
    out.push(HEX[(b & 0xF) as usize]);
}

/// Go's `appendString`: writes `s` as a JSON string. Invalid UTF-8 becomes
/// `\ufffd`; U+2028 and U+2029 are always escaped; `html` escapes `<>&`.
pub fn write_str(out: &mut Vec<u8>, s: &[u8], html: bool) {
    out.push(b'"');
    let mut start = 0;
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        if b < 0x80 {
            let safe =
                b >= 0x20 && b != b'"' && b != b'\\' && !(html && matches!(b, b'<' | b'>' | b'&'));
            if safe {
                i += 1;
                continue;
            }
            out.extend_from_slice(&s[start..i]);
            match b {
                b'\\' | b'"' => {
                    out.push(b'\\');
                    out.push(b);
                }
                0x08 => out.extend_from_slice(b"\\b"),
                0x0c => out.extend_from_slice(b"\\f"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b'\r' => out.extend_from_slice(b"\\r"),
                b'\t' => out.extend_from_slice(b"\\t"),
                _ => push_u00(out, b),
            }
            i += 1;
            start = i;
            continue;
        }
        match decode_rune(&s[i..]) {
            None => {
                out.extend_from_slice(&s[start..i]);
                out.extend_from_slice(b"\\ufffd");
                i += 1;
                start = i;
            }
            Some((c, size)) => {
                if c == '\u{2028}' || c == '\u{2029}' {
                    out.extend_from_slice(&s[start..i]);
                    out.extend_from_slice(b"\\u202");
                    out.push(HEX[(c as u32 & 0xF) as usize]);
                    i += size;
                    start = i;
                    continue;
                }
                i += size;
            }
        }
    }
    out.extend_from_slice(&s[start..]);
    out.push(b'"');
}

/// Decodes one UTF-8 sequence as Go's `utf8.DecodeRune` does; `None` means
/// an invalid byte (Go's `RuneError` with width 1).
pub fn decode_rune(s: &[u8]) -> Option<(char, usize)> {
    let b0 = *s.first()?;
    if b0 < 0x80 {
        return Some((b0 as char, 1));
    }
    let (len, min, init) = match b0 {
        0xC2..=0xDF => (2, 0x80, (b0 & 0x1F) as u32),
        0xE0..=0xEF => (3, 0x800, (b0 & 0x0F) as u32),
        0xF0..=0xF4 => (4, 0x10000, (b0 & 0x07) as u32),
        _ => return None,
    };
    if s.len() < len {
        return None;
    }
    let mut cp = init;
    for &b in &s[1..len] {
        if b & 0xC0 != 0x80 {
            return None;
        }
        cp = (cp << 6) | (b & 0x3F) as u32;
    }
    if cp < min || cp > 0x10FFFF || (0xD800..=0xDFFF).contains(&cp) {
        return None;
    }
    char::from_u32(cp).map(|c| (c, len))
}

/// Decodes the JSON string literal `lit` (including quotes) the way Go's
/// decoder does: bad surrogates and invalid UTF-8 become U+FFFD.
pub fn unquote(lit: &[u8]) -> String {
    let s = &lit[1..lit.len() - 1];
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        if b == b'\\' {
            let e = s[i + 1];
            i += 2;
            let c = match e {
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'u' => {
                    let r = hex4(&s[i..i + 4]);
                    i += 4;
                    if (0xD800..0xDC00).contains(&r) {
                        // A high surrogate must be followed by a low one.
                        if s.get(i) == Some(&b'\\') && s.get(i + 1) == Some(&b'u') {
                            let r2 = hex4(&s[i + 2..i + 6]);
                            if (0xDC00..0xE000).contains(&r2) {
                                i += 6;
                                let cp = 0x10000 + ((r - 0xD800) << 10) + (r2 - 0xDC00);
                                out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                continue;
                            }
                        }
                        '\u{FFFD}'
                    } else {
                        char::from_u32(r).unwrap_or('\u{FFFD}')
                    }
                }
                other => other as char,
            };
            out.push(c);
            continue;
        }
        if b < 0x80 {
            out.push(b as char);
            i += 1;
            continue;
        }
        match decode_rune(&s[i..]) {
            Some((c, n)) => {
                out.push(c);
                i += n;
            }
            None => {
                out.push('\u{FFFD}');
                i += 1;
            }
        }
    }
    out
}

fn hex4(h: &[u8]) -> u32 {
    h.iter().fold(0, |acc, &c| {
        (acc << 4) | (c as char).to_digit(16).unwrap_or(0)
    })
}

/// Parses a complete document into a [`Value`], or `None` when it is not
/// valid JSON (by Go's rules).
pub fn parse(src: &[u8]) -> Option<Value> {
    if !valid(src) {
        return None;
    }
    let mut b = Builder {
        stack: Vec::new(),
        keys: Vec::new(),
        result: None,
    };
    walk(src, 0, &mut b)?;
    b.result
}

struct Builder {
    stack: Vec<Value>,
    keys: Vec<Option<String>>,
    result: Option<Value>,
}

impl Builder {
    fn push_value(&mut self, v: Value) {
        match self.stack.last_mut() {
            None => self.result = Some(v),
            Some(Value::Arr(a)) => a.push(v),
            Some(Value::Obj(m)) => {
                let k = self
                    .keys
                    .last_mut()
                    .and_then(Option::take)
                    .unwrap_or_default();
                m.push((k, v));
            }
            Some(_) => unreachable!(),
        }
    }
}

impl Sink for Builder {
    fn open(&mut self, c: u8) {
        self.stack.push(if c == b'{' {
            Value::Obj(Vec::new())
        } else {
            Value::Arr(Vec::new())
        });
        self.keys.push(None);
    }
    fn first(&mut self, _: usize) {}
    fn comma(&mut self, _: usize) {}
    fn colon(&mut self) {}
    fn close(&mut self, _: u8, _: usize, _: bool) {
        self.keys.pop();
        if let Some(v) = self.stack.pop() {
            self.push_value(v);
        }
    }
    fn scalar(&mut self, bytes: &[u8]) {
        // A string directly inside an object without a pending key is a key.
        if matches!(self.stack.last(), Some(Value::Obj(_)))
            && self.keys.last().is_some_and(Option::is_none)
            && bytes[0] == b'"'
        {
            *self.keys.last_mut().unwrap() = Some(unquote(bytes));
            return;
        }
        let v = match bytes[0] {
            b'"' => Value::Str(unquote(bytes)),
            b't' => Value::Bool(true),
            b'f' => Value::Bool(false),
            b'n' => Value::Null,
            _ => Value::Num(String::from_utf8_lossy(bytes).into_owned()),
        };
        self.push_value(v);
    }
}

/// Splits a valid top-level JSON object into its members with raw values,
/// as Go's `map[string]json.RawMessage` (duplicates kept, in order).
pub fn raw_members(src: &[u8]) -> Option<Vec<(String, &[u8])>> {
    if !valid(src) {
        return None;
    }
    let mut i = skip_ws(src, 0);
    if src.get(i) != Some(&b'{') {
        return None;
    }
    let mut out = Vec::new();
    i = skip_ws(src, i + 1);
    if src.get(i) == Some(&b'}') {
        return Some(out);
    }
    loop {
        let kend = scan_string(src, i)?;
        let key = unquote(&src[i..kend]);
        i = skip_ws(src, kend) + 1;
        let vstart = skip_ws(src, i);
        let vend = walk(src, vstart, &mut NoSink)?;
        out.push((key, &src[vstart..vend]));
        i = skip_ws(src, vend);
        match src.get(i)? {
            b',' => i = skip_ws(src, i + 1),
            _ => return Some(out),
        }
    }
}

/// Splits a valid JSON array into raw element slices.
pub fn raw_elements(src: &[u8]) -> Option<Vec<&[u8]>> {
    let mut i = skip_ws(src, 0);
    if src.get(i) != Some(&b'[') {
        return None;
    }
    let mut out = Vec::new();
    i = skip_ws(src, i + 1);
    if src.get(i) == Some(&b']') {
        return Some(out);
    }
    loop {
        let end = walk(src, i, &mut NoSink)?;
        out.push(&src[i..end]);
        i = skip_ws(src, end);
        match src.get(i)? {
            b',' => i = skip_ws(src, i + 1),
            _ => return Some(out),
        }
    }
}

/// Go's `float64` text for `json.Marshal`.
pub fn go_float(f: f64) -> String {
    let abs = f.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        let s = format!("{f:e}");
        match s.split_once('e') {
            Some((m, e)) if e.starts_with('-') => format!("{m}e-{}", &e[1..]),
            Some((m, e)) => format!("{m}e+{e}"),
            None => s,
        }
    } else {
        format!("{f}")
    }
}

/// Encodes the result of Go's `json.Unmarshal` into `any` followed by
/// `json.Marshal`: numbers become float64, object keys are sorted and
/// deduplicated. Returns `None` when a number overflows float64.
pub fn write_go_any(out: &mut Vec<u8>, v: &Value, html: bool) -> Option<()> {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Num(n) => {
            let f: f64 = n.parse().ok()?;
            if f.is_infinite() {
                return None;
            }
            out.extend_from_slice(go_float(f).as_bytes());
        }
        Value::Str(s) => write_str(out, s.as_bytes(), html),
        Value::Arr(a) => {
            out.push(b'[');
            for (i, e) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_go_any(out, e, html)?;
            }
            out.push(b']');
        }
        Value::Obj(m) => {
            let mut sorted: Vec<&(String, Value)> = Vec::with_capacity(m.len());
            for (idx, kv) in m.iter().enumerate() {
                // Keep only the last occurrence of each key.
                if !m[idx + 1..].iter().any(|(k, _)| *k == kv.0) {
                    sorted.push(kv);
                }
            }
            sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push(b'{');
            for (i, (k, val)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_str(out, k.as_bytes(), html);
                out.push(b':');
                write_go_any(out, val, html)?;
            }
            out.push(b'}');
        }
    }
    Some(())
}

/// A small builder for JSON objects with Go `json.Marshal` escaping.
pub struct Obj {
    buf: Vec<u8>,
    html: bool,
}

impl Obj {
    pub fn new() -> Self {
        Self::with_html(true)
    }

    pub fn with_html(html: bool) -> Self {
        Obj {
            buf: vec![b'{'],
            html,
        }
    }

    fn key(&mut self, k: &str) {
        if self.buf.len() > 1 {
            self.buf.push(b',');
        }
        write_str(&mut self.buf, k.as_bytes(), self.html);
        self.buf.push(b':');
    }

    pub fn str(mut self, k: &str, v: &str) -> Self {
        self.key(k);
        write_str(&mut self.buf, v.as_bytes(), self.html);
        self
    }

    pub fn bool(mut self, k: &str, v: bool) -> Self {
        self.key(k);
        self.buf
            .extend_from_slice(if v { b"true" } else { b"false" });
        self
    }

    pub fn strs(mut self, k: &str, v: Option<&[String]>) -> Self {
        self.key(k);
        match v {
            None => self.buf.extend_from_slice(b"null"),
            Some(v) => {
                self.buf.push(b'[');
                for (i, s) in v.iter().enumerate() {
                    if i > 0 {
                        self.buf.push(b',');
                    }
                    write_str(&mut self.buf, s.as_bytes(), self.html);
                }
                self.buf.push(b']');
            }
        }
        self
    }

    /// Embeds an already-encoded JSON value (compacted, as Go does for
    /// `json.RawMessage`).
    pub fn raw(mut self, k: &str, v: &[u8]) -> Self {
        self.key(k);
        if v.is_empty() {
            self.buf.extend_from_slice(b"null");
        } else {
            let html = self.html;
            compact_into(v, &mut self.buf, html);
        }
        self
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.buf.push(b'}');
        self.buf
    }
}

/// Go's `strconv.Quote` (used by `%q`), which is not always valid JSON.
pub fn go_quote(s: &[u8]) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut i = 0;
    while i < s.len() {
        match decode_rune(&s[i..]) {
            None => {
                out.push_str(&format!("\\x{:02x}", s[i]));
                i += 1;
            }
            Some((c, n)) => {
                i += n;
                match c {
                    '"' | '\\' => {
                        out.push('\\');
                        out.push(c);
                    }
                    c if go_is_print(c) => out.push(c),
                    '\u{7}' => out.push_str("\\a"),
                    '\u{8}' => out.push_str("\\b"),
                    '\u{c}' => out.push_str("\\f"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{b}' => out.push_str("\\v"),
                    c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                        out.push_str(&format!("\\x{:02x}", c as u32))
                    }
                    c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push_str(&format!("\\U{:08x}", c as u32)),
                }
            }
        }
    }
    out.push('"');
    out
}

/// Approximates Go's `strconv.IsPrint`: everything except controls, format
/// characters, private use, non-ASCII spaces and line/paragraph separators.
fn go_is_print(c: char) -> bool {
    let u = c as u32;
    if u < 0x80 {
        return (0x20..0x7f).contains(&u);
    }
    !matches!(u,
        0x80..=0xA0 | 0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2
        | 0x1680 | 0x180E | 0x2000..=0x200F | 0x2028..=0x202F | 0x205F..=0x2064
        | 0x2066..=0x206F | 0x3000 | 0xD800..=0xF8FF | 0xFEFF | 0xFFF9..=0xFFFB
        | 0xFFFE..=0xFFFF | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F | 0xF0000..=0x10FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ind(s: &str) -> Option<String> {
        let mut out = Vec::new();
        indent_into(s.as_bytes(), &mut out).then(|| String::from_utf8(out).unwrap())
    }

    #[test]
    fn indent_matches_go() {
        assert_eq!(
            ind(r#" {"a" : [1, {}, [ ], "x y"],"b":{"c":null}} "#).unwrap(),
            "{\n  \"a\": [\n    1,\n    {},\n    [],\n    \"x y\"\n  ],\n  \"b\": {\n    \"c\": null\n  }\n} "
        );
        assert_eq!(ind("1.5e+3").unwrap(), "1.5e+3");
        for bad in [
            "",
            "01",
            "1.",
            "-",
            "[1,]",
            "{\"a\"}",
            "tru",
            "\"\\x\"",
            "\"a\nb\"",
            "1 2",
            "\u{feff}1",
        ] {
            assert!(ind(bad).is_none(), "{bad:?} should be invalid");
        }
        let deep_ok = "[".repeat(10_000) + &"]".repeat(10_000);
        assert!(valid(deep_ok.as_bytes()));
        let deep_bad = "[".repeat(10_001) + &"]".repeat(10_001);
        assert!(!valid(deep_bad.as_bytes()));
    }

    #[test]
    fn escaping_matches_go() {
        let mut out = Vec::new();
        write_str(&mut out, b"<a&b>\x01\x08\x7f\xff\xe2\x80\xa8", true);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\"\\u003ca\\u0026b\\u003e\\u0001\\b\x7f\\ufffd\\u2028\""
        );
        let mut out = Vec::new();
        compact_into(b"{ \"a\" : \"<\\\"&\xe2\x80\xa9\" }", &mut out, true);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"a":"\u003c\"\u0026\u2029"}"#
        );
    }

    #[test]
    fn go_any_round_trip() {
        let v =
            parse(br#"{"b":1,"a":[1e21,0.0000001,12345678901234567890,-0,1.0],"b":"x"}"#).unwrap();
        let mut out = Vec::new();
        write_go_any(&mut out, &v, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"a":[1e+21,1e-7,12345678901234567000,-0,1],"b":"x"}"#
        );
        assert!(write_go_any(&mut Vec::new(), &parse(b"[1e400]").unwrap(), false).is_none());
    }

    #[test]
    fn unquote_matches_go() {
        assert_eq!(
            unquote(br#""\ud83d\ude00 \ud800x \u00e9""#),
            "\u{1F600} \u{FFFD}x \u{e9}"
        );
        assert_eq!(unquote(b"\"a\xffb\""), "a\u{FFFD}b");
    }

    #[test]
    fn quote_matches_go() {
        assert_eq!(
            go_quote(b"a\"b\\c\n\x01\xff\xc3\xa9\xc2\xa0"),
            r#""a\"b\\c\n\x01\xffé\u00a0""#
        );
    }
}
