//! What a terminal shows, as cells to draw. Only the app uses it.
//!
//! A [`View`] is a copy of the part that is on the screen. It needs the [`Screen`] only for
//! [`View::update`], so output can be read while the copy is drawn.
//!
//! Adapted from Kea v1 (`src/vt.rs`, see `NOTICE.md`).

use std::ffi::c_void;
use std::ptr;

use libghostty_vt_sys as ffi;

use crate::image::PLACEHOLDER;
use crate::{Error, Screen, check};

/// Red, green, and blue.
pub type Rgb = [u8; 3];

/// The colours of a terminal, until its program sets others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colors {
    pub text: Rgb,
    pub background: Rgb,
    pub palette: [Rgb; 256],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Underline {
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// How many columns the text of a cell takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    Narrow,
    /// It also takes the next cell, which is [`Width::Spacer`].
    Wide,
    /// It has no text of its own.
    Spacer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// What a person sees as one character. Empty for a blank cell.
    pub text: String,
    pub width: Width,
    /// As the program chose them, before `inverse`, `faint`, and `invisible`.
    pub color: Rgb,
    pub background: Rgb,
    pub line_color: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
    pub underline: Underline,
}

impl Cell {
    fn blank(color: Rgb, background: Rgb) -> Cell {
        Cell {
            text: String::new(),
            width: Width::Narrow,
            color,
            background,
            line_color: None,
            bold: false,
            italic: false,
            faint: false,
            inverse: false,
            invisible: false,
            strikethrough: false,
            underline: Underline::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub shape: CursorShape,
    pub blinks: bool,
    /// The one that the program set.
    pub color: Option<Rgb>,
}

/// Where the wheel over a terminal goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelTo {
    /// The rows before the screen.
    Rows,
    /// The program, as arrow keys: it has the alternate screen, as `less` does.
    Arrows,
    /// The program, which asked for the mouse.
    Mouse,
}

/// Where an image is drawn. One that is to be below the background of the cells is below the text here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    BelowText,
    AboveText,
}

/// The part of an image that shows in one row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    /// Changes with the pixels of the image, and no other image has the same one, also of another terminal.
    pub generation: u64,
    pub layer: Layer,
    pub z: i32,
    /// Left, top, width, and height, in cells from the corner of the row.
    pub place: [f32; 4],
    /// The same of the part of the image, in its pixels.
    pub source: [f32; 4],
}

/// The most pieces that one screen shows. An image is one for each of its rows, but a program can make each cell one.
const MOST_PIECES: usize = 1024;

pub struct View {
    state: ffi::RenderState,
    rows: ffi::RenderStateRowIterator,
    cells: ffi::RenderStateRowCells,
    colors: ffi::RenderStateColors,
    images: ffi::RenderStateImageIterator,
    /// Those that show, each with its row. They are of this generation.
    pieces: Vec<(u16, Piece)>,
    generation: u64,
    /// The width and height of a cell in pixels.
    pixels: (u16, u16),
}

// SAFETY: As for `Screen`: the library binds none of these to a thread, and wants one call at a time.
// It follows no pointer into a terminal but in `update`, which borrows the terminal.
unsafe impl Send for View {}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: The library made each (or it is NULL, which is allowed), and it is freed once.
        unsafe {
            ffi::ghostty_render_state_image_iterator_free(self.images);
            ffi::ghostty_render_state_row_cells_free(self.cells);
            ffi::ghostty_render_state_row_iterator_free(self.rows);
            ffi::ghostty_render_state_free(self.state);
        }
    }
}

