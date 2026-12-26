//! Runs the code of a view: PsychoScript, which comes with Rune, in this process. The code has no files, no network, no
//! timers, and little time and memory. What it draws is data ([`Part`]), so nothing here needs a window.

use std::io::Read;
use std::time::Duration;

use rune_psychoscript::{Data, ErrorKind, Script, ScriptError, ScriptOptions, Sources, Val};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::parts::{Part, count, words};

/// For one call. The window draws nothing meanwhile. A debug build is many times slower.
const MOST_TIME: Duration = Duration::from_millis(if cfg!(debug_assertions) { 1000 } else { 50 });
const MOST_MEMORY: usize = 16 << 20;
/// `kea.js` has these two also, and says it better. But the code of the view runs beside it, and can change what it uses.
const MOST_PARTS: usize = 5000;
const MOST_CALLS: usize = 16;
/// Of what one call gives, in bytes.
const MOST_SAID: usize = 2 << 20;
/// What a view gives to its next version, in bytes.
const MOST_KEPT: usize = 64 << 10;

pub struct Engine {
    script: Script,
    /// It took too much time or memory, and cannot go on.
    is_dead: bool,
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
            .with("parts.js", include_str!("parts.js"))
            .with("view.tsx", code)
            .entry("kea.js");
        let script = Script::with_options("view", sources, options);
        if let Some(error) = script.error() {
            return Err(said(&error));
        }
        let mut engine = Engine {
            script,
            is_dead: false,
        };
        engine.ask("load", None)?;
        Ok(engine)
    }

    pub fn is_dead(&self) -> bool {
        self.is_dead
    }

    /// `state`: what the plugin keeps, as JSON.
    pub fn draw(&mut self, state: &str) -> Result<Vec<Part>, String> {
        let drawn = self.ask("draw", Some(Data::from_json(&json!(state))))?;
        let parts: Vec<Part> = serde_json::from_str(&drawn)
            .map_err(|e| format!("Kea cannot read what it drew: {e}"))?;
        match count(&parts) <= MOST_PARTS {
            true => Ok(parts),
            false => Err("a view has at most 5,000 elements".to_owned()),
        }
    }

    /// `at`: the number that a part has for it.
    pub fn press(&mut self, at: u64) -> Result<Vec<Call>, String> {
        let calls = self.ask("press", Some(Data::from_json(&json!(at))))?;
        let calls: Vec<Call> = serde_json::from_str(&calls)
            .map_err(|_| "the arguments of call() are an object".to_owned())?;
        match calls.len() <= MOST_CALLS {
            true => Ok(calls),
            false => Err("one press makes at most 16 calls".to_owned()),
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
        let kept = Data::from_json(&json!(kept));
        self.ask("restore", Some(kept)).map(drop)
    }

    fn ask(&mut self, what: &str, arg: Option<Data>) -> Result<String, String> {
        match self.script.query(what, arg) {
            Ok(answer) => match answer.as_str().unwrap_or("null") {
                long if long.len() > MOST_SAID => Err("it has more than 2 MB of text".to_owned()),
                answer => Ok(answer.to_owned()),
            },
            Err(error) => {
                self.is_dead |= matches!(error.kind, ErrorKind::Timeout | ErrorKind::Memory);
                Err(said(&error))
            }
        }
    }
}

