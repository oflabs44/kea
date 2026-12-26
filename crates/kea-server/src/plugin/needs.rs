//! What a plugin reaches outside: the list in its `plugin.json`, and the program of one line of it. [`super::cage`]
//! opens the network. All else of the list is here, so that it is easy to take out (decision 14).

use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use kea_protocol::state::PaneId;
use kea_protocol::text::split;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::core::Core;
use crate::registry::Object;
use crate::{editor, environment, login, sys};

/// Of the output of a program, and of its errors.
const MOST_OUTPUT: usize = 1 << 20;
/// An error shows it in full.
const LONGEST_LINE: usize = 500;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Needs {
    pub network: bool,
    /// Whole command lines, as in the manifest.
    pub run: Vec<String>,
    /// The folder of its mod for Claude Code, in its own folder. A list of an older Kea does not have it.
    #[serde(default)]
    pub claude: Option<String>,
}

impl Needs {
    pub fn check(&self) -> Result<(), String> {
        for line in &self.run {
            if line.len() > LONGEST_LINE || line.contains(char::is_control) {
                let why = "a line of 'run' has at most 500 plain characters";
                return Err(why.to_owned());
            }
            let words = split(line).map_err(|why| format!("'run': {why}: {line:?}"))?;
            let is_name =
                |word: &String| !word.is_empty() && !word.contains('/') && blank(word).is_none();
            if !words.first().is_some_and(is_name) {
                let why = "begins with the name of a program, such as gh, and not with a path";
                return Err(format!("a line of 'run' {why}: {line:?}"));
            }
        }
        Ok(())
    }

    /// What `kept` does not have.
    pub fn beyond(&self, kept: &Needs) -> Needs {
        let new = self.run.iter().filter(|line| !kept.run.contains(line));
        Needs {
            network: self.network && !kept.network,
            run: new.cloned().collect(),
            claude: (self.claude.clone()).filter(|_| self.claude != kept.claude),
        }
    }

    /// For a person. Empty: nothing.
    pub fn words(&self) -> Vec<String> {
        let network = "use the network, also what listens only on this machine";
        let network = self.network.then(|| network.to_owned());
        let claude = self.claude.iter().map(|folder| {
            format!("change each Claude Code in a new pane, with its rights and outside the sandbox: {folder}")
        });
        let run = self.run.iter().map(|line| format!("run as you: {line}"));
        network.into_iter().chain(claude).chain(run).collect()
    }

    /// Whether the plugin `name` may offer this command of Kea to the person: one of its own, or a line of its list.
    /// Else a click would lend it the rights of the person.
    pub fn offers(&self, name: &str, command: &[String]) -> bool {
        // Kea would take the next notification for one of the person, with any action in it.
        if command.first().is_none_or(|word| is_notify(word)) {
            return false;
        }
        let is_line = |line: &String| {
            let line = split(line).unwrap_or_default();
            let fits = |(own, word): (&String, &String)| match blank(own) {
                Some(_) => is_value(word),
                None => own == word,
            };
            line.first().is_some_and(|program| program == "kea")
                && line.len() == command.len() + 1
                && line[1..].iter().zip(command).all(fits)
        };
        command[0].split('.').next() == Some(name) || self.run.iter().any(is_line)
    }

