//! Platform helpers: Go-style OS error text, terminal detection, the hidden
//! API key prompt, and opening a browser.

use std::io::{self, Read, Write};

/// Go's `syscall.Errno` text for the common errors, falling back to the
/// lowercased OS message without Rust's " (os error N)" suffix.
fn errno_text(e: &io::Error) -> String {
    #[cfg(unix)]
    if let Some(code) = e.raw_os_error() {
        let known = match code {
            libc::ENOENT => Some("no such file or directory"),
            libc::EACCES => Some("permission denied"),
            libc::EISDIR => Some("is a directory"),
            libc::ENOTDIR => Some("not a directory"),
            libc::EEXIST => Some("file exists"),
            libc::ENOSPC => Some("no space left on device"),
            libc::EROFS => Some("read-only file system"),
            libc::EPERM => Some("operation not permitted"),
            libc::EBADF => Some("bad file descriptor"),
            libc::ENOTEMPTY => Some("directory not empty"),
            libc::ENAMETOOLONG => Some("file name too long"),
            libc::ELOOP => Some("too many levels of symbolic links"),
            libc::EADDRINUSE => Some("address already in use"),
            libc::EADDRNOTAVAIL => Some("cannot assign requested address"),
            libc::ECONNREFUSED => Some("connection refused"),
            libc::ECONNRESET => Some("connection reset by peer"),
            libc::EPIPE => Some("broken pipe"),
            libc::ETIMEDOUT => Some("connection timed out"),
            libc::ENETUNREACH => Some("network is unreachable"),
            libc::EHOSTUNREACH => Some("no route to host"),
            _ => None,
        };
        if let Some(k) = known {
            return k.to_string();
        }
    }
    #[cfg(windows)]
    if let Some(code) = e.raw_os_error() {
        let known = match code {
            2 => Some("The system cannot find the file specified."),
            3 => Some("The system cannot find the path specified."),
            5 => Some("Access is denied."),
            _ => None,
        };
        if let Some(k) = known {
            return k.to_string();
        }
    }
    let s = e.to_string();
    let s = match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    };
    if cfg!(windows) { s } else { s.to_lowercase() }
}

/// Formats an error like Go's `*fs.PathError` (`op path: reason`) when an
/// operation and path are given.
pub fn io_error_text(e: &io::Error, op_path: Option<(&str, &str)>) -> String {
    match op_path {
        Some((op, path)) => format!("{op} {path}: {}", errno_text(e)),
        None => errno_text(e),
    }
}

pub fn path_err<'a>(op: &'a str, path: &'a str) -> impl Fn(io::Error) -> crate::error::Error + 'a {
    move |e| crate::error::Error::msg(io_error_text(&e, Some((op, path))))
}

pub fn read_file(path: &str) -> Result<Vec<u8>, crate::error::Error> {
    std::fs::read(path).map_err(path_err("open", path))
}

#[cfg(unix)]
pub fn stdin_is_tty() -> bool {
    unsafe { libc::isatty(0) == 1 }
}

#[cfg(windows)]
pub fn stdin_is_tty() -> bool {
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE};
    let mut mode = 0;
    unsafe { GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mut mode) != 0 }
}

pub fn read_all_stdin() -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    io::stdin().lock().read_to_end(&mut buf)?;
    Ok(buf)
}

/// Opens `url` in the default browser without waiting for it.
pub fn open_browser(url: &str) -> io::Result<()> {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    cmd.arg(url).spawn().map(|_| ())
}

/// Makes SIGINT and SIGTERM end the process with status 0, as the Go MCP
/// server does when its signal context is cancelled.
pub fn exit_on_interrupt() {
    #[cfg(unix)]
    unsafe {
        extern "C" fn quit(_: libc::c_int) {
            unsafe { libc::_exit(0) };
        }
        libc::signal(libc::SIGINT, quit as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, quit as *const () as libc::sighandler_t);
    }
}

/// Reads a line from the terminal with echo disabled, like Go's
/// `term.ReadPassword`. Ctrl-C restores the terminal and exits with 130.
pub fn prompt_hidden(prompt: &str) -> Result<String, crate::error::Error> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let data = read_password()?;
    eprintln!();
    let key = String::from_utf8_lossy(&data).trim().to_string();
    if key.is_empty() {
        return Err(crate::error::Error::msg("no API key provided"));
    }
    Ok(key)
}

#[cfg(unix)]
static mut SAVED: Option<libc::termios> = None;

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    unsafe {
        #[allow(static_mut_refs)]
        if let Some(t) = SAVED.as_ref() {
            libc::tcsetattr(0, libc::TCSANOW, t);
        }
        libc::write(2, b"\n".as_ptr().cast(), 1);
        libc::_exit(130);
    }
}

#[cfg(unix)]
fn read_password() -> Result<Vec<u8>, crate::error::Error> {
    unsafe {
        let mut old: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut old) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        SAVED = Some(old);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        let mut new = old;
        new.c_lflag &= !libc::ECHO;
        new.c_lflag |= libc::ICANON | libc::ISIG;
        new.c_iflag |= libc::ICRNL;
        libc::tcsetattr(0, libc::TCSANOW, &new);
        let res = read_line_raw();
        libc::tcsetattr(0, libc::TCSANOW, &old);
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
        res
    }
}

#[cfg(windows)]
fn read_password() -> Result<Vec<u8>, crate::error::Error> {
    use windows_sys::Win32::System::Console::*;
    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        let mut old = 0;
        GetConsoleMode(h, &mut old);
        SetConsoleMode(
            h,
            (old & !ENABLE_ECHO_INPUT) | ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT,
        );
        let res = read_line_raw();
        SetConsoleMode(h, old);
        res
    }
}

/// Reads bytes up to a newline, dropping `\r`, like Go's `readPasswordLine`.
fn read_line_raw() -> Result<Vec<u8>, crate::error::Error> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    let mut stdin = io::stdin().lock();
    loop {
        match stdin.read(&mut b) {
            Ok(0) => {
                if out.is_empty() {
                    return Err(crate::error::Error::msg("EOF"));
                }
                return Ok(out);
            }
            Ok(_) => match b[0] {
                b'\n' => return Ok(out),
                b'\r' => {}
                c => out.push(c),
            },
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
}
