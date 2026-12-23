//! The commands that arrange panes, tabs, and folders.

use std::collections::BTreeMap;

use kea_client::StateCopy;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Layout, Project, State, Tab};
use serde_json::{Value, json};

use crate::client::{Client, Home};
use crate::{panes, short};

/// The tabs of a project, and then its hidden panes.
fn look(project: &Project) -> String {
    let tabs = project.tabs.iter();
    let mut parts: Vec<_> = tabs
        .map(|tab| format!("{}={}", tab.id.0, short(&tab.layout)))
        .collect();
    let hidden: Vec<_> = project.hidden.iter().map(|p| p.id.0.to_string()).collect();
    parts.push(format!("hidden {}", hidden.join(" ")));
    parts.join(", ")
}

fn first(client: &mut Client) -> String {
    look(&client.state().projects[0])
}

fn run(client: &mut Client, command: &str, args: Value) -> Value {
    let done = client.call(command, args.clone());
    let done = done.unwrap_or_else(|reason| panic!("{command} {args}: {reason:?}"));
    Value::Object(done.result)
}

/// A project 1 with a tab 2, which has pane 3 left of pane 4.
fn two_panes(client: &mut Client) {
    run(client, "project.new", json!({"name": "shop"}));
    run(client, "tab.new", json!({"project": 1, "name": "work"}));
    run(
        client,
        "pane.split",
        json!({"pane": 3, "direction": "right"}),
    );
    assert_eq!(first(client), "2=Row(5000:3 5000:4), hidden ");
}

#[test]
fn a_hidden_pane_goes_on_and_comes_back() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    two_panes(&mut client);
    let before = client.state().projects[0].clone();

    home.call(&["pane", "hide", "4"]);
    assert_eq!(first(&mut client), "2=3, hidden 4");
    // A person sees it, with how many there are.
    let show = |args: &[&str]| String::from_utf8(home.kea(args).stdout).unwrap();
    let list = show(&["project", "list"]);
    let row: Vec<_> = list.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(row, ["1", "shop", "1", "1", "1"]);
    let project = show(&["project", "show", "shop"]);
    assert!(project.contains("  hidden:\n    pane 4  /"), "{project}");

    // Right of the other one when nothing says where.
    let shown = home.call(&["pane", "show", "4", "--beside", "3"]);
    assert_eq!(shown, json!({"tab": 2}));
    assert_eq!(client.state().projects[0], before, "the same pane again");
    home.call(&["pane", "hide", "4"]);
    home.call(&["pane", "show", "4", "--beside=3", "--direction=up"]);
    assert_eq!(first(&mut client), "2=Column(5000:4 5000:3), hidden ");

    // Without a place, a new tab at the end. A tab goes with its last pane, also a hidden one.
    home.call(&["pane", "hide", "4"]);
    home.call(&["pane", "hide", "3"]);
    assert_eq!(first(&mut client), "hidden 4 3");
    assert_eq!(home.call(&["pane", "show", "3"]), json!({"tab": 5}));
    assert_eq!(home.call(&["pane", "show", "4"]), json!({"tab": 6}));
    assert_eq!(first(&mut client), "5=3, 6=4, hidden ");

    // A new server still has it.
    home.call(&["pane", "hide", "4"]);
    let before = client.state().projects;
    server.kill();
    assert_eq!(home.serve().client().state().projects, before);
}

#[test]
fn ending_a_pane_works_wherever_it_is() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    two_panes(&mut client);
    home.call(&["pane", "hide", "4"]);
    let remove = json!({"project": 1});
    home.call(&["pane", "end", "3"]);
    assert_eq!(first(&mut client), "hidden 4");
    // Nobody may lose a hidden pane without a word.
    let refused = client.call("project.remove", remove.clone());
    assert_eq!(refused.unwrap_err(), Reason::NotEmpty);
    home.call(&["pane", "end", "4"]);
    assert_eq!(first(&mut client), "hidden ");
    run(&mut client, "project.remove", remove);
}

