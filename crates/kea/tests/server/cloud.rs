//! Projects that are not local. Two servers here are the two computers, and a stand-in is the Cloudflare
//! account: it speaks as `crates/kea/src/cloud/worker.js` does, with real repositories of Git.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use kea_protocol::client::{
    Ask, Changed, Commands, DropFile, EARLIER_ROWS, Event, FromServer, Kind, PaneName, PickSource,
    PickState, RequestId, StreamId, encode_input,
};
use kea_protocol::rpc::Reason;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::{Error, Message, accept_hdr};

use crate::client::{Client, Home, Server, eventually};
use crate::knows::editors;
use crate::machines::{Back, in_far_pane, near_asks};
use crate::notify::list;
use crate::screens;
use crate::tasks::{agent, called, does, lines, serve_faster};
use crate::turns::on_each;

const FIRST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Default)]
struct Account {
    /// The secrets themselves for the first one, and hashes for those that were invited.
    computers: BTreeSet<String>,
    /// The first one gets no new connection.
    is_first_away: bool,
    /// The Worker is from before an update: it knows no threads, and no project that is archived or removed for good.
    is_old: bool,
    /// So often it closed every connection.
    cuts: u32,
    /// Why the next one that asks for a repository gets none.
    fails: Option<String>,
    /// The ID, the name, the newest commit, and the origin.
    projects: Vec<(String, String, Option<String>, String)>,
    /// Their IDs.
    archived: BTreeSet<String>,
    /// Those that went for good, and why the repository of each is still there.
    removed: BTreeMap<String, Option<String>>,
    /// Why no repository can be deleted now.
    keeps: Option<String>,
    sockets: Vec<mpsc::Sender<String>>,
    /// In the order in which they came first.
    machines: Vec<(String, String)>,
    /// Those that said hello, with their machine.
    greeted: Vec<(String, mpsc::Sender<String>)>,
    /// The rows, each with its number. The last one is the newest.
    tasks: Vec<Value>,
    seq: u64,
    /// What was written in the threads of tasks, each with its number.
    entries: Vec<Value>,
    /// For which machine, and what.
    mail: Vec<(String, Value)>,
    /// The lists that are still on their way, while the network is slow.
    held: Option<Vec<String>>,
}

impl Account {
    fn list(&self) -> String {
        let all = self.projects.iter();
        let all = all.map(|(id, name, head, origin)| {
            let mut one = json!({ "id": id, "name": name, "head": head, "origin": origin });
            if !self.is_old {
                one["archived"] = json!(self.archived.contains(id));
            }
            one
        });
        let machines = self.machines.iter();
        let computers = machines.map(|(machine, host)| json!({ "machine": machine, "host": host }));
        let mut list = json!({
            "t": "projects", "version": if self.is_old { 3 } else { 5 }, "account": "a", "all": all.collect::<Vec<_>>(),
            "computers": computers.collect::<Vec<_>>(),
        });
        if !self.is_old {
            let removed = self.removed.iter();
            let removed = removed.map(|(id, why)| json!({ "id": id, "repository": why }));
            list["removed"] = removed.collect();
        }
        list.to_string()
    }

    fn says(&mut self, list: &str) {
        self.sockets.retain(|to| to.send(list.to_owned()).is_ok());
    }
}

struct Cloud {
    address: String,
    account: Arc<Mutex<Account>>,
    repositories: PathBuf,
}

impl Cloud {
    fn start(home: &Home) -> Cloud {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("ws://{}", listener.local_addr().unwrap());
        let account = Arc::new(Mutex::new(Account::default()));
        let repositories = home.path.join("account");
        fs::create_dir(&repositories).unwrap();
        let (own, place) = (account.clone(), repositories.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (own, place) = (own.clone(), place.clone());
                thread::spawn(move || serve(stream.unwrap(), &own, &place));
            }
        });
        Cloud {
            address,
            account,
            repositories,
        }
    }

    fn code(&self) -> String {
        format!("{}/{FIRST}", self.address)
    }

    fn first_joins(&self, home: &Home) {
        let joined = home.call(&["cloud", "join", &self.code()]);
        assert_eq!(joined["connection"], "connected", "{joined}");
    }

    fn names(&self) -> Vec<String> {
        let account = self.account.lock().unwrap();
        (account.projects.iter())
            .map(|(_, name, ..)| name.clone())
            .collect()
    }

    /// From now on, no list arrives until `is_fast`.
    fn is_slow(&self) {
        self.account.lock().unwrap().held = Some(Vec::new());
    }

    fn is_fast(&self) {
        let mut account = self.account.lock().unwrap();
        for list in account.held.take().unwrap() {
            account.says(&list);
        }
    }
}

fn serve(stream: TcpStream, account: &Mutex<Account>, repositories: &Path) {
    let check = |request: &Request, response: Response| {
        let secret = request.headers()["Authorization"].to_str().unwrap();
        let secret = secret.strip_prefix("Bearer ").unwrap();
        let hash = {
            use sha2::{Digest, Sha256};
            format!("{:x}", Sha256::digest(secret))
        };
        let account = account.lock().unwrap();
        let is_first = secret == FIRST && !account.is_first_away;
        let knows = is_first || account.computers.contains(&hash);
        let mut no = ErrorResponse::new(None);
        *no.status_mut() = 404.try_into().unwrap();
        knows.then_some(response).ok_or(no)
    };
    let Ok(mut socket) = accept_hdr(stream, check) else {
        return;
    };
    let patience = Some(Duration::from_millis(10));
    socket.get_ref().set_read_timeout(patience).unwrap();
    let (to, out) = mpsc::channel();
    let cuts = {
        let mut account = account.lock().unwrap();
        to.send(account.list()).unwrap();
        account.sockets.push(to.clone());
        account.cuts
    };
    while account.lock().unwrap().cuts == cuts {
        for text in out.try_iter() {
            if socket.send(Message::text(text)).is_err() {
                return;
            }
        }
        let text = match socket.read() {
            Ok(Message::Text(text)) if text.as_str() == "ping" => continue,
            Ok(Message::Text(text)) => text,
            Ok(_) => continue,
            Err(Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(_) => return,
        };
        let said: Value = serde_json::from_str(&text).unwrap();
        let field = |name: &str| said[name].as_str().unwrap_or_default().to_owned();
        let id = field("id");
        let mut account = account.lock().unwrap();
        let is_removed = ["id", "project"].map(field);
        let is_removed = (is_removed.iter()).any(|id| account.removed.contains_key(id));
        let has_task = (account.tasks.iter()).any(|row| row["id"] == *field("task"));
        let is_old = account.is_old;
        let all = &mut account.projects;
        let own = all.iter().position(|(own, ..)| *own == id);
        match (&*field("t"), own) {
            ("join", _) => {
                account.computers.insert(field("hash"));
                let joined = json!({ "t": "joined", "hash": field("hash") });
                to.send(joined.to_string()).unwrap();
                continue;
            }
            ("git", _) => {
                let is_removed = is_removed.then(|| "the project was removed".to_owned());
                if let Some(why) = is_removed.or_else(|| account.fails.take()) {
                    let failed = json!({ "t": "failed", "id": id, "why": why });
                    to.send(failed.to_string()).unwrap();
                    continue;
                }
                let place = repositories.join(&id);
                if !place.exists() {
                    git(repositories, &["init", "-q", "--bare", "-b", "main", &id]);
                }
                let git =
                    json!({ "t": "git", "id": id, "remote": place, "token": "a", "lives": 60 });
                to.send(git.to_string()).unwrap();
                continue;
            }
            ("hello", _) => {
                let machine = (field("machine"), field("host"));
                if !account.machines.contains(&machine) {
                    account.machines.push(machine);
                }
                let is_new = |row: &&Value| row["seq"].as_u64() > said["after"].as_u64();
                for row in account.tasks.iter().filter(is_new) {
                    to.send(row.to_string()).unwrap();
                }
                let is_new = |row: &&Value| row["seq"].as_u64() > said["entries"].as_u64();
                for row in account.entries.iter().filter(is_new) {
                    to.send(row.to_string()).unwrap();
                }
                for (_, letter) in account
                    .mail
                    .iter()
                    .filter(|(to, _)| *to == field("machine"))
                {
                    to.send(letter.to_string()).unwrap();
                }
                to.send(json!({ "t": "synced" }).to_string()).unwrap();
                account.greeted.push((field("machine"), to.clone()));
            }
            ("task", _) if is_removed => continue,
            ("entry", _) if !has_task => {
                continue;
            }
            ("task", _) => {
                let old = account.tasks.iter().position(|row| row["id"] == *id);
                let seq = old.map_or(0, |at| account.tasks[at]["seq"].as_u64().unwrap());
                if said["base"] != seq {
                    if let Some(at) = old {
                        to.send(account.tasks[at].to_string()).unwrap();
                    }
                    continue;
                }
                account.seq += 1;
                let mut row = said.clone();
                row["seq"] = json!(account.seq);
                account.tasks.retain(|row| row["id"] != *id);
                account.tasks.push(row.clone());
                account
                    .greeted
                    .retain(|(_, to)| to.send(row.to_string()).is_ok());
                continue;
            }
            ("entry", _) => {
                if account.is_old {
                    continue;
                }
                let old = account.entries.iter().find(|row| row["id"] == *id).cloned();
                if let Some(row) = old {
                    to.send(row.to_string()).unwrap();
                    continue;
                }
                account.seq += 1;
                let mut row = said.clone();
                row["seq"] = json!(account.seq);
                account.entries.push(row.clone());
                account
                    .greeted
                    .retain(|(_, to)| to.send(row.to_string()).is_ok());
                continue;
            }
            ("mail", _) => {
                account.seq += 1;
                let letter = json!({ "t": "mail", "seq": account.seq, "body": said["body"] });
                to.send(json!({ "t": "mailed", "id": id }).to_string())
                    .unwrap();
                for (machine, to) in &account.greeted {
                    if *machine == field("to") {
                        let _ = to.send(letter.to_string());
                    }
                }
                account.mail.push((field("to"), letter));
                continue;
            }
            ("got", _) => {
                account
                    .mail
                    .retain(|(_, letter)| letter["seq"] != said["seq"]);
                continue;
            }
            ("add", _) if is_removed => {}
            ("add", None) => all.push((id, field("name"), None, field("origin"))),
            ("rename", Some(at)) => all[at].1 = field("name"),
            ("pushed", Some(at)) => all[at].2 = Some(field("head")),
            ("take", Some(at)) => drop(all.remove(at)),
            ("archive", Some(_)) if !is_old => {
                match said["archived"].as_bool().unwrap() {
                    true => account.archived.insert(id),
                    false => account.archived.remove(&id),
                };
            }
            ("remove", _) if !is_old => {
                if let Some(at) = own {
                    all.remove(at);
                }
                let tasks = std::mem::take(&mut account.tasks);
                let (gone, tasks): (Vec<_>, Vec<_>) =
                    (tasks.into_iter()).partition(|row| row["project"] == *id);
                account.tasks = tasks;
                let is_other = |entry: &Value| gone.iter().all(|row| row["id"] != entry["task"]);
                account.entries.retain(is_other);
                account.removed.insert(id.clone(), Some(String::new()));
                let list = account.list();
                account.says(&list);
                let why = account.keeps.clone();
                let place = repositories.join(&id);
                if why.is_none() && place.exists() {
                    fs::remove_dir_all(place).unwrap();
                }
                account.removed.insert(id, why);
            }
            _ => {}
        }
        let list = account.list();
        match &mut account.held {
            Some(held) => held.push(list),
            None => account.says(&list),
        }
    }
}

fn git(folder: &Path, words: &[&str]) -> String {
    let mut git = Command::new("git");
    git.args(["-c", "user.name=agent", "-c", "user.email=agent@localhost"]);
    let out = git.args(words).current_dir(folder).output().unwrap();
    assert!(out.status.success(), "{words:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn has(folder: &Path, file: &str, text: &str) -> bool {
    fs::read_to_string(folder.join(file)).is_ok_and(|now| now == text)
}

fn projects(home: &Home) -> Vec<Value> {
    let all = home.call(&["project", "list"])["projects"].take();
    serde_json::from_value(all).unwrap()
}

fn named(home: &Home, name: &str) -> Option<Value> {
    projects(home).into_iter().find(|one| one["name"] == name)
}

/// Its folder, once the project is there.
fn folder(home: &Home, name: &str) -> PathBuf {
    eventually("the project is there", || named(home, name).is_some());
    let folder = named(home, name).unwrap()["notes_folder"].take();
    PathBuf::from(folder.as_str().unwrap())
}

/// Lets the second computer in, as the person does it.
fn joins(first: &Home, second: &Home) {
    let shown = first.call(&["cloud", "show"]);
    assert_eq!(shown["connection"], "connected", "{shown}");
    let command = first.call(&["cloud", "invite"])["command"].take();
    let words: Vec<_> = command.as_str().unwrap().split(' ').collect();
    let joined = second.call(&words[1..]);
    assert_eq!(joined["connection"], "connected", "{joined}");
}

#[test]
fn a_project_that_is_not_local_has_the_same_files_on_each_computer() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, second) = (one.serve(), two.serve());
    let new = ["project", "new", "shop", "--goal", "Sell socks."];

    // Without an account it is refused, and leaves nothing.
    assert_eq!(one.fails(&new).1, "invalid_params");
    assert!(!one.path.join("kea/shop").exists());

    let cloud = Cloud::start(&one);
    assert_eq!(
        one.call(&["cloud", "join", &cloud.code()])["connection"],
        "connected"
    );
    let stranger = format!("{}/{}", cloud.address, FIRST.replace('0', "1"));
    let refused = two.call(&["cloud", "join", &stranger]);
    assert_eq!(refused["connection"], "refused");
    joins(&one, &two);

    one.call(&["project", "new", "own", "--local"]);
    one.call(&new);
    let (here, there) = (folder(&one, "shop"), folder(&two, "shop"));
    // Not only the file: it is there before Git has written it.
    eventually("the README arrives", || {
        two.call(&["project", "show", "shop"])["goal"] == "Sell socks."
    });
    assert_eq!(named(&two, "own"), None);
    // The files are there before the commit of them.
    eventually("the commit arrives", || {
        let mut has = Command::new("git");
        let has = has.args(["rev-parse", "-q", "--verify", "HEAD"]);
        let has = has.current_dir(&there).output();
        has.unwrap().status.success()
    });

    // The other way round, also what an agent commits itself, and a file that goes.
    fs::write(there.join("a *.md"), "one\ntwo\nthree\n").unwrap();
    fs::write(there.join("gone.md"), "x").unwrap();
    git(&there, &["add", "gone.md"]);
    git(&there, &["commit", "-q", "-m", "Mine"]);
    eventually("both files arrive", || {
        has(&here, "a *.md", "one\ntwo\nthree\n") && has(&here, "gone.md", "x")
    });
    fs::remove_file(here.join("gone.md")).unwrap();
    eventually("the file goes there too", || {
        !there.join("gone.md").exists()
    });

    // While the second one is off, both change the same line, and one more each.
    second.kill();
    fs::write(there.join("a *.md"), "one\nTWO there\nthree\n").unwrap();
    fs::write(there.join("there.md"), "there").unwrap();
    fs::write(here.join("a *.md"), "one\nTWO here\nthree\n").unwrap();
    fs::write(here.join("here.md"), "here").unwrap();
    let id = named(&one, "shop").unwrap()["cloud"].take();
    let repository = cloud.repositories.join(id.as_str().unwrap());
    eventually("the first one pushes", || {
        git(&repository, &["ls-tree", "--name-only", "main"]).contains("here.md")
    });
    let _second = two.serve();
    eventually("both have all", || {
        has(&here, "there.md", "there") && has(&there, "here.md", "here")
    });
    eventually("both have the same", || {
        // It is away for a moment while Git writes the new one.
        let text = fs::read_to_string(here.join("a *.md")).unwrap_or_default();
        text.contains("TWO here") && text.contains("TWO there") && has(&there, "a *.md", &text)
    });
}

