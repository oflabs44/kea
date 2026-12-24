//! What Neovim draws, as grids: `:help ui-linegrid` and `:help ui-multigrid`. Adapted from Kea v1
//! (`src/cells.rs`, see `NOTICE.md`), without colours and panes.

use std::collections::BTreeMap;

use rmpv::Value;

/// The most columns and rows of a grid, as for a pane. A plugin can ask for a window of any size,
/// and what is beyond this has no cells: they would take all the memory of the server.
const MOST: (usize, usize) = (1000, 500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// Empty for the right half of a wide character.
    pub text: String,
    /// The ID of its highlight. 0: none.
    pub highlight: u64,
}

impl Cell {
    fn blank() -> Cell {
        Cell {
            text: " ".to_owned(),
            highlight: 0,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Grid {
    cols: usize,
    cells: Vec<Vec<Cell>>,
}

/// Where the grid of the messages is on the whole screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Messages {
    grid: u64,
    row: usize,
}

/// The place of the cursor.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub grid: u64,
    pub row: usize,
    pub col: usize,
}

/// Every grid of one Neovim, changed by its `redraw` events. Grid 1 is the whole screen. Each
/// window has one of its own, and so have the messages.
#[derive(Default)]
pub struct Screen {
    grids: BTreeMap<u64, Grid>,
    /// The window of each grid that has one, also of one that is not drawn now.
    windows: BTreeMap<u64, u64>,
    messages: Option<Messages>,
    cursor: Cursor,
    /// Such as `normal`, `insert`, or `cmdline_normal`.
    mode: String,
}

impl Screen {
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    /// The grid of a window. Neovim can say it before it draws there.
    pub fn id_of(&self, window: u64) -> Option<u64> {
        let (id, _) = self.windows.iter().find(|(_, win)| **win == window)?;
        Some(*id)
    }

    pub fn grid_of(&self, window: u64) -> Option<(u64, &Grid)> {
        let id = self.id_of(window)?;
        self.grids.get(&id).map(|grid| (id, grid))
    }

    /// What the messages say, such as a question. Without the empty rows.
    pub fn messages(&self) -> Vec<String> {
        let Some(messages) = self.messages else {
            return Vec::new();
        };
        let height = self.grids.get(&1).map_or(0, |whole| whole.cells.len());
        let Some(grid) = self.grids.get(&messages.grid) else {
            return Vec::new();
        };
        let shown = height.saturating_sub(messages.row);
        let mut rows = grid.text();
        rows.truncate(shown);
        rows.retain(|row| !row.is_empty());
        rows
    }

    /// Takes over the events of one `redraw`. `true`: with them the picture is whole (`flush`).
    pub fn redraw(&mut self, events: &[Value]) -> bool {
        let mut whole = false;
        for event in events {
            let Some([name, calls @ ..]) = event.as_array().map(Vec::as_slice) else {
                continue;
            };
            let name = name.as_str().unwrap_or_default();
            for call in calls {
                self.event(name, call.as_array().map(Vec::as_slice).unwrap_or_default());
            }
            whole = name == "flush";
        }
        whole
    }