/// The place in the view, and what is wrong there, such as `view.tsx:7:12: Kea has no <div>`.
fn said(error: &ScriptError) -> String {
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
    match place {
        Some(place) => format!("{place}: {what}"),
        None => what,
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
    }
    let mut asks = String::new();
    let read = std::io::stdin().read_to_string(&mut asks);
    let asks = read.map_err(|e| e.to_string()).and_then(|_| {
        serde_json::from_str::<Asks>(&asks).map_err(|e| format!("the input is wrong: {e}"))
    });
    let drawn = asks.and_then(|Asks { code, states }| {
        let mut last = String::new();
        for state in states {
            let mut engine = Engine::start(&code)?;
            engine.draw(&state)?;
            // As the next version of it will get it.
            let kept = engine.save()?;
            let mut next = Engine::start(&code)?;
            next.restore(&kept)?;
            last = words(&next.draw(&state)?);
        }
        Ok(last)
    });
    match drawn {
        Ok(words) => json!({ "words": words }),
        Err(why) => json!({ "wrong": why }),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(code: &str, state: &str) -> Result<String, String> {
        Ok(words(&Engine::start(code)?.draw(state)?))
    }

    #[test]
    fn a_view_draws_its_state_and_hears_presses() {
        let code = r#"import { call } from "@kea/view";
type State = { pulls: { number: number; title: string }[] };
let open = false;
export const save = () => ({ open });
export const restore = (old: { open: boolean }) => { open = old.open; };
const Pull = ({ number, title }: { number: number; title: string }) => (
	<item key={number} onPress={() => call("show", { number })}>
		<text color="quiet">#{number}</text><text>{title}</text>
	</item>
);
export function render(state: State | null) {
	const pulls = state?.pulls ?? [];
	return <>
		<row><text strong>{pulls.length} open</text><space /><button onPress={() => { open = !open; }}>{open ? "Fold" : "Unfold"}</button></row>
		{open && <section title="Pulls"><list>{pulls.map((pull) => <Pull {...pull} />)}</list></section>}
	</>;
}"#;
        let state = r#"{"pulls":[{"number":7,"title":"Fix it"}]}"#;
        let mut view = Engine::start(code).unwrap();
        assert_eq!(words(&view.draw("null").unwrap()), "0 open  [Unfold]");
        assert_eq!(words(&view.draw(state).unwrap()), "1 open  [Unfold]");
        assert_eq!(view.press(0), Ok(Vec::new()));
        let open = "1 open  [Fold]\nPulls\n#7  Fix it";
        assert_eq!(words(&view.draw(state).unwrap()), open);
        let kept = view.save().unwrap();
        let mut next = Engine::start(code).unwrap();
        next.restore(&kept).unwrap();
        assert_eq!(words(&next.draw(state).unwrap()), open);
        let calls = next.press(1).unwrap();
        assert_eq!(calls[0].command, "show");
        assert_eq!(calls[0].args["number"], 7);
        // One that fails leaves the presses of what the pane still shows.
        assert!(next.draw(r#"{"pulls":5}"#).is_err());
        assert_eq!(next.press(1).unwrap(), calls);
    }

    /// An agent begins with these, so they must work.
    #[test]
    fn the_view_of_a_new_plugin_and_that_of_the_guide_work() {
        let new = include_str!("../../../kea-server/src/plugin/new/view.tsx");
        let greeted = drawn(new, r#"["Ada"]"#).unwrap();
        assert!(greeted.contains("1 greeted") && greeted.ends_with("Ada  Enter greets again"));
        let guide = include_str!("../../../kea/src/guide.rs");
        let begin = guide.find("  import { call }").unwrap();
        let example = &guide[begin..guide.find("- 'state' is what").unwrap()];
        let state = r#"{"pulls": [{"number": 7, "title": "Fix it"}]}"#;
        assert!(drawn(example, state).unwrap().ends_with("#7  Fix it"));
        assert!(drawn(example, "null").unwrap().contains("0 open"));
    }

    #[test]
    fn an_error_says_the_place_and_what_helps() {
        let of = |body: &str| {
            let code = format!(
                "import {{ call }} from \"@kea/view\";\nexport const render = (state) =>\n  {body};"
            );
            drawn(&code, "null").unwrap_err()
        };
        let wrong = [
            (
                "<div>x</div>",
                "view.tsx:3:3: Kea has no <div>. It has <text>, <row>",
            ),
            (
                "<text className=\"a\">x</text>",
                "view.tsx:3:3: <text> has no 'className'. It has color, strong, key",
            ),
            (
                "<text color=\"red\">x</text>",
                "'color' of <text> is one of quiet, active",
            ),
            (
                "<list><row /></list>",
                "<list> cannot have <row> in it. It takes only <item>",
            ),
            ("<button>x</button>", "<button> needs 'onPress'"),
            (
                "\"words\"",
                "'render' cannot have words in it. It takes only <text>",
            ),
            ("<text>{{}}</text>", "<text> has an object in it"),
            ("<text>{state.title}</text>", "view.tsx:3:"),
            ("<text>x</row>", "view.tsx:3:"),
            ("call(\"show\")", "call() works only in an 'onPress'"),
            ("setTimeout(() => {}, 1)", "view.tsx:3:"),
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
    fn a_view_that_takes_too_much_ends() {
        let mut view = Engine::start("export const render = () => { for (;;) {} };").unwrap();
        assert!(view.draw("null").unwrap_err().contains("50 ms"));
        assert!(view.is_dead());
        let more = "export const render = () => { const a = []; for (;;) a.push(new Array(1000).fill(1)); };";
        assert!(drawn(more, "null").unwrap_err().contains("16 MB"));
        let many = "export const render = () => <list>{Array.from({ length: 6000 }, () => <item />)}</list>;";
        assert!(drawn(many, "null").unwrap_err().contains("5,000 elements"));
        // Also when it changes what `kea.js` works with.
        let around = |gives: &str| {
            let code =
                format!("JSON.stringify = () => {gives};\nexport const render = () => null;");
            Engine::start(&code).unwrap()
        };
        let mut many = around(r#"`[${Array(6000).fill('{"tag":"space"}').join()}]`"#);
        assert!(many.draw("null").unwrap_err().contains("5,000 elements"));
        let mut long = around(r#"`[{"tag":"words","words":"${"x".repeat(3 << 20)}"}]`"#);
        assert!(long.draw("null").unwrap_err().contains("2 MB"));
    }
}
