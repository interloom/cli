//! Ports of the Go standard library behavior the CLI exposes to users:
//! `strconv` parsing (flag values), `encoding/csv` (slice flags), and
//! `net/url` escaping (request paths and queries).

use crate::json::go_quote;

fn num_error(func: &str, s: &str, what: &str) -> String {
    format!("strconv.{func}: parsing {}: {what}", go_quote(s.as_bytes()))
}

fn underscore_ok(s: &str) -> bool {
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let b = s.as_bytes();
    let mut saw = b'^';
    let mut i = 0;
    let mut hex = false;
    if b.len() >= 2 && b[0] == b'0' && matches!(b[1].to_ascii_lowercase(), b'b' | b'o' | b'x') {
        i = 2;
        saw = b'0';
        hex = b[1].eq_ignore_ascii_case(&b'x');
    }
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_digit() || (hex && c.is_ascii_hexdigit()) {
            saw = b'0';
        } else if c == b'_' {
            if saw != b'0' {
                return false;
            }
            saw = b'_';
        } else {
            if saw == b'_' {
                return false;
            }
            saw = b'!';
        }
        i += 1;
    }
    saw != b'_'
}

/// `strconv.ParseInt(s, 0, 64)`, converted to Go's platform `int`.
pub fn parse_go_int(s0: &str) -> Result<i64, String> {
    const F: &str = "ParseInt";
    let syntax = || num_error(F, s0, "invalid syntax");
    let range = || num_error(F, s0, "value out of range");
    if s0.is_empty() {
        return Err(syntax());
    }
    let (neg, s) = match s0.as_bytes()[0] {
        b'+' => (false, &s0[1..]),
        b'-' => (true, &s0[1..]),
        _ => (false, s0),
    };
    if s.is_empty() {
        return Err(syntax());
    }
    let b = s.as_bytes();
    let (base, digits) = if b[0] == b'0' {
        match b.get(1).map(u8::to_ascii_lowercase) {
            Some(b'b') if b.len() >= 3 => (2u64, &b[2..]),
            Some(b'o') if b.len() >= 3 => (8, &b[2..]),
            Some(b'x') if b.len() >= 3 => (16, &b[2..]),
            _ => (8, &b[1..]),
        }
    } else {
        (10, b)
    };
    let max_val = u64::MAX;
    let cutoff = max_val / base + 1;
    let mut n: u64 = 0;
    let mut underscores = false;
    for &c in digits {
        let d = match c {
            b'_' => {
                underscores = true;
                continue;
            }
            b'0'..=b'9' => c - b'0',
            _ if c.is_ascii_alphabetic() => c.to_ascii_lowercase() - b'a' + 10,
            _ => return Err(syntax()),
        };
        if d as u64 >= base {
            return Err(syntax());
        }
        if n >= cutoff {
            return Err(range());
        }
        n *= base;
        let n1 = n.wrapping_add(d as u64);
        if n1 < n {
            return Err(range());
        }
        n = n1;
    }
    if underscores && !underscore_ok(s) {
        return Err(syntax());
    }
    let cutoff = 1u64 << 63;
    let v = if neg {
        if n > cutoff {
            return Err(range());
        }
        (n as i64).wrapping_neg()
    } else {
        if n >= cutoff {
            return Err(range());
        }
        n as i64
    };
    // pflag stores the int64 in Go's `int`, which is 32 bits on 32-bit targets.
    Ok(v as isize as i64)
}

/// `strconv.ParseBool`.
pub fn parse_go_bool(s: &str) -> Result<bool, String> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
        _ => Err(num_error("ParseBool", s, "invalid syntax")),
    }
}

/// `strconv.ParseFloat(s, 64)`.
pub fn parse_go_float(s0: &str) -> Result<f64, String> {
    const F: &str = "ParseFloat";
    let syntax = || num_error(F, s0, "invalid syntax");
    let (neg, s) = match s0.as_bytes().first() {
        Some(b'+') => (false, &s0[1..]),
        Some(b'-') => (true, &s0[1..]),
        _ => (false, s0),
    };
    let lower = s.to_ascii_lowercase();
    if lower == "inf" || lower == "infinity" {
        return Ok(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if lower == "nan" && s.len() == s0.len() {
        return Ok(f64::NAN);
    }
    let b = s.as_bytes();
    if b.len() > 2 && b[0] == b'0' && (b[1] | 0x20) == b'x' {
        let v = parse_hex_float(&b[2..]).ok_or_else(syntax)?;
        if !underscore_ok(s) {
            return Err(syntax());
        }
        if v.is_infinite() {
            return Err(num_error(F, s0, "value out of range"));
        }
        return Ok(if neg { -v } else { v });
    }
    // Decimal: digits [. digits] [e [sign] digits], at least one mantissa digit.
    let mut i = 0;
    let mut mant = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        mant += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            mant += 1;
        }
    }
    if mant == 0 {
        return Err(syntax());
    }
    if i < b.len() && (b[i] | 0x20) == b'e' {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return Err(syntax());
        }
    }
    if i != b.len() {
        return Err(syntax());
    }
    let v: f64 = s.parse().map_err(|_| syntax())?;
    if v.is_infinite() {
        return Err(num_error(F, s0, "value out of range"));
    }
    Ok(if neg { -v } else { v })
}

