# What Kea learns from OpenCode's desktop app

Read on 28 December 2026, at `4b0d5eb933` of `origin/dev` of OpenCode. Paths without more are below `packages/desktop` there, and `ui/` is `packages/ui/src`. Kea is `main` at `7d51481d`. Look D is what its branch `look-d` had on that day, not yet committed.

This is a proposal, and no code changed for it. Only point 1 is accepted: it is built on top of look D, on the branch `theme-grounds`, so that both come in one update. We read their code and did not run their app. **[D]** marks what belongs to look D (task 114).

## In short

OpenCode does not feel right because of one clever part. It has few rules and keeps them everywhere: a colour is made for the ground that it lies on, a row answers the mouse at once, only things that come and go move, and one kind of ring means "the keyboard is here".

It has no table of sizes. Its numbers are written where they are used, and are still nearly the same everywhere, because it copies a finished web design. Kea has no such original, so it needs the table more than they do.

## The list, by what it is worth

| | What | | For |
| --- | --- | --- | --- |
| 1 | Colours by the ground that they lie on, with named states | Adapt | [D], accepted |
| 2 | One table of sizes | Differ | [D] |
| 3 | Pictures of the whole window from a fixed example | Adapt | after D, helps each later look |
| 4 | "Chosen" and "has the keys" never look the same | Copy the rule | [D] |
| 5 | Measure the start and the memory, and compare two builds | Adapt | after D |
| 6 | The gaps between buttons do not move the window | Copy the rule | [D] |
| 7 | More contrast when the system asks for it | Adapt | after 1 |
| 8 | A thin ring around what floats | Adapt | [D] |
| 9 | One list of what moves, and for how long | Adapt | when Kea gets its first such motion |
| 10 | A long name fades out at its end | Adapt | a trial, small |

### 1. Colours by the ground that they lie on [D]

- **There:** a theme gives 7 colours for light and 7 for dark (`ui/theme/types.ts`). One rule makes 13 greys and 12 steps of each hue from them (`ui/theme/v2/resolve.ts`), a second gives each step a job: ground, layer, text, line, hover, pressed, focus (`ui/theme/v2/mapping.ts`, `foreground.ts`). Text has at least 7:1, quiet text 4.6, faint text 3.1. A test checks the contrast of their themes, except the default one (`resolve.test.ts`).
- **Kea today:** 3 colours are needed and 40 are possible. The weak place is `selected`, which has four jobs: the chosen row, the row under the mouse (at 50 %), the line of the cursor, and selected text. In `kea-dark`, the chosen row has a contrast of 1.40 to its ground and the one under the mouse 1.17. In `kea-light` it is 1.17 and 1.08, so there one hardly sees the mouse. A thin line on a chosen row nearly goes away: 1.08 in `kea-dark`. Look D makes better colours in `ground.rs`, but inside the app.
- **What to do:**
  - Keep the file of a theme. A theme with three colours goes on as it is, and nobody has to change one.
  - Move the rules of `ground.rs` into `kea-client`, beside the reader of themes. For each ground (content, sidebar, what floats, card) it makes the text, the quiet text, the thin line, and the grounds for "under the mouse", "pressed", and "chosen", once when the theme loads.
  - New rule: these three get stronger until one can see them, as `button.rs` already does it for a button. The least value needs a trial.
  - `selected` keeps the line of the cursor. Add four optional roles: `sidebar`, `selection`, `warning`, `info`. Today warnings and hints borrow the yellow and blue of the terminal. A Kea of today refuses a file with a role that it does not know. From this change on, that is a warning, and `kea theme check` names the role, so that a typing error does not hide.
- **For task 114 now:** only keep every colour rule inside `ground.rs`, and none in place. Then the move is easy.
- **We do not take** the 12 steps, light and dark in one file, or their about 60 names for plugins. All but one of their 47 themes set the colours of code by hand, so the steps do not save that work.

### 2. One table of sizes [D]

