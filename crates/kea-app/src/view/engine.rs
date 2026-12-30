//! Runs the code of a view: PsychoScript, which comes with Rune, in a headless process. The code has no files, no network, no
//! timers, and little time and memory. What it draws is data ([`Part`]), so nothing here needs a window.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::Read;
use std::time::{Duration, Instant};

use kea_client::Settings;
use kea_client::theme::Colours;
use rune_psychoscript::{Data, ErrorKind, Script, ScriptError, ScriptOptions, Sources, Val};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::look::{With, look};
use super::parts::{self, Child, Own, Part, Texts, count, pictures, words};
use super::picture::Pictures;
use crate::theme::Theme;

/// For one call. A debug build is many times slower.
const MOST_TIME: Duration = Duration::from_millis(if cfg!(debug_assertions) { 1000 } else { 50 });
/// The engine cannot stop a regular expression, so it ends long after its time.
const TOO_SLOW: Duration = MOST_TIME.saturating_mul(10);
const MOST_MEMORY: usize = 16 << 20;
/// `kea.js` has these two also, with the line. But the code of the view runs beside it, and can change what it uses.
const MOST_PARTS: usize = 5000;
const MOST_CALLS: usize = 16;
/// Of what one call gives, in bytes.
pub(super) const MOST_SAID: usize = 2 << 20;
/// Of the paths of all its shapes, in bytes. One arc is only a few of them, and some work to draw.
const MOST_PATHS: usize = 256 << 10;
const MOST_PICTURES: usize = 100;
/// What a view gives to its next version, in bytes.
const MOST_KEPT: usize = 64 << 10;

pub enum Engine {
    Here(Box<Local>),
    Child(Box<super::process::Pipe>),
}

pub struct Local {
    script: Script,
    /// To find the place of an error.
    code: String,
    /// It took too much time or memory, and cannot go on.
    is_dead: bool,
}

/// What a function of the view did.
#[derive(Debug, Default, PartialEq, Deserialize)]
pub struct Did {
    pub calls: Vec<Call>,
    /// The fields that have another text now.
    pub set: Texts,
    /// The menu or the card that is open closes.
    pub closes: bool,
    /// Goes into the clipboard of the person.
    pub copies: Option<String>,
}

/// A command of its plugin that a press wants to run.
#[derive(Debug, PartialEq, Deserialize)]
pub struct Call {
    pub command: String,
    pub args: Map<String, Value>,
}

impl Engine {
    pub fn start(code: &str) -> Result<Engine, String> {
        let options = ScriptOptions::new()
            .with_ui(false)
            .time_limit(MOST_TIME)
            .memory_limit(MOST_MEMORY)
            .setup(|host| {
                let module = host.ctx().new_object(1);
                host.register_module("@kea/view", module);
                Ok(())
            })
            .start(|ctx, module, _| {
                // What the compiler makes of JSX.
                for (global, own) in [("__rune_jsx", "jsx"), ("__rune_jsx_s", "styled")] {
                    let does = ctx.obj_get_str(module, own).unwrap_or(Val::UNDEFINED);
                    ctx.set_global(global, does);
                }
                ctx.set_global("__rune_frag", Val::NULL);
                // Nothing would run them.
                for name in ["setTimeout", "setInterval", "task"] {
                    ctx.set_global(name, Val::UNDEFINED);
                }
                Ok(())
            });
        let sources = Sources::new()
            .with("kea.js", include_str!("kea.js"))
            .with("view.tsx", code)
            .entry("kea.js");
        let script = Script::with_options("view", sources, options);
        if let Some(error) = script.error() {
            return Err(said(&error, code));
        }
        let mut engine = Self::Here(Box::new(Local {
            script,
            code: code.to_owned(),
            is_dead: false,
        }));
        engine.ask("load", None)?;
        Ok(engine)
    }

    pub fn is_dead(&self) -> bool {
        match self {
            Self::Here(local) => local.is_dead,
            Self::Child(pipe) => pipe.dead(),
        }
    }

    /// What the plugin keeps in memory only, as JSON, for each draw from now on. It can be long, so it goes to the
    /// program only when it is another one.
    pub fn remember(&mut self, memory: &str) -> Result<(), String> {
        self.query("remember", Some(memory.to_owned())).map(drop)
    }

    /// `state`: what the plugin keeps, as JSON.
    pub fn draw(&mut self, state: &str, texts: &Texts) -> Result<Vec<Part>, String> {
        let parts = self.prepare(state, texts)?;
        self.ask("shown", None)?;
        Ok(parts)
    }