/// As a second `kea cloud login` does it. The account can keep the connection of before, or cut it.
#[test]
fn a_computer_that_joins_again_is_connected_with_the_new_secret() {
    let home = Home::new();
    let _server = home.serve();
    let cloud = Cloud::start(&home);
    cloud.account.lock().unwrap().is_old = true;
    cloud.first_joins(&home);
    let is_old = || home.call(&["cloud", "show"])["update"].is_string();
    eventually("it says that the Worker is old", is_old);
    for cuts in [0, 1] {
        {
            let mut account = cloud.account.lock().unwrap();
            (account.is_old, account.cuts) = (false, cuts);
        }
        let joined = home.call(&["cloud", "join", &cloud.code()]);
        assert_eq!(joined["connection"], "connected", "{joined}");
        eventually("it hears of the new Worker", || !is_old());
    }
    let invited = home.call(&["cloud", "invite"])["command"].take();
    let words: Vec<_> = invited.as_str().unwrap().split(' ').collect();
    // The first secret is worth nothing any more, so only a new connection can be good.
    cloud.account.lock().unwrap().is_first_away = true;
    let joined = home.call(&words[1..]);
    assert_eq!(joined["connection"], "connected", "{joined}");
    home.call(&["project", "new", "shop"]);
    eventually("the account hears of it", || cloud.names() == ["shop"]);
}

#[test]
fn two_computers_ask_for_a_repository_that_is_just_being_made() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, _second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    // As right after a login: the new Worker is not everywhere yet.
    cloud.account.lock().unwrap().is_first_away = true;
    let account = cloud.account.clone();
    let comes = thread::spawn(move || {
        thread::sleep(Duration::from_secs(2));
        account.lock().unwrap().is_first_away = false;
    });
    let joined = one.call(&["cloud", "join", &cloud.code()]);
    assert_eq!(joined["connection"], "connected", "{joined}");
    comes.join().unwrap();
    joins(&one, &two);

    // Only the first of the two that asks hears this.
    cloud.account.lock().unwrap().fails = Some("CREATE_IN_PROGRESS: wait".to_owned());
    one.call(&["project", "new", "shop"]);
    eventually("one of them says the reason of the account", || {
        [&one, &two].iter().any(|home| {
            let waits = home.call(&["cloud", "show"])["waits"].to_string();
            waits.contains("shop: ") && waits.contains("CREATE_IN_PROGRESS: wait")
        })
    });
    let (here, there) = (folder(&one, "shop"), folder(&two, "shop"));
    fs::write(here.join("here.md"), "here").unwrap();
    fs::write(there.join("there.md"), "there").unwrap();
    eventually("the files go both ways", || {
        has(&there, "here.md", "here") && has(&here, "there.md", "there")
    });
}

/// A Claude that says the end of one turn, in the conversation `own`, and is gone. And the file of that conversation.
fn says_one_turn(home: &Home) -> (String, PathBuf) {
    let bin = home.path.join("bin");
    let path = format!("export PATH={}:/usr/bin:/bin\n", bin.display());
    fs::write(home.path.join(".profile"), path).unwrap();
    let talks = home.path.join(".claude/projects/-usr");
    fs::create_dir_all(&talks).unwrap();
    let line =
        json!({ "type": "user", "uuid": "p1", "cwd": "/usr", "message": { "content": "One" } });
    let file = talks.join("own.jsonl");
    fs::write(&file, format!("{line}\n")).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let script = "#!/bin/bash\n[ \"$0\" = claude ] || exec -a claude /bin/bash -c \"$(tail -n +3 \"$0\")\" claude \"$@\"\n\
                  \"$KEA_BIN\" agent turn done own \"$HOME/.claude/projects/-usr/own.jsonl\"\nsleep 1\n";
    let claude = bin.join("claude");
    fs::write(&claude, script).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    (claude.to_str().unwrap().to_owned(), file)
}

/// It has another key then.
#[test]
fn a_project_keeps_its_place_in_the_sidebar_when_it_goes_to_the_account_and_back() {
    let one = Home::new();
    let server = one.serve();
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    one.call(&["project", "new", "shop", "--local"]);
    one.call(&["project", "fold", "shop"]);
    for (to, flags) in [("--bottom", &["--off"][..]), ("--fixed-top", &[])] {
        one.call(&["project", "move", "shop", to]);
        one.call(&[&["project", "local", "shop"], flags].concat());
        let state = server.client().state();
        let key = state.projects[0].key(&state.machine);
        let fixed = if to == "--bottom" {
            &state.bottom
        } else {
            &state.top
        };
        assert_eq!([fixed, &state.folded], [&vec![key.clone()]; 2]);
    }
}

