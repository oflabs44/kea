//! Finds the key that detaches, `Ctrl+Q` twice, in what a terminal sends.

use std::time::Duration;

use tokio::time::Instant;

/// How long the second one can take.
const TWICE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct Keys {
    state: State,
}

#[derive(Default)]
enum State {
    #[default]
    Free,
    /// One `Ctrl+Q` came. It goes to the program when no second one comes until then.
    Held { bytes: Vec<u8>, until: Instant },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Typed {
    /// For the program. Nothing, when all of it is held.
    Keys(Vec<u8>),
    Detach,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Event {
    Press,
    /// Only programs that ask for it get this.
    Release,
}

impl Keys {
    pub fn until(&self) -> Option<Instant> {
        match self.state {
            State::Free => None,
            State::Held { until, .. } => Some(until),
        }
    }

    /// What was held, when its time is over.
    pub fn late(&mut self) -> Option<Vec<u8>> {
        match std::mem::take(&mut self.state) {
            State::Held { bytes, until } if until <= Instant::now() => Some(bytes),
            state => {
                self.state = state;
                None
            }
        }
    }

    pub fn read(&mut self, mut bytes: &[u8]) -> Typed {
        let mut out = Vec::new();
        while !bytes.is_empty() {
            let key = ctrl_q(bytes);
            let (now, rest) = bytes.split_at(key.map_or(1, |(_, len)| len));
            bytes = rest;
            self.state = match (std::mem::take(&mut self.state), key) {
                (State::Free, Some((Event::Press, _))) => State::Held {
                    bytes: now.to_vec(),
                    until: Instant::now() + TWICE,
                },
                (State::Held { until, .. }, Some((Event::Press, _))) if Instant::now() < until => {
                    return Typed::Detach;
                }
                (
                    State::Held {
                        bytes: mut held,
                        until,
                    },
                    Some((Event::Release, _)),
                ) => {
                    held.extend(now);
                    State::Held { bytes: held, until }
                }
                (State::Held { bytes: held, .. }, _) => {
                    out.extend(held);
                    out.extend(now);
                    State::Free
                }
                (State::Free, _) => {
                    out.extend(now);
                    State::Free
                }
            };
        }
        Typed::Keys(out)
    }
}

/// Whether this begins with `Ctrl+Q`, and how long that is. A program can choose between three
/// forms: the plain byte, `CSI 113 ; 5 u` (Kitty), and `CSI 27 ; 5 ; 113 ~` (xterm).
fn ctrl_q(bytes: &[u8]) -> Option<(Event, usize)> {
    const Q: u32 = 'q' as u32;
    if bytes[0] == 0x11 {
        return Some((Event::Press, 1));
    }
    let rest = bytes.strip_prefix(b"\x1b[")?;
    let len = rest.iter().position(|b| !matches!(b, b'0'..=b';'))?;
    let text = std::str::from_utf8(&rest[..len]).ok()?;
    let mut fields = text.split(';').map(|field| field.split(':'));
    let mut number = |part: usize| -> Option<Option<u32>> {
        let field = fields.next()?;
        let parts: Vec<_> = field.map(|part| part.parse().ok()).collect();
        // With the kind of the event behind the modifiers.
        Some(match part {
            0 => parts[0],
            _ => Some(parts[0]? | parts.get(1).copied().flatten().unwrap_or(1) << 16),
        })
    };
    let (key, modifiers) = match rest[len] {
        b'u' => (number(0)??, number(1)??),
        b'~' if number(0)?? == 27 => {
            let modifiers = number(1)??;
            (number(0)??, modifiers)
        }
        _ => return None,
    };
    let (event, modifiers) = (modifiers >> 16, (modifiers & 0xffff).checked_sub(1)?);
    // Without Caps Lock and Num Lock.
    let is_it = key == Q && modifiers & !(64 | 128) == 4;
    let event = if event == 3 {
        Event::Release
    } else {
        Event::Press
    };
    is_it.then_some((event, 2 + len + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(bytes: &[u8]) -> Typed {
        Typed::Keys(bytes.to_vec())
    }

    #[test]
    fn twice_detaches_in_every_form() {
        for (once, release) in [
            ("\x11", ""),
            ("\x1b[113;5u", ""),
            ("\x1b[113;5:1u", "\x1b[113;5:3u"),
            ("\x1b[113::113;69u", ""),
            ("\x1b[27;5;113~", ""),
        ] {
            let mut found = Keys::default();
            assert_eq!(found.read(once.as_bytes()), keys(b""), "{once:?}");
            assert_eq!(found.read(release.as_bytes()), keys(b""));
            assert_eq!(found.read(once.as_bytes()), Typed::Detach, "{once:?}");
            // In one piece, after something else.
            let all = format!("ab{once}{release}{once}");
            assert_eq!(Keys::default().read(all.as_bytes()), Typed::Detach);
        }
    }

    #[test]
    fn one_goes_to_the_program_with_the_next_key() {
        for once in ["\x11", "\x1b[113;5u"] {
            let mut found = Keys::default();
            assert_eq!(found.read(once.as_bytes()), keys(b""));
            assert!(found.until().is_some() && found.late().is_none());
            let both = format!("{once}x");
            assert_eq!(found.read(b"x"), keys(both.as_bytes()));
            assert_eq!(found.until(), None);
        }
    }

    #[test]
    fn other_keys_go_through_at_once() {
        for text in [
            "\x1b",
            "\x1b[",
            "\x1b[A",
            "\x1b[113;5",
            "\x1b[113u",
            "\x1b[113;6u",
            "\x1b[27;5;112~",
            "\x1b[3~",
            "\x1b[200~q\x1b[201~",
            "漢q",
        ] {
            let mut found = Keys::default();
            assert_eq!(
                found.read(text.as_bytes()),
                keys(text.as_bytes()),
                "{text:?}"
            );
        }
    }
}
