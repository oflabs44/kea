# Tasks

A task is a piece of work in a project. It knows the pane that **gave** it, the pane that **does** it, why it waits, and its report. All of it is a command, for you and for agents, and `kea task --help` lists them.

```text
kea task new "Prices with tax come from the server" --about - < about.md    # prints 28
kea split --name cart-api --task 28 -- claude 'Run "$KEA_BIN" task show, and do it'
kea task show                                     # in the new pane: its own task
kea task wait 28 --for person --title "Merge pull request 88"
kea task take 28                                  # and it goes on
kea task done 28 --report - < report.md
kea task show 28                                  # what to do, and the report
kea task list --mine                              # those that my pane gave or does
```

| State | What | Goes to |
| --- | --- | --- |
| `next` | Nobody does it yet | `working`, by `take` or `split --task` |
| `working` | A pane does it | `waits`, `done` |
| `waits` | For the `person`, for something `outside`, or for another task by its number | `working`, by `take`, or `done` |
| `done` | With its report. The last 200 stay | |

`cancel` takes a task away that is not done. Each other way is refused, and the refusal names the command that helps.

- **Nothing wakes an agent yet,** also not the time of `--until`, or the end of a task that another one waits for. So a worker says it with `kea send`.
- **When the pane or its program ends,** also by a restart of the machine, the task stays and says "no agent". Then any pane can take it. While that program runs, only its own pane can give the task away.
- **After a new start of the server,** all is as before.
- **`kea project remove`** takes the tasks of the project away too.
- **Who may change a task:** the pane that gave it, the one that does it, and the person. This stops mistakes, and no program that wants to cheat: all of them run under your account. A program in no pane counts as the person, so also one that comes over `--on`. In a shell in a pane, you are that pane.
- **A window gets the tasks with the state,** without their long texts. The view of them comes next.