/// The account gives a new ID, and the other computer a new number. Its conversations are of the same project.
#[test]
fn a_project_that_comes_back_has_its_conversations() {
    let (one, two) = (Home::new(), Home::new());
    let (claude, file) = says_one_turn(&two);
    let (_first, _second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop", "--local"]);
    one.call(&["project", "local", "shop", "--off"]);
    eventually("it is there", || named(&two, "shop").is_some());

    let has = |two: &Home| {
        let list = two.run(&["conversation", "list", "shop"]);
        list["conversations"].as_array().unwrap().len() == 1
    };
    let pane = two.run(&["tab", "new", "shop", "--", &claude])["pane"].to_string();
    eventually("it is saved", || has(&two));
    two.kea(&["pane", "end", &pane]);
    let panes = |two: &Home| {
        named(two, "shop").unwrap()["tabs"]
            .as_array()
            .unwrap()
            .len()
    };
    eventually("its pane is gone", || panes(&two) == 0);
    let number = named(&two, "shop").unwrap()["id"].clone();

    one.call(&["project", "local", "shop"]);
    eventually("it left", || named(&two, "shop").is_none());
    // Another project of that name is another one.
    two.call(&["project", "new", "shop", "--local"]);
    assert!(!has(&two));
    two.call(&["project", "remove", "shop", "--delete-all-data"]);
    one.call(&["project", "local", "shop", "--off"]);
    eventually("it is back", || named(&two, "shop").is_some());
    assert_ne!(named(&two, "shop").unwrap()["id"], number);
    eventually("it has its conversation", || has(&two));
    fs::remove_file(&file).unwrap();
    two.run(&["conversation", "open", "own"]);
    assert!(file.exists());

    // Whoever keeps it for itself has a local project, and that shows nothing to the one in the account.
    two.run(&["tab", "new", "shop", "--", "sleep", "100"]);
    one.call(&["project", "local", "shop"]);
    let is_local = || named(&two, "shop").unwrap().get("local").is_none();
    eventually("it is only there", is_local);
    eventually("what it had is still there", || has(&two));
}

#[test]
fn a_project_gets_another_name_or_becomes_local() {
    let (one, two) = (Home::new(), Home::new());
    let (first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);

    // Projects of today: one gets its small folder now, and the name of the other is taken there.
    two.call(&["project", "new", "shop", "--local"]);
    one.call(&["project", "new", "shop", "--local"]);
    fs::create_dir(one.path.join("code")).unwrap();
    let code = one.path.join("code");
    one.call(&["project", "open", code.to_str().unwrap()]);
    one.call(&["project", "local", "code", "--off"]);
    one.call(&["project", "local", "shop", "--off"]);
    let theirs = folder(&two, "code");
    eventually("its file is there", || theirs.join("README.md").exists());
    folder(&two, "shop 2");
    eventually("the name is the same", || named(&one, "shop 2").is_some());
    assert!(folder(&one, "code").join("README.md").exists());

    // What happens while the other one is off, or this one has no way out, arrives later.
    second.kill();
    one.call(&["project", "rename", "shop 2", "store"]);
    eventually("the account hears it", || {
        cloud.names().contains(&"store".to_owned())
    });
    one.call(&["project", "local", "code"]);
    eventually("the account has one", || cloud.names() == ["store"]);
    let second = two.serve();
    eventually("the second one has the name", || {
        named(&two, "store").is_some() && named(&two, "code").is_none()
    });
    assert!(theirs.join("README.md").exists());
    assert_eq!(named(&one, "code").unwrap().get("local"), None);

    // In use there, it stays there, for itself.
    two.run(&["tab", "new", "store", "--", "sleep", "100"]);
    one.call(&["project", "local", "store"]);
    one.call(&["project", "remove", "store", "--delete-all-data"]);
    eventually("it is only there", || {
        cloud.names().is_empty() && named(&two, "store").unwrap().get("local").is_none()
    });
    // A new start brings nothing back.
    first.kill();
    second.kill();
    let (_first, _second) = (one.serve(), two.serve());
    for home in [&one, &two] {
        eventually("it is connected again", || {
            home.call(&["cloud", "show"])["connection"] == "connected"
        });
    }
    assert_eq!(named(&one, "store"), None);
    assert_eq!(projects(&two).len(), 2);
}

#[test]
fn a_project_that_becomes_local_before_the_account_answered_leaves_it() {
    let home = Home::new();
    let _server = home.serve();
    let cloud = Cloud::start(&home);
    cloud.first_joins(&home);
    home.call(&["project", "new", "shop", "--local"]);
    cloud.is_slow();
    home.call(&["project", "local", "shop", "--off"]);
    eventually("the account has it", || cloud.names() == ["shop"]);
    // So more than one list that still has the project is on its way.
    home.call(&["project", "new", "other"]);
    eventually("the account has both", || cloud.names().len() == 2);
    thread::scope(|threads| {
        let says = threads.spawn(|| home.kea(&["project", "local", "shop"]));
        eventually("it left the account", || cloud.names() == ["other"]);
        assert!(!says.is_finished(), "nobody said yet that it is gone");
        cloud.is_fast();
        let said = says.join().unwrap();
        assert!(said.status.success() && said.stderr.is_empty(), "{said:?}");
    });
    assert_eq!(cloud.names(), ["other"]);
    assert_eq!(projects(&home).len(), 2);
    assert!(named(&home, "shop").unwrap()["cloud"].is_null());
}

#[test]
fn a_project_that_becomes_local_without_a_network_says_that_the_account_still_has_it() {
    let home = Home::new();
    let server = home.serve();
    let cloud = Cloud::start(&home);
    cloud.first_joins(&home);
    home.call(&["project", "new", "shop", "--local"]);
    cloud.is_slow();
    home.call(&["project", "local", "shop", "--off"]);
    eventually("the account has it", || cloud.names() == ["shop"]);
    // It never heard that the account has it.
    cloud.account.lock().unwrap().is_first_away = true;
    let (server, known) = is_away(&cloud, &home, server);
    let waits = || home.call(&["cloud", "show"])["waits"].to_string();
    for _ in 0..2 {
        let said = home.kea(&["project", "local", "shop"]);
        let notice = String::from_utf8(said.stderr).unwrap();
        assert!(said.status.success(), "{notice}");
        assert!(
            notice.contains("still in your Cloudflare account"),
            "{notice}"
        );
        assert!(waits().contains("shop: "), "{}", waits());
    }
    {
        let mut account = cloud.account.lock().unwrap();
        (account.is_first_away, account.held) = (false, None);
    }
    let _server = is_back(&cloud, &home, (server, known));
    eventually("it left the account", || cloud.names().is_empty());
    eventually("nothing waits", || waits() == "[]");
    assert_eq!(projects(&home).len(), 1);
}

fn is_archived(home: &Home, name: &str) -> bool {
    let all = home.call(&["project", "list", "--archived"])["projects"].take();
    let mut all = all.as_array().unwrap().iter();
    all.any(|one| one["name"] == name)
}

#[test]
fn a_project_is_archived_on_each_computer_and_comes_back_with_all_it_had() {
    let (one, two) = (Home::new(), Home::new());
    let (claude, _) = says_one_turn(&two);
    let (_first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop"]);
    let (here, there) = (folder(&one, "shop"), folder(&two, "shop"));
    fs::write(here.join("notes.md"), "Red socks").unwrap();
    let has_notes = || has(&here, "notes.md", "Red socks") && has(&there, "notes.md", "Red socks");
    eventually("both have the notes", has_notes);
    two.call(&["project", "new", "last"]);
    folder(&one, "last");
    for home in [&one, &two] {
        home.call(&["project", "move", "shop", "--after", "last"]);
    }
    let prices = new_task(&one, "Prices");
    one.call(&["task", "reply", &prices.to_string(), "Half of them"]);
    let read = |home: &Home| home.run(&["task", "read", &prices.to_string()]);
    let is_there = || !task(&two, prices).is_null() && !read(&two)["thread"].is_null();
    eventually("the other one has the task", is_there);
    two.run(&["tab", "new", "shop", "--", &claude]);
    let has_talk = || {
        let list = two.run(&["conversation", "list", "shop"]);
        list["conversations"].as_array().unwrap().len() == 1
    };
    eventually("the conversation is saved", has_talk);
    // Each computer runs something of it.
    one.run(&["tab", "new", "shop", "--", "sleep", "100"]);
    let own = [
        "tab",
        "new",
        "shop",
        "--task",
        &prices.to_string(),
        "--",
        "sleep",
        "100",
    ];
    two.run(&own);
    eventually("both have it", || task(&one, prices)["state"] == "working");
    let numbers = [&one, &two].map(|home| named(home, "shop").unwrap()["id"].clone());

    let done = one.run(&["project", "archive", "shop", "--open", "end"]);
    assert_eq!(done, json!({}));
    assert!(is_archived(&one, "shop") && named(&one, "shop").is_none());
    eventually("the other one ended its panes", || {
        is_archived(&two, "shop")
    });
    for home in [&one, &two] {
        let shown = home.run(&["project", "show", "shop"])["project"].take();
        assert_eq!((&shown["tabs"], &shown["hidden"]), (&json!([]), &json!([])));
        assert_eq!(tasks(home).len(), 0);
        assert_eq!(read(home)["thread"][0]["text"], "Half of them");
    }
    assert!(has_talk() && cloud.has("Prices", "working"));
    assert_eq!(cloud.names(), ["shop", "last"]);

    // The other one is off while it comes back, and while it goes again.
    second.kill();
    one.call(&["project", "unarchive", "shop"]);
    let second = two.serve();
    eventually("it is back there", || named(&two, "shop").is_some());
    let own = two.run(&["tab", "new", "shop", "--", "sleep", "100"])["pane"].to_string();
    second.kill();
    one.run(&["project", "archive", "shop", "--open", "end"]);
    let _second = two.serve();
    eventually("it went there too", || is_archived(&two, "shop"));
    two.fails(&["capture", &own]);

    // Either one brings it back.
    two.call(&["project", "unarchive", "shop"]);
    eventually("it is back", || named(&one, "shop").is_some());
    for (home, number) in [&one, &two].into_iter().zip(numbers) {
        assert_eq!(named(home, "shop").unwrap()["id"], number);
        let names: Vec<_> = projects(home)
            .iter()
            .map(|one| one["name"].clone())
            .collect();
        assert_eq!(names, ["last", "shop"]);
        assert_eq!(read(home)["thread"][0]["text"], "Half of them");
        assert_eq!(home.call(&["cloud", "show"])["waits"], json!([]));
    }
    assert!(has_talk());
    assert!(has_notes());
}

#[test]
fn a_project_that_is_archived_without_a_network_is_archived_everywhere_later() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop"]);
    folder(&two, "shop");
    let away = is_away(&cloud, &two, second);
    let said = two.kea(&["project", "archive", "shop"]);
    let notice = String::from_utf8(said.stderr).unwrap();
    assert!(said.status.success(), "{notice}");
    assert!(
        notice.contains("your other computers do not know it yet"),
        "{notice}"
    );
    let waits = || two.call(&["cloud", "show"])["waits"].to_string();
    assert!(waits().contains("shop: "), "{}", waits());
    assert!(named(&one, "shop").is_some());
    let _second = is_back(&cloud, &two, away);
    eventually("the first one has it", || is_archived(&one, "shop"));
    eventually("nothing waits", || waits() == "[]");
}

#[test]
fn an_old_worker_refuses_to_archive_and_a_new_one_does_it() {
    let one = Home::new();
    let _server = one.serve();
    let cloud = Cloud::start(&one);
    cloud.account.lock().unwrap().is_old = true;
    cloud.first_joins(&one);
    one.call(&["project", "new", "shop"]);
    let pane = one.run(&["tab", "new", "shop", "--", "sleep", "100"])["pane"].to_string();
    let (_, _, why) = one.fails(&["project", "archive", "shop", "--open", "end"]);
    assert!(why.contains("kea cloud login"), "{why}");
    one.run(&["capture", &pane]);
    // A local one needs no account.
    one.call(&["project", "new", "bar", "--local"]);
    one.call(&["project", "archive", "bar"]);
    {
        let mut account = cloud.account.lock().unwrap();
        (account.is_old, account.cuts) = (false, 1);
    }
    let archive = || {
        one.kea(&["project", "archive", "shop", "--open", "end"])
            .status
            .success()
    };
    eventually("the new one takes it", archive);
    assert_eq!(cloud.account.lock().unwrap().archived.len(), 1);
}

/// What the account still has of the project with this ID.
fn left_of(cloud: &Cloud, id: &str) -> Vec<String> {
    let account = cloud.account.lock().unwrap();
    let mut left = Vec::new();
    if account.projects.iter().any(|(own, ..)| own == id) {
        left.push("the project".to_owned());
    }
    let tasks = account.tasks.iter().filter(|row| row["project"] == *id);
    left.extend(tasks.map(Value::to_string));
    if cloud.repositories.join(id).exists() {
        left.push("the repository".to_owned());
    }
    left
}

fn conversations_of(home: &Home, project: &Value) -> PathBuf {
    let all = home.folder().join("conversations");
    all.join(project["id"].to_string())
}

const ALL: [&str; 6] = [
    "project",
    "remove",
    "shop",
    "--open",
    "end",
    "--delete-all-data",
];

#[test]
fn all_of_a_removed_project_goes_on_each_computer_and_in_the_account() {
    let (one, two) = (Home::new(), Home::new());
    let says = [&one, &two].map(says_one_turn);
    let (_first, _second) = (one.serve(), two.serve());
    let cloud = with_shop(&one);
    joins(&one, &two);
    one.call(&["project", "new", "last"]);
    let folders = [&one, &two].map(|home| ["shop", "last"].map(|name| folder(home, name)));
    for folder in &folders[0] {
        fs::write(folder.join("notes.md"), "Red socks").unwrap();
    }
    eventually("both have the notes", || {
        let mut all = folders.iter().flatten();
        all.all(|folder| has(folder, "notes.md", "Red socks"))
    });
    let prices = new_task(&one, "Prices");
    one.call(&["task", "reply", &prices.to_string(), "Half of them"]);
    let other = one.call(&["task", "create", "Other", "--project", "last"])["task"].take();
    let other = other.as_u64().unwrap();
    one.call(&["task", "reply", &other.to_string(), "All of them"]);
    eventually("the other one has both tasks", || {
        !task(&two, prices).is_null() && !task(&two, other).is_null()
    });
    // Each computer has code of it, runs something of it, and saved a conversation of each project.
    for (home, (claude, _)) in [&one, &two].into_iter().zip(&says) {
        let code = home.path.join("code");
        fs::create_dir(&code).unwrap();
        fs::write(code.join("main.rs"), "mine").unwrap();
        home.call(&["folder", "add", "shop", code.to_str().unwrap()]);
        for name in ["shop", "last"] {
            home.run(&["tab", "new", name, "--", claude]);
            eventually("the conversation is saved", || {
                let list = home.run(&["conversation", "list", name]);
                list["conversations"].as_array().unwrap().len() == 1
            });
        }
        home.run(&["tab", "new", "shop", "--", "sleep", "100"]);
    }
    let saved = [&one, &two].map(|home| {
        ["shop", "last"].map(|name| conversations_of(home, &named(home, name).unwrap()))
    });
    assert!(saved.iter().flatten().all(|folder| folder.exists()));
    let id = named(&one, "shop").unwrap()["cloud"].take();
    let id = id.as_str().unwrap();
    assert!(left_of(&cloud, id).len() >= 3);

    let said = one.kea(&ALL);
    assert!(said.status.success() && said.stderr.is_empty(), "{said:?}");
    assert_eq!(left_of(&cloud, id), [] as [&str; 0]);
    assert!(named(&one, "shop").is_none());
    eventually("the other one has it no more", || {
        named(&two, "shop").is_none()
    });
    for (at, home) in [&one, &two].into_iter().enumerate() {
        assert!(!folders[at][0].exists() && !saved[at][0].exists());
        assert!(task(home, prices).is_null());
        let words = fs::read_to_string(home.folder().join("work.json")).unwrap();
        assert!(!words.contains("Half of them") && words.contains("All of them"));
        assert_eq!(home.call(&["cloud", "show"])["waits"], json!([]));
        // The code, the own files of the agents, and the other project have all.
        assert!(has(&home.path.join("code"), "main.rs", "mine") && says[at].1.exists());
        assert!(has(&folders[at][1], "notes.md", "Red socks") && saved[at][1].exists());
        assert_eq!(task(home, other)["title"], "Other");
    }
    assert_eq!(cloud.names(), ["last"]);
    let account = cloud.account.lock().unwrap();
    assert_eq!(account.tasks.len(), 1);
    assert_eq!(account.tasks[0]["body"]["title"], "Other");
    assert_eq!(account.entries.len(), 1);
    assert_eq!(account.entries[0]["body"]["text"], "All of them");
}

/// Kea made the repository of its small folder, so code that somebody wrote there goes with it.
#[test]
fn the_question_for_a_remote_project_counts_the_code_in_its_small_folder() {
    let home = Home::new();
    let _server = home.serve();
    let _cloud = with_shop(&home);
    let folder = folder(&home, "shop");
    fs::write(folder.join("plan.md"), "Red socks").unwrap();
    let ask = || home.run(&["project", "remove", "shop", "--open", "ask"]);
    assert!(ask()["others"].is_null());
    fs::create_dir(folder.join("src")).unwrap();
    for name in ["main.rs", "lib.rs"] {
        fs::write(folder.join("src").join(name), "mine").unwrap();
    }
    eventually("Kea made the repository", || {
        folder.join(".git/kea").exists()
    });
    assert_eq!(ask()["others"], "2 other files in ~/kea/shop");
    let (_, _, why) = home.fails(&["project", "remove", "shop"]);
    let line = "\n- 2 other files in ~/kea/shop, counted on this computer\n";
    assert!(why.contains(line), "{why}");
    home.run(&ALL);
    assert!(!folder.exists());
}

/// The other computer was off, and has more than anybody else knows of.
#[test]
fn a_computer_that_was_off_removes_its_part_and_brings_nothing_back() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, second) = (one.serve(), two.serve());
    let cloud = with_shop(&one);
    joins(&one, &two);
    let there = folder(&two, "shop");
    eventually("its file is there", || there.join("README.md").exists());
    let id = named(&one, "shop").unwrap()["cloud"].take();
    // Without a network it goes on with the project.
    {
        let mut account = cloud.account.lock().unwrap();
        account.computers.clear();
        account.cuts += 1;
    }
    eventually("it is away", || {
        two.call(&["cloud", "show"])["connection"] == "refused"
    });
    fs::write(there.join("late.md"), "late").unwrap();
    two.call(&["project", "rename", "shop", "late"]);
    let late = two.call(&["task", "create", "Late", "--project", "late"])["task"].take();
    two.run(&["tab", "new", "late", "--", "sleep", "100"]);
    second.kill();
    eventually("the first one is back", || {
        one.call(&["cloud", "show"])["connection"] == "connected"
    });
    one.run(&ALL);

    let _second = two.serve();
    joins(&one, &two);
    eventually("it goes there", || projects(&two).is_empty());
    assert!(!there.exists() && task(&two, late.as_u64().unwrap()).is_null());
    assert_eq!(left_of(&cloud, id.as_str().unwrap()), [] as [&str; 0]);
    assert!(cloud.names().is_empty() && projects(&one).is_empty());
}

#[test]
fn a_project_that_is_removed_without_a_network_goes_everywhere_later() {
    let (one, two) = (Home::new(), Home::new());
    let (first, _second) = (one.serve(), two.serve());
    let cloud = with_shop(&one);
    joins(&one, &two);
    let (here, there) = (folder(&one, "shop"), folder(&two, "shop"));
    let id = named(&one, "shop").unwrap()["cloud"].take();
    cloud.account.lock().unwrap().is_first_away = true;
    let away = is_away(&cloud, &one, first);
    let said = one.kea(&ALL);
    let notice = String::from_utf8(said.stderr).unwrap();
    assert!(said.status.success(), "{notice}");
    assert!(notice.contains("Kea goes on by itself"), "{notice}");
    assert!(!here.exists() && there.exists());
    let waits = || one.call(&["cloud", "show"])["waits"].to_string();
    assert!(waits().contains("shop: it is removed here"), "{}", waits());

    cloud.account.lock().unwrap().is_first_away = false;
    let _first = is_back(&cloud, &one, away);
    eventually("it goes everywhere", || {
        projects(&two).is_empty() && projects(&one).is_empty() && !there.exists()
    });
    assert_eq!(left_of(&cloud, id.as_str().unwrap()), [] as [&str; 0]);
    assert_eq!(waits(), "[]");
}

#[test]
fn a_repository_that_cannot_be_deleted_is_named_and_the_same_command_goes_on() {
    let home = Home::new();
    let _server = home.serve();
    let cloud = with_shop(&home);
    let id = named(&home, "shop").unwrap()["cloud"].take();
    let id = id.as_str().unwrap();
    eventually("the repository is there", || left_of(&cloud, id).len() == 2);
    cloud.account.lock().unwrap().keeps = Some("INTERNAL_ERROR: later".to_owned());
    let said = home.kea(&ALL);
    let notice = String::from_utf8(said.stderr).unwrap();
    assert!(notice.contains("INTERNAL_ERROR: later"), "{notice}");
    assert_eq!(left_of(&cloud, id), ["the repository"]);
    assert_eq!(named(&home, "shop").unwrap()["stage"], "removed");

    cloud.account.lock().unwrap().keeps = None;
    let said = home.kea(&ALL);
    assert!(said.status.success() && said.stderr.is_empty(), "{said:?}");
    assert_eq!(left_of(&cloud, id), [] as [&str; 0]);
    assert!(projects(&home).is_empty());
}

