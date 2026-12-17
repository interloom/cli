#![allow(
    clippy::needless_range_loop,
    clippy::manual_strip,
    clippy::result_large_err
)]
//! interloom: an agent-first command line interface for the Interloom REST API.
//!
//! Output is JSON on stdout; errors are a JSON envelope on stderr with stable
//! exit codes. This is a Rust port of the Go CLI with the same commands,
//! flags, output bytes and MCP server.

mod cli;
mod client;
mod commands;
mod config;
mod error;
mod goutil;
mod http_server;
mod json;
mod mcp;
mod sys;

/// Shell completion scripts as cobra v1.10.2 generates them for `interloom`.
fn completion_script(shell: &str, descriptions: bool) -> String {
    let s = match shell {
        "bash" => include_str!("completions/bash.txt"),
        "zsh" => include_str!("completions/zsh.txt"),
        "fish" => include_str!("completions/fish.txt"),
        _ => include_str!("completions/powershell.txt"),
    };
    if descriptions {
        s.to_string()
    } else {
        s.replacen("__complete $", "__completeNoDesc $", 1)
    }
}

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let root = commands::root(args.first().map(String::as_str));
    let code = match cli::execute(root, args, &completion_script) {
        Ok(()) => error::EXIT_OK,
        Err(e) => error::emit(&e),
    };
    std::process::exit(code);
}
