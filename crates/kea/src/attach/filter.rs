//! Passes what draws on the terminal of the person, and drops the rest of a program's output. The
//! server answers the questions of a program, so a second answer would come as if somebody had typed
//! it. No list of questions can be complete, because terminals keep getting new ones. So this has
//! lists of what is known to only draw, and of what [`tty`] can put back.

use super::tty;

/// The longest title or link, and the longest other sequence. A terminal has its own limits.
const LONGEST: usize = 16 << 10;
/// The longest sequence that sets the clipboard. tmux takes no longer one by default. Ghostty, foot,
/// and Alacritty take several times as much.
const LONGEST_COPY: usize = 1 << 20;

/// The alternate screen.
const ALTERNATE: [u32; 3] = [47, 1047, 1049];
/// Saves the cursor and puts it back, so there is nothing to put back after it.
const CURSOR: u32 = 1048;
/// To insert, and to go to the start of the line with each new one.
const ANSI_MODES: [u32; 2] = [4, 20];

#[derive(Default)]
pub struct Filter {
    state: State,
    /// What came of a sequence, or of a character. It goes out when it is whole and known.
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
    /// It has a pile of its own, with so many flags of the program.
    Alternate { flags: u32 },
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    /// In a character of more than one byte.
    Character,
    /// After ESC, and the bytes like `(` that can follow it.
    Escape,
    Csi,
    /// Text up to its end, which is kept, and then judged.
    Osc(Inside),
    /// The same, of a kind that never passes: images, and what asks for settings.
    Dropped(Inside),
}

/// Whether the last byte of a text was an ESC, which can be the start of its end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Inside {
    Text,
    AfterEscape,
}

impl Filter {
    /// Begins again. Gives what takes the flags of the keyboard away.
    pub fn restart(&mut self) -> Vec<u8> {
        let mut out = b"\x1b\\".to_vec();
        if let Screen::Alternate { flags } = self.screen {
            leave_alternate(flags, &mut out);
            out.extend(b"\x1b[?1049l");
        }
        if self.flags > 0 {
            out.extend(format!("\x1b[<{}u", self.flags).bytes());
        }
        *self = Filter::default();
        out
    }

    pub fn pass(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for byte in bytes {
            self.byte(*byte, out);
        }
    }

    fn byte(&mut self, byte: u8, out: &mut Vec<u8>) {
        const ESC: u8 = 0x1b;
        // CAN and SUB end any sequence.
        if matches!(byte, 0x18 | 0x1a) {
            return self.to(State::Text);
        }
        // An ESC that is not the start of the end begins another sequence, for a real terminal too. So
        // nothing may be hidden behind it.
        if let State::Osc(Inside::AfterEscape) | State::Dropped(Inside::AfterEscape) = self.state
            && byte != b'\\'
        {
            self.begin(ESC, State::Escape);
            return self.byte(byte, out);
        }
        match self.state {
            State::Text => match byte {
                ESC => self.begin(byte, State::Escape),
                byte if byte.is_ascii() => plain(byte, out),
                byte => {
                    self.begin(byte, State::Character);
                    self.character(out);
                }
            },
            State::Character => {
                self.held.push(byte);
                self.character(out);
            }
            State::Escape | State::Csi if byte == ESC => self.begin(byte, State::Escape),
            // Control characters count at once, and the sequence goes on after them.
            State::Escape | State::Csi if byte.is_ascii_control() => plain(byte, out),
            State::Escape | State::Csi if !byte.is_ascii() => {
                self.to(State::Text);
                self.byte(byte, out);
            }
            State::Escape => {
                self.keep(byte);
                match (byte, self.held.len()) {
                    (b'[', 2) => self.state = State::Csi,
                    (b']', 2) => self.state = State::Osc(Inside::Text),
                    (b'P' | b'_' | b'^' | b'X', 2) => self.to(State::Dropped(Inside::Text)),
                    (0x20..=0x2f, _) => {}
                    _ => {
                        let sequence = self.take();
                        self.escape(&sequence, out);
                    }
                }
            }
            State::Csi => {
                self.keep(byte);
                if let 0x40..=0x7e = byte {
                    let sequence = self.take();
                    self.csi(&sequence, out);
                }
            }
            State::Osc(inside) => match (inside, byte) {
                (_, 0x07) | (Inside::AfterEscape, _) => {
                    let sequence = self.take();
                    osc(sequence.strip_suffix(b"\x1b").unwrap_or(&sequence), out);
                }
                // Terminals do not agree what these do in a text, and no program needs them.
                _ if byte.is_ascii_control() && byte != ESC => {}
                _ => {
                    self.keep(byte);
                    self.state = State::Osc(after(byte));
                }
            },
            State::Dropped(Inside::AfterEscape) => self.to(State::Text),
            State::Dropped(Inside::Text) => self.state = State::Dropped(after(byte)),
        }
    }

