//! The app presses keys itself, on macOS: `--press delay` or `--press keys`.
//!
//! A key is a place on the keyboard (a key code), and the system says which characters it gives on the
//! present layout. The event goes to the app's own queue and takes the way of a person's key. This needs
//! no permission, but the window must have the focus.
//!
//! Adapted from Kea v1 (`src/timing/keyboard.rs`) and a test of Rune, see `NOTICE.md`.
#![allow(unsafe_code)] // To make and post events of AppKit.

use std::ffi::{OsString, c_void};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;
use std::{ptr, thread};

use rune::{AppHandle, Tx};
use rune_objc::app_kit::{NSApplication, NSEvent, NSEventModifierFlags as Held, NSEventType};
use rune_objc::foundation::NSProcessInfo;
use rune_objc::{AnyObject, NSPoint, NSString, Retained, class, msg_send, objc_bool};

use crate::pane::Contact;
use crate::window::Window;

/// `delay` or `keys`.
static RUN: OnceLock<OsString> = OnceLock::new();

/// What a person presses, its key code, and what is held.
type Press = (&'static str, u16, usize);

const LETTERS: u32 = 200;
const PASTED: &str = "kea-paste";
const PASTE: Press = ("Cmd+V", 9, Held::Command.0);
/// Arrows have both on each Mac.
const ARROW: usize = Held::Function.0 | Held::NumericPad.0;
/// The names are those of a German keyboard.
const KEYS: [Press; 18] = [
    ("a", 0, 0),
    ("Shift+a", 0, Held::Shift.0),
    ("ö", 41, 0),
    ("ß", 27, 0),
    ("Option+5", 23, Held::Option.0),
    ("Option+7", 26, Held::Option.0),
    ("Option+8", 28, Held::Option.0),
    ("Option+L", 37, Held::Option.0),
    ("the dead accent", 24, 0),
    ("e", 14, 0),
    ("Ctrl+C", 8, Held::Control.0),
    ("Ctrl+ü, on a US keyboard Ctrl+[", 33, Held::Control.0),
    ("Escape", 53, 0),
    ("Up", 126, ARROW),
    ("Down", 125, ARROW),
    ("Left", 123, ARROW),
    ("Right", 124, ARROW),
    PASTE,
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

/// Takes `--press <run>` out of the arguments, if it is the first.
pub fn args(args: impl Iterator<Item = OsString>) -> impl Iterator<Item = OsString> {
    let mut args = args.peekable();
    if args.next_if(|arg| arg == "--press").is_some() {
        match args.next_if(|run| run == "delay" || run == "keys") {
            Some(run) => RUN.get_or_init(|| run),
            None => fail("it needs 'delay' or 'keys'"),
        };
    }
    args
}

fn fail(why: &str) -> ! {
    eprintln!("kea-app --press: {why}");
    std::process::exit(1)
}

/// Presses the keys if the command line asked for it. Then the app quits.
pub fn start(app: AppHandle<Window>) {
    let Some(run) = RUN.get() else { return };
    thread::spawn(move || {
        // The pane and the focus come some time after the window.
        let is_ready = (0..200).any(|_| {
            thread::sleep(Duration::from_millis(100));
            ask(&app, |s, _| match &s.contact {
                Contact::Over(why) => fail(why),
                Contact::Connecting => false,
                Contact::Showing => focused().is_some(),
            })
        });
        if !is_ready {
            fail(
                "no key pressed: the window has no focus (click on it), or the pane did not connect",
            );
        }
        if run == "delay" {
            for n in 0..LETTERS {
                ask(&app, |_, _| press(KEYS[0])).unwrap_or_else(|why| fail(&why));
                // Each time from 20 to 45 ms, in a mixed order.
                thread::sleep(Duration::from_millis(u64::from(20 + n * 7 % 26)));
            }
            thread::sleep(Duration::from_millis(500));
            ask(&app, |_, _| super::summary(LETTERS)).unwrap_or_else(|why| fail(&why));
        } else {
            for key in KEYS {
                let before = ask(&app, move |_, tx| {
                    if key == PASTE {
                        tx.copy(PASTED);
                    }
                    super::GOT.get()
                });
                let chars = ask(&app, move |_, _| press(key)).unwrap_or_else(|why| fail(&why));
                // So the program reads each key alone.
                thread::sleep(Duration::from_millis(200));
                let got = ask(&app, |_, _| super::GOT.get()) - before;
                println!("{key:?}: the system says {chars:?}, key events in the window: {got}");
            }
        }
        app.quit();
    });
}

/// Does it on the app's thread, as AppKit needs it, and draws no frame for it.
fn ask<T: Send + 'static>(
    app: &AppHandle<Window>,
    what: impl FnOnce(&mut Window, &mut Tx) -> T + Send + 'static,
) -> T {
    let (tell, told) = mpsc::channel();
    app.update_if(move |s, tx| {
        let _ = tell.send(what(s, tx));
        false
    });
    (told.recv_timeout(Duration::from_secs(20)))
        .unwrap_or_else(|_| fail("the thread of the window does not answer"))
}

/// The number of the window, if it has the focus.
fn focused() -> Option<isize> {
    // SAFETY: only `ask` calls this, on the main thread.
    let app = unsafe { NSApplication::shared_application() };
    app.key_window().map(|window| window.window_number())
}

/// Puts the key, down and up, into the app's queue. Gives its characters: with all that is held, and
/// with Shift only. A dead key has none.
fn press((name, code, held): Press) -> Result<(String, String), String> {
    let window = focused().ok_or_else(|| format!("{name}: the window lost the focus"))?;
    // SAFETY: the system makes the first event, which is ours to release, and from it the second, which
    // is autoreleased and so retained here.
    let typed: Option<Retained<NSEvent>> = unsafe {
        let made = CGEventCreateKeyboardEvent(ptr::null(), code, true);
        if made.is_null() {
            return Err(format!("{name}: the system made no event of the key code"));
        }
        CGEventSetFlags(made, held as u64);
        let raw: *mut NSEvent = msg_send![class!(NSEvent), eventWithCGEvent: made];
        CFRelease(made);
        Retained::retain_raw(raw)
    };
    let typed = typed.ok_or_else(|| format!("{name}: AppKit did not take the event"))?;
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
