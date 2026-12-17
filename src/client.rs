//! HTTP transport for the Interloom public REST API.

use crate::error::Error;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

pub fn path_escape(id: &str) -> String {
    const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~')
        .remove(b'$')
        .remove(b'&')
        .remove(b'+')
        .remove(b':')
        .remove(b'=')
        .remove(b'@');
    utf8_percent_encode(id, SEGMENT).to_string()
}

#[derive(Clone, Default)]
pub struct Query(std::collections::BTreeMap<String, Vec<String>>);

impl Query {
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.0.insert(key.into(), vec![value.into()]);
    }

    pub fn add(&mut self, key: &str, value: String) {
        self.0.entry(key.into()).or_default().push(value);
    }

    pub fn get(&self, key: &str) -> &str {
        self.0
            .get(key)
            .and_then(|values| values.first())
            .map_or("", String::as_str)
    }
}

const API_PREFIX: &str = "/api/v1/public";

#[derive(Clone)]
pub struct Client {
    agent: reqwest::Client,
    pub runtime: Arc<Runtime>,
    cancellation: CancellationToken,
    base_url: String,
    api_key: String,
}

fn proxy_env(name: &str) -> Option<String> {
    [name, &name.to_ascii_lowercase()]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().filter(|s| !s.is_empty()))
}

fn bypass_proxy(url: &Url, exclusions: &str) -> bool {
    let Some(host) = url.host_str() else {
        return true;
    };
    let ip = host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .ok()
        .map(|ip| ip.to_canonical());
    if host == "localhost" || ip.is_some_and(|ip| ip.is_loopback()) {
        return true;
    }
    exclusions.split(',').map(str::trim).any(|entry| {
        if entry == "*" {
            return true;
        }
        if let Some(ip) = ip
            && let Ok(net) = entry.parse::<ipnet::IpNet>()
        {
            return net.contains(&ip);
        }
        let pattern = match entry.rsplit_once(':') {
            Some((name, port)) if !name.contains(':') || name.ends_with(']') => {
                if port.parse::<u16>().ok() != url.port_or_known_default() {
                    return false;
                }
                name
            }
            _ => entry,
        };
        if let Some(ip) = ip {
            return pattern
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|p| p.to_canonical() == ip);
        }
        let domain = pattern
            .strip_prefix("*.")
            .or_else(|| pattern.strip_prefix('.'))
            .unwrap_or(pattern);
        !domain.is_empty()
            && (host == pattern
                || host
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.ends_with('.')))
    })
}

fn agent() -> Result<reqwest::Client, Error> {
    let http = proxy_env("HTTP_PROXY");
    let https = proxy_env("HTTPS_PROXY");
    let all = proxy_env("ALL_PROXY");
    let exclusions = proxy_env("NO_PROXY")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let proxy = reqwest::Proxy::custom(move |url| {
        let proxy = if url.scheme() == "https" {
            &https
        } else {
            &http
        };
        let target = proxy.as_ref().or(all.as_ref())?;
        (!bypass_proxy(url, &exclusions)).then(|| target.clone())
    });
    // Keep the ring provider for the cross-compiled release targets.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .referer(false)
        .user_agent(format!("interloom/{}", crate::commands::version()))
        .proxy(proxy)
        .build()
        .map_err(|e| Error::msg(e.to_string()))
}

impl Client {
    pub fn new(base_url: &str, api_key: &str) -> Result<Client, Error> {
        Ok(Client {
            agent: agent()?,
            runtime: Arc::new(
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?,
            ),
            cancellation: CancellationToken::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
        })
    }

