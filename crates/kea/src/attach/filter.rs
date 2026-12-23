//! Takes out of a program's output what would make the terminal of the person answer, or change
//! more than its text. The server answers the questions of a program, so a second answer would come
//! as if somebody had typed it.

/// The longest sequence that this keeps to look at it. A clipboard can be long.
const LONGEST: usize = 1 << 20;

/// Modes that make a terminal send something by itself, or that let a program change its size:
/// 132 columns, the wheel as keys (on in some terminals, and off in others), the colour scheme, the size, the clipboard, and the keys of Windows.
const MODES: [&str; 6] = ["40", "1007", "2031", "2048", "5522", "9001"];

#[derive(Default)]
pub struct Filter {
    state: State,
    /// What came of a sequence.
    held: Vec<u8>,
    screen: Screen,
    /// How many keyboard flags the program put on the pile of the normal screen. It must not take
    /// away those of the shell.
    flags: u32,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Screen {
    #[default]
    Normal,
    Alternate,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    /// The first byte of a character that can be a control character of 2 bytes.
    Latin,
    /// After ESC, and the bytes like `(` that can follow it.
    Escape,
    Csi,
    /// The start of a DCS, up to the letter that says what it is.
    Dcs,
    /// Text up to its end, which is kept, and then judged.
    Osc(Text),
    /// The same, that goes through as it comes.
    Through(Text),
    /// The same, that is dropped.
    Dropped(Text),
}

/// Whether the last byte of a text was an ESC, which can be the start of its end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Text {
    Inside,
    AfterEscape,
}

impl Filter {
    /// A new screen begins. Gives what takes the flags of the keyboard away.
    pub fn restart(&mut self) -> Vec<u8> {
        let flags = std::mem::take(self).flags;
        match flags {
            0 => Vec::new(),
            // On the normal screen, where they are.
            flags => format!("\x1b\\\x1b[?1049l\x1b[<{flags}u").into_bytes(),
        }
    }

    pub fn pass(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for byte in bytes {
            self.byte(*byte, out);
        }
    }

    fn byte(&mut self, byte: u8, out: &mut Vec<u8>) {
        const ESC: u8 = 0x1b;
        // CAN and SUB end any sequence.
        if matches!(byte, 0x18 | 0x1a) && self.state != State::Text {
            if let State::Through(_) = self.state {
                out.push(byte);
            }
            return self.to(State::Text);
        }
        match self.state {
            State::Text => match byte {
                ESC => self.begin(byte, State::Escape),
                0xc2 => self.begin(byte, State::Latin),
                // A question for a name (ENQ).
                0x05 => {}
                byte => out.push(byte),
            },
            State::Latin => {
                self.to(State::Text);
                // Some terminals take U+009B as the start of a sequence.
                if !matches!(byte, 0x80..=0x9f) {
                    out.push(0xc2);
                    self.byte(byte, out);
                }
            }
            State::Escape | State::Csi | State::Dcs if byte == ESC => {
                self.begin(byte, State::Escape);
            }
            State::Escape => {
                self.held.push(byte);
                match (byte, self.held.len()) {
                    (b'[', 2) => self.state = State::Csi,
                    (b']', 2) => self.state = State::Osc(Text::Inside),
                    (b'P', 2) => self.state = State::Dcs,
                    // Pictures of Kitty, and texts that no terminal shows.
                    (b'_' | b'^' | b'X', 2) => self.to(State::Dropped(Text::Inside)),
                    // The old question for the kind of terminal.
                    (b'Z', 2) => self.to(State::Text),
                    (0x20..=0x2f, _) if self.held.len() < 16 => {}
                    _ => self.give(out),
                }
            }
            State::Csi => {
                self.held.push(byte);
                match byte {
                    0x40..=0x7e => {
                        let sequence = std::mem::take(&mut self.held);
                        self.state = State::Text;
                        self.csi(&sequence, out);
                    }
                    _ if self.held.len() > 256 => self.to(State::Text),
                    // A control character counts also in the middle.
                    0x05 => drop(self.held.pop()),
                    0x00..=0x1f => {
                        self.held.pop();
                        out.push(byte);
                    }
                    _ => {}
                }
            }
            State::Dcs => {
                self.held.push(byte);
                match byte {
                    // What a mode or a key is (DECRQSS, XTGETTCAP).
                    b'q' if matches!(self.held[..], [.., b'$' | b'+', _]) => {
                        self.to(State::Dropped(Text::Inside));
                    }
                    0x40..=0x7e => {
                        out.append(&mut self.held);
                        self.state = State::Through(Text::Inside);
                    }
                    _ if self.held.len() > 256 => self.to(State::Dropped(Text::Inside)),
                    _ => {}
                }
            }
            State::Osc(text) => {
                self.held.push(byte);
                match (text, byte) {
                    (_, 0x07) | (Text::AfterEscape, b'\\') => match is_fine(&self.held) {
                        true => self.give(out),
                        false => self.to(State::Text),
                    },
                    _ if self.held.len() > LONGEST => self.to(State::Dropped(after(byte))),
                    _ => self.state = State::Osc(after(byte)),
                }
            }
            State::Through(text) => {
                out.push(byte);
                self.state = match (text, byte) {
                    (Text::AfterEscape, b'\\') => State::Text,
                    _ => State::Through(after(byte)),
                };
            }
            State::Dropped(text) => match (text, byte) {
                (Text::AfterEscape, b'\\') => self.to(State::Text),
                // An OSC that was too long can end so.
                (_, 0x07) => self.to(State::Text),
                _ => self.state = State::Dropped(after(byte)),
            },
        }
    }

