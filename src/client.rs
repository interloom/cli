//! Resource-agnostic transport over the Interloom public REST API, a port of
//! the Go `internal/client` package. Responses pass through as raw bytes.

use crate::error::Error;
use crate::goutil::{Query, path_escape};
use crate::json;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use ureq::http;

const API_PREFIX: &str = "/api/v1/public";

pub struct Client {
    agent: ureq::Agent,
    base_url: String,
    api_key: String,
}

fn agent() -> ureq::Agent {
    // ring keeps the binary small and cross-compiles without cmake; it has no
    // post-quantum key exchange, which Go 1.26 also offers only optionally.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        // Go's http.Client: 30 s for the whole exchange, 10 redirects,
        // credentials kept only on the same host.
        .timeout_global(Some(Duration::from_secs(30)))
        .max_redirects(10)
        .redirect_auth_headers(ureq::config::RedirectAuthHeaders::SameHost)
        .user_agent("Go-http-client/1.1")
        .accept_encoding("gzip")
        // Go sends no Accept header unless the caller sets one.
        .accept(ureq::config::AutoHeaderValue::None)
        .proxy(ureq::Proxy::try_from_env())
        .tls_config(tls)
        .build()
        .new_agent()
}

/// Go capitalizes the method in transport errors (`Get "url": ...`).
fn go_method(m: &str) -> String {
    let mut s = m[..1].to_string();
    s.push_str(&m[1..].to_lowercase());
    s
}

fn host_port(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit_once('@').map_or(auth, |(_, a)| a);
    let has_port = if auth.starts_with('[') {
        auth.contains("]:")
    } else {
        auth.contains(':')
    };
    if has_port {
        auth.to_string()
    } else if url.starts_with("https") {
        format!("{auth}:443")
    } else {
        format!("{auth}:80")
    }
}

/// The " on <server>" part of Go's pure resolver error on Linux: the first
/// nameserver in /etc/resolv.conf, or Go's default when there is none.
fn dns_server() -> String {
    if !cfg!(target_os = "linux") {
        return String::new();
    }
    let conf = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let ns = conf
        .lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .find_map(|r| {
            r.split_whitespace()
                .next()
                .filter(|_| r.starts_with([' ', '\t']))
        });
    match ns {
        Some(ip) if ip.contains(':') => format!(" on [{ip}]:53"),
        Some(ip) => format!(" on {ip}:53"),
        None => " on [::1]:53".into(),
    }
}

/// The URL checks that Go's `http.NewRequest` and `Client.Do` make before
/// they dial: `url.Parse` scheme rules and the http/https scheme check.
fn check_url(method: &str, url: &str) -> Result<(), Error> {
    let parse = |why: &str| {
        Err(Error::msg(format!(
            "parse {}: {why}",
            json::go_quote(url.as_bytes())
        )))
    };
    let mut scheme = "";
    for (i, c) in url.char_indices() {
        match c {
            'a'..='z' | 'A'..='Z' => {}
            '0'..='9' | '+' | '-' | '.' if i > 0 => {}
            ':' if i == 0 => return parse("missing protocol scheme"),
            ':' => {
                scheme = &url[..i];
                break;
            }
            _ => break,
        }
    }
    if scheme.is_empty() {
        let first = url.split(['/', '?', '#']).next().unwrap_or("");
        if first.contains(':') {
            return parse("first path segment in URL cannot contain colon");
        }
    }
    let lower = scheme.to_ascii_lowercase();
    let rest = &url[scheme.len() + 1.min(scheme.len())..];
    let authority = rest
        .strip_prefix("//")
        .map(|r| r.split(['/', '?', '#']).next().unwrap_or(""));
    let host = authority.map(|a| a.rsplit_once('@').map_or(a, |(_, h)| h));
    let mut port = "";
    if let Some(h) = host {
        let hostname = if let Some(inner) = h.strip_prefix('[') {
            let Some(end) = inner.find(']') else {
                return parse("missing ']' in host");
            };
            port = &inner[end + 1..];
            &inner[..end]
        } else {
            let (name, p) = h.rsplit_once(':').map_or((h, ""), |(n, p)| (n, p));
            if h.contains(':') {
                port = &h[name.len()..];
            } else {
                port = p;
            }
            name
        };
        if !port.is_empty() {
            let digits = port.strip_prefix(':').unwrap_or(port);
            if !port.starts_with(':') || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return parse(&format!(
                    "invalid port {} after host",
                    json::go_quote(port.as_bytes())
                ));
            }
        }
        let bad = hostname.chars().find(|c| {
            !(c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:<>\"%".contains(*c)) && c.is_ascii()
        });
        if let Some(c) = bad {
            return parse(&format!(
                "invalid character {} in host name",
                json::go_quote(c.to_string().as_bytes())
            ));
        }
    }
    if lower != "http" && lower != "https" {
        return Err(Error::msg(format!(
            "{} {}: unsupported protocol scheme {}",
            go_method(method),
            json::go_quote(url.as_bytes()),
            json::go_quote(lower.as_bytes())
        )));
    }
    let verb = go_method(method);
    let quoted = json::go_quote(url.as_bytes());
    if host.is_none_or(|h| h.is_empty()) {
        return Err(Error::msg(format!(
            "{verb} {quoted}: http: no Host in request URL"
        )));
    }
    let digits = port.trim_start_matches(':');
    if !digits.is_empty() && digits.parse::<u32>().map_or(true, |n| n > 65535) {
        return Err(Error::msg(format!(
            "{verb} {quoted}: dial tcp: address {digits}: invalid port"
        )));
    }
    Ok(())
}

