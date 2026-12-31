//! Closing a tab, an agent, or a project for good, from its row or from the panel. The server looks first. When something
//! runs or is not saved, the person gets one question, and Enter alone ends nothing.

use kea_client::{PaneId, ProjectId, Reason, TabId};
use rune::{El, Key, KeyEvent, Tx, col, row, text};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::button::{Is, Rank, button};
use crate::choice::UNREAD;
use crate::draw::{floating, rgb};
use crate::ground;
use crate::keys::key;
use crate::layout::{EDGE, STEP};
use crate::leader::Leader;
use crate::link::{Answer, Ended, clean};
use crate::machine::{At, HERE, On};
use crate::order::{Did, To};
use crate::panel::Choice;
use crate::shortcuts::InList;
use crate::sidebar::{Owned, Waiting, blocks, find};
use crate::team::{self, Teams};
use crate::theme::Theme;
use crate::window::{Hears, Window};

const WIDEST: f32 = 440.0;
/// Around the box.
const AIR: f32 = 16.0;
/// So many things that are in the way have a line each.
const MOST: usize = 4;
/// The person read what goes for good, and wants it.
const DELETE: &str = "delete_all_data";

/// What a person closes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Closes {
    /// The panes of the row of a tab. Another agent there has a row of its own, and goes on.
    Row(On<TabId>),
    /// All panes of a tab.
    Tab(On<TabId>),
    Agent(On<PaneId>),
    /// On each machine of the window that has it.
    Project(On<ProjectId>),
    /// The same, but the project is only put away.
    Archive(On<ProjectId>),
}

/// How a project goes from the sidebar.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Goes {
    Archived,
    Removed,
}

impl Goes {
    fn command(self) -> &'static str {
        match self {
            Goes::Archived => "project.archive",
            Goes::Removed => "project.remove",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Goes::Archived => "archive",
            Goes::Removed => "remove",
        }
    }
}

/// What it is about, in words from before anything closed.
struct About {
    title: String,
    is: What,
}

enum What {
    Panes {
        panes: Vec<On<PaneId>>,
        /// The only one is hidden already.
        is_hidden: bool,
    },
    Project {
        goes: Goes,
        /// Those that are not done.
        tasks: usize,
        /// It is not local.
        is_shared: bool,
        /// The computers that have it and cannot be asked now.
        away: Vec<String>,
    },
}

/// `Sent` becomes `Kept` when the server closed nothing. When it did, the part is gone.
enum Step {
    Sent(Answer),
    /// And this is in the way.
    Kept(Map<String, Value>),
}

/// What one machine does.
struct Part {
    machine: At,
    command: &'static str,
    args: Map<String, Value>,
    step: Step,
}

pub struct Closing {
    about: About,
    parts: Vec<Part>,
    /// The keys wait for its end, because the pane that has them closes.
    holds: Option<oneshot::Sender<Result<Map<String, Value>, kea_client::Refused>>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Spot {
    Cancel,
    Keep,
    /// The other way for a project that somebody removes.
    Archive,
    End,
}

/// The box with the question. All of its parts are [`Step::Kept`].
pub struct Asks {
    closing: Closing,
    lines: Vec<String>,
    at: Spot,
    /// Since when it is there. A key right after that was meant for something else.
    since: f64,
}

fn counted(count: usize, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    }
}

