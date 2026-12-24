//! The input for Neovim, in one order. Adapted from Kea v1 (`src/nvim.rs`, see `NOTICE.md`): the
//! same queue, without a thread or a socket. Whoever owns it does each [`Step`].

use std::collections::VecDeque;

/// The most keys in one call, in bytes.
const CHUNK: usize = 16 * 1024;
/// After so many waits in a row with no key taken, Neovim takes none.
const STUCK_AFTER: u32 = 10;

/// Keys and mouse events in the order they came.
///
/// `nvim_input` takes only what fits in Neovim's input buffer and says how much it took. So at most
/// one is on its way, and the rest, and the input after it, goes once Neovim has taken it.
#[derive(Default)]
pub struct Feed {
    queue: VecDeque<Item>,
    /// How many waits in a row ended with no key taken.
    stuck: u32,
    /// The last cell with a mouse event.
    mouse: (u16, u16),
}

enum Item {
    /// The keys of one call, and how many of their bytes Neovim has taken.
    Keys {
        text: String,
        taken: usize,
    },
    Mouse(Mouse),
}

/// The arguments of `nvim_input_mouse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mouse {
    pub button: String,
    pub action: String,
    pub modifier: String,
    pub grid: u64,
    pub row: u16,
    pub col: u16,
}

/// What to do next.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing waits.
    Done,
    /// Give these to `nvim_input`, and say with [`Feed::took`] how many bytes it took.
    Keys(String),
    /// Give it to `nvim_input_mouse`, which has no answer.
    Mouse(Mouse),
}

/// What Neovim did with keys.
#[derive(Debug, PartialEq, Eq)]
pub enum Took {
    All,
    /// Its input buffer is full. Wait a moment, and go on.
    Full,
    /// It takes nothing any more. All input is dropped, so many calls.
    Nothing {
        dropped: usize,
    },
}

impl Feed {
    pub fn keys(&mut self, keys: &str) {
        let text = whole_characters(complete(keys));
        if !text.is_empty() {
            self.queue.push_back(Item::Keys { text, taken: 0 });
        }
    }

    pub fn mouse(&mut self, mouse: Mouse) {
        self.queue.push_back(Item::Mouse(mouse));
    }

    pub fn step(&mut self) -> Step {
        match self.queue.front() {
            None => Step::Done,
            Some(Item::Keys { .. }) => Step::Keys(self.chunk()),
            Some(Item::Mouse(mouse)) => {
                let mouse = mouse.clone();
                self.queue.pop_front();
                self.mouse = (mouse.row, mouse.col);
                Step::Mouse(mouse)
            }
        }
    }

    /// Neovim took so many bytes of the keys that [`Feed::step`] gave.
    pub fn took(&mut self, sent: usize, taken: usize) -> Took {
        let taken = taken.min(sent);
        self.take(taken);
        if taken == sent {
            self.stuck = 0;
            return Took::All;
        }
        self.stuck = match taken {
            0 => self.stuck + 1,
            _ => 0,
        };
        if self.stuck < STUCK_AFTER {
            return Took::Full;
        }
        let dropped = self.queue.len();
        self.clear();
        Took::Nothing { dropped }
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.stuck = 0;
    }

    /// Before version 0.13, a full input buffer takes no more keys until another input frees the
    /// room of those that ran (neovim/neovim#40585), which `nvim_input` never does. These two do.
    ///
    /// They are moves of the mouse, which Neovim ignores as keys (Insert and Normal mode,
    /// `getchar()`). It drops a move to the cell of the event before it, so one goes to the next
    /// cell and one back: the mouse ends where it was, and a click there still counts as a double
    /// click. Give them only when Neovim has run the keys that it took.
    pub fn free(&self) -> [Mouse; 2] {
        let (row, col) = self.mouse;
        [col ^ 1, col].map(|col| Mouse {
            button: "move".to_owned(),
            action: String::new(),
            modifier: String::new(),
            grid: 0,
            row,
            col,
        })
    }

