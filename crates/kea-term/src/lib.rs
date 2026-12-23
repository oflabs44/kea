//! The state of a terminal: what a program wrote, as a screen with the lines before it. Ghostty's
//! libghostty-vt reads the output, and all calls into it are in this file.
//!
//! The library ends the process when one of its own checks fails, and no Rust code can catch that.
//!
//! Adapted from Kea v1 (branch `kea-serve`, `crates/serve/src/screen.rs`, and `src/vt.rs`, see
//! `NOTICE.md`).
#![expect(unsafe_code, reason = "the library has a C interface")]

use std::ffi::c_void;
use std::fmt;
use std::ptr;

use libghostty_vt_sys as ffi;

/// The most rows that are kept from before the screen. The library drops a whole page at once, so
/// it can have some hundred fewer.
pub const MOST_LINES: usize = 10_000;
/// The most memory for them. Only wide lines with many colours get there first.
const MOST_BYTES: usize = 16 << 20;
/// Nobody can draw images yet. So a program that asks for them hears no, and they take no memory.
const IMAGES: u64 = 0;

/// The most bytes of a sequence that is not finished. The library keeps them, because it can copy a
/// terminal in the middle of one only when it has them. Longer ones are images or very long titles.
const MOST_UNFINISHED: usize = 1 << 20;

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

pub struct Screen {
    terminal: Handle,
    /// What the library answered in the call before. From `Box::into_raw`, so that the callback and
    /// this type reach it the same way.
    answers: *mut Vec<u8>,
}

