//! A small HTTP/1.1 server for `mcp --http`: the Streamable HTTP transport in
//! JSON-response mode, matching go-sdk v1.9.1 status codes and messages.

use crate::error::Error;
use crate::mcp::{Server, Session};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const SESSION_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const SUPPORTED: &str = "2026-07-28,2025-11-25,2025-06-18,2025-03-26,2024-11-05";

/// Go's `net.SplitHostPort`.
pub fn split_host_port(hp: &str) -> Result<(String, String), String> {
    let err = |why: &str| Err(format!("address {hp}: {why}"));
    let Some(i) = hp.rfind(':') else {
        return err("missing port in address");
    };
    let (host, port);
    if hp.starts_with('[') {
        let Some(end) = hp.find(']') else {
            return err("missing ']' in address");
        };
        if end + 1 == hp.len() {
            return err("missing port in address");
        }
        if end + 1 != i {
            return if hp.as_bytes()[end + 1] == b':' {
                err("too many colons in address")
            } else {
                err("missing port in address")
            };
        }
        host = &hp[1..end];
        if hp[1..].contains('[') {
            return err("unexpected '[' in address");
        }
        if hp[end + 1..].contains(']') {
            return err("unexpected ']' in address");
        }
    } else {
        host = &hp[..i];
        if host.contains(':') {
            return err("too many colons in address");
        }
        if hp.contains('[') {
            return err("unexpected '[' in address");
        }
        if hp.contains(']') {
            return err("unexpected ']' in address");
        }
    }
    port = &hp[i + 1..];
    Ok((host.to_string(), port.to_string()))
}

struct Sessions {
    map: HashMap<String, (Arc<Mutex<Session>>, Instant)>,
}