    pub fn with_cancellation(&self, cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            ..self.clone()
        }
    }

    // Each page and download enters here. Dropping the future also stops an
    // in-flight transfer, even if the server has not sent any response bytes.
    fn wait<T>(&self, operation: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
        self.runtime
            .block_on(self.cancellation.run_until_cancelled(operation))
            .ok_or_else(|| Error::msg("request cancelled"))?
    }

    fn url(&self, path: &str, query: Option<&Query>) -> String {
        let mut u = format!("{}{API_PREFIX}{path}", self.base_url);
        if let Some(q) = query.filter(|q| !q.0.is_empty()) {
            u.push('?');
            let start = u.len();
            let mut params = form_urlencoded::Serializer::for_suffix(&mut u, start);
            for (key, values) in &q.0 {
                for value in values {
                    params.append_pair(key, value);
                }
            }
            params.finish();
        }
        u
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        query: Option<&Query>,
        body: Option<reqwest::Body>,
        content_type: &str,
        headers: &[(&str, &str)],
    ) -> Result<Vec<u8>, Error> {
        let url = self.url(path, query);
        let verb = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| Error::msg(e.to_string()))?;
        let mut b = self
            .agent
            .request(verb, &url)
            .bearer_auth(&self.api_key)
            .header("Accept", "application/json");
        if !content_type.is_empty() {
            b = b.header("Content-Type", content_type);
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        if let Some(body) = body {
            b = b.body(body);
        }
        self.wait(async {
            let resp = b.send().await?;
            let status = resp.status();
            let raw = resp.bytes().await?;
            if status.is_success() {
                Ok(raw.to_vec())
            } else {
                Err(Error::api(status.as_u16(), &raw))
            }
        })
    }

    pub fn list(&self, resource: &str, q: Option<&Query>) -> Result<Vec<u8>, Error> {
        self.request("GET", &format!("/{resource}"), q, None, "", &[])
    }

    /// Follows `next_cursor` and returns `{"data":[...]}`.
    pub fn list_all(&self, resource: &str, q: Option<&Query>) -> Result<Vec<u8>, Error> {
        #[derive(Deserialize)]
        struct Page {
            data: Option<Vec<Value>>,
            has_more: Option<bool>,
            next_cursor: Option<String>,
        }
        let mut q = q.cloned().unwrap_or_default();
        let mut data = Vec::new();
        loop {
            let page: Page = serde_json::from_slice(&self.list(resource, Some(&q))?)
                .map_err(|e| Error::msg(format!("decoding page: {e}")))?;
            data.extend(page.data.unwrap_or_default());
            let Some(cursor) = page
                .next_cursor
                .filter(|s| !s.is_empty() && page.has_more == Some(true))
            else {
                break;
            };
            q.set("cursor", cursor);
        }
        Ok(serde_json::to_vec(&json!({"data": data}))?)
    }

    pub fn get(&self, resource: &str, id: &str) -> Result<Vec<u8>, Error> {
        self.request(
            "GET",
            &format!("/{resource}/{}", path_escape(id)),
            None,
            None,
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
            Some(body.to_vec().into()),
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
        self.request(
            "PATCH",
            &p,
            None,
            Some(body.to_vec().into()),
            "application/json",
            h,
        )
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
            Some(body.to_vec().into()),
            "application/json",
            h,
        )
    }

    pub fn delete(&self, resource: &str, id: &str, h: &[(&str, &str)]) -> Result<Vec<u8>, Error> {
        self.request(
            "DELETE",
            &format!("/{resource}/{}", path_escape(id)),
            None,
            None,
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
            Some(body.into()),
            &ct,
            &[],
        )
    }

    /// Streams a signed URL to `w` without the API key.
    pub fn fetch_to(&self, url: &str, w: &mut dyn std::io::Write) -> Result<(), Error> {
        self.wait(async {
            let mut resp = self.agent.get(url).send().await?;
            let status = resp.status();
            if !status.is_success() {
                return Err(Error::api(status.as_u16(), &resp.bytes().await?));
            }
            while let Some(chunk) = resp.chunk().await? {
                w.write_all(&chunk)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_exclusions_match_the_destination() {
        for (url, exclusions, expected) in [
            ("http://localhost:8080", "", true),
            ("http://127.0.0.2", "", true),
            ("http://[::1]", "", true),
            ("https://api.test", "other.test, api.test:443", true),
            ("https://api.test:8443", "api.test:443", false),
            ("https://notapi.test", "api.test", false),
            ("https://sub.api.test", "*.api.test", true),
            ("https://api.test", ".api.test", false),
            ("http://192.0.2.5", "192.0.2.0/24", true),
            ("http://[2001:db8::1]:9000", "[2001:db8::1]:9000", true),
        ] {
            assert_eq!(
                bypass_proxy(&Url::parse(url).unwrap(), exclusions),
                expected,
                "{url} {exclusions}"
            );
        }
    }
}