    /// Looks at the bytes of a character. Those that make none go out as one that stands for an
    /// error, as the server has it on its screen. A part of one never goes out alone, because what
    /// comes after it could join it.
    fn character(&mut self, out: &mut Vec<u8>) {
        match std::str::from_utf8(&self.held) {
            Ok(text) => {
                // Some terminals take U+009B as the start of a sequence.
                if !text.contains(char::is_control) {
                    out.extend(&self.held);
                }
                self.to(State::Text);
            }
            Err(e) if e.error_len().is_none() => {}
            Err(_) => {
                let last = self.held.pop().filter(|_| !self.held.is_empty());
                self.to(State::Text);
                out.extend("\u{fffd}".bytes());
                if let Some(last) = last {
                    self.byte(last, out);
                }
            }
        }
    }

    fn begin(&mut self, byte: u8, state: State) {
        self.to(state);
        self.held.push(byte);
    }

    /// How long the sequence may be. Looks only at its start, because this is asked for each byte.
    fn longest(&self) -> usize {
        let start = &self.held[..self.held.len().min(16)];
        let number = (start.strip_prefix(b"\x1b]"))
            .and_then(|text| std::str::from_utf8(text).ok()?.split_once(';'))
            .and_then(|(number, _)| number.parse().ok());
        match number {
            Some(52) => LONGEST_COPY,
            Some(_) | None => LONGEST,
        }
    }

    /// One that is too long never passes, so its rest is not kept.
    fn keep(&mut self, byte: u8) {
        if self.held.len() <= LONGEST || self.held.len() <= self.longest() {
            self.held.push(byte);
        }
    }

    /// The whole sequence. Nothing, when it was too long.
    fn take(&mut self) -> Vec<u8> {
        self.state = State::Text;
        let longest = self.longest();
        let sequence = std::mem::take(&mut self.held);
        if sequence.len() > longest {
            return Vec::new();
        }
        sequence
    }

    fn to(&mut self, state: State) {
        self.held.clear();
        self.state = state;
    }

    fn escape(&mut self, sequence: &[u8], out: &mut Vec<u8>) {
        match sequence {
            // The cursor, tab stops, the number pad, and the letters and lines of G0 and G1.
            [_, b'6'..=b'9' | b'D' | b'E' | b'H' | b'M' | b'=' | b'>']
            | [_, b'(' | b')', b'B' | b'0'] => out.extend(sequence),
            // A full reset would also take away what the shell set, and the rows before the screen.
            b"\x1bc" => {
                out.extend(self.restart());
                out.extend(tty::normal().bytes());
                out.extend(tty::EMPTY.bytes());
            }
            _ => {}
        }
    }

