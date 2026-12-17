//! CLI errors and stable exit codes.
use serde_json::{Value, json};
use std::io::Write;

#[derive(Debug)]
pub enum Error {
    Msg(String),
    Api { status: u16, body: Option<Value> },
}

impl Error {
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Msg(message.into())
    }

    pub fn api(status: u16, body: &[u8]) -> Self {
        Self::Api {
            status,
            body: serde_json::from_slice(body).ok(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Msg(message) => f.write_str(message),
            Self::Api { status, body } => {
                let message = body
                    .as_ref()
                    .and_then(|v| v["error"]["message"].as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("request failed");
                write!(f, "{message} (HTTP {status})")
            }
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::msg(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::msg(e.to_string())
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // Signed download links can contain credentials in the query string.
        let e = e.without_url();
        match std::error::Error::source(&e) {
            Some(cause) => Self::msg(format!("{e}: {cause}")),
            None => Self::msg(e.to_string()),
        }
    }
}

pub fn emit(err: &Error) -> i32 {
    let mut stderr = std::io::stderr().lock();
    match err {
        Error::Api { status, body } => {
            let _ = match body {
                Some(body) => writeln!(stderr, "{body:#}"),
                None => writeln!(
                    stderr,
                    "{:#}",
                    json!({"error":{"status":status,"message":err.to_string()}})
                ),
            };
            match status {
                401 | 403 => 3,
                404 => 4,
                400 | 422 => 5,
                _ => 1,
            }
        }
        Error::Msg(message) => {
            let _ = writeln!(stderr, "{:#}", json!({"error":{"message":message}}));
            1
        }
    }
}
