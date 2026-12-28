//! `kea cloud login`: puts Kea's Worker into the Cloudflare account of the person. `cf`, Cloudflare's own tool,
//! does the sign-in and the upload, so Kea never sees the password.

use std::fs::{self, DirBuilder};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use kea_client::Profile;
use serde_json::{Value, json};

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
valid, it asks nothing, except which account when the login sees several.

It needs Node.js 22.19 or newer with pnpm or npm, which run Cloudflare's tool cf.
The sign-in is only for Kea: another one that you use with cf stays as it is.

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

const CF: &str = "cf@1.4.0";
/// The rights that Kea needs, and no more: `cf` alone would ask for all that it knows.
const LOGIN: [&str; 8] = [
    "auth",
    "login",
    // The browser can be on another computer.
    "--no-browser",
    "--scopes",
    "account:read",
    "user:read",
    "workers_scripts:write",
    "artifacts.write",
];
const WORKER: &str = include_str!("cloud/worker.js");
// `just worker` makes these two from `cloud/cloudflare.config.ts`.
const ROOT: &str = include_str!("cloud/.cloudflare/output/v1/config.json");
const CONFIG: &str = include_str!("cloud/.cloudflare/output/v1/workers/default/worker.config.json");
const ADDRESS: &str = "https://kea-projects.";
/// The hash of the secret of this computer, for the Worker.
const FIRST: &str = "first.json";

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
    let (secret, hash) = kea_server::cloud_secret().map_err(failed)?;
    build(folder, &hash).map_err(failed)?;
    show(b"Kea runs Cloudflare's tool cf. The first time, it takes a moment to get it.\n");
    let known = match accounts(folder)? {
        Some(known) => Some(known),
        None if run(folder, &LOGIN, Command::status)?.success() => accounts(folder)?,
        None => None,
    };
    let known = known.ok_or("the login failed: see above")?;
    let account = choose(&known)?;
    // `cf` asks nothing here, because Kea reads what it says. Without a name for the address in the account, it says
    // where one makes that.
    let words = ["deploy", "--prebuilt", "--secrets-file", FIRST];
    let deploy = run(folder, &words, |command| {
        command.env("CLOUDFLARE_ACCOUNT_ID", &account.id);
        command.stdin(Stdio::null()).output()
    })?;
    show(&deploy.stderr);
    if !deploy.status.success() {
        return Err("the Worker did not get into the account: see above".to_owned());
    }
    let address = address(&String::from_utf8_lossy(&deploy.stderr))
        .ok_or("cf did not say one address of the Worker: see above")?;
    Ok(format!("{address}/{secret}"))
}

/// Writes the Worker as `cf` takes it: Cloudflare calls that Build Output. `first`: see [`FIRST`].
fn build(folder: &Path, first: &str) -> std::io::Result<()> {
    let output = folder.join(".cloudflare/output/v1");
    let worker = output.join("workers/default");
    fs::create_dir_all(worker.join("bundle"))?;
    fs::write(output.join("config.json"), ROOT)?;
    fs::write(worker.join("worker.config.json"), CONFIG)?;
    fs::write(worker.join("bundle/worker.js"), WORKER)?;
    fs::write(folder.join(FIRST), json!({ "FIRST": first }).to_string())
}

fn show(said: &[u8]) {
    let _ = std::io::stderr().write_all(said);
}

#[derive(Debug, PartialEq)]
struct Account {
    id: String,
    name: String,
}

/// Those of the login. `None`: there is no valid one.
fn accounts(folder: &Path) -> Result<Option<Vec<Account>>, String> {
    let said = run(folder, &["auth", "whoami", "--json"], Command::output)?;
    if !said.status.success() {
        // Such as: this Node.js is too old, or there is no network.
        show(&said.stderr);
        return Err("Cloudflare's tool cf did not run: see above".to_owned());
    }
    Ok(logged_in(&said.stdout))
}

fn logged_in(said: &[u8]) -> Option<Vec<Account>> {
    let said: Value = serde_json::from_slice(said).ok()?;
    if said["authenticated"] != true {
        return None;
    }
    let text = |one: &Value, name: &str| Some(one[name].as_str()?.to_owned());
    let all = said["accounts"].as_array()?.iter();
    let all = all.map(|one| {
        let (id, name) = (text(one, "id")?, text(one, "name")?);
        Some(Account { id, name })
    });
    all.collect()
}

