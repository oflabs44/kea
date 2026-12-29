//! The state of a terminal: what a program wrote, as a screen with the lines before it. Ghostty's
//! libghostty-vt reads the output, and all calls into it are in this file.
//!
//! The library ends the process when one of its own checks fails, and no Rust code can catch that.
//!
//! Adapted from Kea v1 (branch `kea-serve`, `crates/serve/src/screen.rs` and `status.rs`, and `src/vt.rs`, see
//! `NOTICE.md`).
#![expect(unsafe_code, reason = "the library has a C interface")]

mod image;
mod keys;
mod mouse;
mod select;
mod view;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::fmt;
use std::ptr;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use libghostty_vt_sys as ffi;

pub use image::{Has as ImageHas, Image, Images, MOST_IMAGES, Name, Sending};
pub use keys::{Key, without_keys};
pub use mouse::{MouseAction, MouseButton, MouseEvent};
pub use view::{
    Cell, Colors, Cursor, CursorShape, Layer, Piece, Rgb, Underline, View, WheelTo, Width,
};

/// The most rows that are kept from before the screen. The library drops a whole page at once, so
/// it can have some hundred fewer.
pub const MOST_LINES: usize = 10_000;
/// The most memory for them. Only wide lines with many colours get there first.
const MOST_BYTES: usize = 16 << 20;
/// Of a sequence that the library does not know. The protocol for going on wants as much, and up to here the library
/// takes no memory for it.
const MOST_UNKNOWN: usize = 2048;

/// The most bytes of a sequence that is not finished. The library keeps them, because it can copy a
/// terminal in the middle of one only when it has them. Longer ones are very long titles, or images in one sequence.
const MOST_UNFINISHED: usize = 1 << 20;

/// The most text that a program can put into a clipboard, in bytes: what fits into a sequence of 1 MiB, which has it
/// in base64.
const MOST_COPIED: usize = (1 << 20) / 4 * 3;

/// Cancels a sequence that is not finished.
const CANCEL: u8 = 0x18;

/// A call that the library refused, such as when there is no memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    pub call: &'static str,
    pub code: ffi::Result::Type,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed with code {}", self.call, self.code)
    }
}

impl std::error::Error for Error {}

fn check(call: &'static str, code: ffi::Result::Type) -> Result<(), Error> {
    match code {
        ffi::Result::SUCCESS => Ok(()),
        code => Err(Error { call, code }),
    }
}

/// What a person sees, as text. No character in it does something to a terminal that shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The rows before the screen that were asked for, the oldest first. While a program uses the
    /// alternate screen, they are all rows of the normal one, also those that it covers. `None`:
    /// it is in the middle of a sequence that is too long, and they cannot be read until its end.
    pub before: Option<Vec<String>>,
    /// Without the spaces at the end of each row.
    pub screen: Vec<String>,
    /// Row and column, from 0. `None`: the program hid it.
    pub cursor: Option<(u16, u16)>,
    pub cols: u16,
    pub rows: u16,
    pub title: String,
    /// The program has the alternate screen, as an editor or a pager does.
    pub alternate: bool,
}

/// Whether a row that is only there because a line was too long stays a row of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrapped {
    Rows,
    Joined,
}

/// What a program says that it does, by the Program Status Protocol (OSC 7501).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Idle,
    Working,
    /// It waits for the person. `None`: it did not say for what.
    Blocked(Option<Need>),
    Done,
    Error,
}

/// What a blocked program needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Permission,
    Question,
    /// A sign-in.
    Auth,
}

/// In characters. More than a window shows in one line.
const LONGEST_ASK: usize = 120;

/// What a program reported last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    pub status: Status,
    /// Which program says it, such as `claude-code`. The library takes only up to 32 letters, digits,
    /// and `_.+-`. `None`: it did not say, or something else.
    pub app: Option<String>,
    /// What a blocked program asks, in its own words.
    pub asks: Option<String>,
}

impl Reported {
    /// The report that says this.
    fn report(&self) -> String {
        let state = match self.status {
            Status::Idle => "idle",
            Status::Working => "working",
            Status::Blocked(None) => "blocked",
            Status::Blocked(Some(Need::Permission)) => "blocked:kind=permission",
            Status::Blocked(Some(Need::Question)) => "blocked:kind=question",
            Status::Blocked(Some(Need::Auth)) => "blocked:kind=auth",
            Status::Done => "done",
            Status::Error => "error",
        };
        let app = (self.app.as_ref()).map_or(String::new(), |app| format!(":app={app}"));
        let asks = (self.asks.as_ref()).map_or(String::new(), |asks| {
            format!(":msg={}", BASE64_STANDARD.encode(asks))
        });
        format!("\x1b]7501;state={state}{app}{asks}\x1b\\")
    }
}

pub struct Screen {
    terminal: Handle,
    /// What the callbacks got. From `Box::into_raw`, so that they and this type reach it the same
    /// way.
    heard: *mut Heard,
    /// The width and height of a cell in pixels, 0 when nobody knows them.
    cell: (u16, u16),
    /// Its images can have a name in the place of their pixels.
    takes_names: bool,
    most_images: u64,
    made: image::Kept,
}

#[derive(Default)]
struct Heard {
    /// What the library answered in the call before.
    answers: Vec<u8>,
    status: Option<Reported>,
    /// Whether the window is light. `None`: nobody said it.
    is_light: Option<bool>,
    copied: Copied,
    resumes: Vec<Vec<u8>>,
}

/// What a program put into the clipboards of the person (OSC 52), the last text for each.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Copied {
    pub clipboard: Option<String>,
    /// What the middle button pastes on Linux.
    pub selection: Option<String>,
}

/// The look of the window, for a program that asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub colors: Colors,
    pub cursor: Rgb,
    pub is_light: bool,
}

// SAFETY: The library binds a terminal to no thread. It wants one call at a time, and this type is
// not `Sync`. Only those calls reach what the callbacks got.
unsafe impl Send for Screen {}

/// A terminal of the library.
struct Handle(ffi::Terminal);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: The library made it (or it is NULL, which is allowed), and it is freed once.
        unsafe { ffi::ghostty_terminal_free(self.0) };
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: It came from `Box::into_raw` and is freed once. The callback runs only inside a
        // call that writes or resizes, and none comes after this.
        drop(unsafe { Box::from_raw(self.heard) });
    }
}

/// The end of the rows before a screen that somebody has a picture of. It stays between the same characters when more
/// rows come, and at a new size.
pub enum Mark {
    /// There were none.
    Nothing,
    /// They were behind the alternate screen, where the library marks nothing.
    Covered,
    After(Tracked),
}

/// A cell of a terminal that the library follows.
pub struct Tracked(ffi::TrackedGridRef);

// SAFETY: As for `Screen`. The engine uses both on one thread.
unsafe impl Send for Tracked {}

impl Drop for Tracked {
    fn drop(&mut self) {
        // SAFETY: The library made it, and it is freed once, which can be after its terminal.
        unsafe { ffi::ghostty_tracked_grid_ref_free(self.0) };
    }
}

/// Some rows from before a [`Mark`].
pub struct Earlier {
    /// As they are at this width.
    pub cols: u16,
    pub rows: usize,
    /// For a new terminal of that width: it writes these rows and nothing else.
    pub output: Vec<u8>,
    /// How many older ones there are.
    pub more: usize,
    /// The line of the last one goes on in the row below it.
    pub goes_on: bool,
    /// Where those end.
    pub before: Mark,
}

