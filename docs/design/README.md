# The design of Kea's window

Oladayo accepted this direction as the starting point on 24 December 2026. `kea-design.html` is a clickable picture: the programs in it are acted. `python3 build.py` builds it from `app.css` and `app.js`.

- **Sidebar:** a machine, its projects as quiet labels that fold, their tabs indented below. There is no tab bar on top.
- **Pane:** one title bar with icon, name, and a close button at the right end, shown on the active pane or under the mouse. No split buttons.
- **Lines, not boxes:** one surface, thin lines between the parts, a square frame. Only what floats or can be pressed is round. The active pane has a thin complete border.
- **State of an agent:** a dot at the right end of its row in the sidebar. Orange needs you, green is done, red has failed. While it works, its name is dimmed and a soft band of light crosses it, then rests (a shimmer), in the sidebar and in the title of its pane; with less motion, it is bright and still. A folded project shows the same for its most urgent agent. Nothing is on the sign itself. Orange means nothing else in Kea's own parts.
- **Footer:** folder, branch, changed files. At the right the cursor position, or how long the agent works or waits, or that it is done or has failed. Nothing that the window shows already.
- **Themes:** a colour for each role, never a fixed colour. The palettes were written from memory and adjusted for contrast: compare them with the official ones. The default is not decided.
- **Icons:** Pi has its own logo, unchanged, in the colours of its file. Claude and all other agents have the diamond (why: `NOTICE.md`). File types are from Material Icon Theme (MIT). Kea's own signs share one line width and square ends.
- **Fonts:** Instrument Sans and JetBrains Mono, both under the SIL Open Font License.

Tried and rejected: a second bar with the tabs, titles that sit on the lines, a list "waiting for you" (an inbox can be a plugin later), a window without a sidebar, marks with different shapes.

Open: the kea sign is hard to recognise when small, and the default theme.

Built as a proposal, for Oladayo to accept: a machine that is not connected is quiet in the sidebar, with two words at the right end of its row ("Connecting…", "No answer", "Not connected") and the reason under the mouse. The footer has the name of another machine before the folder, and the same words after it. After 2 seconds without a sign of life it says "No answer", and a line that is only slow says nothing.

Built as a proposal too: the empty pane. Its title is "New pane" with a plus. In the middle, at most 400 points wide, it asks "What do you want here?", with one row for each entry of `new_pane`: the letter, the sign, and the name. "Open a file" has the sign of a plain file. The row under the mouse has the colour of the selected row, and nothing is selected before. What went wrong stands under the rows, quiet, with the red dot of the footer; a hint there has no dot. A low pane scrolls, and shows its end when something stands there. An empty pane without the keys is quieter, as a terminal is: a quiet title in the normal weight, and the rest at 80 percent. So is one that got the keys by itself, until the first key, which it drops.

The editor pane: its title has the icon and the name of the file. The rows are 21 points high, one more than in a terminal. The line of the cursor has the colour of the selected row, from one edge of the pane to the other. The colours come from what each word is, never from a colour scheme of Neovim. A group that Kea does not know keeps the colours that Neovim gives it. The footer has the mode and the place of the cursor.

Built as a proposal, for Oladayo to accept: what floats over an editor looks like the hints, with the thin line, the round corners, and the shadow. Kea draws no border that is made of characters: a border of Neovim becomes room around the text. A chosen row in it is round, as in the panel. The command line and the messages are a card at the bottom of the tab. The card covers the last rows, so a message goes with the next key, and a command goes when it ran. What the footer has already, such as `-- INSERT --`, is not there. Nothing marks the rows after the end of a file. Numbers and other fixed values have a colour of their own, the magenta of the terminal, because the design has none for them. Warnings are yellow, because orange means "needs you".

The licences of the fonts and the icons are in `licences/` and in `NOTICE.md`. The app does not have the logos of Claude and Pi, because their terms do not allow this use: `NOTICE.md` says why.
