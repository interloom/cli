//! Errors and the stderr JSON envelope with stable exit codes, as in the Go
//! `internal/output` package.

use crate::json;
use std::io::Write;

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_AUTH: i32 = 3;
pub const EXIT_NOT_FOUND: i32 = 4;
pub const EXIT_VALIDATION: i32 = 5;

#[derive(Debug)]
pub enum Error {
    /// A plain error message.
    Msg(String),
    /// A non-2xx API response.
    Api {
        status: u16,
        code: String,
        message: String,
        body: Vec<u8>,
    },
}

impl Error {
    pub fn msg(m: impl Into<String>) -> Error {
        Error::Msg(m.into())
    }

    /// Builds an API error from a response body, as `parseAPIError`.
    pub fn api(status: u16, body: Vec<u8>) -> Error {
        let mut code = String::new();
        let mut message = String::new();
        if let Some(v) = json::parse(&body) {
            // Go's Unmarshal into a struct fails on a type mismatch, leaving
            // the fields that were set before it; nested values are checked
            // the same way: only strings are copied.
            if let Some(e) = v.get("error") {
                if let Some(c) = e.get("code").and_then(json::Value::as_str) {
                    code = c.to_string();
                }
                if let Some(m) = e.get("message").and_then(json::Value::as_str) {
                    message = m.to_string();
                }
            }
        }
        Error::Api {
            status,
            code,
            message,
            body,
        }
    }

    pub fn text(&self) -> String {
        match self {
            Error::Msg(m) => m.clone(),
            Error::Api {
                status, message, ..
            } if !message.is_empty() => format!("{message} (HTTP {status})"),
            Error::Api { status, .. } => format!("request failed (HTTP {status})"),
        }
    }

    pub fn is_auth(&self) -> bool {
        matches!(
            self,
            Error::Api {
                status: 401 | 403,
                ..
            }
        )
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Msg(crate::sys::io_error_text(&e, None))
    }
}

fn exit_for_status(s: u16) -> i32 {
    match s {
        401 | 403 => EXIT_AUTH,
        404 => EXIT_NOT_FOUND,
        400 | 422 => EXIT_VALIDATION,
        _ => EXIT_ERROR,
    }
}

/// Go's `json.MarshalIndent(envelope, "", "  ")`.
pub fn envelope(status: u16, code: &str, message: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + 64);
    out.extend_from_slice(b"{\n  \"error\": {\n");
    if status != 0 {
        out.extend_from_slice(format!("    \"status\": {status},\n").as_bytes());
    }
    if !code.is_empty() {
        out.extend_from_slice(b"    \"code\": ");
        json::write_str(&mut out, code.as_bytes(), true);
        out.extend_from_slice(b",\n");
    }
    out.extend_from_slice(b"    \"message\": ");
    json::write_str(&mut out, message.as_bytes(), true);
    out.extend_from_slice(b"\n  }\n}\n");
    out
}

/// `output.EmitError`: writes the envelope to stderr and returns the exit code.
pub fn emit(err: &Error) -> i32 {
    let mut stderr = std::io::stderr().lock();
    match err {
        Error::Api {
            status, code, body, ..
        } => {
            let trimmed = body.trim_ascii();
            let mut out = Vec::new();
            if !trimmed.is_empty() && json::indent_into(body, &mut out) {
                out.push(b'\n');
            } else {
                out = envelope(*status, code, &err.text());
            }
            let _ = stderr.write_all(&out);
            exit_for_status(*status)
        }
        Error::Msg(m) => {
            let _ = stderr.write_all(&envelope(0, "", m));
            EXIT_ERROR
        }
    }
}