impl Asks {
    fn spots(&self) -> &'static [Spot] {
        match self.closing.about.is {
            What::Panes {
                is_hidden: false, ..
            } => &[Spot::Cancel, Spot::Keep, Spot::End],
            What::Project {
                goes: Goes::Removed,
                ..
            } => &[Spot::Cancel, Spot::Archive, Spot::End],
            What::Panes { .. } | What::Project { .. } => &[Spot::Cancel, Spot::End],
        }
    }

    fn step(&mut self, by: isize) {
        let spots = self.spots();
        let at = spots.iter().position(|spot| *spot == self.at).unwrap_or(0);
        self.at = spots[at.saturating_add_signed(by).min(spots.len() - 1)];
    }

    /// `w`, `h`: of the window.
    pub fn view(&self, (w, h): (f32, f32), theme: &Theme) -> El {
        let theme = &theme.on(&theme.grounds.floats);
        let width = WIDEST.min(w - 2.0 * AIR);
        let title = text(self.closing.about.title.clone())
            .font(theme.medium)
            .color(rgb(theme.ink));
        let lines = self.lines.iter().map(|line| {
            let line = text(line.clone()).font(theme.font).color(rgb(theme.quiet));
            line.wrap().w(width - 2.0 * EDGE)
        });
        let buttons = self.spots().iter().map(|spot| {
            let spot = *spot;
            let (says, rank) = match (spot, &self.closing.about.is) {
                (Spot::Cancel, _) => ("Cancel", Rank::Other),
                (Spot::Keep, _) => ("Keep it running, hidden", Rank::Main),
                (Spot::End, What::Panes { .. }) => ("End it", Rank::Danger),
                (Spot::Archive, _) => ("Archive", Rank::Other),
                (Spot::End, What::Project { goes, .. }) => match goes {
                    Goes::Archived => ("Archive", Rank::Main),
                    Goes::Removed => ("Remove", Rank::Danger),
                },
            };
            let is = if self.at == spot {
                Is::Chosen
            } else {
                Is::Ready
            };
            button(says, rank, is, theme)
                .on_press(move |s: &mut Window, tx: &mut Tx| s.click_in_closing(spot, tx))
        });
        let card = col()
            .key("closing")
            .role("dialog")
            .label(self.closing.about.title.clone())
            .w(width)
            .max_h((h - 2.0 * AIR).max(100.0))
            .padding(EDGE)
            .gap(STEP)
            .on_press(|_: &mut Window| {})
            .child(title.wrap().w(width - 2.0 * EDGE))
            .children(lines)
            .child(
                row()
                    .w_full()
                    .mt(STEP)
                    .gap(STEP)
                    .justify_end()
                    .children(buttons),
            );
        // All under it waits, and a click there closes nothing.
        rune::el()
            .absolute(0.0, 0.0)
            .size(w, h)
            .center()
            .fill(ground::behind(theme))
            .on_press(|s: &mut Window, tx: &mut Tx| s.click_in_closing(Spot::Cancel, tx))
            .child(floating(card, theme))
    }
}

fn list(result: &Map<String, Value>, name: &str) -> Vec<Value> {
    let list = result.get(name).and_then(Value::as_array);
    list.cloned().unwrap_or_default()
}

impl Window {
    /// The cross or the middle button on a row. The rows move up when one goes, so the second half of a double click would
    /// close the next one.
    pub fn click_to_close(&mut self, what: Closes, tx: &mut Tx) {
        let now = tx.clock();
        if self.clicked_close.is_none_or(|last| now >= last + UNREAD) {
            self.clicked_close = Some(now);
            self.does(Did::Chose(Choice::CloseForGood(what)), tx);
        }
    }

    /// The person closes this. What rests ends at once.
    pub fn close_for_good(&mut self, what: Closes, tx: &mut Tx) {
        let made = match what {
            Closes::Project(project) => self.closes_project(project, Goes::Removed),
            Closes::Archive(project) => self.closes_project(project, Goes::Archived),
            Closes::Row(_) | Closes::Tab(_) | Closes::Agent(_) => self.closes_panes(what),
        };
        if let Some((about, calls)) = made {
            self.send_closing(about, calls, tx);
        }
    }

