//! Projects on all computers of a person. Two servers here are the two computers, and a stand-in is the Cloudflare
//! account: it speaks as `crates/kea/src/cloud/worker.js` does, with real repositories of Git.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::{Error, Message, accept_hdr};

use crate::client::{Home, eventually};

const FIRST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Default)]
struct Account {
    /// The secrets themselves for the first one, and hashes for those that were invited.
    computers: BTreeSet<String>,
    /// The ID, the name, and the newest commit.
    projects: Vec<(String, String, Option<String>)>,
    sockets: Vec<mpsc::Sender<String>>,
}

impl Account {
    fn list(&self) -> String {
        let all = self.projects.iter();
        let all = all.map(|(id, name, head)| json!({ "id": id, "name": name, "head": head }));
        json!({ "t": "projects", "all": all.collect::<Vec<_>>() }).to_string()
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

    fn names(&self) -> Vec<String> {
        let account = self.account.lock().unwrap();
        (account.projects.iter())
            .map(|(_, name, _)| name.clone())
            .collect()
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
        let knows = secret == FIRST || account.lock().unwrap().computers.contains(&hash);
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
    {
        let mut account = account.lock().unwrap();
        to.send(account.list()).unwrap();
        account.sockets.push(to.clone());
    }
    loop {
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
                let place = repositories.join(&id);
                if !place.exists() {
                    git(repositories, &["init", "-q", "--bare", "-b", "main", &id]);
                }
                let git =
                    json!({ "t": "git", "id": id, "remote": place, "token": "a", "lives": 60 });
                to.send(git.to_string()).unwrap();
                continue;
            }
            ("add", None) => all.push((id, field("name"), None)),
            ("rename", Some(at)) => all[at].1 = field("name"),
            ("pushed", Some(at)) => all[at].2 = Some(field("head")),
            ("take", Some(at)) => drop(all.remove(at)),
            _ => {}
        }
        let list = account.list();
        account.sockets.retain(|to| to.send(list.clone()).is_ok());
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
    let command = first.call(&["cloud", "invite"])["command"].take();
    let words: Vec<_> = command.as_str().unwrap().split(' ').collect();
    let joined = second.call(&words[1..]);
    assert_eq!(joined["connection"], "connected", "{joined}");
}

#[test]
fn a_project_on_all_computers_has_the_same_files_on_each() {
    let (one, two) = (Home::new(), Home::new());
    let (_first, second) = (one.serve(), two.serve());
    let new = ["project", "new", "shop", "--goal", "Sell socks."];
    let everywhere = [&new[..], &["--location", "all-computers"]].concat();

    // Without an account it is refused, and leaves nothing.
    assert_eq!(one.fails(&everywhere).1, "invalid_params");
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

    one.call(&["project", "new", "own"]);
    one.call(&everywhere);
    let (here, there) = (folder(&one, "shop"), folder(&two, "shop"));
    eventually("the README arrives", || there.join("README.md").exists());
    let shown = two.call(&["project", "show", "shop"]);
    assert_eq!(shown["goal"], "Sell socks.");
    assert_eq!(named(&two, "own"), None);

    // The other way round, also what an agent commits itself, and a file that goes.
    fs::write(there.join("a *.md"), "one\ntwo\nthree\n").unwrap();
    fs::write(there.join("gone.md"), "x").unwrap();
    git(&there, &["add", "gone.md"]);
    git(&there, &["commit", "-q", "-m", "Mine"]);
    eventually("both files arrive", || {
        has(&here, "a *.md", "one\ntwo\nthree\n") && here.join("gone.md").exists()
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
    let id = named(&one, "shop").unwrap()["location"]["id"].take();
    let repository = cloud.repositories.join(id.as_str().unwrap());
    eventually("the first one pushes", || {
        git(&repository, &["ls-tree", "--name-only", "main"]).contains("here.md")
    });
    let _second = two.serve();
    eventually("both have all", || {
        has(&here, "there.md", "there") && has(&there, "here.md", "here")
    });
    eventually("both have the same", || {
        let text = fs::read_to_string(here.join("a *.md")).unwrap();
        text.contains("TWO here") && text.contains("TWO there") && has(&there, "a *.md", &text)
    });
}

#[test]
fn a_project_changes_its_name_and_its_location_on_all_computers() {
    let (one, two) = (Home::new(), Home::new());
    let (first, second) = (one.serve(), two.serve());
    let cloud = Cloud::start(&one);
    one.call(&["cloud", "join", &cloud.code()]);
    joins(&one, &two);

    // Projects of today: one gets its small folder now, and the name of the other is taken there.
    two.call(&["project", "new", "shop"]);
    one.call(&["project", "new", "shop"]);
    fs::create_dir(one.path.join("code")).unwrap();
    let code = one.path.join("code");
    one.call(&["project", "open", code.to_str().unwrap()]);
    one.call(&["project", "location", "code", "all-computers"]);
    one.call(&["project", "location", "shop", "all-computers"]);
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
    one.call(&["project", "location", "code", "this-computer"]);
    eventually("the account has one", || cloud.names() == ["store"]);
    let second = two.serve();
    eventually("the second one has the name", || {
        named(&two, "store").is_some() && named(&two, "code").is_none()
    });
    assert!(theirs.join("README.md").exists());
    assert!(named(&one, "code").unwrap().get("location").is_none());

    // In use there, it stays there, for itself.
    two.run(&["tab", "new", "store", "--", "sleep", "100"]);
    one.call(&["project", "remove", "store"]);
    eventually("it is only there", || {
        cloud.names().is_empty() && named(&two, "store").unwrap().get("location").is_none()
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
