//! Terminal, file and browser operations.

use std::io::{self, BufRead, Read, Write};

pub fn path_err<'a>(op: &'a str, path: &'a str) -> impl Fn(io::Error) -> crate::error::Error + 'a {
    move |e| crate::error::Error::msg(format!("{op} {path}: {e}"))
}

pub fn read_file(path: &str) -> Result<Vec<u8>, crate::error::Error> {
    std::fs::read(path).map_err(path_err("open", path))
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

/// Treat SIGINT and SIGTERM as normal MCP shutdown.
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

/// Reads a line with echo disabled. Restore the console even on Ctrl+C.
pub fn prompt_hidden(prompt: &str) -> Result<String, crate::error::Error> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let data = with_hidden_input(read_line)?;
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
fn with_hidden_input<T>(read: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    unsafe {
        let mut old: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut old) != 0 {
            return Err(io::Error::last_os_error());
        }
        SAVED = Some(old);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        let mut new = old;
        new.c_lflag &= !libc::ECHO;
        new.c_lflag |= libc::ICANON | libc::ISIG;
        new.c_iflag |= libc::ICRNL;
        libc::tcsetattr(0, libc::TCSANOW, &new);
        let res = read();
        libc::tcsetattr(0, libc::TCSANOW, &old);
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
        res
    }
}

#[cfg(windows)]
fn with_hidden_input<T>(read: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    use std::sync::Mutex;
    use windows_sys::Win32::System::Console::*;

    // Windows delivers Ctrl+C on a separate thread. Serialize restoration
    // with disabling echo so an interrupt cannot leave the console hidden.
    static MODE: Mutex<Option<u32>> = Mutex::new(None);
    unsafe extern "system" fn restore(_: u32) -> i32 {
        if let Some(mode) = *MODE.lock().unwrap() {
            unsafe { SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), mode) };
        }
        // Continue to the default handler, which terminates the process.
        0
    }

    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        let mut old = 0;
        let mut saved = MODE.lock().unwrap();
        if GetConsoleMode(h, &mut old) == 0 || SetConsoleCtrlHandler(Some(restore), 1) == 0 {
            return Err(io::Error::last_os_error());
        }
        let hidden = (old & !ENABLE_ECHO_INPUT) | ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT;
        if SetConsoleMode(h, hidden) == 0 {
            let err = io::Error::last_os_error();
            drop(saved);
            SetConsoleCtrlHandler(Some(restore), 0);
            return Err(err);
        }
        *saved = Some(old);
        drop(saved);
        let res = read();
        let mut saved = MODE.lock().unwrap();
        let restore_error = (SetConsoleMode(h, old) == 0).then(io::Error::last_os_error);
        *saved = None;
        drop(saved);
        if SetConsoleCtrlHandler(Some(restore), 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        if let Some(err) = restore_error {
            return Err(err);
        }
        res
    }
}

#[cfg(windows)]
#[test]
fn interrupt_restores_console() {
    use std::os::windows::{io::AsRawHandle, process::CommandExt};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Console::*;

    // Send Ctrl+C only to a private console, never to the test runner's shell.
    if std::env::var_os("INTERLOOM_TEST_CONSOLE").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sys::interrupt_restores_console"])
            .env("INTERLOOM_TEST_CONSOLE", "1")
            .creation_flags(0x10) // CREATE_NEW_CONSOLE
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    static INTERRUPTED: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn observe(_: u32) -> i32 {
        INTERRUPTED.store(true, Ordering::Release);
        1
    }
    let input = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("CONIN$")
        .unwrap();
    let h = input.as_raw_handle();
    let mode = || {
        let mut m = 0;
        assert_ne!(unsafe { GetConsoleMode(h, &mut m) }, 0);
        m
    };
    unsafe {
        let mut pid = 0;
        assert_eq!(GetConsoleProcessList(&mut pid, 1), 1);
        assert_eq!(pid, std::process::id());
        assert_ne!(SetStdHandle(STD_INPUT_HANDLE, h), 0);
        assert_ne!(SetConsoleCtrlHandler(None, 0), 0);
        assert_ne!(SetConsoleCtrlHandler(Some(observe), 1), 0);
    }
    let original = mode();
    assert_ne!(original & ENABLE_ECHO_INPUT, 0);
    with_hidden_input(|| {
        assert_eq!(mode() & ENABLE_ECHO_INPUT, 0);
        assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) }, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !INTERRUPTED.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "Ctrl+C handler did not run");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Check the handler before normal prompt cleanup can restore echo.
        assert_eq!(mode(), original);
        Ok(())
    })
    .unwrap();
    assert_eq!(mode(), original);
}

fn read_line() -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    io::stdin().lock().read_until(b'\n', &mut out)?;
    Ok(out)
}