    fn csi(&mut self, sequence: &[u8], out: &mut Vec<u8>) {
        let Some((mark, numbers, between, last)) = parts(sequence) else {
            return;
        };
        match (mark, between, last) {
            // The cursor, what it erases, inserts, and moves, tab stops, colours, and margins.
            (None, "", '@'..='M' | 'P' | 'S' | 'X' | 'Z' | '`' | 'a' | 'b' | 'd'..='g')
            | (None, "", 'j' | 'k' | 'm' | 'r' | 's' | 'u')
            // The form of the cursor, a soft reset, and what `?J` and `?K` do not erase.
            | (None, " " | "\"", 'q')
            | (None, "!", 'p')
            | (Some('?'), "", 'J' | 'K') => out.extend(sequence),
            // With more numbers it is about the mouse.
            (None, "", 'T') if !numbers.contains(';') => out.extend(sequence),
            (Some('?'), "", 'W') if numbers == "5" => out.extend(sequence),
            // How keys with modifiers are sent. The others of its kind could not be put back.
            (Some('>'), "", 'm' | 'n') if numbers.split(';').next() == Some("4") => {
                out.extend(sequence);
            }
            (None, "", 'h' | 'l') => {
                self.modes(None, numbers, last, |mode| ANSI_MODES.contains(&mode), out);
            }
            (Some('?'), "", 'h' | 'l') => self.modes(mark, numbers, last, is_known, out),
            // Keeps modes, and puts them back. Not the screen, because this must know which it is.
            (Some('?'), "", 's' | 'r') => {
                let is_known = |mode| is_known(mode) && !ALTERNATE.contains(&mode);
                self.modes(mark, numbers, last, is_known, out);
            }
            (Some('='), "", 'u') => out.extend(sequence),
            (Some('>'), "", 'u') => {
                *self.pile() += 1;
                out.extend(sequence);
            }
            (Some('<'), "", 'u') => {
                let pile = self.pile();
                let flags = numbers.parse().unwrap_or(1).min(*pile);
                *pile -= flags;
                if flags > 0 {
                    out.extend(format!("\x1b[<{flags}u").bytes());
                }
            }
            _ => {}
        }
    }

    /// How many flags the program has on the pile of the screen in front.
    fn pile(&mut self) -> &mut u32 {
        match &mut self.screen {
            Screen::Normal => &mut self.flags,
            Screen::Alternate { flags } => flags,
        }
    }

    /// Passes the known ones of these modes. As numbers: a terminal takes `02048` for 2048 too.
    fn modes(
        &mut self,
        mark: Option<char>,
        numbers: &str,
        last: char,
        is_known: impl Fn(u32) -> bool,
        out: &mut Vec<u8>,
    ) {
        let modes: Vec<u32> = (numbers.split(';'))
            .filter_map(|mode| mode.parse().ok())
            .filter(|mode| is_known(*mode))
            .collect();
        if modes.is_empty() {
            return;
        }
        if mark.is_some() && modes.iter().any(|mode| ALTERNATE.contains(mode)) {
            self.screen = match (self.screen, last) {
                (Screen::Normal, 'h') => Screen::Alternate { flags: 0 },
                (Screen::Alternate { flags }, 'l') => {
                    leave_alternate(flags, out);
                    Screen::Normal
                }
                (screen, _) => screen,
            };
        }
        let modes: Vec<_> = modes.iter().map(u32::to_string).collect();
        let mark = mark.map(String::from).unwrap_or_default();
        out.extend(format!("\x1b[{mark}{}{last}", modes.join(";")).bytes());
    }
}

/// Text, and the control characters that ring, move, or choose between G0 and G1.
fn plain(byte: u8, out: &mut Vec<u8>) {
    if let 0x07..=0x0f | b' '..=b'~' = byte {
        out.push(byte);
    }
}

fn after(byte: u8) -> Inside {
    match byte {
        0x1b => Inside::AfterEscape,
        _ => Inside::Text,
    }
}

fn is_known(mode: u32) -> bool {
    mode == CURSOR || tty::MODES.iter().any(|(known, _)| *known == mode)
}

/// The flags on the pile of the alternate screen would wait there for the next program.
fn leave_alternate(flags: u32, out: &mut Vec<u8>) {
    if flags > 0 {
        out.extend(format!("\x1b[<{flags}u").bytes());
    }
    // Those that were set without the pile.
    out.extend(b"\x1b[=0u");
}

/// The mark in front, the numbers, what is between, and the letter. `None`: no terminal has to
/// understand it.
fn parts(sequence: &[u8]) -> Option<(Option<char>, &str, &str, char)> {
    let body = std::str::from_utf8(sequence.strip_prefix(b"\x1b[")?).ok()?;
    let last = body.chars().next_back()?;
    let body = &body[..body.len() - 1];
    let mark = body.chars().next().filter(|c| matches!(c, '<'..='?'));
    let body = &body[mark.map_or(0, char::len_utf8)..];
    let end = body.find(|c| matches!(c, ' '..='/')).unwrap_or(body.len());
    let (numbers, between) = body.split_at(end);
    let is_whole = numbers.chars().all(|c| matches!(c, '0'..=';'))
        && between.chars().all(|c| matches!(c, ' '..='/'));
    is_whole.then_some((mark, numbers, between, last))
}