- **There:** the type is in `crates/opencode-ui/src/style.rs`, the rest is in place. Counted, a few values do nearly all the work:

  | | Mostly | Also |
  | --- | --- | --- |
  | Text | 13, weight 440, or 530 for names and titles | 11 and 12 for what is beside it, 15 for a title |
  | Corners | 6 (a row, a button), 4 (inside one) | 8 (a card), 10 (a panel) |
  | Icons | 16 | 14, 12 |
  | Heights | 28 | 24 (small), 48 (a header) |
  | Spaces | 8, 6, 4 | 12, 2, 16 |

- **Kea today:** about 150 single sizes (`const …: f32`) all over `kea-app`. Look D begins a table in `layout.rs` (`TITLE`, `EDGE`, `STEP`, `ROW`, `round`), and has about 160 in all.
- **What to do:** finish that table for what many parts share: text sizes, icon sizes (16, 14, 12), heights (row 32, button 28, header 44), spaces, corners. A size that only one part has stays with that part. The numbers of look D stay: this is about where they live.
- **Differ, also here:** they check with a script that a dialog takes one of five sizes (`scripts/guardrails/dialog-size.mjs`). For us, one type with the sizes does that without a script.

### 3. Pictures of the whole window from a fixed example

- **There:** the app starts with example data and a named scene (`--fixture`, `--scene`, `apps/desktop/src/stories`), and Rune writes a picture of it (`--snap`). They have no automated tests of the app at all (`AGENTS.md`): people and agents look at pictures.
- **Kea today:** `kea pane capture --picture` draws only the view of a plugin (`view/still.rs`), with the same `--snap`. A picture of the window needs a server with real projects, so two pictures never show the same thing.
- **What to do:** a way for debug builds to draw the window from a fixed state: a few projects, an agent of each state, a long name, a machine that is away. Then one command makes the pictures of a pull request in light and dark. To prove: that the window can draw without a server.
- **Differ:** we keep our tests. And we do not compare pictures by pixel in CI: fonts and graphics cards differ, so it would fail without a reason.

### 4. "Chosen" and "has the keys" never look the same [D]

- **There:** one ring, 2 points wide, 2 outside the control or 2 inside a full row, and only for the keyboard (`crates/opencode-ui/src/focus.rs`). The file says: "A selection is never drawn in `border-focus`".
- **Kea today:** rows take no focus, because Kea has keys of its own, and five fields switch the ring off. That is fine. But look D uses the colour `active` for the pane with the keys and also, at 20 %, for the chosen line of a list.
- **What to do:** look at a list beside an active pane, in all themes, and check that one sees at once where typing goes. If not, the chosen line takes the ground "chosen" of its place, and `active` stays for the keys.

### 5. Measure the start and the memory, and compare two builds

- **There:** `perf/` measures the start (first frame, ready for keys, content there), scrolling, typing, streams, and the size of the program. It runs an old and a new build in turns, in pairs, and gives a verdict. It runs on real machines and not in CI. The limits are written down: at most 200 MB in use, about 100 MB at rest (`docs/memory-and-performance.md`).
- **Kea today:** strong for typing, frames, and the wheel (`timing.rs`, `timing/pairs.py`, `timing/even.py`). Nothing for memory, no limit for the start, and no comparison of two builds.
- **What to do:** a small script in `crates/kea-app/timing` that starts two builds in turns and prints the time to the first frame and the memory at rest, with the median and the slowest. First measure, then Oladayo sets a limit. On Linux, memory is `RssAnon`, not `VmRSS`.
- **Rules of theirs that cost us nothing:**
  - No lasting blur behind a part of the window. They say that on a Mac it holds 42 to 135 MB for as long as it is there. Look D has none, so keep it so. **[D]**
  - Decoration that moves all the time has at most 30 frames a second.
  - A tab that one can see switches at once, and never shows a sign that it loads.

### 6. The gaps between buttons do not move the window [D]