/// How much a picture has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Has {
    All,
    /// Not the rows before the screen, which can be too many.
    ScreenOnly,
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Result<Screen, Error> {
        image::install();
        let mut raw = ptr::null_mut();
        // SAFETY: The pointer to write to is valid, and NULL is the default allocator.
        check("ghostty_terminal_new", unsafe {
            ffi::ghostty_terminal_new(ptr::null(), &raw mut raw, cols, rows)
        })?;
        let screen = Screen {
            terminal: Handle(raw),
            heard: Box::into_raw(Box::default()),
            cell: (0, 0),
            takes_names: false,
            most_images: MOST_IMAGES,
            made: image::Kept::default(),
        };
        let answer: unsafe extern "C" fn(ffi::Terminal, *mut c_void, *const u8, usize) = on_answer;
        let status: unsafe extern "C" fn(
            ffi::Terminal,
            *mut c_void,
            *const ffi::TerminalProgramStatus,
        ) = on_status;
        let prompt: unsafe extern "C" fn(
            ffi::Terminal,
            *mut c_void,
            *const ffi::TerminalSemanticPrompt,
        ) = on_prompt;
        let scheme: unsafe extern "C" fn(
            ffi::Terminal,
            *mut c_void,
            *mut ffi::ColorScheme::Type,
        ) -> bool = on_scheme;
        let unknown: unsafe extern "C" fn(
            ffi::Terminal,
            *mut c_void,
            *const ffi::TerminalUnknownSequence,
        ) = on_unknown;
        let (most_lines, most_bytes, images) = (MOST_LINES, MOST_BYTES, MOST_IMAGES);
        let (most_unfinished, most_unknown) = (MOST_UNFINISHED, MOST_UNKNOWN);
        // To read an image from a file or from shared memory stays off, as the library has it.
        let options: [(ffi::TerminalOption::Type, *const c_void); 11] = [
            (ffi::TerminalOption::USERDATA, screen.heard.cast()),
            (ffi::TerminalOption::WRITE_PTY, answer as *const c_void),
            (ffi::TerminalOption::PROGRAM_STATUS, status as *const c_void),
            (
                ffi::TerminalOption::SEMANTIC_PROMPT,
                prompt as *const c_void,
            ),
            (ffi::TerminalOption::COLOR_SCHEME, scheme as *const c_void),
            (
                ffi::TerminalOption::UNKNOWN_SEQUENCE,
                unknown as *const c_void,
            ),
            (
                ffi::TerminalOption::UNKNOWN_MAX_BYTES,
                (&raw const most_unknown).cast(),
            ),
            (
                ffi::TerminalOption::SCROLLBACK_MAX_LINES,
                (&raw const most_lines).cast(),
            ),
            (
                ffi::TerminalOption::SCROLLBACK_MAX_BYTES,
                (&raw const most_bytes).cast(),
            ),
            (
                ffi::TerminalOption::KITTY_IMAGE_STORAGE_LIMIT,
                (&raw const images).cast(),
            ),
            (
                ffi::TerminalOption::CONTINUATION_MAX_BYTES,
                (&raw const most_unfinished).cast(),
            ),
        ];
        for (option, value) in options {
            // SAFETY: The callbacks and their data go as they are, and the limits as pointers to the
            // type that the library documents, which it copies. The data lives until `Drop`.
            check("ghostty_terminal_set", unsafe {
                ffi::ghostty_terminal_set(raw, option, value)
            })?;
        }
        Ok(screen)
    }

    /// Reads output, and gives the answers to what it asked the terminal.
    pub fn write(&mut self, output: &[u8]) -> Vec<u8> {
        self.write_with_images(output);
        self.answers()
    }

    /// From now on, a program that asks hears of this look. The colours that it changed itself stay.
    pub fn set_look(&mut self, look: &Look) -> Result<(), Error> {
        self.set_colors(&look.colors)?;
        let [r, g, b] = look.cursor;
        let cursor = ffi::ColorRgb { r, g, b };
        // SAFETY: The terminal is valid, and the library copies the colour.
        check("ghostty_terminal_set", unsafe {
            let option = ffi::TerminalOption::COLOR_CURSOR;
            ffi::ghostty_terminal_set(self.terminal.0, option, (&raw const cursor).cast())
        })?;
        // SAFETY: It is valid until `Drop`, and no callback runs now.
        unsafe { (*self.heard).is_light = Some(look.is_light) };
        Ok(())
    }

    /// What a program must hear about the look that asked to be told of each change (mode 2031). The library answers
    /// only questions.
    pub fn look_news(&self) -> Result<&'static [u8], Error> {
        // SAFETY: As in `set_look`.
        let is_light = unsafe { (*self.heard).is_light };
        Ok(match is_light {
            Some(is_light) if self.mode(2031)? => match is_light {
                true => b"\x1b[?997;2n",
                false => b"\x1b[?997;1n",
            },
            _ => b"",
        })
    }

    /// Forgets a sequence whose end will not come.
    pub fn cancel(&mut self) {
        self.write(&[CANCEL]);
    }

    /// The size of a cell is in pixels, 0 when nobody knows it. Gives what a program must hear that
    /// asked to be told in its input (mode 2048).
    pub fn resize(&mut self, cols: u16, rows: u16, cell: (u16, u16)) -> Result<Vec<u8>, Error> {
        let (width, height) = (cell.0.into(), cell.1.into());
        // SAFETY: The terminal is valid.
        check("ghostty_terminal_resize", unsafe {
            ffi::ghostty_terminal_resize(self.terminal.0, cols, rows, width, height)
        })?;
        self.cell = cell;
        Ok(self.answers())
    }

    /// Writes the whole terminal to `out`, in place of what it has: output that makes the same one again from a new one of the same size:
    /// the rows before the screen, the screen (below it the normal one, when the program uses the
    /// alternate one), the cursor, the modes, the title, the status, and the start of a sequence that
    /// is not finished. `false`: the library no longer has that start, so there is none until its end.
    ///
    /// `out` is of the caller, because a picture can have many MB, and the next one can use the same
    /// memory. An error too: the text alone has more than `most` bytes. The rest is not counted.
    ///
    /// Not in it: the images behind the alternate screen, the marks of shell prompts, a cursor that the program saved itself
    /// (ESC 7), and what the alternate screen had before the program left it.
    pub fn picture(
        &self,
        has: Has,
        images: Images,
        most: usize,
        out: &mut Vec<u8>,
    ) -> Result<bool, Error> {
        out.clear();
        let terminal = &self.terminal;
        let Some(unfinished) = terminal.unfinished()? else {
            return Ok(false);
        };
        let modes = Modes::of(terminal)?;
        out.extend(terminal.extras(ffi::FORMATTER_EXTRA_TABSTOPS)?);
        out.extend(&modes.before);
        if let Some(enter) = terminal.alternate()? {
            let Some(normal) = terminal.normal()? else {
                return Ok(false);
            };
            normal.content(has, most, out)?;
            // What the program gets back when it leaves the alternate screen: 1049 saves it here.
            out.extend(normal.extras(CURSOR)?);
            out.extend(normal.cursor_shape()?);
            out.extend(format!("\x1b[?{enter}h").bytes());
            // The alternate screen starts with the style and character sets of the normal one. A
            // soft reset ends them, on this screen alone.
            out.extend(b"\x1b[!p\x1b[H\x1b[2J");
            out.extend(&modes.before);
        }
        terminal.content(has, most, out)?;
        let text = out.len();
        self.write_images(images, None, out)?;
        if out.len() > most {
            // The rows count more.
            out.truncate(text);
        }
        out.extend(&modes.after);
        out.extend(terminal.colors()?);
        out.extend(terminal.cursor_shape()?);
        // The modes are in this only to tell how the cursor's position counts (origin mode).
        let rest = terminal.extras(ffi::FORMATTER_EXTRA_MODES | REGION | CURSOR)?;
        out.extend(rest.strip_prefix(&modes.all[..]).unwrap_or(&rest));
        // SAFETY: MOUSE_SHIFT_CAPTURE is a `bool`, and has no value until the program sets it.
        if let Ok(taken) = unsafe { terminal.get::<bool>(ffi::TerminalData::MOUSE_SHIFT_CAPTURE) } {
            out.extend(format!("\x1b[>{}s", u8::from(taken)).bytes());
        }
        let title = terminal.raw_title()?;
        if !title.is_empty() {
            out.extend(b"\x1b]2;");
            out.extend(title);
            out.extend(b"\x1b\\");
        }
        out.extend(
            self.status()
                .map(Reported::report)
                .unwrap_or_default()
                .bytes(),
        );
        // Last: the output after this finishes it.
        out.extend(unfinished);
        Ok(true)
    }

    /// Writes what a program that ended leaves to `out`, for the screen of the next one: its rows with their
    /// colours, and nothing of what it set. What comes after them begins in a row of its own. Of a program that
    /// ended in the alternate screen, they are those of the normal one. `most`: as for [`Screen::picture`].
    pub fn leaves(&self, has: Has, most: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        out.clear();
        let terminal = &self.terminal;
        match terminal.alternate()? {
            None => terminal.content(has, most, out)?,
            Some(_) => {
                if let Some(normal) = terminal.normal()? {
                    normal.content(has, most, out)?;
                }
            }
        }
        // The empty rows below the last text.
        let rows = out.trim_ascii_end().len();
        out.truncate(rows);
        if !out.is_empty() {
            // No style and no link goes on.
            out.extend(b"\x1b[0m\x1b]8;;\x1b\\\r\n");
        }
        Ok(())
    }

    /// Marks where the rows before the screen end now.
    pub fn mark(&self) -> Result<Mark, Error> {
        if self.is_alternate()? {
            return Ok(Mark::Covered);
        }
        // SAFETY: SCROLLBACK_ROWS is a `size_t`.
        let before = unsafe { self.terminal.get(ffi::TerminalData::SCROLLBACK_ROWS) }?;
        self.mark_after(before)
    }

    /// Marks where the first `rows` rows end.
    fn mark_after(&self, rows: usize) -> Result<Mark, Error> {
        let Some(last) = rows.checked_sub(1) else {
            return Ok(Mark::Nothing);
        };
        // The last of them and not the row after it, which the program can still move. And its last cell with
        // something in it: at a narrower size, a mark in the blanks would stay behind the end of its line.
        let y = last as u32;
        let at = (self.terminal).track(ffi::PointTag::SCREEN, self.last(y)?, y)?;
        Ok(Mark::After(at))
    }

    /// The last cell of a row with something in it, or the first one.
    pub fn last(&self, row: u32) -> Result<u16, Error> {
        let mut x = self.size()?.0 - 1;
        while x > 0 && self.terminal.is_blank(ffi::PointTag::SCREEN, x, row)? {
            x -= 1;
        }
        Ok(x)
    }

    /// The width and height of a cell in pixels, 0 when nobody knows them.
    pub fn cell(&self) -> (u16, u16) {
        self.cell
    }

    /// Its columns and rows.
    pub fn size(&self) -> Result<(u16, u16), Error> {
        // SAFETY: Both are a `uint16_t`.
        unsafe {
            Ok((
                self.terminal.get(ffi::TerminalData::COLS)?,
                self.terminal.get(ffi::TerminalData::ROWS)?,
            ))
        }
    }

    /// Follows the text of a row, counted from the oldest one that it has.
    pub fn follow(&self, row: usize) -> Result<Tracked, Error> {
        self.terminal.track(ffi::PointTag::SCREEN, 0, row as u32)
    }

    /// The cursor is in the last row.
    pub fn is_at_last_row(&self) -> Result<bool, Error> {
        // SAFETY: CURSOR_Y is a `uint16_t`.
        let row: u16 = unsafe { self.terminal.get(ffi::TerminalData::CURSOR_Y) }?;
        Ok(row + 1 == self.size()?.1)
    }

    /// The newest `rows` rows before the mark. Fewer when they have more than `most` bytes, and one that alone has
    /// more comes as plain text. They begin with the begin of a line, if one begins in them, so that whoever has them
    /// can wrap them for another width. `None`: they are behind the alternate screen.
    pub fn earlier(&self, mark: &Mark, rows: usize, most: usize) -> Result<Option<Earlier>, Error> {
        let terminal = &self.terminal;
        let (cols, _) = self.size()?;
        let end = match mark {
            Mark::Covered => return Ok(None),
            _ if self.is_alternate()? => return Ok(None),
            Mark::Nothing => None,
            Mark::After(tracked) => match tracked.place()? {
                // A wide character that no longer fits in its row goes to the next one, and leaves the mark in the gap.
                Some((x, y))
                    if terminal.width_and_text(ffi::PointTag::SCREEN, x, y)?.0
                        == ffi::CellWide::SPACER_HEAD =>
                {
                    Some((0, y + 1))
                }
                at => at,
            },
        };
        // At a new size, the last row can go on after the mark.
        let (to, end) = end.map_or((0, 0), |(x, y)| (x, y as usize + 1));
        let mut count = rows.min(end);
        let mut output = Vec::new();
        while count > 0 {
            output.clear();
            output.extend(Modes::of(terminal)?.before);
            output.extend(terminal.colors()?);
            let mut first = (end - count) as u32;
            let last = (to, end as u32 - 1);
            for row in first.max(1)..=last.1 {
                if !terminal.row_says(ffi::RowData::WRAP, ffi::PointTag::SCREEN, row - 1)? {
                    first = row;
                    count = end - row as usize;
                    break;
                }
            }
            match terminal.span(ffi::PointTag::SCREEN, first, last, most, &mut output) {
                Ok(()) => break,
                // Too long with its colours. Without the row, nobody would get to those before it.
                Err(_) if count == 1 => {
                    output.clear();
                    let row = terminal.rows(ffi::PointTag::SCREEN, first, last.1, Wrapped::Rows)?;
                    let text = row.concat();
                    output.extend(&text.as_bytes()[..text.floor_char_boundary(most)]);
                    break;
                }
                Err(_) => count /= 2,
            }
        }
        if count > 0 {
            let ids = terminal.shown_images((end - count) as u32, end as u32 - 1)?;
            if !ids.is_empty() {
                let text = std::mem::take(&mut output);
                self.write_images(Images::Names, Some(&ids), &mut output)?;
                output.extend(text);
            }
        }
        Ok(Some(Earlier {
            cols,
            rows: count,
            output,
            more: end - count,
            goes_on: match end.checked_sub(1) {
                None => false,
                // At a new size, the rest of the line can be in the same row.
                Some(y) if self.last(y as u32)? > to => true,
                Some(y) => terminal.goes_on(ffi::PointTag::SCREEN, y as u32)?,
            },
            before: self.mark_after(end - count)?,
        }))
    }

    /// A full-screen program has the screen.
    pub fn is_alternate(&self) -> Result<bool, Error> {
        // SAFETY: ACTIVE_SCREEN is a `GhosttyTerminalScreen`.
        let active = unsafe {
            (self.terminal).get::<ffi::TerminalScreen::Type>(ffi::TerminalData::ACTIVE_SCREEN)
        }?;
        Ok(active == ffi::TerminalScreen::ALTERNATE)
    }

    /// What the program set that says how it and its terminal talk: the modes, and how keys are
    /// encoded. As output for a new terminal, which takes the place of this one while the program
    /// goes on.
    pub fn modes(&self) -> Result<Vec<u8>, Error> {
        let Modes { before, after, .. } = Modes::of(&self.terminal)?;
        let keys = ffi::FORMATTER_EXTRA_KEYBOARD | ffi::FORMATTER_EXTRA_KITTY_KEYBOARD;
        Ok([before, after, self.terminal.extras(keys)?].concat())
    }

    fn answers(&mut self) -> Vec<u8> {
        // SAFETY: It is valid until `Drop`, and no callback runs now.
        std::mem::take(unsafe { &mut (*self.heard).answers })
    }

    /// From now on, [`Screen::copied`] has what the program copies. A program can never read a clipboard.
    pub fn hear_copies(&mut self) -> Result<(), Error> {
        let copy: unsafe extern "C" fn(ffi::Terminal, *mut c_void, *const ffi::ClipboardWrite) =
            on_copy;
        // Of the Kitty protocol (OSC 5522), which the server refuses. The library would keep up to 64 MiB of one.
        let none = 0_usize;
        for (option, value) in [
            (ffi::TerminalOption::CLIPBOARD_WRITE, copy as *const c_void),
            (
                ffi::TerminalOption::CLIPBOARD_WRITE_MAX_BYTES,
                (&raw const none).cast(),
            ),
        ] {
            // SAFETY: As in `new`.
            check("ghostty_terminal_set", unsafe {
                ffi::ghostty_terminal_set(self.terminal.0, option, value)
            })?;
        }
        Ok(())
    }

    /// Takes what the program copied since the last time.
    pub fn copied(&mut self) -> Copied {
        // SAFETY: It is valid until `Drop`, and no callback runs now.
        std::mem::take(unsafe { &mut (*self.heard).copied })
    }

    /// Takes the reports since the last time of how programs go on (OSC 7577), without their number. Nobody checked them.
    pub fn resumes(&mut self) -> Vec<Vec<u8>> {
        // SAFETY: It is valid until `Drop`, and no callback runs now.
        std::mem::take(unsafe { &mut (*self.heard).resumes })
    }

    /// The folder that the program reported (OSC 7), as it wrote it, such as `file://host/path`. Empty:
    /// it reported none.
    pub fn folder(&self) -> Result<String, Error> {
        // SAFETY: PWD is a string.
        let folder = unsafe { self.terminal.string(ffi::TerminalData::PWD) }?;
        Ok(String::from_utf8_lossy(&folder).into_owned())
    }

    /// What the program said last that it does. Only of itself: what it says of its parts, such as
    /// the helpers of an agent, is left out.
    pub fn status(&self) -> Option<&Reported> {
        // SAFETY: It is valid until `Drop`, and no callback runs while this is borrowed.
        unsafe { (*self.heard).status.as_ref() }
    }

    /// For a new terminal in the place of another one, whose program goes on.
    pub fn set_status(&mut self, status: Option<Reported>) {
        // SAFETY: It is valid until `Drop`, and no callback runs now.
        unsafe { (*self.heard).status = status };
    }

    /// What it shows, with at most `before` rows from before the screen.
    pub fn shown(&self, before: usize, wrapped: Wrapped) -> Result<Shown, Error> {
        use ffi::{PointTag, TerminalData as Data};
        let terminal = &self.terminal;
        let alternate = self.is_alternate()?;
        // SAFETY: Each has the type that the library documents for it.
        let (cols, rows, col, row, is_visible) = unsafe {
            (
                terminal.get::<u16>(Data::COLS)?,
                terminal.get::<u16>(Data::ROWS)?,
                terminal.get::<u16>(Data::CURSOR_X)?,
                terminal.get::<u16>(Data::CURSOR_Y)?,
                terminal.get::<bool>(Data::CURSOR_VISIBLE)?,
            )
        };
        let last = u32::from(rows) - 1;
        let mut screen = terminal.rows(PointTag::ACTIVE, 0, last, wrapped)?;
        let before = match (before, alternate) {
            (0, _) => Some(Vec::new()),
            (before, false) => Some(terminal.history(before, wrapped)?),
            (before, true) => match terminal.normal()? {
                None => None,
                Some(normal) => {
                    let mut covered = normal.rows(PointTag::ACTIVE, 0, last, wrapped)?;
                    while covered.last().is_some_and(String::is_empty) {
                        covered.pop();
                    }
                    let more = before.saturating_sub(covered.len());
                    let mut all = match more {
                        0 => Vec::new(),
                        more => normal.history(more, wrapped)?,
                    };
                    all.extend(covered);
                    Some(all.split_off(all.len().saturating_sub(before)))
                }
            },
        };
        if wrapped == Wrapped::Rows {
            screen.resize(rows.into(), String::new());
        }
        Ok(Shown {
            before,
            screen,
            cursor: is_visible.then_some((row, col)),
            cols,
            rows,
            title: terminal.title()?,
            alternate,
        })
    }
}

