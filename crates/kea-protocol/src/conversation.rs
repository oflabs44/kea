//! What a person and an agent said and did, in one form for each agent. It is lines of JSON: first a [`Head`], then an
//! [`Entry`] for each thing that happened, in order, and only of the branch that counts.
//!
//! Kea makes it from the agent's own file, and that one stays the truth. So a new version of this form needs no
//! conversion: it is made again.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::state::PaneId;
use crate::text::Text;

/// The version of this form. It grows when an old reader would understand something wrong. A new kind of entry, or a new
/// field that is safe to skip, does not change it.
pub const FORM: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub form: u32,
    /// Such as `claude`.
    pub agent: String,
    /// The agent's own ID of it.
    pub id: String,
    /// The conversation that this one began from.
    pub parent: Option<String>,
    /// Where it began.
    pub folder: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// The agent's own. `None`: Kea says this, and not the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// As the agent wrote it, such as `2026-12-29T10:02:11.000Z`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(flatten)]
    pub what: What,
}

/// A picture is said by its name, which is made of its content: the same picture has the same name everywhere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum What {
    /// The person wrote it, or an agent typed it for them: the file of the agent does not tell them apart.
    Person {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pictures: Vec<String>,
    },
    /// The agent read it as a message, and the person did not write it: another agent did, or work in the background
    /// ended, or a command printed it. So it never speaks for the person.
    Note {
        from: String,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pictures: Vec<String>,
    },
    Answer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        text: String,
    },
    /// Also a helper inside the agent, with its report as the output.
    Tool {
        name: String,
        input: Value,
        #[serde(flatten)]
        end: End,
        /// Files that it wrote or deleted, as far as the agent saw it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changed: Vec<Text>,
    },
    /// The agent asked the person.
    Question { asked: Vec<Asked> },
    /// What the agent goes on with in the place of all that is before it.
    Summary { text: String },
    /// Something is missing here: the file of the agent is damaged, or Kea cannot read this line.
    Gap,
    /// At the end: what the file has and this form does not, because Kea does not know it or has no place for it.
    Skipped { kind: String, count: u64 },
    /// From a newer Kea.
    #[serde(other)]
    Unknown,
}

/// How a tool ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum End {
    /// Not yet, or nobody saw it.
    Open,
    Done(Output),
    /// Also when it was not allowed to run.
    Failed(Output),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Output {
    pub output: String,
    /// There was more, and it is not in the files of the agent any more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    /// `None`: there is none yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// What the person wrote beside the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

/// A conversation that Kea saved, as a list has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// The agent's own ID of it.
    pub id: String,
    /// Such as `claude`.
    pub agent: String,
    /// What the person or the agent called it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Where it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Text>,
    /// When something new was saved last, in seconds since 1970.
    pub at: u64,
    /// The bytes that the agent wrote.
    pub bytes: u64,
    /// The bytes that it takes on the disk of Kea, packed.
    pub packed: u64,
    /// The pane whose agent has it now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PaneId>,
    /// Why the common form does not have all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lacks: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These lines are kept in files, and other programs read them. So they change only with [`FORM`].
    #[test]
    fn the_form_is_as_the_docs_have_it() {
        for line in [
            r#"{"id":"a1","at":"2026-12-29T10:02:11Z","is":"person","text":"It is wrong","pictures":["3f2a.png"]}"#,
            r#"{"id":"a2","is":"note","from":"kea","text":"The build is done"}"#,
            r#"{"id":"a3","is":"answer","model":"claude-opus-5-6","text":"I look."}"#,
            r#"{"id":"a4","is":"tool","name":"Bash","input":{"command":"bun test"},"end":"failed","output":"2 fail"}"#,
            r#"{"id":"a5","is":"tool","name":"Edit","input":{},"end":"done","output":"ok","cut":true,"changed":["/a"]}"#,
            r#"{"id":"a6","is":"tool","name":"Bash","input":{},"end":"open"}"#,
            r#"{"id":"a7","is":"question","asked":[{"text":"Which?","choices":[{"label":"A"}],"answer":"A"}]}"#,
            r#"{"id":"a8","is":"summary","text":"All"}"#,
            r#"{"is":"gap"}"#,
            r#"{"is":"skipped","kind":"line new","count":3}"#,
        ] {
            let entry: Entry = serde_json::from_str(line).unwrap();
            let again: Value = serde_json::to_value(&entry).unwrap();
            assert_eq!(again, serde_json::from_str::<Value>(line).unwrap());
        }
        let newer: Entry = serde_json::from_str(r#"{"id":"b","is":"dance","steps":3}"#).unwrap();
        assert_eq!(newer.what, What::Unknown);
    }
}
