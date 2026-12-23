# 3. How an editor pane maps to a Neovim window

Status: recommended by trial 3 on 2026-12-23. Oladayo decides. Code: branch `trial-3-editor-layout`, folder `trials/3-editor-layout` (see `README.md` in this folder).

## Question

Can one Neovim fill several panes that Kea places and sizes? What is an editor pane in Neovim, how do `:split` and `Ctrl+W` reach Kea, and what happens with windows that Neovim opens itself?

## What we looked at

| Reference | Answer | Why |
| --- | --- | --- |
| Neovim's docs and source, 0.12.6 and 0.14.0-dev-29 | Copy | `nvim_ui_try_resize_grid` is documented for a grid size "independently of how much space the window occupies on the global layout". |
| Neovim PR 8707 (`ext_windows`: the UI owns the layout) | Differ | Closed in 2023, not merged. Neovim always keeps a layout of its own. |
| Kea v1 `nvim.rs`, `cells.rs`, `overlays.rs` | Copy later | The grids, floats, input, and drawing do not depend on who owns the layout. |
| Kea v1 `editor.lua`, `chrome.lua` | Adapt | Moving a window to another tab page with its id kept: yes. The layout code (move, swap, resize, zoom, shares): not needed. |
| Kea v1 `forget_screen` (a later window attaches) | Differ | It attaches without `ext_multigrid` for a moment. With our grid sizes that ends Neovim (see below). |
| Neovide | Differ | It draws floats by their anchor, as we must. In the files we read, it sets only the whole screen's size, never a grid's. So few programs use the function we depend on. |

## What we tried

Everything ran on both versions, with the same result unless it says otherwise.

**Three candidates**

| An editor pane is... | Result |
| --- | --- |
| **a normal window with its own grid size** | **Works.** Any size, also larger than Neovim's own window. The size stays after `:wincmd =` and a new screen size. |
| an external window | Fails. Neovim treats it as a float: `:only` gives E5601, `Ctrl+W x` gives E5602, `Ctrl+W L` turns it back into a normal window, `:split` splits the hidden normal window. `win_gettype()` says `popup`. |
| a Neovim tab page of its own | Fails. Only the current tab page is drawn. A change in a shared buffer drew 0 lines in the other pane. |

```text
asked 130x11: grid 130x11, 11 rows of text, widest 130; nvim_win_get_width/height 50x14, winwidth/height 130x11
asked 61x45: grid 61x45, 45 rows of text, widest 61; nvim_win_get_width/height 50x14, winwidth/height 61x45
```

**One tab page for all editor panes, also of other Kea tabs?** Then every pane is always drawn, and it is cheap: 60 panes fit in a hidden screen of 240x80 (49 in 120x40), and one changed line costs about 0.01 ms. But Neovim's commands then reach into the other Kea tabs. Here `a` and `b` are two Kea tabs, `*` is the current window, and each command was typed in `a1`:

```text
  nothing                                          a2@1 *a1@1 b2@1 b1@1
  :only                                            *a1@1
  :windo diffthis                                  a2:diff@1 a1:diff@1 b2:diff@1 *b1:diff@1
  :diffoff! when B has a diff                      a2@1 *a1@1 b2@1 b1@1
  :help when B shows help                          a2@1 a1@1 b2@1 *new(b,help)@1 b1@1
```

`:copen`, `:pedit`, and `scrollbind` do the same, `winnr('$')` counts all windows, and `:q` in the last window of a Kea tab goes to another one. The bridge can catch `:only` when a person types it or Lua says `vim.cmd.only()`, but not `:silent only`, `:split | only`, `nvim_command`, or Vimscript. An error in `WinClosed` does not stop it. A larger hidden screen also makes pickers larger: Oladayo's file picker became 192 columns wide at 240x80.

**Drawing a hidden tab page on request.** `nvim_win_call(win, redraw!)`, then `redraw`, draws the tab page of `win` and stays where it is. The picture was the same as after a real `gt` in all 9 cases (edits, diagnostics, scrolling, a float, a new split) and with Oladayo's configuration. The mode, cursor, Visual selection, half-typed command, and own text did not change, and no autocommand ran, in 16 states. A plain `redraw` misses diagnostics. One draw of three windows of Rust takes 1.5 ms on 0.12.6 and 1.1 ms on the nightly, and 2.1 and 1.5 ms for ten.