impl View {
    pub fn new() -> Result<View, Error> {
        let mut view = View {
            state: ptr::null_mut(),
            rows: ptr::null_mut(),
            cells: ptr::null_mut(),
            colors: ffi::sized!(ffi::RenderStateColors),
            images: ptr::null_mut(),
            pieces: Vec::new(),
            generation: 0,
            pixels: (0, 0),
        };
        // SAFETY: The pointers to write to are valid, and NULL is the default allocator.
        unsafe {
            let made = ffi::ghostty_render_state_new(ptr::null(), &raw mut view.state);
            check("ghostty_render_state_new", made)?;
            let made = ffi::ghostty_render_state_row_iterator_new(ptr::null(), &raw mut view.rows);
            check("ghostty_render_state_row_iterator_new", made)?;
            let made = ffi::ghostty_render_state_row_cells_new(ptr::null(), &raw mut view.cells);
            check("ghostty_render_state_row_cells_new", made)?;
            let made =
                ffi::ghostty_render_state_image_iterator_new(ptr::null(), &raw mut view.images);
            check("ghostty_render_state_image_iterator_new", made)?;
        }
        Ok(view)
    }

    /// Takes what the terminal shows now. A terminal has one view, because this also takes the
    /// marks that say which rows changed.
    pub fn update(&mut self, screen: &mut Screen) -> Result<(), Error> {
        // SAFETY: Both are valid, and nobody else uses the terminal, which is borrowed.
        check("ghostty_render_state_update", unsafe {
            ffi::ghostty_render_state_update(self.state, screen.terminal.0)
        })?;
        self.look_at_images(screen.cell)?;
        let mut colors = ffi::sized!(ffi::RenderStateColors);
        // SAFETY: COLORS is a sized `GhosttyRenderStateColors`.
        unsafe { self.get(ffi::RenderStateData::COLORS, &mut colors) }?;
        let before = std::mem::replace(&mut self.colors, colors);
        let defaults = |c: &ffi::RenderStateColors| (parts(c.foreground), parts(c.background));
        if defaults(&before) == defaults(&self.colors) {
            return Ok(());
        }
        // The cells have these colours in them, and the library marks no row for them.
        let all = ffi::RenderStateDirty::FULL;
        // SAFETY: The state is valid, and DIRTY takes a `GhosttyRenderStateDirty`.
        check("ghostty_render_state_set", unsafe {
            let value = (&raw const all).cast();
            ffi::ghostty_render_state_set(self.state, ffi::RenderStateOption::DIRTY, value)
        })
    }

    /// The parts of images that show, each with its row from the top.
    pub fn pieces(&self) -> &[(u16, Piece)] {
        &self.pieces
    }

    fn look_at_images(&mut self, pixels: (u16, u16)) -> Result<(), Error> {
        let mut generation = 0_u64;
        // SAFETY: IMAGE_PLACEMENTS_GENERATION is a `uint64_t`.
        unsafe {
            let data = ffi::RenderStateData::IMAGE_PLACEMENTS_GENERATION;
            self.get(data, &mut generation)?;
        }
        if (generation, pixels) == (self.generation, self.pixels) {
            return Ok(());
        }
        (self.generation, self.pixels) = (generation, pixels);
        self.pieces.clear();
        if pixels.0 == 0 || pixels.1 == 0 {
            return Ok(());
        }
        // SAFETY: IMAGE_ITERATOR fills the iterator that it gets.
        check("ghostty_render_state_get", unsafe {
            let to = (&raw mut self.images).cast();
            ffi::ghostty_render_state_get(self.state, ffi::RenderStateData::IMAGE_ITERATOR, to)
        })?;
        let (_, rows) = self.size()?;
        while self.pieces.len() < MOST_PIECES {
            // SAFETY: The iterator was filled above, and the state does not change while it is used.
            if !unsafe { ffi::ghostty_render_state_image_iterator_next(self.images) } {
                break;
            }
            self.add_image(rows)?;
        }
        Ok(())
    }