// SAFETY: The library binds a terminal to no thread. It wants one call at a time, and this type is
// not `Sync`. Only those calls reach the answers.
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
        drop(unsafe { Box::from_raw(self.answers) });
    }
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Result<Screen, Error> {
        let mut raw = ptr::null_mut();
        // SAFETY: The pointer to write to is valid, and NULL is the default allocator.
        check("ghostty_terminal_new", unsafe {
            ffi::ghostty_terminal_new(ptr::null(), &raw mut raw, cols, rows)
        })?;
        let screen = Screen {
            terminal: Handle(raw),
            answers: Box::into_raw(Box::default()),
        };
        let answer: unsafe extern "C" fn(ffi::Terminal, *mut c_void, *const u8, usize) = on_answer;
        let (most_lines, most_bytes, images) = (MOST_LINES, MOST_BYTES, IMAGES);
        let most_unfinished = MOST_UNFINISHED;
        let options: [(ffi::TerminalOption::Type, *const c_void); 6] = [
            (ffi::TerminalOption::USERDATA, screen.answers.cast()),
            (ffi::TerminalOption::WRITE_PTY, answer as *const c_void),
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
            // SAFETY: The callback and its data go as they are, and the limits as pointers to the
            // type that the library documents, which it copies. The data lives until `Drop`.
            check("ghostty_terminal_set", unsafe {
                ffi::ghostty_terminal_set(raw, option, value)
            })?;
        }
        Ok(screen)
    }

    /// Reads output, and gives the answers to what it asked the terminal.
    pub fn write(&mut self, output: &[u8]) -> Vec<u8> {
        self.terminal.write(output);
        self.answers()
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
        Ok(self.answers())
    }

    fn answers(&mut self) -> Vec<u8> {
        // SAFETY: It is valid until `Drop`, and no callback runs now.
        std::mem::take(unsafe { &mut *self.answers })
    }

    /// What it shows, with at most `before` rows from before the screen.
    pub fn shown(&self, before: usize, wrapped: Wrapped) -> Result<Shown, Error> {
        use ffi::{PointTag, TerminalData as Data};
        let terminal = &self.terminal;
        // SAFETY: Each has the type that the library documents for it.
        let (cols, rows, col, row, is_visible, active) = unsafe {
            (
                terminal.get::<u16>(Data::COLS)?,
                terminal.get::<u16>(Data::ROWS)?,
                terminal.get::<u16>(Data::CURSOR_X)?,
                terminal.get::<u16>(Data::CURSOR_Y)?,
                terminal.get::<bool>(Data::CURSOR_VISIBLE)?,
                terminal.get::<ffi::TerminalScreen::Type>(Data::ACTIVE_SCREEN)?,
            )
        };
        let alternate = active == ffi::TerminalScreen::ALTERNATE;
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
        // SAFETY: TITLE is a string.
        let title: ffi::String = unsafe { self.get(ffi::TerminalData::TITLE) }?;
        if title.len == 0 {
            return Ok(String::new());
        }
        // SAFETY: It is valid until the terminal changes, and copied before that.
        let title = unsafe { std::slice::from_raw_parts(title.ptr, title.len) };
        Ok(harmless(&String::from_utf8_lossy(title)))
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
        // SAFETY: COLS is a `uint16_t`.
        let cols = unsafe { self.get::<u16>(ffi::TerminalData::COLS) }?;
        let cell = |x, y| {
            let coordinate = ffi::PointCoordinate { x, y };
            let point = ffi::Point {
                tag,
                value: ffi::PointValue { coordinate },
            };
            let mut cell = ffi::GridRef::default();
            // SAFETY: The terminal and the pointer to write to are valid. Nothing changes the
            // terminal while the reference is used.
            check("ghostty_terminal_grid_ref", unsafe {
                ffi::ghostty_terminal_grid_ref(self.0, point, &raw mut cell)
            })?;
            Ok(cell)
        };
        let selection = ffi::Selection {
            start: cell(0, first)?,
            end: cell(cols - 1, last)?,
            rectangle: false,
        };
        let text = self.format(&selection, wrapped)?;
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let text = String::from_utf8_lossy(&text);
        Ok(text.split('\n').map(harmless).collect())
    }

    /// As plain text, without the spaces at the end of a line.
    fn format(&self, selection: &ffi::Selection, wrapped: Wrapped) -> Result<Vec<u8>, Error> {
        let mut formatter = ptr::null_mut();
        // SAFETY: The terminal is valid and lives longer than the formatter, which is freed below.
        check("ghostty_formatter_terminal_new", unsafe {
            ffi::ghostty_formatter_terminal_new(ptr::null(), &raw mut formatter, self.0)
        })?;
        let emit: ffi::FormatterFormat::Type = ffi::FormatterFormat::PLAIN;
        let (unwrap, trim) = (wrapped == Wrapped::Joined, true);
        let options: [(ffi::FormatterOption::Type, *const c_void); 4] = [
            (ffi::FormatterOption::EMIT, (&raw const emit).cast()),
            (ffi::FormatterOption::UNWRAP, (&raw const unwrap).cast()),
            (ffi::FormatterOption::TRIM, (&raw const trim).cast()),
            (
                ffi::FormatterOption::SELECTION,
                ptr::from_ref(selection).cast(),
            ),
        ];
        let set = options.into_iter().try_for_each(|(option, value)| {
            // SAFETY: Each value has the type that its option documents, and is copied.
            check("ghostty_formatter_set", unsafe {
                ffi::ghostty_formatter_set(formatter, option, value)
            })
        });
        let (mut data, mut len) = (ptr::null_mut(), 0);
        let done = set.and_then(|()| {
            // SAFETY: The formatter is valid, and so are the pointers to write to.
            check("ghostty_formatter_format_alloc", unsafe {
                ffi::ghostty_formatter_format_alloc(
                    formatter,
                    ptr::null(),
                    &raw mut data,
                    &raw mut len,
                )
            })
        });
        // SAFETY: It is freed once.
        unsafe { ffi::ghostty_formatter_free(formatter) };
        done?;
        if data.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: The library gave `len` bytes of its default allocator, which are freed once.
        unsafe {
            let text = std::slice::from_raw_parts(data, len).to_vec();
            ffi::ghostty_free(ptr::null(), data, len);
            Ok(text)
        }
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
fn harmless(text: &str) -> String {
    let harms = |c: char| {
        let turns = matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}');
        c.is_control() || turns
    };
    text.chars().filter(|c| !harms(*c)).collect()
}

unsafe extern "C" fn on_answer(
    _terminal: ffi::Terminal,
    answers: *mut c_void,
    data: *const u8,
    len: usize,
) {
    if len == 0 {
        return;
    }
    // SAFETY: `answers` is the pointer set in `new`, which lives as long as the terminal, and
    // nothing else uses it during the call. `data` has `len` bytes during the call.
    unsafe {
        let answers = &mut *answers.cast::<Vec<u8>>();
        answers.extend_from_slice(std::slice::from_raw_parts(data, len));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(output: &str) -> Screen {
        let mut screen = Screen::new(10, 3).unwrap();
        screen.write(output.as_bytes());
        screen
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

    #[test]
    fn it_answers_a_question_once() {
        let mut screen = after("");
        assert_eq!(screen.write(b"ab\x1b[6"), b"");
        assert_eq!(screen.write(b"n"), b"\x1b[1;3R");
        assert_eq!(screen.write(b"x"), b"");
        // No images, so that a program does not send any.
        assert_eq!(screen.write(b"\x1b_Gi=1,a=q,s=1,v=1,f=24;AAAA\x1b\\"), b"");
        // Half a sequence is forgotten.
        screen.write(b"\x1b]2;half");
        screen.cancel();
        screen.write(b"y");
        assert_eq!(screen.shown(0, Wrapped::Rows).unwrap().screen[0], "abxy");
    }

    /// Wide rows with a colour in each cell take the most memory, so there the limit counts.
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