    pub fn prepare(&mut self, state: &str, texts: &Texts) -> Result<Vec<Part>, String> {
        let drawn = self.ask("draw", Some(json!({ "state": state, "texts": texts })))?;
        let all: Vec<Child> = serde_json::from_str(&drawn).map_err(|e| {
            match e.to_string().contains("recursion") {
                true => "it has too many elements in each other".to_owned(),
                false => format!("Kea cannot read what it drew: {e}"),
            }
        })?;
        if count(&all) > MOST_PARTS {
            return Err("a view has at most 5,000 elements".to_owned());
        }
        // Whether a property is right is the same with each theme.
        let theme = Theme::new(&Settings::default(), Colours::of_kea());
        let with = With {
            theme: &theme,
            pictures: &Pictures::default(),
        };
        let paths = Cell::new(0);
        let checks = &|own: &Own| {
            let path = own.props.get("d").and_then(Value::as_str);
            paths.set(paths.get() + path.map_or(0, str::len));
            if paths.get() > MOST_PATHS {
                return Err(
                    "the paths of all shapes have more than 256 KB. Show fewer points".to_owned(),
                );
            }
            look(own, &with).map(drop)
        };
        let seen = parts::Seen::default();
        match parts::read(
            all,
            &parts::With {
                checks,
                texts,
                seen,
            },
        ) {
            Ok(parts) => {
                let names = pictures(&parts).into_iter().collect::<BTreeSet<_>>();
                if names.len() > MOST_PICTURES {
                    return Err("a view shows at most 100 pictures at a time".to_owned());
                }
                Ok(parts)
            }
            // Only the code of the view knows the place of an element. So it draws again, and stops there.
            Err(wrong) => {
                let fault = json!({ "nth": wrong.nth, "why": wrong.why });
                let asks = json!({ "state": state, "texts": texts, "wrong": fault });
                Err(self.ask("draw", Some(asks)).err().unwrap_or(wrong.why))
            }
        }
    }

    /// `at`: the number that a part has for it. `may`: a person pressed something, so it can run commands.
    pub fn event(&mut self, at: u64, arg: Value, may: bool, texts: &Texts) -> Result<Did, String> {
        let asks = json!({ "at": at, "arg": arg, "may": may, "texts": texts });
        let did = self.ask("event", Some(asks))?;
        let did: Did = serde_json::from_str(&did)
            .map_err(|_| "the arguments of call() are an object".to_owned())?;
        if did.set.len() > super::MOST_FIELDS {
            return Err("one press changes at most 200 fields".to_owned());
        }
        // `kea.js` says it first, but the code of the view can change what that uses.
        if did.copies.is_some() && !may {
            return Err("copy() works only when somebody presses something".to_owned());
        }
        match did.calls.len() {
            0 => Ok(did),
            _ if !may => Err("call() works only when somebody presses something".to_owned()),
            many if many > MOST_CALLS => Err("one press makes at most 16 calls".to_owned()),
            _ => Ok(did),
        }
    }

    /// What it gives to the next version.
    pub fn save(&mut self) -> Result<String, String> {
        let kept = self.ask("save", None)?;
        match kept.len() <= MOST_KEPT {
            true => Ok(kept),
            false => Err("'save' gave more than 64 KB".to_owned()),
        }
    }

    pub fn restore(&mut self, kept: &str) -> Result<(), String> {
        self.query("restore", Some(kept.to_owned())).map(drop)
    }

    fn ask(&mut self, what: &str, asks: Option<Value>) -> Result<String, String> {
        self.query(what, asks.map(|v| v.to_string()))
    }

    pub fn query(&mut self, what: &str, asks: Option<String>) -> Result<String, String> {
        match self {
            Self::Here(local) => local.query(what, asks),
            Self::Child(pipe) => pipe.query(what, asks),
        }
    }
}

impl Local {
    fn query(&mut self, what: &str, asks: Option<String>) -> Result<String, String> {
        let asks = asks.map(|asks| Data::from_json(&json!(asks)));
        let began = Instant::now();
        let answer = self.script.query(what, asks);
        let answer = self.took(answer)?;
        match began.elapsed() {
            long if long > TOO_SLOW => Err(format!(
                "it took {:.1} seconds, and has 50 ms. Look for a regular expression that takes very long, such as /(a+)+$/",
                long.as_secs_f32()
            )),
            _ => Ok(answer),
        }
    }

    fn took(&mut self, answer: Result<Data, ScriptError>) -> Result<String, String> {
        match answer {
            Ok(answer) => match answer.as_str().unwrap_or("null") {
                long if long.len() > MOST_SAID => Err("it has more than 2 MB of text".to_owned()),
                answer => Ok(answer.to_owned()),
            },
            Err(error) => {
                self.is_dead |= matches!(error.kind, ErrorKind::Timeout | ErrorKind::Memory);
                Err(said(&error, &self.code))
            }
        }
    }
}

/// The place in the view, and what is wrong there, such as `view.tsx:7:12: Kea has no <div>`.
fn said(error: &ScriptError, code: &str) -> String {
    let place = place(&error.message);
    let what = match error.kind {
        ErrorKind::Timeout => "it took more than 50 ms. Is there a loop without an end?",
        ErrorKind::Memory => "it needs more than 16 MB of memory",
        _ => {
            let message = &error.message[..];
            let own = place.as_deref().and_then(|place| {
                let own = message.strip_prefix(place)?;
                Some(own.trim_start_matches(':').trim_start())
            });
            // Behind that are the functions that it came through.
            let message = own.unwrap_or(message);
            let end = message.find("\n    at ").or_else(|| message.find(". at "));
            let end = end.or_else(|| message.find(" at render (view.tsx"));
            let message = message[..end.unwrap_or(message.len())].trim();
            let kinds = ["TypeError: ", "RangeError: ", "Error: "];
            let mut kinds = kinds.into_iter();
            let message = (kinds.find_map(|kind| message.strip_prefix(kind))).unwrap_or(message);
            message.trim_end_matches('.')
        }
    };
    let what: String = what.chars().take(1000).collect();
    let place = place.map(|place| match error.kind {
        ErrorKind::Syntax => place,
        _ => in_source(&place, &what, code),
    });
    match place {
        Some(place) => format!("{place}: {what}"),
        None => what,
    }
}