/// The cursor, and what the next character is written in.
const CURSOR: ffi::FormatterExtras = ffi::FORMATTER_EXTRA_CURSOR
    | ffi::FORMATTER_EXTRA_STYLE
    | ffi::FORMATTER_EXTRA_HYPERLINK
    | ffi::FORMATTER_EXTRA_PROTECTION
    | ffi::FORMATTER_EXTRA_KITTY_KEYBOARD
    | ffi::FORMATTER_EXTRA_CHARSETS;

/// The scrolling region, and the rest that comes after the text.
const REGION: ffi::FormatterExtras = ffi::FORMATTER_EXTRA_SCROLLING_REGION
    | ffi::FORMATTER_EXTRA_PWD
    | ffi::FORMATTER_EXTRA_KEYBOARD;

/// The sequences of the modes that differ from those of a new terminal.
struct Modes {
    all: Vec<u8>,
    /// How characters join into cells (2027), which the text needs.
    before: Vec<u8>,
    /// The others, which would change how the text is written.
    after: Vec<u8>,
}

impl Modes {
    fn of(terminal: &Handle) -> Result<Modes, Error> {
        let all = terminal.extras(ffi::FORMATTER_EXTRA_MODES)?;
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for mode in all.split(|b| *b == 0x1b).filter(|mode| !mode.is_empty()) {
            let to = match mode {
                b"[?2027h" | b"[?2027l" => &mut before,
                // The alternate screen is entered on its own, and 1048 would save the cursor.
                b"[?47h" | b"[?1047h" | b"[?1048h" | b"[?1049h" => continue,
                // Of the forms for the mouse, the last one counts. The library gives them by their number, but
                // programs that ask for both this one and 1006 want 1006.
                b"[?1015h" => {
                    after.splice(0..0, *b"\x1b[?1015h");
                    continue;
                }
                _ => &mut after,
            };
            to.push(0x1b);
            to.extend(mode);
        }
        Ok(Modes { all, before, after })
    }
}

/// How the library writes text.
struct Format {
    emit: ffi::FormatterFormat::Type,
    /// A line that was too long for one row is one line.
    unwrap: bool,
    /// Without the spaces at the end of a line, and without empty rows at the end.
    trim: bool,
    extras: ffi::FormatterExtras,
}

impl Format {
    fn plain(wrapped: Wrapped) -> Format {
        Format {
            emit: ffi::FormatterFormat::PLAIN,
            unwrap: wrapped == Wrapped::Joined,
            trim: true,
            extras: ffi::FORMATTER_EXTRAS_NONE,
        }
    }

    /// As terminal output. A line that was too long stays one, so it wraps again.
    fn output(extras: ffi::FormatterExtras) -> Format {
        Format {
            emit: ffi::FormatterFormat::VT,
            unwrap: true,
            trim: false,
            extras,
        }
    }
}

/// The bytes that the library made with its default allocator, which this frees.
fn taken(data: *mut u8, len: usize) -> Vec<u8> {
    if data.is_null() {
        return Vec::new();
    }
    // SAFETY: Every caller got `len` bytes at `data` from the library, and gives them only here.
    unsafe {
        let bytes = std::slice::from_raw_parts(data, len).to_vec();
        ffi::ghostty_free(ptr::null(), data, len);
        bytes
    }
}

impl Tracked {
    /// The terminal dropped it: it has too many rows, or the program cleared them.
    pub fn is_gone(&self) -> bool {
        matches!(self.place(), Ok(None))
    }

    /// The row where it is now, from the oldest one that the terminal has. `None`: it is gone.
    pub fn row(&self) -> Result<Option<usize>, Error> {
        Ok(self.place()?.map(|(_, row)| row as usize))
    }

    /// The column and the row, from the oldest one that the terminal has. `None`: it is gone.
    fn place(&self) -> Result<Option<(u16, u32)>, Error> {
        let mut at = ffi::PointCoordinate::default();
        // SAFETY: The reference and the pointer to write to are valid.
        let code = unsafe {
            ffi::ghostty_tracked_grid_ref_point(self.0, ffi::PointTag::SCREEN, &raw mut at)
        };
        if code == ffi::Result::NO_VALUE {
            return Ok(None);
        }
        check("ghostty_tracked_grid_ref_point", code)?;
        Ok(Some((at.x, at.y)))
    }
}

impl Handle {
    fn write(&self, bytes: &[u8]) {
        // SAFETY: The terminal is valid, and `bytes` is for its length during the call.
        unsafe { ffi::ghostty_terminal_vt_write(self.0, bytes.as_ptr(), bytes.len()) };
    }

    /// # Safety
    ///
    /// `T` must be the type that the library documents for `data`.
    unsafe fn get<T: Default>(&self, data: ffi::TerminalData::Type) -> Result<T, Error> {
        let mut value = T::default();
        // SAFETY: The terminal is valid, and the caller promises the type.
        check("ghostty_terminal_get", unsafe {
            ffi::ghostty_terminal_get(self.0, data, (&raw mut value).cast())
        })?;
        Ok(value)
    }

    fn title(&self) -> Result<String, Error> {
        Ok(harmless(&String::from_utf8_lossy(&self.raw_title()?)))
    }

    fn raw_title(&self) -> Result<Vec<u8>, Error> {
        // SAFETY: TITLE is a string.
        unsafe { self.string(ffi::TerminalData::TITLE) }
    }

    /// # Safety
    ///
    /// The library must document `data` as a string.
    unsafe fn string(&self, data: ffi::TerminalData::Type) -> Result<Vec<u8>, Error> {
        // SAFETY: The caller promises the type.
        let string: ffi::String = unsafe { self.get(data) }?;
        if string.len == 0 {
            return Ok(Vec::new());
        }
        // SAFETY: It is valid until the terminal changes, and copied before that.
        Ok(unsafe { std::slice::from_raw_parts(string.ptr, string.len) }.to_vec())
    }