    fn begin(&mut self, byte: u8, state: State) {
        self.to(state);
        self.held.push(byte);
    }

    fn to(&mut self, state: State) {
        self.held.clear();
        self.state = state;
    }

    fn give(&mut self, out: &mut Vec<u8>) {
        if self.held == b"\x1bc" {
            // A full reset also takes the pile of flags away.
            (self.flags, self.screen) = (0, Screen::Normal);
        }
        out.append(&mut self.held);
        self.state = State::Text;
    }

    fn csi(&mut self, sequence: &[u8], out: &mut Vec<u8>) {
        let (body, last) = sequence[2..].split_at(sequence.len() - 3);
        let mark = body.first().filter(|b| matches!(b, b'<'..=b'?')).copied();
        let start = usize::from(mark.is_some());
        let end = body.iter().position(|b| (0x20..=0x2f).contains(b));
        let end = end.unwrap_or(body.len()).max(start);
        let (numbers, between) = (&body[start..end], &body[end..]);
        let is_question = match (mark, between, last[0]) {
            // The kind of terminal, and its state.
            (_, b"", b'c') | (None | Some(b'?'), b"", b'n') | (None, b"", b'x') => true,
            // The mode, the version, the flags of the keyboard, and the limits of pictures.
            (None | Some(b'?'), b"$", b'p') | (Some(b'>'), b"", b'q') => true,
            (Some(b'?'), b"", b'u' | b'm' | b'S') => true,
            // Sums and tables of the screen, and the place of the mouse.
            (None, b"*", b'y') | (None, b"$" | b"&", b'w' | b'u') | (None, b"'", b'|') => true,
            // The window, and the printer.
            (_, b"", b't') | (_, b"", b'i') => true,
            _ => false,
        };
        if is_question {
            return;
        }
        let numbers = String::from_utf8_lossy(numbers);
        match (mark, last[0]) {
            (Some(b'?'), b'h' | b'l') if between.is_empty() => {
                let modes: Vec<_> = numbers.split(';').filter(|m| !MODES.contains(m)).collect();
                if modes
                    .iter()
                    .any(|mode| ["47", "1047", "1049"].contains(mode))
                {
                    self.screen = match last[0] {
                        b'h' => Screen::Alternate,
                        _ => Screen::Normal,
                    };
                }
                if !modes.is_empty() {
                    let last = char::from(last[0]);
                    out.extend(format!("\x1b[?{}{last}", modes.join(";")).bytes());
                }
            }
            (Some(b'>'), b'u') if self.screen == Screen::Normal => {
                self.flags += 1;
                out.extend(sequence);
            }
            (Some(b'<'), b'u') if self.screen == Screen::Normal => {
                let flags = numbers.parse().unwrap_or(1).min(self.flags);
                self.flags -= flags;
                if flags > 0 {
                    out.extend(format!("\x1b[<{flags}u").bytes());
                }
            }
            _ => out.extend(sequence),
        }
    }
}