- **There:** the header moves the window, but a group of buttons in it does not, also not its gaps (`.no_window_drag()`, `apps/desktop/src/shell/view/titlebar.rs`). The traffic lights are in the middle of the line of the header, and the space for them comes from the system, so it goes away in full screen (`view/chrome.rs`).
- **Kea today:** headers move the window. Look D sets the traffic lights and asks the system for their space, as they do. It has no `.no_window_drag()`, so a press just beside a button takes the window, and a double click there zooms it.
- **What to do:** put it on the groups of buttons in the headers. Rune has it. To test on the Mac: full screen, and that the lights are level with the words.

### 7. More contrast when the system asks for it

- **There:** with "Increase contrast" of the system, what is lit also gets an edge (`crates/opencode-ui/src/themes.rs`, `view/palette_sync.rs`).
- **Kea today:** nothing. Less motion is respected.
- **What to do:** after 1, one rule: the thin line gets stronger, and "chosen" and "under the mouse" get an edge. Rune says when (`Cx::system_increased_contrast`, on macOS and on Linux by the desktop portal).

### 8. A thin ring around what floats [D]

- **There:** three heights, each with a far and a near shadow, a ring of half a point, and in dark a lit upper edge (`elevation` in `crates/opencode-ui/src/palette.rs`). In dark one hardly sees a shadow, so the ring is what one sees.
- **Kea today:** look D has one height with two shadows (`lifted`), darker and wider than theirs.
- **What to do:** check in the darkest theme that a menu over a terminal has an edge. If not, add the ring with the thin line that look D has. One height is enough for now.

### 9. One list of what moves, and for how long

- **There:** what is under the mouse lights at once. A menu grows in 0.12 s and closes at once (`crates/opencode-ui/src/popover/motion.rs`). Rows that change place glide in 0.26 s, without a bounce (`view/sidebar/row_motion.rs`). A dialog takes 0.2 s in and 0.15 out. With less motion, there is none, or a short fade.
- **Kea today:** nearly nothing moves, which fits a tool for the keyboard. Only a pressed button, the scroll bar, and the shimmer of a working agent do.
- **What to do:** keep that. One place is worth a trial: rows of the sidebar that change place glide, so one sees where an agent went. If it comes, its times go into the table of 2.

### 10. A long name fades out at its end

- **There:** a name that is too long fades (`fade` in `view/sidebar/section_head.rs`), and the status at the end of a row has a fixed place, with digits of the same width (`navigation/row/design.rs`).
- **Kea today:** it ends with "…".
- **What to do:** try it in the sidebar only (`truncate_fade` of Rune). A path keeps its "…" at the front, because its end matters.

## Looked at, and nothing to change

- **Rows of the sidebar:** 28 high for one line and 47 for two. Look D, which Oladayo chose, has 32.
- **Settings:** a card for each group, a title and a sentence at the left, the control at the right (`features/settings/src/rows.rs`). Kea has the same, and shows the sentence in a card beside it or under the mouse.
- **Menus:** on macOS they are those of the system. Kea has no menus for the right mouse button. If it gets some, copy the way in which a submenu stays open while the mouse goes to it (`crates/opencode-ui/src/popup/submenu.rs`).
- **Empty and loading:** they draw grey bars while a list loads. Kea's data is there already, and the page of the tasks says in words what is empty and what to do. Ours is better for us.
- **Scroll bars:** theirs is 4 points wide, as ours, and shows while the mouse is over the area. Ours shows only while the text moves, which keeps a terminal calm.
- **The terminal:** in their app only the text and the ground follow the theme, and the 16 colours are fixed. Ours follow the theme.
- **Scripts that check the code for rules of the look** (`scripts/guardrails`): types and tests do this better in our size.

## Licence

OpenCode is under the MIT licence: "Copyright (c) 2025 opencode".

- **Nothing in the list needs a notice.** "Copy" means a rule here, not code. Ideas, numbers, and names need none.
- **If somebody copies code,** also changed, it needs in the same commit: a row in the table of `NOTICE.md` with both files, and, once, a section "OpenCode" with that line and the text of the licence. Likely ones are `elevation` (8), `submenu.rs` (menus), and the rules of `resolve.ts` (1).
- We take no theme, icon, or picture from there. Their themes come from many authors, and each would need its own check.