#[test]
fn a_tab_is_renamed_and_closed_with_all_its_panes() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    two_panes(&mut client);
    home.call(&["tab", "new", "shop"]);
    home.call(&["tab", "rename", "5", "logs"]);
    let names = |client: &mut Client| -> Vec<_> {
        let tabs = client.state().projects.remove(0).tabs;
        tabs.into_iter().map(|tab| tab.name.unwrap()).collect()
    };
    assert_eq!(names(&mut client), ["work", "logs"]);
    // A tab that loses a pane stays where it is.
    home.call(&["pane", "split", "3", "right"]);
    home.call(&["pane", "close", "7"]);
    assert_eq!(names(&mut client), ["work", "logs"]);
    let closed = home.call(&["tab", "close", "2"]);
    assert_eq!(closed, json!({"ended": [3, 4], "hidden": []}));
    assert_eq!(names(&mut client), ["logs"]);
}

#[test]
fn a_project_has_the_folders_that_a_person_gives_it() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    home.call(&["project", "new", "shop", "--folder", "/api"]);
    home.call(&["folder", "add", "shop", "/web"]);
    home.call(&["tab", "new", "shop"]);
    let folders = |client: &mut Client| json!(client.state().projects[0].folders);
    assert_eq!(folders(&mut client), json!(["/api", "/web"]));
    // The same one, written in another way.
    for (command, folder) in [
        ("folder.add", "/web/"),
        ("folder.add", "web"),
        ("folder.remove", "/we"),
    ] {
        let refused = client.call(command, json!({"project": 1, "folder": folder}));
        assert_eq!(refused.unwrap_err(), Reason::InvalidParams, "{folder}");
    }
    run(
        &mut client,
        "folder.remove",
        json!({"project": 1, "folder": "/api/"}),
    );
    assert_eq!(folders(&mut client), json!(["/web"]));
    // The folder belongs to the pane.
    let project = &client.state().projects[0];
    let pane = panes(&project.tabs[0].layout, None)[0];
    assert_eq!(json!(pane.folder), json!("/api"));
}

#[test]
fn a_resize_moves_the_nearest_border_on_that_side() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    two_panes(&mut client);
    for (pane, direction) in [(4, "down"), (5, "right")] {
        let args = json!({"pane": pane, "direction": direction});
        run(&mut client, "pane.split", args);
    }
    let start = "2=Row(5000:3 5000:Column(5000:4 5000:Row(5000:5 5000:6))), hidden ";
    assert_eq!(first(&mut client), start);
    let steps = [
        (
            ["3", "right", "12.5"],
            12.5,
            "Row(6250:3 3750:Column(5000:4 5000:Row(5000:5 5000:6)))",
        ),
        // The one behind the border grows back.
        (
            ["4", "left", "2.5"],
            2.5,
            "Row(6000:3 4000:Column(5000:4 5000:Row(5000:5 5000:6)))",
        ),
        // As a binary number, this is a little less than 0.29.
        (
            ["6", "up", "0.29"],
            0.29,
            "Row(6000:3 4000:Column(4971:4 5029:Row(5000:5 5000:6)))",
        ),
        (
            ["4", "down", "0.28"],
            0.28,
            "Row(6000:3 4000:Column(4999:4 5001:Row(5000:5 5000:6)))",
        ),
        (
            ["5", "right", "10"],
            10.0,
            "Row(6000:3 4000:Column(4999:4 5001:Row(6000:5 4000:6)))",
        ),
        // Its own split has no border on the left, so it is the one of the split around it.
        (
            ["5", "left", "10"],
            10.0,
            "Row(5000:3 5000:Column(4999:4 5001:Row(6000:5 4000:6)))",
        ),
        // As far as it goes: 1 percent stays.
        (
            ["6", "left", "100"],
            59.0,
            "Row(5000:3 5000:Column(4999:4 5001:Row(100:5 9900:6)))",
        ),
    ];
    for ([pane, direction, by], moved, after) in steps {
        let done = home.call(&["pane", "resize", pane, direction, by]);
        assert_eq!(done, json!({"moved": moved}), "{pane} {direction} {by}");
        let after = format!("2={after}, hidden ");
        assert_eq!(first(&mut client), after, "{pane} {direction} {by}");
    }
    let before = client.state();
    let refusals = [
        // Nothing left to give, and the edges of the tab.
        (6, "left", json!(1), Reason::NoRoom),
        (3, "left", json!(1), Reason::NoRoom),
        (6, "right", json!(1), Reason::NoRoom),
        (3, "down", json!(1), Reason::NoRoom),
        (3, "right", json!(0), Reason::InvalidParams),
        (3, "right", json!(-5), Reason::InvalidParams),
        (3, "right", json!(100.01), Reason::InvalidParams),
        (3, "right", json!("5"), Reason::InvalidParams),
    ];
    for (pane, direction, by, reason) in refusals {
        let args = json!({"pane": pane, "direction": direction, "by": by});
        let refused = client.call("pane.resize", args.clone());
        assert_eq!(refused.unwrap_err(), reason, "{args}");
    }
    let (_, _, why) = home.fails(&["pane", "resize", "3", "right", "-5"]);
    assert_eq!(why, "`by` is not a number from 0.01 to 100");
    assert_eq!(client.state(), before);

    // A close can leave a part with less than 1 percent, and it keeps what it has.
    home.call(&["pane", "close", "4"]);
    let small = "2=Row(5000:3 50:5 4950:6), hidden ";
    assert_eq!(first(&mut client), small);
    for (pane, direction) in [("3", "right"), ("6", "left")] {
        let (_, reason, _) = home.fails(&["pane", "resize", pane, direction, "1"]);
        assert_eq!(reason, "no_room");
    }
    assert_eq!(first(&mut client), small);
}

