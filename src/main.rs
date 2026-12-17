//! interloom: an agent-first command line interface for the Interloom REST API.
//!
//! Output is JSON on stdout; errors are a JSON envelope on stderr with stable
//! exit codes.

mod cli;
mod client;
mod commands;
mod config;
mod error;
mod mcp;
mod sys;

fn main() {
    if let Err(err) = cli::execute() {
        std::process::exit(error::emit(&err));
    }
}