fn session_id() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for x in b {
        acc = (acc << 8) | x as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(A[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(A[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn http_date() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days.rem_euclid(7)) as usize];
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let mon = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(m - 1) as usize];
    format!(
        "{wd}, {d:02} {mon} {y} {:02}:{:02}:{:02} GMT",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

fn status_text(s: u16) -> &'static str {
    match s {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        415 => "Unsupported Media Type",
        _ => "Internal Server Error",
    }
}

struct Req {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    close: bool,
}

impl Req {
    fn header(&self, k: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str())
    }
}

fn read_req(r: &mut BufReader<TcpStream>) -> Option<Req> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut read_header = |line: &mut String| {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        r.get_ref().set_read_timeout(Some(remaining)).ok()?;
        r.read_line(line).ok()
    };
    let mut line = String::new();
    loop {
        line.clear();
        if read_header(&mut line)? == 0 {
            return None;
        }
        if !line.trim().is_empty() {
            break;
        }
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let version = parts.next().unwrap_or("HTTP/1.1").to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if read_header(&mut h)? == 0 {
            return None;
        }
        let h = h.trim_end_matches(['\r', '\n']);
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    r.get_ref().set_read_timeout(None).ok()?;
    let get = |k: &str| {
        headers
            .iter()
            .find(|(n, _): &&(String, String)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.clone())
    };
    let mut body = Vec::new();
    if get("Transfer-Encoding").is_some_and(|t| t.eq_ignore_ascii_case("chunked")) {
        loop {
            let mut sz = String::new();
            r.read_line(&mut sz).ok()?;
            let n = usize::from_str_radix(sz.trim().split(';').next()?, 16).ok()?;
            if n == 0 {
                let mut t = String::new();
                r.read_line(&mut t).ok()?;
                break;
            }
            if r.take(n as u64).read_to_end(&mut body).ok()? != n {
                return None;
            }
            let mut crlf = [0; 2];
            r.read_exact(&mut crlf).ok()?;
            if crlf != *b"\r\n" {
                return None;
            }
        }
    } else if let Some(n) = get("Content-Length").and_then(|v| v.parse::<usize>().ok())
        && r.take(n as u64).read_to_end(&mut body).ok()? != n
    {
        return None;
    }
    let conn = get("Connection").unwrap_or_default().to_ascii_lowercase();
    let close = conn == "close" || (version == "HTTP/1.0" && conn != "keep-alive");
    let path = target.split(['?', '#']).next().unwrap_or("").to_string();
    Some(Req {
        method,
        path,
        headers,
        body,
        close,
    })
}

fn write_resp(
    w: &mut TcpStream,
    status: u16,
    headers: &[(&str, String)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut out = format!("HTTP/1.1 {status} {}\r\n", status_text(status));
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!("Date: {}\r\n", http_date()));
    // net/http buffers 2048 bytes before it must choose; a larger single
    // write goes out chunked.
    let chunked = body.len() > 2048;
    if chunked {
        out.push_str(&format!(
            "Transfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            body.len()
        ));
    } else if status != 204 {
        out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    } else {
        out.push_str("\r\n");
    }
    let mut b = out.into_bytes();
    b.extend_from_slice(body);
    if chunked {
        b.extend_from_slice(b"\r\n0\r\n\r\n");
    }
    w.write_all(&b)
}

/// go-sdk's `util.IsLoopback` on a Host header value.
fn is_loopback(addr: &str) -> bool {
    let host = split_host_port(addr)
        .map(|(h, _)| h)
        .unwrap_or_else(|_| addr.trim_matches(['[', ']']).to_string());
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn plain(w: &mut TcpStream, status: u16, msg: &str) -> std::io::Result<()> {
    let hs = [
        ("Content-Type", "text/plain; charset=utf-8".to_string()),
        ("X-Content-Type-Options", "nosniff".to_string()),
    ];
    write_resp(w, status, &hs, format!("{msg}\n").as_bytes())
}

/// go-sdk's `streamableAccepts`: (json ok, event stream ok).
fn accepts(h: Option<&str>) -> (bool, bool) {
    let (mut json, mut stream) = (false, false);
    for t in h.unwrap_or("").split(',') {
        let base = t
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match base.as_str() {
            "application/json" | "application/*" => json = true,
            "text/event-stream" | "text/*" => stream = true,
            "*/*" => (json, stream) = (true, true),
            _ => {}
        }
    }
    (json, stream)
}

fn handle(
    server: &Arc<Server>,
    sessions: &Mutex<Sessions>,
    endpoint: &str,
    req: &Req,
    w: &mut TcpStream,
) -> std::io::Result<bool> {
    if req.path != endpoint {
        plain(w, 404, "404 page not found")?;
        return Ok(true);
    }
    // DNS rebinding protection: the listener is always on loopback.
    let host = req.header("Host").unwrap_or("");
    if !is_loopback(host) {
        plain(
            w,
            403,
            &format!(
                "Forbidden: invalid Host header {}",
                crate::json::go_quote(host.as_bytes())
            ),
        )?;
        return Ok(true);
    }
    if let Some(v) = req.header("Mcp-Protocol-Version")
        && !SUPPORTED.split(',').any(|s| s == v)
    {
        plain(
            w,
            400,
            &format!("Bad Request: Unsupported protocol version (supported versions: {SUPPORTED})"),
        )?;
        return Ok(true);
    }
    let sid = req.header("Mcp-Session-Id").map(str::to_string);
    let lookup = |sid: &str| {
        let mut s = sessions.lock().unwrap();
        s.map.retain(|_, (_, t)| t.elapsed() < SESSION_TIMEOUT);
        s.map.get_mut(sid).map(|(sess, t)| {
            *t = Instant::now();
            sess.clone()
        })
    };
    match req.method.as_str() {
        "POST" => {}
        "GET" => {
            if !accepts(req.header("Accept")).1 {
                plain(
                    w,
                    400,
                    "Accept must contain 'text/event-stream' for GET requests",
                )?;
                return Ok(true);
            }
            let Some(sid) = sid else {
                plain(w, 400, "Bad Request: GET requires an Mcp-Session-Id header")?;
                return Ok(true);
            };
            if lookup(&sid).is_none() {
                plain(w, 404, "session not found")?;
                return Ok(true);
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nCache-Control: no-cache, no-transform\r\nConnection: keep-alive\r\nContent-Type: text/event-stream\r\nDate: {}\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n: ok\n\n\r\n",
                http_date()
            );
            w.write_all(head.as_bytes())?;
            // Hold the stream open until the client goes away; this server
            // sends no server-initiated messages.
            let mut sink = [0u8; 256];
            let mut r = w.try_clone()?;
            while matches!(r.read(&mut sink), Ok(n) if n > 0) {}
            return Ok(false);
        }
        "DELETE" => {
            let Some(sid) = sid else {
                plain(
                    w,
                    400,
                    "Bad Request: DELETE requires an Mcp-Session-Id header",
                )?;
                return Ok(true);
            };
            if sessions.lock().unwrap().map.remove(&sid).is_none() {
                plain(w, 404, "session not found")?;
            } else {
                write_resp(w, 204, &[], b"")?;
            }
            return Ok(true);
        }
        _ => {
            let hs = [
                ("Allow", "GET, POST, DELETE".to_string()),
                ("Content-Type", "text/plain; charset=utf-8".to_string()),
                ("X-Content-Type-Options", "nosniff".to_string()),
            ];
            write_resp(w, 405, &hs, b"Method Not Allowed\n")?;
            return Ok(true);
        }
    }
    if accepts(req.header("Accept")) != (true, true) {
        plain(
            w,
            400,
            "Accept must contain both 'application/json' and 'text/event-stream'",
        )?;
        return Ok(true);
    }
    let ct = req
        .header("Content-Type")
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ct != "application/json" {
        plain(w, 415, "Content-Type must be 'application/json'")?;
        return Ok(true);
    }
    let sess = match &sid {
        Some(id) => match lookup(id) {
            Some(s) => s,
            None => {
                plain(w, 404, "session not found")?;
                return Ok(true);
            }
        },
        None => Arc::new(Mutex::new(Session::default())),
    };
    if req.body.is_empty() {
        plain(w, 400, "POST requires a non-empty body")?;
        return Ok(true);
    }
    if !crate::json::valid(&req.body) {
        let shown = String::from_utf8_lossy(&req.body);
        let first = req.body.trim_ascii().first().copied().unwrap_or(b' ');
        plain(
            w,
            400,
            &format!(
                "malformed payload: unmarshaling jsonrpc message: json: invalid character '{}' looking for beginning of value: {shown}",
                first as char
            ),
        )?;
        return Ok(true);
    }
    let is_batch = req.body.trim_ascii().first() == Some(&b'[');
    let msgs: Vec<&[u8]> = if is_batch {
        crate::json::raw_elements(&req.body).unwrap_or_default()
    } else {
        vec![&req.body[..]]
    };
    if is_batch && msgs.is_empty() {
        plain(w, 400, "malformed payload: empty batch")?;
        return Ok(true);
    }
    let mut decoded = Vec::new();
    for m in &msgs {
        match crate::mcp::decode(m) {
            Ok(d) => decoded.push(d),
            Err(e) => {
                plain(w, 400, &format!("malformed payload: {e}"))?;
                return Ok(true);
            }
        }
    }
    let version = req.header("Mcp-Protocol-Version").unwrap_or("2025-03-26");
    if is_batch && let Some(e) = crate::mcp::batch_error(version) {
        plain(w, 400, &e)?;
        return Ok(true);
    }
    for d in &decoded {
        if let Err(e) = crate::mcp::check_request(d) {
            plain(w, 400, &e)?;
            return Ok(true);
        }
    }
    let was_init = sess.lock().unwrap().initialized;
    match server.handle_frame(&sess, &req.body, false) {
        Err(e) => plain(w, 400, &format!("malformed payload: {e}"))?,
        Ok(None) => write_resp(w, 202, &[], b"")?,
        Ok(Some(resp)) => {
            let mut hs = vec![
                ("Cache-Control", "no-cache, no-transform".to_string()),
                ("Content-Type", "application/json".to_string()),
            ];
            if sid.is_none() && !was_init && sess.lock().unwrap().initialized {
                let id = session_id();
                sessions
                    .lock()
                    .unwrap()
                    .map
                    .insert(id.clone(), (sess.clone(), Instant::now()));
                hs.push(("Mcp-Session-Id", id));
            }
            write_resp(w, 200, &hs, &resp)?;
        }
    }
    Ok(true)
}

fn serve_conn(
    server: Arc<Server>,
    sessions: Arc<Mutex<Sessions>>,
    endpoint: Arc<str>,
    stream: TcpStream,
) {
    let _ = stream.set_nodelay(true);
    let Ok(rs) = stream.try_clone() else { return };
    let mut reader = BufReader::new(rs);
    let mut w = stream;
    while let Some(req) = read_req(&mut reader) {
        match handle(&server, &sessions, &endpoint, &req, &mut w) {
            Ok(true) if !req.close => continue,
            _ => break,
        }
    }
}

pub fn serve(
    server: Arc<Server>,
    addr: &str,
    endpoint: &str,
    config_name: &str,
) -> Result<(), Error> {
    let ln = TcpListener::bind(addr).map_err(|e| {
        let reason = crate::sys::io_error_text(&e, None);
        Error::msg(format!("listen tcp {addr}: bind: {reason}"))
    })?;
    let local = ln.local_addr().map_err(Error::from)?;
    crate::sys::exit_on_interrupt();
    eprintln!(
        "Interloom MCP server listening at http://{local}{endpoint} using config {}. Press Ctrl-C to stop.",
        crate::json::go_quote(config_name.as_bytes())
    );
    let sessions = Arc::new(Mutex::new(Sessions {
        map: HashMap::new(),
    }));
    let endpoint: Arc<str> = endpoint.into();
    for stream in ln.incoming().flatten() {
        let (s, ss, e) = (server.clone(), sessions.clone(), endpoint.clone());
        std::thread::spawn(move || serve_conn(s, ss, e, stream));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_matches_go() {
        assert_eq!(
            split_host_port("127.0.0.1:80"),
            Ok(("127.0.0.1".into(), "80".into()))
        );
        assert_eq!(split_host_port("[::1]:9"), Ok(("::1".into(), "9".into())));
        assert_eq!(
            split_host_port("localhost").unwrap_err(),
            "address localhost: missing port in address"
        );
        assert_eq!(
            split_host_port("::1:9").unwrap_err(),
            "address ::1:9: too many colons in address"
        );
        assert_eq!(session_id().len(), 26);
    }
}
