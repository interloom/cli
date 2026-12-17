//! Configs under ~/.config/interloom/<name>.json and credential resolution
//! (flag > env > file), a port of the Go `internal/config` package.

use crate::error::Error;
use crate::json::{self, Value};
use crate::sys::io_error_text;
use std::path::PathBuf;

pub const ENV_API_KEY: &str = "INTERLOOM_API_KEY";
pub const ENV_BASE_URL: &str = "INTERLOOM_BASE_URL";
pub const ENV_CONFIG: &str = "INTERLOOM_CONFIG";
const DEFAULT_DOMAIN: &str = "interloom.com";
const ROOT_FILE: &str = "config.json";

#[derive(Default, Clone, Debug)]
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    pub organization_slug: String,
}

pub fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

/// `os.UserHomeDir`.
fn home_dir() -> Result<String, Error> {
    if cfg!(windows) {
        let h = env("USERPROFILE");
        if h.is_empty() {
            return Err(Error::msg("%userprofile% is not defined"));
        }
        Ok(h)
    } else {
        let h = env("HOME");
        if h.is_empty() {
            return Err(Error::msg("$HOME is not defined"));
        }
        Ok(h)
    }
}

pub fn dir() -> Result<PathBuf, Error> {
    let base = env("XDG_CONFIG_HOME");
    if !base.is_empty() {
        return Ok(PathBuf::from(base).join("interloom"));
    }
    Ok(PathBuf::from(home_dir()?).join(".config").join("interloom"))
}

fn config_path(dir: &std::path::Path, name: &str) -> Result<PathBuf, Error> {
    if name.contains(['/', '\\']) || (cfg!(windows) && name.contains(':')) {
        return Err(Error::msg("invalid config name"));
    }
    Ok(dir.join(format!("{name}.json")))
}

pub fn name(host: &str, org: &str) -> String {
    if org.is_empty() {
        host.to_string()
    } else {
        format!("{host}-{org}")
    }
}

fn disp(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

fn write_private(path: &std::path::Path, data: &[u8]) -> Result<(), Error> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| Error::msg(io_error_text(&e, Some(("open", &disp(path))))))?;
    f.write_all(data)
        .map_err(|e| Error::msg(io_error_text(&e, Some(("write", &disp(path))))))
}

fn mkdir_all(dir: &std::path::Path) -> Result<(), Error> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .map_err(|e| Error::msg(io_error_text(&e, Some(("mkdir", &disp(dir))))))
}

pub fn save_config(name: &str, cfg: &Config) -> Result<(), Error> {
    let dir = dir()?;
    mkdir_all(&dir)?;
    let mut out = b"{\n  \"api_key\": ".to_vec();
    json::write_str(&mut out, cfg.api_key.as_bytes(), true);
    out.extend_from_slice(b",\n  \"base_url\": ");
    json::write_str(&mut out, cfg.base_url.as_bytes(), true);
    if !cfg.organization_slug.is_empty() {
        out.extend_from_slice(b",\n  \"organization_slug\": ");
        json::write_str(&mut out, cfg.organization_slug.as_bytes(), true);
    }
    out.extend_from_slice(b"\n}\n");
    write_private(&config_path(&dir, name)?, &out)
}

pub fn list_configs() -> Result<Vec<String>, Error> {
    let dir = dir()?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::msg(io_error_text(&e, Some(("open", &disp(&dir)))))),
    };
    let mut names = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir || name == ROOT_FILE || !name.ends_with(".json") {
            continue;
        }
        names.push(name[..name.len() - 5].to_string());
    }
    names.sort();
    Ok(names)
}

pub fn delete_config(name: &str) -> Result<(), (bool, Error)> {
    let dir = dir().map_err(|e| (false, e))?;
    let p = config_path(&dir, name).map_err(|e| (false, e))?;
    if let Err(e) = std::fs::remove_file(&p) {
        let nf = e.kind() == std::io::ErrorKind::NotFound;
        return Err((
            nf,
            Error::msg(io_error_text(&e, Some(("remove", &disp(&p))))),
        ));
    }
    if current_config_name() == name {
        set_current_config_name("").map_err(|e| (false, e))?;
    }
    Ok(())
}

/// Decodes the Go `Config` struct: case-insensitive keys, strings only. A
/// type mismatch keeps the fields already set and reports an error.
fn decode_struct(data: &[u8], fields: &[&str]) -> (Vec<String>, bool) {
    let mut out = vec![String::new(); fields.len()];
    let Some(v) = json::parse(data) else {
        return (out, false);
    };
    let Value::Obj(members) = v else {
        return (out, v == Value::Null);
    };
    let mut ok = true;
    for (k, val) in members {
        let idx = fields
            .iter()
            .position(|f| *f == k)
            .or_else(|| fields.iter().position(|f| f.eq_ignore_ascii_case(&k)));
        let Some(idx) = idx else { continue };
        match val {
            Value::Str(s) => out[idx] = s,
            Value::Null => {}
            _ => ok = false,
        }
    }
    (out, ok)
}

