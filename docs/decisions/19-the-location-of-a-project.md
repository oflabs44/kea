# 19. A project has a location, and the person chooses it

Decided by Oladayo on 28 December 2026: "just buld the projects in artifacts! do not make any rule! or we could make it simple by choice whn creating the project to decide "the location" of the project. that makes the logic simple since i am the one that gets to decide then".

## Decision

1. **A project is on all your computers, or only on this one.** You choose it when you make the project, and can change it later: `kea project location shop all-computers`. Kea has no other rule about it, and moves nothing by itself.
2. **On all computers, its small folder is a Git repository in your own Cloudflare account,** on [Artifacts](https://developers.cloudflare.com/artifacts/), and a normal clone on each computer. Agents use it as any Git. Kea commits what nobody writes to for 2 seconds, fetches, merges, and pushes. It never forces.
3. **One Worker with one Durable Object** has the list of the projects and tells each computer at once what is new. You log in once, on one computer (`kea cloud login`). Each other one joins with the one command that `kea cloud invite` prints.
4. **No computer owns such a project.** Its panes and its folders with code belong to the computer that has them.

## What we measured

Trial 7, on a real account: a commit is on the other computer after about 1.5 seconds. 300 messages and 30 files while the Worker was killed again and again: none lost and none twice.

## How it behaves

- **Both changed the same lines:** the file gets both texts, with Git's marks between them. Nothing is lost.
- **Somebody is in the middle of a merge, or on another branch:** Kea waits. `kea cloud show` says so.
- **A computer is off, or has no network:** it goes on alone, and does the rest when it is back. That counts for names and for removed projects too.
- **Only on this computer again, or removed:** the project goes from the other computers. Where it has panes or open tasks, it stays, for that computer alone. The folders and the repository stay, because Kea deletes no work.

## What it costs

- A computer that joined can see all projects of the account, and can let in others. Its secret is in the folder of the profile, which only your user can read.
- The access of a folder to its repository is in `.git/kea` there. It ends after 30 days, and Kea renews it.
- An older Kea does not know the location and drops it when it saves. The project then counts as removed on that computer. So update all computers, and do not go back.
- Git 2.38 or newer, and pnpm, bun, or npm for the login.

## Later

The tasks and messages of a project over all computers, and the window. Starting an agent on another computer with unfinished code.
