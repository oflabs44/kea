//! `kea cloud login`: puts Kea's Worker into the Cloudflare account of the person. Wrangler, Cloudflare's own tool,
//! does the sign-in and the upload, so Kea never sees the password.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::{Command, ExitCode};

use kea_client::Profile;
use serde_json::Value;

use crate::cli;

pub const HELP: &str = "\
Connects this computer to your Cloudflare account, for projects that are on all
your computers.

Usage: kea cloud login

It opens Cloudflare in your browser, and asks you there. Then it puts a small
program of Kea, the Worker 'kea-projects', into the account. Do this once, on one
computer. For each other one, 'kea cloud invite' prints a command.

It needs pnpm, bun, or npm, which runs Cloudflare's tool Wrangler. The sign-in is
only for Kea: another one that you use with Wrangler stays as it is.

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

const WRANGLER: &str = "wrangler@4.177.0";
const WORKER: &str = include_str!("cloud/worker.js");
const CONFIG: &str = include_str!("cloud/wrangler.json");
const OUTPUT: &str = "output.ndjson";

pub fn login(options: cli::Options) -> ExitCode {
    let code = Profile::choose(options.profile.clone()).and_then(|profile| {
        let folder = profile.folder()?.join("cloud");
        put(&folder)
    });
    let call = code.and_then(|code| {
        let words = ["cloud", "join", &code].map(Into::into);
        cli::Invocation::call(options, words.to_vec())
    });
    match call {
        // From here on, it is as with a code of another computer.
        Ok(call) => cli::run(call),
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "kea: {why}");
            ExitCode::FAILURE
        }
    }
}

/// Gives the code that connects a computer.
fn put(folder: &Path) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("cannot write in {}: {e}", folder.display());
    fs::create_dir_all(folder).map_err(failed)?;
    fs::write(folder.join("worker.js"), WORKER).map_err(failed)?;
    fs::write(folder.join("wrangler.json"), CONFIG).map_err(failed)?;
    // Of an earlier time.
    fs::write(folder.join(OUTPUT), "").map_err(failed)?;
    let (secret, hash) = kea_server::cloud_secret().map_err(failed)?;
    wrangler(folder, &["login"])?;
    wrangler(folder, &["deploy", "--var", &format!("FIRST:{hash}")])?;
    let said = fs::read_to_string(folder.join(OUTPUT)).map_err(failed)?;
    let address = address(&said).ok_or("Wrangler did not say the address of the Worker")?;
    Ok(format!("{address}/{secret}"))
}

/// In what Wrangler wrote: one JSON object on each line.
fn address(said: &str) -> Option<String> {
    let all = said
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());
    let mut deploys = all.filter(|one| one["type"] == "deploy");
    let targets = deploys.next_back()?["targets"].take();
    let mut targets = targets.as_array()?.iter().filter_map(Value::as_str);
    targets.find_map(|target| Some(format!("wss://{}", target.strip_prefix("https://")?)))
}

fn wrangler(folder: &Path, words: &[&str]) -> Result<(), String> {
    for (program, before) in [
        ("pnpm", &["dlx"][..]),
        ("bunx", &[]),
        ("npx", &["--yes"][..]),
    ] {
        let mut command = Command::new(program);
        command
            .args(before)
            .arg(WRANGLER)
            .args(words)
            .current_dir(folder)
            .env("XDG_CONFIG_HOME", folder)
            .env("WRANGLER_OUTPUT_FILE_PATH", folder.join(OUTPUT))
            // They would choose another account than the person does in the browser.
            .env_remove("CLOUDFLARE_API_TOKEN")
            .env_remove("CLOUDFLARE_API_KEY")
            .env_remove("CLOUDFLARE_ACCOUNT_ID");
        return match command.status() {
            Ok(ended) if ended.success() => Ok(()),
            Ok(_) => Err(format!("'wrangler {}' failed: see above", words[0])),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => Err(format!("cannot run '{program}': {e}")),
        };
    }
    Err("this needs pnpm, bun, or npm on the PATH, to run Cloudflare's tool Wrangler".to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_address_is_that_of_the_last_deploy() {
        let said = r#"{"type":"wrangler-session","version":1}
{"type":"deploy","targets":["https://old.example.workers.dev"]}
{"type":"deploy","targets":["a schedule","https://kea-projects.example.workers.dev"]}
"#;
        let address = super::address(said);
        assert_eq!(address.unwrap(), "wss://kea-projects.example.workers.dev");
        assert_eq!(super::address("{\"type\":\"deploy\",\"targets\":[]}"), None);
    }
}