    /// The last rows before the screen in front.
    fn history(&self, most: usize, wrapped: Wrapped) -> Result<Vec<String>, Error> {
        // SAFETY: SCROLLBACK_ROWS is a `size_t`.
        let all = unsafe { self.get::<usize>(ffi::TerminalData::SCROLLBACK_ROWS) }?;
        let count = most.min(all);
        if count == 0 {
            return Ok(Vec::new());
        }
        let (first, last) = ((all - count) as u32, (all - 1) as u32);
        let mut rows = self.rows(ffi::PointTag::HISTORY, first, last, wrapped)?;
        if wrapped == Wrapped::Rows {
            rows.resize(count, String::new());
        }
        Ok(rows)
    }

    /// The text of these rows. The library leaves out empty ones at the end.
    fn rows(
        &self,
        tag: ffi::PointTag::Type,
        first: u32,
        last: u32,
        wrapped: Wrapped,
    ) -> Result<Vec<String>, Error> {
        let selection = self.selection(tag, first, last)?;
        let text = self.format(Some(&selection), &Format::plain(wrapped))?;
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let text = String::from_utf8_lossy(&text);
        Ok(text.split('\n').map(harmless).collect())
    }

    /// These rows, whole.
    fn selection(
        &self,
        tag: ffi::PointTag::Type,
        first: u32,
        last: u32,
    ) -> Result<ffi::Selection, Error> {
        // SAFETY: COLS is a `uint16_t`.
        let cols = unsafe { self.get::<u16>(ffi::TerminalData::COLS) }?;
        Ok(ffi::Selection {
            start: self.cell(tag, 0, first)?,
            end: self.cell(tag, cols - 1, last)?,
            rectangle: false,
        })
    }

    /// Only until the terminal changes.
    fn cell(&self, tag: ffi::PointTag::Type, x: u16, y: u32) -> Result<ffi::GridRef, Error> {
        let coordinate = ffi::PointCoordinate { x, y };
        let point = ffi::Point {
            tag,
            value: ffi::PointValue { coordinate },
        };
        let mut cell = ffi::GridRef::default();
        // SAFETY: The terminal and the pointer to write to are valid.
        check("ghostty_terminal_grid_ref", unsafe {
            ffi::ghostty_terminal_grid_ref(self.0, point, &raw mut cell)
        })?;
        Ok(cell)
    }

    /// The text of the screen in front as terminal output.
    ///
    /// The library writes no line end after a row that went on in the next one. But the characters
    /// on both sides can have been erased since, and then nothing wraps there. So the text is
    /// written in parts, with a line end between them.
    fn content(&self, has: Has, most: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        use ffi::TerminalData as Data;
        // SAFETY: ROWS is a `uint16_t`, and SCROLLBACK_ROWS a `size_t`.
        let (rows, before) = unsafe {
            (
                self.get::<u16>(Data::ROWS)?,
                self.get::<usize>(Data::SCROLLBACK_ROWS)?,
            )
        };
        let (tag, count) = match has {
            Has::All => (ffi::PointTag::SCREEN, before as u32 + u32::from(rows)),
            Has::ScreenOnly => (ffi::PointTag::ACTIVE, rows.into()),
        };
        // SAFETY: COLS is a `uint16_t`.
        let cols = unsafe { self.get::<u16>(Data::COLS) }?;
        self.span(tag, 0, (cols - 1, count - 1), most, out)
    }

    /// The same for the rows from `first` to a cell, which is given by its column and its row.
    fn span(
        &self,
        tag: ffi::PointTag::Type,
        first: u32,
        (to, end): (u16, u32),
        most: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        // SAFETY: COLS is a `uint16_t`.
        let cols = unsafe { self.get::<u16>(ffi::TerminalData::COLS) }?;
        let format = Format::output(ffi::FORMATTER_EXTRAS_NONE);
        let mut start = first;
        for row in first..=end {
            let is_last = row == end;
            if !is_last && !self.must_part(tag, row)? {
                continue;
            }
            let to = if is_last { to } else { cols - 1 };
            // With the gap before a wide character, the library would take that one too.
            let (last, _) = self.width_and_text(tag, to, row)?;
            let gap = u16::from(last == ffi::CellWide::SPACER_HEAD);
            let part = ffi::Selection {
                start: self.cell(tag, 0, start)?,
                end: self.cell(tag, to.saturating_sub(gap), row)?,
                rectangle: false,
            };
            self.format_to(Some(&part), &format, most, out)?;
            if !is_last {
                out.extend(b"\r\n");
            }
            start = row + 1;
        }
        Ok(())
    }

    /// The images whose [`image::PLACEHOLDER`] is in these rows, by the 24 bits of their number that are its colour.
    fn shown_images(&self, first: u32, last: u32) -> Result<BTreeSet<u32>, Error> {
        let mut ids = BTreeSet::new();
        // SAFETY: COLS is a `uint16_t`.
        let cols = unsafe { self.get::<u16>(ffi::TerminalData::COLS) }?;
        for y in first..=last {
            if !self.row_says(
                ffi::RowData::KITTY_VIRTUAL_PLACEHOLDER,
                ffi::PointTag::SCREEN,
                y,
            )? {
                continue;
            }
            for x in 0..cols {
                let at = self.cell(ffi::PointTag::SCREEN, x, y)?;
                let mut style = ffi::Style::default();
                // SAFETY: The reference is of now, and so is the pointer to write to.
                check("ghostty_grid_ref_style", unsafe {
                    ffi::ghostty_grid_ref_style(&raw const at, &raw mut style)
                })?;
                let color = style.fg_color;
                ids.extend(match color.tag as ffi::StyleColorTag::Type {
                    // SAFETY: With this tag, the library set `palette`.
                    ffi::StyleColorTag::PALETTE => Some(u32::from(unsafe { color.value.palette })),
                    ffi::StyleColorTag::RGB => {
                        // SAFETY: With this tag, the library set `rgb`.
                        let c = unsafe { color.value.rgb };
                        Some(u32::from_be_bytes([0, c.r, c.g, c.b]))
                    }
                    _ => None,
                });
            }
        }
        Ok(ids)
    }

    /// A flag of this row: about lines that were too long, or whether it can have images.
    fn row_says(
        &self,
        what: ffi::RowData::Type,
        tag: ffi::PointTag::Type,
        y: u32,
    ) -> Result<bool, Error> {
        let (at, mut row, mut says) = (self.cell(tag, 0, y)?, 0, false);
        // SAFETY: The reference is of now, and all these flags are a `bool`.
        unsafe {
            let got = ffi::ghostty_grid_ref_row(&raw const at, &raw mut row);
            check("ghostty_grid_ref_row", got)?;
            let got = ffi::ghostty_row_get(row, what, (&raw mut says).cast());
            check("ghostty_row_get", got)?;
        }
        Ok(says)
    }

    /// Whether the library takes this row and the next one for one line, and is wrong.
    fn must_part(&self, tag: ffi::PointTag::Type, y: u32) -> Result<bool, Error> {
        use ffi::RowData::{WRAP, WRAP_CONTINUATION};
        Ok(match self.row_says(WRAP, tag, y)? {
            true => !self.flows(tag, y)?,
            false => self.row_says(WRAP_CONTINUATION, tag, y + 1)?,
        })
    }

    /// The line of this row goes on in the next one. Not when a program erased where they met.
    fn goes_on(&self, tag: ffi::PointTag::Type, y: u32) -> Result<bool, Error> {
        Ok(self.row_says(ffi::RowData::WRAP, tag, y)? && self.flows(tag, y)?)
    }

    /// Whether a line that went on in the next row does so by itself when it is written again: it
    /// fills this row, and the next one begins with a character.
    fn flows(&self, tag: ffi::PointTag::Type, y: u32) -> Result<bool, Error> {
        use ffi::CellWide::{SPACER_HEAD, SPACER_TAIL, WIDE};
        // SAFETY: COLS is a `uint16_t`.
        let cols = unsafe { self.get::<u16>(ffi::TerminalData::COLS) }?;
        let (next, next_has_text) = self.width_and_text(tag, 0, y + 1)?;
        let (mut last, mut has_text) = self.width_and_text(tag, cols - 1, y)?;
        // The last column is free when a wide character had no place in it.
        if last == SPACER_HEAD && next == WIDE && cols > 1 {
            (last, has_text) = self.width_and_text(tag, cols - 2, y)?;
        }
        Ok(next_has_text && (has_text || last == SPACER_TAIL))
    }

    fn track(&self, tag: ffi::PointTag::Type, x: u16, y: u32) -> Result<Tracked, Error> {
        let coordinate = ffi::PointCoordinate { x, y };
        let point = ffi::Point {
            tag,
            value: ffi::PointValue { coordinate },
        };
        let mut tracked = ptr::null_mut();
        // SAFETY: The terminal and the pointer to write to are valid.
        check("ghostty_terminal_grid_ref_track", unsafe {
            ffi::ghostty_terminal_grid_ref_track(self.0, point, &raw mut tracked)
        })?;
        Ok(Tracked(tracked))
    }

    /// It has no character and no colour of its own.
    fn is_blank(&self, tag: ffi::PointTag::Type, x: u16, y: u32) -> Result<bool, Error> {
        let (at, mut cell) = (self.cell(tag, x, y)?, 0);
        let (mut has_text, mut content) = (false, ffi::CellContentTag::CODEPOINT);
        // SAFETY: The reference is of now, HAS_TEXT is a `bool`, and CONTENT_TAG a `GhosttyCellContentTag`.
        unsafe {
            let got = ffi::ghostty_grid_ref_cell(&raw const at, &raw mut cell);
            check("ghostty_grid_ref_cell", got)?;
            let to = (&raw mut has_text).cast();
            let got = ffi::ghostty_cell_get(cell, ffi::CellData::HAS_TEXT, to);
            check("ghostty_cell_get", got)?;
            let to = (&raw mut content).cast();
            let got = ffi::ghostty_cell_get(cell, ffi::CellData::CONTENT_TAG, to);
            check("ghostty_cell_get", got)?;
        }
        Ok(!has_text && content == ffi::CellContentTag::CODEPOINT)
    }

    /// How a cell belongs to a wide character, and whether it has a character. A space is one, an
    /// erased cell has none, and neither has the second half of a wide one.
    fn width_and_text(
        &self,
        tag: ffi::PointTag::Type,
        x: u16,
        y: u32,
    ) -> Result<(ffi::CellWide::Type, bool), Error> {
        use ffi::CellData as Data;
        let (at, mut cell) = (self.cell(tag, x, y)?, 0);
        let (mut wide, mut has_text) = (ffi::CellWide::NARROW, false);
        // SAFETY: The reference is of now, WIDE is a `GhosttyCellWide`, and HAS_TEXT a `bool`.
        unsafe {
            let got = ffi::ghostty_grid_ref_cell(&raw const at, &raw mut cell);
            check("ghostty_grid_ref_cell", got)?;
            let got = ffi::ghostty_cell_get(cell, Data::WIDE, (&raw mut wide).cast());
            check("ghostty_cell_get", got)?;
            let got = ffi::ghostty_cell_get(cell, Data::HAS_TEXT, (&raw mut has_text).cast());
            check("ghostty_cell_get", got)?;
        }
        Ok((wide, has_text))
    }

