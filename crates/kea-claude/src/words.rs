//! What Kea says, in the words of Claude Code.

use std::ffi::OsString;

use kea_protocol::state::{
    Diagnosis, Diagnostic, EditorView, Holds, Seen, Selected, SelectedText, Severity, Spot, Truth,
};
use kea_protocol::text::Text;
use serde_json::{Value, json};

use crate::label::Label;

const FILE: &str = "file://";
/// So many files without a known list are named.
const NAMED: usize = 20;

pub fn notice(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// The path of a `file://` address. Claude Code writes the path as it is, also with a `%` or a space.
pub fn path(uri: &str) -> Option<Text> {
    let path = uri.strip_prefix(FILE)?;
    (path.starts_with('/') && !path.contains('\0')).then(|| Text::Utf8(path.to_owned()))
}

/// `view` is asked for only when something is selected.
pub fn shown(seen: Option<&Seen>, view: Option<EditorView>, label: Label) -> Value {
    if let Some(EditorView {
        holds: Holds::File {
            file: Text::Utf8(file),
        },
        selection: Some(selected),
        ..
    }) = view
    {
        return selection(&file, selected);
    }
    // Without a selection, Claude Code takes only the file from this. An empty one is none.
    let file = match (label, seen.map(|seen| &seen.file)) {
        (Label::Claude, Some(Text::Utf8(file))) => file,
        (Label::Plugin, _) | (Label::Claude, Some(Text::Bytes(_)) | None) => "",
    };
    let start = json!({ "line": 0, "character": 0 });
    json!({ "text": "", "filePath": file, "selection": { "start": start, "end": start, "isEmpty": true } })
}

fn selection(file: &str, selected: SelectedText) -> Value {
    let SelectedText { range, text, cut } = selected;
    let (first, last) = (range.start, range.end);
    let (start, end) = match range.kind {
        // The end is the place after the last character, and lines and characters count from 0.
        Selected::Chars => (place(first), place(after(last))),
        // Whole lines end where the next one begins. Two corners say only which lines.
        Selected::Lines | Selected::Block => (
            json!({ "line": first.line.min(last.line) - 1, "character": 0 }),
            json!({ "line": first.line.max(last.line), "character": 0 }),
        ),
    };
    let text = match cut {
        true => format!("{text}\n[Kea cut the text here. The selection goes on]"),
        false => text,
    };
    json!({ "text": text, "filePath": file, "selection": { "start": start, "end": end, "isEmpty": false } })
}

fn after(spot: Spot) -> Spot {
    Spot {
        column: spot.column + 1,
        ..spot
    }
}

fn place(spot: Spot) -> Value {
    json!({ "line": spot.line.saturating_sub(1), "character": spot.column.saturating_sub(1) })
}

/// The list for each file that has a known one, also an empty one: Claude Code compares it with the list of before.
/// A file whose list says nothing is only named, or an empty list would look as if all is well.
pub fn diagnosis(diagnosis: Diagnosis, notices: Vec<String>) -> Value {
    let is_known = |truth: Truth| !matches!(truth, Truth::NotKnown { .. });
    let mut lists: Vec<(&Text, Vec<Value>)> = (diagnosis.files.iter())
        .filter(|file| is_known(file.truth))
        .map(|file| (&file.file, Vec::new()))
        .collect();
    let unknown: Vec<_> = (diagnosis.files.iter())
        .filter_map(|file| match file.truth {
            Truth::NotKnown { why } => Some((&file.file, why)),
            Truth::Fresh | Truth::Settled => None,
        })
        .collect();
    for one in &diagnosis.list {
        if unknown.iter().any(|(file, _)| **file == one.file) {
            continue;
        }
        let said = diagnostic(one);
        match lists.iter_mut().find(|(file, _)| **file == one.file) {
            Some((_, list)) => list.push(said),
            // A server told by itself of a file that is not open.
            None => lists.push((&one.file, vec![said])),
        }
    }
    let name = |file: &Text| OsString::from(file.clone()).display().to_string();
    let mut beside = Vec::new();
    if (diagnosis.files.iter()).any(|file| file.truth == Truth::Settled) {
        beside.push("settled: likely, and not sure. Run the check of the project too".to_owned());
    }
    beside.extend(unknown.iter().take(NAMED).map(|(file, why)| {
        let why = serde_json::to_value(why).unwrap_or_default();
        let why = why.as_str().unwrap_or("unknown").replace('_', " ");
        format!("not known: {}: {why}", name(file))
    }));
    if unknown.len() > NAMED {
        beside.push(format!("not known: {} more files", unknown.len() - NAMED));
    }
    beside.extend(notices);
    if lists.is_empty() {
        return failure(&beside.join("\n"));
    }
    let lists = lists.into_iter();
    let lists: Vec<_> = lists
        .map(|(file, list)| json!({ "uri": format!("{FILE}{}", name(file)), "diagnostics": list }))
        .collect();
    // Claude Code reads the first text as JSON, and its model sees both.
    let mut texts = vec![text(&json!(lists).to_string())];
    if !beside.is_empty() {
        texts.push(text(&beside.join("\n")));
    }
    json!({ "content": texts })
}

fn diagnostic(one: &Diagnostic) -> Value {
    let severity = match one.severity {
        Severity::Error => "Error",
        Severity::Warning => "Warning",
        Severity::Info => "Info",
        Severity::Hint => "Hint",
    };
    json!({
        "message": one.text,
        "severity": severity,
        "range": { "start": place(one.start), "end": place(one.end) },
        "source": one.source,
        "code": one.code,
    })
}

pub fn failure(why: &str) -> Value {
    json!({ "content": [text(why)], "isError": true })
}

fn text(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}