    /// Adds the image that the library is at, cut into the rows that show.
    fn add_image(&mut self, rows: u16) -> Result<(), Error> {
        use ffi::RenderStateImageData as Data;
        let images = self.images;
        /// # Safety
        ///
        /// `T` must be the type that the library documents for `data`.
        unsafe fn get<T: Default>(
            images: ffi::RenderStateImageIterator,
            data: ffi::RenderStateImageData::Type,
        ) -> Result<T, Error> {
            let mut value = T::default();
            // SAFETY: The iterator is on an image, and the caller promises the type.
            check("ghostty_render_state_image_get", unsafe {
                ffi::ghostty_render_state_image_get(images, data, (&raw mut value).cast())
            })?;
            Ok(value)
        }
        let number = |data| {
            // SAFETY: This is called only for what is a `uint32_t`.
            unsafe { get::<u32>(images, data) }.map(|value| value as f32)
        };
        // SAFETY: Each has the type that the library documents for it.
        let (protocol, kind, generation, layer, z, col, row) = unsafe {
            (
                get::<ffi::ImageProtocol::Type>(images, Data::PROTOCOL)?,
                get::<ffi::RenderStateKittyPlacementKind::Type>(images, Data::KITTY_KIND)?,
                get::<u64>(images, Data::IMAGE_GENERATION)?,
                get::<ffi::ImageLayer::Type>(images, Data::LAYER)?,
                get::<i32>(images, Data::Z)?,
                get::<i32>(images, Data::VIEWPORT_COL)?,
                get::<i32>(images, Data::VIEWPORT_ROW)?,
            )
        };
        if protocol != ffi::ImageProtocol::KITTY {
            return Ok(());
        }
        let layer = match layer {
            ffi::ImageLayer::ABOVE_TEXT => Layer::AboveText,
            // Its cells have no text. So what one selects there does not cover it.
            _ if kind == ffi::RenderStateKittyPlacementKind::VIRTUAL => Layer::AboveText,
            _ => Layer::BelowText,
        };
        let (cell_width, cell_height) = (f32::from(self.pixels.0), f32::from(self.pixels.1));
        let left = col as f32 + number(Data::CELL_OFFSET_X)? / cell_width;
        let top = row as f32 + number(Data::CELL_OFFSET_Y)? / cell_height;
        let width = number(Data::PIXEL_WIDTH)? / cell_width;
        let height = number(Data::PIXEL_HEIGHT)? / cell_height;
        let source = [
            number(Data::SOURCE_X)?,
            number(Data::SOURCE_Y)?,
            number(Data::SOURCE_WIDTH)?,
            number(Data::SOURCE_HEIGHT)?,
        ];
        if width <= 0.0 || height <= 0.0 || source[2] <= 0.0 || source[3] <= 0.0 {
            return Ok(());
        }
        for y in top.floor().max(0.0) as u16..(top + height).ceil().clamp(0.0, rows.into()) as u16 {
            let from = top.max(y.into());
            let to = (top + height).min(f32::from(y) + 1.0);
            if to <= from || self.pieces.len() == MOST_PIECES {
                continue;
            }
            let (above, part) = ((from - top) / height, (to - from) / height);
            let piece = Piece {
                generation,
                layer,
                z,
                place: [left, from - f32::from(y), width, to - from],
                source: [
                    source[0],
                    source[1] + source[3] * above,
                    source[2],
                    source[3] * part,
                ],
            };
            self.pieces.push((y, piece));
        }
        Ok(())
    }

    /// Columns and rows.
    pub fn size(&self) -> Result<(u16, u16), Error> {
        let (mut cols, mut rows) = (0u16, 0u16);
        // SAFETY: Both are a `uint16_t`.
        unsafe {
            self.get(ffi::RenderStateData::COLS, &mut cols)?;
            self.get(ffi::RenderStateData::ROWS, &mut rows)?;
        }
        Ok((cols, rows))
    }

    /// The colour of what no cell covers.
    pub fn background(&self) -> Rgb {
        parts(self.colors.background)
    }

    /// `None`: the program hid it, or it is not in the rows that show.
    pub fn cursor(&self) -> Result<Option<Cursor>, Error> {
        let mut cursor = ffi::sized!(ffi::RenderStateCursor);
        // SAFETY: CURSOR is a sized `GhosttyRenderStateCursor`.
        unsafe { self.get(ffi::RenderStateData::CURSOR, &mut cursor) }?;
        let colors = &self.colors;
        Ok(
            (cursor.visible && cursor.viewport_has_value).then(|| Cursor {
                row: cursor.viewport_y,
                // On a wide character, it is on the whole of it.
                col: cursor.viewport_x - u16::from(cursor.wide_tail),
                shape: match cursor.visual_style {
                    ffi::CursorStyle::BAR => CursorShape::Bar,
                    ffi::CursorStyle::UNDERLINE => CursorShape::Underline,
                    ffi::CursorStyle::BLOCK_HOLLOW => CursorShape::Hollow,
                    _ => CursorShape::Block,
                },
                blinks: cursor.blinking,
                color: colors.cursor_has_value.then(|| parts(colors.cursor)),
            }),
        )
    }