    fn closes_panes(&self, what: Closes) -> Option<(About, Vec<Call>)> {
        let teams = Teams::new(&self.machines);
        let (machine, panes, name) = match what {
            Closes::Agent(pane) => {
                // With what its row stands for beside it.
                let blocks = blocks(&self.machines);
                let mut groups = blocks.iter().flat_map(|block| teams.rows(&block.members));
                let with = groups.find_map(|group| {
                    let mut seats = group.agents.iter();
                    let seat = seats.find(|seat| seat.id() == pane)?;
                    Some(
                        seat.with
                            .iter()
                            .map(|one| pane.machine.on(one.id))
                            .collect(),
                    )
                });
                let with: Vec<_> = with.unwrap_or_default();
                let panes = std::iter::once(pane).chain(with).collect();
                (pane.machine, panes, teams.called(pane)?)
            }
            Closes::Row(id) | Closes::Tab(id) => {
                let work = self.machines[id.machine.0].server.now()?;
                let mut tabs = work.projects.iter().flat_map(|project| &project.tabs);
                let tab = tabs.find(|tab| tab.id == id.id)?;
                let blocks = blocks(&self.machines);
                let mut groups = blocks.iter().flat_map(|block| teams.rows(&block.members));
                let group = groups.find(|group| id.machine.on(group.tab.id) == id);
                let panes: Vec<_> = match (what, &group) {
                    (Closes::Row(_), Some(group)) => group.panes.clone(),
                    _ => team::shown(tab).collect(),
                };
                let panes: Vec<_> = panes.iter().map(|pane| id.machine.on(pane.id)).collect();
                // As its row says it.
                let of_tab = match (what, &group) {
                    (Closes::Row(_), Some(group)) => teams.tab_name(id.machine, tab, &group.panes),
                    _ => tab.name.as_deref(),
                };
                let main = group.map(|group| id.machine.on(group.main().id));
                let name = match of_tab {
                    Some(name) => name.to_owned(),
                    None => teams.called(main.or(panes.first().copied())?)?,
                };
                (id.machine, panes, name)
            }
            Closes::Project(_) | Closes::Archive(_) => return None,
        };
        self.machines[machine.0].server.now()?;
        let is_hidden = match (&panes[..], what) {
            ([pane], Closes::Agent(_)) => {
                matches!(find(&self.machines, *pane)?.0, Waiting::Hidden(_))
            }
            _ => false,
        };
        let mut args = these(&panes);
        args.insert("busy".to_owned(), json!("ask"));
        let about = About {
            title: format!("Close “{name}”?"),
            is: What::Panes { panes, is_hidden },
        };
        Some((about, vec![(machine, "pane.close", args)]))
    }

    fn closes_project(&self, id: On<ProjectId>, goes: Goes) -> Option<(About, Vec<Call>)> {
        let blocks = blocks(&self.machines);
        let block = blocks.iter().find(|block| block.has(id))?;
        if matches!(block.owner, Owned::Away(_)) {
            return None;
        }
        let is_there = |at: At| self.machines[at.0].server.now().is_some();
        let away = block.members.iter().filter(|(at, ..)| !is_there(*at));
        let away: Vec<_> = away
            .map(|(at, ..)| self.machines[at.0].name.clone())
            .collect();
        let members = block.members.iter().filter(|(at, ..)| is_there(*at));
        let (mut tabs, mut hidden) = (0, 0);
        let mut tasks = Vec::new();
        for (_, work, project) in members.clone() {
            tabs += project.tabs.len();
            hidden += project.hidden.len();
            let own = work.tasks.iter();
            let own = own.filter(|task| task.project == project.id && !task.is_done());
            // Each machine has the tasks of a project that is not local, with the same number.
            let is_shared = !project.place.is_local();
            tasks.extend(own.map(|task| (is_shared, task.id)));
        }
        tasks.sort_unstable();
        tasks.dedup_by(|one, other| one.0 && one == other);
        let (first, _, project) = members.clone().next()?;
        let name = match block.owner {
            Owned::Here => &project.name,
            Owned::Away(guest) | Owned::Removed(guest) => &guest.project.name,
        };
        let open = [(tabs, "tab"), (hidden, "hidden pane")];
        let open = open.into_iter().filter(|(count, _)| *count > 0);
        let open: Vec<_> = open.map(|(count, one)| counted(count, one)).collect();
        // One that is archived comes back, so with nothing open it goes at once.
        let is_asked = goes == Goes::Removed || !open.is_empty();
        let about = About {
            title: match open.is_empty() {
                true if goes == Goes::Archived => format!("Archive {name}?"),
                true => format!("Remove {name}?"),
                false => {
                    let open = open.join(" and ");
                    format!("Close {open} and {} {name}?", goes.word())
                }
            },
            is: What::Project {
                goes,
                tasks: tasks.len(),
                is_shared: !project.place.is_local(),
                away,
            },
        };
        let args = |project: ProjectId| Map::from_iter([("project".to_owned(), json!(project))]);
        if !is_asked {
            return Some((about, vec![(*first, goes.command(), args(project.id))]));
        }
        let calls = members.map(|(at, _, project)| {
            let mut args = args(project.id);
            args.insert("open".to_owned(), json!("ask"));
            (*at, goes.command(), args)
        });
        Some((about, calls.collect()))
    }

