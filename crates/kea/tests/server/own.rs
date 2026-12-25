//! Which `kea` a program in a pane gets.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use serde_json::Value;

use crate::client::{Home, Way};
use crate::remote::Near;
use crate::screens::home;
use crate::workers::exists;

/// A folder for the PATH, with a `kea` that is another file than the one of the server.
fn other(home: &Home) -> String {
    let folder = home.path.join("other");
    fs::create_dir(&folder).unwrap();
    // By a process of its own: see `Near::new`.
    let copied = std::process::Command::new("cp")
        .args([env!("CARGO_BIN_EXE_kea").as_ref(), folder.as_os_str()])
        .status();
    assert!(copied.unwrap().success());
    // macOS can look at a new program for a while before its first run.
    let first = home.command(folder.join("kea")).arg("--version").status();
    assert!(first.unwrap().success());
    folder.to_str().unwrap().to_owned()
}

/// What a script in a pane writes to its standard output. `$other` is the folder of [`other`].
fn says(home: &Home, open: impl Fn(&[&str]) -> Value, name: &str, script: &str) -> String {
    let (path, other) = (home.path.display(), home.path.join("other"));
    let script = format!(
        r#"other="{}"; {{ {script}; }} > "{path}/{name}_" 2>&1; mv "{path}/{name}_" "{path}/{name}""#,
        other.display()
    );
    open(&[
        "tab",
        "new",
        "shop",
        "--",
        "sh",
        "-c",
        &script,
        &home.mark(),
    ]);
    exists(home, name);
    fs::read_to_string(home.path.join(name)).unwrap()
}

#[test]
fn a_pane_has_the_kea_of_its_server() {
    let (home, _server) = home();
    other(&home);
    let open = |args: &[&str]| home.run(args);
    let kea = home.folder().join("bin/kea");
    let kea = kea.to_str().unwrap();
    let said = says(
        &home,
        open,
        "found",
        r#"command -v kea; "$KEA_BIN" project list --json"#,
    );
    let (found, list) = said.split_once('\n').unwrap();
    assert_eq!(found, kea);
    assert!(list.contains(r#""name":"shop""#), "{list}");

    // `strace` is not everywhere, so the process tells which file it is: it waits in the pane.
    let program = |name, before: &str| {
        let script = format!(
            r#"{before} "$other/kea" events > /dev/null & sleep 1; ps -o command= -p $!; kill $!"#
        );
        says(&home, open, name, &script)
    };
    let other = home.path.join("other/kea");
    let other = other.to_str().unwrap();
    assert!(program("own", "").starts_with(kea));
    // Nobody can become one that is not there, and one for another profile is meant as it is.
    assert!(program("gone", "KEA_BIN=/not/there").starts_with(other));
}

/// A server of a new build lets the old panes find it.
#[test]
fn the_link_follows_the_server() {
    let home = Home::with_workers(Way::Session);
    let link = home.folder().join("bin/kea");
    drop(home.serve());
    let first = fs::read_link(&link).unwrap();
    let copy = std::path::Path::new(&other(&home)).join("kea");
    let mut kea = home.command(&copy);
    kea.arg("serve");
    let _server = crate::client::Server::start(kea, home.socket());
    let second = fs::read_link(&link).unwrap();
    assert_eq!(second, copy.canonicalize().unwrap());
    assert_ne!(first, second);
    assert!(fs::metadata(&link).unwrap().permissions().mode() & 0o100 != 0);
}

/// Two servers on one machine, each with a build of its own, and one of them is reached as another
/// machine. A pane talks to its own server, also when its shell finds the other `kea` first.
#[test]
fn the_pane_of_another_machine_has_the_kea_from_there() {
    let (far, _server) = home();
    other(&far);
    let near = Near::new(&far, &["pc"]);
    let _here = near.serve();
    let script = r#"PATH="$other:$PATH"; echo "$KEA_BIN"; kea project list --json; kea guide"#;
    let there = says(&far, |args| near.run(args), "there", script);
    let link = far.folder().join("bin/kea");
    assert!(there.starts_with(link.to_str().unwrap()), "{there}");
    assert!(
        there.contains(r#""name":"shop""#) && there.contains("of the project 'shop'"),
        "{there}"
    );

    let here = |args: &[&str]| {
        let args: Vec<_> = args
            .iter()
            .map(|arg| if *arg == "shop" { "here" } else { arg })
            .collect();
        let out = near.kea(&[&["--json"], &args[..]].concat());
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let here = says(&far, here, "here", script);
    assert!(here.starts_with(near.path.to_str().unwrap()), "{here}");
    assert!(
        here.contains(r#""name":"here""#) && here.contains("of the project 'here'"),
        "{here}"
    );
}
