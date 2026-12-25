# 9. Kea draws everything in an editor pane

Status: direction by Oladayo on 25 December 2026: "i want everything drawn by kea!" and "neovim is only backend". Before that: "the old kea so much more un idea of Neovim remains the engine but I render the UI in my app."

## Question

Step 2 of the editor drew Neovim's grids well: text, floats, and a card with Neovim's command line and messages. Is a nicer frame around Neovim's own rows enough?

## What we looked at

- **The old Kea (`kea-v1`).** Its rule: "It is built as an editor, not as a Neovim TUI in a native frame." It draws the command line, messages, cards, the menu, and hints itself. A list of 56 things it does, read from its code and compared in pictures, is the base for the steps.
- **Step 2 as first built.** Letters as signs, a jump at each wheel notch, a fold as a row of dots, and Neovim's rows on a card. It looked like a terminal in a frame.

## Decision

Everything that one sees in an editor pane is drawn by Kea. Neovim gives the text of the code, its highlights, and data. Kea goes past the old Kea where the old one still shows Neovim's rows (letters in the gutter, a fold's row).

Two exceptions: the inside of a float that a plugin of the person fills, and a terminal buffer that a plugin makes.

## What it costs

- Each thing that Neovim draws needs a way to get it as data: an option, a UI event, or Kea's Lua start code. Step 4 has seven parts for this.
- With messages as data, Neovim has no rows for them. So the server must put the command line, messages, and questions into the answer of `kea capture`, and an older window shows none.
- Milestone D is done only when the list in `docs/milestones.md` is empty.
