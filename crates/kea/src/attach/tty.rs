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

/// At the end, input is dropped until none came for so long, and at most until the second one.
const QUIET: Duration = Duration::from_millis(50);
const LATEST: Duration = Duration::from_millis(200);

/// Keeps the title, and adds an entry of our own to the flags of the Kitty keyboard.
pub const ENTER: &str = "\x1b[22;0t\x1b[>0u";
pub const LEAVE: &str = "\x1b[<u\x1b[23;0t";

/// The modes that a program can change here, and what each one is in a new terminal. The filter
/// passes no other one, because this puts back exactly these. Not here are those that are on in some
/// terminals and off in others (such as 12 and 2027), those that make a terminal send something by
/// itself (such as 2031, 2048, and 5522), and those that change its size.
pub const MODES: [(u32, char); 23] = [
    // The alternate screen comes first, because the others are for the normal one.
    (2026, 'l'),
    (1049, 'l'),
    (1047, 'l'),
    (47, 'l'),
    // Keys, the mouse, focus, and paste.
    (1, 'l'),
    (66, 'l'),
    (9, 'l'),
    (1000, 'l'),
    (1002, 'l'),
    (1003, 'l'),
    (1004, 'l'),
    (1005, 'l'),
    (1006, 'l'),
    (1015, 'l'),
    (1016, 'l'),
    (2004, 'l'),
    // Margins, wrapping, colours, and the cursor.
    (6, 'l'),
    (69, 'l'),
    (7, 'h'),
    (45, 'l'),
    (1045, 'l'),
    (5, 'l'),
    (25, 'h'),
];

/// Puts back all that a program can have changed, but for the flags of the keyboard, which the
/// filter counts.
pub fn normal() -> String {
    let modes = MODES.map(|(mode, normal)| format!("\x1b[?{mode}{normal}"));
    [
        // The end of a string that did not end, and of a link.
        "\x1b\\\x1b]8;;\x1b\\",
        &modes.concat(),
        "\x1b>\x1b[>4m",
        // Margins, tab stops, character sets, insertion, and how text looks.
        "\x1b[r\x1b[?5W\x1b(B\x1b)B\x0f\x1b[4l\x1b[20l\x1b[0m\x1b[0\"q\x1b[0 q",
        "\x1b]104\x1b\\",
        &(110..=119)
            .map(|colour| format!("\x1b]{colour}\x1b\\"))
            .collect::<String>(),
    ]
    .concat()
}

pub const EMPTY: &str = "\x1b[H\x1b[2J";
/// An empty screen. The terminal shows it only with [`DRAWN`], when it can wait for that.
pub fn begin() -> String {
    format!("{}\x1b[?2026h{EMPTY}", normal())
}
pub const DRAWN: &[u8] = b"\x1b[?2026l";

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

    /// Puts all back, after `first`, which comes from the filter. The text of the pane stays,
    /// and the next line comes below it.
    #[expect(unsafe_code, reason = "the standard library cannot change a terminal")]
    pub fn leave(&mut self, first: &[u8]) {
        if let Before::Was(before) = std::mem::replace(&mut self.before, Before::Same) {
            let last = self.size().rows;
            let normal = normal();
            let back = format!("{normal}{LEAVE}\x1b[{last};1H\r\n");
            self.write_now(&[first, back.as_bytes()].concat());
            self.drop_late_input();
            // What was typed for the program must not go to the shell.
            // SAFETY: the descriptor is open, and `before` is what `tcgetattr` gave.
            unsafe { libc::tcsetattr(self.file.as_raw_fd(), libc::TCSAFLUSH, &raw const before) };
        }
    }

    /// An answer of the terminal can still be on its way, and the shell would take it as typed text.
    /// None should come, because the filter passes no question. This is for what it does not know.
    fn drop_late_input(&self) {
        let mut bytes = [0; 4096];
        let end = Instant::now() + LATEST;
        let mut quiet = Instant::now() + QUIET;
        while Instant::now() < end.min(quiet) {
            match self.file.get_ref().read(&mut bytes) {
                Ok(0) => return,
                Ok(_) => quiet = Instant::now() + QUIET,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return,
            }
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
        self.leave(b"");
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

/// Whether a person typed the command that runs here: a shell runs it in front, and the terminal collects lines. Below
/// an agent it is neither, because the screen of an agent takes each key. Not when they typed the next line already: they
/// go on, and do not look for a question.
#[expect(unsafe_code, reason = "the standard library cannot ask a terminal")]
pub fn is_typed() -> bool {
    let Ok(terminal) = File::open("/dev/tty") else {
        return false;
    };
    let fd = terminal.as_raw_fd();
    let mut modes = MaybeUninit::<libc::termios>::uninit();
    let mut waits: libc::c_int = 0;
    // SAFETY: the descriptor is open, `tcgetattr` fills the struct when it gives 0, and `ioctl` writes to a local.
    unsafe {
        libc::tcgetpgrp(fd) == libc::getpgrp()
            && libc::tcgetattr(fd, modes.as_mut_ptr()) == 0
            && modes.assume_init().c_lflag & libc::ICANON != 0
            && libc::ioctl(fd, libc::FIONREAD, &mut waits) == 0
            && waits == 0
    }
}
