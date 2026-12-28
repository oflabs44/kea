//! `kea guide resumes`: says for the Claude Code whose hook runs this how it goes on after a restart, by the Program
//! Resume Protocol (OSC 7577). Codex and Pi say it themselves.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// What Claude Code must be told again. Its model can be another one than that of the settings.
const WITH_VALUE: [&str; 4] = ["--model", "--effort", "--permission-mode", "--agent"];
const ALONE: [&str; 2] = [
    "--dangerously-skip-permissions",
    "--allow-dangerously-skip-permissions",
];

const CONVERSATION: [&str; 5] = ["--resume", "-r", "--continue", "-c", "--session-id"];

/// Nobody reads an error of it, and Claude Code works as well without. So it only does nothing.
pub fn report() {
    let mut event = String::new();
    if let Ok(token) = std::env::var("OSC7577_TOKEN")
        && io::stdin().read_to_string(&mut event).is_ok()
        && let Ok(event) = serde_json::from_str(&event)
        && let Some((process, terminal, words)) = claude()
        && let Some(command) = command(&event, &words)
    {
        let folder = std::env::var("CLAUDE_PROJECT_DIR").ok();
        let folder = folder.as_deref().or(event["cwd"].as_str());
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let body = body(
            process,
            now.map_or(0, |now| now.as_secs()),
            &command,
            folder,
        );
        let mac = Sha256::digest(format!("{body}:{token}"));
        let mac: String = mac.iter().map(|byte| format!("{byte:02x}")).collect();
        // In one write, so that nothing of Claude Code comes between.
        let report = format!("\x1b]7577;{body}:mac={mac}\x1b\\");
        let terminal = OpenOptions::new().write(true).open(terminal);
        let _ = terminal.and_then(|mut terminal| terminal.write_all(report.as_bytes()));
    }
}

/// A hook has no terminal. The nearest process above it that has one is Claude Code: its number, its terminal, and what
/// it was started with.
fn claude() -> Option<(u32, String, Vec<String>)> {
    let mut process = std::os::unix::process::parent_id();
    while process > 1 {
        let mut ps = Command::new("ps");
        ps.args(["-ww", "-o", "ppid=", "-o", "tty=", "-o", "args=", "-p"]);
        let said = ps.arg(process.to_string()).output().ok()?.stdout;
        let said = String::from_utf8_lossy(&said);
        let mut words = said.split_whitespace().map(str::to_owned);
        let (parent, terminal) = (words.next()?.parse().ok()?, words.next()?);
        if terminal.starts_with(|c: char| c.is_ascii_alphabetic()) {
            let terminal = Path::new("/dev").join(terminal);
            return Some((
                process,
                terminal.to_str()?.to_owned(),
                words.skip(1).collect(),
            ));
        }
        process = parent;
    }
    None
}

/// `None`: the hook does not say which conversation it is, or not all of it can come back.
fn command(event: &Value, words: &[String]) -> Option<Vec<String>> {
    let mut command = vec!["claude".to_owned()];
    command.extend(kept(words)?);
    // Without a message there is no conversation to go on with yet.
    let is_new = event["hook_event_name"] == "SessionStart"
        && matches!(event["source"].as_str(), Some("startup" | "clear"));
    if !is_new {
        command.extend([
            "--resume".to_owned(),
            event["session_id"].as_str()?.to_owned(),
        ]);
    }
    Some(command)
}

/// The options to say again. The first word that is none ends them: from there on it is the first message, which must not
/// be said again. `None`: there is an option that this does not know. It can be one that forbids something, so without it
/// Claude Code must not come back.
fn kept(words: &[String]) -> Option<Vec<String>> {
    let mut kept = Vec::new();
    let mut words = words.iter().peekable();
    while let Some(option) = words.next_if(|word| word.starts_with('-') && *word != "--") {
        let (name, has_value) = match option.split_once('=') {
            Some((name, _)) => (name, true),
            None => (option.as_str(), false),
        };
        if ALONE.contains(&name) {
            kept.push(option.clone());
        } else if WITH_VALUE.contains(&name) {
            kept.push(option.clone());
            if !has_value {
                kept.push(words.next()?.clone());
            }
        } else if CONVERSATION.contains(&name) {
            // The hook says which one it is now.
            words.next_if(|word| !has_value && !word.starts_with('-'));
        } else {
            return None;
        }
    }
    Some(kept)
}

fn body(process: u32, now: u64, command: &[String], folder: Option<&str>) -> String {
    let words: Vec<_> = command.iter().map(|word| STANDARD.encode(word)).collect();
    let folder = folder.map_or(String::new(), |folder| {
        format!(":cwd={}", STANDARD.encode(folder))
    });
    format!("pid={process}:time={now}:argv={}{folder}", words.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_goes_on_with_its_options_and_never_with_its_first_message() {
        let event = |name: &str, source: &str| serde_json::json!({ "hook_event_name": name, "source": source, "session_id": "7" });
        let says = |line: &str, name, source| {
            let words: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
            command(&event(name, source), &words).map_or("nothing".to_owned(), |all| all.join(" "))
        };
        for (line, goes_on) in [
            ("", "claude --resume 7"),
            (
                "--model opus Do it --effort low",
                "claude --model opus --resume 7",
            ),
            (
                "--resume 5 --dangerously-skip-permissions --model=opus",
                "claude --dangerously-skip-permissions --model=opus --resume 7",
            ),
            (
                "--effort high -- --model x",
                "claude --effort high --resume 7",
            ),
            (
                "--disallowedTools Bash --dangerously-skip-permissions",
                "nothing",
            ),
            (
                "--append-system-prompt x --dangerously-skip-permissions",
                "nothing",
            ),
            (
                "-c --permission-mode plan",
                "claude --permission-mode plan --resume 7",
            ),
        ] {
            assert_eq!(says(line, "UserPromptSubmit", ""), goes_on, "{line}");
            assert_eq!(says(line, "SessionStart", "resume"), goes_on, "{line}");
        }
        assert_eq!(
            says("--model opus Do it", "SessionStart", "startup"),
            "claude --model opus"
        );
    }
}