fn after(byte: u8) -> Text {
    match byte {
        0x1b => Text::AfterEscape,
        _ => Text::Inside,
    }
}

/// Whether an OSC asks nothing. The questions have a `?` in the place of a value.
fn is_fine(sequence: &[u8]) -> bool {
    let text = &sequence[2..];
    let mut fields = text.split(|b| matches!(b, b';' | b'='));
    match fields.next() {
        // The title, and links: these can have any text.
        Some(b"0" | b"1" | b"2" | b"8") => true,
        // iTerm2 has too many to know them all.
        Some(b"1337") => false,
        _ => !fields.any(|field| field.starts_with(b"?")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passed(text: &str) -> String {
        let mut whole = Vec::new();
        Filter::default().pass(text.as_bytes(), &mut whole);
        // The pieces of the output end anywhere.
        let (mut bytes, mut filter) = (Vec::new(), Filter::default());
        for byte in text.as_bytes() {
            filter.pass(&[*byte], &mut bytes);
        }
        assert_eq!(whole, bytes, "{text:?}");
        String::from_utf8(whole).unwrap()
    }

    #[test]
    fn what_only_draws_goes_through_as_it_is() {
        for text in [
            "plain 漢字 é ü \u{a0}\r\n\t",
            "\x1b[31;1m\x1b[2J\x1b[3;4H\x1b[?1049h\x1b[?25l\x1b[2 q\x1b[!p\x1b(0\x1b7\x1b[>4;2m\x1b[>4n",
            "\x1b]0;what?\x07\x1b]8;;http://a/?b=?c\x1b\\x\x1b]8;;\x1b\\",
            "\x1b]52;c;aGk=\x07\x1b]4;1;rgb:00/00/00\x1b\\\x1b]133;A\x07",
            "\x1bPq#0;2;0;0;0~~\x1b\\\x1b[=5u\x1b[>1u\x1b[<1u",
        ] {
            assert_eq!(passed(text), text);
        }
    }

    #[test]
    fn what_makes_a_terminal_answer_is_taken_out() {
        for text in [
            "\x05",
            "\x1bZ",
            "\x1b[c",
            "\x1b[0c",
            "\x1b[>c",
            "\x1b[=c",
            "\x1b[5n",
            "\x1b[6n",
            "\x1b[?6n",
            "\x1b[?996n",
            "\x1b[?2026$p",
            "\x1b[4$p",
            "\x1b[>q",
            "\x1b[>0q",
            "\x1b[?u",
            "\x1b[?4m",
            "\x1b[14t",
            "\x1b[8;10;10t",
            "\x1b[x",
            "\x1b[?1;1;0S",
            "\x1b[1;1;1;1;1;1*y",
            "\x1b[1$w",
            "\x1b[5i",
            "\x1b[?2048h",
            "\x1b]11;?\x07",
            "\x1b]4;1;?\x1b\\",
            "\x1b]52;c;?\x07",
            "\x1b]21;foreground=?\x1b\\",
            "\x1b]1337;ReportCellSize\x07",
            "\x1bP$qm\x1b\\",
            "\x1bP+q544e\x1b\\",
            "\x1b_Gi=1,a=q;AAAA\x1b\\",
            "\x1b[<u",
        ] {
            assert_eq!(passed(&format!("a{text}b")), "ab", "{text:?}");
        }
        assert_eq!(passed("a\u{9b}6nb"), "a6nb");
        assert_eq!(passed("\x1b[?25;2048;7h"), "\x1b[?25;7h");
        assert_eq!(passed("\x1b[>1u\x1b[<9u"), "\x1b[>1u\x1b[<1u");
        // A sequence in a sequence, and one that is broken off.
        assert_eq!(passed("\x1b[3\x1b[c\x1b[1\x18x"), "x");
    }
}