fn run<T>(
    folder: &Path,
    words: &[&str],
    go: impl Fn(&mut Command) -> std::io::Result<T>,
) -> Result<T, String> {
    // Without the scripts of packages: pnpm would ask the person about them, and `cf` needs none.
    let pnpm = ["--config.ignore-scripts=true", "dlx"];
    for (program, before) in [("pnpm", pnpm), ("npx", ["--ignore-scripts", "--yes"])] {
        let mut command = Command::new(program);
        // They would choose another account, or another login, than the person does in the browser.
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if text.starts_with("CLOUDFLARE_") || text.starts_with("CF_") {
                command.env_remove(&name);
            }
        }
        command
            .args(before)
            .arg(CF)
            .args(words)
            .current_dir(folder)
            .env("XDG_CONFIG_HOME", folder)
            // The key store of the system knows a login only by the name of its profile. There, this one would take
            // the place of the person's own.
            .env("CLOUDFLARE_AUTH_USE_KEYRING", "false")
            .env("CF_SEND_TELEMETRY", "false");
        return match go(&mut command) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            done => done.map_err(|e| format!("cannot run '{program}': {e}")),
        };
    }
    let why = "this needs Node.js 22.19 or newer, with pnpm or npm on the PATH, to run Cloudflare's tool cf";
    Err(why.to_owned())
}

/// Asks the person when there are several.
fn choose(accounts: &[Account]) -> Result<&Account, String> {
    let (first, others) = accounts
        .split_first()
        .ok_or("this login sees no Cloudflare account")?;
    if others.is_empty() {
        return Ok(first);
    }
    let mut out = std::io::stderr();
    let _ = writeln!(out, "Which account gets the Worker of Kea?");
    for (number, account) in (1..).zip(accounts) {
        let _ = writeln!(out, "  {number}  {}", cli::clean(&account.name));
    }
    let _ = write!(out, "Number: ");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    let chosen = line.trim().parse::<usize>().ok();
    let chosen = chosen.and_then(|number| accounts.get(number.checked_sub(1)?));
    chosen.ok_or_else(|| format!("that is no number from 1 to {}", accounts.len()))
}

/// In the text of `cf` about the deploy, which has no output for programs. `None` too when there are several.
fn address(said: &str) -> Option<String> {
    let mut found = said.split(ADDRESS).skip(1).filter_map(|after| {
        let (name, _) = after.split_once(".workers.dev")?;
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        (!name.is_empty() && name.chars().all(plain)).then_some(name)
    });
    let name = found.next()?;
    let host = ADDRESS.strip_prefix("https://")?;
    found
        .all(|other| other == name)
        .then(|| format!("wss://{host}{name}.workers.dev"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_worker_says_the_version_that_kea_expects() {
        let line = format!("const VERSION = {};\n", kea_server::CLOUD_VERSION);
        assert!(super::WORKER.contains(&line));
    }

    #[test]
    fn the_address_is_the_only_one_that_cf_says() {
        let said = "│  Deployed kea-projects triggers (0.41 sec)\n│    https://kea-projects.example.workers.dev\n";
        let address = "wss://kea-projects.example.workers.dev".to_owned();
        assert_eq!(super::address(said), Some(address.clone()));
        assert_eq!(super::address(&said.repeat(2)), Some(address));
        let other = said.replace("example", "other");
        assert_eq!(super::address(&format!("{said}{other}")), None);
        assert_eq!(
            super::address("https://kea-projects.<name>.workers.dev"),
            None
        );
        assert_eq!(super::address("No targets deployed for kea-projects"), None);
    }

    #[test]
    fn only_a_valid_login_has_accounts() {
        let said = r#"{"authenticated":true,"accounts":[{"id":"1","name":"Mine","more":1}],"scopes":["a"]}"#;
        let accounts = super::logged_in(said.as_bytes()).unwrap();
        assert_eq!((&*accounts[0].id, &*accounts[0].name), ("1", "Mine"));
        assert_eq!(super::choose(&accounts), Ok(&accounts[0]));
        let said = r#"{"authenticated":false,"error":"Not logged in"}"#;
        assert_eq!(super::logged_in(said.as_bytes()), None);
        assert_eq!(super::logged_in(b""), None);
        assert!(super::choose(&[]).is_err());
    }
}