/// Passes an OSC that is known, and asks nothing. This has it without its end.
fn osc(sequence: &[u8], out: &mut Vec<u8>) {
    let text = sequence.strip_prefix(b"\x1b]").unwrap_or_default();
    let Some(text) =
        (std::str::from_utf8(text).ok()).filter(|text| !text.contains(char::is_control))
    else {
        return;
    };
    let (number, values) = text.split_once(';').unwrap_or((text, ""));
    // Rust also reads `+52`, and nobody knows what a terminal makes of it.
    if number.contains('+') {
        return;
    }
    let mark;
    let text = match number.parse::<u32>() {
        // The title, and links: these can have any text.
        Ok(0 | 1 | 2 | 8) => text,
        // Colours. A question has a `?` in the place of one.
        Ok(4 | 10..=19 | 104 | 110..=119) if !values.contains('?') => text,
        // Where a prompt begins. With more, a click there would type, also after this is over.
        Ok(133) => {
            let known = values.split(';').take_while(|value| !value.contains('='));
            mark = format!("133;{}", known.collect::<Vec<_>>().join(";"));
            &mark
        }
        // Sets the clipboard. All that is not surely that could be a question for what is in it.
        Ok(52) if is_copy(values) => text,
        Ok(_) | Err(_) => return,
    };
    out.extend(format!("\x1b]{text}\x1b\\").bytes());
}

