//! What a client types, clicks, and pastes into an editor pane: one MessagePack value for each frame of
//! input, so that all of it has one order.

use rmpv::Value;

use crate::feed::Mouse;

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// `["keys", [name, …]]`: by the names that Kea has for keys, such as `ctrl+w`, `enter`, or `é`.
    Keys(Vec<String>),
    /// `["paste", text, is_last]`: a piece of a paste. Neovim gets all pieces as one.
    Paste { text: String, is_last: bool },
    /// `["mouse", button, action, modifier, grid, row, column]`, as `nvim_input_mouse` has them.
    Mouse(Mouse),
    /// `["answer", question, choice]`: one of the choices of a [`crate::talk::Question`], from 0, or nil for none.
    Answer {
        question: u64,
        choice: Option<usize>,
    },
    /// `["messages"]`: shows the last messages as a list, as `:messages` does.
    Messages,
    /// `["show", buffer]`: shows the text of this buffer in the pane, as `:buffer` does.
    Show(u64),
    /// `["colours", buffer]`: the person said yes to the finer colours for the language of this buffer.
    Colours(u64),
    /// `["hover", row, column]`: the mouse rests on this cell of the pane. `["hover"]`: it left the word and its
    /// [`crate::card::Card`].
    Hover(Option<(u16, u16)>),
    /// `["faults", row]`: opens the card with all that is wrong in the line of this row, and the cursor goes there.
    Faults(u16),
    /// `["fix", card, number]`: does what the card offers.
    Fix { card: u64, fix: usize },
    /// `["choose", number, text]`: takes this row of a [`crate::menu::Menu`], among all of them.
    Choose { nth: usize, text: String },
    /// `["ahead", window, …]` and the others: what the client says of a page.
    Page(OfPage, Vec<Value>),
    /// `["restart"]`: restarts all editors, after a question when there is text that is not saved.
    Restart,
}

/// What a client says of a page, by its name. `page.lua` has a function for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfPage {
    /// Where its lines are ([`crate::page::Ahead`]).
    Ahead,
    /// `line, byte, selects`: puts the cursor there. `selects`: nil leaves the mode as it is.
    Place,
    /// `path`: opens the file that a link names.
    Follow,
}

impl OfPage {
    const ALL: [OfPage; 3] = [OfPage::Ahead, OfPage::Place, OfPage::Follow];

    pub fn name(self) -> &'static str {
        match self {
            OfPage::Ahead => "ahead",
            OfPage::Place => "place",
            OfPage::Follow => "follow",
        }
    }
}

impl Input {
    pub fn encode(&self) -> Vec<u8> {
        let value = match self {
            Input::Keys(names) => {
                let names = names.iter().map(|name| name.as_str().into()).collect();
                vec!["keys".into(), Value::Array(names)]
            }
            Input::Paste { text, is_last } => {
                vec!["paste".into(), text.as_str().into(), (*is_last).into()]
            }
            Input::Mouse(mouse) => vec![
                "mouse".into(),
                mouse.button.as_str().into(),
                mouse.action.as_str().into(),
                mouse.modifier.as_str().into(),
                mouse.grid.into(),
                mouse.row.into(),
                mouse.col.into(),
            ],
            Input::Answer { question, choice } => vec![
                "answer".into(),
                (*question).into(),
                choice.map_or(Value::Nil, |choice| (choice as u64).into()),
            ],
            Input::Hover(None) => vec!["hover".into()],
            Input::Hover(Some((row, col))) => vec!["hover".into(), (*row).into(), (*col).into()],
            Input::Faults(row) => vec!["faults".into(), (*row).into()],
            Input::Fix { card, fix } => vec!["fix".into(), (*card).into(), (*fix as u64).into()],
            Input::Choose { nth, text } => {
                vec!["choose".into(), (*nth as u64).into(), text.as_str().into()]
            }
            Input::Page(what, args) => [&[what.name().into()], &args[..]].concat(),
            Input::Messages => vec!["messages".into()],
            Input::Restart => vec!["restart".into()],
            Input::Colours(buffer) => vec!["colours".into(), (*buffer).into()],
            Input::Show(buffer) => vec!["show".into(), (*buffer).into()],
        };
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &Value::Array(value))
            .expect("a list in memory takes all bytes");
        bytes
    }

    /// `None`: it makes no sense, or it is from a newer client.
    pub fn decode(mut bytes: &[u8]) -> Option<Input> {
        let value = rmpv::decode::read_value(&mut bytes).ok()?;
        let parts = value.as_array().filter(|_| bytes.is_empty())?;
        let text = |i: usize| parts.get(i)?.as_str().map(str::to_owned);
        let cell = |i: usize| u16::try_from(parts.get(i)?.as_u64()?).ok();
        Some(match parts.first()?.as_str()? {
            "keys" => {
                let names = parts.get(1)?.as_array()?.iter();
                let names = names.map(|name| name.as_str().map(str::to_owned));
                Input::Keys(names.collect::<Option<_>>()?)
            }
            "paste" => Input::Paste {
                text: text(1)?,
                is_last: parts.get(2)?.as_bool()?,
            },
            "mouse" => Input::Mouse(Mouse {
                button: text(1)?,
                action: text(2)?,
                modifier: text(3)?,
                grid: parts.get(4)?.as_u64()?,
                row: cell(5)?,
                col: cell(6)?,
            }),
            "answer" => Input::Answer {
                question: parts.get(1)?.as_u64()?,
                choice: match parts.get(2)? {
                    Value::Nil => None,
                    choice => Some(usize::try_from(choice.as_u64()?).ok()?),
                },
            },
            "hover" if parts.len() == 1 => Input::Hover(None),
            "hover" => Input::Hover(Some((cell(1)?, cell(2)?))),
            "faults" => Input::Faults(cell(1)?),
            "fix" => Input::Fix {
                card: parts.get(1)?.as_u64()?,
                fix: usize::try_from(parts.get(2)?.as_u64()?).ok()?,
            },
            "choose" => Input::Choose {
                nth: usize::try_from(parts.get(1)?.as_u64()?).ok()?,
                text: text(2)?,
            },
            "messages" => Input::Messages,
            "restart" => Input::Restart,
            "colours" => Input::Colours(parts.get(1)?.as_u64()?),
            "show" => Input::Show(parts.get(1)?.as_u64()?),
            name => {
                let what = OfPage::ALL.into_iter().find(|what| what.name() == name)?;
                Input::Page(what, parts[1..].to_vec())
            }
        })
    }
}
