//! The picture of an editor pane as JSON, for a person or an agent who has no window: what
//! `pane.capture` gives with `layers`. It is read from the same bytes that a client gets.

use kea_nvim::Value;
use kea_nvim::card::Part;
use kea_nvim::screen::{Grid, KeysGoTo, Over, Screen, WHOLE};
use serde_json::{Map, Value as Json, json};

pub fn read(screen: &Screen) -> Json {
    let pane = screen.pane();
    let mut used = Vec::new();
    let mut layers = Vec::new();
    if let Some((id, grid)) = pane.grid.and_then(|id| Some((id, screen.grid(id)?))) {
        let mut layer = layer("pane", id, grid, &mut used);
        layer.insert("viewport".to_owned(), viewport(screen, id));
        layers.push(layer);
    }
    for (id, float) in screen.floats() {
        let (Some(grid), Some(placed)) = (screen.grid(id), screen.placed(id)) else {
            continue;
        };
        let mut layer = layer("float", id, grid, &mut used);
        let place = json!({
            "over": match placed.over {
                Over::Area => "area",
                Over::Window(_) => "pane",
            },
            "row": placed.row,
            "col": placed.col,
            "zindex": float.zindex,
            "mouse": float.mouse,
            "anchor": float.anchor,
            "on_grid": float.to,
        });
        layer.extend(place.as_object().cloned().unwrap_or_default());
        layers.push(layer);
    }
    if let Some(messages) = screen.message_rows()
        && let Some(grid) = screen.grid(messages.grid)
    {
        let mut layer = layer("messages", messages.grid, grid, &mut used);
        // The rest is below the last row of the screen.
        let shown = area_rows(screen).saturating_sub(messages.row);
        for name in ["screen", "marks"] {
            if let Some(Json::Array(rows)) = layer.get_mut(name) {
                rows.truncate(shown);
            }
        }
        layer.insert("rows".to_owned(), shown.into());
        layer.insert("over".to_owned(), "area".into());
        layer.insert("row".to_owned(), messages.row.into());
        layers.push(layer);
    }
    if let Some(card) = screen.card() {
        let text = card.parts.iter().map(Part::plain);
        let text = text.collect::<Vec<_>>().join("\n\n");
        let rows: Vec<_> = text.lines().map(kea_term::harmless).collect();
        layers.push(Map::from_iter([
            ("kind".to_owned(), "card".into()),
            ("screen".to_owned(), rows.into()),
            ("over".to_owned(), "pane".into()),
            ("row".to_owned(), card.rows.0.into()),
            ("col".to_owned(), card.cols.0.into()),
        ]));
    }
    if let Some(menu) = screen.menu() {
        let rows = menu.rows.iter().map(|row| {
            let row = format!("{} {} {}", row.text, row.kind, row.from);
            kea_term::harmless(row.trim_end())
        });
        layers.push(Map::from_iter([
            ("kind".to_owned(), "menu".into()),
            ("screen".to_owned(), rows.collect::<Vec<_>>().into()),
            // Of `screen`.
            (
                "chosen".to_owned(),
                menu.chosen.map(|at| at - menu.before).into(),
            ),
            ("over".to_owned(), "pane".into()),
            ("row".to_owned(), menu.row.into()),
            ("col".to_owned(), menu.col.into()),
        ]));
    }
    let hints = screen.hints();
    if !hints.is_empty() {
        let rows = hints
            .iter()
            .map(|hint| format!("{}  {}", hint.keys, hint.says));
        layers.push(Map::from_iter([
            ("kind".to_owned(), "hints".into()),
            ("screen".to_owned(), rows.collect::<Vec<_>>().into()),
        ]));
    }
    let cursor = screen.cursor();
    let form = screen.cursor_form();
    let form = |name| form.and_then(|form| kea_nvim::field(form, name));
    let keys = match screen.keys_go_to() {
        KeysGoTo::Pane => "pane",
        KeysGoTo::Float(_) => "float",
        KeysGoTo::CommandLine => "command_line",
        KeysGoTo::Elsewhere => "elsewhere",
    };
    let area = screen.grid(WHOLE);
    used.sort_unstable();
    used.dedup();
    let highlights: Map<String, Json> = (used.iter())
        .filter_map(|id| {
            let (look, meaning) = screen.highlight(*id)?;
            let meaning = json!({ "look": plain(look), "meaning": plain(meaning) });
            Some((id.to_string(), meaning))
        })
        .collect();
    json!({
        "keys_go_to": keys,
        "waits": pane.waits,
        "busy": screen.is_busy(),
        "mode": screen.mode(),
        "command_line": screen.command_line().map(|line| line.whole()),
        "cursor": {
            "grid": cursor.grid,
            "row": cursor.row,
            "col": cursor.col,
            "shape": form("cursor_shape").map(plain),
            "percent": form("cell_percentage").map(plain),
        },
        "area": area.map(|area| json!({ "cols": area.cols(), "rows": area.rows().len() })),
        "colors": screen.default_colors(),
        "layers": layers,
        "highlights": highlights,
    })
}

fn area_rows(screen: &Screen) -> usize {
    screen.grid(WHOLE).map_or(0, |whole| whole.rows().len())
}

/// A grid with its rows, and which cells of each row have which highlight: `[from, to, highlight]`.
fn layer(kind: &str, id: u64, grid: &Grid, used: &mut Vec<u64>) -> Map<String, Json> {
    let mut marks = Vec::new();
    for row in grid.rows() {
        let mut col = 0;
        let mut of_row = Vec::new();
        for same in row.chunk_by(|a, b| a.highlight == b.highlight) {
            let (from, highlight) = (col, same[0].highlight);
            col += same.len();
            if highlight != 0 {
                used.push(highlight);
                of_row.push(json!([from, col, highlight]));
            }
        }
        marks.push(Json::Array(of_row));
    }
    let rows = grid.text();
    let rows = rows.iter().map(|row| kea_term::harmless(row).into());
    Map::from_iter([
        ("kind".to_owned(), kind.into()),
        ("grid".to_owned(), id.into()),
        ("cols".to_owned(), grid.cols().into()),
        ("rows".to_owned(), grid.rows().len().into()),
        ("screen".to_owned(), Json::Array(rows.collect())),
        ("marks".to_owned(), Json::Array(marks)),
    ])
}

/// The lines of the file that are in the grid, from 0, and how many it has.
fn viewport(screen: &Screen, id: u64) -> Json {
    let args = screen.viewport(id).unwrap_or_default();
    let number = |i: usize| args.get(i).and_then(Value::as_u64);
    json!({ "first": number(2), "end": number(3), "lines": number(6) })
}

fn plain(value: &Value) -> Json {
    match value {
        Value::Nil => Json::Null,
        Value::Boolean(value) => (*value).into(),
        Value::Integer(n) => n.as_i64().map_or(Json::Null, Json::from),
        Value::F32(n) => (*n).into(),
        Value::F64(n) => (*n).into(),
        Value::String(text) => kea_term::harmless(text.as_str().unwrap_or_default()).into(),
        Value::Array(all) => all.iter().map(plain).collect(),
        Value::Map(fields) => {
            let fields = fields.iter();
            let fields = fields
                .map(|(name, value)| (name.as_str().unwrap_or_default().to_owned(), plain(value)));
            Json::Object(fields.collect())
        }
        Value::Binary(_) | Value::Ext(..) => Json::Null,
    }
}