/// While the code runs, the engine knows the right line, but its column is that of the code that it made of the JSX. So
/// the column is that of the element which the error is about, when the line has it once. Else there is none.
fn in_source(place: &str, what: &str, code: &str) -> String {
    let mut parts = place.split(':').skip(1);
    let number = parts.next().and_then(|line| line.parse::<usize>().ok());
    let Some((number, line)) =
        number.and_then(|nth| Some((nth, code.lines().nth(nth.checked_sub(1)?)?)))
    else {
        return place.to_owned();
    };
    if !line.contains('<') {
        return place.to_owned();
    }
    let tag = what
        .split_once('<')
        .and_then(|(_, rest)| Some(rest.split_once('>')?.0));
    let mut found = tag.into_iter().flat_map(|tag| {
        let at = line.match_indices('<').filter(move |(at, _)| {
            let rest = line[at + 1..].strip_prefix(tag);
            rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric()))
        });
        at.map(|(at, _)| line[..at].chars().count() + 1)
    });
    match (found.next(), found.next()) {
        (Some(column), None) => format!("view.tsx:{number}:{column}"),
        _ => format!("view.tsx:{number}"),
    }
}

/// The first place in the view that an error names.
fn place(message: &str) -> Option<String> {
    let at = message.find("view.tsx:")?;
    let numbers = message[at + "view.tsx:".len()..].split([':', ')', ' ', '\n']);
    let numbers: Vec<_> = numbers
        .take(2)
        .take_while(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    (!numbers.is_empty()).then(|| format!("view.tsx:{}", numbers.join(":")))
}

/// `kea-app --check-view`: draws the view of its input with each state there, and prints its words, or what is wrong.
pub fn check() -> String {
    #[derive(Deserialize)]
    struct Asks {
        code: String,
        states: Vec<String>,
        /// What the plugin keeps in memory only, for the last state.
        memory: Option<String>,
    }
    let mut asks = String::new();
    let read = std::io::stdin().read_to_string(&mut asks);
    let asks = read.map_err(|e| e.to_string()).and_then(|_| {
        serde_json::from_str::<Asks>(&asks).map_err(|e| format!("the input is wrong: {e}"))
    });
    let drawn = asks.and_then(|asks| {
        let Asks {
            code,
            states,
            memory,
        } = asks;
        let mut last = (String::new(), Vec::new());
        // A person can write whatever they want, but at first nobody did.
        let texts = Texts::new();
        let count = states.len();
        for (nth, state) in states.into_iter().enumerate() {
            let memory = memory.as_deref().filter(|_| nth + 1 == count);
            let memory = memory.unwrap_or("null");
            let mut engine = Engine::start(&code)?;
            engine.remember(memory)?;
            engine.draw(&state, &texts)?;
            // As the next version of it will get it.
            let kept = engine.save()?;
            let mut next = Engine::start(&code)?;
            next.restore(&kept)?;
            next.remember(memory)?;
            let parts = next.draw(&state, &texts)?;
            last.0 = words(&parts);
            // Only the server has the folder.
            last.1
                .extend(pictures(&parts).into_iter().map(str::to_owned));
        }
        Ok(last)
    });
    match drawn {
        Ok((words, pictures)) => json!({ "words": words, "pictures": pictures }),
        Err(why) => json!({ "wrong": why }),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(code: &str, state: &str) -> Result<String, String> {
        Ok(words(&Engine::start(code)?.draw(state, &Texts::new())?))
    }

    const PR: &str = include_str!("../../../../plugins/pr/view.tsx");

    /// What the plugin `pr` keeps on the disk and in memory, with one pull request, of which somebody saw `seen`.
    fn pull_page(pull: &str, seen: &str) -> [Value; 2] {
        let said = json!({"by": "mira", "text": "Does it round **once**?", "day": "Today", "time": "09:41"});
        let about = json!({
            "url": "https://github.com/corner/shop/pull/412",
            "title": "Charge the tax of the country", "state": "open", "by": "ada", "you": "you", "text": "It takes 19 %.",
            "age": "1 d", "base": "main", "branch": "country-tax",
            "files": 1, "added": 2, "removed": 1, "review": "required", "merge": "ready", "methods": ["squash", "merge"], "can_close": true, "can_reopen": false,
            "reviewers": [{"who": "you", "says": "waits"}],
            "labels": [{"name": "checkout", "color": "#d4c5f9"}], "closes": [{"pull": "corner/shop#398", "title": "Wrong tax"}],
        });
        let thread = json!({"id": "T_1", "file": "total.ts", "side": "new", "line": 3, "from": 2, "code": "two\nthree", "resolved": false,
            "outdated": false, "review": "R_1", "comments": [said]});
        let mut review = said.clone();
        review["is"] = json!("review");
        review["id"] = json!("R_1");
        review["says"] = json!("changes");
        let open = json!({
            "pull": pull, "load": {"is": "ready"}, "seen": seen, "about": about,
            "entries": [review], "threads": [thread], "has_newer_entries": false, "has_older": true,
            "commits": [{"id": "bbb", "title": "Find the rate"}],
            "checks": [{"id": "7", "name": "test", "state": "failed", "says": "1 failed", "seconds": 61, "url": "https://github.com", "has_log": true}],
            "files": [{"path": "src/total.ts", "change": "changed", "added": 2, "removed": 1, "viewed": "no"}],
            "agents": [{"pane": 4, "name": "country-tax", "computer": "desk", "has_branch": true}],
        });
        let note = json!({"id": 1, "file": "total.ts", "side": "new", "line": 3, "text": "Both?", "quote": "+two"});
        let list =
            json!({"words": "is:open", "count": 25, "load": {"is": "failed", "why": "No network"}});
        [
            json!({"drafts": {pull: {"commit": seen, "all": [note]}}}),
            json!({"computer": "desk", "list": list, "open": open}),
        ]
    }

    /// A load draws only the empty page, so it does not find a fault in the others.
    #[test]
    fn each_part_of_a_pull_request_draws() {
        let [state, mut memory] = pull_page("corner/shop#412", "aaa");
        memory["open"]["newer"] = json!({"commits": 1});
        for (tab, has) in [
            ("summary", "1 of 1 check fails"),
            ("code", "All commits"),
            ("conversation", "requested changes 09:41"),
        ] {
            let first = "let tab: Tab = \"summary\"";
            assert!(PR.contains(first));
            let code = PR.replace(first, &format!("let tab: Tab = {tab:?}"));
            let mut engine = Engine::start(&code).unwrap();
            engine.remember(&memory.to_string()).unwrap();
            let words = words(&engine.draw(&state.to_string(), &Texts::new()).unwrap());
            assert!(
                words.contains(has) && words.contains("Load new commit"),
                "{words}"
            );
        }
    }

    /// Somebody at the page of the plugin `pr`.
    struct Person {
        engine: Engine,
        texts: Texts,
        kept: [Value; 2],
        parts: Vec<Part>,
    }

    impl Person {
        fn at(kept: [Value; 2]) -> Person {
            let mut person = Person {
                engine: Engine::start(PR).unwrap(),
                texts: Texts::new(),
                kept: [Value::Null, Value::Null],
                parts: Vec::new(),
            };
            person.sees(kept);
            person
        }

        fn sees(&mut self, kept: [Value; 2]) {
            self.engine.remember(&kept[1].to_string()).unwrap();
            let drawn = self.engine.draw(&kept[0].to_string(), &self.texts);
            self.parts = drawn.unwrap();
            self.kept = kept;
        }

        fn does(&mut self, at: u64, arg: Value) -> Vec<Call> {
            let did = self.engine.event(at, arg, true, &self.texts).unwrap();
            self.texts.extend(did.set);
            self.sees(self.kept.clone());
            did.calls
        }

        /// The parts that one can press, in their order: their words, and what each does.
        fn buttons(&self) -> Vec<(String, u64)> {
            parts::presses(&self.parts)
        }

        fn presses(&mut self, says: &str) -> Vec<Call> {
            let all = self.buttons();
            let own = all.iter().find(|(own, _)| own.contains(says));
            let at = own.unwrap_or_else(|| panic!("no {says} in {all:?}")).1;
            self.does(at, Value::Null)
        }

        /// In the field whose name begins so.
        fn writes(&mut self, begins: &str, text: &str) {
            let all = parts::fields(&self.parts);
            let own = all.iter().find(|(name, _)| name.starts_with(begins));
            let name = own.unwrap().0.to_owned();
            self.texts.insert(name, text.to_owned());
            self.sees(self.kept.clone());
        }

        fn chooses(&mut self, lines: Value) {
            let at = parts::diff(&self.parts).unwrap().on_lines.unwrap();
            self.does(at, lines);
        }
    }

    #[test]
    fn a_review_belongs_to_one_pull_request_and_is_empty_after_it_went() {
        let [one, two] = ["corner/shop#1", "corner/shop#2"].map(|pull| pull_page(pull, "aaa"));
        let mut person = Person::at(one.clone());
        person.presses("Conversation");
        person.writes("review", "Fine");
        person.writes("comment", "Thanks");
        // One is the choice in the card of the review.
        let comments = |person: &Person| {
            let all = person.buttons();
            all.iter().filter(|(says, _)| says == "Comment").count()
        };
        assert_eq!(comments(&person), 2);
        person.presses("Approve");
        person.sees(two);
        assert_eq!(comments(&person), 1);
        let sent = person.presses("Submit review");
        let plain = json!({"pull": "corner/shop#2", "commit": "aaa", "verdict": "comment"});
        assert_eq!(Value::from(sent[0].args.clone()), plain);

        person.sees(one);
        let sent = person.presses("Submit review");
        assert_eq!(sent[0].args["pull"], "corner/shop#1");
        assert_eq!(
            (&sent[0].args["verdict"], &sent[0].args["text"]),
            (&json!("approve"), &json!("Fine"))
        );
        let sent = person.presses("Submit review");
        assert_eq!(sent[0].args["verdict"], "comment");
        assert_eq!(sent[0].args.get("text"), None);
    }

    #[test]
    fn a_comment_on_lines_names_the_commit_that_somebody_wrote_it_at() {
        let mut person = Person::at(pull_page("corner/shop#1", "aaa"));
        person.presses("Code");
        person.chooses(json!({"file": "total.ts", "side": "new", "from": 20, "to": 20}));
        person.writes("say", "Why?");
        // Another one shows nothing of it.
        person.sees(pull_page("corner/shop#2", "ccc"));
        let all = person.buttons();
        assert!(!all.iter().any(|(says, _)| says == "Comment now"));

        person.sees(pull_page("corner/shop#1", "bbb"));
        let sent = person.presses("Comment now");
        let args = &sent[0].args;
        assert_eq!(
            (&args["line"], &args["commit"], &args["to"]),
            (&json!(20), &json!("aaa"), &json!("bbb"))
        );
    }

    /// The second press comes before the page drew again. And a card is only for the commit that it opened on.
    #[test]
    fn a_card_sends_once_and_goes_with_its_commit() {
        let mut person = Person::at(pull_page("corner/shop#1", "aaa"));
        let all = person.buttons();
        let at = all.iter().find(|(says, _)| says == "Submit review");
        let at = at.unwrap().1;
        let sends = [(), ()].map(|()| {
            let did = (person.engine).event(at, Value::Null, true, &person.texts);
            did.unwrap().calls.len()
        });
        assert_eq!(sends, [1, 0]);
        // The next picture sends again.
        person.sees(person.kept.clone());
        assert_eq!(person.presses("Submit review").len(), 1);

        let has = |person: &Person, card: &str| parts::float(&person.parts, card).is_some();
        assert!(has(&person, "review aaa"));
        person.sees(pull_page("corner/shop#1", "bbb"));
        assert!(has(&person, "review bbb") && !has(&person, "review aaa"));
    }

    /// The button in the bar only opens a card, whose first part is no merge: there the keys stand at first, and the
    /// second press of a double one comes.
    #[test]
    fn a_double_press_on_merge_does_not_merge() {
        let [_, mut memory] = pull_page("corner/shop#1", "aaa");
        memory["open"]["about"]["reviewers"] = json!([]);
        memory["open"]["checks"] = json!([]);
        // Also where only one way is allowed.
        memory["open"]["about"]["methods"] = json!(["squash"]);
        let mut person = Person::at([Value::Null, memory]);
        let all = person.buttons();
        let place = |says: &str| all.iter().position(|(own, _)| own == says).unwrap();
        assert_eq!(
            place("Squash into one commit") + 1,
            place("Squash and merge")
        );
        assert!(person.presses("Squash into one commit").is_empty());
        let sent = person.presses("Squash and merge");
        assert_eq!((&sent[0].command[..], sent.len()), ("merge", 1));
        assert_eq!(sent[0].args["commit"], "aaa");
    }

    #[test]
    fn a_view_draws_its_state_and_hears_presses() {
        let code = r#"import { Button, call, Item, List, Row, Section, Space, Text } from "@kea/view";
type State = { pulls: { number: number; title: string }[] };
let open = false;
export const save = () => ({ open });
export const restore = (old: { open: boolean }) => { open = old.open; };
const Pull = ({ number, title }: { number: number; title: string }) => (
	<Item key={number} onPress={() => call("show", { number })}>
		<Text color="quiet">#{number}</Text><Text>{title}</Text>
	</Item>
);
export function render(state: State | null) {
	const pulls = state?.pulls ?? [];
	return <>
		<Row><Text strong>{pulls.length} open</Text><Space /><Button onPress={() => { open = !open; }}>{open ? "Fold" : "Unfold"}</Button></Row>
		{open && <Section title="Pulls"><List>{pulls.map((pull) => <Pull {...pull} />)}</List></Section>}
	</>;
}"#;
        let state = r#"{"pulls":[{"number":7,"title":"Fix it"}]}"#;
        let mut view = Engine::start(code).unwrap();
        assert_eq!(
            words(&view.draw("null", &Texts::new()).unwrap()),
            "0 open  [Unfold]"
        );
        assert_eq!(
            words(&view.draw(state, &Texts::new()).unwrap()),
            "1 open  [Unfold]"
        );
        assert_eq!(
            view.event(0, Value::Null, true, &Texts::new()),
            Ok(Did::default())
        );
        let open = "1 open  [Fold]\nPulls\n#7  Fix it";
        assert_eq!(words(&view.draw(state, &Texts::new()).unwrap()), open);
        let kept = view.save().unwrap();
        let mut next = Engine::start(code).unwrap();
        next.restore(&kept).unwrap();
        assert_eq!(words(&next.draw(state, &Texts::new()).unwrap()), open);
        let calls = next
            .event(1, Value::Null, true, &Texts::new())
            .unwrap()
            .calls;
        assert_eq!(calls[0].command, "show");
        assert_eq!(calls[0].args["number"], 7);
        // One that fails leaves the presses of what the pane still shows, also when only Rust sees the fault.
        assert!(next.draw(r#"{"pulls":5}"#, &Texts::new()).is_err());
        assert_eq!(
            next.event(1, Value::Null, true, &Texts::new())
                .unwrap()
                .calls,
            calls
        );
    }

    /// An agent begins with these, so they must work.
    #[test]
    fn the_view_of_a_new_plugin_and_that_of_the_guide_work() {
        let new = include_str!("../../../kea-server/src/plugin/new/view.tsx");
        let greeted = drawn(new, r#"["Ada"]"#).unwrap();
        assert!(greeted.contains("1 greeted") && greeted.ends_with("Ada  Enter greets again"));
        let guide = include_str!("../../../kea/skill/view.md");
        let begin = guide.find("  import { call, Button").unwrap();
        let example = &guide[begin..guide.find("- 'state' is what").unwrap()];
        let state = r#"{"pulls": [{"number": 7, "title": "Fix it"}]}"#;
        assert!(drawn(example, state).unwrap().ends_with("#7  Fix it"));
        assert!(drawn(example, "null").unwrap().contains("0 open"));

        // The whole plugins of `kea guide examples`.
        let todo = include_str!("../../../kea/skill/examples/todo/view.tsx");
        assert!(
            drawn(todo, r#"["Milk"]"#)
                .unwrap()
                .contains("Milk  Enter: done")
        );
        assert!(drawn(todo, "null").unwrap().contains("To do: 0"));
        let disk = include_str!("../../../kea/skill/examples/disk/view.tsx");
        let looks = r#"[{"used": 40, "free": 9}, {"used": 41, "free": 8}]"#;
        assert!(drawn(disk, looks).unwrap().contains("8 GB free"));
        assert!(drawn(disk, "null").unwrap().contains("No look"));
    }

    /// The words are those of what somebody would read: beside each other on one line, below each other on two.
    #[test]
    fn a_free_design_has_words_and_keys_as_the_parts_of_kea() {
        let code = r##"import { call, Item, List, Text } from "@kea/view";
export const render = () => <row pad={16} gap="edge" align="start">
  <col w="50%" fill="floats" border="line" pad="edge" onPress={() => call("first")}>
    <text size={32} weight="bold" color="done" tabular>{42}</text>
    <text color="#ff8800">open pulls</text>
  </col>
  <box grow={1} fill="done/15"><row hover="hover" onPress={() => call("second")}><text>Go</text></row></box>
  <col><List><Item key="a" onPress={() => call("third")}><Text>Ada</Text></Item></List></col>
  <rich size={13}>See {{ text: "the page", href: "https://a.test/x", bold: true }}</rich>
  <rich items={["and ", { text: "more", color: "failed" }]} />
</row>;"##;
        let mut view = Engine::start(code).unwrap();
        let parts = view.draw("null", &Texts::new()).unwrap();
        assert_eq!(
            words(&parts),
            "42\nopen pulls\n[Go]\nAda\nSee the page\nand more"
        );
        let presses = parts::spots(&parts)
            .iter()
            .map(|spot| match spot.does {
                parts::Does::Press(at) => at,
                _ => panic!(),
            })
            .collect::<Vec<_>>();
        let pressed = presses.iter().map(|at| {
            view.event(*at, Value::Null, true, &Texts::new())
                .unwrap()
                .calls
                .remove(0)
                .command
        });
        assert_eq!(pressed.collect::<Vec<_>>(), ["first", "second", "third"]);
        // A mouse that only passes runs no command.
        assert!(
            view.event(presses[0], Value::Null, false, &Texts::new())
                .unwrap_err()
                .contains("call() works only")
        );
    }

    /// The pane goes on with what it showed, so its presses must not be those of the draw that failed.
    #[test]
    fn a_draw_that_rust_refuses_leaves_the_presses() {
        let code = r#"import { call } from "@kea/view";
export const render = (state) => <box w={state ? "wide" : 5} onPress={() => call(state ? "new" : "old")} />;"#;
        let mut view = Engine::start(code).unwrap();
        view.draw("null", &Texts::new()).unwrap();
        assert!(view.draw("1", &Texts::new()).is_err());
        let did = view.event(0, Value::Null, true, &Texts::new()).unwrap();
        assert_eq!(did.calls[0].command, "old");
    }

    #[test]
    fn a_long_key_does_not_grow_with_what_is_inside() {
        let code = r#"export const render = () => { let all = <box key="x" />;
for (let at = 0; at < 40; at++) all = <box key={"k".repeat(1000)}>{all}</box>; return all; };"#;
        let parts = Engine::start(code)
            .unwrap()
            .draw("null", &Texts::new())
            .unwrap();
        let Part::Own(mut own) = parts.into_iter().next().unwrap() else {
            panic!()
        };
        while let Some(Part::Own(inside)) = own.children.pop() {
            assert!(inside.id != own.id && inside.id.as_ref().unwrap().len() < 20);
            own = inside;
        }
    }

    #[test]
    fn a_field_has_its_text_and_a_press_can_change_it() {
        let code = r#"import { call, Field, field, setField, Text } from "@kea/view";
export const render = () => <>
  <Field name="new" placeholder="What to buy" onEnter={() => { call("add", { what: field("new") }); setField("new", ""); }} />
  <Text>{field("new").length} letters</Text></>;"#;
        let mut view = Engine::start(code).unwrap();
        let texts = Texts::from([("new".to_owned(), "milk".to_owned())]);
        let parts = view.draw("null", &texts).unwrap();
        assert_eq!(words(&parts), "new: [milk]\n4 letters");
        let did = view.event(0, Value::Null, true, &texts).unwrap();
        assert_eq!(did.calls[0].args["what"], "milk");
        assert_eq!(did.set["new"], "");
    }

    #[test]
    fn an_error_says_the_place_and_what_helps() {
        let of = |body: &str| {
            let code = format!(
                "import {{ call, Row, List, Text, Button, Head, Key, Menu, Card, Diff }} from \"@kea/view\";\nexport const render = (state) =>\n  {body};"
            );
            drawn(&code, "null").unwrap_err()
        };
        let wrong = [
            (
                "<div>x</div>",
                "view.tsx:3:3: Kea has no <div>. It has <row>, <col>",
            ),
            (
                "<button>x</button>",
                "view.tsx:3:3: Kea has no <button>. It has <Button>, from \"@kea/view\"",
            ),
            (
                "<Text fill=\"line\">x</Text>",
                "view.tsx:3:3: <Text> has no 'fill'. It has color, strong, key",
            ),
            (
                "<Text color=\"red\">x</Text>",
                "'color' of <Text> is one of quiet, active",
            ),
            ("<Button>x</Button>", "<Button> needs 'onPress'"),
            (
                "<Button opens=\"no\">x</Button>",
                "no <Menu> or <Card> here has this 'name'",
            ),
            (
                "<><Button opens=\"a\" onPress={() => {}}>x</Button><Card name=\"a\" /></>",
                "'onPress' or 'opens', not both",
            ),
            (
                "<><Card name=\"a\"><Button opens=\"a\">x</Button></Card></>",
                "cannot open another one",
            ),
            (
                "<><Card name=\"a\" /><Menu name=\"a\" /></>",
                "have the name 'a'",
            ),
            (
                "<Menu name=\"a\"><Text>x</Text></Menu>",
                "<Menu> takes <Item>",
            ),
            (
                "<Button shortcut=\"j\" onPress={() => {}}>x</Button>",
                "Kea needs in each view",
            ),
            (
                "<Key name=\"tab\" onPress={() => {}} />",
                "is one character",
            ),
            ("<Row><Head>x</Head></Row>", "<Head> is in no other element"),
            (
                "<><Head>x</Head><Head>y</Head></>",
                "one <Head>, and one <Head scrolled>",
            ),
            (
                "<Card name=\"a\"><col><Diff from=\"patch\" /></col></Card>",
                "<Diff> cannot stand in a <Card>",
            ),
            ("<text><row /></text>", "<text> takes only words"),
            ("<text>{{}}</text>", "<text> has an object in it"),
            ("<text>{state.title}</text>", "view.tsx:3:"),
            ("<text>x</row>", "view.tsx:3:"),
            ("call(\"show\")", "call() works only in an 'onPress'"),
            ("setTimeout(() => {}, 1)", "view.tsx:3:"),
            (
                "<row><box><col gap=\"big\" /></box></row>",
                "view.tsx:3:13: <col>: 'gap' is a number of points",
            ),
            (
                "<box w={0 / 0} />",
                "'w' is a number of points, \"full\", or a part such as \"40%\", not NaN",
            ),
            ("<box fill=\"red\" />", "'fill' is a colour: ink, quiet"),
            ("<box corner={1} />", "it has no 'corner'. 'kea guide view'"),
            ("<box size={1} />", "it has no 'size'"),
            (
                "<box onPress=\"show\" />",
                "'onPress' of <box> is a function",
            ),
            (
                "<rich>{{ text: \"x\", href: \"file:///etc\" }}</rich>",
                "'href' is an address with http",
            ),
            // What would get out of the pane, or take the keys.
            (
                "<box raise />",
                "a view has no 'raise': it would paint over",
            ),
            ("<box help=\"x\" />", "a view has no 'help'"),
            ("<box helpOpen />", "a view has no 'helpOpen'"),
            ("<box menuTrigger />", "a view has no 'menuTrigger'"),
            ("<box matched=\"x\" />", "a view has no 'matched'"),
            ("<box focusable />", "a view has no 'focusable'"),
            ("<box layout />", "a view has no 'layout'"),
            (
                "<box radius={8} />",
                "'radius' is one of group, control, part, small, not 8",
            ),
            (
                "<box corners={[8, 8, 0, 0]} />",
                "a view has no 'corners': all four are alike",
            ),
            (
                "<rich>a<box onPress={() => {}}>b</box></rich>",
                "view.tsx:3:3: <rich> takes only words",
            ),
            (
                "<rich>{{ text: \"a\" }}<box /></rich>",
                "view.tsx:3:3: <rich> takes only words",
            ),
            (
                "<box loop=\"slide:1:NaN:0\" />",
                "'loop' is \"spin:<seconds>\"",
            ),
            (
                "<box loop=\"slide:1:0:NaN\" />",
                "'loop' is \"spin:<seconds>\"",
            ),
            (
                "<shape viewBox=\"0 0 9 9\" d={`M0 0 L5 ${0 / 0}`} />",
                "'d' has something in it that is no path, near \"M0 0 L5 NaN\"",
            ),
            ("<shape d=\"M0 0 L5 5\" />", "it needs 'viewBox'"),
            ("<picture />", "it needs 'src'"),
        ];
        for (body, says) in wrong {
            let why = of(body);
            assert!(why.contains(says), "{body}: {why}");
        }
        let why = drawn("export const view = 1;", "null").unwrap_err();
        assert!(
            why.contains("needs 'export function render(state)'"),
            "{why}"
        );
    }

    #[test]
    fn each_field_has_a_name_of_its_own_that_the_view_can_ask_for() {
        let of = |fields: &str| {
            let code = format!(
                "import {{ Field }} from \"@kea/view\";\nexport const render = () => <>\n  <Field name=\"a\" />\n  {fields}</>;"
            );
            drawn(&code, "null")
        };
        assert!(of("<Field name=\"b\" />").is_ok());
        let two = of("<box><Field name=\"a\" /></box>").unwrap_err();
        assert!(
            two.starts_with("view.tsx:4:8: two <Field> have the name 'a'"),
            "{two}"
        );
        let tab = of("<Field name={\"b\\tc\"} />").unwrap_err();
        assert!(tab.contains("'name' of <Field> has a tab"), "{tab}");
    }

    /// Each of these held the window for seconds.
    #[test]
    fn a_view_that_takes_long_to_draw_is_refused() {
        let of = |body: &str| {
            let code = format!(
                "import {{ Item, List, Text }} from \"@kea/view\";\nexport const render = () =>\n  <col>{body}</col>;"
            );
            drawn(&code, "null")
        };
        let rows = |count: usize, letters: usize| {
            format!(
                "{{Array.from({{ length: {count} }}, () => <text>{{\"w\".repeat({letters})}}</text>)}}"
            )
        };
        assert!(of(&rows(10, 20_000)).is_ok());
        let long = of(&rows(1, 20_001)).unwrap_err();
        assert!(
            long.starts_with("view.tsx:3") && long.contains("20,000 letters"),
            "{long}"
        );
        let own = of("<List><Item><Text>{\"w\".repeat(20001)}</Text></Item></List>").unwrap_err();
        assert!(own.contains("20,000 letters"), "{own}");
        let rich = of("<rich items={[{ text: \"w\".repeat(20001) }]} />").unwrap_err();
        assert!(rich.contains("20,000 letters"), "{rich}");
        assert!(
            of(&rows(11, 20_000))
                .unwrap_err()
                .contains("200,000 letters")
        );
        let shapes = |count: usize| {
            format!(
                "{{Array.from({{ length: {count} }}, () => <shape viewBox=\"0 0 9 9\" d={{\"M0 0\" + \"L5 5\".repeat(5000)}} />)}}"
            )
        };
        assert!(of(&shapes(13)).is_ok());
        let paths = of(&shapes(14)).unwrap_err();
        assert!(
            paths.starts_with("view.tsx:3") && paths.contains("256 KB"),
            "{paths}"
        );
        let shows = |count: usize| {
            format!(
                "{{Array.from({{ length: {count} }}, (_, at) => <picture src={{`${{at % 101}}.png`}} />)}}"
            )
        };
        assert!(of(&shows(100)).is_ok());
        assert!(of(&shows(200)).unwrap_err().contains("100 pictures"));
    }

    #[test]
    fn a_view_that_takes_too_much_ends() {
        let mut view = Engine::start("export const render = () => { for (;;) {} };").unwrap();
        assert!(
            view.draw("null", &Texts::new())
                .unwrap_err()
                .contains("50 ms")
        );
        assert!(view.is_dead());
        let more = "export const render = () => { const a = []; for (;;) a.push(new Array(1000).fill(1)); };";
        assert!(drawn(more, "null").unwrap_err().contains("16 MB"));
        let many =
            "export const render = () => <col>{Array.from({ length: 6000 }, () => <box />)}</col>;";
        assert!(drawn(many, "null").unwrap_err().contains("5,000 elements"));
        // Also when it changes what `kea.js` works with.
        let around = |gives: &str| {
            let code =
                format!("JSON.stringify = () => {gives};\nexport const render = () => null;");
            Engine::start(&code).unwrap()
        };
        let mut many = around(r#"`[${Array(6000).fill('{"tag":"box","nth":0}').join()}]`"#);
        assert!(
            many.draw("null", &Texts::new())
                .unwrap_err()
                .contains("5,000 elements")
        );
        let mut long = around(r#"`["${"x".repeat(3 << 20)}"]`"#);
        assert!(
            long.draw("null", &Texts::new())
                .unwrap_err()
                .contains("2 MB")
        );
        let mut deep = around(
            r#"'[{"tag":"box","nth":0,"children":'.repeat(9000) + "[]" + "}]".repeat(9000)"#,
        );
        assert!(
            deep.draw("null", &Texts::new())
                .unwrap_err()
                .contains("in each other")
        );
        let mut raised = around(r#"'[{"tag":"box","nth":0,"props":{"raise":true}}]'"#);
        assert!(
            raised
                .draw("null", &Texts::new())
                .unwrap_err()
                .contains("no 'raise'")
        );
    }
}
