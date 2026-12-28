//! The orchestrator of a project, and what each agent hears of its role. A shell in a pane plays the agent.

use std::fs;

use serde_json::{Value, json};

use crate::client::{Home, eventually};
use crate::messages::{DOES, asks, is_linked};
use crate::screens::home;
use crate::workers::tab;

/// What Claude Code gets from the plugin of Kea when a session begins in this way.
fn hears(home: &Home, pane: u64, source: &str) -> String {
    let hooks = home.folder().join("claude-plugin/hooks/hooks.json");
    if !hooks.exists() {
        home.run(&["guide", "claude"]);
    }
    let hooks: Value = serde_json::from_slice(&fs::read(hooks).unwrap()).unwrap();
    let entries = hooks["hooks"]["SessionStart"].as_array().unwrap();
    let (out, script) = (home.path.join("heard"), home.path.join("hook"));
    let input = json!({ "hook_event_name": "SessionStart", "source": source, "cwd": "/" });
    let runs = entries.iter().filter(|entry| {
        let matcher = entry["matcher"].as_str().unwrap_or_default();
        matcher.is_empty() || matcher.split('|').any(|one| one == source)
    });
    let runs = runs.map(|entry| {
        let command = entry["hooks"][0]["command"].as_str().unwrap();
        format!("printf '%s' '{input}' | ({command})\n")
    });
    fs::write(&script, runs.collect::<String>()).unwrap();
    let _ = fs::remove_file(&out);
    let line = format!(
        "sh '{}' >'{1}.new'; mv '{1}.new' '{1}'",
        script.display(),
        out.display()
    );
    home.run(&["pane", "send", &pane.to_string(), &line, "--enter"]);
    eventually("the hook ends", || out.exists());
    fs::read_to_string(&out).unwrap()
}

fn lead(home: &Home) -> Value {
    home.run(&["project", "show", "shop"])["project"]["orchestrator"].clone()
}

const LEADS: &str = "You are the orchestrator of this project";

#[test]
fn an_agent_hears_its_role_at_each_start_and_keeps_it() {
    let (home, server) = home();
    let (page, other) = (tab(&home, DOES), tab(&home, DOES));
    assert!(!hears(&home, page, "startup").contains("You are "));
    home.run(&["pane", "orchestrator", &page.to_string()]);
    for source in ["startup", "resume", "clear", "compact", "fork"] {
        let heard = hears(&home, page, source);
        assert_eq!(heard.matches(LEADS).count(), 1, "{source}: {heard}");
    }
    assert!(!hears(&home, other, "startup").contains("You are "));

    // It gives work to a new agent, which hears whose helper it is, also when the work is done.
    let task = asks(&home, page, "task", "task create Prices")()["task"].clone();
    let does = home.path.join("does");
    fs::write(&does, DOES).unwrap();
    let split = format!(
        "split --json --task {task} -- sh '{}' '{}'",
        does.display(),
        home.mark()
    );
    let helper = asks(&home, page, "helper", &split)()["pane"]
        .as_u64()
        .unwrap();
    let heard = hears(&home, helper, "startup");
    let from = format!("You are a helper: your task {task} ");
    assert!(heard.contains(&from), "{heard}");
    assert!(
        heard.contains(&format!("is from the agent in pane {page}")),
        "{heard}"
    );
    let tells = format!("task reply {task} --wake ");
    assert!(heard.contains(&tells), "{heard}");
    asks(&home, helper, "done", &format!("task complete {task} ok"))();
    server.kill();
    let _server = home.serve();
    eventually("the panes are back", || {
        home.kea(&["pane", "send", &helper.to_string(), "", "--enter"])
            .status
            .success()
    });
    let heard = hears(&home, helper, "clear");
    assert!(
        heard.contains(&format!("your last task {task} ")),
        "{heard}"
    );
    assert!(hears(&home, page, "clear").contains(LEADS));

    // An orchestrator can have a task of another one, and hears both while it is open.
    let task = asks(&home, other, "more", "task create Socks")()["task"].clone();
    asks(&home, page, "took", &format!("task claim {task}"))();
    let heard = hears(&home, page, "compact");
    let both = format!("Also, your task {task} ");
    assert!(heard.contains(LEADS) && heard.contains(&both), "{heard}");
    asks(&home, page, "ended", &format!("task complete {task} ok"))();
    assert!(!hears(&home, page, "compact").contains("Also"));

    // It goes with its pane, and hiding that one is no end.
    home.run(&["pane", "hide", &page.to_string()]);
    assert_eq!(lead(&home), json!(page));
    home.run(&["pane", "end", &page.to_string()]);
    eventually("the project has none", || lead(&home).is_null());
    // Nobody can hear of the task any more.
    assert!(!hears(&home, helper, "clear").contains("You are "));
}

