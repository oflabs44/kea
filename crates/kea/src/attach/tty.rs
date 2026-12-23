//! The terminal of the person.

use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, IsTerminal, Read, Write};
use std::mem::MaybeUninit;
use std::num::NonZeroU16;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

use kea_client::Size;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// The largest terminal that a pane can have.
const MOST: (u16, u16) = (1000, 500);

/// Keeps the title, and adds an entry of our own to the flags of the Kitty keyboard.
const ENTER: &str = "\x1b[22;0t\x1b[>0u";

/// All that a program can have changed. The sequences for the alternate screen come first, because
/// it has keyboard flags of its own.
macro_rules! normal {
    () => {
        concat!(
            // The end of a string that did not end, and of a link.
            "\x1b\\\x1b]8;;\x1b\\",
            "\x1b[?2026l\x1b[?1049l\x1b[?1047l\x1b[?47l",
            // Keys, the mouse, focus, and paste.
            "\x1b[?1l\x1b>\x1b[?66l\x1b[>4m",
            "\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1005l\x1b[?1006l",
            "\x1b[?1015l\x1b[?1016l\x1b[?2004l",
            // Margins, tab stops, character sets, wrapping, insertion, and colours.
            "\x1b[?6l\x1b[?69l\x1b[r\x1b[?5W\x1b(B\x1b)B\x0f\x1b[?7h\x1b[?45l\x1b[4l\x1b[20l",
            "\x1b[?5l\x1b[0m\x1b[0 q\x1b[?25h",
            "\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\",
        )
    };
}

/// An empty screen. The terminal shows it only with [`DRAWN`], when it can wait for that.
pub const BEGIN: &[u8] = concat!(normal!(), "\x1b[?2026h\x1b[H\x1b[2J").as_bytes();
pub const DRAWN: &[u8] = b"\x1b[?2026l";
const LEAVE: &str = concat!(normal!(), "\x1b[<u\x1b[23;0t");

pub struct Tty {
    /// Opened again, so that it need not block, while the shell keeps its own as it is.
    file: AsyncFd<File>,
    before: Before,
}

enum Before {
    /// Nothing is changed.
    Same,
    Was(libc::termios),
}

/// Whether this process has a terminal of a person.
pub fn is_there() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

impl Tty {
    #[expect(
        unsafe_code,
        reason = "tokio cannot check that a descriptor stays open"
    )]
    pub fn open() -> io::Result<Tty> {
        let mut open = OpenOptions::new();
        open.read(true).write(true);
        open.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
        // Not only `/dev/tty`: kqueue on macOS cannot watch it.
        let file = open.open(name(io::stdin().as_raw_fd())?);
        let file = file.or_else(|_| open.open("/dev/tty"))?;
        let both = Interest::READABLE | Interest::WRITABLE;
        // SAFETY: only the `AsyncFd` has the file, and it is never replaced.
        let file = unsafe { AsyncFd::register_with_interest(file, both) }?;
        Ok(Tty {
            file,
            before: Before::Same,
        })
    }

    #[expect(unsafe_code, reason = "the standard library cannot ask for the size")]
    pub fn size(&self) -> Size {
        let mut found = MaybeUninit::<libc::winsize>::zeroed();
        // SAFETY: the descriptor is open, and TIOCGWINSZ fills a `winsize`. All zeros are one too.
        let found = unsafe {
            libc::ioctl(self.file.as_raw_fd(), libc::TIOCGWINSZ, found.as_mut_ptr());
            found.assume_init()
        };
        let cells = |found: u16, most, else_: u16| {
            let cells = NonZeroU16::new(found.min(most)).or(NonZeroU16::new(else_));
            cells.unwrap_or(NonZeroU16::MIN)
        };
        let (cols, rows) = (
            cells(found.ws_col, MOST.0, 80),
            cells(found.ws_row, MOST.1, 24),
        );
        Size {
            cols,
            rows,
            cell_width: found.ws_xpixel / cols,
            cell_height: found.ws_ypixel / rows,
        }
    }

    /// Raw mode, and an empty screen. What was on it goes up, where a person can scroll to.
    #[expect(unsafe_code, reason = "the standard library cannot change a terminal")]
    pub fn enter(&mut self) -> io::Result<()> {
        let fd = self.file.as_raw_fd();
        let mut now = MaybeUninit::uninit();
        // SAFETY: the descriptor is open, and `tcgetattr` fills it when it gives 0.
        let before = unsafe {
            if libc::tcgetattr(fd, now.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            now.assume_init()
        };
        let mut raw = before;
        // SAFETY: `raw` is a whole `termios`, and the descriptor is open.
        let set = unsafe {
            libc::cfmakeraw(&raw mut raw);
            libc::tcsetattr(fd, libc::TCSANOW, &raw const raw)
        };
        if set != 0 {
            return Err(io::Error::last_os_error());
        }
        self.before = Before::Was(before);
        let away = "\n".repeat(self.size().rows.get().into());
        self.write_now(format!("{ENTER}{away}").as_bytes());
        Ok(())
    }

    /// Puts all back. The text of the pane stays, and the next line comes below it.
    #[expect(unsafe_code, reason = "the standard library cannot change a terminal")]
    pub fn leave(&mut self) {
        if let Before::Was(before) = std::mem::replace(&mut self.before, Before::Same) {
            let last = self.size().rows;
            self.write_now(format!("{LEAVE}\x1b[{last};1H\r\n").as_bytes());
            // What was typed for the program must not go to the shell.
            // SAFETY: the descriptor is open, and `before` is what `tcgetattr` gave.
            unsafe { libc::tcsetattr(self.file.as_raw_fd(), libc::TCSAFLUSH, &raw const before) };
        }
    }

    /// Up to so many bytes that somebody typed. Nothing: the terminal is gone.
    pub async fn read(&self, most: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; most.min(4096)];
        let read = |mut file: &File| file.read(&mut bytes);
        let len = self.file.async_io(Interest::READABLE, read).await?;
        bytes.truncate(len);
        Ok(bytes)
    }

    /// Writes a part, and says how much.
    pub async fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        let write = |mut file: &File| file.write(bytes);
        self.file.async_io(Interest::WRITABLE, write).await
    }

    /// Writes all of it, but waits only a moment for a terminal that takes nothing.
    fn write_now(&self, mut bytes: &[u8]) {
        let until = Instant::now() + Duration::from_secs(1);
        while !bytes.is_empty() && Instant::now() < until {
            match self.file.get_ref().write(bytes) {
                Ok(some) => bytes = &bytes[some..],
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    }
}

/// Also after a panic.
impl Drop for Tty {
    fn drop(&mut self) {
        self.leave();
    }
}

/// The path of a terminal.
#[expect(unsafe_code, reason = "the standard library cannot name a terminal")]
fn name(fd: i32) -> io::Result<std::path::PathBuf> {
    let mut name = [0_u8; 1024];
    // SAFETY: the buffer has the length that is said, and gets a text with a zero at its end.
    let code = unsafe { libc::ttyname_r(fd, name.as_mut_ptr().cast(), name.len()) };
    match (code, CStr::from_bytes_until_nul(&name)) {
        (0, Ok(name)) => Ok(OsStr::from_bytes(name.to_bytes()).into()),
        (0, Err(_)) => Err(ErrorKind::InvalidData.into()),
        (code, _) => Err(io::Error::from_raw_os_error(code)),
    }
}
