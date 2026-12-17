//! Configs under ~/.config/interloom/<name>.json and credential resolution
//! (flag > env > file).

use crate::error::Error;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;

pub const ENV_API_KEY: &str = "INTERLOOM_API_KEY";
pub const ENV_BASE_URL: &str = "INTERLOOM_BASE_URL";
pub const ENV_CONFIG: &str = "INTERLOOM_CONFIG";
const DEFAULT_DOMAIN: &str = "interloom.com";
const ROOT_FILE: &str = "config.json";

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub organization_slug: String,
}

pub fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

pub fn dir() -> Result<PathBuf, Error> {
    let base = env("XDG_CONFIG_HOME");
    if !base.is_empty() {
        return Ok(PathBuf::from(base).join("interloom"));
    }
    let home = std::env::home_dir().ok_or_else(|| Error::msg("cannot find home directory"))?;
    Ok(home.join(".config").join("interloom"))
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

fn write_private(path: &std::path::Path, data: &impl Serialize) -> Result<(), Error> {
    use std::io::Write;
    let mut bytes = serde_json::to_vec_pretty(data)?;
    bytes.push(b'\n');
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(|e| Error::msg(format!("write {}: {e}", path.display())))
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
        .map_err(|e| Error::msg(format!("create {}: {e}", dir.display())))
}

pub fn save_config(name: &str, cfg: &Config) -> Result<(), Error> {
    let dir = dir()?;
    mkdir_all(&dir)?;
    write_private(&config_path(&dir, name)?, cfg)
}

pub fn list_configs() -> Result<Vec<String>, Error> {
    let dir = dir()?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::msg(format!("read {}: {e}", dir.display()))),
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

pub fn delete_config(name: &str) -> Result<(), Error> {
    let path = config_path(&dir()?, name)?;
    std::fs::remove_file(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::msg(format!("config {name:?} not found")),
        _ => Error::msg(format!("remove {}: {e}", path.display())),
    })?;
    if current_config_name() == name {
        set_current_config_name("")?;
    }
    Ok(())
}

pub fn load_config(name: &str) -> Result<Config, Error> {
    let path = config_path(&dir()?, name)?;
    let data =
        std::fs::read(&path).map_err(|e| Error::msg(format!("read {}: {e}", path.display())))?;
    serde_json::from_slice(&data).map_err(|_| Error::msg(format!("invalid config {name:?}")))
}

pub fn current_config_name() -> String {
    let Ok(dir) = dir() else { return String::new() };
    let Ok(data) = std::fs::read(dir.join(ROOT_FILE)) else {
        return String::new();
    };
    #[derive(Deserialize)]
    struct Settings {
        current_config_name: String,
    }
    serde_json::from_slice::<Settings>(&data)
        .map(|s| s.current_config_name)
        .unwrap_or_default()
}

pub fn set_current_config_name(name: &str) -> Result<(), Error> {
    let dir = dir()?;
    mkdir_all(&dir)?;
    write_private(&dir.join(ROOT_FILE), &json!({"current_config_name": name}))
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
        load_config(&name).unwrap_or_default()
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
    let input = input.trim();
    if input.is_empty() {
        return Err(Error::msg("empty host"));
    }
    let (scheme, rest) = input.split_once("://").unwrap_or(("https", input));
    let invalid = || Error::msg("invalid instance URL");
    let url = reqwest::Url::parse(&format!("{scheme}://{rest}")).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    let host = url.host_str().ok_or_else(invalid)?;
    let local = matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]");
    let scheme = if local { "http" } else { url.scheme() };
    let host = if !local && !host.contains(['.', ':']) {
        format!("{host}.{DEFAULT_DOMAIN}")
    } else {
        host.to_owned()
    };
    // URL parsing drops default ports, but local instances always use HTTP.
    let explicit_port = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok());
    let authority = match explicit_port {
        Some(port) => format!("{host}:{port}"),
        None => host.clone(),
    };
    let name = host
        .strip_suffix(&format!(".{DEFAULT_DOMAIN}"))
        .map(str::to_owned)
        .unwrap_or_else(|| authority.replace(':', "-").replace(['[', ']'], ""));
    Ok((name, format!("{scheme}://{authority}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_instances() {
        let n = |s: &str| normalize(s).unwrap();
        assert_eq!(n("dev"), ("dev".into(), "https://dev.interloom.com".into()));
        assert_eq!(n("localhost:443").1, "http://localhost:443");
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
        assert!(normalize("dev:99999").is_err());
        assert!(normalize("https://user@example.com").is_err());
    }
}