/// Which clipboards, and a text in base64 for them. An empty one clears them.
fn is_copy(values: &str) -> bool {
    let Some((clipboards, data)) = values.split_once(';') else {
        return false;
    };
    let text = data.trim_end_matches('=');
    clipboards
        .chars()
        .all(|c| matches!(c, 'c' | 'p' | 'q' | 's' | '0'..='7'))
        && data.len().is_multiple_of(4)
        && data.len() - text.len() <= 2
        && (text.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/'))
}

#[cfg(test)]
mod tests {
    use kea_term::{Has, Screen as Terminal, Wrapped};

    use super::*;

    fn filtered(bytes: &[u8]) -> Vec<u8> {
        let mut whole = Vec::new();
        Filter::default().pass(bytes, &mut whole);
        // The pieces of the output end anywhere.
        let (mut again, mut filter) = (Vec::new(), Filter::default());
        for byte in bytes {
            filter.pass(&[*byte], &mut again);
        }
        assert_eq!(whole, again, "{bytes:?}");
        whole
    }

    fn passed(bytes: impl AsRef<[u8]>) -> String {
        String::from_utf8(filtered(bytes.as_ref())).unwrap()
    }

    #[test]
    fn what_only_draws_goes_through_as_it_is() {
        for text in [
            "plain 漢字 é ü \u{a0}👩‍🚀\r\n\t\x07\x08\x0e\x0f",
            "\x1b[31;1m\x1b[38:2::1:2:3m\x1b[2J\x1b[?K\x1b[3;4H\x1b[?1049h\x1b[?25l\x1b[2 q\x1b[1\"q\x1b[!p",
            "\x1b[3g\x1b[5G\x1bH\x1b[2;5r\x1b[s\x1b[u\x1b[4h\x1b[?5W\x1b[3T\x1b[2b",
            "\x1b(0\x1b)B\x1b7\x1b8\x1bM\x1b=\x1b>\x1b[>4;2m\x1b[>4n\x1b[?1006;1002h\x1b[?2004h",
            "\x1b]0;what?\x1b\\\x1b]8;;http://a/?b=?c\x1b\\x\x1b]8;;\x1b\\",
            "\x1b]4;1;rgb:00/00/00\x1b\\\x1b]11;#fff\x1b\\\x1b]104\x1b\\\x1b]111\x1b\\",
            "\x1b]133;A\x1b\\\x1b]133;D;1\x1b\\",
            "\x1b[=5u\x1b[>1u\x1b[<1u\x1b[?1049;1048h",
        ] {
            assert_eq!(passed(text), text);
        }
    }

    #[test]
    fn what_is_not_known_to_only_draw_is_dropped() {
        for text in [
            // Questions that the terminals know for long.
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
            "\x1b[1;1;1;1#|",
            "\x1b[#R",
            "\x1b[#Q",
            "\x1b[\"v",
            "\x1b[1;1'z",
            "\x1b]11;?\x07",
            "\x1b]010;?\x07",
            "\x1b]+11;#fff\x07",
            "\x1b]4;1;?\x1b\\",
            "\x1b]21;foreground=?\x1b\\",
            // Newer ones, the clipboard, files, and notifications.
            "\x1b]52;c;?\x07",
            "\x1b]5522;type=read;Lg==\x1b\\",
            "\x1b]99;i=a:p=alive;\x1b\\",
            "\x1b]99;i=a:p=?;\x1b\\",
            "\x1b]99;i=a:a=report;hi\x1b\\",
            "\x1b]5113;ac=send;id=x\x1b\\",
            "\x1b]60\x1b\\",
            "\x1b]61;allowWindowOps\x1b\\",
            "\x1b]1337;ReportCellSize\x07",
            "\x1b]01337;ReportCellSize\x07",
            "\x1b]9;x\x07",
            "\x1b]777;notify;a;b\x07",
            "\x1b]7;file:///\x07",
            "\x1b]\x07",
            "\x1b];x\x07",
            // Settings, texts of keys, and images.
            "\x1bP$qm\x1b\\",
            "\x1bP+q544e\x1b\\",
            "\x1bP1;1|17/6c730d\x1b\\",
            "\x1bP0pR(P(I))\x1b\\",
            "\x1bPq#0;2;0;0;0~~\x1b\\",
            "\x1b_Gi=1,a=q;AAAA\x1b\\",
            "\x1b^x\x1b\\",
            "\x1bXx\x1b\\",
            // Another set of characters, or another kind of terminal.
            "\x1b%@",
            "\x1b%G",
            "\x1b(A",
            "\x1b*0",
            "\x1b G",
            "\x1b[?2l",
            "\x1b[62;1\"p",
            // Modes that send by themselves, that change the size, or that could not be put back.
            "\x1b[?2048h",
            "\x1b[?02048h",
            "\x1b[?5522h",
            "\x1b[?2031h",
            "\x1b[?2033h",
            "\x1b[?9001h",
            "\x1b[?3h",
            "\x1b[?40h",
            "\x1b[?1007h",
            "\x1b[?67h",
            "\x1b[?2027h",
            "\x1b[?1035l",
            "\x1b[?1036l",
            "\x1b[?1039h",
            "\x1b[?12h",
            "\x1b[2h",
            "\x1b[12l",
            "\x1b[?1049r",
            "\x1b[>1;2m",
            "\x1b[>m",
            "\x1b[>1s",
            "\x1b[50*|",
            "\x1b[132$|",
            "\x1b[1$}",
            "\x1b[1;1;1;1;1T",
            "\x1b[>1T",
            "\x1b[<u",
            // What no terminal has to understand.
            "\x1b[1?h",
            "\x1b[ 1q",
            "\x1b[=1c",
        ] {
            assert_eq!(passed(format!("a{text}b")), "ab", "{text:?}");
        }
        assert_eq!(passed("\x1b[?25;2048;7h"), "\x1b[?25;7h");
        assert_eq!(passed("\x1b[?02048;025h"), "\x1b[?25h");
        assert_eq!(passed("\x1b[>1u\x1b[<9u"), "\x1b[>1u\x1b[<1u");
        // Without what makes a click type.
        assert_eq!(passed("\x1b]133;A;click_events=1\x07"), "\x1b]133;A\x1b\\");
    }

    /// A program may set the clipboard of the person, and never read it.
    #[test]
    fn a_copy_goes_through_and_a_question_for_the_clipboard_does_not() {
        for values in ["c;aGk=", ";aGk=", "pqs07;aGkh", "c;", ";", "c;+/+/YQ=="] {
            let copy = format!("\x1b]52;{values}\x1b\\");
            assert_eq!(passed(&copy), copy);
            assert_eq!(passed(format!("\x1b]52;{values}\x07")), copy);
        }
        for number in [
            "52",
            "052",
            "0000052",
            "00000000000000000052",
            "+52",
            " 52",
            "52 ",
        ] {
            for values in [
                "c;?",
                ";?",
                "c; ?",
                "c;? ",
                "c ;?",
                "?;?",
                "?;",
                "?",
                "",
                "c",
                "c;?;",
                "c;;?",
                "c;aGk=;?",
                "c;aGk=?",
                "c;?aGk=",
                "c;?aGk",
                "c;aGk=;c;?",
                "c;aGk=;aGk=",
                "c;????",
                // Not known, or not whole.
                "x;aGk=",
                "8;aGk=",
                "c,p;aGk=",
                "c;aGk",
                "c;a===",
                "c;====",
                "c;aG=k",
                "c;aG k",
                "c;aGk-",
                "c;\u{ff1f}",
            ] {
                for (begin, end) in [("\x1b]", "\x07"), ("\x1b]", "\x1b\\"), ("\u{9d}", "\u{9c}")] {
                    let left = passed(format!("{begin}{number};{values}{end}"));
                    assert!(
                        !left.contains(['\x1b', '\u{9d}']),
                        "{number};{values}: {left:?}"
                    );
                }
            }
        }
        // Control characters in it do not count, and a question after it is one of its own.
        assert_eq!(passed("\x1b]52;c;\x05?\x07"), "");
        assert_eq!(passed("\x1b]5\r2;c;\n?\x07"), "");
        assert_eq!(passed("\x1b]52;c;aGk=\x1b]52;c;?\x07"), "");
        assert_eq!(passed("\x1b]52;c;aGk=\x1b[c"), "");
        assert_eq!(passed(b"\x9d52;c;?\x9c"), "\u{fffd}52;c;?\u{fffd}");

        let copy = |len: usize| format!("\x1b]52;c;{}", "A".repeat(len - "\x1b]52;c;".len()));
        let longest = copy(LONGEST_COPY - 1);
        assert_eq!(passed(format!("{longest}\x07")), format!("{longest}\x1b\\"));
        assert_eq!(passed(format!("a{}\x07b", copy(LONGEST_COPY + 3))), "ab");
    }

    #[test]
    fn nothing_hides_in_another_sequence_or_character() {
        for (text, left) in [
            (&b"a\xc2\x9b6nb"[..], "a6nb"),
            (b"\x9b6n", "\u{fffd}6n"),
            (
                b"\x9d11;?\x07\x90$qm\x9c",
                "\u{fffd}11;?\x07\u{fffd}$qm\u{fffd}",
            ),
            (b"\x1b%@\xc4\x9b6n", "\u{11b}6n"),
            (b"\xc2\x1b\x9b6n", "\u{fffd}\u{fffd}6n"),
            (b"\xc2\x1b[c\x9b6n", "\u{fffd}\u{fffd}6n"),
            (b"\xc2\x05\x9b6n", "\u{fffd}\u{fffd}6n"),
            (b"\xe6\xbcx\xff\xc3", "\u{fffd}x\u{fffd}"),
            (b"\x1b]0;x\x1b[6n\x07y", "\x07y"),
            (b"\x1b]0;a\x05b\nc\x07", "\x1b]0;abc\x1b\\"),
            (b"\x1b]0;a\xc2\x9c\xc2\x9b6n\x07y", "y"),
            (b"\x1b]0;a\x9c\x9b6n\x07y", "y"),
            (b"\x1bPq#0\x1b[6nx", "x"),
            (b"\x1bPq\xc2\x9c\x1b\\y", "y"),
            (b"\x1b[\xc2\x9b>q", ">q"),
            (b"\x1b_G\x1b[6nx", "x"),
            (b"\x1b\r[6nx", "\rx"),
            (b"\x1b\x7f[6nx", "x"),
            (b"\x1b\x05[6\x05nx", "x"),
            // A sequence in a sequence, and one that is broken off.
            (b"\x1b[3\x1b[c\x1b[1\x18x", "x"),
        ] {
            assert_eq!(passed(text), left, "{text:?}");
        }
        for (begin, end) in [("\x1b[", "m"), ("\x1b]0;", "\x07"), ("\x1b(", "B")] {
            let long = " "
                .repeat(LONGEST)
                .replace(' ', if end == "m" { "1" } else { " " });
            assert_eq!(passed(format!("a{begin}{long}{end}b")), "ab");
        }
    }

    /// The parts of output: whether each is a sequence, and its text.
    fn is_listed(sequence: &str) -> bool {
        let mut chars = sequence.chars();
        let (kind, last) = (chars.next().unwrap(), sequence.chars().next_back().unwrap());
        let inside = sequence.get(1..sequence.len() - 1).unwrap_or_default();
        let numbers = inside.trim_start_matches(['?', '>', '<', '=']);
        match kind {
            '[' if last == 'h' || last == 'l' || inside.starts_with('?') && "sr".contains(last) => {
                numbers
                    .split(';')
                    .all(|mode| match inside.starts_with('?') {
                        true => {
                            mode == "1048" || tty::MODES.iter().any(|(m, _)| m.to_string() == mode)
                        }
                        false => mode == "4" || mode == "20",
                    })
            }
            '[' if inside.starts_with('?') => "JK".contains(last) || sequence == "[?5W",
            '[' if inside.starts_with('>') => {
                last == 'u' || inside.starts_with(">4") && "mn".contains(last)
            }
            '[' if inside.starts_with(['<', '=']) => last == 'u',
            '[' if inside.ends_with([' ', '"']) => last == 'q',
            '[' if inside.ends_with('!') => last == 'p',
            '[' => {
                "@ABCDEFGHIJKLMPSTXZ`abdefgjkmrsu".contains(last)
                    && inside
                        .chars()
                        .all(|c| c.is_ascii_digit() || ";:".contains(c))
            }
            '(' | ')' => ["(B", "(0", ")B", ")0"].contains(&sequence),
            _ => "6789DEHM=>\\".contains(sequence),
        }
    }

    /// Whatever a program writes, a terminal does not answer, and gets only what is listed.
    #[test]
    fn no_output_makes_a_terminal_answer() {
        const PIECES: [&[u8]; 74] = [
            b"\x1b]52;c;",
            b"aGk=",
            b"\x1b",
            b"\x1b",
            b"\x1b[",
            b"\x1b[",
            b"\x1b[",
            b"\x1b[?",
            b"\x1b[?",
            b"\x1b[>",
            b"\x1b[=",
            b"\x1b[<",
            b"\x1b]",
            b"\x1b]",
            b"\x1bP",
            b"\x1b_",
            b"\x1b\\",
            b"\x07",
            b"\x18",
            b"\x05",
            b"\xc2",
            b"\x9b",
            b"\x9d",
            b"\x90",
            b"\x9c",
            b"\xc4\x9b",
            b"\xe6\xbc",
            b"0",
            b"1",
            b"2",
            b"4",
            b"5",
            b"6",
            b"10",
            b"11",
            b"52",
            b"133",
            b"1049",
            b"2048",
            b"2026",
            b";",
            b";",
            b";",
            b":",
            b"?",
            b"=",
            b"$",
            b"+",
            b"\"",
            b"#",
            b"!",
            b" ",
            b"%",
            b"(",
            b"c",
            b"n",
            b"p",
            b"q",
            b"t",
            b"u",
            b"x",
            b"y",
            b"h",
            b"l",
            b"s",
            b"r",
            b"m",
            b"S",
            b"R",
            b"Z",
            b"w",
            b"@",
            b"|",
            b"\r\n",
        ];
        let mut number = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = || {
            number ^= number << 13;
            number ^= number >> 7;
            number ^= number << 17;
            number
        };
        let (mut sequences, mut copies) = (0, 0);
        for round in 0..5_000 {
            let mut bytes = Vec::new();
            for _ in 0..random() % 64 {
                match random() % 8 {
                    0 => bytes.push(random() as u8),
                    _ => bytes.extend(PIECES[random() as usize % PIECES.len()]),
                }
            }
            let out = passed(&bytes);
            let mut terminal = Terminal::new(20, 5).unwrap();
            let answers = terminal.write(out.as_bytes());
            assert!(answers.is_empty(), "{round}: {bytes:?} gives {out:?}");
            let mut rest = &out[..];
            while let Some(at) = rest.find('\x1b') {
                sequences += 1;
                rest = &rest[at + 1..];
                let len = match rest.as_bytes()[0] {
                    b'[' => 1 + rest[1..].find(|c| matches!(c, '@'..='~')).unwrap() + 1,
                    b'(' | b')' => 2,
                    b']' => {
                        let (text, _) = rest.split_once("\x1b\\").unwrap();
                        let number = text[1..].split(';').next().unwrap().parse::<u32>().unwrap();
                        let known = [0, 1, 2, 8, 4, 52, 104, 133];
                        copies += u32::from(number == 52);
                        assert!(
                            known.contains(&number) || matches!(number, 10..=19 | 110..=119),
                            "{text:?}"
                        );
                        assert!(
                            [0, 1, 2, 8].contains(&number) || !text.contains('?'),
                            "{text:?}"
                        );
                        rest = &rest[text.len()..];
                        continue;
                    }
                    _ => 1,
                };
                assert!(
                    is_listed(&rest[..len]),
                    "{bytes:?} gives {:?}",
                    &rest[..len]
                );
                rest = &rest[len..];
            }
            let is_plain = |c: char| !c.is_control() || matches!(c, '\x07'..='\x0f' | '\x1b');
            assert!(out.chars().all(is_plain), "{bytes:?} gives {out:?}");
        }
        assert!(sequences > 2_000, "only {sequences}");
        assert!(copies > 20, "only {copies}");
    }

    /// What the server sends first must draw the same through the filter.
    #[test]
    fn a_picture_goes_through() {
        let mut program = Terminal::new(40, 6).unwrap();
        program.write(
            "\x1b[31mred\x1b[0m 漢字\r\n\x1b(0qqx\x1b(B\x1b[2;5r\x1b[?1h\x1b[>5u\x1b]2;title\x07\
             \x1b[?1049h\x1b[48;5;4mfull\x1b[4;7H\x1b[>1u\x1b[?1002;1006;2004h\x1b[4 q\x1b]7;file:///\x07"
                .as_bytes(),
        );
        let mut picture = Vec::new();
        assert!(
            program
                .picture(
                    Has::ScreenOnly,
                    kea_term::Images::Names,
                    usize::MAX,
                    &mut picture
                )
                .unwrap()
        );
        let mut person = Terminal::new(40, 6).unwrap();
        person.write(&filtered(&picture));
        for leave in ["", "\x1b[?1049l"] {
            let [program, person] = [&mut program, &mut person].map(|terminal| {
                terminal.write(leave.as_bytes());
                (
                    terminal.shown(9, Wrapped::Rows).unwrap(),
                    terminal.modes().unwrap(),
                )
            });
            assert_eq!(program, person);
        }
    }

    /// The terminal of a person is as before, also for the next full-screen program.
    #[test]
    fn nothing_stays_after_a_detach() {
        for sent in [
            "",
            "\x1b[?1049h\x1b[>31u",
            "\x1b[?1049h\x1b[=31u",
            "\x1b[?1049h\x1b[>1u\x1b[>31u\x1b[?1049l",
            "\x1b[>1u\x1b[>31u",
            "\x1b[=31u",
            "\x1b[?67h",
            "\x1b[?2027h\x1b[?1035l\x1b[?1036l\x1b[?1039h",
            "\x1b[2h\x1b[12l\x1b[4h\x1b[20h",
            "\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[?2004h\x1b[?1h\x1b=\x1b[>4;2m",
            "\x1b[?1049h\x1b[>5u\x1bc",
            "\x1b[>5u\x1bc\x1b[>5u",
            "\x1b[?5;6;45;69;1045;47h\x1b[?7;25l",
        ] {
            let mut person = Terminal::new(80, 24).unwrap();
            let mut fresh = Terminal::new(80, 24).unwrap();
            // The shell has flags of its own.
            for terminal in [&mut person, &mut fresh] {
                terminal.write(b"\x1b[>1u");
            }
            let mut filter = Filter::default();
            let mut out = Vec::new();
            filter.pass(sent.as_bytes(), &mut out);
            let back = filter.restart();
            for bytes in [
                tty::ENTER.as_bytes(),
                tty::begin().as_bytes(),
                &out,
                &back,
                tty::normal().as_bytes(),
                tty::LEAVE.as_bytes(),
            ] {
                person.write(bytes);
            }
            for next in ["", "\x1b[?1049h"] {
                let [person, fresh] = [&mut person, &mut fresh].map(|terminal| {
                    terminal.write(next.as_bytes());
                    terminal.modes().unwrap()
                });
                assert_eq!(person, fresh, "{sent:?}, then {next:?}");
            }
        }
    }
}
