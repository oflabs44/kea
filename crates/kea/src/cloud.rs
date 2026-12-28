//! `kea cloud login`: puts Kea's Worker into the Cloudflare account of the person. Wrangler, Cloudflare's own tool,
//! does the sign-in and the upload, so Kea never sees the password.

use std::fs::{self, DirBuilder};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use kea_client::Profile;
use serde_json::Value;

use crate::cli;

pub const HELP: &str = "\
Connects this computer to your Cloudflare account, for each project that is not
local.

Usage: kea cloud login

It prints a link and a code. Open the link in any browser, also of another
computer, and allow it there. Then it puts a small program of Kea, the Worker
'kea-projects', into the account. Do this once, on one computer. For each other
one, 'kea cloud invite' prints a command.

Do it again when 'kea cloud show' says that the Worker is old. While the login is
valid, it asks nothing.

It needs pnpm, bun, or npm, which runs Cloudflare's tool Wrangler. The sign-in is
only for Kea: another one that you use with Wrangler stays as it is.

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

const WRANGLER: &str = "wrangler@4.177.0";
/// The rights that Kea needs, and no more.
const LOGIN: [&str; 7] = [
    "login",
    // The browser can be on another computer.
    "--device",
    "--scopes",
    "account:read",
    "user:read",
    "workers_scripts:write",
    "artifacts:write",
];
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
    // The login is in it, and around it is all that Kea has.
    let mut private = DirBuilder::new();
    private.recursive(true).mode(0o700);
    private.create(folder).map_err(failed)?;
    fs::write(folder.join("worker.js"), WORKER).map_err(failed)?;
    fs::write(folder.join("wrangler.json"), CONFIG).map_err(failed)?;
    // Of an earlier time.
    fs::write(folder.join(OUTPUT), "").map_err(failed)?;
    let (secret, hash) = kea_server::cloud_secret().map_err(failed)?;
    if !wrangler(folder, &["whoami", "--json"], true)? && !wrangler(folder, &LOGIN, false)? {
        return Err("the login failed: see above".to_owned());
    }
    if !wrangler(
        folder,
        &["deploy", "--var", &format!("FIRST:{hash}")],
        false,
    )? {
        return Err("the Worker did not get into the account: see above".to_owned());
    }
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

/// Whether it did it. `quiet`: only this counts, and not what it says.
fn wrangler(folder: &Path, words: &[&str], quiet: bool) -> Result<bool, String> {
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
        if quiet {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        return match command.status() {
            Ok(ended) => Ok(ended.success()),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => Err(format!("cannot run '{program}': {e}")),
        };
    }
    Err("this needs pnpm, bun, or npm on the PATH, to run Cloudflare's tool Wrangler".to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_worker_says_the_version_that_kea_expects() {
        let line = format!("const VERSION = {};\n", kea_server::CLOUD_VERSION);
        assert!(super::WORKER.contains(&line));
    }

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