#[test]
fn an_old_worker_refuses_to_remove_before_anything_ends() {
    let home = Home::new();
    let _server = home.serve();
    let cloud = Cloud::start(&home);
    cloud.account.lock().unwrap().is_old = true;
    cloud.first_joins(&home);
    home.call(&["project", "new", "shop"]);
    let folder = folder(&home, "shop");
    let pane = home.run(&["tab", "new", "shop", "--", "sleep", "100"])["pane"].to_string();
    let (_, _, why) = home.fails(&ALL);
    assert!(why.contains("kea cloud login"), "{why}");
    home.run(&["capture", &pane]);
    assert!(folder.exists() && cloud.names() == ["shop"]);
    // A local one needs no account.
    home.call(&["project", "new", "bar", "--local"]);
    home.call(&["project", "remove", "bar", "--delete-all-data"]);
    assert_eq!(projects(&home).len(), 1);
}

/// Three write the same file at once. Two are joins, so one that loses is always one that says so.
#[test]
fn a_computer_joins_while_what_it_agreed_on_is_written() {
    let home = Home::new();
    let _server = home.serve();
    let cloud = Cloud::start(&home);
    cloud.first_joins(&home);
    // Whoever writes the file stands still until somebody reads here.
    let new = home.folder().join("cloud.json.new");
    eventually("the place is free", || {
        let made = Command::new("mkfifo").arg(&new).output();
        made.unwrap().status.success()
    });
    home.call(&["project", "new", "shop"]);
    // Only the fault needs these pauses to show: all must stand there.
    let pause = || thread::sleep(Duration::from_millis(300));
    pause();
    thread::scope(|threads| {
        let join = || home.kea(&["cloud", "join", &cloud.code()]);
        let joins = [threads.spawn(join), threads.spawn(join)];
        pause();
        fs::read(&new).unwrap();
        for joined in joins.map(|one| one.join().unwrap()) {
            assert!(joined.status.success(), "{joined:?}");
        }
    });
    eventually("the account has it", || cloud.names() == ["shop"]);
}

#[test]
fn a_place_for_guests_of_a_local_project_stays_apart_from_an_old_copy_in_the_account() {
    let (far, _server) = screens::home();
    let back = Back::new(&far);
    let lead = back.near_pane();
    let (code, _, errors) = near_asks(&back.near, lead, "tab", "tab new --on pc");
    assert_eq!(code, 0, "{errors}");
    let guests = || {
        let mut all = projects(&far).into_iter();
        all.find(|one| !one["guest_of"].is_null())
    };
    let place = guests().unwrap();
    let of = &place["guest_of"];
    let origin = format!(
        "{}:{}",
        of["machine"].as_str().unwrap(),
        of["project"]["id"]
    );

    // That computer brought it, and then went to another account and made it local there.
    let cloud = Cloud::start(&far);
    let old = ("a".repeat(32), "here".to_owned(), None, origin);
    cloud.account.lock().unwrap().projects.push(old);
    cloud.first_joins(&far);
    let copy = || {
        projects(&far)
            .into_iter()
            .find(|one| one["cloud"].is_string())
    };
    eventually("the copy is there", || copy().is_some());
    let now = guests().expect("the place is still one for guests");
    assert_eq!((&now["id"], &now["tabs"]), (&place["id"], &place["tabs"]));
    assert_eq!(copy().unwrap()["name"], "here");
}

fn tasks(home: &Home) -> Vec<Value> {
    let all = home.call(&["task", "list"])["tasks"].take();
    serde_json::from_value(all).unwrap()
}

fn task(home: &Home, id: u64) -> Value {
    let found = tasks(home).into_iter().find(|one| one["id"] == id);
    found.unwrap_or_default()
}

/// A computer with the project "shop" in the account.
fn with_shop(home: &Home) -> Cloud {
    let cloud = Cloud::start(home);
    cloud.first_joins(home);
    home.call(&["project", "new", "shop"]);
    folder(home, "shop");
    cloud
}

fn new_task(home: &Home, title: &str) -> u64 {
    let new = home.call(&["task", "create", title, "--project", "shop"]);
    new["task"].as_u64().unwrap()
}

impl Cloud {
    fn has(&self, title: &str, state: &str) -> bool {
        let account = self.account.lock().unwrap();
        let is_it =
            |row: &Value| row["body"]["title"] == title && row["body"]["state"]["is"] == state;
        account.tasks.iter().any(is_it)
    }
}

/// An orchestrator makes a task and starts its worker at once. The account answers later than that.
#[test]
fn changes_of_a_task_that_follow_each_other_at_once_all_count() {
    let home = Home::new();
    let _server = home.serve();
    let cloud = with_shop(&home);
    let slow = cloud.account.lock().unwrap();
    let prices = new_task(&home, "Prices");
    let socks = new_task(&home, "Socks");
    let is = |id: u64, state: &str| task(&home, id)["state"] == state;
    let start =
        |id: u64| home.call(&["tab", "new", "shop", "--task", &id.to_string(), "--", "cat"]);
    thread::scope(|all| {
        let commands = [
            all.spawn(move || start(prices)),
            all.spawn(move || start(socks)),
        ];
        eventually("both have a worker", || {
            is(prices, "working") && is(socks, "working")
        });
        // The third change of one of them, while the second one still waits.
        let done = all.spawn(|| home.call(&["task", "complete", &socks.to_string()]));
        eventually("one is completed", || is(socks, "done"));
        drop(slow);
        for command in commands {
            command.join().unwrap();
        }
        done.join().unwrap();
    });
    eventually("the account has the last ones", || {
        cloud.has("Prices", "working") && cloud.has("Socks", "done")
    });
    assert!(is(prices, "working") && is(socks, "done"));
}

#[test]
fn changes_of_a_task_without_a_network_all_count_later() {
    let home = Home::new();
    let server = home.serve();
    let cloud = with_shop(&home);
    // The connection ends before the account answers about the new task.
    let mut slow = cloud.account.lock().unwrap();
    let id = new_task(&home, "Prices");
    server.kill();
    slow.is_first_away = true;
    drop(slow);
    let server = home.serve();
    let late = new_task(&home, "Late");
    for id in [id, late] {
        home.call(&["tab", "new", "shop", "--task", &id.to_string(), "--", "cat"]);
        home.call(&["task", "complete", &id.to_string()]);
    }
    server.kill();
    cloud.account.lock().unwrap().is_first_away = false;
    let _server = home.serve();
    eventually("the account has the last ones", || {
        cloud.has("Prices", "done") && cloud.has("Late", "done")
    });
    for id in [id, late] {
        assert_eq!(task(&home, id)["state"], "done");
    }
}

#[test]
fn only_one_of_two_computers_gets_a_task_that_both_take_at_once() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, _second) = (one.serve(), two.serve());
    let cloud = with_shop(&one);
    joins(&one, &two);
    folder(&two, "shop");
    let workers = [(&one, agent(&one)), (&two, agent(&two))];
    let id = new_task(&one, "Prices");
    eventually("the task is there", || task(&two, id)["state"] == "next");
    let slow = cloud.account.lock().unwrap();
    let said = thread::scope(|all| {
        let takes = workers.map(|(home, pane)| {
            all.spawn(move || does(home, pane, &format!("task claim {id}")).to_string())
        });
        eventually("each took it", || {
            workers
                .iter()
                .all(|(home, _)| task(home, id)["state"] == "working")
        });
        drop(slow);
        takes.map(|take| take.join().unwrap())
    });
    let refused = said
        .iter()
        .filter(|said| said.contains("another computer changed task"));
    assert_eq!(refused.count(), 1, "{said:?}");
    let is_there = |home: &Home| task(home, id).get("does_there").is_some();
    eventually("both know who has it", || is_there(&one) != is_there(&two));
}

#[test]
fn a_task_is_the_same_on_each_computer_also_when_one_was_off() {
    let (one, two) = (Home::new(), Home::new());
    let (first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop"]);
    folder(&two, "shop");
    let (lead, worker) = (agent(&one), agent(&two));
    assert_eq!(lead, worker, "another pane with the same number");
    called(&one, lead, "checkout", "claude-code");
    called(&two, worker, "taxes", "pi");
    let new = does(&one, lead, "task create 'Prices with tax'");
    let id = new["task"].as_u64().unwrap();
    eventually("the task is there", || task(&two, id)["state"] == "next");
    assert_eq!(does(&two, worker, &format!("task claim {id}")), json!({}));
    eventually("the first one sees who does it", || {
        task(&one, id)["does_there"]["pane"] == worker
    });
    // Each knows the other one by its name and its kind, and its own one still when the task came back.
    let who = |of: &Value| (of["name"].clone(), of["app"].clone());
    let (checkout, taxes) = (
        (json!("checkout"), json!("claude-code")),
        (json!("taxes"), json!("pi")),
    );
    assert_eq!(who(&task(&one, id)["does_there"]), taxes);
    assert_eq!(who(&task(&two, id)["from_there"]), checkout);
    assert_eq!(who(&task(&one, id)["gave"]), checkout);
    does(&two, worker, &format!("task reply {id} 'My plan'"));
    let wrote = |home: &Home| home.call(&["task", "read", &id.to_string()])["thread"][0].clone();
    eventually("the note arrives", || !wrote(&one).is_null());
    assert_eq!(who(&wrote(&one)["from_there"]), taxes);
    let takes = format!("task claim {id}");
    let other = agent(&one);
    let refused = does(&one, other, &takes).to_string();
    assert!(refused.contains("task_state"), "{refused}");
    assert_eq!(task(&two, id)["state"], "working");

    // The giver was off, and hears it when it is back.
    first.kill();
    let done = format!("task complete {id} 'All 30 are right.'");
    assert_eq!(does(&two, worker, &done), json!({}));
    let first = one.serve();
    eventually("the result arrives", || task(&one, id)["state"] == "done");
    let shown = one.call(&["task", "read", &id.to_string()]);
    assert_eq!(shown["task"]["report"], "All 30 are right.");
    let is_done = format!("task {id} \"Prices with tax\" is completed");
    let hears = |home: &Home, text: &str| {
        let all = lines(home, lead);
        all.iter().filter(|line| line.contains(text)).count()
    };
    eventually("its giver gets a line", || hears(&one, &is_done) == 1);
    assert_eq!(hears(&two, &is_done), 0);

    // Both take the same one while they are apart. One counts, and both know which.
    let socks = one.call(&["task", "create", "Socks", "--project", "shop"])["task"].take();
    let socks = socks.as_u64().unwrap();
    eventually("the task is there", || task(&two, socks)["state"] == "next");
    first.kill();
    second.kill();
    let apart = cloud.account.lock().unwrap();
    let (_first, second) = (one.serve(), two.serve());
    for (home, pane) in [(&one, lead), (&two, worker)] {
        assert_eq!(does(home, pane, &format!("task claim {socks}")), json!({}));
    }
    // Without a network, no two of them give the same number.
    let shop = |home: &Home, title: &str| {
        let new = home.call(&["task", "create", title, "--project", "shop"]);
        new["task"].as_u64().unwrap()
    };
    let new = [(shop(&one, "Red"), "Red"), (shop(&two, "Blue"), "Blue")];
    drop(apart);
    eventually("each has the same number on both", || {
        let is_it = |home: &Home| {
            new.iter()
                .all(|(id, title)| task(home, *id)["title"] == *title)
        };
        is_it(&one) && is_it(&two)
    });
    let is_there = |home: &Home| {
        let task = task(home, socks);
        assert_eq!(task["state"], "working");
        task.get("does_there").is_some()
    };
    eventually("one of them has it", || is_there(&one) != is_there(&two));
    let loser = if is_there(&one) { &one } else { &two };
    eventually("the other one hears it", || {
        hears(loser, &format!("task {socks}")) == 1
    });

    // Cancelled on one, it is gone on both.
    one.call(&["task", "cancel", &socks.to_string()]);
    eventually("it is gone", || task(&two, socks).is_null());

    // A message waits in the account for a computer that is off, and comes once.
    second.kill();
    let machine = cloud.account.lock().unwrap().machines.clone();
    let host = &machine[0].1;
    // Nothing leads to it now.
    let ssh = one.path.join("bin/ssh");
    fs::create_dir(ssh.parent().unwrap()).unwrap();
    fs::write(&ssh, "#!/bin/sh\nexit 255\n").unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!("export PATH='{}':$PATH", ssh.parent().unwrap().display());
    one.run(&["pane", "send", &lead.to_string(), &path, "--enter"]);
    let send = format!("send --on '{host}' {worker} 'Is the price list there?'");
    assert_eq!(does(&one, lead, &send)["state"], "waiting");
    eventually("the account has it", || {
        cloud.account.lock().unwrap().mail.len() == 1
    });
    let second = two.serve();
    eventually("it arrives", || hears(&two, "price list") == 1);
    eventually("the account forgets it", || {
        cloud.account.lock().unwrap().mail.is_empty()
    });
    second.kill();
    let _second = serve_faster(&two, 60);
    eventually("it is connected again", || {
        two.call(&["cloud", "show"])["connection"] == "connected"
    });
    assert_eq!(hears(&two, "price list"), 1);

    // Only the server of the pane that does a task sees that its agent ended. The giver hears it all the same.
    let new = does(&one, lead, "task create 'Shoes'");
    let shoes = new["task"].as_u64().unwrap();
    eventually("the task is there", || {
        task(&two, shoes)["title"] == "Shoes"
    });
    assert_eq!(
        does(&two, worker, &format!("task claim {shoes}")),
        json!({})
    );
    two.run(&["pane", "end", &worker.to_string()]);
    let ended = format!("task {shoes} \"Shoes\" is not completed, and its agent ended");
    eventually("its giver hears that", || hears(&one, &ended) == 1);
}

/// Without a network. It goes on alone, until `is_back`.
fn is_away(cloud: &Cloud, home: &Home, server: Server) -> (Server, BTreeSet<String>) {
    server.kill();
    let known = std::mem::take(&mut cloud.account.lock().unwrap().computers);
    let server = home.serve();
    eventually("it is alone", || {
        home.call(&["cloud", "show"])["connection"] == "refused"
    });
    (server, known)
}

fn is_back(cloud: &Cloud, home: &Home, (server, known): (Server, BTreeSet<String>)) -> Server {
    server.kill();
    cloud.account.lock().unwrap().computers = known;
    home.serve()
}

#[test]
fn a_result_that_does_not_count_still_comes_to_who_gave_the_task() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop"]);
    folder(&two, "shop");
    let (lead, worker) = (agent(&one), agent(&two));
    let of_lead = does(&one, lead, "task create Prices")["task"]
        .as_u64()
        .unwrap();
    let of_person = one.call(&["task", "create", "Socks", "--project", "shop"])["task"].take();
    let of_person = of_person.as_u64().unwrap();
    for id in [of_lead, of_person] {
        eventually("the task is there", || !task(&two, id).is_null());
        assert_eq!(does(&two, worker, &format!("task claim {id}")), json!({}));
        eventually("one sees it", || task(&one, id)["state"] == "working");
    }

    let away = is_away(&cloud, &two, second);
    for id in [of_lead, of_person] {
        let done = format!("task complete {id} 'Report {id}'");
        assert_eq!(does(&two, worker, &done), json!({}));
    }
    one.call(&["task", "release", &of_lead.to_string()]);
    one.call(&["task", "cancel", &of_person.to_string()]);
    let _second = is_back(&cloud, &two, away);

    eventually("the one that was freed is free on both", || {
        task(&two, of_lead)["state"] == "next" && task(&one, of_lead)["state"] == "next"
    });
    let report = |id: u64| format!("Report {id}");
    eventually("its giver gets the report", || {
        lines(&one, lead)
            .iter()
            .any(|line| line.ends_with(&report(of_lead)))
    });
    eventually("the cancelled one is gone", || {
        task(&two, of_person).is_null()
    });
    // The person gave it.
    eventually("the person sees the report", || {
        let mut all = list(&two).into_iter();
        all.any(|one| {
            one["text"]
                .as_str()
                .is_some_and(|text| text.ends_with(&report(of_person)))
        })
    });
}