#[test]
fn a_command_for_a_pane_in_the_wrong_place_changes_nothing() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    two_panes(&mut client);
    run(&mut client, "pane.hide", json!({"pane": 4}));
    run(&mut client, "project.new", json!({"name": "site"}));
    run(&mut client, "tab.new", json!({"project": "site"}));
    let before = client.state();
    assert_eq!(look(&before.projects[1]), "6=7, hidden ");
    let cases = [
        ("pane.hide", json!({"pane": 4}), Reason::Hidden),
        ("pane.close", json!({"pane": 4}), Reason::Hidden),
        (
            "pane.split",
            json!({"pane": 4, "direction": "up"}),
            Reason::Hidden,
        ),
        (
            "pane.resize",
            json!({"pane": 4, "direction": "up", "by": 1}),
            Reason::Hidden,
        ),
        ("pane.show", json!({"pane": 4, "beside": 4}), Reason::Hidden),
        ("pane.show", json!({"pane": 3}), Reason::NotHidden),
        (
            "pane.show",
            json!({"pane": 3, "beside": 7}),
            Reason::NotHidden,
        ),
        // Beside a pane of another project, and a side of nothing.
        (
            "pane.show",
            json!({"pane": 4, "beside": 7}),
            Reason::InvalidParams,
        ),
        (
            "pane.show",
            json!({"pane": 4, "direction": "up"}),
            Reason::InvalidParams,
        ),
        (
            "pane.show",
            json!({"pane": 4, "beside": 99}),
            Reason::NoSuchPane,
        ),
        ("pane.show", json!({"pane": 99}), Reason::NoSuchPane),
        ("pane.hide", json!({"pane": 99}), Reason::NoSuchPane),
        ("pane.end", json!({"pane": 2}), Reason::NoSuchPane),
        ("tab.close", json!({"tab": 3}), Reason::NoSuchTab),
        (
            "tab.rename",
            json!({"tab": 1, "name": "x"}),
            Reason::NoSuchTab,
        ),
        (
            "tab.rename",
            json!({"tab": 2, "name": ""}),
            Reason::InvalidParams,
        ),
    ];
    for (command, args, reason) in cases {
        let refused = client.call(command, args.clone());
        assert_eq!(refused.unwrap_err(), reason, "{command} {args}");
        assert_eq!(client.state(), before, "{command} {args}");
    }
}

/// What the test knows by itself: each pane with its project, and if it is hidden.
type Known = BTreeMap<u64, (u64, bool)>;

/// All that must always be true. The shares are checked in `panes`.
fn check(state: &State, known: &Known, step: usize) {
    let mut found = Known::new();
    for project in &state.projects {
        // A new tab goes to the end, and an ID is higher than all before it.
        let tabs = project.tabs.iter().map(|tab| tab.id);
        assert!(tabs.is_sorted(), "step {step}: a tab moved");
        let shown = project.tabs.iter().flat_map(|tab| panes(&tab.layout, None));
        let shown = shown.map(|pane| (pane, false));
        for (pane, hidden) in shown.chain(project.hidden.iter().map(|pane| (pane, true))) {
            let twice = found.insert(pane.id.0, (project.id.0, hidden));
            assert_eq!(
                twice, None,
                "step {step}: pane {} is there twice",
                pane.id.0
            );
        }
    }
    assert_eq!(found, *known, "step {step}");
}

