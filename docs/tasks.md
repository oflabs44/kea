# Tasks

A task is a piece of work in a project. It knows the pane that **gave** it, the pane that **does** it, what it waits for, its result, and its **thread**: the notes, questions, and answers of all who work on it. All of it is a command, for you and for agents, and `kea task --help` lists them.

```text
kea task create - --done-when "bun test prices passes" < brief.md   # the first line is the title. Prints 28
kea tab new --name cart-api --task 28 -- claude 'Run "$KEA_BIN" task read, and do it'
kea task read                                     # in the new pane: its own task
kea task assign 28 7                              # to the agent that runs already in pane 7
kea task reply 28 "The server sends net prices"   # a note: it wakes nobody
kea task ask 28 "Round per line or per order?"    # a question, and go on. Prints 3410
kea task reply 3410 "Per order"                   # its answer
kea task block 28 "May I deploy?"                 # a question, and stop until its answer
kea task needs 28 27                              # goes on by itself when task 27 is completed
kea task wait 28 --at 9:00                        # or --in 30m, or --until '<command>'
kea task complete 28 - < result.md
kea task release 28                               # take it back, so that another one can do it
kea task follow 30                                # hear of a task that you neither gave nor do
kea tasks --mine                                  # those that my pane gave, does, or follows
```