**The bridge.** 46 steps with the split, close, tab, and `Ctrl+W` commands, with counts. After each, every drawn grid had the size of its pane.

```text
:split         [*1001 60x20 at 0,0 | 1000 60x20 at 0,20 | claude 60x40 at 60,0]
^WL            [1002 15x40 at 0,0 | 1001 15x40 at 15,0 | claude 30x40 at 30,0 | *1003 60x40 at 60,0]
```

**Oladayo's configuration** (nightly and 0.12.6; not changed, by checksum): `Ctrl+W` through mini.clue, his `Ctrl+H/J/K/L`, oil, fzf-lua, and `:help` work. `Ctrl+L` goes from the editor to the terminal pane without a change in his files.

**What ends Neovim.** A UI without `ext_multigrid` that attaches while a grid is taller than its place in Neovim's layout, on both versions:

```text
nvim: /usr/src/debug/neovim/neovim/src/nvim/grid.c:672: grid_put_linebuf: Assertion `0 <= row && row < grid->rows' failed.
```

A dead server, edits with no UI, and a new UI *with* `ext_multigrid` are safe.

## Decision

**1. One editor pane shows one normal Neovim window, and Kea sets the size of its grid.** Neovim keeps a layout of its own that nobody sees. Kea reads it once for each new window, to learn where it belongs. Nothing else in Kea uses it.

**2. One Kea tab with editor panes has one Neovim tab page**, in each Neovim it uses. So `:only`, `:windo`, `:help`, and diffs stay in their Kea tab. Neovim draws only its current tab page by itself, so **the server asks it to draw a hidden one**: when an agent reads it, and, while another client looks at it, after each change on the screen and at most once per frame. The size of a hidden grid is set in one `nvim_call_atomic`, which makes its tab page current for a moment.

**3. The bridge has two directions.**
- *Neovim splits and closes; Kea follows.* This covers `:split`, `:new`, `:q`, `:close`, `:only`, `Ctrl+W s v n c o q ^`, and every plugin. After each window event the bridge sends the whole picture, not the event, so a lost event does no harm. Kea adds new windows first, then closes the ones that went.
- *Keys that focus, move, or size are Kea's commands* through mappings: `Ctrl+W h j k l w W p t b H J K L x r R T = + - < > _ |`. The bridge also replaces `vim.cmd.wincmd`, which mappings in Lua use.

**4. Windows that Neovim opens itself**

| Window | Rule |
| --- | --- |
| Help, quickfix, location list, preview, sidebar, diff, a plugin's split | A Kea pane beside the window it came from. `winfixheight` and `winfixwidth` give a fixed size. |
| `:terminal` | Stays in its editor pane. |
| `:tabnew`, `Ctrl+W T` | A new Kea tab. |
| Command-line window (`q:`) | A pane for as long as it is open. On 0.12.6 Neovim refuses to leave it (E11), so Kea closes it before it moves the focus. |
| Float on a window (hover, signature) | Drawn over that pane, by its anchor. Kea keeps it on the screen, because Neovim's own place for it is wrong. |
| Float on the editor (pickers) | Drawn over the whole tab, also over terminal panes. |
| A window that comes while a terminal has the focus | Gets its pane, but not the focus. |

`:only` closes the editor panes of the tab and never a terminal.

**5. Focus and "Are you taking text now?"** Kea sets the current window, and follows Neovim only when an editor pane has the focus. Only the focused pane has a mode; the others answer "no". The answer is "no" in Normal and Visual mode, when `nvim_get_mode` says it is not blocking, the mode is not `no…` or `ni…`, and no plugin waits in `getchar()`. Neovim does not show the last one, so the bridge wraps `vim.fn.getchar` and `getcharstr`. Before the focus moves, Kea ends the mode: `<Esc>` when Neovim waits, else `<C-\><C-n>`. Without that, a pending `d` goes along to the next pane.

**6. Kea draws the status line.** Neovim draws it on the shared grid by its own layout, so it is wrong there: `laststatus=0`, `cmdheight=0`. `nvim_eval_statusline` gives a person's own line for each pane and width. A winbar is inside the window's grid and adds a row, so Kea asks for one row less.

**7. The server is Neovim's only UI and keeps the grids.** Kea must never let a client without `ext_multigrid` attach to a Neovim, because it can end Neovim and lose unsaved text. Clients get them from the server, as with a terminal. Two UIs on one Neovim share each grid size and get the smaller screen. After a restart the server attaches with `ext_multigrid`, then for each tab page leaves it and comes back, and changes each grid's size and background for one draw. This gave every row on both versions. Attaching alone gave none.

**8. A file outside the project's folders** opens in the Neovim that asked for it. In the test, go to definition into a library kept the folder, the way back, and the language server. From elsewhere, or in a project with no folder, it opens in one "loose" Neovim of the project. There Kea gives each pane the folder of its file (`:lcd`), because a second file would otherwise have the folder of the first. Two Neovims can show the same file: Neovim says W325 and opens it, and the second one gets a saved change when it checks the file (`:checktime`).

## What it costs, and what stays a risk for milestone D

- **A plain UI ends Neovim, with unsaved text.** Someone could run `nvim --remote-ui` on the socket. Keep the socket private, and give the sizes back (0x0) before a planned stop; the trial shows that this helps.
- **`nvim_win_get_width` and `nvim_win_get_height` give Neovim's own size**, not the pane's. `winwidth()` and `winheight()` are right. Neovim's hover was right; another plugin can be wrong. A wrapper in the bridge can repair Lua plugins.
- **A hidden tab is only as new as its last draw.** A change that no screen shows (a terminal in the hidden tab) gives no event, so while a client looks at it the server must also draw on a timer. At 30 draws a second that is about 5% of one core for three windows.
- **When Neovim waits for a key** (`g`, `"`), the draw waits too. An agent then gets the last picture, and the answer should say so.
- **Setting the size of a hidden grid ends Visual mode** in the current one. Kea waits until Visual mode ends.
- **Not intercepted:** `:wincmd h` as text (typed, or in Vimscript). Focus then follows Neovim's hidden layout and can go to another pane than expected. `:wincmd L` and `:resize` do nothing that a person sees. `getchar()` in Vimscript looks like Normal mode.
- **The count of a split** (`:3split`) is lost: the new pane gets half.
- Neovim ends with `:q` in its last window, and its language servers with it. We recommend to keep that, because Neovim then asks about unsaved files.