/// How near the series came to the limits.
#[derive(Debug)]
struct Reached {
    panes: usize,
    levels: usize,
    share: u16,
}

impl Reached {
    fn see(&mut self, state: &State) {
        for tab in state.projects.iter().flat_map(|project| &project.tabs) {
            self.panes = self.panes.max(panes(&tab.layout, None).len());
            self.see_layout(&tab.layout, 0);
        }
    }

    fn see_layout(&mut self, layout: &Layout, levels: usize) {
        self.levels = self.levels.max(levels);
        if let Layout::Split { parts, .. } = layout {
            for part in parts {
                self.share = self.share.min(part.share);
                self.see_layout(&part.layout, levels + 1);
            }
        }
    }
}

/// How often each command comes in one part of the series, in percent.
struct Mix {
    /// Works on the largest tab, and often on its newest pane. Only so do tabs get full and deep.
    on_largest: bool,
    commands: [(&'static str, usize); 14],
}

/// A bit of everything.
const ANY: Mix = Mix {
    on_largest: false,
    commands: [
        ("project.new", 4),
        ("project.rename", 2),
        ("project.remove", 3),
        ("folder.add", 5),
        ("folder.remove", 4),
        ("tab.new", 7),
        ("tab.rename", 3),
        ("tab.close", 2),
        ("pane.split", 25),
        ("pane.close", 5),
        ("pane.hide", 10),
        ("pane.show", 12),
        ("pane.end", 4),
        ("pane.resize", 14),
    ],
};

/// Fills a tab.
const GROW: Mix = Mix {
    on_largest: true,
    commands: [
        ("project.new", 0),
        ("project.rename", 0),
        ("project.remove", 0),
        ("folder.add", 0),
        ("folder.remove", 0),
        ("tab.new", 1),
        ("tab.rename", 1),
        ("tab.close", 0),
        ("pane.split", 82),
        ("pane.close", 2),
        ("pane.hide", 2),
        ("pane.show", 4),
        ("pane.end", 1),
        ("pane.resize", 7),
    ],
};

/// Empties a full tab again, and so joins splits.
const SHRINK: Mix = Mix {
    on_largest: true,
    commands: [
        ("project.new", 0),
        ("project.rename", 0),
        ("project.remove", 0),
        ("folder.add", 0),
        ("folder.remove", 0),
        ("tab.new", 0),
        ("tab.rename", 0),
        ("tab.close", 0),
        ("pane.split", 12),
        ("pane.close", 28),
        ("pane.hide", 14),
        ("pane.show", 10),
        ("pane.end", 14),
        ("pane.resize", 22),
    ],
};

const SERIES: [(&Mix, usize); 4] = [(&ANY, 800), (&GROW, 600), (&SHRINK, 400), (&ANY, 400)];

/// Every command that changes something, in an order that is always the same.
#[test]
fn everything_holds_after_any_commands_and_a_copy_is_exact() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    let mut random = 7_u64;
    let mut next = |below: usize| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) as usize % below
    };
    // One client that is always there, and one that comes back now and then.
    let (mut near, mut near_copy) = (server.client(), StateCopy::default());
    near_copy.apply(near.subscribe(None)).unwrap();
    let mut away_copy = StateCopy::default();
    let mut known = Known::new();
    let mut state = client.state();
    let mut done: BTreeMap<&str, usize> = BTreeMap::new();
    let mut reached = Reached {
        panes: 0,
        levels: 0,
        share: 10_000,
    };
    let steps = (SERIES.iter()).flat_map(|(mix, steps)| std::iter::repeat_n(*mix, *steps));
    for (step, mix) in steps.enumerate() {
        let all: Vec<u64> = known.keys().copied().collect();
        let hidden: Vec<u64> = (known.iter().filter(|(_, (_, hidden))| *hidden))
            .map(|(id, _)| *id)
            .collect();
        let tabs = || state.projects.iter().flat_map(|project| &project.tabs);
        let ids = |tab: &Tab| -> Vec<u64> {
            let panes = panes(&tab.layout, None).into_iter();
            panes.map(|pane| pane.id.0).collect()
        };
        let mut shown: Vec<u64> = match mix.on_largest {
            true => tabs().map(ids).max_by_key(Vec::len).unwrap_or_default(),
            false => tabs().flat_map(ids).collect(),
        };
        shown.sort();
        let tabs: Vec<u64> = tabs().map(|tab| tab.id.0).collect();
        let projects: Vec<u64> = state.projects.iter().map(|p| p.id.0).collect();
        // 0 is the ID of nothing.
        let mut one = |of: &[u64]| match of.len() {
            0 => 0,
            len => of[next(len)],
        };
        let (project, tab) = (one(&projects), one(&tabs));
        let (mut pane, other, any, gone) = (one(&shown), one(&shown), one(&all), one(&hidden));
        if mix.on_largest && next(2) == 0 {
            pane = shown.last().copied().unwrap_or(0);
        }
        let direction = ["right", "left", "up", "down"][next(4)];
        let folder = format!("/f{}", next(5));
        let mut left = next(100);
        let (command, _) = (mix.commands.iter())
            .find(|(_, percent)| match left.checked_sub(*percent) {
                Some(rest) => {
                    left = rest;
                    false
                }
                None => true,
            })
            .expect("a mix has 100 percent");
        let args = match *command {
            "project.new" => json!({"name": format!("p{step}")}),
            "project.rename" => json!({"project": project, "name": format!("q{step}")}),
            "project.remove" | "tab.new" => json!({"project": project}),
            "folder.add" | "folder.remove" => json!({"project": project, "folder": folder}),
            "tab.rename" => json!({"tab": tab, "name": format!("t{step}")}),
            "tab.close" => json!({"tab": tab}),
            "pane.split" => json!({"pane": pane, "direction": direction}),
            "pane.close" | "pane.hide" => json!({"pane": pane}),
            "pane.show" if next(3) == 0 => json!({"pane": gone}),
            "pane.show" => json!({"pane": gone, "beside": other, "direction": direction}),
            "pane.end" => json!({"pane": any}),
            "pane.resize" => {
                let by = next(4000) as f64 / 100.0;
                json!({"pane": pane, "direction": direction, "by": by})
            }
            other => unreachable!("{other}"),
        };
        let before = state;
        let called = client.call(command, args);
        state = client.state();
        match called {
            // What a refusal means is in other tests. Here, it changes nothing.
            Err(reason) => {
                assert_eq!(state, before, "step {step}: {command}");
                let closes = ["pane.close", "pane.hide", "pane.end", "tab.close"];
                let fine = matches!(
                    reason,
                    Reason::NoSuchPane | Reason::NoSuchTab | Reason::Hidden
                );
                assert!(
                    fine || !closes.contains(command),
                    "step {step}: a close is never refused: {command}: {reason:?}"
                );
            }
            Ok(called) => {
                *done.entry(command).or_default() += 1;
                let new = || called.result["pane"].as_u64().unwrap();
                match *command {
                    "tab.new" => drop(known.insert(new(), (project, false))),
                    "pane.split" => drop(known.insert(new(), (known[&pane].0, false))),
                    "pane.close" => drop(known.remove(&pane)),
                    "pane.end" => drop(known.remove(&any)),
                    "pane.hide" => known.get_mut(&pane).unwrap().1 = true,
                    "pane.show" => known.get_mut(&gone).unwrap().1 = false,
                    "tab.close" => {
                        for pane in called.result["ended"].as_array().unwrap() {
                            known.remove(&pane.as_u64().unwrap()).unwrap();
                        }
                    }
                    _ => {}
                }
            }
        }
        check(&state, &known, step);
        reached.see(&state);
        while near_copy.position() != Some(&state.position) {
            near_copy.apply(near.changed()).unwrap();
        }
        assert_eq!(near_copy.projects(), state.projects, "step {step}");
        if next(25) == 0 {
            let after = away_copy.position().cloned();
            away_copy.apply(server.client().subscribe(after)).unwrap();
            assert_eq!(away_copy.position(), Some(&state.position));
            assert_eq!(away_copy.projects(), state.projects, "step {step}");
        }
    }
    assert!(
        done.len() == 14 && done.values().all(|times| *times >= 5),
        "some command was hardly tried: {done:?}"
    );
    assert!(
        reached.panes == 256 && reached.levels == 16 && reached.share < 100,
        "it did not get to the limits: {reached:?}"
    );
    server.kill();
    assert_eq!(home.serve().client().state().projects, state.projects);
}
