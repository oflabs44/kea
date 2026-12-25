//! The keys of a Mac, and the runs that measure them.
//!
//! A key is a place on the keyboard (a key code), and the system says which characters it gives on the
//! present layout. The event goes to the app's own queue and takes the way of a person's key. This needs
//! no permission, but the window must have the focus.
//!
//! Adapted from Kea v1 (`src/timing/keyboard.rs`) and a test of Rune, see `NOTICE.md`.
#![allow(unsafe_code)] // To make and post events of AppKit.

use std::ffi::c_void;
use std::time::Duration;
use std::{ptr, thread};

use rune::AppHandle;
use rune_objc::app_kit::{NSApplication, NSEvent, NSEventModifierFlags as Held, NSEventType};
use rune_objc::foundation::NSProcessInfo;
use rune_objc::{AnyObject, NSPoint, NSString, Retained, class, msg_send, objc_bool};

use super::{Is, Step, ask, fail};
use crate::timing::{GOT, summary};
use crate::window::Window;

/// What a person presses, its key code, and what is held.
pub type Press = (&'static str, u16, usize);

const LETTERS: u32 = 200;
const LETTER: Press = ("a", 0, 0);
/// What a German keyboard has only with Option, and a dead accent.
const KEYS: [Press; 11] = [
    ("Option+5", 23, Held::Option.0),
    ("Option+6", 22, Held::Option.0),
    ("Option+7", 26, Held::Option.0),
    ("Option+8", 28, Held::Option.0),
    ("Option+9", 25, Held::Option.0),
    ("Option+L", 37, Held::Option.0),
    ("Option+N", 45, Held::Option.0),
    ("Space", 49, 0),
    ("Shift+Option+7", 26, Held::Shift.0 | Held::Option.0),
    ("the dead accent", 24, 0),
    ("e", 14, 0),
];

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateKeyboardEvent(source: *const c_void, code: u16, down: bool) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: *const c_void);
}

/// Presses `delay`, `keys`, or `pairs`, and prints what came of it.
pub fn measure(app: &AppHandle<Window>, run: &str) {
    if run == "delay" {
        for n in 0..LETTERS {
            ask(app, |_| press(LETTER)).unwrap_or_else(|why| fail(&why));
            // Rune runs that just before its thread sleeps, and an event from the thread itself does
            // not wake it: the key would wait for the next refresh. A person's key comes from outside.
            ask(app, |_| ());
            // Each time from 20 to 45 ms, in a mixed order.
            thread::sleep(Duration::from_millis(u64::from(20 + n * 7 % 26)));
        }
        thread::sleep(Duration::from_millis(500));
        ask(app, |_| summary(LETTERS)).unwrap_or_else(|why| fail(&why));
    } else if run == "pairs" {
        for line in std::io::stdin().lines() {
            line.unwrap_or_else(|why| fail(&why.to_string()));
            ask(app, |_| press(LETTER)).unwrap_or_else(|why| fail(&why));
            // As above.
            ask(app, |_| ());
        }
    } else {
        for key in KEYS {
            let before = ask(app, |_| GOT.get());
            let chars = ask(app, move |_| press(key)).unwrap_or_else(|why| fail(&why));
            // So the program reads each key alone.
            thread::sleep(Duration::from_millis(200));
            let got = ask(app, |_| GOT.get()) - before;
            println!("{key:?}: the system says {chars:?}, key events in the window: {got}");
        }
    }
}

/// The number of the window, if it has the focus. Behind another app, a window can still be the key window
/// of its own app, so the app must be the active one too.
pub fn focused() -> Option<isize> {
    // SAFETY: only `ask` calls this, on the main thread.
    let app = unsafe { NSApplication::shared_application() };
    let window = app.key_window().filter(|_| app.is_active());
    window.map(|window| window.window_number())
}

/// Puts the key, down and up, into the app's queue. Gives its characters: with all that is held, and
/// with Shift only. A dead key has none.
pub fn press((name, code, held): Press) -> Result<(String, String), String> {
    let window = focused().ok_or_else(|| format!("{name}: the window lost the focus"))?;
    let typed = made((name, code, held))?;
    let none = || NSString::from_str("");
    let chars = typed.characters().unwrap_or_else(none);
    let base = typed.characters_ignoring_modifiers().unwrap_or_else(none);
    // That event has no window, so these have its characters and ours.
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        // SAFETY: the arguments are those of `+[NSEvent keyEventWithType:…]`, which gives null or an
        // autoreleased event.
        let event: Option<Retained<NSEvent>> = unsafe {
            let raw: *mut NSEvent = msg_send![
                class!(NSEvent),
                keyEventWithType: kind,
                location: NSPoint::new(0.0, 0.0),
                modifierFlags: held,
                timestamp: NSProcessInfo::process_info().system_uptime(),
                windowNumber: window,
                context: ptr::null::<AnyObject>(),
                characters: chars.as_objc_ptr(),
                charactersIgnoringModifiers: base.as_objc_ptr(),
                isARepeat: objc_bool(false),
                keyCode: code
            ];
            Retained::retain_raw(raw)
        };
        let event = event.ok_or_else(|| format!("{name}: AppKit made no event for the window"))?;
        // SAFETY: as in `focused`.
        unsafe { NSApplication::shared_application() }.post_event(&event, false);
    }
    Ok((chars.to_string(), base.to_string()))
}

/// The event of the system, which knows the characters of the present layout.
fn made((name, code, held): Press) -> Result<Retained<NSEvent>, String> {
    // SAFETY: the system makes the first event, which is ours to release, and from it the second, which
    // is autoreleased and so retained here.
    let event: Option<Retained<NSEvent>> = unsafe {
        let made = CGEventCreateKeyboardEvent(ptr::null(), code, true);
        if made.is_null() {
            return Err(format!("{name}: the system made no event of the key code"));
        }
        CGEventSetFlags(made, held as u64);
        let raw: *mut NSEvent = msg_send![class!(NSEvent), eventWithCGEvent: made];
        CFRelease(made);
        Retained::retain_raw(raw)
    };
    event.ok_or_else(|| format!("{name}: AppKit did not take the event"))
}

/// The key code of a step. For a character, the key of the present layout that types it.
pub fn find(step: &'static Step) -> Result<Press, String> {
    let mut held = 0;
    for (is_held, flag) in [
        (step.held.ctrl, Held::Control),
        (step.held.alt, Held::Option),
        (step.held.shift, Held::Shift),
        (step.held.logo, Held::Command),
    ] {
        if is_held {
            held |= flag.0;
        }
    }
    let types = match step.is {
        Is::Named(code, _) => return Ok((&step.name, code, held)),
        Is::Types(c) => c.to_string(),
    };
    for with in [
        0,
        Held::Shift.0,
        Held::Option.0,
        Held::Shift.0 | Held::Option.0,
    ] {
        // The keys that type characters, without those of the number pad.
        for code in 0..=50 {
            let characters = made((&step.name, code, with))?.characters();
            if characters.is_some_and(|characters| characters.to_string() == types) {
                return Ok((&step.name, code, held | with));
            }
        }
    }
    Err(format!("no key of this keyboard types '{types}' alone"))
}