#[test]
fn a_task_that_only_a_newer_kea_can_read_comes_after_the_update() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop"]);
    folder(&two, "shop");
    second.kill();
    for title in ["Newer", "Later"] {
        one.call(&["task", "create", title, "--project", "shop"]);
        eventually("the account has it", || {
            let account = cloud.account.lock().unwrap();
            account
                .tasks
                .iter()
                .any(|row| row["body"]["title"] == title)
        });
    }
    let says = |word: &str| {
        let mut account = cloud.account.lock().unwrap();
        let mut rows = account.tasks.iter_mut();
        let row = rows.find(|row| row["body"]["title"] == "Newer").unwrap();
        row["body"]["state"]["is"] = json!(word);
    };
    let titles = || -> Vec<Value> {
        let all = tasks(&two).into_iter();
        all.map(|mut one| one["title"].take()).collect()
    };
    says("a word of a newer Kea");
    let second = two.serve();
    eventually("the later one is there", || titles() == ["Later"]);
    second.kill();
    // As if this Kea knew the word now.
    says("next");
    let _second = two.serve();
    eventually("both are there", || titles().len() == 2);
}

/// The lead is on the near computer and its helper on the far one, from when the project was local.
fn moves(is_far_away: bool) {
    let (far, server) = screens::home();
    let mut back = Back::new(&far);
    let lead = back.near_pane();
    let near_says = |back: &Back, words: &[&str]| -> Value {
        let out = back.near.kea(&[&["--json"], words].concat());
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let hears = |back: &Back, text: &str| {
        let all = near_says(back, &["messages"])["messages"].take();
        let all: Vec<Value> = serde_json::from_value(all).unwrap();
        let has = |one: &&Value| one["to"] == lead && one["text"].as_str().unwrap().contains(text);
        all.iter().filter(has).count()
    };
    let asks = |back: &Back, name: &str, command: &str| {
        let (code, said, errors) = near_asks(&back.near, lead, name, command);
        assert_eq!(code, 0, "{errors}");
        said
    };
    // The shell itself asks, as an agent does.
    let link = "\"$KEA_BIN\" message next --timeout 0";
    near_says(&back, &["pane", "send", &lead.to_string(), link, "--enter"]);
    let work = back.near.path.join("state/kea-near/work.json");
    eventually("the lead has a link", || {
        let saved = fs::read_to_string(&work).unwrap_or_default();
        saved.contains(&format!(r#""pane":{lead},"process""#))
    });
    let old = asks(&back, "old", "task create Old --on pc")["task"].take();
    let task_id = asks(&back, "new", "task create Prices --on pc")["task"].take();
    let task_id = task_id.as_u64().unwrap();
    let new = format!("tab new --task {task_id} --on pc");
    let helper = asks(&back, "helper", &new)["pane"].as_u64().unwrap();
    let kea = |name: &str, line: &str| in_far_pane(&far, helper, name, line);
    let process = kea("before", "echo $$");
    kea(
        "old",
        &format!("\"$KEA_BIN\" task claim {old} && \"$KEA_BIN\" task complete {old} ok"),
    );
    eventually("the lead hears of the old one", || {
        hears(&back, "\"Old\" is completed") == 1
    });
    assert_eq!(task(&far, task_id)["state"], "working");
    let place = projects(&far)
        .into_iter()
        .find(|one| !one["guest_of"].is_null());
    let place = place.unwrap();

    let cloud = Cloud::start(&far);
    let joined = near_says(&back, &["cloud", "join", &cloud.code()]);
    assert_eq!(joined["connection"], "connected", "{joined}");
    let command = near_says(&back, &["cloud", "invite"])["command"].take();
    let words: Vec<_> = command.as_str().unwrap().split(' ').collect();
    far.call(&words[1..]);
    let goes = |back: &Back| near_says(back, &["project", "local", "here", "--off"]);
    // What was in the account before it joined says nothing of a place that it had already.
    eventually("the far one knows the account", || {
        let saved = fs::read_to_string(far.folder().join("cloud.json")).unwrap_or_default();
        saved.contains(r#""known""#)
    });
    let server = if is_far_away {
        let away = is_away(&cloud, &far, server);
        goes(&back);
        eventually("the account has it", || cloud.names() == ["here"]);
        assert_eq!(named(&far, "here").unwrap()["guest_of"], place["guest_of"]);
        is_back(&cloud, &far, away)
    } else {
        goes(&back);
        server
    };
    let moved = || named(&far, "here").filter(|one| one["cloud"].is_string());
    eventually("the project is there", || moved().is_some());
    let now = moved().unwrap();
    assert!(now["guest_of"].is_null(), "{now}");
    assert_eq!((&now["id"], &now["tabs"]), (&place["id"], &place["tabs"]));
    assert_eq!(kea("after", "echo $$"), process);
    let same = task(&far, task_id);
    assert_eq!(
        (&same["state"], &same["pane"]),
        (&json!("working"), &json!(helper))
    );
    let near_tasks = |back: &Back| near_says(back, &["task", "list"])["tasks"].to_string();
    eventually("the lead has the task", || {
        near_tasks(&back).contains("Prices")
    });

    // A new start gets the whole list again.
    let count = projects(&far).len();
    server.kill();
    let _server = far.serve();
    eventually("it is connected again", || {
        far.call(&["cloud", "show"])["connection"] == "connected"
    });
    assert_eq!(
        (projects(&far).len(), moved().unwrap()),
        (count, now.clone())
    );
    kea("done", &format!("\"$KEA_BIN\" task complete {task_id} ok"));
    eventually("the lead hears it", || {
        hears(&back, "\"Prices\" is completed") == 1
    });

    // What the lead starts there now is in the project. Its computer is not in the account until that is done.
    back.server.take().unwrap().kill();
    cloud.account.lock().unwrap().is_first_away = true;
    back.server = Some(back.near.serve_again());
    let mut late = Value::Null;
    eventually("the far one can be reached again", || {
        let (code, said, _) = near_asks(&back.near, lead, "late", "task create Late --on pc");
        late = said["task"].clone();
        code == 0
    });
    assert_eq!(task(&far, late.as_u64().unwrap())["project"], now["id"]);
    eventually("the account has the task", || {
        let account = cloud.account.lock().unwrap();
        account
            .tasks
            .iter()
            .any(|row| row["body"]["title"] == "Late")
    });
    kea(
        "late",
        &format!("\"$KEA_BIN\" task claim {late} && \"$KEA_BIN\" task complete {late} ok"),
    );
    assert_eq!(hears(&back, "\"Late\" is completed"), 0);
    back.server.take().unwrap().kill();
    cloud.account.lock().unwrap().is_first_away = false;
    back.server = Some(back.near.serve_again());
    eventually("the lead hears of the late one", || {
        hears(&back, "\"Late\" is completed") == 1
    });
    for title in ["Old", "Prices"] {
        assert_eq!(
            hears(&back, &format!("\"{title}\" is completed")),
            1,
            "{title}"
        );
    }
}

#[test]
fn a_helper_on_another_computer_goes_on_when_its_project_goes_to_the_account() {
    moves(false);
}

#[test]
fn a_helper_goes_on_when_its_computer_was_away_during_the_move() {
    moves(true);
}

/// Its thread, as somebody reads it.
fn texts(home: &Home, id: u64) -> Vec<String> {
    let shown = home.call(&["task", "read", &id.to_string()]);
    let all = shown["thread"].as_array().unwrap().iter();
    all.map(|one| one["text"].as_str().unwrap().to_owned())
        .collect()
}

fn hears(home: &Home, pane: u64, text: &str) -> usize {
    let all = lines(home, pane);
    all.iter().filter(|line| line.contains(text)).count()
}

#[test]
fn what_two_computers_write_in_a_thread_at_once_is_on_both_and_once() {
    let (one, two) = (Home::new(), Home::new());
    let (first, second) = (one.serve(), two.serve());
    let cloud = with_shop(&one);
    joins(&one, &two);
    folder(&two, "shop");
    let (lead, worker) = (agent(&one), agent(&two));
    let id = does(
        &one,
        lead,
        "task create Prices --done-when 'All 30 are right'",
    )["task"]
        .as_u64()
        .unwrap();
    eventually("the task is there", || !task(&two, id).is_null());
    assert_eq!(does(&two, worker, &format!("task claim {id}")), json!({}));
    let shown = two.call(&["task", "read", &id.to_string()]);
    assert_eq!(shown["task"]["done_when"], "All 30 are right");
    eventually("one sees it", || task(&one, id)["state"] == "working");

    // Neither hears the other one, and the first connection ends before any answer.
    let slow = cloud.account.lock().unwrap();
    for n in 0..3 {
        does(&one, lead, &format!("task reply {id} 'one {n}'"));
        does(&two, worker, &format!("task reply {id} 'two {n}'"));
    }
    let asked = does(&two, worker, &format!("task ask {id} 'Per line?'"))["entry"].clone();
    first.kill();
    drop(slow);
    let first = one.serve();
    let all = |home: &Home| texts(home, id);
    eventually("both have all of it", || {
        all(&one).len() == 7 && all(&two).len() == 7
    });
    assert_eq!(all(&one), all(&two), "in the same order");
    eventually("the giver hears the question", || {
        hears(&one, lead, "Per line?") == 1
    });
    assert_eq!(hears(&one, lead, "two "), 0, "a note wakes nobody");

    // The same number on both, so that the giver can answer it.
    does(&one, lead, &format!("task reply {asked} 'Per order.'"));
    eventually("the one that asked hears it", || {
        hears(&two, worker, "Per order.") == 1
    });
    assert_eq!(hears(&one, lead, "Per order."), 0);

    // A question that blocks is answered on the other computer, and so the task goes on here.
    let asks = does(&two, worker, &format!("task block {id} 'May I deploy?'"));
    eventually("one sees that it is blocked", || {
        task(&one, id)["on"]["question"] == asks["entry"]
    });
    eventually("the giver hears it", || {
        hears(&one, lead, "May I deploy?") == 1
    });
    does(&one, lead, &format!("task reply {} Yes.", asks["entry"]));
    eventually("it goes on, and its agent hears why", || {
        task(&two, id)["state"] == "working" && hears(&two, worker, "Yes.") == 1
    });

    // A new start brings nothing again.
    first.kill();
    second.kill();
    let (_first, _second) = (one.serve(), two.serve());
    does(&two, worker, &format!("task reply {id} 'Last.' --wake"));
    eventually("both have the last one", || {
        all(&one).len() == 11 && all(&two).len() == 11
    });
    for (home, pane, text) in [
        (&one, lead, "Per line?"),
        (&one, lead, "May I deploy?"),
        (&one, lead, "Last."),
        (&two, worker, "Per order."),
        (&two, worker, "Yes."),
    ] {
        eventually(text, || hears(home, pane, text) == 1);
    }

    one.call(&["task", "cancel", &id.to_string()]);
    eventually("it is gone", || task(&two, id).is_null());
}

#[test]
fn an_old_worker_and_an_old_kea_lose_nothing_of_a_task() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.account.lock().unwrap().is_old = true;
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop"]);
    folder(&two, "shop");
    let (lead, worker) = (agent(&one), agent(&two));
    let id = does(&one, lead, "task create Prices --done-when 'All are right'")["task"]
        .as_u64()
        .unwrap();
    eventually("the task is there", || !task(&two, id).is_null());
    does(&two, worker, &format!("task claim {id}"));
    let ask = two.kea(&["task", "reply", &id.to_string(), "Which?", "--wake"]);
    let said = String::from_utf8(ask.stderr).unwrap();
    assert!(said.contains("kea cloud login"), "{said}");
    eventually("the task itself goes on", || {
        task(&one, id)["state"] == "working"
    });
    assert_eq!(texts(&one, id), Vec::<String>::new());

    // The person updates the Worker.
    second.kill();
    {
        let mut account = cloud.account.lock().unwrap();
        account.is_old = false;
        account.cuts += 1;
        // An older Kea changed the task meanwhile, and does not know this field. A newer one wrote what this one
        // cannot read.
        let row = account.tasks.first_mut().unwrap();
        row["body"].as_object_mut().unwrap().remove("done_when");
        let task = row["id"].clone();
        let newer = json!({
            "t": "entry", "id": "new", "task": task, "seq": 0,
            "body": { "is": "picture", "number": 5, "since": 0, "text": "A picture", "from": null, "answers": ["Yes"] },
        });
        // Its sender has no name that Kea may write into a line. It must not end each connection.
        let wrong = json!({
            "t": "entry", "id": "wrong", "task": task, "seq": 0,
            "body": { "is": "note", "number": 6, "since": 0, "text": "Wrong",
                "from": { "machine": "0".repeat(32), "host": "no host" } },
        });
        account.seq += 3;
        let seq = account.seq;
        account.tasks[0]["seq"] = json!(seq);
        account.entries.extend([newer, wrong]);
        account.entries[0]["seq"] = json!(seq - 1);
        account.entries[1]["seq"] = json!(seq - 2);
    }
    let second = two.serve();
    eventually("what waited arrives", || texts(&one, id) == ["Which?"]);
    for home in [&one, &two] {
        let shown = home.call(&["task", "read", &id.to_string()]);
        assert_eq!(shown["task"]["done_when"], "All are right");
    }
    second.kill();
    cloud.account.lock().unwrap().entries[0]["body"]["is"] = json!("note");
    let _second = two.serve();
    eventually("after the update, it can read that too", || {
        texts(&two, id).contains(&"A picture".to_owned())
    });
}

/// Such as after an update here, while the other one sleeps.
#[test]
fn a_computer_that_is_away_is_still_known_after_a_restart() {
    let (here, server) = screens::home();
    let mut back = Back::new(&here);
    let pane = back.near_pane().to_string();
    let cloud = Cloud::start(&here);
    let joined = back.near.kea(&["cloud", "join", &cloud.code()]);
    assert!(joined.status.success(), "{joined:?}");
    let invited = back.near.kea(&["--json", "cloud", "invite"]);
    let command: Value = serde_json::from_slice(&invited.stdout).unwrap();
    let words: Vec<_> = command["command"].as_str().unwrap().split(' ').collect();
    here.call(&words[1..]);

    let computers = |server: &Server| server.client().state().computers;
    let list = || {
        let all = here.run(&["machine", "list"])["machines"].take();
        let all: Vec<Value> = serde_json::from_value(all).unwrap();
        let text = |one: &Value, name: &str| one[name].as_str().unwrap().to_owned();
        let all = all
            .iter()
            .map(|one| (text(one, "identity"), text(one, "connection")));
        all.collect::<Vec<_>>()
    };
    let is_away = || matches!(&list()[..], [(_, says)] if says.starts_with("away, last seen "));
    // It was there before this one joined the account.
    eventually(
        "the account says it",
        || matches!(&computers(&server)[..], [one] if one.seen.is_some()),
    );
    let id = list()[0].0.clone();
    back.server.take().unwrap().kill();
    eventually("it is away", is_away);
    let before = computers(&server);

    server.kill();
    let server = here.serve();
    assert_eq!(computers(&server), before);
    assert!(is_away() && list()[0].0 == id, "{:?}", list());
    eventually("this one is connected to the account", || {
        here.call(&["cloud", "show"])["connection"] == "connected"
    });
    let sent = back.there(&["send", &pane, "Is the price list there?"]);
    assert!(sent.status.success(), "{sent:?}");
    eventually("the account keeps the message", || {
        cloud.account.lock().unwrap().mail.len() == 1
    });

    back.server = Some(back.near.serve_again());
    eventually("it is back, once", || {
        list() == [(id.clone(), "connected from there".to_owned())]
    });
    eventually("it has the message", || {
        cloud.account.lock().unwrap().mail.is_empty()
    });

    // One that stops in peace writes down that the other one was there until now.
    let first = computers(&server)[0].seen;
    thread::sleep(Duration::from_millis(1100));
    here.run(&["server", "stop"]);
    drop(server);
    back.server.take().unwrap().kill();
    let server = here.serve();
    assert!(computers(&server)[0].seen > first);

    // One that left the account goes for good.
    {
        let mut account = cloud.account.lock().unwrap();
        account.machines.retain(|(machine, _)| *machine != id);
        let list = account.list();
        account.sockets.retain(|to| to.send(list.clone()).is_ok());
    }
    eventually("nobody knows it", || {
        computers(&server).is_empty() && list().is_empty()
    });
}

/// Two computers, a giver on the first one, and an agent on the second one that does its task.
fn giver_and_doer(is_old: bool) -> ([Home; 2], [Server; 2], Cloud, u64, u64, u64) {
    let (one, two) = (Home::new(), Home::new());
    let (first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    cloud.account.lock().unwrap().is_old = is_old;
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "new", "shop"]);
    folder(&two, "shop");
    let (lead, worker) = (agent(&one), agent(&two));
    let id = does(&one, lead, "task create Prices")["task"]
        .as_u64()
        .unwrap();
    eventually("the task is there", || !task(&two, id).is_null());
    does(&two, worker, &format!("task claim {id}"));
    eventually("one sees it", || task(&one, id)["state"] == "working");
    ([one, two], [first, second], cloud, lead, worker, id)
}

#[test]
fn with_an_old_worker_both_hear_that_a_question_blocks_a_task_and_that_it_goes_on() {
    let ([one, two], _servers, _cloud, lead, worker, id) = giver_and_doer(true);
    does(&two, worker, &format!("task block {id} 'May I deploy?'"));
    eventually("the giver hears it", || {
        hears(&one, lead, "is blocked") == 1
    });
    does(&one, lead, &format!("task unblock {id}"));
    eventually("the doer hears that it goes on", || {
        task(&two, id)["state"] == "working" && hears(&two, worker, "goes on") == 1
    });
}

/// At a new connection, the tasks come before the entries.
#[test]
fn a_giver_that_was_away_hears_a_question_that_blocks_its_task_once() {
    let ([one, two], [first, _second], _cloud, lead, worker, id) = giver_and_doer(false);
    first.kill();
    let asked = does(&two, worker, &format!("task block {id} 'May I deploy?'"))["entry"].clone();
    let _first = one.serve();
    eventually("the giver hears it", || {
        hears(&one, lead, "May I deploy?") == 1
    });
    does(&one, lead, &format!("task reply {asked} Yes"));
    eventually("it goes on", || task(&two, id)["state"] == "working");
    eventually("the doer hears why", || hears(&two, worker, "Yes") == 1);
    assert_eq!(hears(&one, lead, "May I deploy?"), 1);
    assert_eq!(hears(&one, lead, "is blocked"), 0);
    assert_eq!(hears(&two, worker, "goes on"), 0);
}

/// There can be work on it that has no place on the other computers.
#[test]
fn a_window_that_knows_a_computer_only_from_the_account_hears_nothing_of_a_local_project() {
    let home = Home::new();
    let server = home.serve();
    let cloud = Cloud::start(&home);
    home.call(&["cloud", "join", &cloud.code()]);
    let mut window = server.client();
    window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
    let mut heard = vec![window.changed()];

    home.call(&["project", "new", "shop"]);
    home.call(&["project", "new", "secret", "--local"]);
    for (project, name) in [("shop", "prices"), ("secret", "secret-tab")] {
        let says = format!(
            r"printf '\033]7501;state=blocked:app={name}\033\\'; {} notify send {name}; exec sleep 1000",
            env!("CARGO_BIN_EXE_kea")
        );
        home.call(&[
            "tab", "new", project, "--name", name, "--", "sh", "-c", &says,
        ]);
        home.call(&["task", "create", name, "--project", project]);
    }
    let state = || server.client().state();
    eventually("both tabs say all", || {
        let state = state();
        state.notifications.len() == 2
            && (state.statuses.iter())
                .filter(|one| one.reported.app.is_some())
                .count()
                == 2
    });
    let id = |name: &str| {
        let projects = state().projects;
        projects.iter().find(|one| one.name == name).unwrap().id
    };
    let (shop, secret) = (id("shop"), id("secret"));
    // Until it has all that there is.
    let until_now = |window: &mut Client, heard: &mut Vec<Changed>| {
        let now = state().position.revision;
        while heard.last().unwrap().position.revision < now {
            heard.push(window.changed());
        }
    };
    until_now(&mut window, &mut heard);
    let all = serde_json::to_string(&heard).unwrap();
    assert!(!all.contains("secret"), "{all}");
    let last = heard.last().unwrap();
    assert_eq!(last.projects, [shop]);
    assert_eq!((last.statuses.len(), last.workers.len()), (1, 1));
    for own in ["prices", "blocked"] {
        assert!(all.contains(own), "{own}: {all}");
    }

    // In the account, it is there with all that it has, and local again, all of it goes.
    home.call(&["project", "local", "secret", "--off"]);
    until_now(&mut window, &mut heard);
    let with = |heard: &[Changed]| {
        let tasks = heard
            .iter()
            .rev()
            .find_map(|one| one.tasks.clone())
            .unwrap();
        let notifications = heard.iter().rev().find_map(|one| one.notifications.clone());
        let last = heard.last().unwrap();
        (
            last.projects.contains(&secret),
            tasks.iter().any(|task| task.project == secret),
            notifications
                .unwrap()
                .iter()
                .any(|one| one.project == Some(secret)),
        )
    };
    assert_eq!(with(&heard), (true, true, true));
    home.call(&["project", "local", "secret"]);
    until_now(&mut window, &mut heard);
    assert_eq!(with(&heard), (false, false, false));
}

/// Each command that there is, also a new one, so that none is forgotten.
#[test]
fn such_a_window_gets_nothing_of_a_local_project_from_any_command() {
    let home = Home::new();
    let server = home.serve();
    let cloud = Cloud::start(&home);
    home.call(&["cloud", "join", &cloud.code()]);
    home.call(&["project", "new", "secret", "--local"]);
    // Only with a window does anything ask.
    let _open = server.client();
    let says = format!(
        "{} notify send secret --details secret; exec {} pick show --title secret --rows secret",
        env!("CARGO_BIN_EXE_kea"),
        env!("CARGO_BIN_EXE_kea")
    );
    let tab = home.call(&[
        "tab", "new", "secret", "--name", "secret", "--", "sh", "-c", &says,
    ]);
    let task = home.call(&["task", "create", "secret", "--project", "secret"]);
    let mut state = server.client().state();
    eventually("it asks and notifies", || {
        state = server.client().state();
        !state.questions.is_empty() && !state.notifications.is_empty()
    });
    let project = &state.projects[0];
    let file = home.path.join("secret/file");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "secret").unwrap();
    home.call(&[
        "folder",
        "add",
        "secret",
        file.parent().unwrap().to_str().unwrap(),
    ]);

    let window = || {
        let mut window = server.client();
        window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
        window.changed();
        window
    };
    let ask = |ask: Ask| {
        let (mut window, id) = (window(), RequestId::Number(1000));
        window.send(&ask.encode(&id).unwrap());
        loop {
            match window.next() {
                Some(FromServer::Event(_)) => {}
                Some(FromServer::Answer { result, .. }) => return Ok(result),
                Some(FromServer::Refused(refused)) => return Err(refused.why),
                other => panic!("{ask:?}: {other:?}"),
            }
        }
    };
    let value = |command: &str, field: &str, kind: &Kind| match (kind, field) {
        (Kind::Project, _) => json!(project.id),
        (Kind::Tab, _) => tab["tab"].clone(),
        (Kind::Pane, _) => tab["pane"].clone(),
        (Kind::Path, _) => json!(file),
        (Kind::Number, "task" | "other" | "number") => task["task"].clone(),
        (Kind::Number, "question") => json!(state.questions[0].id),
        (Kind::Number, "notification" | "notifications") => json!(state.notifications[0].id),
        (Kind::Choice(all), _) => json!(all[0]),
        (Kind::Text, "timeout") => json!("1s"),
        (Kind::Text, _) => json!(command),
        _ => json!(1),
    };
    let commands = server.client().ask(&Ask::ListCommands {}).unwrap();
    let commands: Commands = serde_json::from_value(commands).unwrap();
    assert!(commands.commands.len() > 90);
    for described in commands.commands {
        let command = &described.name;
        let fields = |all: bool| {
            let fields = described
                .args
                .iter()
                .filter(move |field| all || !field.optional);
            let fields = fields.map(|field| {
                let value = match &field.kind {
                    Kind::List(kind) => json!([value(command, &field.name, kind)]),
                    kind => value(command, &field.name, kind),
                };
                (field.name.clone(), value)
            });
            fields.collect::<serde_json::Map<_, _>>()
        };
        for args in [fields(true), fields(false)] {
            let command = command.clone();
            let said = ask(Ask::CallCommand {
                command,
                args: args.clone(),
            });
            // The folders on the disk have their names, and a project can be made.
            let is_open = matches!(&*described.name, "pick.folders" | "project.new");
            match said {
                Ok(said) if !is_open => assert!(
                    described.name == "task.list" && !said.to_string().contains("secret"),
                    "{} {args:?}: {said}",
                    described.name
                ),
                Err(why) => assert!(!why.contains("secret"), "{}: {why}", described.name),
                Ok(_) => {}
            }
        }
    }
    // The refusal of a name that two panes have says where they are.
    home.call(&["project", "new", "secret-too", "--local"]);
    for project in ["secret", "secret-too"] {
        home.call(&["tab", "new", project, "--pane-name", "twin"]);
    }
    let args = json!({ "pane": "twin" }).as_object().unwrap().clone();
    let command = "pane.capture".to_owned();
    let why = ask(Ask::CallCommand { command, args }).unwrap_err();
    assert!(why.contains("twin") && !why.contains("secret"), "{why}");

    let pane = PaneName::Id(state.questions[0].pane);
    for no in [
        Ask::GetState {},
        Ask::Subscribe { after: None },
        Ask::Connections { reached: None },
        Ask::Connect { name: None },
        Ask::Attach {
            stream: StreamId(1),
            pane,
            size: None,
            from: None,
        },
        Ask::OpenPick {
            source: PickSource::Files,
            project: Some(project.id),
            all: true,
        },
        Ask::OpenPick {
            source: PickSource::Question(state.questions[0].id),
            project: None,
            all: true,
        },
    ] {
        ask(no.clone()).expect_err(&format!("{no:?}"));
    }
    // A conversation has no project of its own here, so nobody knows whether it is one of a local project.
    for args in [json!({ "id": "own" }), json!({ "file": file })] {
        let args = args.as_object().unwrap().clone();
        let command = "conversation.show".to_owned();
        let why = ask(Ask::CallCommand { command, args }).unwrap_err();
        assert!(why.contains("only from the account"), "{why}");
    }

    // And all of it once the project is in the account.
    home.call(&["project", "local", "secret", "--off"]);
    let args = json!({ "task": task["task"] });
    let args = args.as_object().unwrap().clone();
    let command = "task.show".to_owned();
    let shown = ask(Ask::CallCommand { command, args }).unwrap();
    assert!(shown.to_string().contains("secret"), "{shown}");
    // Of its conversations only those that were saved in it. The file of an agent does not say of which project it is.
    let folder = home.path.join(".claude/projects/-srv");
    fs::create_dir_all(&folder).unwrap();
    let own = folder.join("own.jsonl");
    let line = json!({ "type": "user", "uuid": "p1", "message": { "content": "secret" } });
    fs::write(&own, format!("{line}\n")).unwrap();
    assert!(
        home.kea(&["conversation", "show", "--id", "own"])
            .status
            .success()
    );
    for args in [json!({ "id": "own" }), json!({ "file": own })] {
        let mut args = args.as_object().unwrap().clone();
        args.insert("project".to_owned(), json!(project.id));
        let command = "conversation.show".to_owned();
        let why = ask(Ask::CallCommand { command, args }).unwrap_err();
        assert!(!why.contains("secret"), "{why}");
    }
}

#[test]
fn what_such_a_window_has_open_ends_when_the_project_becomes_local() {
    let home = Home::new();
    let server = home.serve();
    let _cloud = with_shop(&home);
    let files = home.path.join("files");
    fs::create_dir(&files).unwrap();
    fs::write(files.join("prices"), "").unwrap();
    home.call(&["folder", "add", "shop", files.to_str().unwrap()]);
    let pane = home.call(&["tab", "new", "shop", "--", "cat"])["pane"].take();
    let project = server.client().state().projects[0].id;
    let mut window = server.client();
    window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
    window.changed();
    // The answer, or the event, that `is` takes. The others can come between.
    fn until<T>(window: &mut Client, mut is: impl FnMut(FromServer) -> Option<T>) -> T {
        loop {
            if let Some(found) = is(window.next().unwrap()) {
                return found;
            }
        }
    }
    let mut last = 100;
    let mut ask = |window: &mut Client, ask: Ask| {
        last += 1;
        window.send(&ask.encode(&RequestId::Number(last)).unwrap());
        until(window, |one| match one {
            FromServer::Answer { result, .. } => Some(Ok(result)),
            FromServer::Refused(refused) => Some(Err(refused.reason)),
            _ => None,
        })
    };
    let call = |command: &str, args: Value| Ask::CallCommand {
        command: command.to_owned(),
        args: args.as_object().unwrap().clone(),
    };
    // The name that it asked with is gone then, and that is no reason to keep the answer.
    home.call(&["project", "new", "old"]);
    let args = json!({ "project": "old", "name": "new" });
    ask(&mut window, call("project.rename", args)).unwrap();
    // It waits for the end of the program.
    let waits = RequestId::Number(1);
    let wait = call("pane.wait", json!({ "pane": pane }));
    window.send(&wait.encode(&waits).unwrap());
    let stream = StreamId(1);
    let name = PaneName::Id(serde_json::from_value(pane.clone()).unwrap());
    let attach = Ask::Attach {
        stream,
        pane: name.clone(),
        size: None,
        from: None,
    };
    ask(&mut window, attach).unwrap();
    let files = Ask::OpenPick {
        source: PickSource::Files,
        project: Some(project),
        all: true,
    };
    ask(&mut window, files).unwrap();
    let begin = Ask::BeginDrop {
        pane: name,
        program: None,
        files: vec![DropFile {
            name: "dropped".to_owned(),
            size: 1,
        }],
    };
    let begun = ask(&mut window, begin).unwrap();
    let types = |window: &mut Client, text: &str| {
        window.send(&encode_input(stream, text.as_bytes()).unwrap());
    };
    let screen = || home.run(&["capture", &pane.to_string()]).to_string();
    types(&mut window, "before\n");
    eventually("it takes what is typed", || screen().contains("before"));
    let picks = |window: &mut Client, number: u64| {
        crate::pick::query(window, number, "", 0, 10);
        until(window, |one| match one {
            FromServer::Event(Event::Picked(one))
                if one.number == number && one.state != PickState::Runs =>
            {
                Some((one.state, one.rows.len()))
            }
            _ => None,
        })
    };
    let (state, rows) = picks(&mut window, 1);
    assert!(state == PickState::Done && rows > 0);

    home.call(&["project", "local", "shop"]);
    let reason = until(&mut window, |one| match one {
        FromServer::Event(Event::Over { reason, .. }) => Some(reason),
        _ => None,
    });
    assert_eq!(reason, Reason::NoSuchPane);
    types(&mut window, "after\n");
    assert_eq!(picks(&mut window, 2), (PickState::Failed, 0));
    let piece = Ask::SendDrop {
        drop: begun["drop"].as_u64().unwrap(),
        bytes: "YQ==".to_owned(),
    };
    assert_eq!(ask(&mut window, piece), Err(Reason::InvalidParams));
    // A key of here comes after all that.
    home.call(&["pane", "send", &pane.to_string(), "here", "--enter"]);
    eventually("it takes what is typed here", || screen().contains("here"));
    assert!(!screen().contains("after") && !screen().contains("dropped"));
    home.call(&["pane", "end", &pane.to_string()]);
    let reason = until(&mut window, |one| match one {
        FromServer::Refused(refused) if refused.id == Some(waits.clone()) => Some(refused.reason),
        FromServer::Answer { id, result } if id == waits => panic!("it got {result}"),
        _ => None,
    });
    assert_eq!(reason, Reason::NoSuchProject);
}

#[test]
fn such_a_window_that_makes_a_project_local_hears_yes_and_gets_no_more_of_its_rows() {
    let home = Home::new();
    let server = home.serve();
    let _cloud = with_shop(&home);
    let tab = home.call(&[
        "tab",
        "new",
        "shop",
        "--",
        "sh",
        "-c",
        "seq 5000; exec sleep 1000",
    ]);
    let pane = PaneName::Id(serde_json::from_value(tab["pane"].clone()).unwrap());
    // The answers to what has these numbers, and whether the first one came first. Events come between.
    fn answers(window: &mut Client, ids: [&RequestId; 2]) -> ([Result<Value, Reason>; 2], bool) {
        let (mut got, mut is_in_order) = ([None, None], false);
        while got.iter().any(Option::is_none) {
            let (id, answer) = match window.next().unwrap() {
                FromServer::Answer { id, result } => (Some(id), Ok(result)),
                FromServer::Refused(refused) => (refused.id, Err(refused.reason)),
                _ => continue,
            };
            let at = ids.iter().position(|one| id.as_ref() == Some(one));
            got[at.expect("an answer to what was asked")] = Some(answer);
            is_in_order |= got[0].is_some() && got[1].is_none();
        }
        (got.map(Option::unwrap), is_in_order)
    }
    let stream = StreamId(1);
    let attach = Ask::Attach {
        stream,
        pane,
        size: None,
        from: None,
    };
    let earlier = Ask::Earlier {
        stream,
        picture: 1,
        part: 0,
        rows: EARLIER_ROWS,
    };
    let (rows, other) = (RequestId::Number(1), RequestId::Number(2));
    let with_rows = || {
        let mut window = server.client();
        eventually("it has rows from before", || {
            window = server.client();
            let subscribe = Ask::SubscribeAccount { after: None };
            window.send(&subscribe.encode(&other).unwrap());
            window.send(&attach.encode(&rows).unwrap());
            let ([attached, subscribed], _) = answers(&mut window, [&rows, &other]);
            assert!(attached.is_ok() && subscribed.is_ok());
            window.send(&earlier.encode(&rows).unwrap());
            window.send(&Ask::ListCommands {}.encode(&other).unwrap());
            let ([got, _], _) = answers(&mut window, [&rows, &other]);
            got.is_ok_and(|got| got["rows"].as_u64() > Some(0))
        });
        window
    };
    let args = json!({ "project": "shop" }).as_object().unwrap().clone();
    let command = "project.local".to_owned();
    let local = Ask::CallCommand { command, args };
    // Kea does both at once. Rows that were read before the project is local still go out, and then it is asked again.
    eventually("the project is local while its rows are read", || {
        home.call(&["project", "local", "shop", "--off"]);
        let mut window = with_rows();
        let mut both = earlier.encode(&rows).unwrap();
        both.extend(local.encode(&other).unwrap());
        window.send(&both);
        let ([got_rows, got_local], is_rows_first) = answers(&mut window, [&rows, &other]);
        let yes = got_local.expect("it worked, so it says yes");
        assert_eq!(yes["result"], json!({}), "{yes}");
        match got_rows {
            Ok(_) => assert!(is_rows_first, "it got rows of a local project"),
            Err(reason) => assert_eq!(reason, Reason::NoSuchPane),
        }
        got_rows.is_err()
    });
}

#[test]
fn such_a_window_asks_of_a_folder_that_a_local_project_has_around_it() {
    let home = Home::new();
    let server = home.serve();
    let _cloud = with_shop(&home);
    let code = home.path.join("code");
    let shop = code.join("shop");
    fs::create_dir_all(&shop).unwrap();
    let file = shop.join("prices");
    fs::write(&file, "tax").unwrap();
    home.call(&["project", "new", "secret", "--local"]);
    for (project, folder) in [("secret", &code), ("shop", &shop)] {
        home.call(&["folder", "add", project, folder.to_str().unwrap()]);
    }
    let mut window = server.client();
    window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
    window.changed();
    for (command, args) in [
        ("pick.preview", json!({ "file": file })),
        ("project.open", json!({ "folder": shop })),
    ] {
        let id = RequestId::Number(1);
        let ask = Ask::CallCommand {
            command: command.to_owned(),
            args: args.as_object().unwrap().clone(),
        };
        window.send(&ask.encode(&id).unwrap());
        loop {
            match window.next().unwrap() {
                FromServer::Answer { .. } => break,
                FromServer::Refused(refused) => panic!("{command}: {}", refused.why),
                _ => {}
            }
        }
    }
}

/// As with a network drive that is gone. A mount that never answers needs rights that not every computer gives, so here
/// the disk has very much to do: each folder above a path that is not there leads through all the links again.
#[test]
fn a_slow_disk_stops_only_the_command_of_such_a_window_that_names_a_file_there() {
    let home = Home::new();
    let server = home.serve();
    let _cloud = with_shop(&home);
    home.call(&["project", "new", "secret", "--local"]);
    // A path through many links, to something that is not there. The numbers fit a Mac, which takes 1023 bytes in a
    // link and 1024 in a path. One such path does not take long enough there, so folders of a project have them too.
    let slow = home.path.join("slow");
    fs::create_dir_all(slow.join("a")).unwrap();
    for link in 0..31 {
        let to = format!("{}{}", "a/../".repeat(100), link + 1);
        std::os::unix::fs::symlink(to, slow.join(link.to_string())).unwrap();
    }
    fs::create_dir(slow.join("31")).unwrap();
    let gone = |name: &str| slow.join("0").join(name).join("x/".repeat(200));
    for folder in 0..8 {
        let folder = gone(&format!("gone{folder}"));
        home.call(&["folder", "add", "secret", folder.to_str().unwrap()]);
    }
    let file = gone("file");
    let mut window = server.client();
    window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
    window.changed();
    let (of_disk, other) = (RequestId::Number(1), RequestId::Number(2));
    for (id, command, args) in [
        (&of_disk, "pick.preview", json!({ "file": file })),
        (&other, "task.list", json!({})),
    ] {
        let ask = Ask::CallCommand {
            command: command.to_owned(),
            args: args.as_object().unwrap().clone(),
        };
        window.send(&ask.encode(id).unwrap());
    }
    // The person here goes on.
    home.call(&["project", "list"]);
    let mut answers = Vec::new();
    while answers.len() < 2 {
        match window.next().unwrap() {
            FromServer::Answer { id, .. } => answers.push((Some(id), None)),
            FromServer::Refused(no) => answers.push((no.id, Some(no.reason))),
            _ => {}
        }
    }
    let no = Some(Reason::NoAnswer);
    assert_eq!(answers, [(Some(other), None), (Some(of_disk), no)]);
}

/// Such as the code of a customer in the folder of all code. It tries every way before it fails, and names the open ones.
#[test]
fn such_a_window_gets_nothing_from_the_folder_of_a_local_project_in_the_one_of_a_remote_project() {
    on_each(|neovim| {
        let editors = editors(neovim);
        let home = &editors.home;
        let cloud = Cloud::start(home);
        cloud.first_joins(home);
        home.call(&["project", "local", "shop", "--off"]);
        let shop = home.path.join("shop");
        let secret = shop.join("secret");
        fs::create_dir(&secret).unwrap();
        let file = secret.join("file.pull");
        fs::write(secret.join("gone.pull"), "").unwrap();
        git(&shop, &["init", "-q"]);
        git(&shop, &["add", "secret/gone.pull"]);
        git(&shop, &["commit", "-q", "-m", "All"]);
        fs::remove_file(secret.join("gone.pull")).unwrap();
        for file in [&shop.join("prices.pull"), &file] {
            fs::write(file, "bad tax\n").unwrap();
            editors.edit(file.to_str().unwrap(), &[]);
        }
        let folder = secret.to_str().unwrap();
        home.call(&["project", "new", "secret", "--local", "--folder", folder]);

        let server = editors.server.as_ref().unwrap();
        let window = || {
            let mut window = server.client();
            window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
            window.changed();
            window
        };
        let answer = |ask: Ask| {
            let (mut window, id) = (window(), RequestId::Number(1000));
            window.send(&ask.encode(&id).unwrap());
            loop {
                match window.next().unwrap() {
                    FromServer::Answer { result, .. } => return Ok(result.to_string()),
                    FromServer::Refused(refused) => return Err(refused.why),
                    _ => {}
                }
            }
        };
        let ask = |command: &str, args: &Value| {
            answer(Ask::CallCommand {
                command: command.to_owned(),
                args: args.as_object().unwrap().clone(),
            })
        };
        let picks = |source| {
            let mut window = window();
            crate::pick::open(&mut window, source).unwrap();
            crate::pick::query(&mut window, 1, "", 0, 50);
            loop {
                if let FromServer::Event(Event::Picked(picked)) = window.next().unwrap()
                    && picked.state != PickState::Runs
                {
                    return serde_json::to_string(&picked.rows).unwrap();
                }
            }
        };
        let mut open = Vec::new();
        let pane: u64 = editors.first.parse().unwrap();
        let of_file = |file: &Path| {
            [
                ("pick.preview", json!({ "file": file })),
                ("pick.colours", json!({ "file": file })),
                ("pane.edit", json!({ "pane": pane, "file": file })),
                ("editor.diagnostics", json!({ "pane": pane, "file": file })),
            ]
        };
        for (command, args) in of_file(&shop.join("prices.pull")) {
            ask(command, &args).unwrap();
        }
        let folders = [&secret, &secret.join("below")];
        let folders = folders.map(|folder| ("project.open", json!({ "folder": folder })));
        for (command, args) in of_file(&file).into_iter().chain(folders) {
            if let Ok(said) = ask(command, &args) {
                open.push(format!("{command}: {said}"));
            }
        }
        // A click, `kea link open`, and the bytes of an image or a document.
        let by_link = |file: &Path| {
            let name = file.file_name().unwrap().to_str().unwrap();
            let folder = file.parent().unwrap();
            let click = json!({ "target": file, "from": pane, "ask": true });
            let near = json!({ "target": name, "folders": [folder], "from": pane, "ask": true });
            let piece = Ask::LinkPiece {
                file: file.to_path_buf().into_os_string().into(),
                from: 0,
            };
            [
                ("a click", ask("link.open", &click)),
                ("a click on a name", ask("link.open", &near)),
                (
                    "kea link open",
                    ask("link.open", &json!({ "target": file, "from": pane })),
                ),
                ("link.piece", answer(piece)),
            ]
        };
        for (way, said) in by_link(&shop.join("prices.pull")) {
            assert!(said.is_ok(), "{way}: {said:?}");
        }
        fs::write(secret.join("plan.pdf"), "%PDF-1.7\n").unwrap();
        fs::create_dir(shop.join("below")).unwrap();
        std::os::unix::fs::symlink(&secret, shop.join("link")).unwrap();
        // For this reason, and not because a pane is too small.
        let is_hidden =
            |why: &String| why.starts_with("there is no ") || why.contains("hears nothing of");
        for folder in ["secret", "below/../secret", "link"] {
            // Also one that is not there yet, which an editor would make.
            let new = json!({ "pane": pane, "file": shop.join(folder).join("new.pull") });
            let file = shop.join(folder).join("file.pull");
            let by_path = of_file(&file).into_iter().chain([("pane.edit", new)]);
            for (command, args) in by_path {
                let said = ask(command, &args);
                if !said.as_ref().is_err_and(is_hidden) {
                    open.push(format!("{command} of {}: {said:?}", args["file"]));
                }
            }
            for name in ["file.pull", "plan.pdf"] {
                let file = shop.join(folder).join(name);
                for (way, said) in by_link(&file) {
                    if !said.as_ref().is_err_and(is_hidden) {
                        open.push(format!("{way} of {}: {said:?}", file.display()));
                    }
                }
            }
        }
        let listed = [
            ("pick.files", "", "prices.pull"),
            ("pick.text", "tax", "prices.pull"),
            ("pick.changed", "", "prices.pull"),
            ("pick.diagnostics", "", "prices.pull"),
            ("pick.symbols", "shop", "lib1.pull"),
            ("pick.symbols", "secret", ""),
        ];
        let listed = listed.map(|(command, query, has)| {
            let said = ask(command, &json!({ "project": "shop", "query": query }));
            (command.to_owned(), said.unwrap(), has)
        });
        let sources = [PickSource::Files, PickSource::Changed];
        let shown = sources.map(|from| (format!("{from:?}"), picks(from), "prices.pull"));
        let all = ask("editor.diagnostics", &json!({ "pane": pane })).unwrap();
        let all = ("all of editor.diagnostics".to_owned(), all, "prices.pull");
        for (way, said, has) in listed.into_iter().chain(shown).chain([all]) {
            assert!(said.contains(has), "{way}: {said}");
            if said.contains("secret/") {
                open.push(format!("{way}: {said}"));
            }
        }
        assert!(open.is_empty(), "{}", open.join("\n"));

        // With the same folder in both, it answers.
        home.call(&["folder", "add", "shop", folder]);
        ask("pick.preview", &json!({ "file": file })).unwrap();
        for command in ["pick.files", "pick.changed"] {
            let said = ask(command, &json!({ "project": "shop", "query": "" })).unwrap();
            assert!(said.contains("secret/file.pull"), "{command}: {said}");
        }
    });
}

/// A third computer gave it, and says there from which project.
#[test]
fn nobody_hears_the_name_of_a_local_project_of_the_one_that_gave_a_task() {
    let home = Home::new();
    let server = home.serve();
    let cloud = with_shop(&home);
    let mut giver = server.client();
    let project = giver.state().projects[0].id;
    let there = json!({
        "machine": "0123456789abcdef0123456789abcdef", "host": "studio", "pane": 3,
        "name": "secret-lead", "app": "secret-app", "project": { "id": 7, "name": "secret" },
    });
    let there = serde_json::from_value(there).unwrap();
    giver.ask(&Ask::Caller(there)).unwrap();
    let args = json!({ "text": "Prices", "project": project });
    let id = giver.get("task.create", args, "task");
    let args = json!({ "number": id, "text": "With tax" });
    giver.call("task.reply", args).unwrap();
    // The person here can see it.
    let here = home.call(&["task", "read", &id.to_string()]).to_string();
    assert!(here.contains("secret-lead"), "{here}");

    // The same of an agent of this computer in a local project.
    home.run(&["project", "new", "--local", "garden"]);
    let tab = home.run(&[
        "tab",
        "new",
        "--project",
        "garden",
        "--",
        "sh",
        "-c",
        crate::messages::DOES,
    ]);
    let own = tab["pane"].as_u64().unwrap();
    called(&home, own, "secret-own", "secret-app");
    let new = does(&home, own, "task create Socks --project shop");
    let socks = new["task"].as_u64().unwrap();
    does(&home, own, &format!("task claim {socks}"));
    does(&home, own, &format!("task reply {socks} 'Two pairs'"));
    let here = home.call(&["task", "read", &socks.to_string()]);
    for who in [
        &here["task"]["gave"],
        &here["task"]["does"],
        &here["thread"][0]["who"],
    ] {
        assert_eq!(who["name"], "secret-own", "{here}");
    }

    let mut window = server.client();
    window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
    let changed = window.changed();
    let mut told = vec![serde_json::to_string(&changed).unwrap()];
    for (command, args) in [
        ("task.list", json!({})),
        ("task.read", json!({ "task": id })),
        ("task.read", json!({ "task": socks })),
    ] {
        let mut window = server.client();
        window.ask(&Ask::SubscribeAccount { after: None }).unwrap();
        window.changed();
        let result = window.call(command, args).unwrap().result;
        told.push(json!(result).to_string());
    }
    eventually("the account has the task and its thread", || {
        cloud.account.lock().unwrap().entries.len() == 2
    });
    let account = cloud.account.lock().unwrap();
    told.push(json!([account.tasks, account.entries]).to_string());
    for one in told {
        assert!(!one.contains("secret"), "{one}");
    }
}

#[test]
fn a_question_whose_number_is_taken_on_the_other_computer_still_blocks_its_task() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, _second) = (one.serve(), two.serve());
    // Before any account, both count from 1.
    two.call(&["project", "new", "own", "--local"]);
    for n in 0..12 {
        let title = format!("Own {n}");
        two.call(&["task", "create", &title, "--project", "own"]);
    }
    one.call(&["project", "new", "shop", "--local"]);
    let (lead, worker) = (agent(&one), agent(&one));
    let id = does(&one, lead, "task create Prices")["task"]
        .as_u64()
        .unwrap();
    does(&one, worker, &format!("task claim {id}"));
    does(&one, worker, &format!("task block {id} 'May I deploy?'"));
    let cloud = Cloud::start(&one);
    cloud.first_joins(&one);
    joins(&one, &two);
    one.call(&["project", "local", "shop", "--off"]);
    folder(&two, "shop");
    let there = || {
        let all = two.call(&["task", "list"])["tasks"].take();
        let all: Vec<Value> = serde_json::from_value(all).unwrap();
        all.into_iter()
            .find(|one| one["title"] == "Prices" && one["entries"] == 1)
    };
    eventually("the task is there with its thread", || there().is_some());
    let id_there = there().unwrap()["id"].to_string();
    let shown = two.call(&["task", "read", &id_there]);
    let number = &shown["thread"][0]["number"];
    assert_eq!(&shown["task"]["on"]["question"], number, "{shown}");
    two.call(&["task", "reply", &number.to_string(), "Yes"]);
    eventually("it goes on, and its agent hears why", || {
        task(&one, id)["state"] == "working" && hears(&one, worker, "Yes") == 1
    });
}

