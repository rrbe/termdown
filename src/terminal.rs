//! Terminal capabilities, cell measurements, and Unix terminal state.
use crate::render::{CellMetrics, CellPixels};
#[cfg(unix)]
use std::{fs, io::Read};

pub fn supports_kitty_graphics() -> bool {
    // Probe once, before the TUI starts reading keys. Reloads, links and
    // resizes all share the same terminal.
    static SUPPORTED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        // Query a single RGB pixel without storing or displaying it. The
        // device attributes reply marks the end even if the APC was ignored.
        const QUERY: &[u8] = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c";
        const OK: &[u8] = b"\x1b_Gi=31;OK\x1b\\";
        let reply = query_terminal(QUERY, |bytes| {
            bytes.ends_with(b"c") && bytes.windows(3).any(|w| w == b"\x1b[?")
        });
        reply.windows(OK.len()).any(|w| w == OK)
    });
    *SUPPORTED
}

// ─── UNIX Terminal State ────────────────────────────────────────────────────

pub fn is_iterm2() -> bool {
    std::env::var("TERM_PROGRAM")
        .map(|v| v.eq_ignore_ascii_case("iTerm.app"))
        .unwrap_or(false)
}

/// Query the controlling terminal even with piped stdin. Stop at the reply
/// terminator so a following keystroke stays available to the TUI.
#[cfg(unix)]
pub fn query_terminal(request: &[u8], complete: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    use std::io::Write;
    use std::os::fd::AsRawFd;

    let mut response = Vec::new();
    let Ok(mut tty) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
    else {
        return response;
    };
    let fd = tty.as_raw_fd();
    let mut saved = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut saved) } != 0 {
        return response;
    }
    let mut raw = saved;
    raw.c_lflag &= !(libc::ICANON | libc::ECHO);
    raw.c_cc[libc::VMIN] = 0;
    raw.c_cc[libc::VTIME] = 1; // 100 ms inter-byte timeout
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
        return response;
    }

    if tty.write_all(request).is_ok() {
        let start = std::time::Instant::now();
        let mut byte = [0];
        while start.elapsed() < std::time::Duration::from_millis(200)
            && tty.read(&mut byte).ok() == Some(1)
        {
            response.push(byte[0]);
            if complete(&response) {
                break;
            }
        }
    }
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, &saved) };
    response
}

#[cfg(windows)]
fn query_terminal(request: &[u8], complete: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind};
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
    use std::io::{self, Write};
    use std::time::{Duration, Instant};

    let mut response = Vec::new();
    if enable_raw_mode().is_err() {
        return response;
    }
    let mut out = io::stdout().lock();
    if out.write_all(request).and_then(|_| out.flush()).is_ok() {
        let deadline = Instant::now() + Duration::from_millis(200);
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            if !matches!(event::poll(remaining), Ok(true)) {
                break;
            }
            let Ok(Event::Key(key)) = event::read() else {
                break;
            };
            if key.kind == KeyEventKind::Release {
                continue;
            }
            match key.code {
                KeyCode::Esc => response.push(0x1b),
                KeyCode::Char(c) if c.is_ascii() => response.push(c as u8),
                _ => break,
            }
            if complete(&response) {
                break;
            }
        }
    }
    let _ = disable_raw_mode();
    response
}

#[cfg(unix)]
pub fn disable_echo() -> Option<libc::termios> {
    // The terminal displaying the images receives the ACKs even with piped stdin.
    // SAFETY: stdout is a TTY and termios is initialized by tcgetattr.
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(libc::STDOUT_FILENO, &mut termios) != 0 {
            return None;
        }
        let saved = termios;
        termios.c_lflag &= !libc::ECHO;
        (libc::tcsetattr(libc::STDOUT_FILENO, libc::TCSANOW, &termios) == 0).then_some(saved)
    }
}

#[cfg(unix)]
pub fn restore_termios(saved: &libc::termios) {
    // SAFETY: restoring previously saved termios state.
    unsafe {
        libc::tcsetattr(libc::STDOUT_FILENO, libc::TCSANOW, saved);
    }
}

/// Discard pending terminal input without blocking.
#[cfg(unix)]
pub fn flush_input(fd: std::os::fd::RawFd) {
    // SAFETY: tcflush is a standard POSIX call on a process-owned fd.
    unsafe {
        libc::tcflush(fd, libc::TCIFLUSH);
    }
}

/// iTerm2 ignores the Kitty `q=2` response-suppression flag and emits `OK`
/// ACKs anyway. Wait briefly so those bytes reach the input buffer, then
/// discard them. Only call under iTerm2 — the 50ms sleep is wasted overhead
/// on terminals (Ghostty/Kitty/WezTerm) that respect `q=2`.
#[cfg(unix)]
pub fn drain_iterm2_acks() {
    std::thread::sleep(std::time::Duration::from_millis(50));
    flush_input(libc::STDOUT_FILENO);
}

pub fn cell_metrics(previous: Option<CellPixels>) -> CellMetrics {
    let window = crossterm::terminal::window_size().ok();
    let body = window.as_ref().and_then(|ws| {
        let width = u32::from(ws.width).checked_div(u32::from(ws.columns))?;
        let height = u32::from(ws.height).checked_div(u32::from(ws.rows))?;
        (width > 0 && height > 0).then_some(CellPixels { width, height })
    });
    let heading = ghostty_cell(window.as_ref(), previous).or(body);
    CellMetrics {
        heading,
        body,
        iterm2: is_iterm2(),
    }
}

fn ghostty_cell(
    window: Option<&crossterm::terminal::WindowSize>,
    previous: Option<CellPixels>,
) -> Option<CellPixels> {
    // Ghostty reports physical pixels. iTerm2 reports logical points
    // for CSI 16 t, so it should keep using the PTY dimensions.
    if !std::env::var("TERM_PROGRAM").is_ok_and(|name| name.eq_ignore_ascii_case("ghostty"))
        || !supports_kitty_graphics()
    {
        return None;
    }
    if let Some(cell) = previous {
        // Window resizing leaves the font unchanged as long as a cell
        // of this size still accounts for every row and column.
        if window.is_some_and(|ws| {
            u32::from(ws.width) / cell.width == u32::from(ws.columns)
                && u32::from(ws.height) / cell.height == u32::from(ws.rows)
        }) {
            return Some(cell);
        }
        // Leave pending keys to the event loop during a font change.
        if crossterm::event::poll(std::time::Duration::ZERO).unwrap_or(false) {
            return None;
        }
    }
    #[cfg(unix)]
    {
        from_cell_report(&query_terminal(b"\x1b[16t", |bytes| bytes.ends_with(b"t")))
    }
    #[cfg(not(unix))]
    None
}

#[cfg(unix)]
fn from_cell_report(report: &[u8]) -> Option<CellPixels> {
    let (_, size) = std::str::from_utf8(report).ok()?.rsplit_once("\x1b[6;")?;
    let (height, width) = size.strip_suffix('t')?.split_once(';')?;
    let width = u32::from(width.parse::<u16>().ok()?);
    let height = u32::from(height.parse::<u16>().ok()?);
    (width > 0 && height > 0).then_some(CellPixels { width, height })
}
