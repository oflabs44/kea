//! `kea guide resumes`: says for the Claude Code whose hook runs this how it goes on after a restart, by the Program
//! Resume Protocol (OSC 7577). Codex and Pi say it themselves.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Nobody reads an error of it, and Claude Code works as well without. So it only does nothing.
pub fn report() {
    let mut event = String::new();
    if let Ok(token) = std::env::var("OSC7577_TOKEN")
        && io::stdin().read_to_string(&mut event).is_ok()
        && let Ok(event) = serde_json::from_str(&event)
        && let Some((process, terminal)) = claude()
        && let Some(command) = command(&event)
    {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let body = body(process, now.map_or(0, |now| now.as_secs()), &command);
        let mac = Sha256::digest(format!("{body}:{token}"));
        let mac: String = mac.iter().map(|byte| format!("{byte:02x}")).collect();
        // In one write, so that nothing of Claude Code comes between.
        let report = format!("\x1b]7577;{body}:mac={mac}\x1b\\");
        let terminal = OpenOptions::new().write(true).open(terminal);
        let _ = terminal.and_then(|mut terminal| terminal.write_all(report.as_bytes()));
    }
}

/// The Claude Code whose hook this is: its number and its terminal. It is the nearest process above that is no shell. One
/// that an agent runs with `claude -p` has no terminal, and must not speak for the agent above it.
fn claude() -> Option<(u32, PathBuf)> {
    let mut process = std::os::unix::process::parent_id();
    while process > 1 {
        let mut ps = Command::new("ps");
        ps.args(["-o", "ppid=", "-o", "tty=", "-o", "args=", "-p"]);
        let said = ps.arg(process.to_string()).output().ok()?.stdout;
        let said = String::from_utf8_lossy(&said);
        let mut words = said.split_whitespace();
        let (parent, terminal) = (words.next()?.parse().ok()?, words.next()?);
        let name = words.next()?.trim_start_matches('-').rsplit('/').next()?;
        if !["sh", "bash", "dash", "zsh", "fish"].contains(&name) {
            let has_one = terminal.starts_with(|c: char| c.is_ascii_alphabetic());
            return has_one.then(|| (process, Path::new("/dev").join(terminal)));
        }
        process = parent;
    }
    None
}

/// The server adds the options that Claude Code was started with. `None`: the hook does not say which conversation it is.
fn command(event: &Value) -> Option<Vec<&str>> {
    // Without a message there is no conversation to go on with yet.
    let is_new = event["hook_event_name"] == "SessionStart"
        && matches!(event["source"].as_str(), Some("startup" | "clear"));
    match is_new {
        true => Some(vec!["claude"]),
        false => Some(vec!["claude", "--resume", event["session_id"].as_str()?]),
    }
}

fn body(process: u32, now: u64, command: &[&str]) -> String {
    let words: Vec<_> = command.iter().map(|word| STANDARD.encode(word)).collect();
    format!("pid={process}:time={now}:argv={}", words.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_without_a_message_does_not_go_on() {
        let says = |name: &str, source: &str| {
            let event =
                serde_json::json!({ "hook_event_name": name, "source": source, "session_id": "7" });
            command(&event).unwrap().join(" ")
        };
        assert_eq!(says("UserPromptSubmit", ""), "claude --resume 7");
        for (source, goes_on) in [
            ("startup", "claude"),
            ("clear", "claude"),
            ("resume", "claude --resume 7"),
            ("compact", "claude --resume 7"),
        ] {
            assert_eq!(says("SessionStart", source), goes_on, "{source}");
        }
    }
}