#[test]
fn a_number_from_the_account_that_leaves_no_next_one_stops_nothing() {
    let ([one, two], [_first, second], cloud, _lead, _worker, id) = giver_and_doer(false);
    second.kill();
    {
        let mut account = cloud.account.lock().unwrap();
        let task = account.tasks[0].clone();
        let mut large = task.clone();
        (large["id"], large["body"]["number"]) = (json!("large"), json!(u64::MAX));
        account.seq += 2;
        let seq = account.seq;
        large["seq"] = json!(seq - 1);
        account.tasks.push(large);
        account.entries.push(json!({
            "t": "entry", "id": "large", "task": task["id"], "seq": seq,
            "body": { "is": "note", "number": u64::MAX, "since": 0, "text": "Large", "from": null },
        }));
    }
    let _second = two.serve();
    one.call(&["task", "reply", &id.to_string(), "After it"]);
    let later = one.call(&["task", "create", "Later", "--project", "shop"])["task"]
        .as_u64()
        .unwrap();
    eventually("what comes after it arrives", || {
        texts(&two, id) == ["After it"] && !task(&two, later).is_null()
    });
    let own = two.call(&["task", "create", "Own", "--project", "shop"])["task"].take();
    assert!(own.as_u64().unwrap() < 1000, "{own}");
}