    fn event(&mut self, name: &str, args: &[Value]) {
        let int = |i: usize| args.get(i).and_then(Value::as_i64).unwrap_or(0);
        let index = |i: usize| usize::try_from(int(i)).unwrap_or(0);
        let id = int(0).unsigned_abs();
        match name {
            "mode_change" => {
                self.mode = args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
            }
            "grid_cursor_goto" => {
                self.cursor = Cursor {
                    grid: id,
                    row: index(1),
                    col: index(2),
                };
            }
            "grid_resize" => {
                let grid = self.grids.entry(id).or_default();
                grid.resize(index(1).min(MOST.0), index(2).min(MOST.1));
            }
            "grid_line" => {
                let cells = args.get(3).and_then(Value::as_array).map(Vec::as_slice);
                if let Some(grid) = self.grids.get_mut(&id) {
                    grid.line(index(1), index(2), cells.unwrap_or_default());
                }
            }
            "grid_clear" => {
                if let Some(grid) = self.grids.get_mut(&id) {
                    grid.cells
                        .iter_mut()
                        .for_each(|row| row.fill(Cell::blank()));
                }
            }
            "grid_scroll" => {
                let [top, bot, left, right] = [1, 2, 3, 4].map(index);
                if let Some(grid) = self.grids.get_mut(&id) {
                    grid.scroll(top, bot, left, right, int(5));
                }
            }
            "grid_destroy" => {
                self.grids.remove(&id);
                self.windows.remove(&id);
            }
            // `[grid, win, …]`. `win_hide` keeps the window, which is only not drawn now.
            "win_pos" | "win_float_pos" | "win_external_pos" => {
                self.windows.insert(id, handle(args.get(1)));
            }
            "win_close" => {
                self.windows.remove(&id);
            }
            // `[grid, row, scrolled, …]`
            "msg_set_pos" => {
                self.messages = Some(Messages {
                    grid: id,
                    row: index(1),
                });
            }
            _ => {}
        }
    }
}

impl Grid {
    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> &[Vec<Cell>] {
        &self.cells
    }

    /// Its rows, without the spaces at their ends.
    pub fn text(&self) -> Vec<String> {
        let row = |cells: &Vec<Cell>| {
            let text: String = cells.iter().map(|cell| cell.text.as_str()).collect();
            text.trim_end().to_owned()
        };
        self.cells.iter().map(row).collect()
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.cells.resize_with(rows, Vec::new);
        for row in &mut self.cells {
            row.resize_with(cols, Cell::blank);
        }
    }

    /// `cells` are `[text, highlight?, repeat?]`, written from `col` on. One without a highlight
    /// has the one of the cell before it.
    fn line(&mut self, row: usize, col: usize, cells: &[Value]) {
        let Some(row) = self.cells.get_mut(row) else {
            return;
        };
        let mut col = col;
        let mut highlight = 0;
        for cell in cells {
            let cell = cell.as_array().map(Vec::as_slice).unwrap_or_default();
            let text = cell.first().and_then(Value::as_str).unwrap_or_default();
            highlight = cell.get(1).and_then(Value::as_u64).unwrap_or(highlight);
            let repeat = cell.get(2).and_then(Value::as_u64).unwrap_or(1);
            let repeat = usize::try_from(repeat).unwrap_or(usize::MAX);
            let end = col.saturating_add(repeat).min(row.len());
            for cell in row.get_mut(col..end).unwrap_or_default() {
                text.clone_into(&mut cell.text);
                cell.highlight = highlight;
            }
            col = end;
        }
    }

    /// Moves the region `top..bot` × `left..right` up by `rows` (down when negative). The rows it
    /// leaves keep their old cells; Neovim draws them again with `grid_line`.
    fn scroll(&mut self, top: usize, bot: usize, left: usize, right: usize, rows: i64) {
        let bot = bot.min(self.cells.len());
        let right = right.min(self.cols);
        let n = usize::try_from(rows.unsigned_abs()).unwrap_or(usize::MAX);
        if top >= bot || left >= right || n == 0 || n >= bot - top {
            return;
        }
        let mut copy = |to: usize, from: usize| {
            let moved = self.cells[from][left..right].to_vec();
            self.cells[to][left..right].clone_from_slice(&moved);
        };
        if rows > 0 {
            (top..bot - n).for_each(|to| copy(to, to + n));
        } else {
            (top + n..bot).rev().for_each(|to| copy(to, to - n));
        }
    }
}

/// The number of a window, which Neovim sends as an extension value with a MessagePack number in
/// it. 0 when it is not one.
pub fn handle(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Ext(_, data)) => (rmpv::decode::read_value(&mut data.as_slice()).ok())
            .and_then(|number| number.as_u64())
            .unwrap_or(0),
        Some(value) => value.as_u64().unwrap_or(0),
        None => 0,
    }
}