    /// Only the sequences of `extras`. The library gives them only around text, so this formats one
    /// cell and takes that away.
    fn extras(&self, extras: ffi::FormatterExtras) -> Result<Vec<u8>, Error> {
        let cell = self.cell(ffi::PointTag::ACTIVE, 0, 0)?;
        let cell = ffi::Selection {
            start: cell,
            end: cell,
            rectangle: false,
        };
        let format = |extras| self.format(Some(&cell), &Format::output(extras));
        let text = format(ffi::FORMATTER_EXTRAS_NONE)?.len();
        let mut out = format(extras)?;
        // The tab stops and the modes come before the text, everything else after it.
        let before = extras & (ffi::FORMATTER_EXTRA_TABSTOPS | ffi::FORMATTER_EXTRA_MODES);
        let start = match before {
            0 => 0,
            _ if before == extras => out.len() - text,
            _ => format(before)?.len() - text,
        };
        out.drain(start..start + text);
        Ok(out)
    }

    /// The mode with which the program entered the alternate screen, when that one is in front.
    fn alternate(&self) -> Result<Option<ffi::Mode>, Error> {
        use ffi::TerminalData as Data;
        // SAFETY: ACTIVE_SCREEN is a `GhosttyTerminalScreen`.
        let active = unsafe { self.get::<ffi::TerminalScreen::Type>(Data::ACTIVE_SCREEN) }?;
        if active != ffi::TerminalScreen::ALTERNATE {
            return Ok(None);
        }
        for mode in [1049, 1047, 47] {
            let mut config = ffi::TerminalModeConfig { mode, value: false };
            // SAFETY: MODE reads and writes a `GhosttyTerminalModeConfig` whose `mode` is set.
            check("ghostty_terminal_get", unsafe {
                ffi::ghostty_terminal_get(self.0, Data::MODE, (&raw mut config).cast())
            })?;
            if config.value {
                return Ok(Some(mode));
            }
        }
        Ok(Some(1049))
    }

    /// The start of a sequence or a character that the output has not finished. `None`: it is too
    /// long, and the library dropped it.
    fn unfinished(&self) -> Result<Option<Vec<u8>>, Error> {
        let (mut data, mut len) = (ptr::null_mut(), 0);
        // SAFETY: The terminal is valid, and so are the pointers to write to.
        let code = unsafe {
            ffi::ghostty_terminal_continuation_alloc(
                self.0,
                ptr::null(),
                &raw mut data,
                &raw mut len,
            )
        };
        // For valid arguments, it documents only this reason for the code.
        if code == ffi::Result::INVALID_VALUE {
            return Ok(None);
        }
        check("ghostty_terminal_continuation_alloc", code)?;
        Ok(Some(taken(data, len)))
    }

    /// The colours that the program changed (OSC 4, 10, 11, 12).
    fn colors(&self) -> Result<Vec<u8>, Error> {
        use ffi::TerminalData as Data;
        let palette = |data| {
            let mut colors = [ffi::ColorRgb::default(); 256];
            // SAFETY: Both palettes are 256 colours.
            check("ghostty_terminal_get", unsafe {
                ffi::ghostty_terminal_get(self.0, data, (&raw mut colors).cast())
            })?;
            Ok::<_, Error>(colors)
        };
        let parts = |c: ffi::ColorRgb| (c.r, c.g, c.b);
        let spec = |c: ffi::ColorRgb| format!("rgb:{:02x}/{:02x}/{:02x}", c.r, c.g, c.b);
        let mut out = String::new();
        let now = palette(Data::COLOR_PALETTE)?.into_iter();
        for (n, (now, default)) in now.zip(palette(Data::COLOR_PALETTE_DEFAULT)?).enumerate() {
            if parts(now) != parts(default) {
                out += &format!("\x1b]4;{n};{}\x1b\\", spec(now));
            }
        }
        for (code, now, default) in [
            (10, Data::COLOR_FOREGROUND, Data::COLOR_FOREGROUND_DEFAULT),
            (11, Data::COLOR_BACKGROUND, Data::COLOR_BACKGROUND_DEFAULT),
            (12, Data::COLOR_CURSOR, Data::COLOR_CURSOR_DEFAULT),
        ] {
            // SAFETY: Each is a `GhosttyColorRgb`, or has no value.
            let color = |data| unsafe { self.get::<ffi::ColorRgb>(data) }.ok();
            let default = color(default).map(parts);
            if let Some(now) = color(now).filter(|now| Some(parts(*now)) != default) {
                out += &format!("\x1b]{code};{}\x1b\\", spec(now));
            }
        }
        Ok(out.into_bytes())
    }

    /// The shape of the cursor (DECSCUSR), empty for the one of a new terminal.
    fn cursor_shape(&self) -> Result<Vec<u8>, Error> {
        use ffi::RenderStateData as Data;
        let mut render = ptr::null_mut();
        let (mut shape, mut blinks) = (ffi::CursorStyle::BLOCK, false);
        // SAFETY: The render state is made, filled from the valid terminal, and freed here. The
        // pointers to write to have the types that the library documents.
        let read = unsafe {
            let made = ffi::ghostty_render_state_new(ptr::null(), &raw mut render);
            let read = check("ghostty_render_state_new", made)
                .and_then(|()| {
                    let updated = ffi::ghostty_render_state_update(render, self.0);
                    check("ghostty_render_state_update", updated)
                })
                .and_then(|()| {
                    let (style, to) = (Data::CURSOR_VISUAL_STYLE, (&raw mut shape).cast());
                    let got = ffi::ghostty_render_state_get(render, style, to);
                    check("ghostty_render_state_get", got)
                })
                .and_then(|()| {
                    let (blinking, to) = (Data::CURSOR_BLINKING, (&raw mut blinks).cast());
                    let got = ffi::ghostty_render_state_get(render, blinking, to);
                    check("ghostty_render_state_get", got)
                });
            ffi::ghostty_render_state_free(render);
            read
        };
        read?;
        let steady = match shape {
            ffi::CursorStyle::UNDERLINE => 4,
            ffi::CursorStyle::BAR => 6,
            _ if !blinks => return Ok(Vec::new()),
            _ => 2,
        };
        Ok(format!("\x1b[{} q", steady - u8::from(blinks)).into_bytes())
    }

    /// Formats these cells, or all of the screen in front with the rows before it.
    fn format(&self, selection: Option<&ffi::Selection>, how: &Format) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.format_to(selection, how, usize::MAX, &mut out)?;
        Ok(out)
    }

    /// The same at the end of `out`. An error: `out` would have more than `most` bytes.
    fn format_to(
        &self,
        selection: Option<&ffi::Selection>,
        how: &Format,
        most: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let mut formatter = ptr::null_mut();
        // SAFETY: The terminal is valid and lives longer than the formatter, which is freed below.
        check("ghostty_formatter_terminal_new", unsafe {
            ffi::ghostty_formatter_terminal_new(ptr::null(), &raw mut formatter, self.0)
        })?;
        let options: [(ffi::FormatterOption::Type, *const c_void); 5] = [
            (ffi::FormatterOption::EMIT, (&raw const how.emit).cast()),
            (ffi::FormatterOption::UNWRAP, (&raw const how.unwrap).cast()),
            (ffi::FormatterOption::TRIM, (&raw const how.trim).cast()),
            (ffi::FormatterOption::EXTRAS, (&raw const how.extras).cast()),
            (
                ffi::FormatterOption::SELECTION,
                selection.map_or(ptr::null(), |cells| ptr::from_ref(cells).cast()),
            ),
        ];
        let set = options.into_iter().try_for_each(|(option, value)| {
            // SAFETY: Each value has the type that its option documents, and is copied.
            check("ghostty_formatter_set", unsafe {
                ffi::ghostty_formatter_set(formatter, option, value)
            })
        });
        let mut to = To { out, most };
        let writer = ffi::Writer {
            write: Some(on_text),
            userdata: (&raw mut to).cast(),
        };
        let done = set.and_then(|()| {
            // SAFETY: The formatter is valid. The library calls `on_text` only during this call, and
            // `to` lives longer and is not used here meanwhile.
            check("ghostty_formatter_format", unsafe {
                ffi::ghostty_formatter_format(formatter, writer)
            })
        });
        // SAFETY: It is freed once.
        unsafe { ffi::ghostty_formatter_free(formatter) };
        done
    }

    /// A copy that shows the normal screen, for a terminal that shows the alternate one. The library
    /// reads only the screen in front, and to leave the alternate one would change both. `None`: a
    /// sequence is not finished, and the library no longer has its beginning.
    fn normal(&self) -> Result<Option<Handle>, Error> {
        let (mut data, mut len) = (ptr::null_mut(), 0);
        // SAFETY: The terminal is valid, and so are the pointers to write to.
        let encoded = unsafe {
            ffi::ghostty_snapshot_encode_alloc(self.0, ptr::null(), &raw mut data, &raw mut len)
        };
        // For valid arguments, it documents only this reason for the code.
        if encoded == ffi::Result::INVALID_VALUE {
            return Ok(None);
        }
        check("ghostty_snapshot_encode_alloc", encoded)?;
        let mut copy = Handle(ptr::null_mut());
        // SAFETY: `data` has `len` bytes until it is freed, after the decoder.
        let made = unsafe {
            let mut decoder = ptr::null_mut();
            let made = check(
                "ghostty_snapshot_decoder_new_buf",
                ffi::ghostty_snapshot_decoder_new_buf(ptr::null(), &raw mut decoder, data, len),
            )
            .and_then(|()| {
                check(
                    "ghostty_snapshot_decoder_decode",
                    ffi::ghostty_snapshot_decoder_decode(decoder, &raw mut copy.0),
                )
            });
            ffi::ghostty_snapshot_decoder_free(decoder);
            ffi::ghostty_free(ptr::null(), data, len);
            made
        };
        made?;
        copy.write(&[CANCEL]);
        copy.write(b"\x1b[?1049l");
        Ok(Some(copy))
    }
}

/// Without the characters that a terminal obeys: a row can have DEL, and a title also U+009B, which
/// begins a sequence. And without those that turn the direction of text or end a line, because the
/// library shows all text from left to right, in one row. Those that join emoji and letters stay.
pub fn harmless(text: &str) -> String {
    let harms = |c: char| {
        let turns = matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}');
        c.is_control() || turns
    };
    let text = image::without_placeholders(text).map_or(Cow::Borrowed(text), Cow::Owned);
    text.chars().filter(|c| !harms(*c)).collect()
}

unsafe extern "C" fn on_answer(
    _terminal: ffi::Terminal,
    heard: *mut c_void,
    data: *const u8,
    len: usize,
) {
    if len == 0 {
        return;
    }
    // SAFETY: `heard` is the pointer set in `new`, which lives as long as the terminal, and
    // nothing else uses it during the call. `data` has `len` bytes during the call.
    unsafe {
        let heard = &mut *heard.cast::<Heard>();
        (heard.answers).extend_from_slice(std::slice::from_raw_parts(data, len));
    }
}

