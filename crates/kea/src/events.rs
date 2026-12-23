//! `kea events`: prints each change of the server as it comes.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Write};

use kea_client::{Connection, Layout, PaneId, Project, StateCopy, TabId, Text};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

use crate::cli::{Failure, clean, folder};

/// Goes on until the connection ends, or nobody reads the output any more. A reader that is slow
/// stops only this: the server then sends several changes as one.
pub async fn follow(mut connection: Connection, json: bool) -> Result<(), Failure> {
    connection.subscribe(None).await?;
    let mut copy = StateCopy::default();
    let closed = output_closed();
    tokio::pin!(closed);
    loop {
        let changed = tokio::select! {
            changed = connection.changed() => changed?,
            () = &mut closed => return Ok(()),
        };
        let text = if json {
            let line = serde_json::to_string(&changed);
            line.map_err(|e| Failure::Other(e.to_string()))? + "\n"
        } else {
            let revision = changed.position.revision;
            let is_first = copy.position().is_none();
            let before = copy.projects().to_vec();
            copy.apply(changed)?;
            match is_first {
                true => format!("{revision}  projects now: {}\n", copy.projects().len()),
                false => lines(revision, &before, copy.projects()),
            }
        };
        let mut out = io::stdout();
        match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(()),
            Err(e) => return Err(Failure::Other(format!("cannot write the output: {e}"))),
        }
    }
}

/// Ends when the reader of the output is gone, as in `kea events | head -1`. Without it, that
/// would wait for one more change. Never ends for an output that cannot tell, such as a file.
#[expect(
    unsafe_code,
    reason = "tokio cannot check that a descriptor stays open"
)]
async fn output_closed() {
    // Linux reports a closed pipe as an error, and macOS as the end of what can be read.
    let interest = Interest::READABLE | Interest::ERROR;
    // SAFETY: nothing in this program closes or replaces the standard output.
    if let Ok(output) = unsafe { AsyncFd::register_with_interest(io::stdout(), interest) } {
        while let Ok(mut guard) = output.ready(interest).await {
            let ready = guard.ready();
            if ready.is_error() || ready.is_read_closed() || ready.is_write_closed() {
                return;
            }
            // Only input, such as keys in a terminal.
            guard.clear_ready();
        }
    }
    std::future::pending().await
}

/// A line for each project that is different.
fn lines(revision: u64, before: &[Project], now: &[Project]) -> String {
    let mut text = String::new();
    let mut line = |project: &Project, what: &str| {
        text += &format!("{revision}  {}: {what}\n", clean(&project.name));
    };
    for old in before {
        if now.iter().all(|new| new.id != old.id) {
            line(old, "removed");
        }
    }
    for new in now {
        match before.iter().find(|old| old.id == new.id) {
            Some(old) if old == new => {}
            Some(old) => line(new, &differences(old, new).join(", ")),
            None => {
                let nothing = Project {
                    folders: Vec::new(),
                    tabs: Vec::new(),
                    hidden: Vec::new(),
                    ..new.clone()
                };
                let mut what = vec![format!("new project {}", new.id.0)];
                what.extend(differences(&nothing, new));
                line(new, &what.join(", "));
            }
        }
    }
    text
}

/// What is different, and not each step: a client can get several changes as one.
fn differences(old: &Project, new: &Project) -> Vec<String> {
    let mut found = Vec::new();
    if old.name != new.name {
        found.push(format!("renamed from {}", clean(&old.name)));
    }
    let missing = |from: &[Text], other: &[Text]| -> Vec<String> {
        let missing = from.iter().filter(|path| !other.contains(path));
        missing.map(|path| folder(path.clone())).collect()
    };
    for path in missing(&new.folders, &old.folders) {
        found.push(format!("folder {path} added"));
    }
    for path in missing(&old.folders, &new.folders) {
        found.push(format!("folder {path} removed"));
    }

    let tabs = |project: &Project| -> BTreeMap<TabId, Option<String>> {
        (project.tabs.iter())
            .map(|tab| (tab.id, tab.name.clone()))
            .collect()
    };
    let (old_tabs, new_tabs) = (tabs(old), tabs(new));
    for (id, name) in &new_tabs {
        let name = name.as_deref().map(clean).unwrap_or_default();
        match old_tabs.get(id) {
            None => found.push(format!("tab {} opened", id.0)),
            Some(old) if *old != new_tabs[id] => {
                found.push(format!("tab {} renamed to {name}", id.0));
            }
            Some(_) => {}
        }
    }
    let (old_panes, new_panes) = (places(old), places(new));
    for (id, place) in &new_panes {
        let what = match (old_panes.get(id), place) {
            (Some(old), new) if old == new => continue,
            (_, None) => "hidden".to_owned(),
            (None, Some(tab)) => format!("opened in tab {}", tab.0),
            (Some(_), Some(tab)) => format!("shown in tab {}", tab.0),
        };
        found.push(format!("pane {} {what}", id.0));
    }
    for id in old_panes.keys().filter(|id| !new_panes.contains_key(id)) {
        found.push(format!("pane {} ended", id.0));
    }
    for id in old_tabs.keys().filter(|id| !new_tabs.contains_key(id)) {
        found.push(format!("tab {} closed", id.0));
    }
    if found.is_empty() {
        found.push("layout changed".to_owned());
    }
    found
}

/// The tab of each pane. `None`: it is hidden.
fn places(project: &Project) -> BTreeMap<PaneId, Option<TabId>> {
    fn add(places: &mut BTreeMap<PaneId, Option<TabId>>, tab: TabId, layout: &Layout) {
        match layout {
            Layout::Pane(pane) => {
                places.insert(pane.id, Some(tab));
            }
            Layout::Split { parts, .. } => {
                (parts.iter()).for_each(|part| add(places, tab, &part.layout));
            }
        }
    }
    let mut places: BTreeMap<_, _> = project.hidden.iter().map(|p| (p.id, None)).collect();
    for tab in &project.tabs {
        add(&mut places, tab.id, &tab.layout);
    }
    places
}
