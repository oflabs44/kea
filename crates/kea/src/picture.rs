//! `kea pane capture --picture`: the server draws the PNG, and `kea` writes it where it runs, as the one who calls.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_client::Command;
use serde_json::{Map, Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The file of the picture, when the command asks for one. An error: something is there that is no PNG, and it stays.
pub fn file(command: &Command, args: &Map<String, Value>) -> Result<Option<PathBuf>, String> {
    if command.name != "pane.capture" {
        return Ok(None);
    }
    let Some(file) = args.get("picture").and_then(Value::as_str) else {
        return Ok(None);
    };
    let file = PathBuf::from(file);
    may_replace(&file)?;
    Ok(Some(file))
}

fn may_replace(file: &Path) -> Result<(), String> {
    let shown = file.display();
    let there = match fs::metadata(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot write {shown}: {e}")),
        Ok(there) => there,
    };
    let mut begin = [0; PNG.len()];
    // Nothing else is opened: a pipe would keep this waiting.
    let is_png = there.is_file()
        && fs::File::open(file)
            .and_then(|mut open| open.read_exact(&mut begin))
            .is_ok()
        && begin == PNG;
    match is_png {
        true => Ok(()),
        false => Err(format!(
            "{shown} is there and is no PNG, so it stays. Give another file"
        )),
    }
}

/// Writes the `png` of the result, which then has the file in its place. Gives what to say to a person.
pub fn write(file: &Path, result: &mut Map<String, Value>) -> Result<String, String> {
    let sent = result.remove("png");
    let sent = sent.as_ref().and_then(Value::as_str);
    let bytes = sent.and_then(|png| BASE64_STANDARD.decode(png).ok());
    let Some(bytes) = bytes.filter(|bytes| bytes.starts_with(PNG)) else {
        return Err("the server sent no picture".to_owned());
    };
    // Something can be there now that was not before.
    may_replace(file)?;
    let shown = file.display().to_string();
    fs::write(file, &bytes).map_err(|e| format!("cannot write {shown}: {e}"))?;
    // The size is in the header of a PNG.
    let size = |at: usize| {
        let four = bytes.get(at..at + 4).and_then(|four| four.try_into().ok());
        four.map_or(0, u32::from_be_bytes)
    };
    let says = format!(
        "{shown}: {} x {} pixels, 2 for each point\n",
        size(16),
        size(20)
    );
    result.insert("file".to_owned(), json!(shown));
    Ok(says)
}