/// A program asked if the window is light or dark (`CSI ? 996 n`). `false`: no answer.
unsafe extern "C" fn on_scheme(
    _terminal: ffi::Terminal,
    heard: *mut c_void,
    scheme: *mut ffi::ColorScheme::Type,
) -> bool {
    // SAFETY: `scheme` is valid during the call, and `heard` as in `on_answer`.
    let (heard, scheme) = unsafe { (&*heard.cast::<Heard>(), &mut *scheme) };
    let Some(is_light) = heard.is_light else {
        return false;
    };
    *scheme = match is_light {
        true => ffi::ColorScheme::LIGHT,
        false => ffi::ColorScheme::DARK,
    };
    true
}

/// The library calls it only for a report that follows the protocol, and at a full reset, as if the
/// program had cleared its status.
unsafe extern "C" fn on_status(
    _terminal: ffi::Terminal,
    heard: *mut c_void,
    report: *const ffi::TerminalProgramStatus,
) {
    use ffi::{ProgramStatusKind as Kind, ProgramStatusState as State};
    // SAFETY: `report` is valid during the call, and `heard` as in `on_answer`.
    let (report, heard) = unsafe { (&*report, &mut *heard.cast::<Heard>()) };
    // With an ID, it is about a part of the program.
    if report.id.len != 0 {
        return;
    }
    let status = match report.state {
        State::IDLE => Some(Status::Idle),
        State::WORKING => Some(Status::Working),
        State::BLOCKED => Some(Status::Blocked(match report.kind {
            Kind::PERMISSION => Some(Need::Permission),
            Kind::QUESTION => Some(Need::Question),
            Kind::AUTH => Some(Need::Auth),
            _ => None,
        })),
        State::DONE => Some(Status::Done),
        State::ERROR => Some(Status::Error),
        State::CLEAR => None,
        // Of a newer library.
        _ => return,
    };
    let text = |text: &ffi::String| match text.len {
        0 => None,
        // SAFETY: It has `len` bytes during the call.
        len => str::from_utf8(unsafe { std::slice::from_raw_parts(text.ptr, len) }).ok(),
    };
    let asks = text(&report.message).filter(|_| matches!(status, Some(Status::Blocked(_))));
    heard.status = status.map(|status| Reported {
        status,
        app: text(&report.app).map(str::to_owned),
        asks: asks.map(|asks| asks.chars().take(LONGEST_ASK).collect()),
    });
}

/// A new prompt of a shell (OSC 133): the program that it ran is gone, also when it was killed and
/// cleared nothing. By the protocol, a result stays.
unsafe extern "C" fn on_prompt(
    _terminal: ffi::Terminal,
    heard: *mut c_void,
    event: *const ffi::TerminalSemanticPrompt,
) {
    // SAFETY: `event` is valid during the call, and `heard` as in `on_answer`.
    let (event, heard) = unsafe { (&*event, &mut *heard.cast::<Heard>()) };
    if event.kind == ffi::SemanticPromptKind::PROMPT_START {
        (heard.status).take_if(|said| !matches!(said.status, Status::Done | Status::Error));
    }
}

/// A sequence that the library does not know. Only a whole report of how a program goes on counts.
unsafe extern "C" fn on_unknown(
    _terminal: ffi::Terminal,
    heard: *mut c_void,
    sequence: *const ffi::TerminalUnknownSequence,
) {
    // SAFETY: `sequence` is valid during the call, and `heard` as in `on_answer`.
    let (sequence, heard) = unsafe { (&*sequence, &mut *heard.cast::<Heard>()) };
    if sequence.tag != ffi::TerminalUnknownSequenceTag::OSC {
        return;
    }
    // SAFETY: By the tag, it is this one, with its bytes during the call.
    let (is_cut, content) = unsafe {
        let osc = sequence.value.osc;
        let bytes = match osc.content.len {
            0 => &[][..],
            len => std::slice::from_raw_parts(osc.content.ptr, len),
        };
        (osc.truncated, bytes)
    };
    if let (false, Some(report)) = (is_cut, content.strip_prefix(b"7577;")) {
        heard.resumes.push(report.to_vec());
    }
}

/// The program sets a clipboard. What is empty, too long, or no text changes nothing.
unsafe extern "C" fn on_copy(
    _terminal: ffi::Terminal,
    heard: *mut c_void,
    write: *const ffi::ClipboardWrite,
) {
    // SAFETY: `write` is valid during the call, and `heard` as in `on_answer`.
    let (write, heard) = unsafe { (&*write, &mut *heard.cast::<Heard>()) };
    if write.contents_len == 0 {
        return;
    }
    // SAFETY: It has `contents_len` entries during the call.
    let data = unsafe { (*write.contents).data };
    if !(1..=MOST_COPIED).contains(&data.len) {
        return;
    }
    // SAFETY: It has `len` bytes during the call.
    let Ok(text) = str::from_utf8(unsafe { std::slice::from_raw_parts(data.ptr, data.len) }) else {
        return;
    };
    let to = match write.location {
        ffi::ClipboardLocation::STANDARD => &mut heard.copied.clipboard,
        _ => &mut heard.copied.selection,
    };
    *to = Some(text.to_owned());
}

/// Where formatted text goes.
struct To<'a> {
    out: &'a mut Vec<u8>,
    most: usize,
}