The words are those of [Vercel's Board](https://vercel.com/docs/board), where Kea has the same thing. Those from before (`new`, `show`, `take`, `give`, `free`, `done`, and `wait --for`) go on to work, but no help shows them.

| State | What | Goes to |
| --- | --- | --- |
| `ready` | Nobody does it yet | `claimed`, by `claim`, `assign`, or `--task` of `split` and `tab new` |
| `claimed` | A pane does it | `blocked`, `waiting`, `completed`, or `ready` by `release` |
| `blocked` | It needs the answer to a question | `claimed`, by that answer or `unblock`, or `completed`, or `ready` by `release` |
| `waiting` | For another task (`needs`), a time, a command, or something else (`wait`) | The same |
| `completed` | With its result. The last 200 stay | |

`cancel` takes a task away that is not completed. Each other way is refused, and the refusal names the command that helps. **"Done when"** says how one sees that the task is done. It is a text, and Kea never runs it. The agent that does the task must give a result.

## The thread

- **The word says who is woken.** A note wakes nobody. A question, an answer, and the end wake all who follow, but not the one who wrote. `reply 28 "…" --wake` is a note that they must know now, such as a new goal.
- **The agent that does a task writes notes as it works,** so that the Board shows how it goes: its plan at the start, then one after each step or finding, and when the plan changes. Kea asks for it at the end of what `kea task read` says to that agent, and in the help of `claim` and `reply`. A tiny task needs none. It is only asked: Kea writes no note itself, and reminds nobody.
- **Who gave the task and who does it follow by themselves,** also on two computers. Any other agent runs `kea task follow`, and only those who follow, and you, can write.
- **The number tells an answer from a note:** `reply` takes the number of the task for a note, and that of the question for its answer. Who writes a note while a question to them is open hears that it is still open.
- **A question is for the agent that gave the task,** or, when that one asks, for the one that does it. Anybody who follows can answer one of `ask`. One of `block` has its answer only from who gave the task, or from you. `unblock` goes on without an answer, and closes the question. When no agent can hear a question, or you gave the task, you get a notification.
- **Each entry says who wrote it,** and keeps the name of the pane and which agent it was, also when that pane is closed or the entry goes to another computer. Only when that pane is in a local project, and the task is not, other computers get no name. A task keeps the same of who gave it and who does it. One of an agent approves nothing for you. "The person, or a program in no pane" is written only when no pane wrote it. Kea cannot tell which of the two it was, so that approves nothing either.
- **It goes to an agent as a [message](agents.md#agents-that-write-to-each-other),** at its prompt, and counts with the 60 of an hour between two panes. Of a text longer than 2,000 characters, only the start goes, with the command for the rest.
- **An open question of an agent** is a reason to be at its prompt, so nobody hears that it is silent.
- **`kea task read 28 --after 3410`** gives only what came later. A thread has 100 entries and 64 KiB at most, and one entry 16 KiB. Then the oldest notes fall out, and then the oldest questions with their answers, but never an open question. `task read` says how many are gone.
- **`kea send` stays,** for agents without a common task. Between who gives and who does an open task, it says that the thread is there, and copies nothing into it.
- **In a remote project (one in your Cloudflare account), the thread is on each of your computers.** Each entry has an ID in the account and is only added, so two computers can write at once: both entries stay, each once, and in the same order everywhere. What is written without a network goes later. **The Worker must know threads** (`kea cloud login` updates it). Until then, the entries wait here, and `ask` and `reply` say so. A task that is blocked says at least that, and `unblock` works. A computer with an older Kea shows no threads until it is updated.

## Who hears what

- **When the pane that gave a task is gone,** the orchestrator of the task's project has it from then on: its questions, blocks, and end, and the role "helper of". What still waited for that pane about the task goes there too, once. `task read` says it in "from". Without an orchestrator, you hear of it, until there is one. A card says what is asked in one short line, and the thread has the whole text.
- **The pane that gave a task hears of it,** in one line each: it is completed, it is blocked, its agent ended, nobody does it any more, or its agent is silent. It hears nothing of what it did itself, nor when a task waits for something else. When its own task waits for this one, the line that wakes it is the only one.
- **The giver can be a pane of another machine** (`kea task create --on …` from there). `task read` says which. It hears the same lines, as [messages between machines](agents.md#agents-on-two-machines): over a connection that it made to the machine of the task, else over SSH when it is in the settings here. Kea never dials a name that only the other machine said. A line that does not arrive waits with the task, also over a new start of the server, and goes when that machine connects again. **After 7 days it is given up,** and you get a notification; also when the pane or its agent is gone. A newer state of the task takes the place of a line that waits. As at home, the line goes to the agent that is in that pane then. It can come twice only when an answer was lost and the next try is 10 minutes later.
- **A silent agent** is at its prompt for 2 minutes, and its task still says `claimed`. First the agent itself is asked. After 2 more minutes, the pane that gave the task hears it. When the agent waits for the person, such as for a permission, that pane hears it at once after the first 2 minutes. An agent that asked that pane something with `kea task ask` or `kea send` waits for the answer, and nobody hears more.
- **Kea cannot see work in the background,** such as the helpers of an agent or a long command. Then "at its prompt" is no error, and the line says so. `kea task wait 28 'The tests'` keeps it quiet.
- **Once for each state of the task,** also over a new start of the server. A line that nobody read yet goes when the task has a new state. Those that wait for one agent come together, as one turn.
- **When no agent there can hear it, or the task is yours,** you get a notification. You get none for a silent agent, because its dot says it, and none for what you did yourself.
- **Two agents cannot wake each other for ever:** each line about a task needs a command of somebody or the end of an agent, or comes once for a state. Those that one pane causes for another count with its messages, 60 in an hour at most. After that, the person hears it.
- **`assign` needs an agent that Kea can write to,** as for [`kea send`](agents.md). Else it is refused, and the task stays as it was. It takes the number of the pane, because a name can change. `kea project show shop` has the numbers.
- **`release` takes a task back.** Its agent gets one line that it is not its task any more. What runs in the pane goes on. It hears the same when another pane gets the task, and when somebody cancels it, with the reason (`kea task cancel 28 "…"`).
- **Kea wakes the agent** when the other task is completed, the time has come, or the command of `--until` ends with 0. The task is `claimed` again, and its agent gets one line, in the way of [`kea send`](agents.md): its number and title, what happened, and `kea task read 28`. Both are one step on the disk, so it happens once. What the command printed is only in `kea task read`, its last 5 lines.
- **`--until` runs a command now and then,** first at once, then after a quarter of the time that the task has waited: 15 seconds at least, 10 minutes at most. `kea task block --help` has one for a merge, and `kea task wait --help` one for checks. It runs in your folder with the environment of your login shell, for 60 seconds at most, and 4 of them run at the same time. The command is saved, but no variable is.
- **After a day (`--limit`)** the agent hears once that it still waits, and Kea looks on: a merge can take a week. It hears it at once when the shell cannot find the command.
- **When no agent can hear it,** because its program ended or has no link to Kea, you get a notification.
- **The server of the pane that does it looks, and no other one.** After a new start or a sleep of the machine, it goes on. What came meanwhile counts then.
- **When the pane or its program ends,** also by a restart of the machine, the task stays and says "no agent". Then any pane can take it. While that program runs, only its own pane, the pane that gave the task, and the person can give it away. An agent that ended in a shell which goes on is such a case.
- **After a new start of the server,** all is as before.
- **In a remote project (one in your Cloudflare account), each task is on each of your computers** ([decision 19](decisions/19-local-or-in-cloudflare.md)), with the same number. For that, each number that a computer gives to a task or a message ends in a digit of its own, such as 830 and 840 on one and 831 on the other. A task from before its project went to the account can have another number there, and so can all tasks of an eleventh computer, which has no digit. `task list` shows a pane of another one as `mac:14`. When two computers change the same task, the first change counts: the other command is refused, or, when that computer was off, its agent hears that the task is not its own. A computer that is off or alone goes on, and the rest gets its changes when it is back. The giver hears its lines from its own server. The command of `task wait --until` and what it said stay on the computer where it runs.
- **`kea project archive`** leaves each task and its thread as they are, and cancels none. The panes of the project end, so its open tasks say "no agent". `task list` and the Board leave them out until the project is back, and `task list --project shop` still reads them. An agent of another project that does one of them hears that it can stop.
- **`kea project remove --delete-all-data`** deletes all tasks of the project with their threads, on each computer and in your account ([decision 22](decisions/22-archive-and-remove.md)). It is refused while one is open. With `--open end`, the open ones are cancelled, and its panes end. An agent of another project that does one of them hears it.
- **A task that another one waits for** cannot be cancelled, and two tasks cannot wait for each other.
- **Who may change a task:** the pane that gave it, the one that does it, and the person. This stops mistakes, and no program that wants to cheat: all of them run as your user. A program in no pane counts as the person, so also one that comes over `--on` (from a pane there unless you [limit that machine](agents.md#agents-on-two-machines)), and one that an agent starts with `setsid`. A command in the background (`nohup … &`) still counts as its pane. In a shell in a pane, you are that pane.
- **A window gets the tasks with the state,** without their long texts.

## The Board

**The Board is a page to read what the tasks do and did** (`tasks.show`: the leader and `T`, or "Board" at the bottom of the sidebar). What needs you, your orchestrator tells you, so nothing on the page asks for you. It opens with the project that you come from, whose name stands quiet behind "Board". A click on it opens a small list below it: "All projects" and each project with tasks, with a check at the one that shows. `tab` (`look-into`, or `tasks.turn`) shows all projects and machines, and back. A task that is on each of your computers has one row.

- **Now** has what works, then what waits, and then what is next. What waits or is next is quiet. **Finished** has the newest first. A title takes two lines at most, and below it stands one quiet fact: what the task waits for, or who does it or did it.
- **The words are for a person:** on the Board, Working is `claimed` in the commands, Waits is `blocked` or `waiting`, Next is `ready`, and Finished is `completed`.
- **The chosen task is beside the list,** on the same ground, with a thin line between them from the top to the bottom. It has two parts:
  - **What the task is:** its number and project above, its title, and one row with its state, who does it, on which computer, since when, and who gave it. When a pane is closed, its name stays. Of a task from before Kea kept that, it can be "an agent". Below stands the brief with "Done when". "Go to the pane" and all else that one can do stand at the top right.
  - **Its thread, as in a chat:** each note, question, and answer, the oldest first, and at last the result. Each has the icon of the agent that wrote it, as in the sidebar, the name, and the time of the clock, with 12 or 24 hours as your system has it. A line from edge to edge stands between two of them, and a stronger one, with the name of the day and how many entries it has in the middle, where a day begins. The entry under the mouse has a ground. "Question", "Answer", and "Result" stand beside the name, and a question without an answer says "No answer yet". What the task waits for is an entry too, at its time, when no question in the thread says it. The page only reads: one writes with `kea task reply`.
- **Each text is Markdown,** as on a page of Markdown, with headings, lists, code, tables, and links that open. A picture is only its words: nothing comes from the web. As in a chat, each line stays a line, and a line at the start after a list is no more a part of it. So agents write in Markdown: one sentence first, then a list, code in backticks.
- **Code has the colours of its language,** when the text names it after the three backticks, such as `rust`, `ts`, `svelte`, `php`, `sh`, or `diff`. Without a name it is plain.
- **A long brief shows its beginning.** "Show more" opens the rest, also with the right arrow key, and the left one folds it.
- **Enter goes to the pane,** and in a narrow window first to the whole task.
- **The magnifier** (`tasks.find`) finds a task by its title, its agent, or its state.
- **"…" has the rest,** and the panel has it too, so a key can have it: `task.free` takes the task back, so that it is next again, and `task.cancel` takes it away after a yes. Enter alone keeps it: `tab` or an arrow key goes to the other answer. When the machine of the task is not connected, a line in the place of the buttons says so.

## In the sidebar

A pane that does a task of another pane stands below that one, with a line to it. Below the orchestrator of a project come its helpers, and then [all the rest](design/README.md#rows-of-the-sidebar). With an orchestrator on each of two computers, each has its own helpers, and the rest of its own computer. Nobody sorts by hand.

- **The newest open task counts,** or else the newest one that is done. So an agent stays there after `done`, until its pane is closed. One that was done before Kea kept its pane does not count.
- **The order comes from the tasks, and who is the orchestrator from [its own command](agents.md#who-leads-the-work).** An agent can give a task without being the orchestrator of the project.
- **A task from the person** makes no connection, and in a circle the newest task makes none.
- **When the pane of the orchestrator is closed,** its agents stand by themselves again.
- **An agent in another project,** or one of a hidden orchestrator, stays where it is. Under the mouse, and to a screen reader, its row says "for" and the name.
- **A helper in the same tab** as its orchestrator says "beside" and the name of that one, in the place of the computer.
- **A hidden agent** has its row there too, and a click brings it back. It still counts in "2 hidden".
- **A task that waits for the person** gives its agent the orange dot, also when its program says that it is done. "Next waiting agent" goes there.
- **The keys** for the next tab and the next waiting agent follow the order that one sees.