    fn send_closing(&mut self, about: About, calls: Vec<Call>, tx: &mut Tx) {
        let is_old = |(at, command, args): &&Call| {
            let mut new = ["busy", "open", DELETE].into_iter();
            // The whole command can be new there.
            let is_archive = |name| *command == Goes::Archived.command() && name == "open";
            // Without it, an older Kea would remove the project and keep its data.
            let is_remove = |name| *command == Goes::Removed.command() && name == DELETE;
            let is_sent = |name| args.contains_key(name) || is_archive(name) || is_remove(name);
            new.any(|name| is_sent(name) && !self.takes(*at, command, name))
        };
        if let Some((at, ..)) = calls.iter().find(is_old) {
            let on = match *at {
                HERE => "this machine",
                at => &self.machines[at.0].name,
            };
            let why = format!("The Kea on {on} needs an update to close this.");
            return self.complain(&why, tx.clock());
        }
        let focus = self.focus();
        let has_keys = match &about.is {
            What::Panes { panes, .. } => focus.is_some_and(|focus| panes.contains(&focus)),
            What::Project { .. } => self.project().is_some_and(|(project, _)| {
                let id = json!(project.id.id);
                let mut calls = calls.iter();
                calls.any(|(at, _, args)| *at == project.machine && args["project"] == id)
            }),
        };
        let mut away = Vec::new();
        let parts = calls.into_iter().filter_map(|(machine, command, args)| {
            let Some(answer) = self.call(command, machine, None, args.clone()) else {
                away.push(self.machines[machine.0].name.clone());
                return None;
            };
            let step = Step::Sent(answer);
            Some(Part {
                machine,
                command,
                args,
                step,
            })
        });
        let parts: Vec<_> = parts.collect();
        if parts.is_empty() {
            return self.complain("Not connected.", tx.clock());
        }
        if !away.is_empty() {
            let why = format!(
                "Not connected with {}: nothing closes there.",
                away.join(", ")
            );
            self.complain(&why, tx.clock());
        }
        // What one types now is for the pane that comes next.
        let holds = has_keys.then(|| {
            let (holds, end) = oneshot::channel();
            self.wait(To::Next, self.shown_machine(), Some(Answer(end)), tx);
            holds
        });
        self.closings.push(Closing {
            about,
            parts,
            holds,
        });
    }

    /// What the servers answered. Gives whether there is something new to draw.
    pub fn take_closings(&mut self, now: f64) -> bool {
        let mut is_new = false;
        let mut wrong = Vec::new();
        let mut left = Vec::new();
        for mut closing in std::mem::take(&mut self.closings) {
            closing.parts.retain_mut(|part| {
                let Step::Sent(answer) = &mut part.step else {
                    return true;
                };
                let Some(ended) = answer.take() else {
                    return true;
                };
                is_new = true;
                match ended {
                    Ended::Did(result) if result.contains_key("busy") => {
                        part.step = Step::Kept(result);
                        return true;
                    }
                    // Such as a program in a terminal of Neovim's own.
                    Ended::Did(result)
                        if result.get("closed") == Some(&json!("hidden"))
                            && part.args.contains_key("busy") =>
                    {
                        wrong.push("It did not end. It goes on, hidden.".to_owned());
                    }
                    Ended::Did(result) => {
                        let waits = result.get("waits").and_then(Value::as_str);
                        wrong.extend(waits.map(clean));
                    }
                    // It went by itself.
                    Ended::Refused(why) if why.reason == Reason::NoSuchPane => {
                        let is_there = |pane: &On<PaneId>| find(&self.machines, *pane).is_some();
                        if let What::Panes { panes, .. } = &closing.about.is
                            && !panes.iter().any(is_there)
                        {
                            return false;
                        }
                        let why = "A part of it ended just now, and the rest is still open. Close it again.";
                        wrong.push(why.to_owned());
                    }
                    // With the same project on another computer.
                    Ended::Refused(why) if why.reason == Reason::NoSuchProject => {}
                    Ended::Refused(why) => wrong.push(clean(&why.why)),
                    Ended::Lost => wrong.push("The connection ended. It can still close.".into()),
                }
                false
            });
            if closing.parts.is_empty() {
                if let Some(holds) = closing.holds.take() {
                    let _ = holds.send(Ok(Map::new()));
                }
                continue;
            }
            let is_kept = |part: &Part| matches!(part.step, Step::Kept(_));
            if closing.parts.iter().all(is_kept) {
                // The pane is still there, and what one typed was not for it.
                closing.holds = None;
                // Never over something else that the person does.
                if matches!(self.hears, Hears::Leader(Leader::Off | Leader::Ended)) {
                    self.composed.clear();
                    let asks = self.asks_closing(closing, now);
                    self.hear(Hears::Closing(Box::new(asks)));
                    is_new = true;
                    continue;
                }
            }
            left.push(closing);
        }
        self.closings = left;
        for why in wrong {
            self.complain(&why, now);
        }
        is_new
    }

