//! `wtype` makes a keyboard of its own in the desktop, and its keys go to the window that has the focus.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::AppHandle;

use super::{Is, Step, fail};
use crate::window::Window;

static HAS_FOCUS: AtomicBool = AtomicBool::new(false);

/// The arguments of `wtype`.
pub type Press = Vec<String>;

/// The window got the focus, or lost it.
pub fn focus(has: bool) {
    HAS_FOCUS.store(has, Ordering::Relaxed);
}

pub fn focused() -> Option<()> {
    HAS_FOCUS.load(Ordering::Relaxed).then_some(())
}

pub fn measure(_: &AppHandle<Window>, run: &str) {
    fail(&format!("only a Mac has the run '{run}'"))
}

#[expect(clippy::unnecessary_wraps, reason = "a Mac can miss a key")]
pub fn find(step: &'static Step) -> Result<Press, String> {
    let held = [
        (step.held.ctrl, "ctrl"),
        (step.held.alt, "alt"),
        (step.held.shift, "shift"),
        (step.held.logo, "logo"),
    ];
    let held = held.into_iter().filter(|(is_held, _)| *is_held);
    let mut args: Press = held
        .flat_map(|(_, name)| ["-M".into(), name.into()])
        .collect();
    args.extend(match step.is {
        Is::Named(_, name) => ["-k".to_owned(), name.to_owned()],
        Is::Types(c) => ["--".to_owned(), c.to_string()],
    });
    Ok(args)
}

pub fn press(args: Press) -> Result<(), String> {
    focused().ok_or("the window lost the focus")?;
    // It lets go of what it held when it ends.
    match Command::new("wtype").args(args).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("wtype pressed nothing: {status}")),
        Err(why) => Err(format!("wtype did not start: {why}")),
    }
}