/// Go's crypto/tls texts for the handshake failures users meet.
fn tls_text(e: &rustls::Error, hp: &str) -> String {
    use rustls::CertificateError as C;
    const V: &str = "tls: failed to verify certificate: x509: ";
    match e {
        rustls::Error::InvalidMessage(_) | rustls::Error::InappropriateMessage { .. } => {
            "tls: first record does not look like a TLS handshake".into()
        }
        rustls::Error::InvalidCertificate(c) => match c {
            C::UnknownIssuer | C::BadSignature => {
                format!("{V}certificate signed by unknown authority")
            }
            C::ExpiredContext { time, not_after } => format!(
                "{V}certificate has expired or is not yet valid: current time {} is after {}",
                rfc3339(time.as_secs()),
                rfc3339(not_after.as_secs())
            ),
            C::NotValidYetContext { time, not_before } => format!(
                "{V}certificate has expired or is not yet valid: current time {} is before {}",
                rfc3339(time.as_secs()),
                rfc3339(not_before.as_secs())
            ),
            C::Expired | C::NotValidYet => {
                format!("{V}certificate has expired or is not yet valid")
            }
            C::NotValidForNameContext { presented, .. } if !presented.is_empty() => {
                let host = hp.rsplit_once(':').map_or(hp, |(h, _)| h);
                let names: Vec<&str> = presented
                    .iter()
                    .map(|n| {
                        n.split_once("(\"")
                            .map_or(n.as_str(), |(_, r)| r.trim_end_matches("\")"))
                    })
                    .collect();
                format!(
                    "{V}certificate is valid for {}, not {host}",
                    names.join(", ")
                )
            }
            C::NotValidForName | C::NotValidForNameContext { .. } => {
                let host = hp.rsplit_once(':').map_or(hp, |(h, _)| h);
                format!("{V}certificate is not valid for {host}")
            }
            C::Revoked => format!("{V}certificate is revoked"),
            other => format!("{V}{other:?}"),
        },
        other => format!("tls: {other}"),
    }
}

/// Formats Unix seconds as Go's `time.RFC3339` in UTC.
fn rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// Approximates Go's `*url.Error` text for a transport failure.
fn transport_error(method: &str, url: &str, e: ureq::Error) -> Error {
    let hp = host_port(url);
    let reason = match &e {
        ureq::Error::Io(io) => match io.kind() {
            std::io::ErrorKind::ConnectionRefused => {
                format!("dial tcp {hp}: connect: connection refused")
            }
            std::io::ErrorKind::TimedOut => format!("dial tcp {hp}: i/o timeout"),
            std::io::ErrorKind::UnexpectedEof => "EOF".into(),
            _ if io
                .get_ref()
                .and_then(|e| e.downcast_ref::<rustls::Error>())
                .is_some() =>
            {
                tls_text(io.get_ref().unwrap().downcast_ref().unwrap(), &hp)
            }
            _ if io.to_string().starts_with("failed to lookup address") => {
                return transport_error(method, url, ureq::Error::HostNotFound);
            }
            _ => crate::sys::io_error_text(io, None),
        },
        ureq::Error::HostNotFound => {
            let host = hp
                .rsplit_once(':')
                .map_or(hp.as_str(), |(h, _)| h)
                .trim_matches(['[', ']']);
            format!("dial tcp: lookup {host}{}: no such host", dns_server())
        }
        ureq::Error::Timeout(_) => {
            "context deadline exceeded (Client.Timeout exceeded while awaiting headers)".into()
        }
        ureq::Error::Rustls(t) => tls_text(t, &hp),
        ureq::Error::TooManyRedirects => "stopped after 10 redirects".into(),
        ureq::Error::BadUri(_) => {
            return Error::msg(format!(
                "parse {}: invalid URI",
                json::go_quote(url.as_bytes())
            ));
        }
        other => other.to_string(),
    };
    Error::msg(format!(
        "{} {}: {reason}",
        go_method(method),
        json::go_quote(url.as_bytes())
    ))
}