    fn asks_closing(&self, mut closing: Closing, now: f64) -> Asks {
        // It can have more tabs and tasks than when the person last saw it.
        if let (What::Project { goes, .. }, [part, ..]) = (&closing.about.is, &closing.parts[..])
            && let Some(id) = part.args["project"].as_u64()
            && let Some((about, _)) = self.closes_project(part.machine.on(ProjectId(id)), *goes)
        {
            closing.about = about;
        }
        let teams = Teams::new(&self.machines);
        let is_one = matches!(&closing.about.is, What::Panes { panes, .. } if panes.len() == 1);
        let mut lines = Vec::new();
        let mut loses = false;
        let mut stays = Vec::new();
        // The machine that counted. A second one with the same says nothing new.
        let mut others: Vec<(At, String)> = Vec::new();
        for part in &closing.parts {
            let Step::Kept(result) = &part.step else {
                continue;
            };
            let more = list(result, "stays").into_iter();
            stays.extend(more.filter_map(|one| Some(clean(one.as_str()?))));
            if let Some(says) = result.get("others").and_then(Value::as_str).map(clean)
                && !others.iter().any(|(_, one)| *one == says)
            {
                others.push((part.machine, says));
            }
            loses |= !list(result, "buffers").is_empty();
            let busy = list(result, "busy").into_iter();
            for (pane, why) in busy.zip(list(result, "why")) {
                let pane = pane.as_u64().map(|id| part.machine.on(PaneId(id)));
                let name = pane.and_then(|pane| teams.called(pane));
                let why = why.as_str().unwrap_or_default().to_owned();
                lines.push(match name {
                    Some(name) if !is_one => format!("“{name}” {why}."),
                    _ => format!("It {why}."),
                });
            }
        }
        if lines.len() > MOST {
            let more = lines.len() - (MOST - 1);
            lines.truncate(MOST - 1);
            lines.push(format!("And {more} more."));
        }
        if loses {
            lines.push("What is not saved is lost when it ends.".to_owned());
        }
        let at = match &closing.about.is {
            What::Panes {
                is_hidden: false, ..
            } => Spot::Keep,
            What::Panes { .. } => Spot::Cancel,
            What::Project {
                goes,
                tasks,
                is_shared,
                away,
            } => {
                for name in away {
                    lines.push(format!(
                        "“{name}” is away, so nobody knows what is open there."
                    ));
                }
                match goes {
                    Goes::Archived => {
                        let stay = "Its notes, tasks, and conversations stay.";
                        lines.push(match is_shared {
                            true => format!("It goes from your other computers too. {stay}"),
                            false => stay.to_owned(),
                        });
                    }
                    Goes::Removed => {
                        let also = match is_shared {
                            true => ", also on your other computers and in your account",
                            false => "",
                        };
                        let open = match tasks {
                            0 => String::new(),
                            count => format!(" ({count} open)"),
                        };
                        lines.insert(0, format!(
                            "Its tasks{open}, notes, and saved conversations are deleted for good{also}. Folders that you added stay."
                        ));
                        let others = others.iter().map(|(at, says)| match (is_shared, *at) {
                            (false, _) => format!("Deleted too: {says}."),
                            (true, HERE) => format!("Deleted too: {says}, counted here."),
                            (true, at) => {
                                let name = &self.machines[at.0].name;
                                format!("Deleted too: {says}, counted on {name}.")
                            }
                        });
                        lines.splice(1..1, others);
                        lines.extend(stays.iter().map(|one| format!("This stays: {one}")));
                    }
                }
                Spot::Cancel
            }
        };
        Asks {
            closing,
            lines,
            at,
            since: now,
        }
    }

