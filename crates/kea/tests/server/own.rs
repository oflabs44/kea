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
    // The other one is on the PATH too, but after ours.
    let path = format!("[env]\nPATH = '{}:/usr/bin:/bin'\n", other(&home));
    let folder = format!(".config/kea-{}", home.profile());
    fs::create_dir_all(home.path.join(&folder)).unwrap();
    fs::write(home.path.join(folder).join("settings.toml"), path).unwrap();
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

    let guide = says(&home, open, "guide", r#"sh -c "$KEA_GUIDE""#);
    assert!(guide.contains("of the project 'shop'"), "{guide}");
}

/// Any variable, for any program: the server does not know what they are for.
#[test]
fn the_settings_give_every_pane_variables() {
    let home = Home::with_workers(Way::Session);
    fs::write(home.path.join(".profile"), "export LIST=/login SET=login\n").unwrap();
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.arg("serve").env("SHELL", "/bin/sh");
    let _server = crate::client::Server::start(kea, home.socket());
    home.run(&["project", "new", "--local", "shop"]);
    let folder = home
        .path
        .join(".config")
        .join(format!("kea-{}", home.profile()));
    fs::create_dir_all(&folder).unwrap();
    let write = |text: &str| fs::write(folder.join("settings.toml"), text).unwrap();
    let print = r#"echo "$LIST $SET $NEW $KEA_PROFILE""#;
    let warned = |words: [&'static str; 2]| {
        let home = &home;
        move |args: &[&str]| {
            let out = home.kea(args);
            let said = String::from_utf8(out.stderr).unwrap();
            assert!(out.status.success(), "{said}");
            assert!(words.iter().all(|word| said.contains(word)), "{said}");
            Value::Null
        }
    };

    write(
        "[env]\nLIST = { add = '~/more' }\nSET = 'mine'\nNEW = { add = 'one' }\nKEA_PROFILE = 'x'",
    );
    let good = format!("/login:~/more mine one {}\n", home.profile());
    let not_given = warned(["cannot set", ": KEA_PROFILE\n"]);
    assert_eq!(says(&home, not_given, "good", print), good);

    // It says which line is wrong, and the program starts with those from before.
    write("[env]\nLIST = 7");
    let wrong = warned(["settings.toml", "line 2"]);
    assert_eq!(says(&home, wrong, "wrong", print), good);
}

