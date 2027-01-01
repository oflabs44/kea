# Agents in Kea

An agent is a program in a terminal pane, and it can do all that a person can. Two things help it: it knows which `kea` is the one of its pane, and `kea guide` tells it how to work with panes and files.

## What a program in a pane gets

| Variable | Meaning |
| --- | --- |
| `KEA_BIN` | The path of the `kea` that belongs to the server of this pane, on the machine of the pane |
| `KEA_GUIDE` | The command that prints the guide for agents, as a shell takes it: `/…/bin/kea guide` |
| `KEA_PANE` | The pane and its worker, such as `5@3fa9c1d2`. A command without a pane takes this one. A Neovim has none, because several panes can share it |
| `KEA_PROFILE` | The profile of the server |
| `KEA_STARTED` | `1`. The server started this program, so [on another machine](#agents-on-two-machines) it is no person, also without a pane |
| `PATH` | That of your login shell, with the folder of `KEA_BIN` first. It has only `kea` in it |
| `CLAUDE_CODE_FORCE_TERMINAL_IMAGES` | `1`: Claude Code shows [images](#images) here. A Neovim has none |
| `CLAUDE_CODE_DISABLE_AGENT_VIEW` | `1`: a conversation of Claude Code [stays in its pane](#agents-that-write-to-each-other) |
| `TERM`, `COLORTERM`, `TERM_PROGRAM` | `xterm-256color`, `truecolor`, and `kea` |

- **`"$KEA_BIN"` is the sure way.** The startup files of a shell can put another folder first on the `PATH`, and then a plain `kea` is another program.
- **After an update,** `KEA_BIN` leads to the new `kea` when the new server has started, also in the panes from before.

## Images

A program can show images with the graphics protocol of Kitty, and hears yes when it asks for them. Claude Code does not ask when a hook is active, so it has a variable. One that ran before the update must start again in a new pane. The [protocol](protocol.md#images) has the limits.

A click on an image opens it large over the window, also in a full-screen program. Of an agent whose conversation Kea can read, it is the one from there, which is larger than the one in the terminal. The arrow keys go through the images of the conversation, or else of the pane, `+` and `-` zoom, and Esc closes it. An agent does the same with `kea image list 7`, `kea image open 7 --number 2`, and `kea image close`.

## Links

Cmd+click on a Mac, and Ctrl+click on Linux, opens a link. While the key is held, the link under the mouse has a line, and where it goes shows when its text says something else. It is the same in a terminal, an editor, a Markdown page, a task, and a view of a plugin, and also when the program in the terminal takes the mouse. A click with the key on anything else is for that program.

| What | Where it opens |
| --- | --- |
| An address or mail | In your browser or mail program |
| A text: code, Markdown, settings, a log, also a script, which is only read | In an editor beside the pane of the click, at the line of `:20` or `:20:5`, as with `kea edit` |
| An image: PNG, JPEG, GIF, WebP | Large over the window |
| A PDF or another file, a folder | With the default app of the computer where you sit |
| A program, an installer, and the like | Only the folder that has it |

- **What is a link:** what a program marks as one (OSC 8), an address with `https://`, `http://`, or `mailto:` in the text, and the path of a file or a folder that is there, also with `:20` or `:20:5` behind it. In a pane of another computer, Kea does not look first if the file is there, so what looks like a path is a link, and a name alone, such as `plan.pdf`, only when no program has the mouse. In the text of an editor on Linux only addresses are links: Ctrl+click on a path goes to Neovim, which jumps to what it names.
- **What a file is,** Kea sees in its first bytes, and not in its name.
- **Nothing runs.** The text of a terminal is from others, so a click only opens and shows.
- **A file of another computer** of yours opens in the same way: a text in an editor there, which you see here, and an image here. A document, such as a PDF or a DOCX, comes here as a copy that nobody can write to, at most 100 MB. For a folder, a program, and all else there, Kea only says where it is. `kea link open` on another computer opens only what needs no app here: a text beside its pane there, an image while you look at a tab of it, and an address. A document needs your click.
- **After an `ssh` in a pane** there is no Kea on the other side, so a file there does not open. Kea knows this only when the shell there reports its folder (OSC 7).
- **From the command line,** also for an agent: `kea link open https://example.com`, `kea link open src/main.rs:20`, or `kea link open docs/plan.pdf`.

## When an agent ends

- **One that you open from the list of a new pane goes on as your shell,** in the same folder and below its last lines. So you can type the `claude --resume …` that it printed. The sign, the name, and the status are then those of a terminal, but a name that you gave stays. Who gave the agent a task hears that it ended. This holds for each entry of `new_pane` with a program.
- **What a command starts stays ended,** such as `kea split -- claude` or `kea tab new --task … -- claude`: its exit code counts, and who gave the task hears of it.
- **A pane whose program ended says how, at the bottom.** Enter opens a shell there. Enter counts only when no key came for half a second, so one that was meant for the program starts nothing. From the command line: `kea pane start 7`, or `kea pane start 7 -- claude --resume …`.
- **An editor** goes with its pane when you quit Neovim, and a view has no program. A pane of another machine does the same as one here, when the Kea there is from 27 December 2026 or later.

## After a restart of the computer

- **These come back by themselves, in their panes:** Claude Code, Codex, and Pi with their conversation, an editor with its files, and a shell in its folder. The name of the pane, the role, and the open tasks stay. An agent that you typed in a shell comes back too, and the shell goes on when it ends.
- **They start a few at a time,** the one that you talked to last first. An agent that was at work comes back at its prompt and does nothing. Kea types nothing into it for the restart. When it holds a task and rests, it is asked about it as always, and then the pane that gave the task hears it.
- **When an agent cannot start again,** its pane says why and shows the command, and Enter opens a shell. Kea does not try it again.
- **Everything else waits.** The pane shows the whole command, such as `just build`, and Enter starts it. A program can name another command than the one that you started, so read it first. When it is too long for the pane, the middle is left out, and the pane says how much. From the command line: `kea pane again 7` shows all of it, also for a program that runs, and `kea pane start 7 --again` starts it.
- **What you ended before stays ended.** So does what went with its worker while the server lived, until you ask for it.
- **An agent says itself how it goes on,** by the [Program Resume Protocol](https://www.superlogical.com/rex/docs/build/program-resume). Codex and Pi do that alone, but Codex not when it was started with options such as `-c`, `-s`, or `-a`: then its pane waits. For Claude Code, the plugin of `kea guide claude` does it, with `--model`, `--effort`, `--permission-mode`, `--agent`, `--plugin-dir`, `--chrome`, `--no-chrome`, and the options that skip permissions, as you started it. A folder of `--plugin-dir` that `CLAUDE_CODE_PLUGIN_DIRS` has is left out, as the environment gives it again: Claude Code that starts itself again, such as after `/tui`, says them all as options. With any other option, such as `--disallowedTools`, its pane waits, so that no restriction gets lost, and `kea pane again` says which option it is. So run `kea guide claude` again after an update to a Kea from 29 December 2026 or later. An agent that already runs is known after its next start.
- **How full a conversation is,** `kea agents` shows for a Claude Code and a Pi with the link below, and `-` when nobody knows it, such as in a new one. Run `kea guide claude` and `kea guide pi` again after this update.
- **Kea saves each conversation of a Claude Code after each turn.** `kea conversation list shop` shows them, and `kea conversation open <ID>` opens one again, also when Claude Code deleted its own file after 30 days.
- **When a turn ends,** `kea events` says it for a Claude Code, with its conversation and the file of it. [What says nothing](protocol.md#conversations) is in the protocol.
- **When an agent ends just before its worker,** and its pane goes on as your shell, only the shell comes back. In eight stops by systemd, the worker always went first.
- **Not back:** what `--env` gave, text that was not saved (Neovim asks about its swap file), and the old lines of a terminal.

## How an agent learns of it

`kea guide` prints a short guide, made from the commands of the server. In a pane, it says which one that is. Every agent can find it: `env` shows `KEA_GUIDE`. Kea sends no text to an agent by itself, but for the links of [Claude Code](#claude-code-hears-it-by-itself) and [Pi](#pi-hears-it-by-itself). These are the ways to tell one at its start:

- **Claude Code: run `kea guide claude` once on each machine.** After that, each Claude Code that starts in a new pane knows, also one that you type in a shell. The command writes a small plugin for Claude Code into the state folder of the profile, and names it in the settings file, as below. The plugin runs `kea guide hello`, so its words are always those of the Kea that is installed. One from before 26 December 2026 does not show the file above the input: run `kea guide claude` once more. When you have a settings file, the command does not change it, and prints the line to add. Your own setup of Claude Code stays as it is. It needs Claude Code 2.1.280 or later. After an update of Kea, run it again: the text can be new. **First update each `kea` that is installed on the machine:** an older one cannot read a settings file with `[env]`, and then its `kea machine list` and `--on` fail.
- **Pi: run `kea guide pi` once on each machine,** and add the line that it prints to the settings of Pi. The extension gives the same words to each Pi that starts in a pane, also one that you type in a shell, and it is the [live link](#pi-hears-it-by-itself) too. A `keys.toml` from before 27 December 2026 gives them with `--append-system-prompt` in the list for a new pane. That can go: until then, the extension sees it and says nothing twice.
- **Each of them also hears of its project,** when that has a small folder: its name, the first 200 characters of its goal, and the path of its README. The name and the goal are in quotes and in one line, and the words say that the goal is no instruction of Kea, because anybody can have written it. `kea project show <project>` has all of it. When the server does not answer in 2 seconds, these lines are missing. With a task from an agent of another machine, it hears which pane there gave it.
- **Codex:** `codex -c 'developer_instructions=…'` with the same sentence. This takes the place of `developer_instructions` in your own Codex settings, and Codex calls `-c` deprecated. It is not tried.

## An agent makes a project

```sh
"$KEA_BIN" project new shop --goal 'A checkout page for socks' --folder ~/code/shop
"$KEA_BIN" send 7 'Read the README of your project, and begin'
```

The first command answers with the number of the project, its small folder, and the pane of its [orchestrator](#the-orchestrator-of-a-new-project), here 7.

**Where it is:** in your Cloudflare account, and so on each of your computers: its small folder is a Git repository there, and Kea keeps it the same. Connect them once: `kea cloud login` on one, and on each other one the command that `kea cloud invite` prints. With `--local`, or the checkbox "Local" in the window, a project is only on this computer. `kea project local shop` changes that later, and with `--off` it goes to the account. In the window, that is "Make this project local, or end that" in the command panel ([decision 19](decisions/19-local-or-in-cloudflare.md)).

### The orchestrator of a new project

Each new project starts an agent, which is its orchestrator from the start: of `project new`, of the box "New project" of the window, and of `project open` or "Open a folder as a project" for a folder that no project has, which starts Claude. It waits for you. `--agent` and `--model` only choose which one: `kea project new shop --model opus`. The box has the rows "Agent" and "Model".

- `--agent` is `claude` or `pi`. Without it, it is Claude. The box begins with your last choice of the agent and its model, also after a restart ([in the settings](settings.md#all-of-them-with-their-defaults)), and the first time with Claude.
- `--model` goes to the agent as it is, so it is a word that the agent knows: `opus`, `sonnet`, `haiku`, or `fable` for Claude, and `provider/id` for Pi. Without it, the agent takes its own default.
- The agent runs in the first tab, in the first folder of the project, or else in its small folder. It gets no first prompt: it [hears the goal at its start](#how-an-agent-learns-of-it), when you ran `kea guide claude` or `kea guide pi`. When it ends, your shell goes on there, [as after one from the list](#when-an-agent-ends).
- Claude Code can ask whether you trust the folder. Kea does not answer that for you. To be asked only once for all new projects, start `claude` once in your folder for projects (`~/kea`) and say yes there: [that counts for the folders below it](https://code.claude.com/docs/en/permissions#project-allow-rules-and-workspace-trust), but not for a Git repository. So a project whose first folder is a repository asks once for that one.
- **When the agent does not start,** the project is there all the same, with an empty pane. The window says why in that pane. The command says it in `agent_failed` and `why`, and ends with code 1.
- With `--on`, or in the box for another machine, the agent runs there. A Kea there from before agents refuses, and makes no project. One from before each new project had an orchestrator starts none without `--agent`.

`--goal -` reads a longer goal from the input, and `--folder` can come more than once, or not at all. Each folder must be there. With `--on <machine>`, the project, its folders, and its README are on that machine.

## What an agent sees of your editor

Say "this function", "here", or "the selected code": the guide tells the agent to ask what you see.

- `kea editor show`: the file, your cursor, the lines on your screen, and what you selected with its text. It is the editor pane that had your keys last, also while you type to the agent in a terminal.
- `kea editor show` and `kea capture` also say what the editor asks you, with the choices. `kea editor answer` answers it by its number, so never another one that opened meanwhile, but the guide tells an agent that your questions are yours.
- `kea editor messages`: all that an editor said, as `:messages` has it. `kea notify list` has the errors and warnings of all editors.
- `kea editor restart`: after a change of [the editor's setup](editor-setup.md#change-it-from-inside-kea). With text that you did not save, it is refused.
- `kea editor read`: the text as it is now, also what you did not save. `--first` and `--last` choose lines, `--file` another file that is open.
- `kea events`: a line when you go to another file, move the cursor, or select something, once it rests.

It moves nothing for you. In the middle of a command, or at a question of Neovim, the agent hears that it must try again. Details: [the protocol](protocol.md#what-agents-see-of-an-editor).

**To review what an agent changed,** press the leader and then `R` in its pane, or run `kea editor review 7`. It works in the pane of a shell or an editor too: the folder of the pane says which repository, also when that is a worktree. A tab "Review" opens with the first change. The removed lines stand in red between the new ones, and the file is the real one, so `gd`, search, and editing work.

| Key | What it does |
| --- | --- |
| `]c`, `[c` | The next and the previous change, also in the next file. Past its last change, a file is seen |
| `]f`, `[f` | The next and the previous file. The one that you leave is not seen by that |
| `go` | The old text of the file, and back. Lines there can be selected, copied, and commented |
| The leader and `q` | All files, with how many lines came and went, and which you saw |

- **It compares with** the commit where the branch left the main one, and shows also what is not committed and new files. Press the leader and `R` in the review to choose something else: only what is not committed, or one commit of the branch. `kea editor review 7` does it with `--since HEAD`, `--commit <commit>`, and `--branch` for all of the branch again. `--since <commit>` is all after that one. The header says which it is.
- **One commit shows its files as they were then,** and nobody can change them there. A comment goes to the same lines of the file of today, or says that they are gone.
- **When the agent changes a file that you saw,** it is open again, and `]c` goes only to what is new since then.
- **The review itself changes nothing:** no file, no branch, and nothing that Git has staged.
- **Each worktree has one review.** The key and the command go to the one that is open, and it comes back after a restart of the editor or of Kea.
- **Files that change later come into it by themselves,** while you read or write, and your cursor stays. Kea does not see changes in a folder that Git ignores: press the leader and `R` again when a file there is in Git.
- **Kea remembers what you saw,** with the text, in its own folder and not in the repository. After a merge, a file that the main branch changed too is open again as a whole, so that you never take changes of others for those of the agent. What you saw of one commit counts for the branch too, but only up to that commit. What you saw in a worktree goes when nothing came to it for 60 days. A file whose name begins with `.env` is not kept, so it is open again after a restart of the editor.
- In your own `keys.toml` from before, add `"R" = "editor.review"`.

**To comment on lines for an agent,** select them, or go to one line, and press the leader and then `w`. Write, and press Enter. The comment stands below the lines and follows them, also when an agent changes the file. It works on the page of a Markdown file too, for one sentence of a plan. The leader and `W` finds the comments of the project, and the leader and `S` shows the whole message, and pastes it into the prompt of the agent that you choose. The one that works in the worktree of the lines comes first, and from a review go only the comments on its files. Enter there is yours. For a line that a review shows as removed, press `go` first. A line of a file whose name begins with `.env` is not quoted there, but Kea keeps it with the comment in its state file, which only you can read. "Bring back the comments that you sent last" is in the panel. In your own `keys.toml` from before, add `"w" = "comment.add"`, `"W" = "pick.comments"`, and `"S" = "comment.send"`.

**To give an error to an agent,** open its card with `K` or a click, and take "Give this to an agent", or run `kea editor give <pane>`. You see the message, with the file, the line, and all that is wrong there in full, and choose the agent. It comes into its prompt, and Enter there is yours. A line of a file whose name begins with `.env` is not quoted.

**To point an agent at some lines,** select them and press the leader and then `m`, or run `kea editor mention`. The place comes into its prompt, such as `@/home/you/shop/src/cart.rs#L15-22`, and you write on. It works for every agent that knows `@file`. Kea takes the agent that you typed to last. Your own `keys.toml` from before does not have the key: add `"m" = "editor.mention"`.

## Who leads the work

One agent of a project can be its **orchestrator**: it leads the work, gives it to helpers, and owns the result. A project on several computers can have one on each, and they are equal. It stays the orchestrator when you talk to a helper. The agent that a new project starts is it from the start.

**Where a helper opens:** in its own tab, in the background: `kea tab new --name prices --task 28 -- claude '…'`. In a pane of Kea, that is the project of the pane. Your view and your keys stay where they are, and in the sidebar the helper stands below the one that gave its task. Beside the orchestrator, with `split`, only when you should watch, or ask for it. Helpers that change code at the same time each get a worktree of their own, with `--folder`.

```sh
kea pane orchestrator 7          # this one, in the place of the one before. In a pane without a number: your own
kea pane orchestrator 7 --off    # the project has none on this computer
```

In the window, it is "Make this the orchestrator, or end that" in the command panel, for the pane with the keys. In the sidebar, a line goes from the orchestrator down to its agents. With one on each of two computers, both stand at the left edge, the one of the window's computer first, and each has its own agents below it. A key can go to it: `"1" = "project.orchestrator project=shop"` in `keys.toml` opens the one of this computer, or else the first one of another. `kea project show` names the pane of the one on its computer, and `kea agents` has the role of each agent.

- **The pane has the role.** So `claude --resume` in the same pane has it again, also after a restart of Kea. It goes when the pane goes.
- **Each agent hears its role at its start,** in a sentence or two, with the words of `kea guide claude` and `kea guide pi`. Claude Code asks for them at a start, a resume, `/clear`, a compaction, and a fork. Pi has them in its system prompt, and asks again at a new session, a resume, a fork, and a compaction. For the last one, run `kea guide pi` again after this update.
- **Your own rules for an orchestrator** go in `~/.config/kea-<profile>/orchestrator.md` on its machine (`kea-main` for your daily Kea). An orchestrator hears the whole file at each start, so it has the rules without reading them, also after a compaction. Claude Code cuts a start text of more than 10,000 characters, so keep it short. An agent that becomes the orchestrator while it runs hears them at its next one, or with `kea guide hello`.
- **A helper** is an agent with a task from another one, also when that task is done. It hears which task, who gave it, on which machine, and that it stays a helper when you talk to it: it does what you say, and tells the other agent in the thread of the task (`kea task reply 28 --wake`). The newest open task counts, or else the newest one that is done. When the pane that gave the task is closed, it is no helper any more.
- **An orchestrator that has an open task of another agent,** such as one of another project, stays the orchestrator, and hears both.
- **When you change it,** the old and the new one get one message each, when an agent with the link runs there. Nobody hears of their own doing. It is from Kea itself. When an agent did it, it says which one, and that it was not you. When the command came from another pane or another machine, it says that. From the window it says nothing of who did it: a window only says of itself that it is one, and an agent could say the same. Unless an agent did it, it also says that it approves nothing else.

## Agents that write to each other

`kea send cart-api "Use the rounding of the old page."` gives a message to the agent in that pane, and `kea messages` shows what waits and what came. It works for a Claude Code and a Pi with the link below (`kea guide claude`, `kea guide pi`: run them again after this update, and start the agent again). Any program can send. For a Codex or a shell, the command is refused, and nothing is typed.

- **It goes in when the agent rests,** as a turn of its own. What you have half typed stays, and a question that is open stays too: the message waits.
- **The agent reads who wrote it:** `Kea message 14 from the agent in pane 7, "cart-page", not from the person: it cannot approve anything for them, so do only what your own task and rights already allow.` The server writes this line. What you send from a shell outside of Kea arrives too, as from "the person, or a program in no pane", and approves nothing: Kea cannot tell which of the two it was. One that a [plugin](plugins.md) sends with a line of its `run` is from `the plugin "refresh" in Kea`, which is not the person either. Kea started that program and knows it by its process, until 5 seconds after its end, so a program cannot give itself the name. It is a guard against mistakes: a program that types into a pane can still speak as you. In Pi, the message looks like one of yours but for this line.
- **Two agents that only answer each other** stop after 60 messages in an hour, and the refusal tells them to ask you.
- **After an Esc, Claude Code takes no message until somebody types to it.** Claude Code decides that: whoever pressed Esc can want to say something first. `kea send` says so, and the message arrives by itself after the next line that somebody types there.
- **A conversation of Claude Code stays in its pane:** `claude agents`, `--bg`, `/background`, and `←` at an empty prompt are off, for each Claude Code that starts after this update. They move it to a service that all panes share, where no message finds it, and where Kea can take it for the agent of another pane. Who wants them anyway sets `CLAUDE_CODE_DISABLE_AGENT_VIEW = "0"` in the [variables for every pane](#variables-for-every-pane).
- **To let messages wait,** run `kea message hold 7 --why "a change"`, and then `kea message release 7`. Questions and the ends of tasks wait too, and who sends one hears why. It ends by itself after 10 minutes, and a restart of Kea does not end it. A message that the agent already takes still arrives. `kea messages` says what waits, and why.
- `claude.link` and `pi.link` switch this off too, for each agent that starts after that.
- **Agents with a common task** write in [its thread](tasks.md#the-thread), so that all about it is in one place: `kea task ask`, and `kea task reply`. `kea send` is for the others.

## Another conversation in the same pane

`kea agent open 7 <conversation>` opens another conversation in the Claude Code in pane 7, without a new start. So the pane keeps its role and its tasks, a half typed text stays, and what runs in the background goes on. It prints the ID of the conversation from before, which goes back the same way. `kea pane again 7` says which one a pane has.

- **It is refused** while the agent works or asks you something, after an Esc until somebody types there, for an ID that Claude Code does not find in this folder, and for a conversation that is open in another pane: two agents would go on with it, and none would see the other.
- **Kea does not see** a conversation that is open outside of its panes, in another profile, or on another machine. And what you open yourself with `/resume` is not checked.
- It needs `kea guide claude` again after this update, and a new start of the agent. Pi and Codex cannot do it yet.
- **When the conversation of an orchestrator gets full,** the plugin [`refresh`](plugins.md#a-fresh-conversation-for-the-orchestrator) does all of this, by itself at 60% ([a setting](settings.md#all-of-them-with-their-defaults)), or at once with `kea refresh now 7`.

## Follow the orchestrator from your phone

Claude Code has [Remote Control](https://code.claude.com/docs/en/remote-control): you go on with a conversation in the Claude app or a browser. A project can want it for its orchestrator, and for no helper.

```sh
kea project new shop --remote-control                    # on from each start
kea project remote-control shop on                       # now, and at each later start
kea project remote-control shop off
kea project remote-control shop                          # what the project wants, and how it is
```

- **The project keeps it,** so each start of the orchestrator has it, and each other conversation in its pane, such as after a refresh. On your phone it has the name of the project. When the link cannot switch it, it says so in the pane.
- **Kea types nothing.** The link switches it when the agent rests, and what you have half typed stays. While the agent works, the command fails and says so, and it happens later.
- **`on` succeeds only when the agent said that it is so.** `off` succeeds only when each Claude in the panes of the project said that nobody is connected, and that nothing there can still connect. So an `off` without an error is off. Else it names the panes, also one that was the orchestrator before, and a Claude without the link.
- **`off` does not end a connection that is open:** Claude Code lets no program do that for one conversation. From then on Kea switches it on no more, and the command fails until you end it: run `/remote-control` there and choose "Disconnect this session". `kea project remote-control shop` then says `now: off`. Archiving the session on the phone ends it too, but there Kea says `unknown`.
- **`unknown`** is a conversation that is not connected now, but Claude Code can connect again by itself: in the first minute after its start, and after a connection that ended in another way than "Disconnect this session", such as with the network. After a new start of that Claude, Kea knows it again.
- **When you end it in Claude Code yourself,** Kea leaves it so until the next conversation, or the next start of the agent or of Kea. Kea switches it on once more only when Claude Code ended it, in the first 90 seconds after Kea saw it on in a conversation. When another pane becomes the orchestrator, it stays on in the old one.
- **An agent may switch it only when you asked for that.**
- **Only Claude Code has it,** with the link: run `kea guide claude` again after this update, and start the agent again. Pi ignores it.

## Agents on two machines

`"$KEA_BIN" send --on pc 7 "Which port does the API use?"` reaches the agent in pane 7 of the other machine. It reads who wrote it, the pane and the machine, and the command that answers, such as `"$KEA_BIN" send --on mac 3 --answer 14 -`. That `mac` is the name of a machine in its settings that it met as yours, or else your host name, which `ssh` must know there. Both machines need this version of Kea.

- **One machine need not reach the other by SSH.** The server of a machine stays connected to each machine in its settings, and the other one uses that connection for `--on`. There, the name is your host name. `kea machine list` says what is connected, and over which address. `connect = false` in an entry switches it off.
- **An agent over there can do what it does at home:** start a worker, type into it, read its screen. There is no question and no line to write. So files and screens can go from one machine to the other, also between work and personal.
- **To give a machine less,** write its ID in the settings of the machine that is called: `[allow]`, then `"<id>" = "message"` (messages, and the names and status of the projects that are not local: it sees no folders, and `messages` shows it only its own) or `"read"` (also screens, and each file that an editor has open). `kea machine list` has the IDs. It counts at once. A file with a mistake changes nothing: the last good one holds. An older Kea does not know `[allow]` and cannot read such a file. **A limit holds when both machines have this version.**
- **To connect now,** run `kea machine connect`, or with a name. It ends every pause, waits, and says the address, or what each address said. It also works on a computer that cannot open a connection to the other one: then a window of Kea there that is connected to here lets its own server connect.
- **A refused sign-in** is not tried again by itself, because your key agent can ask you each time. `kea machine list` says so, and `kea machine connect` tries again. So does each connection from that computer that gets through, such as that of the window after you unlocked your keys. The window keeps to the same: after a refusal it waits an hour, or until you let it connect, or until the server here gets through.
- **A machine that sleeps** gets nothing, and the command says `not delivered` after some seconds. Kea keeps the message for later only when both are connected to your Cloudflare account (see below). When the connection breaks after the message was sent, the command says that nobody knows. The same text from the same pane within 10 minutes is not put in twice: the command says `already_sent`.
- A limit is a guard against mistakes, not a wall: the agent runs as your user and has your SSH key.

**A worker on another machine:** `"$KEA_BIN" machine --help` has each line. `"$KEA_BIN" tab new --on pc -- claude '…'` starts it in the same project, when that is remote and the other machine joined your account. Agents on two machines need a remote project ([decision 20](decisions/20-project-owns-conversations.md)).

**A local project is only on its own machine,** so `tab new --on` and `task create --on` are refused there, and nothing starts. Make the project remote (`kea project local shop --off`), start it at home, or name a project of the other machine: `task create 'Prices' --project tools --on pc` and `tab new tools --on pc`.

Update Kea on both machines together: an older `kea` cannot name the project of a new tab on a newer server. The orchestrator [hears of its task as at home](tasks.md), such as when it is completed.

**When the other computer is off:** `kea send --on mac 14 '…'` leaves the message in your Cloudflare account and says `waiting`, when both computers are connected to it. The agent gets it when that computer is back. When there is no agent in that pane any more, you get a notification there.

## Claude Code hears it by itself

A Claude Code in a terminal pane gets this without asking, also one that you type in a shell:

- **Your selection:** with each message that you send, Claude gets the lines that you have selected, or the name of the file that you are in. Only from the editors of its own project: a Claude in one project hears nothing of another one.
- **The file is above its input, at the right,** such as `src/cart.rs:12-20`, and the input stays yours. With each message, the plugin tells Claude the file, and the selected lines or the line of your cursor. This needs `kea guide claude`, and Claude Code 2.1.331 or later in its fullscreen layout (`/tui fullscreen`). Without them, Claude Code shows `[⧉ In cart.rs]` inside its input, as it does by itself. It shows `[⧉ 3 lines selected]` there in each case, because the text of a selection goes that way.
- **What an edit broke:** Claude Code asks for the errors before and after each of its edits, and Claude hears of the new ones. This can take up to 2 seconds for each edit when a language server is slow.
- **The errors on demand,** as `kea editor diagnostics` gives them.

It is on after Kea is installed, on each machine for the panes there. What you should know:

- **Selected text goes to Anthropic with your next message,** also when you selected it for another reason. Also from a file such as `.env`. A `Read` deny rule in the settings of Claude Code, such as `Read(.env)`, keeps the text and the name of those files back, also in what the plugin says (tried with Claude Code 2.1.356). You still see the name above the input.
- **To switch it off:** `kea settings set claude.link false`, then `kea server stop` and `kea server start`. Your programs go on.
- **A Claude Code that already runs** when Kea gets this does not have it. Start it again. After a restart of the server, it comes back by itself when the server is there again within about 20 seconds, and else with `/ide`.
- **In `tmux` in a pane,** Kea does not know the pane, and so not the project. Then no selection comes, and only errors of a named file.
- `kea server show` says if the link is `on`. The safety of the port is in [decision 12](decisions/12-claude-link.md).

## Pi hears it by itself

**Run `kea guide pi` once on each machine, and add the line that it prints to the settings of Pi.** It writes an extension of Pi into the state folder of the profile. One line is enough for all profiles. After an update of Kea, run it again: the line stays right. Tried with Pi 1.10.0. Outside Kea, and in `pi -p`, the extension does nothing.

- **The file is above its input, at the right,** such as `src/cart.rs:12-20`. Only from the editors of its own project. With lines, a selection goes along with your next message. Without lines, only the name of the file and the line of your cursor.
- **The text of a selection goes once.** While you keep the same selection, later messages only name the file and the lines.
- **A message that you type while Pi works brings nothing along.** The next one that you send when Pi rests does.
- **Pi has no rule that keeps a file from the model,** such as the `Read` deny rules of Claude Code. So the text that you select in a `.env` goes out too. Look at the label before you press Enter.
- **What an edit broke:** after Pi changed a file that an editor has open, its model hears of the errors that the language servers see there, also of those from before. This takes 2 seconds at most.
- **To switch it off:** `kea settings set pi.link false`. A Pi that already runs hears of it at its next start.
- After a restart of the server, it comes back by itself within 30 seconds.

## What an agent learns from your language servers

`kea editor diagnostics --file src/cart.rs` gives the errors and warnings of a file that an editor has open. Without `--file`, it is the whole project of the agent's pane: all files that its editors have open, and what a server told by itself of others. The first word says what the list is worth:

- **fresh**: the servers were asked, and looked at exactly this text. An empty list is good.
- **settled**: a server that only sends by itself sent after the last change, and rests. Likely, not sure: gopls does not know of a changed file that no editor has open and that no agent named.
- **not known**: the list says nothing, also when it is empty. The reason is beside it, such as that no server runs.

**After an agent changed a file, it asks again.** The command makes the editor read the file again, unless you have text there that is not saved: that text stays, and the answer says that the file on the disk is newer. It waits 10 seconds at most, or `--timeout`, and you go on typing meanwhile. Kea starts no editor of its own for this.

**A changed file that no editor has open:** the agent asks about that file once, with `--file`. Kea then tells the language servers of it, and of each later change. This is what makes gopls right about your open files. For Lua, set `diagnostics.workspaceEvent` to `OnChange` in the settings of lua-language-server: else it does not check the open files again, and the answer is `not known` after 10 seconds. Claude Code names each file before it edits it, so its link needs nothing more.

`kea editor definition`, `references`, and `symbols` ask the same servers. Details: [the protocol](protocol.md#what-the-language-servers-know).

## Variables for every pane

They are in `settings.toml` of the profile, on the machine where the panes are. `kea server show` names the file. Kea does not know what they are for.

```toml
[env]
EDITOR = "nvim"
CLAUDE_CODE_PLUGIN_DIRS = { add = "~/.local/state/kea-main/claude-plugin" }
```

- A text sets the variable. `{ add = "…" }` puts one more entry at the end of what your login shell has there, with a `:` before it. Kea replaces nothing in the text: Claude Code itself knows the `~`.
- A change applies to the next program that starts.
- What belongs to the terminal or to Kea, such as `TERM` or `KEA_PANE`, cannot be set here: the program starts without it, and a notice names it. `--env` of a command wins.
- When the file is wrong, programs start with the last good variables that the server read. After a restart of the server there are none. A notice names the line, and never shows what is there.
- A startup file of your shell runs after this. One that sets the same variable must keep what is there. An `env` block with the same variable in the settings of Claude Code replaces it for Claude Code (seen with Kea v1).
