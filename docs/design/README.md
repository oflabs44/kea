# The design of Kea's window

Oladayo accepted this direction as the starting point on 24 December 2026. `kea-design.html` is a clickable picture: the programs in it are acted. `python3 build.py` builds it from `app.css` and `app.js`.

- **Sidebar:** a machine, its projects as quiet labels that fold, their tabs indented below. There is no tab bar on top.
- **Pane:** one title bar with icon, name, and a close button at the right end, shown on the active pane or under the mouse. No split buttons.
- **Lines, not boxes:** one surface, thin lines between the parts, a square frame. Only what floats or can be pressed is round. The active pane has a thin complete border.
- **State of an agent:** a dot on its logo. Orange needs you, green is done, red has failed. While it works, the sign is bright and stands still (Oladayo, 24 December 2026: a blink is too much; `kea-design.html` still has it). Orange means nothing else in Kea's own parts.
- **Footer:** folder, branch, changed files. At the right the cursor position, or how long the agent works or waits. Nothing that the window shows already.
- **Themes:** a colour for each role, never a fixed colour. The palettes were written from memory and adjusted for contrast: compare them with the official ones. The default is not decided.
- **Icons:** agents have their official logo in one colour. File types are from Material Icon Theme (MIT). Kea's own signs share one line width and square ends.
- **Fonts:** Instrument Sans and JetBrains Mono, both under the SIL Open Font License.

Tried and rejected: a second bar with the tabs, titles that sit on the lines, a list "waiting for you" (an inbox can be a plugin later), a window without a sidebar, marks with different shapes.

Open: the kea sign is hard to recognise when small, the default theme, and if the footer shows a slow or lost connection.

The licences of the fonts and the icons are in `licences/` and in `NOTICE.md`. The app does not have the logos of Claude and Pi, because their terms do not allow this use: `NOTICE.md` says why.