#[test]
fn claude_code_is_set_up_without_a_change_to_a_file_of_the_person() {
    let home = Home::with_workers(Way::Session);
    let settings = home
        .path
        .join(".config")
        .join(format!("kea-{}/settings.toml", home.profile()));
    let first = home.run(&["guide", "claude"]);
    assert_eq!(first["add"], Value::Null);
    let written = fs::read_to_string(&settings).unwrap();
    let hooks = home.folder().join("claude-plugin/hooks/hooks.json");
    let hooks: Value = serde_json::from_slice(&fs::read(hooks).unwrap()).unwrap();
    let module = hooks["modules"][0].as_str().unwrap();
    assert!(
        home.folder()
            .join("claude-plugin/hooks")
            .join(module)
            .exists()
    );
    let hook = hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    let said = home
        .command("sh")
        .args(["-c", hook])
        .env("KEA_BIN", env!("CARGO_BIN_EXE_kea"))
        .output()
        .unwrap()
        .stdout;
    let said = String::from_utf8(said).unwrap();
    assert!(said.contains(r#""$KEA_BIN" guide"#), "{said}");

    // Claude Code and Pi find a skill by its folder and its header, and Pi takes 1024 letters at most.
    let skill = home
        .folder()
        .join("claude-plugin/skills/kea-plugin-author/SKILL.md");
    let skill = fs::read_to_string(skill).unwrap();
    let header = "---\nname: kea-plugin-author\ndescription: ";
    let about = skill.strip_prefix(header).unwrap().lines().next().unwrap();
    assert!(about.len() <= 1024 && !about.contains(": "), "{about}");

    let line = written.lines().last().unwrap();
    let spaced = line.replace(" = ", "=") + " # mine";
    fs::write(&settings, format!("[env]\n  {spaced}\n")).unwrap();
    assert_eq!(home.run(&["guide", "claude"])["add"], Value::Null);
    fs::write(&settings, "# mine\n").unwrap();
    let line = home.run(&["guide", "claude"])["add"].clone();
    assert!(written.contains(line.as_str().unwrap()), "{line}");
    assert_eq!(fs::read_to_string(&settings).unwrap(), "# mine\n");
}

/// The line leads to the extension, and only the person writes it into the settings of Pi.
#[test]
fn pi_is_set_up_without_a_change_to_a_file_of_the_person() {
    let home = Home::with_workers(Way::Session);
    let said = home.run(&["guide", "pi"]);
    let line = format!("{{{}}}", said["add"].as_str().unwrap());
    let settings: Value = serde_json::from_str(&line).unwrap();
    let file = settings["extensions"][0].as_str().unwrap();
    let file = match file.strip_prefix("~/") {
        Some(below) => home.path.join(below),
        None => file.into(),
    };
    let written = fs::read_to_string(&file).unwrap();
    assert!(written.contains("export default function"), "{written}");
    assert!(!home.path.join(".pi").exists());
    let skill = file.with_file_name("skills/kea-plugin-author/SKILL.md");
    assert!(skill.is_file(), "{skill:?}");

    // One from an older Kea is replaced, and the line stays.
    fs::write(&file, "old").unwrap();
    assert_eq!(home.run(&["guide", "pi"]), said);
    assert_eq!(fs::read_to_string(&file).unwrap(), written);
}

/// The server has the environment of whoever started it, so its settings can be in another folder.
#[test]
fn claude_code_is_set_up_in_the_settings_that_the_server_reads() {
    let (home, _server) = home();
    let file = home.run(&["server", "show"])["settings"].clone();
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.args(["guide", "claude"]);
    let out = kea.env("XDG_CONFIG_HOME", home.path.join("else")).output();
    let said = String::from_utf8(out.unwrap().stdout).unwrap();
    let file = file.as_str().unwrap();
    let reads = format!("The server reads the settings in {file}, and not in ");
    assert!(said.contains(&reads), "{said}");
    assert!(!home.path.join("else").exists());
    let open = |args: &[&str]| home.run(args);
    let folders = says(&home, open, "folders", r#"echo "$CLAUDE_CODE_PLUGIN_DIRS""#);
    assert!(folders.contains("claude-plugin"), "{folders}");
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

#[test]
fn the_settings_of_the_window_change_in_the_file_of_the_person() {
    let home = Home::with_workers(Way::Session);
    let folder = home.path.join(".config");
    let folder = folder.join(format!("kea-{}", home.profile()));
    let mine = folder.join("mine.toml");
    let file = folder.join("settings.toml");
    fs::create_dir_all(&folder).unwrap();
    fs::write(&mine, "# Mine.\n[env]\nKEY = 'xyzzy'\n").unwrap();
    std::os::unix::fs::symlink(&mine, &file).unwrap();
    let kea = &|args: &[&str]| {
        let out = home.kea(args);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (out.status.code(), text(out.stdout), text(out.stderr))
    };

    // No server runs, and none starts.
    assert_eq!(kea(&["settings", "get", "font.size"]).1, "14\n");
    assert_eq!(kea(&["settings", "set", "font.size", "15.5"]).1, "15.5\n");
    let changed = "# Mine.\n[env]\nKEY = 'xyzzy'\n\n[font]\nsize = 15.5\n";
    assert_eq!(fs::read_to_string(&mine).unwrap(), changed);
    assert!(fs::symlink_metadata(&file).unwrap().is_symlink());
    let (_, list, _) = kea(&["settings", "list"]);
    assert!(list.contains("15.5") && !list.contains("xyzzy"), "{list}");

    let (code, _, why) = kea(&["settings", "set", "font.size", "100"]);
    assert!(code == Some(1) && why.contains("from 6 to 72"), "{why}");
    let (code, _, why) = kea(&["settings", "get", "font.sise"]);
    assert!(code == Some(2) && why.contains("font.sise"), "{why}");
    assert_eq!(fs::read_to_string(&mine).unwrap(), changed);

    // What goes on as before must say so.
    let (code, _, says) = kea(&["settings", "set", "claude.link", "false"]);
    assert!(
        code == Some(0) && says.contains("kea server stop"),
        "{says}"
    );
    let (code, _, says) = kea(&["settings", "set", "pi.link", "false"]);
    assert!(code == Some(0) && says.contains("A Pi that runs"), "{says}");
    assert_eq!(kea(&["settings", "get", "pi.link"]).1, "false\n");
    fs::write(&mine, changed).unwrap();

    // Agents can do it at the same time, and none loses what another one wrote.
    std::thread::scope(|all| {
        for set in [
            ["cursor.blink", "true"],
            ["line_height", "1.5"],
            ["scroll.sensitivity", "2"],
        ] {
            all.spawn(move || assert_eq!(kea(&["settings", "set", set[0], set[1]]).0, Some(0)));
        }
    });
    let all = fs::read_to_string(&mine).unwrap();
    for wrote in ["blink = true", "line_height = 1.5", "sensitivity = 2"] {
        assert!(all.contains(wrote), "{all}");
    }

    // Under a table without a header, the new line would be the 'line_height' of the editor.
    let refuses = |name: &str| {
        let (code, _, why) = kea(&["settings", "set", name, "2"]);
        assert_eq!(code, Some(1), "{why}");
    };
    fs::write(&mine, "terminal = {}\n").unwrap();
    refuses("terminal.line_height");
    assert_eq!(fs::read_to_string(&mine).unwrap(), "terminal = {}\n");
    // One that nobody may write stays, also where its folder would take a new one.
    let may_write = |mode| {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        fs::set_permissions(&mine, mode).unwrap();
    };
    may_write(0o400);
    refuses("line_height");
    assert_eq!(fs::read_to_string(&mine).unwrap(), "terminal = {}\n");
    may_write(0o600);
    // A link to nothing stays.
    fs::remove_file(&mine).unwrap();
    refuses("line_height");
    assert!(fs::symlink_metadata(&file).unwrap().is_symlink());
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

#[test]
fn a_theme_is_set_in_the_file_of_the_person_and_checked_without_a_server() {
    let home = Home::with_workers(Way::Session);
    let folder = home.path.join(format!(".config/kea-{}", home.profile()));
    fs::create_dir_all(folder.join("themes")).unwrap();
    let file = folder.join("settings.toml");
    let mine = "# Mine.\n[font] # code\nsize = 15\n";
    fs::write(&file, mine).unwrap();
    let theme = |name: &str, text: &str| {
        fs::write(folder.join(format!("themes/{name}.toml")), text).unwrap();
    };
    let kea = |args: &[&str]| {
        let out = home.kea(args);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (out.status.code(), text(out.stdout), text(out.stderr))
    };
    theme(
        "fog",
        "surface = '#e6ebec'\nink = '#27343a'\nactive = '#2f6b78'",
    );
    theme("dim", "from = 'fog'\nink = '#b0b8ba'");
    theme("half", "surface = '#e6");

    let (code, says, _) = kea(&["theme", "set", "fog"]);
    assert!(
        code == Some(0) && says.contains("another machine"),
        "{says}"
    );
    let set = format!("theme = \"fog\"\n{mine}");
    assert_eq!(fs::read_to_string(&file).unwrap(), set);
    for wrong in ["half", "none", "../fog"] {
        let (code, _, why) = kea(&["theme", "set", wrong]);
        assert!(code == Some(1) && why.contains(wrong), "{why}");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), set);

    assert_eq!(kea(&["theme", "check"]).0, Some(0));
    let (code, says, _) = kea(&["theme", "check", "dim"]);
    assert!(code == Some(1) && says.contains("cannot read"), "{says}");
    let (_, list, _) = kea(&["theme", "list"]);
    assert!(
        list.contains("in use") && list.contains("half.toml, line 1"),
        "{list}"
    );
    // What is printed is a file to start from.
    theme("copy", &kea(&["theme", "print", "fog"]).1);
    let print = |name| kea(&["theme", "print", name]).1;
    assert_eq!(print("copy"), print("fog"));
}