/// `false` stops the library.
unsafe extern "C" fn on_text(to: *mut c_void, data: *const u8, len: usize) -> bool {
    // SAFETY: `to` is the one of `format_to`, which waits for the library and does not use it.
    // `data` has `len` bytes during the call.
    let (To { out, most }, text) = unsafe {
        let text = std::slice::from_raw_parts(data, len);
        (&mut *to.cast::<To>(), text)
    };
    let fits = out.len() + len <= *most;
    if fits {
        out.extend_from_slice(text);
    }
    fits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(screen: &Screen, has: Has) -> Result<Option<Vec<u8>>, Error> {
        let mut out = Vec::new();
        let is_whole = screen.picture(has, Images::None, usize::MAX, &mut out)?;
        Ok(is_whole.then_some(out))
    }

    fn after(output: &str) -> Screen {
        let mut screen = Screen::new(10, 3).unwrap();
        screen.write(output.as_bytes());
        screen
    }

    #[test]
    fn a_program_sets_the_clipboards_and_never_reads_or_clears_them() {
        let heard = |output: &str| {
            let mut screen = Screen::new(10, 3).unwrap();
            screen.hear_copies().unwrap();
            let answer = screen.write(output.as_bytes());
            assert_eq!(answer, b"", "{output:.40}");
            let Copied {
                clipboard,
                selection,
            } = screen.copied();
            assert_eq!(screen.copied(), Copied::default());
            [clipboard, selection].map(Option::unwrap_or_default)
        };
        let both = |clipboard: &str, selection: &str| [clipboard, selection].map(str::to_owned);
        assert_eq!(heard("\x1b]52;c;a2Vh\x07"), both("kea", ""));
        assert_eq!(heard("\x1b]52;;a2Vh\x1b\\"), both("kea", ""));
        assert_eq!(heard("\x1b]52;p;a2Vh\x07"), both("", "kea"));
        assert_eq!(
            heard("\x1b]52;c;a2Vh\x07\x1b]52;p;b25l\x07\x1b]52;c;dHdv\x07"),
            both("two", "one")
        );
        for nothing in [
            "\x1b]52;c;?\x07",
            "\x1b]52;c;\x07",
            "\x1b]52;c;!\x07",
            // No UTF-8.
            "\x1b]52;c;/w==\x07",
        ] {
            assert_eq!(heard(nothing), both("", ""), "{nothing}");
        }
        let long = |bytes: usize| format!("\x1b]52;c;{}\x07", "YWFh".repeat(bytes / 3));
        assert_eq!(heard(&long(MOST_COPIED))[0].len(), MOST_COPIED);
        assert_eq!(heard(&long(MOST_COPIED + 3)), both("", ""));

        // Not by the Kitty protocol: the server tells the program that it cannot.
        let mut screen = Screen::new(10, 3).unwrap();
        screen.hear_copies().unwrap();
        for part in ["write", "wdata:mime=dGV4dC9wbGFpbg==;a2Vh", "wdata"] {
            screen.write(format!("\x1b]5522;type={part}\x1b\\").as_bytes());
        }
        assert_eq!(screen.copied(), Copied::default());
    }

    /// All that a terminal has and that a program or a person can see, on both screens.
    fn all(screen: &Screen) -> Vec<String> {
        let terminal = &screen.terminal;
        let mut all = vec![dump(terminal)];
        if terminal.alternate().unwrap().is_some() {
            all.push(dump(&terminal.normal().unwrap().unwrap()));
        }
        all.push(format!("{:?}", screen.status()));
        all
    }

    fn dump(terminal: &Handle) -> String {
        use ffi::TerminalData as Data;
        // Row by row, so that no line end is only guessed.
        let everything = Format {
            unwrap: false,
            ..Format::output(ffi::FORMATTER_EXTRAS_ALL)
        };
        let mut all = terminal.format(None, &everything).unwrap();
        // Which rows are one line, when text goes from one to the next.
        // SAFETY: TOTAL_ROWS is a `size_t`.
        let rows = unsafe { terminal.get::<usize>(Data::TOTAL_ROWS) }.unwrap() as u32;
        let screen = ffi::PointTag::SCREEN;
        let flows = |row: &u32| {
            let wraps = terminal.row_says(ffi::RowData::WRAP, screen, *row).unwrap();
            wraps && terminal.flows(screen, *row).unwrap()
        };
        let joined: Vec<_> = (0..rows - 1).filter(flows).collect();
        // The library's formatter leaves these out.
        all.extend(terminal.cursor_shape().unwrap());
        let title = terminal.title().unwrap();
        // SAFETY: Each is a `GhosttyColorRgb`, or has no value.
        let color = |data| unsafe { terminal.get::<ffi::ColorRgb>(data) }.ok();
        let colors = [
            Data::COLOR_FOREGROUND,
            Data::COLOR_BACKGROUND,
            Data::COLOR_CURSOR,
        ]
        .map(|data| color(data).map(|c| (c.r, c.g, c.b)));
        // SAFETY: MOUSE_SHIFT_CAPTURE is a `bool`, or has no value.
        let mouse = unsafe { terminal.get::<bool>(Data::MOUSE_SHIFT_CAPTURE) }.ok();
        let all = String::from_utf8_lossy(&all).replace('\x1b', "\n^");
        format!("{all}\n{title:?} {colors:?} {mouse:?} {joined:?}")
    }

    fn again(first: &Screen) -> Screen {
        let picture = picture(first, Has::All).unwrap().unwrap();
        let mut second = Screen::new(20, 5).unwrap();
        assert_eq!(second.write(&picture), b"", "a picture asks for nothing");
        second
    }

    #[test]
    fn a_picture_makes_the_same_terminal_again() {
        let lines: String = (0..40).map(|n| format!("line {n}\r\n")).collect();
        let cases = [
            "".to_owned(),
            "hello\r\nworld".into(),
            lines.clone(),
            // A line that was too long, and rows that are empty at the end.
            "0123456789012345678901234567890123\r\nx".into(),
            // The same, and then the start of the next row was erased.
            "0123456789012345678901\x1b[2K\r\nx".into(),
            "\x1b[41m0123456789012345678901\r\x1b[K".into(),
            "0123456789012345678901\r\x1b[1@\r\nx".into(),
            // The same with the end of the first row, or with a gap that a wide character left.
            "\x1b[41m0123456789012345678901\x1b[1;20H\x1b[X".into(),
            "a\x1b[2;20H漢".into(),
            // At the end of the screen, below the scrolling region, a line goes on in the same row.
            "abc\x1b[2;3r\x1b[5;18Hdefgh".into(),
            "012345678901234567漢漢\x1b[1;20H\x1b[X".into(),
            "0123456789012345678漢\r\x1b[2Kx".into(),
            format!("{lines}0123456789012345678901\x1b[2K\r\nx\x1b[?1049hvim"),
            "a\r\n\r\n\x1b[2;3H".into(),
            format!("{lines}\x1b[H\x1b[J"),
            format!("{lines}\x1b[Hx\x1b[J\x1b[4;2H"),
            // Colours and styles, also at the end of a row.
            "\x1b[41mred   \x1b[K\x1b[0m\r\nx".into(),
            "\x1b[1;3;4:3;38;2;1;2;3mA\x1b[0mb\x1b[7;9;48;5;20mc".into(),
            // Characters of two cells, and of several code points, and of two cells at the edge.
            "漢字 e\u{301} 👨‍👩‍👧 x".into(),
            "\x1b[?2027h👨‍👩‍👧 x".into(),
            "0123456789012345678漢字".into(),
            "\x1b]8;;https://a.b\x1b\\link\x1b]8;;\x1b\\ x".into(),
            // Modes: of the keyboard and mouse, no wrapping, insert, origin.
            "\x1b[?2004h\x1b[?1003h\x1b[?1006h\x1b[?1h\x1b=\x1b[?25lx".into(),
            "\x1b[?7l0123456789012345678901234567890\r\nx".into(),
            "abc\r\x1b[4h".into(),
            "a\r\nb\r\nc\x1b[2;4r\x1b[?6h\x1b[2;2H".into(),
            // A scrolling region.
            "a\r\nb\r\nc\x1b[2;4r\x1b[3;2H".into(),
            "\x1b[>5ux".into(),
            "\x1b[>4;2mx".into(),
            "\x1b[5 qx\x1b[2;2H".into(),
            // The next character goes to the next row.
            "01234567890123456789".into(),
            "\x1b(0lqk".into(),
            "\x1b[3g\x1b[1;5H\x1bH\r\tx".into(),
            "\x1b]4;1;rgb:12/34/56\x1b\\\x1b]11;rgb:01/02/03\x1b\\x".into(),
            "\x1b]10;rgb:0a/0b/0c\x1b\\\x1b]12;rgb:04/05/06\x1b\\x".into(),
            "\x1b[>1sx".into(),
            "\x1b]2;a title\x1b\\\x1b]7;file:///tmp\x1b\\x".into(),
            "\x1b]7501;state=blocked:kind=question:app=x:msg=aGk=\x1b\\x".into(),
            // The alternate screen, in its three ways.
            format!("{lines}\x1b[32mprompt\x1b[?1049h\x1b[2J\x1b[H\x1b[31mvim\x1b[?1000h\x1b[3;4H"),
            "$ vi\x1b[>1u\x1b[?1049h\x1b[>5u\x1b[2J\x1b[Hx\x1b[2;4r\x1b[3;1H".into(),
            "abc\x1b[?47h\x1b[2;2Hdef".into(),
            "abc\x1b[?1047h\x1b[2;2Hdef".into(),
            // The shape of the cursor belongs to each screen.
            "\x1b[5 qsh\x1b[?1049h\x1b[2 qvim".into(),
            "\x1b[5 qsh\x1b[?1049h\x1b[0 qvim".into(),
            "sh\x1b[?1049h\x1b[5 qvim".into(),
        ];
        for output in cases {
            let mut first = Screen::new(20, 5).unwrap();
            first.write(output.as_bytes());
            assert_eq!(all(&first), all(&again(&first)), "{output:?}");
        }
    }

    #[test]
    fn the_output_after_a_picture_goes_on_where_it_stopped() {
        // Every place to cut: inside sequences, characters, and both screens.
        let output = "a\x1b[1;31mb漢\x1b]2;t\x1b\\c\x1b[?1049h\x1b[2;2Hd\x1b[0me\x1b[?1049lf\r\ng"
            .as_bytes();
        let mut whole = Screen::new(20, 5).unwrap();
        whole.write(output);
        for cut in 0..output.len() {
            let mut first = Screen::new(20, 5).unwrap();
            first.write(&output[..cut]);
            let mut second = again(&first);
            second.write(&output[cut..]);
            assert_eq!(all(&whole), all(&second), "cut at {cut}");
        }
    }

    #[test]
    fn a_picture_can_be_without_the_rows_before_the_screen() {
        let lines: String = (0..40).map(|n| format!("line {n}\r\n")).collect();
        for more in ["\x1b[2;3H", "\x1b[?1049hfull\x1b[2;3H"] {
            let mut first = Screen::new(20, 5).unwrap();
            first.write((lines.clone() + more).as_bytes());
            let picture = picture(&first, Has::ScreenOnly).unwrap().unwrap();
            let mut second = Screen::new(20, 5).unwrap();
            second.write(&picture);
            let [first, second] = [first, second].map(|s| s.shown(99, Wrapped::Rows).unwrap());
            assert_eq!(first.screen, second.screen);
            assert_eq!(
                (first.cursor, first.alternate),
                (second.cursor, second.alternate)
            );
            let covered = ["line 36", "line 37", "line 38", "line 39"];
            let before = second.before.unwrap();
            assert_eq!(before, if second.alternate { &covered[..] } else { &[] });
        }
    }

    #[test]
    fn what_a_program_leaves_is_its_text_and_nothing_that_it_set() {
        let left = |output: &str| {
            let mut out = Vec::new();
            let screen = after(output);
            screen.leaves(Has::All, usize::MAX, &mut out).unwrap();
            let mut next = after("");
            next.write(&out);
            next.write(b"$ ");
            next
        };
        let rows = |screen: &Screen| {
            let shown = screen.shown(99, Wrapped::Rows).unwrap();
            [shown.before.unwrap(), shown.screen].concat()
        };
        // Without an end of its last line, with a style, a hidden cursor, a mouse, and a scroll region.
        let next = left("one\r\n\x1b[31mtwo\x1b[?25l\x1b[?1000h\x1b[?2004h\x1b[2;3r\x1b[3;1Hthree");
        assert_eq!(rows(&next), ["one", "two", "three", "$"]);
        assert_eq!(next.modes().unwrap(), after("").modes().unwrap());
        // The empty rows below are not part of it.
        assert_eq!(rows(&left("one\r\n\r\n\r\n"))[..2], ["one", "$"]);
        // Of one that was killed in the alternate screen, what was there before.
        let killed = left("one\r\n\x1b[?1049h\x1b[Hcovers all");
        assert_eq!(rows(&killed)[..2], ["one", "$"]);
        assert_eq!(rows(&left(""))[0], "$");
    }

    #[test]
    fn there_is_no_picture_in_a_sequence_that_is_too_long() {
        let mut screen = after("one\x1b]2;");
        for _ in 0..3 {
            screen.write(&vec![b'x'; MOST_UNFINISHED / 2]);
        }
        assert_eq!(picture(&screen, Has::All), Ok(None));
        screen.write(b"\x07");
        assert!(picture(&screen, Has::All).unwrap().is_some());
    }

    #[test]
    fn it_reads_wide_wrapped_and_empty_rows() {
        let screen = after("0123456789abc\r\n\r\n漢字 e\u{301} x  ");
        let shown = screen.shown(5, Wrapped::Rows).unwrap();
        assert_eq!(shown.before.unwrap(), ["0123456789"]);
        assert_eq!(shown.screen, ["abc", "", "漢字 e\u{301} x"]);
        assert_eq!(shown.cursor, Some((2, 9)));

        let screen = after("0123456789abc\r\nx");
        let joined = screen.shown(5, Wrapped::Joined).unwrap();
        assert_eq!(joined.screen, ["0123456789abc", "x"]);
        let rows = screen.shown(5, Wrapped::Rows).unwrap();
        assert_eq!(rows.screen, ["0123456789", "abc", "x"]);
    }

    #[test]
    fn only_the_last_rows_before_the_screen_come() {
        let lines: String = (0..20).map(|n| format!("{n}\r\n")).collect();
        let shown = after(&lines).shown(3, Wrapped::Rows).unwrap();
        assert_eq!(shown.before.unwrap(), ["15", "16", "17"]);
        assert_eq!(shown.screen, ["18", "19", ""]);
    }

    /// Reading must not change what the program sees, so it is done twice.
    #[test]
    fn a_full_screen_program_covers_the_normal_screen() {
        let mut screen = after("a\r\nb\r\nc\r\nd\x1b[?1049h\x1b[H\x1b]2;title\x1b\\\x1b[?25lfull");
        for _ in 0..2 {
            let shown = screen.shown(100, Wrapped::Rows).unwrap();
            assert_eq!(shown.before.unwrap(), ["a", "b", "c", "d"]);
            assert_eq!(shown.screen, ["full", "", ""]);
            assert!(shown.alternate);
            assert_eq!((shown.title.as_str(), shown.cursor), ("title", None));
        }
        let two = screen.shown(2, Wrapped::Rows).unwrap();
        assert_eq!(two.before.unwrap(), ["c", "d"]);
        screen.write(b"\x1b[?1049l");
        let shown = screen.shown(100, Wrapped::Rows).unwrap();
        assert_eq!((shown.before.unwrap().len(), shown.alternate), (1, false));
        assert_eq!(shown.screen, ["b", "c", "d"]);
    }

    /// A program can be read at any moment, so also between two pieces of a sequence or a character.
    #[test]
    fn the_covered_rows_are_there_in_the_middle_of_a_sequence() {
        for half in ["\x1b]2;half".as_bytes(), b"\xe2\x94", b"\x1b[3"] {
            let mut screen = after("one\r\ntwo\r\n\x1b[?1049hfull");
            screen.write(half);
            let shown = screen.shown(10, Wrapped::Rows).unwrap();
            assert_eq!(shown.before.unwrap(), ["one", "two"]);
            assert_eq!(shown.screen[2], "full");
        }
        // One that is too long: the screen is there all the same, and at its end the rows too.
        let mut screen = after("one\r\n\x1b[?1049hfull\x1b]2;");
        for _ in 0..3 {
            screen.write(&vec![b'x'; MOST_UNFINISHED / 2]);
        }
        let shown = screen.shown(10, Wrapped::Rows).unwrap();
        assert_eq!((shown.before, shown.screen[1].as_str()), (None, "full"));
        screen.write(b"\x07");
        let shown = screen.shown(10, Wrapped::Rows).unwrap();
        assert_eq!(shown.before.unwrap(), ["one"]);
    }

    #[test]
    fn no_text_can_do_something_to_the_terminal_of_a_reader() {
        let screen =
            after("\x1b]2;t\u{9b}1mr\u{202e}ed\x07m\x7fX\u{202e}Y\u{2066}\r\n👩\u{200d}🚀");
        let shown = screen.shown(0, Wrapped::Rows).unwrap();
        assert_eq!(
            (shown.title.as_str(), shown.screen[0].as_str()),
            ("t1mred", "mXY")
        );
        assert_eq!(shown.screen[1], "👩\u{200d}🚀");
    }

    /// An agent that was killed clears nothing.
    #[test]
    fn a_new_prompt_ends_a_status_and_keeps_a_result() {
        let prompt = "\x1b]133;A\x1b\\";
        for (state, left) in [("working", None), ("done", Some(Status::Done))] {
            let screen = after(&format!("\x1b]7501;state={state}\x1b\\{prompt}"));
            assert_eq!(screen.status().map(|said| said.status), left);
        }
    }

    #[test]
    fn a_look_answers_and_leaves_the_colours_of_the_program() {
        const ASKS: &[u8] =
            b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]12;?\x1b\\\x1b]4;1;?\x1b\\\x1b[?996n";
        let look = |n, is_light| Look {
            colors: Colors::new([n; 3], [n + 1; 3], &[[n + 2; 3]; 16]),
            cursor: [n + 3; 3],
            is_light,
        };
        let said = |text, ground, red, cursor, scheme| {
            let rgb = |n: u8| format!("rgb:{n:02x}{n:02x}/{n:02x}{n:02x}/{n:02x}{n:02x}\x1b\\");
            let [text, ground, red, cursor] = [text, ground, red, cursor].map(rgb);
            format!(
                "\x1b]10;{text}\x1b]11;{ground}\x1b]12;{cursor}\x1b]4;1;{red}\x1b[?997;{scheme}n"
            )
        };
        let answers = |screen: &mut Screen| String::from_utf8(screen.write(ASKS)).unwrap();
        let mut screen = after("\x1b[?2031h\x1b[31mred");
        assert_eq!(screen.write(b"\x1b]11;?\x1b\\\x1b[?996n"), b"");
        assert_eq!(screen.look_news().unwrap(), b"");
        let before = picture(&screen, Has::All).unwrap();
        screen.set_look(&look(0x10, false)).unwrap();
        // The rows and a picture have the numbers of colours.
        assert_eq!(picture(&screen, Has::All).unwrap(), before);
        assert_eq!(answers(&mut screen), said(0x10, 0x11, 0x12, 0x13, 1));
        screen.write(b"\x1b]11;#777777\x1b\\\x1b]4;1;#888888\x1b\\");
        screen.set_look(&look(0x20, true)).unwrap();
        assert_eq!(screen.look_news().unwrap(), b"\x1b[?997;2n");
        assert_eq!(answers(&mut screen), said(0x20, 0x77, 0x88, 0x23, 2));
        // The same in a picture, of which the next server knows no look yet.
        let mut next = again(&screen);
        next.set_look(&look(0x30, false)).unwrap();
        assert_eq!(answers(&mut next), said(0x30, 0x77, 0x88, 0x33, 1));
        next.write(b"\x1b]111\x1b\\\x1b]104;1\x1b\\\x1b[?2031l");
        assert_eq!(answers(&mut next), said(0x30, 0x31, 0x32, 0x33, 1));
        assert_eq!(next.look_news().unwrap(), b"");
    }

    #[test]
    fn it_answers_a_question_once() {
        let mut screen = after("");
        assert_eq!(screen.write(b"ab\x1b[6"), b"");
        assert_eq!(screen.write(b"n"), b"\x1b[1;3R");
        assert_eq!(screen.write(b"x"), b"");
        // Half a sequence is forgotten.
        screen.write(b"\x1b]2;half");
        screen.cancel();
        screen.write(b"y");
        assert_eq!(screen.shown(0, Wrapped::Rows).unwrap().screen[0], "abxy");
    }

    /// Wide rows with a colour in each cell take the most memory, so there the limit counts.
    /// The rows before the mark, in parts of `count`, as a new terminal shows them.
    fn before(screen: &Screen, mark: &Mark, count: usize) -> Vec<String> {
        let mut parts = Vec::new();
        let mut part = screen.earlier(mark, count, usize::MAX).unwrap().unwrap();
        loop {
            if part.rows > 0 {
                let mut again = Screen::new(part.cols, 1).unwrap();
                again.write(&part.output);
                let shown = again.shown(usize::MAX, Wrapped::Rows).unwrap();
                let rows = [shown.before.unwrap(), shown.screen].concat();
                assert_eq!(rows.len(), part.rows, "{rows:?}");
                parts.push(rows);
            }
            if part.more == 0 {
                return parts.into_iter().rev().flatten().collect();
            }
            part = (screen.earlier(&part.before, count, usize::MAX))
                .unwrap()
                .unwrap();
        }
    }

    #[test]
    fn a_mark_stays_between_the_same_rows() {
        let lines = |range: std::ops::Range<u32>| -> String {
            range.map(|n| format!("line {n}\r\n")).collect()
        };
        let is = |rows: Vec<String>, range: std::ops::Range<u32>| {
            let want: Vec<_> = range.map(|n| format!("line {n}")).collect();
            assert_eq!(rows, want);
        };
        let mut screen = Screen::new(20, 5).unwrap();
        assert!(matches!(screen.mark(), Ok(Mark::Nothing)));
        screen.write(lines(0..100).as_bytes());
        // The screen has the last four lines and the empty row of the cursor.
        let mark = screen.mark().unwrap();
        is(before(&screen, &mark, 7), 0..96);
        screen.write(lines(100..200).as_bytes());
        is(before(&screen, &mark, 7), 0..96);
        // The program moves the rows of its screen, and more of them show.
        screen.resize(20, 9, (0, 0)).unwrap();
        screen.write(b"\x1b[H\x1bM\x1b[2L\x1b[9H");
        is(before(&screen, &mark, 50), 0..96);
        // `clear` takes away all that was before.
        screen.write(b"\x1b[H\x1b[2J\x1b[3J");
        is(before(&screen, &mark, 50), 0..0);
        screen.write(lines(0..50).as_bytes());
        is(before(&screen, &mark, 50), 0..0);
        // So does the limit.
        let mark = screen.mark().unwrap();
        screen.write(lines(0..12_000).as_bytes());
        is(before(&screen, &mark, 50), 0..0);
    }

    #[test]
    fn at_a_new_size_no_character_before_a_mark_is_lost_or_there_twice() {
        let text: String = (0..60).map(|n| format!("<{n:02}>")).collect();
        for (cols, rows) in [(7, 4), (13, 6), (40, 3), (20, 5)] {
            let mut screen = Screen::new(20, 5).unwrap();
            // A line of 12 rows, which begins before the screen and ends on it.
            screen.write(format!("first\r\n{text}").as_bytes());
            let on_screen = screen.shown(0, Wrapped::Joined).unwrap().screen.join("");
            let mark = screen.mark().unwrap();
            screen.resize(cols, rows, (0, 0)).unwrap();
            let rows = before(&screen, &mark, 3);
            assert_eq!(rows[0], "first");
            assert_eq!(rows[1..].join("") + &on_screen, text, "{cols}");
        }
        // The last line before the screen does not fill its row, and it does not fit in a narrower one.
        let mut screen = Screen::new(20, 2).unwrap();
        screen.write(b"first\r\nabcdefghijk\r\nx\r\ny");
        let mark = screen.mark().unwrap();
        screen.resize(6, 2, (0, 0)).unwrap();
        assert_eq!(before(&screen, &mark, 3), ["first", "abcdef", "ghijk"]);
    }

    #[test]
    fn rows_before_a_mark_keep_their_look_and_have_a_limit() {
        let mut screen = Screen::new(10, 2).unwrap();
        let line = "\x1b[31m日本語日本語\x1b[0m\r\n\x1b[48;2;1;2;3m  x\x1b[0m\r\n";
        screen.write(format!("\x1b]4;1;rgb:12/34/56\x1b\\{}\r\n", line.repeat(40)).as_bytes());
        let mark = screen.mark().unwrap();
        let part = screen.earlier(&mark, 60, usize::MAX).unwrap().unwrap();
        let mut again = Screen::new(10, 1).unwrap();
        again.write(&part.output);
        let look = |terminal: &Handle, first| {
            let last = first + 59;
            let rows = terminal.selection(ffi::PointTag::SCREEN, first, last);
            let mut format = Format::output(ffi::FORMATTER_EXTRAS_NONE);
            format.unwrap = false;
            let rows = terminal.format(Some(&rows.unwrap()), &format).unwrap();
            String::from_utf8(rows).unwrap()
        };
        // SAFETY: SCROLLBACK_ROWS is a `size_t`.
        let before = unsafe {
            (screen
                .terminal
                .get::<usize>(ffi::TerminalData::SCROLLBACK_ROWS))
            .unwrap() as u32
        };
        assert_eq!(
            look(&again.terminal, 0),
            look(&screen.terminal, before - 60)
        );
        assert_eq!(again.terminal.colors(), screen.terminal.colors());
        assert_eq!((part.rows, part.more), (60, before as usize - 60));
        let small = screen.earlier(&mark, 60, 300).unwrap().unwrap();
        assert!(small.output.len() <= 300 && (1..60).contains(&small.rows));
        // One row with more than that comes without its colours, and the rows before it can be read.
        screen.write(b"\x1b[0m\r\n");
        let cells = |n| format!("\x1b[48;2;{n};2;3m{n}\x1b[38;2;4;5;{n}m日");
        screen.write((1..4).map(cells).collect::<String>().as_bytes());
        screen.write(b"\x1b[0m\r\nx\r\ny\r\nz");
        let after = screen.mark().unwrap();
        let last = screen.earlier(&after, 1, 80).unwrap().unwrap();
        let long = screen.earlier(&last.before, 1, 80).unwrap().unwrap();
        assert_eq!((&long.output[..], long.rows), ("1日2日3日".as_bytes(), 1));
        // 40 times a line of two rows and one of one row, and two empty ones.
        assert_eq!(long.more, 40 * 3 + 2);
        screen.write(b"\x1b[?1049h");
        assert!(matches!(screen.earlier(&mark, 60, 300), Ok(None)));
        assert!(matches!(screen.mark(), Ok(Mark::Covered)));
    }

    #[test]
    fn the_rows_before_the_screen_have_a_limit() {
        let mut screen = Screen::new(300, 24).unwrap();
        let row: String = (0..300)
            .map(|n| format!("\x1b[38;5;{}mx", n % 256))
            .collect();
        for _ in 0..MOST_LINES + 2000 {
            screen.write(row.as_bytes());
        }
        let wide = screen
            .shown(usize::MAX, Wrapped::Rows)
            .unwrap()
            .before
            .unwrap()
            .len();
        assert!((1000..MOST_LINES).contains(&wide), "{wide}");
    }
}