pub enum Body<'a> {
    None,
    Bytes(&'a [u8]),
    File(std::fs::File),
}

impl Client {
    pub fn new(base_url: &str, api_key: &str) -> Client {
        Client {
            agent: agent(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
        }
    }

    fn url(&self, path: &str, query: Option<&Query>) -> String {
        let mut u = format!("{}{API_PREFIX}{path}", self.base_url);
        if let Some(q) = query.filter(|q| !q.is_empty()) {
            u.push('?');
            u.push_str(&q.encode());
        }
        u
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        query: Option<&Query>,
        body: Body,
        content_type: &str,
        headers: &[(&str, &str)],
    ) -> Result<Vec<u8>, Error> {
        let url = self.url(path, query);
        check_url(method, &url)?;
        let mut b = http::Request::builder()
            .method(method)
            .uri(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Accept", "application/json");
        if !content_type.is_empty() {
            b = b.header("Content-Type", content_type);
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let bad =
            |e: http::Error| Error::msg(format!("net/http: invalid header field value for {e}"));
        let resp = match body {
            Body::None => self.agent.run(b.body(()).map_err(bad)?),
            Body::Bytes(bytes) => self.agent.run(b.body(bytes).map_err(bad)?),
            Body::File(f) => self
                .agent
                .run(b.body(ureq::SendBody::from_owned_reader(f)).map_err(bad)?),
        };
        let mut resp = resp.map_err(|e| transport_error(method, &url, e))?;
        let status = resp.status().as_u16();
        let raw = resp
            .body_mut()
            .with_config()
            .read_to_vec()
            .map_err(|e| Error::msg(e.to_string()))?;
        if (200..300).contains(&status) {
            Ok(raw)
        } else {
            Err(Error::api(status, raw))
        }
    }

    pub fn list(&self, resource: &str, q: Option<&Query>) -> Result<Vec<u8>, Error> {
        self.request("GET", &format!("/{resource}"), q, Body::None, "", &[])
    }

    /// Follows `next_cursor` and returns `{"data":[...]}`.
    pub fn list_all(&self, resource: &str, q: Option<&Query>) -> Result<Vec<u8>, Error> {
        let mut q = q.cloned().unwrap_or_default();
        let mut out = b"{\"data\":[".to_vec();
        let mut n = 0usize;
        loop {
            let raw = self.list(resource, Some(&q))?;
            let page = json::raw_members(&raw)
                .ok_or_else(|| Error::msg(format!("decoding page: {}", decode_error(&raw))))?;
            let last = |k: &str| {
                page.iter()
                    .rev()
                    .find(|(name, _)| name == k)
                    .map(|(_, v)| *v)
            };
            if let Some(data) = last("data") {
                match json::raw_elements(data) {
                    Some(items) => {
                        for it in items {
                            if n > 0 {
                                out.push(b',');
                            }
                            json::compact_into(it, &mut out, true);
                            n += 1;
                        }
                    }
                    None if data == b"null" => {}
                    None => return Err(Error::msg(type_error(data, "[]json.RawMessage", "data"))),
                }
            }
            let has_more = match last("has_more") {
                Some(b"true") => true,
                Some(b"false" | b"null") | None => false,
                Some(v) => return Err(Error::msg(type_error(v, "bool", "has_more"))),
            };
            let cursor = match last("next_cursor") {
                Some(v) if v.first() == Some(&b'"') => json::unquote(v),
                Some(b"null") | None => String::new(),
                Some(v) => return Err(Error::msg(type_error(v, "string", "next_cursor"))),
            };
            if !has_more || cursor.is_empty() {
                break;
            }
            q.set("cursor", cursor);
        }
        out.extend_from_slice(b"]}");
        Ok(out)
    }

    pub fn get(&self, resource: &str, id: &str) -> Result<Vec<u8>, Error> {
        self.request(
            "GET",
            &format!("/{resource}/{}", path_escape(id)),
            None,
            Body::None,
            "",
            &[],
        )
    }

    pub fn create(
        &self,
        resource: &str,
        body: &[u8],
        h: &[(&str, &str)],
    ) -> Result<Vec<u8>, Error> {
        self.request(
            "POST",
            &format!("/{resource}"),
            None,
            Body::Bytes(body),
            "application/json",
            h,
        )
    }

    pub fn update(
        &self,
        resource: &str,
        id: &str,
        body: &[u8],
        h: &[(&str, &str)],
    ) -> Result<Vec<u8>, Error> {
        let p = format!("/{resource}/{}", path_escape(id));
        self.request("PATCH", &p, None, Body::Bytes(body), "application/json", h)
    }

    pub fn replace(
        &self,
        resource: &str,
        body: &[u8],
        h: &[(&str, &str)],
    ) -> Result<Vec<u8>, Error> {
        self.request(
            "PUT",
            &format!("/{resource}"),
            None,
            Body::Bytes(body),
            "application/json",
            h,
        )
    }

    pub fn delete(&self, resource: &str, id: &str, h: &[(&str, &str)]) -> Result<Vec<u8>, Error> {
        self.request(
            "DELETE",
            &format!("/{resource}/{}", path_escape(id)),
            None,
            Body::None,
            "",
            h,
        )
    }

    /// Multipart upload with the file under `field` and non-empty `fields`.
    pub fn upload_file(
        &self,
        resource: &str,
        field: &str,
        path: &str,
        fields: &[(&str, &str)],
    ) -> Result<Vec<u8>, Error> {
        let data = crate::sys::read_file(path)?;
        let mut rnd = [0u8; 30];
        getrandom::fill(&mut rnd).map_err(|e| Error::msg(e.to_string()))?;
        let boundary: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let base = std::path::Path::new(path)
            .file_name()
            .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
        let mut body = Vec::with_capacity(data.len() + 512);
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
                esc(field),
                esc(&base)
            )
            .as_bytes(),
        );
        body.extend_from_slice(&data);
        for (k, v) in fields.iter().filter(|(_, v)| !v.is_empty()) {
            body.extend_from_slice(
                format!(
                    "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{v}",
                    esc(k)
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let ct = format!("multipart/form-data; boundary={boundary}");
        self.request(
            "POST",
            &format!("/{resource}"),
            None,
            Body::Bytes(&body),
            &ct,
            &[],
        )
    }

    /// Streams a signed URL to `w` without the API key.
    pub fn fetch_to(&self, url: &str, w: &mut dyn std::io::Write) -> Result<(), Error> {
        check_url("GET", url)?;
        let req = http::Request::builder()
            .method("GET")
            .uri(url)
            .body(())
            .map_err(|e| Error::msg(e.to_string()))?;
        let resp = self
            .agent
            .run(req)
            .map_err(|e| transport_error("GET", url, e))?;
        let status = resp.status().as_u16();
        let mut reader = resp.into_body().into_with_config().reader();
        if !(200..300).contains(&status) {
            let mut b = Vec::new();
            let _ = reader.read_to_end(&mut b);
            return Err(Error::api(status, b));
        }
        std::io::copy(&mut reader, w).map_err(Error::from)?;
        Ok(())
    }
}

/// Go's `json.Unmarshal` syntax error text for a page that is not an object.
fn decode_error(raw: &[u8]) -> String {
    if json::valid(raw) {
        let v = json::parse(raw).unwrap();
        format!(
            "json: cannot unmarshal {} into Go value of type struct {{ Data []json.RawMessage \"json:\\\"data\\\"\"; HasMore bool \"json:\\\"has_more\\\"\"; NextCursor *string \"json:\\\"next_cursor\\\"\" }}",
            v.go_kind()
        )
    } else if raw.trim_ascii().is_empty() {
        "unexpected end of JSON input".into()
    } else {
        "invalid character in JSON input".into()
    }
}

fn type_error(v: &[u8], go_type: &str, field: &str) -> String {
    let kind = json::parse(v).map_or("value", |v| v.go_kind());
    format!(
        "decoding page: json: cannot unmarshal {kind} into Go struct field .{field} of type {go_type}"
    )
}