## Proposed change to the architecture

Section 7, "Editor". Old:

> - **Kea owns the layout, not Neovim.** One editor pane shows one Neovim window. **(to prove)** The first idea is Neovim's external windows (`ext_multigrid` with `nvim_open_win({external = true})`), or resizing each window's grid on its own.
> - `:split`, `:vsplit`, `:q`, `:only`, and the `Ctrl+W` keys become Kea's commands through a bridge. In `kea-v1`, Neovim's layout was the pane tree, so this part is new.

New:

> - **Kea owns the layout, not Neovim.** One editor pane shows one normal Neovim window, and Kea sets the size of its grid (`ext_multigrid`, `nvim_ui_try_resize_grid`). Neovim keeps a layout of its own that nobody sees. A Kea tab with editor panes has one tab page in each Neovim it uses. Neovim draws only its current tab page, so the server asks it to draw a hidden one when an agent reads it, and on a timer only while a client shows that tab. When Neovim cannot draw now, the answer has a field that says the picture is an old one.
> - Neovim splits and closes its windows, and Kea's layout follows, also for windows that a plugin opens. The `Ctrl+W` keys that focus, move, or size a pane are Kea's commands.
> - **The server is Neovim's only UI**, always with `ext_multigrid`. It keeps the grids and gives them to each client. Kea must never let a client without `ext_multigrid` attach to a Neovim, because it can end Neovim and lose unsaved text.

Section 7, the table of "Are you taking text now?". Old: "Neovim in insert, command line, or terminal mode, or waiting for the rest of a key sequence". New: "Neovim in insert, command line, or terminal mode, or waiting for a key (the rest of a sequence, or a plugin)".

Section 7, "One Neovim per folder", add: "A file outside the project's folders opens in the Neovim that asked for it, or else in one Neovim for the project's loose files, where each pane has the folder of its file."

The rule "one editor pane shows one Neovim window" holds. The idea of external windows does not.

## Not checked

- The Mac, and other Neovim versions than the two above.
- Drawing in Rune, the speed, and the mouse on a grid with its own size.
- Plugins that build whole layouts (diffview, dap-ui). They should follow the same rule.
- Drawing a hidden tab on a timer for a long time, and plugins that draw in other ways (images).
- A real language server for a file outside the folders; the test used a small one inside Neovim.
- Two Neovims in one Kea tab, and moving an editor pane to another Kea tab that already has a tab page.