pub fn load_config(name: &str) -> Result<Config, (Config, Error)> {
    let dir = dir().map_err(|e| (Config::default(), e))?;
    let p = config_path(&dir, name).map_err(|e| (Config::default(), e))?;
    let data = std::fs::read(&p).map_err(|e| {
        (
            Config::default(),
            Error::msg(io_error_text(&e, Some(("open", &disp(&p))))),
        )
    })?;
    let (f, ok) = decode_struct(&data, &["api_key", "base_url", "organization_slug"]);
    let cfg = Config {
        api_key: f[0].clone(),
        base_url: f[1].clone(),
        organization_slug: f[2].clone(),
    };
    if ok {
        Ok(cfg)
    } else {
        Err((cfg, Error::msg("invalid config")))
    }
}

/// The partially decoded config, ignoring errors (Go's `cfg, _ := Load...`).
pub fn load_lenient(name: &str) -> Config {
    match load_config(name) {
        Ok(c) => c,
        Err((c, _)) => c,
    }
}

pub fn current_config_name() -> String {
    let Ok(dir) = dir() else { return String::new() };
    let Ok(data) = std::fs::read(dir.join(ROOT_FILE)) else {
        return String::new();
    };
    let (f, ok) = decode_struct(&data, &["current_config_name"]);
    if ok { f[0].clone() } else { String::new() }
}

pub fn set_current_config_name(name: &str) -> Result<(), Error> {
    let dir = dir()?;
    mkdir_all(&dir)?;
    let mut out = b"{\n  \"current_config_name\": ".to_vec();
    json::write_str(&mut out, name.as_bytes(), true);
    out.extend_from_slice(b"\n}\n");
    write_private(&dir.join(ROOT_FILE), &out)
}

pub struct Resolved {
    pub config_name: String,
    pub base_url: String,
    pub api_key: String,
}

fn first(vals: &[&str]) -> String {
    vals.iter()
        .find(|v| !v.is_empty())
        .map(|v| v.to_string())
        .unwrap_or_default()
}

pub fn resolve(flag_config: &str, flag_base_url: &str) -> Result<Resolved, Error> {
    let env_cfg = env(ENV_CONFIG);
    let name = if !flag_config.is_empty() {
        flag_config.to_string()
    } else if !env_cfg.is_empty() {
        env_cfg
    } else {
        current_config_name()
    };
    let cfg = if name.is_empty() {
        Config::default()
    } else {
        load_lenient(&name)
    };
    let r = Resolved {
        base_url: first(&[flag_base_url, &env(ENV_BASE_URL), &cfg.base_url]),
        api_key: first(&[&env(ENV_API_KEY), &cfg.api_key]),
        config_name: name,
    };
    if r.base_url.is_empty() {
        return Err(Error::msg(format!(
            "no base URL: run `interloom auth login` or set {ENV_BASE_URL}"
        )));
    }
    if r.api_key.is_empty() {
        return Err(Error::msg(format!(
            "no API key: run `interloom auth login` or set {ENV_API_KEY}"
        )));
    }
    Ok(r)
}

/// Maps user input to a canonical host name and base URL.
pub fn normalize(input: &str) -> Result<(String, String), Error> {
    let mut s = input.to_lowercase().trim().to_string();
    if s.is_empty() {
        return Err(Error::msg("empty host"));
    }
    let mut scheme = String::new();
    if let Some(i) = s.find("://") {
        scheme = s[..i].to_string();
        s = s[i + 3..].to_string();
    }
    if let Some(i) = s.find(['/', '?', '#']) {
        s.truncate(i);
    }
    let (host, port) = split_host_port(&s);
    if host.is_empty() {
        return Err(Error::msg(format!(
            "invalid host {}",
            json::go_quote(input.as_bytes())
        )));
    }
    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0" | "::1") {
        return Ok((sanitize(&s), format!("http://{s}")));
    }
    let mut host = host;
    if !host.contains('.') {
        host = format!("{host}.{DEFAULT_DOMAIN}");
    }
    if scheme.is_empty() {
        scheme = "https".into();
    }
    let authority = if port.is_empty() {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let base = format!("{scheme}://{authority}");
    let suffix = format!(".{DEFAULT_DOMAIN}");
    let name = match host.strip_suffix(&suffix) {
        Some(n) => n.to_string(),
        None => sanitize(&authority),
    };
    Ok((name, base))
}

fn split_host_port(a: &str) -> (String, String) {
    if a.starts_with('[')
        && let Some(i) = a.find(']')
    {
        let host = a[1..i].to_string();
        let port = a[i + 1..].strip_prefix(':').unwrap_or("").to_string();
        return (host, port);
    }
    match a.rfind(':') {
        Some(i) => (a[..i].to_string(), a[i + 1..].to_string()),
        None => (a.to_string(), String::new()),
    }
}

fn sanitize(s: &str) -> String {
    s.replace([':', '/'], "-").replace(['[', ']'], "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_matches_go() {
        let n = |s: &str| normalize(s).unwrap();
        assert_eq!(n("dev"), ("dev".into(), "https://dev.interloom.com".into()));
        assert_eq!(
            n("DEV.interloom.com/x"),
            ("dev".into(), "https://dev.interloom.com".into())
        );
        assert_eq!(
            n("localhost:8080"),
            ("localhost-8080".into(), "http://localhost:8080".into())
        );
        assert_eq!(
            n("[::1]:9000"),
            ("--1-9000".into(), "http://[::1]:9000".into())
        );
        assert_eq!(
            n("http://api.example.com:81"),
            (
                "api.example.com-81".into(),
                "http://api.example.com:81".into()
            )
        );
        assert!(normalize("  ").is_err());
        assert!(normalize(":80").is_err());
    }
}