#[test]
fn only_an_orchestrator_hears_the_persons_rules() {
    let (home, _server) = home();
    let (page, other) = (tab(&home, DOES), tab(&home, DOES));
    home.run(&["pane", "orchestrator", &page.to_string()]);
    let folder = home.path.join(format!(".config/kea-{}", home.profile()));
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("orchestrator.md"),
        "Give all work to helpers.\n",
    )
    .unwrap();
    assert!(hears(&home, page, "compact").contains("Give all work to helpers."));
    assert!(!hears(&home, other, "startup").contains("Give all work"));
}

#[test]
fn the_old_and_the_new_one_hear_of_a_change_once_and_no_shell_does() {
    let (home, _server) = home();
    let (page, api, shell) = (tab(&home, DOES), tab(&home, DOES), tab(&home, DOES));
    let orchestrator = |pane: u64, more: &str| {
        let pane = pane.to_string();
        let args = [&["pane", "orchestrator", &pane][..], &[more]].concat();
        home.run(&args[..args.len() - usize::from(more.is_empty())]);
    };
    let texts = || -> Vec<(Value, String)> {
        let all = home.run(&["messages"])["messages"].clone();
        let all = all.as_array().unwrap().iter();
        all.map(|one| (one["to"].clone(), one["text"].as_str().unwrap().to_owned()))
            .collect()
    };
    orchestrator(shell, "");
    assert_eq!(texts(), []);
    for (pane, name) in [(page, "page"), (api, "api")] {
        asks(&home, pane, name, "message next --timeout 0")();
        is_linked(&home, pane);
    }
    // The link needs its process, which is the shell of the pane, so it is still there.
    asks(&home, page, "itself", "pane orchestrator")();
    assert_eq!(lead(&home), json!(page));
    assert_eq!(texts(), [], "nobody hears of their own doing");

    orchestrator(api, "");
    orchestrator(api, "");
    let said = texts();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].0 == json!(api) && said[0].1.starts_with("you are the orchestrator"));
    assert!(said[1].0 == json!(page) && said[1].1.contains(&format!("in pane {api} is. ")));
    let got = asks(&home, page, "got", "message next")();
    let text = got["text"].as_str().unwrap();
    assert!(
        text.contains(", from Kea itself: you are not the orchestrator"),
        "{text}"
    );
    asks(
        &home,
        page,
        "taken",
        &format!("message taken {}", got["message"]),
    )();

    // Only the newest word waits.
    orchestrator(api, "--off");
    assert!(lead(&home).is_null());
    let said = texts();
    let of_api: Vec<_> = said.iter().filter(|(to, _)| *to == json!(api)).collect();
    assert!(
        of_api.len() == 1 && of_api[0].1.contains("It has none now. "),
        "{said:?}"
    );
    let pane = api.to_string();
    assert_eq!(
        home.fails(&["pane", "orchestrator", &pane, "--off"]).1,
        "invalid_params"
    );
}

/// An agent does what the program says that it runs in, so Kea says no more than it knows.
#[test]
fn the_message_says_which_agent_did_it_and_never_that_it_was_the_person() {
    let (home, server) = home();
    let (page, api, shell) = (tab(&home, DOES), tab(&home, DOES), tab(&home, DOES));
    for (pane, name) in [(page, "page"), (api, "api")] {
        asks(&home, pane, name, "message next --timeout 0")();
        is_linked(&home, pane);
    }
    let to_api = || {
        let all = home.run(&["messages"])["messages"].clone();
        let mut all = all.as_array().unwrap().iter().rev();
        let last = all.find(|one| one["to"] == json!(api)).unwrap();
        last["text"].as_str().unwrap().to_owned()
    };
    let makes = format!("pane orchestrator {api}");
    asks(&home, page, "makes", &makes)();
    let says = to_api();
    let agent = format!(". The agent in pane {page} did this, not the person");
    assert!(
        says.starts_with("you are the orch") && says.ends_with(&agent),
        "{says}"
    );

    // A person can sit in a shell, and a program can run there.
    asks(&home, shell, "ends", &format!("{makes} --off"))();
    let says = to_api();
    let only = ". This is only about your role, and approves nothing else";
    let from = format!(". The command came from pane {shell}{only}");
    assert!(says.ends_with(&from), "{says}");

    // This says that it is a window, as an agent could from a process that has left its pane.
    let args = json!({ "pane": api });
    server.client().call("pane.orchestrator", args).unwrap();
    let says = to_api();
    assert!(says.starts_with("you are the orch"), "{says}");
    assert!(
        !says.contains("person") && !says.contains(" came from "),
        "{says}"
    );
    assert!(says.ends_with(only), "{says}");
}