    /// The next keys, up to the first mouse event: at most [`CHUNK`] bytes (more only to end a key
    /// notation), and never a part of a character or of a `<…>` notation.
    fn chunk(&self) -> String {
        let mut chunk = String::new();
        for item in &self.queue {
            let Item::Keys { text, taken } = item else {
                break;
            };
            let rest = &text[*taken..];
            let end = cut(rest, CHUNK.saturating_sub(chunk.len()));
            chunk += &rest[..end];
            // The next input goes only after all of these keys.
            if end < rest.len() {
                break;
            }
        }
        chunk
    }

    /// Takes `n` bytes of keys off the front of the queue.
    fn take(&mut self, mut n: usize) {
        while let Some(Item::Keys { text, taken }) = self.queue.front_mut() {
            let took = n.min(text.len() - *taken);
            *taken += took;
            n -= took;
            if *taken < text.len() {
                break;
            }
            self.queue.pop_front();
        }
    }
}

/// Where to end a piece of `rest` with at most `room` bytes: at a character's end, and after the
/// `>` of a notation that would be cut (past `room` then).
fn cut(rest: &str, room: usize) -> usize {
    if rest.len() <= room {
        return rest.len();
    }
    let end = rest.floor_char_boundary(room);
    match rest[..end].rfind('<') {
        Some(open) if !rest[open..end].contains('>') => match rest[end..].find('>') {
            Some(close) => end + close + 1,
            None => rest.len(),
        },
        _ => end,
    }
}

/// `keys` with each character of more than one byte outside a `<…>` notation as `<Char-0x…>`.
/// Neovim takes plain text a byte at a time and can stop inside a character when its input buffer
/// is full, and what frees it ([`Feed::free`]) would then go in the middle of the character. It
/// takes a notation whole and puts the same bytes in its buffer.
fn whole_characters(keys: &str) -> String {
    let mut out = String::with_capacity(keys.len());
    let mut notation = false;
    for c in keys.chars() {
        match c {
            '<' => notation = true,
            '>' => notation = false,
            c if !notation && !c.is_ascii() => {
                out += &format!("<Char-0x{:x}>", u32::from(c));
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// `keys` without a `<` that no `>` follows, and what comes after it: Neovim stops at such a `<`
/// and takes none of it (`:help nvim_input()`), so it would wait in the queue for ever.
fn complete(keys: &str) -> &str {
    match keys.rfind('<') {
        Some(open) if !keys[open..].contains('>') => &keys[..open],
        _ => keys,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Neovim that takes at most `room` bytes of each call, and a notation only whole.
    fn give(feed: &mut Feed, room: usize) -> String {
        let mut got = String::new();
        loop {
            match feed.step() {
                Step::Done => return got,
                Step::Mouse(mouse) => got += &format!("[{}]", mouse.button),
                Step::Keys(keys) => {
                    let mut taken = keys.floor_char_boundary(room);
                    let open = keys[..taken].rfind('<');
                    if let Some(open) = open.filter(|open| !keys[*open..taken].contains('>')) {
                        taken = open;
                    }
                    got += &keys[..taken];
                    feed.took(keys.len(), taken);
                }
            }
        }
    }

    #[test]
    fn all_input_arrives_once_and_in_order() {
        let long = "x".repeat(CHUNK - 2);
        let mut feed = Feed::default();
        feed.keys(&format!("{long}<C-Left>é"));
        feed.mouse(Mouse {
            button: "left".to_owned(),
            action: "press".to_owned(),
            modifier: String::new(),
            grid: 2,
            row: 3,
            col: 4,
        });
        feed.keys("<lt>b<C");
        assert_eq!(
            give(&mut feed, 1000),
            format!("{long}<C-Left><Char-0xe9>[left]<lt>b")
        );
        assert_eq!(
            feed.free().map(|mouse| (mouse.row, mouse.col)),
            [(3, 5), (3, 4)]
        );
    }

    #[test]
    fn a_neovim_that_takes_nothing_ends_the_wait() {
        let mut feed = Feed::default();
        feed.keys("a");
        for _ in 1..STUCK_AFTER {
            assert_eq!(feed.took(1, 0), Took::Full);
        }
        assert_eq!(feed.took(1, 0), Took::Nothing { dropped: 1 });
        assert_eq!(feed.step(), Step::Done);
    }
}
