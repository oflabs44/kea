//! `kea conversation show`: the parts of a conversation one after the other, so that a large one is never in memory.

use std::io::{self, ErrorKind, Write};

use kea_client::conversation::{Asked, End, Entry, FORM, Head, Output, What};
use kea_client::{Connection, Error};
use serde_json::{Map, Value};

use crate::cli::{clean, folder};

/// Prints it as it comes. `json`: the lines of the form, as they are. The inner error is of the output.
pub async fn show(
    connection: &Connection,
    mut args: Map<String, Value>,
    json: bool,
) -> Result<io::Result<()>, Error> {
    let mut out = io::stdout().lock();
    // The start of a line whose end comes with the next part.
    let mut begun = String::new();
    loop {
        let mut called = (connection.call("conversation.show".to_owned(), args.clone())).await?;
        for notice in &called.notices {
            let _ = writeln!(io::stderr(), "kea: {}", clean(notice));
        }
        let text = called.result.remove("text");
        let text = text.as_ref().and_then(Value::as_str).unwrap_or_default();
        let written = match json {
            true => out.write_all(text.as_bytes()),
            false => {
                begun += text;
                let whole = begun.rfind('\n').map_or(0, |end| end + 1);
                let lines: String = begun[..whole].lines().map(for_a_person).collect();
                begun.drain(..whole);
                out.write_all(lines.as_bytes())
            }
        };
        match written.and_then(|()| out.flush()) {
            Ok(()) => {}
            // As in `kea conversation show 7 | head`.
            Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(Ok(())),
            Err(e) => return Ok(Err(e)),
        }
        match called.result.remove("next") {
            Some(next) => args.insert("after".to_owned(), next),
            None => return Ok(Ok(())),
        };
    }
}

/// A line of code or output can have tabs, which move the cursor and do no harm.
fn safe(line: &str) -> String {
    line.split('\t').map(clean).collect::<Vec<_>>().join("\t")
}

fn for_a_person(line: &str) -> String {
    if let Ok(entry) = serde_json::from_str::<Entry>(line) {
        return entry_for_a_person(entry);
    }
    match serde_json::from_str::<Head>(line) {
        Ok(head) => {
            let mut text = format!(
                "conversation: {} of {}\n",
                clean(&head.id),
                clean(&head.agent)
            );
            if let Some(parent) = head.parent {
                text += &format!("began from: {}\n", clean(&parent));
            }
            if let Some(path) = head.folder {
                text += &format!("folder: {}\n", folder(path));
            }
            if head.form > FORM {
                text += "a newer Kea made this, so something can be missing here: update Kea\n";
            }
            text
        }
        Err(_) => "\n(something that this Kea does not know: update it)\n".to_owned(),
    }
}

fn entry_for_a_person(entry: Entry) -> String {
    let at = entry.at.as_deref().map(|at| format!("  {}", clean(at)));
    let at = at.unwrap_or_default();
    let indented = |text: &str| -> String {
        let lines = text.trim_end().lines();
        lines.map(|line| format!("  {}\n", safe(line))).collect()
    };
    let named = |names: &[String]| -> String {
        let names = names.iter();
        names
            .map(|name| format!("  picture: {}\n", clean(name)))
            .collect()
    };
    let text = match entry.what {
        What::Person { text, pictures } => {
            format!("person{at}\n{}{}", indented(&text), named(&pictures))
        }
        What::Note {
            from,
            text,
            pictures,
        } => format!(
            "note from {}{at}\n{}{}",
            clean(&from),
            indented(&text),
            named(&pictures)
        ),
        What::Answer { model, text } => {
            let model = model.map_or(String::new(), |model| format!(" {}", clean(&model)));
            format!("answer{model}{at}\n{}", indented(&text))
        }
        What::Tool {
            name,
            input,
            end,
            changed,
        } => {
            let (word, output) = match end {
                End::Open => ("has not ended", Output::default()),
                End::Done(output) => ("done", output),
                End::Failed(output) => ("failed", output),
            };
            let mut text = format!("tool {}, {word}{at}\n", clean(&name));
            if let Value::String(input) = &input {
                text += &indented(input);
            }
            for (name, value) in input.as_object().into_iter().flatten() {
                let value = match value {
                    Value::String(value) => value.clone(),
                    value => value.to_string(),
                };
                let lines: Vec<_> = value.trim_end().lines().map(safe).collect();
                text += &format!("  {}: {}\n", clean(name), lines.join("\n    "));
            }
            if !output.output.is_empty() {
                text += "  output:\n";
                // Deeper than the rest, so that no line of it looks like one of these.
                for line in output.output.trim_end().lines() {
                    text += &format!("    {}\n", safe(line));
                }
            }
            if output.cut {
                text += "  (the rest of this output is gone)\n";
            }
            text += &named(&output.pictures);
            for file in changed {
                text += &format!("  changed: {}\n", folder(file));
            }
            text
        }
        What::Question { asked } => {
            let all: String = asked.into_iter().map(asked_for_a_person).collect();
            format!("question{at}\n{all}")
        }
        What::Summary { text } => format!("summary of all before{at}\n{}", indented(&text)),
        What::Gap => "(something is missing here: the file of the agent is damaged)\n".to_owned(),
        What::Skipped { kind, count } => format!("not shown: {count} of '{}'\n", clean(&kind)),
        What::Unknown => "(something that this Kea does not know: update it)\n".to_owned(),
    };
    format!("\n{text}")
}

fn asked_for_a_person(asked: Asked) -> String {
    let mut text = format!("  {}\n", clean(&asked.text));
    for choice in asked.choices {
        let about = choice.about.map(|about| format!(": {}", clean(&about)));
        text += &format!(
            "  - {}{}\n",
            clean(&choice.label),
            about.unwrap_or_default()
        );
    }
    let answer = asked.answer.map(|answer| clean(&answer));
    text += &format!("  answer: {}\n", answer.as_deref().unwrap_or("none yet"));
    if let Some(note) = asked.note {
        text += &format!("  note: {}\n", clean(&note));
    }
    text
}
