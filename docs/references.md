# On the shoulders of giants

Before you build a part, look at how these projects did it. Then write down one of three answers in the task or the decision record:

- **Copy:** it fits as it is.
- **Adapt:** the idea fits, and this is what we change.
- **Differ:** it does not fit, and this is why.

## The projects

| Project | Where (on the PC) | Licence | How we may use it |
| --- | --- | --- | --- |
| **Kea v1** | `~/code/oflabs44/kea-v1` | MIT, ours | Copy. Never edit it. |
| **Pi Roam** | `~/code/research/pi`, `apps/roam` | MIT | Copy with its notice |
| **OpenCode** | `~/code/research/opencode`, `packages/desktop` | MIT | Copy with its notice |
| **Rune** | the Cargo checkout, or github.com/anomalyco/rune | MIT | Our UI library |
| **Rex** | https://www.superlogical.com/rex/docs/llms.txt | closed | Learn from its docs and behaviour |

- The local clones can be old. In the research clones, `main` or `dev` is behind the remote: run `git fetch`, then read with `git show origin/main:<path>` (Pi) or `git show origin/dev:<path>` (OpenCode). Do not switch their branches: they have other users.
- In the older Pi commits, Pi Roam is named `p4` (`apps/p4`).
- The OpenCode desktop app on Rune exists only on the newer `dev`. The older checkout still has the Electron one.
- When you copy code, add its notice to `NOTICE.md` in the same commit.

## Where to look

| Question | Look at |
| --- | --- |
| How does a server run one process per unit of work, and restart it? | Pi Roam: `docs/base.md` ("Session workers and the runner"), `src/supervisor.ts`, `src/worker.ts` |
| How does a process hold terminals and hand them to a new owner? | OpenCode: `packages/process-daemon` (`README.md`, `SPEC.md`), and `packages/desktop/apps/desktop/src/workspace/servers/sidecar/pty_handoff.rs` |
| How do we hold a terminal's state and give it to a later client? | Kea v1: branch `kea-serve`, `crates/serve/src/` (`screen.rs`, `protocol.rs`, `pty.rs`) |
| How does a Rune app talk to several servers and reconnect? | OpenCode: `packages/desktop/crates/opencode-servers`, `crates/opencode-kit` |
| How does a plugin look, load, and reload? | Pi Roam: `docs/plugins.md`, `docs/writing-plugins.md`. OpenCode: `packages/desktop/crates/opencode-plugin-spec/docs/` |
| How do we show script views in Rune? | Rune: `crates/rune-psychoscript/README.md`, `examples/psychoscript-panel`. OpenCode: `packages/desktop/crates/opencode-plugin-runtime` |
| How do we draw code and diffs natively? | Code: OpenCode, `packages/desktop/crates/opencode-code-view`. The diff of a view: Rune's own, `crates/rune-kit-core/src/diff`, with its parser, rows, folds, and selection as they are. Adapt: the colours, the fonts, and the keys. Differ: `+` and `−` in the place of a coloured bar, no word compare, and no minimap |
| How does one go through what changed in an editor? | Adapt: the keys of diffview.nvim (`]c`) and codediff.nvim (`]f`), how mini.diff draws old lines, and that comments wait and go together, from Zed. Differ: no windows side by side, and each file is the real one, not a part of one long text |
| How does a large image zoom and move? | Rune: `ImageZoom` in `crates/rune-kit-core/src/image_zoom`, which Kea uses. OpenCode: `packages/desktop/crates/session-view/src/images/viewer.rs` |
| How do we draw a terminal in Rune? | Kea v1: `src/vt.rs`, `src/pane.rs`. OpenCode: `packages/desktop/crates/terminal` |
| How do we draw Neovim natively? | Kea v1: `src/nvim.rs`, `src/cells.rs`, `src/overlays.rs`, `src/editor.lua`, `src/chrome.lua` |
| How do agents drive the app, and learn how? | Kea v1: `src/commands.rs`, `src/control.rs`, `src/skill.rs`. Rex: `rex skill show`, its CLI and Server API docs |
| How do keys, sequences, and settings work? | Rex: Key Sequences, Key Modes, Configuration File. Kea v1: `src/hints.rs`, `src/settings.rs` |
| How do programs report status, and resume? | Rex docs: Program Status Protocol, Program Resume Protocol. Kea v1: `status.rs`, `resume.rs` in `crates/serve/src/` on `kea-serve` |
| How do dropped files reach a terminal on another machine? | Adapt, from Rex: `rex api describe com.superlogical.terminal.upload_begin`. The same way, but the bytes come over the one connection of Kea, and all files of a drop are said at once |
| How does Rex reach another machine, and forward ports? | Rex docs: the Server section |
| How does a desktop app on Rune look and feel right? | OpenCode: what we found, and what to do, is in [`research/opencode-desktop.md`](research/opencode-desktop.md) |
| How does Kea put its Worker into an account? | Adapt, from Cloudflare: `cf` (`https://developers.cloudflare.com/cf/`) does the login and the deploy, and its `cloudflare.config.ts` has the settings. Differ: our Worker is one file, so nothing builds it. `just worker` writes the Build Output with Cloudflare's own packages |
| How does one form hold the conversations of different agents? | Adapt, from T3 Code (`packages/contracts/src/orchestrationV2.ts`): one list of things that happened, with a kind for each. Differ: theirs is a store of its own that is fed live, with about 25 kinds. Ours is read from the agent's own file, so there is no second truth, and it has 8 |
| How are conversations saved on the disk? | Differ: T3 Code has them in a database that is fed live, and the agent's own files stay where they are. Here both are plain files, packed and never changed, so that other computers only copy them, and `gunzip` can read them without Kea |
| How does the file of Claude Code look? | Learn from txcript (`https://github.com/skillsynchq/txcript`, `docs/formats`), and copy nothing. Differ: it keeps a branch that was left, and Kea does not |
| How do we measure speed? | Kea v1: `src/timing.rs`, `mise run timing` |

## What we already chose to do differently

- **From Pi Roam:** our workers outlive the server, because a terminal cannot start again from a store. We leave out people, roles, sharing, and places inside places.
- **From OpenCode:** the owner of the terminals is not one connection. When it goes, the programs go on, with no time limit.
- **From Kea v1:** the server owns the layout, not Neovim. A project is not a folder. There is no Normal mode in terminals. The command line has no `ctl`.
- **From Rex:** the editor is native, and plugins can bring their own views.
- **From Pi Roam and OpenCode:** a plugin's background part runs in a process of its own, in a sandbox, on the server's machine.

Zed (GPL) is not in the table: we take ideas from it, and no code.