#[test]
fn a_high_number_from_the_account_uses_up_no_numbers() {
    let ([one, two], [_first, second], cloud, _lead, _worker, id) = giver_and_doer(false);
    second.kill();
    let last = (1_u64 << 53) - 1;
    {
        let mut account = cloud.account.lock().unwrap();
        let task = account.tasks[0].clone();
        let mut high = task.clone();
        (high["id"], high["body"]["number"]) = (json!("high"), json!(last - 1));
        high["body"]["title"] = json!("High");
        account.seq += 2;
        let seq = account.seq;
        high["seq"] = json!(seq - 1);
        account.tasks.push(high);
        account.entries.push(json!({
            "t": "entry", "id": "high", "task": task["id"], "seq": seq,
            "body": { "is": "note", "number": last, "since": 0, "text": "High", "from": null },
        }));
    }
    let _second = two.serve();
    eventually("both are there, with a number of this computer", || {
        let is_high = |one: &Value| one["title"] == "High" && one["id"].as_u64() < Some(1000);
        tasks(&two).iter().any(is_high) && texts(&two, id) == ["High"]
    });
    // The other one takes what this one writes after that.
    let own = two.call(&["task", "create", "Own", "--project", "shop"])["task"].take();
    let own = own.as_u64().unwrap();
    assert!(own < 1000, "{own}");
    two.call(&["task", "reply", &id.to_string(), "After it"]);
    eventually("what comes after it arrives", || {
        !task(&one, own).is_null() && texts(&one, id).contains(&"After it".to_owned())
    });
}