    /// Runs a line for a plugin, outside the sandbox. The program and its group end when this is dropped, and also
    /// when somebody kills the server.
    pub async fn run(
        &self,
        core: &Core,
        name: &str,
        line: &str,
        values: &Object,
        from: Option<PaneId>,
    ) -> Result<Value, String> {
        if !self.run.iter().any(|own| own == line) {
            let line = Value::from(line);
            return Err(match self.run.is_empty() {
                true => format!("this needs a line in plugin.json: \"run\": [{line}]"),
                false => format!("this needs one more line in \"run\" of plugin.json: {line}"),
            });
        }
        let words = filled(line, values)?;
        // Another server does not know that a plugin asks.
        let is_far =
            |word: &String| ["--on", "--profile"].contains(&word.split('=').next().unwrap());
        if words[0] == "kea" && words.iter().any(|word| is_notify(word)) && words.iter().any(is_far)
        {
            return Err("a plugin notifies only through the Kea that runs it".to_owned());
        }
        let (login, _) = core.login.get().await;
        let pane = from.and_then(|id| {
            core.look(|model| {
                let (pane, worker) = model.look(id).ok()?;
                let env = environment::for_pane(&login, &core.starter, id, worker?, None);
                Some((env, PathBuf::from(OsString::from(pane.folder.clone()))))
            })
        });
        let (env, folder) = pane.unwrap_or_else(|| {
            let env = environment::for_program(&login, &core.starter);
            (env, core.home.clone())
        });
        // With a `.` on the PATH, it could be a file of a project.
        let program = editor::on_path(&env, &words[0]).filter(|found| found.is_absolute());
        let program = program
            .ok_or_else(|| format!("no '{}' is on the PATH of your login shell", words[0]))?;

        let mut command = Command::new("/bin/sh");
        command.args(["-c", login::WATCHED]).arg(program);
        command.args(&words[1..]).env_clear();
        let env = env.0.into_iter();
        command.envs(env.map(|(name, value)| (OsString::from(name), OsString::from(value))));
        command.current_dir(if folder.is_dir() { &folder } else { &core.home });
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        sys::lead_a_session(&mut command);
        let mut child = (tokio::process::Command::from(command).spawn())
            .map_err(|e| format!("cannot run '{}': {e}", words[0]))?;
        if let Some(id) = child.id() {
            core.plugins.runs_program(id, name);
        }
        let watch = child.stdin.take();
        let output = read(child.stdout.take().expect("it is a pipe"));
        let errors = read(child.stderr.take().expect("it is a pipe"));
        let ends = async {
            let status = child.wait().await;
            // Ends what it left behind, which can hold the pipes open.
            drop(watch);
            status
        };
        let (status, output, errors) = tokio::join!(ends, output, errors);
        let status = status.map_err(|e| e.to_string())?;
        // As a shell says it.
        let code = status.code().or(status.signal().map(|signal| 128 + signal));
        Ok(json!({ "output": output?, "errors": errors?, "code": code }))
    }
}

/// `notify` and `notify.send`.
fn is_notify(word: &str) -> bool {
    word.split('.').next() == Some("notify")
}

/// The name in a word such as `{repo}`.
fn blank(word: &str) -> Option<&str> {
    let name = word.strip_prefix('{')?.strip_suffix('}')?;
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (!name.is_empty() && name.chars().all(is_name)).then_some(name)
}

fn is_value(word: &str) -> bool {
    !word.is_empty() && !word.starts_with('-')
}

/// The words of a line, with the values of the plugin. Each value stays one argument, and never becomes an option.
fn filled(line: &str, values: &Object) -> Result<Vec<String>, String> {
    let fill = |word: String| {
        let Some(name) = blank(&word) else {
            return Ok(word);
        };
        let value = match values.get(name) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            _ => return Err(format!("'run' needs a text or a number for {word}")),
        };
        match is_value(&value) {
            true => Ok(value),
            false => Err(format!("the value for {word} is empty or begins with '-'")),
        }
    };
    split(line)?.into_iter().map(fill).collect()
}

/// What is too long closes the pipe, which ends most programs.
async fn read(from: impl AsyncRead + Unpin) -> Result<String, String> {
    let mut text = Vec::new();
    let mut from = from.take(MOST_OUTPUT as u64 + 1);
    let read = from.read_to_end(&mut text).await;
    read.map_err(|e| e.to_string())?;
    match text.len() > MOST_OUTPUT {
        true => Err("the program printed more than 1 MB".to_owned()),
        false => Ok(String::from_utf8_lossy(&text).into_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_one_argument_and_no_option() {
        let line = r#"gh pr list --repo {repo} --jq '.[] | {a: .b}'"#;
        let fill = |value: Value| filled(line, &Object::from_iter([("repo".to_owned(), value)]));
        let words = fill(json!("a b; c")).unwrap();
        assert_eq!(words[4..], ["a b; c", "--jq", ".[] | {a: .b}"]);
        assert_eq!(fill(json!(5)).unwrap()[4], "5");
        for bad in [
            json!(""),
            json!("--web"),
            json!(-1),
            json!(["x"]),
            json!(null),
        ] {
            assert!(fill(bad).is_err());
        }
        assert!(filled(line, &Object::new()).unwrap_err().contains("{repo}"));
    }
}