    /// Gives each row that changed since the last call, with its number from the top.
    pub fn changed(&mut self, row: impl FnMut(u16, &[Cell])) -> Result<(), Error> {
        self.each(false, row)
    }

    /// Gives every row.
    pub fn all(&mut self, row: impl FnMut(u16, &[Cell])) -> Result<(), Error> {
        self.each(true, row)
    }

    fn each(&mut self, all: bool, mut row: impl FnMut(u16, &[Cell])) -> Result<(), Error> {
        // SAFETY: ROW_ITERATOR fills the iterator that it gets, and the state does not change
        // while the iterator is used.
        check("ghostty_render_state_get", unsafe {
            let to = (&raw mut self.rows).cast();
            ffi::ghostty_render_state_get(self.state, ffi::RenderStateData::ROW_ITERATOR, to)
        })?;
        let (mut cells, mut y, mut next) = (Vec::new(), 0, 0);
        // SAFETY: The iterator was filled above, and the pointer to write to is valid.
        while unsafe {
            match all {
                true => ffi::ghostty_render_state_row_iterator_next(self.rows),
                false => ffi::ghostty_render_state_row_iterator_next_dirty(self.rows, &raw mut y),
            }
        } {
            if all {
                (y, next) = (next, next + 1);
            }
            // SAFETY: The iterator is on a row, and CELLS fills the cells that it gets.
            check("ghostty_render_state_row_get", unsafe {
                let to = (&raw mut self.cells).cast();
                ffi::ghostty_render_state_row_get(self.rows, ffi::RenderStateRowData::CELLS, to)
            })?;
            cells.clear();
            // SAFETY: The cells were filled for this row.
            while unsafe { ffi::ghostty_render_state_row_cells_next(self.cells) } {
                cells.push(self.cell()?);
            }
            row(y, &cells);
        }
        // SAFETY: The state is valid.
        check("ghostty_render_state_clean", unsafe {
            ffi::ghostty_render_state_clean(self.state)
        })
    }

    /// # Safety
    ///
    /// `T` must be the type that the library documents for `data`.
    unsafe fn get<T>(&self, data: ffi::RenderStateData::Type, to: &mut T) -> Result<(), Error> {
        // SAFETY: The state is valid, and the caller promises the type.
        check("ghostty_render_state_get", unsafe {
            ffi::ghostty_render_state_get(self.state, data, ptr::from_mut(to).cast())
        })
    }

    /// The cell that the library is at. `None`: it has no such value.
    ///
    /// # Safety
    ///
    /// `T` must be the type that the library documents for `data`.
    unsafe fn cell_has<T: Default>(
        &self,
        data: ffi::RenderStateRowCellsData::Type,
    ) -> Result<Option<T>, Error> {
        let mut value = T::default();
        // SAFETY: The cells are on a cell, and the caller promises the type.
        let code = unsafe {
            let to = (&raw mut value).cast();
            ffi::ghostty_render_state_row_cells_get(self.cells, data, to)
        };
        if code == ffi::Result::NO_VALUE {
            return Ok(None);
        }
        check("ghostty_render_state_row_cells_get", code).map(|()| Some(value))
    }

