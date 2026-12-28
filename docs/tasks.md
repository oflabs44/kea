# Tasks

A task is a piece of work in a project. It knows the pane that **gave** it, the pane that **does** it, why it waits, and its report. All of it is a command, for you and for agents, and `kea task --help` lists them.

```text
kea task new "Prices with tax come from the server" --about - < about.md    # prints 28
kea tab new --name cart-api --task 28 -- claude 'Run "$KEA_BIN" task show, and do it'
kea task show                                     # in the new pane: its own task
kea task give 28 7                                # to the agent that runs already in pane 7
kea task wait 28 --for person --title "Merge pull request 88"
kea task take 28                                  # and it goes on
kea task wait 28 --for 27                         # goes on by itself when task 27 is done
kea task wait 28 --at 9:00                        # or --in 30m, or --until '<command>'
kea task done 28 --report - < report.md
kea task free 28                                  # take it back, so that another one can do it
kea task show 28                                  # what to do, and the report
kea task list --mine                              # those that my pane gave or does
```

| State | What | Goes to |
| --- | --- | --- |
| `next` | Nobody does it yet | `working`, by `take`, `give`, or `--task` of `split` and `tab new` |
| `working` | A pane does it | `waits`, `done`, or `next` by `free` |
| `waits` | For the `person`, for something `outside`, or for another task by its number | `working`, by `take`, or `done`, or `next` by `free` |
| `done` | With its report. The last 200 stay | |

`cancel` takes a task away that is not done. Each other way is refused, and the refusal names the command that helps.