fn parse_hex_float(b: &[u8]) -> Option<f64> {
    let mut mant = 0f64;
    let mut exp: i32 = 0;
    let mut digits = 0;
    let mut i = 0;
    let mut dot = false;
    while i < b.len() {
        let c = b[i];
        if c == b'_' {
            i += 1;
            continue;
        }
        if c == b'.' && !dot {
            dot = true;
            i += 1;
            continue;
        }
        let Some(d) = (c as char).to_digit(16) else {
            break;
        };
        mant = mant * 16.0 + d as f64;
        digits += 1;
        if dot {
            exp -= 4;
        }
        i += 1;
    }
    if digits == 0 || i >= b.len() || (b[i] | 0x20) != b'p' {
        return None;
    }
    i += 1;
    let mut esign = 1;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        if b[i] == b'-' {
            esign = -1;
        }
        i += 1;
    }
    let start = i;
    let mut e: i32 = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        e = e.saturating_mul(10).saturating_add((b[i] - b'0') as i32);
        i += 1;
    }
    if i == start || i != b.len() {
        return None;
    }
    Some(mant * 2f64.powi(exp + esign * e))
}

/// Go's `strconv.FormatFloat(v, 'f', -1, 64)`.
pub fn format_go_float(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        if v > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        }
    } else {
        format!("{v}")
    }
}

/// Reads the first record of `val` like pflag's `readAsCSV` (Go
/// `encoding/csv` with default settings).
pub fn read_csv_record(val: &str) -> Result<Vec<String>, String> {
    if val.is_empty() {
        return Ok(Vec::new());
    }
    let b = val.as_bytes();
    let mut line_no = 1usize;
    let mut pos = 0usize;
    // Skip empty lines.
    loop {
        if pos >= b.len() {
            return Err("EOF".into());
        }
        let end = b[pos..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |p| pos + p + 1);
        let line = &b[pos..end];
        let content = line.strip_suffix(b"\n").unwrap_or(line);
        let content = content.strip_suffix(b"\r").unwrap_or(content);
        if content.is_empty() && end < b.len() || (content.is_empty() && line.ends_with(b"\n")) {
            pos = end;
            line_no += 1;
            continue;
        }
        break;
    }
    let start_line = line_no;
    let err = |line: usize, col: usize, msg: &str| -> String {
        if start_line != line {
            format!("record on line {start_line}; parse error on line {line}, column {col}: {msg}")
        } else {
            format!("parse error on line {line}, column {col}: {msg}")
        }
    };
    const BARE: &str = "bare \" in non-quoted-field";
    const QUOTE: &str = "extraneous or missing \" in quoted-field";

    // Reads the current line (normalizing \r\n) starting at pos.
    let read_line = |pos: usize| -> (Vec<u8>, usize) {
        let end = b[pos..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |p| pos + p + 1);
        let mut line = b[pos..end].to_vec();
        if line.ends_with(b"\r\n") {
            line.truncate(line.len() - 2);
            line.push(b'\n');
        }
        (line, end)
    };

    let (mut line, mut next) = read_line(pos);
    let mut fields = Vec::new();
    let mut i = 0usize; // offset into line
    let mut line_start_col = 0usize; // byte offset of line within the record line
    let _ = &mut line_start_col;
    'fields: loop {
        if line.get(i) != Some(&b'"') {
            // Unquoted field.
            let rest = &line[i..];
            let end = rest
                .iter()
                .position(|&c| c == b',')
                .unwrap_or_else(|| rest.len() - usize::from(rest.ends_with(b"\n")));
            let field = &rest[..end];
            if let Some(q) = field.iter().position(|&c| c == b'"') {
                return Err(err(line_no, i + q + 1, BARE));
            }
            fields.push(String::from_utf8_lossy(field).into_owned());
            if rest.get(end) == Some(&b',') {
                i += end + 1;
                continue;
            }
            break;
        }
        // Quoted field.
        let field_col = i + 1;
        let _ = field_col;
        i += 1;
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match line[i..].iter().position(|&c| c == b'"') {
                Some(q) => {
                    buf.extend_from_slice(&line[i..i + q]);
                    i += q + 1;
                    match line.get(i) {
                        Some(b'"') => {
                            buf.push(b'"');
                            i += 1;
                        }
                        Some(b',') => {
                            i += 1;
                            fields.push(String::from_utf8_lossy(&buf).into_owned());
                            continue 'fields;
                        }
                        None | Some(b'\n') => {
                            fields.push(String::from_utf8_lossy(&buf).into_owned());
                            break 'fields;
                        }
                        Some(_) => return Err(err(line_no, i + 1, QUOTE)),
                    }
                }
                None if !line.is_empty() && next < b.len() => {
                    // Multi-line field: keep the newline and read on.
                    buf.extend_from_slice(&line[i..]);
                    let (l, n) = read_line(next);
                    line = l;
                    next = n;
                    line_no += 1;
                    i = 0;
                }
                None => {
                    return Err(err(
                        line_no,
                        line.len() + usize::from(!line.ends_with(b"\n")),
                        QUOTE,
                    ));
                }
            }
        }
    }
    let _ = pos;
    Ok(fields)
}