#[test]
fn the_command_that_a_task_waits_for_stays_on_its_computer() {
    let ([one, two], _servers, cloud, _lead, worker, id) = giver_and_doer(false);
    does(
        &two,
        worker,
        &format!("task wait {id} --until 'test -e /secret'"),
    );
    eventually("the other one sees that it waits", || {
        task(&one, id)["on"]["title"] == "a command"
    });
    assert_eq!(task(&two, id)["on"]["title"], "test -e /secret");
    let account = cloud.account.lock().unwrap();
    assert!(!json!(account.tasks).to_string().contains("secret"));
}

/// Somebody keeps a project for this computer, and an account from before still has a copy of it. Both are from the same
/// place, and still nothing that was said here shows in that copy.
#[test]
fn a_local_project_never_shows_in_the_copy_of_it_in_an_account() {
    let (one, two) = (Home::new(), Home::new());
    let (claude, _) = says_one_turn(&one);
    let _server = one.serve();
    let (first, second) = (Cloud::start(&one), Cloud::start(&two));
    first.first_joins(&one);
    one.call(&["project", "new", "shop", "--local"]);
    one.call(&["project", "local", "shop", "--off"]);
    let agreed_on = |known: &str| {
        let account = fs::read_to_string(one.folder().join("cloud.json")).unwrap();
        let account: Value = serde_json::from_str(&account).unwrap();
        account["known"].to_string().contains(known)
    };
    eventually("the first has it", || first.names() == ["shop"]);
    // Also written down: nobody can join another account in that moment.
    eventually("the first agrees on it", || agreed_on("shop"));
    second.first_joins(&one);
    eventually("the second has it", || second.names() == ["shop"]);
    eventually("the second agrees on it", || agreed_on("shop"));
    one.call(&["project", "local", "shop"]);
    eventually("it is only here", || second.names().is_empty());

    let count = |name: &str| {
        let list = one.run(&["conversation", "list", name]);
        list["conversations"].as_array().unwrap().len()
    };
    let pane = one.run(&["tab", "new", "shop", "--", &claude])["pane"].to_string();
    eventually("it is saved", || count("shop") == 1);
    one.kea(&["pane", "end", &pane]);

    eventually("it left the second for good", || agreed_on("{}"));
    first.first_joins(&one);
    eventually("the copy is here", || named(&one, "shop 2").is_some());
    let copy = named(&one, "shop 2").unwrap()["id"].to_string();
    let is_named = || {
        let file = one.folder().join("conversations").join(&copy);
        file.join("project.json").exists()
    };
    eventually("Kea wrote down which project it is", is_named);
    assert_eq!(count("shop 2"), 0);
    one.call(&["project", "remove", "shop", "--delete-all-data"]);
    assert_eq!(count("shop 2"), 0);
    let shown = ["conversation", "show", "--id", "own"];
    let of_copy = [&shown[..], &["--project", "shop 2"]].concat();
    assert!(!one.kea(&of_copy).status.success());
    let out = one.kea(&shown);
    assert!(out.status.success(), "{out:?}");
}