- **The pane that gave a task hears of it,** in one line each: it is done, it waits for the person, its agent ended, nobody does it any more, or its agent is silent. It hears nothing of what it did itself, nor when a task waits for something else. When its own task waits for this one, the line that wakes it is the only one.
- **The giver can be a pane of another machine** (`kea task new --on …` from there). `task show` says which. It hears the same lines, as [messages between machines](agents.md#agents-on-two-machines): over a connection that it made to the machine of the task, else over SSH when it is in the settings here. Kea never dials a name that only the other machine said. A line that does not arrive waits with the task, also over a new start of the server, and goes when that machine connects again. **After 7 days it is given up,** and you get a notification; also when the pane or its agent is gone. A newer state of the task takes the place of a line that waits. As at home, the line goes to the agent that is in that pane then. It can come twice only when an answer was lost and the next try is 10 minutes later.
- **A silent agent** is at its prompt for 2 minutes, and its task still says `working`. First the agent itself is asked. After 2 more minutes, the pane that gave the task hears it. When the agent waits for the person, such as for a permission, that pane hears it at once after the first 2 minutes. An agent that asked that pane something with `kea send` waits for the answer, and nobody hears more.
- **Kea cannot see work in the background,** such as the helpers of an agent or a long command. Then "at its prompt" is no error, and the line says so. `kea task wait 28 --for outside --title 'The tests'` keeps it quiet.
- **Once for each state of the task,** also over a new start of the server. A line that nobody read yet goes when the task has a new state. Those that wait for one agent come together, as one turn.
- **When no agent there can hear it, or the task is yours,** you get a notification. You get none for a silent agent, because its dot says it, and none for what you did yourself.
- **Two agents cannot wake each other for ever:** each line about a task needs a command of somebody or the end of an agent, or comes once for a state. Those that one pane causes for another count with its messages, 60 in an hour at most. After that, the person hears it.
- **`give` needs an agent that Kea can write to,** as for [`kea send`](agents.md). Else it is refused, and the task stays as it was. It takes the number of the pane, because a name can change. `kea project show shop` has the numbers.
- **`free` takes a task back.** Its agent gets one line that it is not its task any more. What runs in the pane goes on. It hears the same when another pane gets the task, and when somebody cancels it.
- **Kea wakes the agent** when the other task is done, the time has come, or the command of `--until` ends with 0. The task is `working` again, and its agent gets one line, in the way of [`kea send`](agents.md): its number and title, what happened, and `kea task show 28`. Both are one step on the disk, so it happens once. What the command printed is only in `kea task show`, its last 5 lines.
- **`--until` runs a command now and then,** first at once, then after a quarter of the time that the task has waited: 15 seconds at least, 10 minutes at most. `kea task wait --help` has one for a merge and one for checks. It runs in your folder with the environment of your login shell, for 60 seconds at most, and 4 of them run at the same time. The command is saved, but no variable is.
- **After a day (`--limit`)** the agent hears once that it still waits, and Kea looks on: a merge can take a week. It hears it at once when the shell cannot find the command.
- **When no agent can hear it,** because its program ended or has no link to Kea, you get a notification.
- **The server of the pane that does it looks, and no other one.** After a new start or a sleep of the machine, it goes on. What came meanwhile counts then.
- **When the pane or its program ends,** also by a restart of the machine, the task stays and says "no agent". Then any pane can take it. While that program runs, only its own pane, the pane that gave the task, and the person can give it away. An agent that ended in a shell which goes on is such a case.
- **After a new start of the server,** all is as before.
- **In a project that is not local, each task is on each of your computers** ([decision 19](decisions/19-local-or-in-cloudflare.md)), with the same number. For that, each number that a computer gives to a task or a message ends in a digit of its own, such as 830 and 840 on one and 831 on the other. A task from before its project went to the account can have another number there, and so can all tasks of an eleventh computer, which has no digit. `task list` shows a pane of another one as `mac:14`. When two computers change the same task, the first change counts: the other command is refused, or, when that computer was off, its agent hears that the task is not its own. A computer that is off or alone goes on, and the rest gets its changes when it is back. The giver hears its lines from its own server. The command of `task wait --until` and what it said stay on the computer where it runs.
- **`kea project remove`** is refused while a task of the project is open. Those that are done go with it. With `--open end`, the open ones are cancelled, and its panes end. An agent of another project that does one of them hears it.
- **A task that another one waits for** cannot be cancelled, and two tasks cannot wait for each other.
- **Who may change a task:** the pane that gave it, the one that does it, and the person. This stops mistakes, and no program that wants to cheat: all of them run under your account. A program in no pane counts as the person, so also one that comes over `--on` (from a pane there unless you [limit that machine](agents.md#agents-on-two-machines)), and one that an agent starts with `setsid`. A command in the background (`nohup … &`) still counts as its pane. In a shell in a pane, you are that pane.
- **A window gets the tasks with the state,** without their long texts.

## The Board

**The Board is a page to read what the tasks do and did** (`tasks.show`: the leader and `T`, or "Board" at the bottom of the sidebar). What needs you, your orchestrator tells you, so nothing on the page asks for you. It opens with the project that you come from. `tab` (`look-into`, or `tasks.turn`) shows all projects and machines, and back. A task that is on each of your computers has one row.

- **Now** has what works, then what waits, and then what is next. What waits or is next is quiet. **Finished** has the newest first.
- **The words are for a person:** Working, Waits, Next, and Finished on the Board are `working`, `waits`, `next`, and `done` in the commands.
- **A finished task shows its result,** and "How it went" below it opens what there was to do, also with the right arrow key. The left one folds it.
- **Enter goes to the pane,** and in a narrow window first to the whole task.
- **The magnifier** (`tasks.find`) finds a task by its title, its agent, or its state.
- **"…" has the rest,** and the panel has it too, so a key can have it: `task.free` takes the task back, so that it is next again, and `task.cancel` takes it away after a yes. Enter alone keeps it: `tab` or an arrow key goes to the other answer. When the machine of the task is not connected, a line in the place of the buttons says so.

## In the sidebar

A pane that does a task of another pane stands below that one, with a line to it. Below the orchestrator of a project come its helpers, and then [all the rest](design/README.md#rows-of-the-sidebar). Nobody sorts by hand.

- **The newest open task counts,** or else the newest one that is done. So an agent stays there after `done`, until its pane is closed. One that was done before Kea kept its pane does not count.
- **The order comes from the tasks, and who is the orchestrator from [its own command](agents.md#who-leads-the-work).** An agent can give a task without being the orchestrator of the project.
- **A task from the person** makes no connection, and in a circle the newest task makes none.
- **When the pane of the orchestrator is closed,** its agents stand by themselves again.
- **An agent in another project,** or one of a hidden orchestrator, stays where it is. Under the mouse, and to a screen reader, its row says "for" and the name.
- **A hidden agent** has its row there too, and a click brings it back. It still counts in "2 hidden".
- **A task that waits for the person** gives its agent the orange dot, also when its program says that it is done. "Next waiting agent" goes there.
- **The keys** for the next tab and the next waiting agent follow the order that one sees.