    /// A key while the question is there. Nothing under it gets one.
    pub fn key_in_closing(&mut self, event: &KeyEvent, is_repeat: bool, tx: &mut Tx) {
        let does = key(event).and_then(|key| self.shortcuts.now.in_list(&key));
        let Hears::Closing(asks) = &mut self.hears else {
            return;
        };
        let steps = does.and_then(InList::steps);
        match &event.key {
            Key::Left => asks.step(-1),
            Key::Tab if event.mods.shift => asks.step(-1),
            Key::Right | Key::Tab => asks.step(1),
            Key::Enter if is_repeat || tx.clock() < asks.since + UNREAD => {}
            Key::Enter => {
                let at = asks.at;
                self.answer_closing(at, tx);
            }
            Key::Escape => self.answer_closing(Spot::Cancel, tx),
            _ if does == Some(InList::Close) => self.answer_closing(Spot::Cancel, tx),
            _ if does == Some(InList::Into) => asks.step(1),
            _ => asks.step(steps.unwrap_or(0).signum()),
        }
    }

    fn click_in_closing(&mut self, spot: Spot, tx: &mut Tx) {
        match &self.hears {
            // The second half of a double click on the cross.
            Hears::Closing(asks) if tx.clock() < asks.since + UNREAD => {}
            _ => self.answer_closing(spot, tx),
        }
    }

    fn answer_closing(&mut self, spot: Spot, tx: &mut Tx) {
        if !matches!(self.hears, Hears::Closing(_)) {
            return;
        }
        let ended = Hears::Leader(Leader::Ended);
        let Hears::Closing(asks) = std::mem::replace(&mut self.hears, ended) else {
            return;
        };
        let Closing {
            mut about, parts, ..
        } = asks.closing;
        if spot == Spot::Cancel {
            return;
        }
        if let (Spot::Archive, What::Project { goes, .. }) = (spot, &mut about.is) {
            *goes = Goes::Archived;
        }
        let is_there = |pane: &On<PaneId>| find(&self.machines, *pane).is_some();
        if let What::Panes { panes, .. } = &mut about.is {
            // One can have ended by itself.
            panes.retain(is_there);
            if panes.is_empty() {
                return;
            }
        }
        let calls = parts.into_iter().map(|part| {
            let mut args = match &about.is {
                What::Panes { panes, .. } => these(panes),
                What::Project { .. } => part.args,
            };
            let command = match about.is {
                What::Project { goes, .. } => goes.command(),
                What::Panes { .. } => part.command,
            };
            match command == Goes::Removed.command() {
                true => args.insert(DELETE.to_owned(), json!(true)),
                false => args.remove(DELETE),
            };
            if matches!(spot, Spot::End | Spot::Archive) {
                let is_project = matches!(about.is, What::Project { .. });
                let name = if is_project { "open" } else { "busy" };
                args.insert(name.to_owned(), json!("end"));
                if let Step::Kept(mut result) = part.step {
                    // What came since the question gets a new one.
                    args.insert("seen".to_owned(), json!(list(&result, "busy")));
                    if is_project {
                        args.insert("panes".to_owned(), json!(list(&result, "panes")));
                    }
                    if let Some(buffers) = result.remove("buffers") {
                        args.insert("buffers".to_owned(), buffers);
                        if !is_project {
                            args.insert("unsaved".to_owned(), json!("drop"));
                        }
                    }
                }
            }
            (part.machine, command, args)
        });
        let calls = calls.collect();
        self.send_closing(about, calls, tx);
    }
}

/// A command for one machine.
type Call = (At, &'static str, Map<String, Value>);

/// All of them close with one command, or none.
fn these(panes: &[On<PaneId>]) -> Map<String, Value> {
    let mut args = Map::new();
    if let [first, rest @ ..] = panes {
        args.insert("pane".to_owned(), json!(first.id));
        if !rest.is_empty() {
            let rest: Vec<_> = rest.iter().map(|pane| pane.id).collect();
            args.insert("with".to_owned(), json!(rest));
        }
    }
    args
}