    fn cell(&self) -> Result<Cell, Error> {
        use ffi::RenderStateRowCellsData as Data;
        let mut wide = ffi::CellWide::NARROW;
        // SAFETY: Each has the type that the library documents for it.
        let (style, color, background) = unsafe {
            let raw = self.cell_has::<ffi::Cell>(Data::RAW)?.unwrap_or_default();
            let got = ffi::ghostty_cell_get(raw, ffi::CellData::WIDE, (&raw mut wide).cast());
            check("ghostty_cell_get", got)?;
            (
                self.cell_has::<ffi::Style>(Data::STYLE)?
                    .unwrap_or_default(),
                self.cell_has::<ffi::ColorRgb>(Data::FG_COLOR)?,
                self.cell_has::<ffi::ColorRgb>(Data::BG_COLOR)?,
            )
        };
        let text = self.text()?;
        if text.starts_with(PLACEHOLDER) {
            // Its text and colours say which part of an image is there, and are not to be seen.
            return Ok(Cell::blank(
                parts(self.colors.foreground),
                parts(self.colors.background),
            ));
        }
        let has = |flag: u16| style.flags & flag != 0;
        let underline = (style.flags & ffi::STYLE_UNDERLINE_MASK) >> ffi::STYLE_UNDERLINE_SHIFT;
        Ok(Cell {
            text,
            width: match wide {
                ffi::CellWide::WIDE => Width::Wide,
                ffi::CellWide::SPACER_TAIL | ffi::CellWide::SPACER_HEAD => Width::Spacer,
                _ => Width::Narrow,
            },
            color: parts(color.unwrap_or(self.colors.foreground)),
            background: parts(background.unwrap_or(self.colors.background)),
            line_color: self.style_color(style.underline_color),
            bold: has(ffi::STYLE_FLAG_BOLD),
            italic: has(ffi::STYLE_FLAG_ITALIC),
            faint: has(ffi::STYLE_FLAG_FAINT),
            inverse: has(ffi::STYLE_FLAG_INVERSE),
            invisible: has(ffi::STYLE_FLAG_INVISIBLE),
            strikethrough: has(ffi::STYLE_FLAG_STRIKETHROUGH),
            underline: match underline as ffi::SgrUnderline::Type {
                ffi::SgrUnderline::SINGLE => Underline::Single,
                ffi::SgrUnderline::DOUBLE => Underline::Double,
                ffi::SgrUnderline::CURLY => Underline::Curly,
                ffi::SgrUnderline::DOTTED => Underline::Dotted,
                ffi::SgrUnderline::DASHED => Underline::Dashed,
                _ => Underline::None,
            },
        })
    }

    fn style_color(&self, color: ffi::StyleColor) -> Option<Rgb> {
        match color.tag as ffi::StyleColorTag::Type {
            ffi::StyleColorTag::PALETTE => {
                // SAFETY: With this tag, the library set `palette`.
                let index = unsafe { color.value.palette };
                Some(parts(self.colors.palette[usize::from(index)]))
            }
            // SAFETY: With this tag, the library set `rgb`.
            ffi::StyleColorTag::RGB => Some(parts(unsafe { color.value.rgb })),
            _ => None,
        }
    }