/// Go's `url.PathEscape`.
pub fn path_escape(s: &str) -> String {
    escape(
        s,
        |c| c.is_ascii_alphanumeric() || b"-_.~$&+:=@".contains(&c),
        false,
    )
}

/// Go's `url.QueryEscape`.
pub fn query_escape(s: &str) -> String {
    escape(
        s,
        |c| c.is_ascii_alphanumeric() || b"-_.~".contains(&c),
        true,
    )
}

fn escape(s: &str, keep: impl Fn(u8) -> bool, space_plus: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if keep(c) {
            out.push(c as char);
        } else if c == b' ' && space_plus {
            out.push('+');
        } else {
            out.push('%');
            out.push(b"0123456789ABCDEF"[(c >> 4) as usize] as char);
            out.push(b"0123456789ABCDEF"[(c & 15) as usize] as char);
        }
    }
    out
}

/// Go's `url.Values` with `Encode` (keys sorted, values in insertion order).
#[derive(Default, Clone, Debug)]
pub struct Query(Vec<(String, Vec<String>)>);

impl Query {
    pub fn new() -> Self {
        Query(Vec::new())
    }

    pub fn set(&mut self, k: &str, v: impl Into<String>) {
        let v = v.into();
        match self.0.iter_mut().find(|(key, _)| key == k) {
            Some((_, vals)) => *vals = vec![v],
            None => self.0.push((k.to_string(), vec![v])),
        }
    }

    pub fn add(&mut self, k: &str, v: impl Into<String>) {
        let v = v.into();
        match self.0.iter_mut().find(|(key, _)| key == k) {
            Some((_, vals)) => vals.push(v),
            None => self.0.push((k.to_string(), vec![v])),
        }
    }

    pub fn get(&self, k: &str) -> &str {
        self.0
            .iter()
            .find(|(key, _)| key == k)
            .and_then(|(_, v)| v.first())
            .map_or("", String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn encode(&self) -> String {
        let mut keys: Vec<&(String, Vec<String>)> = self.0.iter().collect();
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = String::new();
        for (k, vals) in keys {
            let ke = query_escape(k);
            for v in vals {
                if !out.is_empty() {
                    out.push('&');
                }
                out.push_str(&ke);
                out.push('=');
                out.push_str(&query_escape(v));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ints() {
        assert_eq!(parse_go_int("0x10"), Ok(16));
        assert_eq!(parse_go_int("010"), Ok(8));
        assert_eq!(parse_go_int("1_000"), Ok(1000));
        assert_eq!(parse_go_int("-0b11"), Ok(-3));
        assert_eq!(
            parse_go_int("1__0").unwrap_err(),
            r#"strconv.ParseInt: parsing "1__0": invalid syntax"#
        );
        assert_eq!(
            parse_go_int("abc").unwrap_err(),
            r#"strconv.ParseInt: parsing "abc": invalid syntax"#
        );
        assert_eq!(
            parse_go_int("9223372036854775808").unwrap_err(),
            r#"strconv.ParseInt: parsing "9223372036854775808": value out of range"#
        );
        assert_eq!(parse_go_int("-9223372036854775808"), Ok(i64::MIN));
    }

    #[test]
    fn floats() {
        assert_eq!(parse_go_float("4.2"), Ok(4.2));
        assert_eq!(parse_go_float("0x1p-2"), Ok(0.25));
        assert!(parse_go_float("1_0").is_err());
        assert!(
            parse_go_float("1e400")
                .unwrap_err()
                .ends_with("value out of range")
        );
        assert_eq!(format_go_float(1e21), "1000000000000000000000");
    }

    #[test]
    fn csv() {
        assert_eq!(read_csv_record("a,b"), Ok(vec!["a".into(), "b".into()]));
        assert_eq!(
            read_csv_record("\"a,b\",c"),
            Ok(vec!["a,b".into(), "c".into()])
        );
        assert_eq!(read_csv_record("a,"), Ok(vec!["a".into(), "".into()]));
        assert_eq!(read_csv_record("a\nb"), Ok(vec!["a".into()]));
    }

    #[test]
    fn escapes() {
        assert_eq!(path_escape("a/b c?<x>$&+:=@"), "a%2Fb%20c%3F%3Cx%3E$&+:=@");
        let mut q = Query::new();
        q.add("status", "open");
        q.add("status", "a b&");
        q.set("limit", "5");
        assert_eq!(q.encode(), "limit=5&status=open&status=a+b%26");
    }
}
