//! The app presses keys itself, so a test needs nobody at the keyboard. The window must have the focus.
//!
//! `--press "ctrl+b v t echo space hello enter" [<pane>]` presses these keys, and the window stays open.
//! The names are those of `kea pane press`, with `cmd+` too. A word that is no name is typed, letter by letter.
//!
//! On a Mac, the events are the app's own (`press/mac.rs`), and there are three more runs, after which the
//! app quits: `--press delay`, `--press keys`, and `--press pairs`, which presses one key for each line on the
//! standard input, until that ends. On Linux, `wtype` makes the events.

#[cfg_attr(target_os = "macos", path = "press/mac.rs")]
#[cfg_attr(target_os = "linux", path = "press/linux.rs")]
pub mod system;

use std::ffi::OsString;
use std::sync::{OnceLock, mpsc};
use std::thread;
use std::time::Duration;

use rune::{AppHandle, Mods};

use super::wheel;
use crate::pane::Contact;
use crate::window::Window;

static RUN: OnceLock<Run> = OnceLock::new();

enum Run {
    /// `delay`, `keys`, or `pairs`.
    Measure(String),
    Steps(Vec<Step>),
    Wheel(Vec<wheel::Event>),
}

/// One key of a sequence.
#[derive(Debug, PartialEq)]
pub struct Step {
    name: String,
    held: Mods,
    is: Is,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Is {
    /// The key code of a Mac, and the name on Linux.
    Named(u16, &'static str),
    Types(char),
}

const NAMED: [(&str, Is); 28] = [
    ("enter", Is::Named(36, "Return")),
    ("tab", Is::Named(48, "Tab")),
    ("space", Is::Named(49, "space")),
    ("backspace", Is::Named(51, "BackSpace")),
    ("esc", Is::Named(53, "Escape")),
    ("escape", Is::Named(53, "Escape")),
    ("insert", Is::Named(114, "Insert")),
    ("home", Is::Named(115, "Home")),
    ("pageup", Is::Named(116, "Prior")),
    ("delete", Is::Named(117, "Delete")),
    ("end", Is::Named(119, "End")),
    ("pagedown", Is::Named(121, "Next")),
    ("left", Is::Named(123, "Left")),
    ("right", Is::Named(124, "Right")),
    ("down", Is::Named(125, "Down")),
    ("up", Is::Named(126, "Up")),
    ("f1", Is::Named(122, "F1")),
    ("f2", Is::Named(120, "F2")),
    ("f3", Is::Named(99, "F3")),
    ("f4", Is::Named(118, "F4")),
    ("f5", Is::Named(96, "F5")),
    ("f6", Is::Named(97, "F6")),
    ("f7", Is::Named(98, "F7")),
    ("f8", Is::Named(100, "F8")),
    ("f9", Is::Named(101, "F9")),
    ("f10", Is::Named(109, "F10")),
    ("f11", Is::Named(103, "F11")),
    ("f12", Is::Named(111, "F12")),
];

/// Between two keys of a sequence, so that a program reads each one alone.
const BETWEEN: Duration = Duration::from_millis(50);

/// Takes `--press <run>` out of the arguments, if it is the first.
pub fn args(args: impl Iterator<Item = OsString>) -> impl Iterator<Item = OsString> {
    let mut args = args.peekable();
    if args.next_if(|arg| arg == "--press").is_some() {
        let run = args.next().and_then(|run| run.into_string().ok());
        let run = match run.unwrap_or_default() {
            run if matches!(&run[..], "delay" | "keys" | "pairs") => Run::Measure(run),
            run if run.starts_with("wheel:") => Run::Wheel(wheel::open(&run["wheel:".len()..])),
            run => Run::Steps(steps(&run).unwrap_or_else(|why| fail(&why))),
        };
        RUN.get_or_init(|| run);
    }
    args
}

fn steps(sequence: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for word in sequence.split_whitespace() {
        let (mut held, mut rest) = (Mods::NONE, word);
        // A `+` at the end is the key itself, as in `ctrl++`.
        while let Some((first, after)) = rest.split_once('+').filter(|(_, after)| !after.is_empty())
        {
            match first {
                "ctrl" => held.ctrl = true,
                "alt" => held.alt = true,
                "shift" => held.shift = true,
                "cmd" | "super" => held.logo = true,
                _ => return Err(format!("Kea knows no key '{word}'")),
            }
            rest = after;
        }
        let step = |name: String, is| Step { name, held, is };
        if let Some((_, is)) = NAMED.iter().find(|(name, _)| *name == rest) {
            steps.push(step(word.to_owned(), *is));
        } else if rest.chars().count() == 1 {
            steps.extend(rest.chars().map(|c| step(word.to_owned(), Is::Types(c))));
        } else if !word.contains('+') {
            steps.extend(rest.chars().map(|c| step(c.to_string(), Is::Types(c))));
        } else {
            return Err(format!("Kea knows no key '{word}'"));
        }
    }
    match steps.is_empty() {
        true => Err("it needs keys, such as \"ctrl+b v t\"".to_owned()),
        false => Ok(steps),
    }
}

pub fn fail(why: &str) -> ! {
    eprintln!("kea-app --press: {why}");
    std::process::exit(1)
}

/// Presses the keys if the command line asked for it.
pub fn start(app: AppHandle<Window>) {
    let Some(run) = RUN.get() else { return };
    thread::spawn(move || {
        // The pane and the focus come some time after the window.
        let is_ready = (0..200).any(|_| {
            thread::sleep(Duration::from_millis(100));
            ask(&app, |s| match s.contact() {
                Some(Contact::Over(why)) => fail(&why),
                Some(Contact::Gone(_)) => fail("the program is gone"),
                Some(Contact::Connecting | Contact::Lost(_)) | None => false,
                Some(Contact::Showing) => system::focused().is_some(),
            })
        });
        if !is_ready {
            fail(
                "no key pressed: the window has no focus (click on it), or the pane did not connect",
            );
        }
        match run {
            Run::Measure(run) => {
                system::measure(&app, run);
                app.quit();
            }
            Run::Wheel(events) => {
                wheel::replay(&app, events);
                app.quit();
            }
            Run::Steps(steps) => {
                // All of them, before the first one is pressed.
                let find = |_: &mut Window| steps.iter().map(system::find).collect();
                let keys: Result<Vec<_>, _> = ask(&app, find);
                let keys = keys.unwrap_or_else(|why| fail(&why));
                let names: Vec<_> = steps.iter().map(|step| &step.name[..]).collect();
                println!("presses {}", names.join(", "));
                for (pressed, key) in keys.into_iter().enumerate() {
                    // It looks for the focus before each key.
                    ask(&app, move |_| system::press(key)).unwrap_or_else(|why| {
                        fail(&format!(
                            "stopped after {pressed} of {} keys: {why}",
                            steps.len()
                        ))
                    });
                    // Rune runs that just before its thread sleeps, see `mac.rs`.
                    ask(&app, |_| ());
                    thread::sleep(BETWEEN);
                }
            }
        }
    });
}

/// Does it on the app's thread, as AppKit needs it, and draws no frame for it.
fn ask<T: Send + 'static>(
    app: &AppHandle<Window>,
    what: impl FnOnce(&mut Window) -> T + Send + 'static,
) -> T {
    let (tell, told) = mpsc::channel();
    app.update_if(move |s, _| {
        let _ = tell.send(what(s));
        false
    });
    (told.recv_timeout(Duration::from_secs(20)))
        .unwrap_or_else(|_| fail("the thread of the window does not answer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_has_names_characters_and_words_and_a_wrong_name_is_said() {
        let read = |sequence: &str| {
            let steps = steps(sequence)?.into_iter();
            Ok::<_, String>(steps.map(|step| (step.held, step.is)).collect::<Vec<_>>())
        };
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        let enter = Is::Named(36, "Return");
        let plain = |is| (Mods::NONE, is);
        assert_eq!(
            read("ctrl+b v  ls ctrl++ + ctrl+enter enter"),
            Ok(vec![
                (ctrl, Is::Types('b')),
                plain(Is::Types('v')),
                plain(Is::Types('l')),
                plain(Is::Types('s')),
                (ctrl, Is::Types('+')),
                plain(Is::Types('+')),
                (ctrl, enter),
                plain(enter),
            ])
        );
        for wrong in ["v ctrl+entre", "strg+b", "a+b", "ctrl+", " "] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