    fn text(&self) -> Result<String, Error> {
        // Nearly every character has fewer bytes. For a longer one, the library says how many.
        let mut bytes = vec![0; 32];
        loop {
            let mut buffer = ffi::Buffer {
                ptr: bytes.as_mut_ptr(),
                cap: bytes.len(),
                len: 0,
            };
            // SAFETY: The cells are on a cell, and the library writes at most `cap` bytes.
            let code = unsafe {
                let data = ffi::RenderStateRowCellsData::GRAPHEMES_UTF8;
                ffi::ghostty_render_state_row_cells_get(self.cells, data, (&raw mut buffer).cast())
            };
            if code == ffi::Result::OUT_OF_SPACE && buffer.len > bytes.len() {
                bytes.resize(buffer.len, 0);
                continue;
            }
            check("ghostty_render_state_row_cells_get", code)?;
            bytes.truncate(buffer.len);
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
}

fn parts(color: ffi::ColorRgb) -> Rgb {
    [color.r, color.g, color.b]
}

impl Colors {
    /// After the first 16 come the cube and the greys that every terminal has.
    pub fn new(text: Rgb, background: Rgb, first: &[Rgb; 16]) -> Colors {
        let level = |n: usize| if n == 0 { 0 } else { 55 + n as u8 * 40 };
        let palette = std::array::from_fn(|n| match n {
            0..16 => first[n],
            16..232 => [(n - 16) / 36, (n - 16) / 6 % 6, (n - 16) % 6].map(level),
            _ => [8 + 10 * (n - 232) as u8; 3],
        });
        Colors {
            text,
            background,
            palette,
        }
    }
}

impl Screen {
    pub fn set_colors(&mut self, colors: &Colors) -> Result<(), Error> {
        let color = |[r, g, b]: Rgb| ffi::ColorRgb { r, g, b };
        let (text, background) = (color(colors.text), color(colors.background));
        let palette = colors.palette.map(color);
        for (option, value) in [
            (
                ffi::TerminalOption::COLOR_FOREGROUND,
                (&raw const text).cast(),
            ),
            (
                ffi::TerminalOption::COLOR_BACKGROUND,
                (&raw const background).cast(),
            ),
            (
                ffi::TerminalOption::COLOR_PALETTE,
                (&raw const palette).cast::<c_void>(),
            ),
        ] {
            // SAFETY: The terminal is valid. The first two are a `GhosttyColorRgb` and the last is
            // 256 of them, and the library copies them.
            check("ghostty_terminal_set", unsafe {
                ffi::ghostty_terminal_set(self.terminal.0, option, value)
            })?;
        }
        Ok(())
    }

    /// The program is in the middle of drawing, and wants nobody to see it (mode 2026).
    pub fn is_held(&self) -> Result<bool, Error> {
        self.mode(2026)
    }

    pub fn wheel_to(&self) -> Result<WheelTo, Error> {
        use ffi::TerminalData as Data;
        // SAFETY: MOUSE_TRACKING is a `bool`, and ACTIVE_SCREEN a `GhosttyTerminalScreen`.
        let (mouse, screen) = unsafe {
            (
                self.terminal.get::<bool>(Data::MOUSE_TRACKING)?,
                (self.terminal).get::<ffi::TerminalScreen::Type>(Data::ACTIVE_SCREEN)?,
            )
        };
        Ok(match screen {
            _ if mouse => WheelTo::Mouse,
            // A program can switch the arrows off (mode 1007). Then there is nothing to move.
            ffi::TerminalScreen::ALTERNATE if self.mode(1007)? => WheelTo::Arrows,
            _ => WheelTo::Rows,
        })
    }

    /// The rows before those that it shows, how many it shows, and all of them.
    pub fn place(&self) -> Result<[u64; 3], Error> {
        // SAFETY: SCROLLBAR is this struct.
        let bar: ffi::TerminalScrollbar =
            unsafe { self.terminal.get(ffi::TerminalData::SCROLLBAR)? };
        Ok([bar.offset, bar.len, bar.total])
    }

    /// Shows older rows when `rows` is negative, and newer ones when not.
    pub fn scroll(&mut self, rows: isize) -> Result<(), Error> {
        self.show_rows(ffi::TerminalScrollViewport {
            tag: ffi::TerminalScrollViewportTag::DELTA,
            value: ffi::TerminalScrollViewportValue { delta: rows },
        })
    }

    /// Shows the newest rows, and from now on those that come.
    pub fn scroll_to_end(&mut self) -> Result<(), Error> {
        self.show_rows(ffi::TerminalScrollViewport {
            tag: ffi::TerminalScrollViewportTag::BOTTOM,
            value: ffi::TerminalScrollViewportValue::default(),
        })
    }

    fn show_rows(&mut self, which: ffi::TerminalScrollViewport) -> Result<(), Error> {
        // SAFETY: The terminal is valid, and `which` has the field that its tag names.
        check("ghostty_terminal_scroll_viewport", unsafe {
            ffi::ghostty_terminal_scroll_viewport(self.terminal.0, which)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Colors = Colors {
        text: [1; 3],
        background: [2; 3],
        palette: [[3; 3]; 256],
    };

    fn rows(view: &mut View, screen: &mut Screen) -> Vec<(u16, Vec<Cell>)> {
        let mut rows = Vec::new();
        view.update(screen).unwrap();
        view.changed(|y, cells| rows.push((y, cells.to_vec())))
            .unwrap();
        rows
    }

    #[test]
    fn only_rows_that_changed_come_again() {
        let (mut screen, mut view) = (Screen::new(4, 3).unwrap(), View::new().unwrap());
        assert_eq!(rows(&mut view, &mut screen).len(), 3);
        assert_eq!(rows(&mut view, &mut screen).len(), 0);
        screen.write(b"\x1b[2;1Hab");
        let changed = rows(&mut view, &mut screen);
        let (_, cells) = changed.iter().find(|(y, _)| *y == 1).unwrap();
        assert_eq!(cells.iter().map(|c| &*c.text).collect::<String>(), "ab");
        // The cursor left the first row, which can count as a change.
        assert!(changed.iter().all(|(y, _)| *y < 2));
    }

    #[test]
    fn colours_are_those_of_the_program_and_else_the_given_ones() {
        let (mut screen, mut view) = (Screen::new(4, 1).unwrap(), View::new().unwrap());
        screen.set_colors(&COLORS).unwrap();
        // One in the palette, one of its own, none, and an erased cell with a background.
        screen.write(b"\x1b[31ma\x1b[38;2;7;8;9mb\x1b[mc\x1b[44m\x1b[K");
        let cells = &rows(&mut view, &mut screen)[0].1;
        let colors: Vec<_> = cells.iter().map(|c| (c.color, c.background)).collect();
        let none = COLORS.background;
        assert_eq!(
            colors[..3],
            [([3; 3], none), ([7, 8, 9], none), ([1; 3], none)]
        );
        assert_eq!(colors[3].1, [3; 3]);
        // The program changes the palette.
        screen.write(b"\x1b]4;1;rgb:0a/0b/0c\x1b\\");
        let cells = &rows(&mut view, &mut screen)[0].1;
        assert_eq!(cells[0].color, [10, 11, 12]);
    }

    #[test]
    fn all_rows_come_again_when_the_default_colours_change() {
        let (mut screen, mut view) = (Screen::new(4, 2).unwrap(), View::new().unwrap());
        screen.set_colors(&COLORS).unwrap();
        // The cursor is on the second row, and the text on the first.
        screen.write(b"a\r\n");
        rows(&mut view, &mut screen);
        for (change, text, background) in [
            ("\x1b]10;rgb:07/08/09\x1b\\", [7, 8, 9], [2; 3]),
            ("\x1b]11;rgb:0d/0e/0f\x1b\\", [7, 8, 9], [13, 14, 15]),
            ("\x1b[?5h", [13, 14, 15], [7, 8, 9]),
        ] {
            screen.write(change.as_bytes());
            let rows = rows(&mut view, &mut screen);
            let (y, cells) = &rows[0];
            assert_eq!(
                (*y, cells[0].color, cells[0].background, view.background()),
                (0, text, background, background),
                "{change:?}"
            );
        }
    }

    #[test]
    fn the_cursor_is_on_the_row_that_shows_it() {
        let (mut screen, mut view) = (Screen::new(4, 3).unwrap(), View::new().unwrap());
        let mut row = |screen: &mut Screen| {
            view.update(screen).unwrap();
            view.cursor().unwrap().map(|cursor| cursor.row)
        };
        screen.write(b"1\r\n2\r\n3\r\n4\r\n5\x1b[2;1H");
        assert_eq!(row(&mut screen), Some(1));
        screen.scroll(-1).unwrap();
        assert_eq!(row(&mut screen), Some(2));
        screen.scroll(-1).unwrap();
        assert_eq!(row(&mut screen), None);
        screen.scroll_to_end().unwrap();
        assert_eq!(row(&mut screen), Some(1));
    }

    #[test]
    fn the_wheel_goes_where_the_program_wants_it() {
        let mut screen = Screen::new(4, 2).unwrap();
        assert_eq!(screen.wheel_to(), Ok(WheelTo::Rows));
        screen.write(b"\x1b[?1049h");
        assert_eq!(screen.wheel_to(), Ok(WheelTo::Arrows));
        screen.write(b"\x1b[?1000h");
        assert_eq!(screen.wheel_to(), Ok(WheelTo::Mouse));
    }
}
