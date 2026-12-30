# 19. A project is local, or in Cloudflare

Decided by Oladayo on 28 December 2026: "just buld the projects in artifacts! do not make any rule!" And: "we could only have a checkbox for local and if it is not local then it is then done in cloudflare".

**Added by [decision 20](20-project-owns-conversations.md)** (29 December 2026; not built):

- A project in the account is called **remote**. Its conversations are there too, and so is its code that is not pushed.
- Made local, a project is deleted in the account, also its Git repository, after everything arrived and one line said so. Below, "Made local, or removed" says what Kea does today.
- Removing a project deletes nothing. Today, its tasks and threads go. *Changed on 30 December 2026: [record 22](22-archive-and-remove.md). Archiving deletes nothing, and removing deletes all data of the project.*

## Decision

1. **A project is in your own Cloudflare account, unless you make it local.** "New project" has one checkbox, "Local", and it is not ticked. On the command line it is `--local`. Kea has no other rule about it, and moves nothing by itself: `kea project local shop` makes a project of today local, and with `--off` it goes to the account. A folder that you open as a project is local.
2. **In the account, its small folder is a Git repository** on [Artifacts](https://developers.cloudflare.com/artifacts/), and a normal clone on each of your computers. Agents use it as any Git. Kea commits what nobody writes to for 2 seconds, fetches, merges, and pushes. It never forces.
3. **One Worker with one Durable Object** has the list of the projects and tells each computer at once what is new. You log in once, on one computer (`kea cloud login`). Each other one joins with the one command that `kea cloud invite` prints.
4. **Its tasks are in the Worker too, and in each computer.** A change counts only when it was made on the newest state of the task. A message to an agent on a computer that is off waits in the Worker, which forgets its text when it arrived.
5. **No computer owns such a project.** Its panes and its folders with code belong to the computer that has them. A local project is owned by its computer, as before.

## What we measured

Trial 7, on a real account: a commit is on the other computer after about 1.5 seconds. 300 messages and 30 files while the Worker was killed again and again: none lost and none twice.

## How it behaves

- **This computer is not connected yet:** `project new` without `--local` says how to connect, and makes nothing.
- **Both changed the same lines:** the file gets both texts, with Git's marks between them. Nothing is lost.
- **Somebody is in the middle of a merge, or on another branch:** Kea waits. `kea cloud show` says so.
- **A computer is off, or has no network:** it goes on alone, and does the rest when it is back. That counts for names and for removed projects too.
- **Two computers take the same task:** the first one has it. The other one is refused, or hears it when it is connected again.
- **Made local** (for removed ones, see [record 22](22-archive-and-remove.md)): the project goes from the other computers. Where it has panes or open tasks, it stays, as a local one of that computer. The folders and the repository stay, because Kea deletes no work.
- **A local project with helpers on another computer goes to the account** (such helpers [end with decision 20](20-project-owns-conversations.md)): nothing starts again. What it had there is in the project now, with the same panes, programs, and tasks, and the lead hears each result once. A task that was done before stays only where it was done.
- **In the window, it is one project,** also when it is on two computers. Its tabs and agents say where they run. Those of another computer are there when the window is connected to that one, as before (`[machines]` in the settings).
- **A newer Kea can bring a newer Worker.** `kea cloud show` then says to run `kea cloud login` again. While the login is valid, that asks nothing.

## What it costs

- A computer that joined can see all projects of the account, and can let in others. Its secret is in the folder of the profile, which only your user can read. The command of `kea cloud invite` has such a secret in it, also in the history of the shell where you run it.
- The access of a folder to its repository is in `.git/kea` there. It ends after 30 days, and Kea renews it.
- An older Kea does not know where the project is, and drops that when it saves. The project then counts as removed on that computer. So update all computers, and do not go back.
- Git 2.38 or newer. For the login also Node.js 22.19 or newer, with pnpm or npm: they run `cf`, Cloudflare's own tool.
- The login asks Cloudflare for four rights: to read the user and the accounts, to write Workers, and to write Artifacts. It is only for Kea, in the folder of the profile, and a login of your own with `cf` stays as it is.
