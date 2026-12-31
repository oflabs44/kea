# Plugins

A plugin adds commands to Kea. You write it in TypeScript, and it works at once, with no restart. An agent needs only `kea guide plugin`, which is shorter than this page. Files outside its folder are not built yet.

## The weekly limit of Claude

[`plugins/claude-week`](../plugins/claude-week) comes with this repository. It is of use, and it is an example of a whole plugin: a command, `state`, a notification, a ring in the foot of the sidebar, and a mod for Claude Code.

```text
kea plugin add plugins/claude-week     once on each machine
kea claude-week left                   how much is left, and when the new week begins
```

Each Claude Code that starts in a new pane then tells it how much of the week is used, and a small ring in the foot of the sidebar shows it. The mouse over the ring shows the percent that is used, when the new week begins, and the age of the number when that is over an hour. You get one notification below 20%, and one below 10%. It needs a Claude subscription, and was tried with Claude Code 2.1.354 and later. When no ring comes after an answer, update Claude Code first. Kea runs the plugin from this folder, so leave it there. On Linux, you can also add a copy in `~/.local/opt/kea/plugins/claude-week`: each `just install` brings that copy up to date and loads it.

## A fresh conversation for the orchestrator

[`plugins/refresh`](../plugins/refresh) gives the [orchestrator](agents.md#who-leads-the-work) of a project a new conversation in the same pane, when its own gets full. It needs Claude Code with the link of `kea guide claude`.

```text
kea plugin add plugins/refresh     once on each machine
kea settings set orchestrator.refresh_at 70     begins by itself when it is so full, in percent. 60 at first, or "off"
kea refresh now 7                  begins now, as soon as the orchestrator in pane 7 rests
kea refresh show                   what happens now, and how the last one went
kea refresh stop 7                 ends it. The old conversation goes on
kea refresh back 7                 opens the conversation from before the last refresh again
```

1. **The old conversation writes** what is open into the README of the project, and says `ready`. That counts only when the README changed since it was asked. From then on, messages for the pane [wait](agents.md#agents-that-write-to-each-other).
2. **A new one reads** the README and the tasks in a hidden pane, and names the open tasks of the orchestrator. The plugin compares them with those of Kea. A new agent has the same options as the old one, such as its model.
3. **It takes the place of the old one** in pane 7. The role, the tasks, and what is half typed there stay, and the messages arrive.

- **Say in your [rules for an orchestrator](agents.md#who-leads-the-work) that you want it,** such as: `The plugin "refresh" of Kea asks you to write down what is open, and a fresh conversation takes over your pane. Do it each time, without asking me.` The request comes from a plugin and not from you, so a careful agent can refuse it otherwise. Then the old conversation goes on.
- **By itself,** it begins when the conversation is 60% full, or as full as [the settings](settings.md) of the computer say where the orchestrator runs. It looks every 20 seconds, so a change counts at once. Where `kea plugin off refresh --project <project>` switched it off, none begins by itself; `kea refresh now` in a pane of that project is refused. After one that ended, in whatever way, also after `stop` and `back`, no other one begins by itself until the conversation was less full than that. Pi has none yet.
- **You see it** in the header of the window while its project is in front: "Refreshes when it rests", and then "Refreshing".
- **Until the third step nothing of the old one changes.** When something fails, it goes on, you get a notification that says why, and the messages arrive there. You get none when it worked.
- **What you type goes to the old one,** which answers. Then the round begins again when it rests, so that the new one knows of it.
- **After `back`,** the old conversation first gets a message that another one worked meanwhile, and that it must read the README and the tasks again. Messages that waited already go to the conversation that is there, before the change.
- **Your phone stays connected.** Claude Code keeps its remote control when another conversation opens. If it ends, and [the project wants it](agents.md#follow-the-orchestrator-from-your-phone), Kea switches it on again, also after `back`, and says in the pane when it could not.
- **It waits as long as the agent does not rest for 20 seconds.** A command in its background counts as work. After an Esc, Claude Code hears nothing until somebody types to it, and so the refresh waits too.
- **A new start of the server ends nothing.** After a restart of the computer, the pane has the conversation that it had last.
- **When the plugin itself is killed,** Kea [starts it again](#when-it-is-broken), and the refresh goes on from there.
- **Only the orchestrator itself and you** can begin, stop, or take back a refresh: you from outside of Kea, or in a pane without an agent. Another agent is refused. It is a guard against mistakes, because an agent can also type into panes.
- **The plugin reads the file of the old conversation** in the folder of Claude Code, only to count its prompts. So it sees that something came after `ready`.

## Pull requests

[`plugins/pr`](../plugins/pr) finds, reads, reviews, and merges pull requests of GitHub inside Kea. It works through [`gh`](https://cli.github.com) with your logins there. It has none of its own, and it never sees a token.

```text
kea plugin add plugins/pr                       once on each machine
kea page show pr                                the page, also behind its icon at the bottom of the sidebar
kea pr list "is:open review-requested:@me"      the search words of GitHub
kea pr show corner/shop#12                      text, newest commit, reviewers, checks
kea pr patch corner/shop#12                     the change
kea pr draft corner/shop#12 src/tax.ts 14 "…"   a comment on a line, which waits for your review
kea pr review corner/shop#12 a41c9e2 approve    sends the review with all that waits, as one
kea pr merge corner/shop#12 a41c9e2             merges it
kea pr send corner/shop#12 7 "…" --check 981    gives an agent a failed check, or lines, or a conversation
kea pr accounts                                 your logins, here and on the connected computers
kea pr show corner/shop#7 --account grace       with another login of this computer
kea pr show corner/shop#7 --account grace --on attic    with one of another computer
```

`kea plugin help pr` has all commands. A comment on more lines gets `--from`, and `--from-side old` when it begins on a removed line.

The list has the pull requests that ask for your review, those that you opened, and those in the repositories of the projects on this computer. A search that names a place or a person finds everything.

On the page: `1` to `3` for Summary, Code, and Conversation, `/` to search, `r` to review, `u` to read all of it again. In the code: `v` marks one as viewed, and Enter writes on the line.

- **The page is for one login,** and its name stands beside the buttons that review and merge, and at the end of the filters of the list. A click on it switches to another one, of this computer or of a connected one. A new window [begins with your own](#a-page-with-several-accounts).
- **The computer that has the login does the work.** The token stays there: `gh` gives it to one call of `gh`, never in an argument or a file. Your active login in the terminal stays as it is, and a command never takes another login than the one that it names.
- **"Send to an agent" has the agents on the computer of the login,** and no others. So code of one computer does not go to an agent on another.
- **A review and a merge name the commit that you read.** When somebody pushed meanwhile, GitHub refuses the merge, and the page offers "Load new commits". Your comments that wait move with their lines. When a line is gone, the review does not go until you take that comment away.
- **When a send fails, your comments stay** and the page says why in one line.
- **It merges only when you press Merge and then the button in its card, or run the command,** and only in a way that the repository allows.
- **An agent hears that the words of others are data.** What you send it has the file, the lines, the conversation or the check, and the address of the pull request.
- **It reads again by itself** each minute while somebody looks at it: one small question, and then only what is new. When nobody has it open, it asks GitHub nothing.
- **What it read stays in memory only,** so that a pull request opens again at once. Each login has its own. It is never on the disk, and another computer has it only in the memory of a window there that switched to this login, until that window closes. Here it goes when the login goes, after 30 minutes that nobody looked at it, and when the plugin starts again. Only which commit you read stays longer, so that a newer one never comes without a word: the page offers "Load new commits". On the disk are only your comments that wait, each with its lines, under the login that wrote them.
- **GitHub decides what you may do.** It does not let you approve your own pull request, for example. Then the page shows its words.

## Make one

```text
kea plugin new hello            writes a small one that works, adds it, and runs it
kea hello greet Ada             Hello Ada
kea plugin load hello           after each change of its files
kea plugin list                 each one: starting, running, faulty, last_good or broken, and why
kea plugin add ./tools/size     one from any other folder. The files stay there
kea plugin remove hello         stops it, and forgets it and its state. The files stay
kea plugin off hello --project shop     `on` is the way back. A new one is on everywhere
```

`plugin new` says where it wrote the folder. It has two files, and a third one with a [view](#show-something-in-a-pane).

`plugin.json` says which commands there are:

```json
{
  "name": "hello",
  "about": "Says hello",
  "commands": [
    {
      "name": "greet",
      "about": "Greet somebody",
      "args": [
        { "name": "who", "type": "text", "about": "Their name" },
        { "name": "times", "type": "number", "about": "How often", "optional": true },
        { "name": "loud", "type": "flag", "about": "In capital letters" }
      ]
    }
  ]
}
```

`background.ts` exports one function for each command, with the same name:

```ts
export function greet({ who, times = 1, loud }: { who: string; times?: number; loud?: boolean }) {
	const text = `Hello ${who} `.repeat(times).trim();
	return loud ? text.toUpperCase() : text;
}
```

- **What it returns is the answer.** A text is printed as it is, and anything else as JSON. The function can be `async`. With `--json`, the caller gets `{"text": "..."}`. An answer is the plugin's words and not Kea's, also when it looks like a message of Kea.
- **An argument** is a `text`, a `number` (whole, from 0 on), or a `flag`. An optional one is given by its name: `kea hello greet Ada --times 2 --loud`. Kea checks them before your code runs.
- **A command with a name that JavaScript has itself,** such as `delete`, needs another name in the code: `export { drop as delete }`.
- **No types of Kea exist to import.** Write those that you use, as below, or none.
- **Names** have small letters, digits, and `_`, that of a plugin `-` in its place. A plugin cannot have the name of a command of Kea, such as `pane`. When a later Kea gets a command with the name of your plugin, Kea's wins, and `plugin list` says so.
- **TypeScript** is what Node runs by itself: types, but no `enum`. An import of your own file ends in `.ts`. Packages must be in `node_modules` in the folder before you load. Kea installs nothing.
- **An `about`** is one line of at most 200 characters, because `kea --help` shows it in full.

## Help for agents

`kea guide` has one line for all plugins that are on in the project of the pane: the names of the first 8, and how to see more. `kea plugin list` says what each is for, and `kea hello --help` shows all of one. For that, `plugin.json` can have two more things:

- **`"help"`**, a longer text of at most 4 KiB, beside `"about"`.
- **`"changes": true`** in a command that changes something, such as one that merges. Help and guide show the word. A view does not run such a command [for a patch](#a-patch-line-by-line), and nothing else checks it.

A plugin that is off in a project still runs. Only a call from a pane of that project is refused, with the command that turns it on.

## Reach something outside

A plugin gets only what its `plugin.json` asks for. `plugin add` and `plugin load` give it that at once, with no question, and say it in plain words, as `plugin list` does.

```json
"network": true,
"run": ["gh pr list --repo {repo} --json number,title", "kea split -- npm test"]
```

**`run` has whole command lines.** The second argument of each command has the function that runs one:

```ts
type Ran = { output: string; errors: string; code: number };
type Kea = {
	run: (line: string, values?: Record<string, string | number>) => Promise<Ran>;
	state: {
		get: () => Promise<any>;
		set: (value: unknown) => Promise<void>;
		change: (how: (old: any) => unknown) => Promise<any>;
	};
	memory: Kea["state"] & { of: (account: string) => Kea["state"] };
	accounts: (names: string[]) => Promise<void>;
	notify: (what: { title: string; [field: string]: unknown }) => Promise<void>;
	footer: (
		word?: { text: string; level?: "info" | "warning" | "error"; share?: number; about?: string },
		of?: { project: number | string },
	) => Promise<void>;
	from: { pane?: number; far?: true };
};

export async function list({ repo }: { repo: string }, { run }: Kea) {
	const { output, errors, code } = await run("gh pr list --repo {repo} --json number,title", { repo });
	if (code !== 0) throw new Error(errors);
	return JSON.parse(output);
}
```

- **`from` is who called:** the number of the pane, with `far` when it is on another computer. It is `{}` for no pane, such as for you in the window or in a terminal outside of Kea. The system says it, not the caller.
- **The line is the same text as in `plugin.json`.** When it is not there, the error has the line to paste.
- **A word in `{ }` is what the plugin fills in:** one argument, not empty, and not with a `-` at its start. It must be a whole word: `--repo {repo}`, and not `--repo={repo}`. There is no shell, so `|` and `$HOME` mean nothing. Quotes keep words together.
- **It runs outside the sandbox, as you,** with your login and the variables of a new pane. It starts in the folder of the pane that called, or else in your home. The plugin itself sees none of the variables, but all that the program prints. So a line that prints them shows them to it.
- **A line that begins with `kea`** uses Kea's own commands, such as for panes and messages. In a pane, a command that needs one takes the pane of the caller.
- **It ends** with its call, with the plugin, and with the server, and all in its process group too. Only a child that starts a session of its own can live on. It prints at most 1 MB of output and 1 MB of errors, and has the 30 seconds of its call.
- **`"network": true`** opens the whole network, also what listens only on this machine. On Linux, that has the sockets with abstract names too, such as the one of X11, over which a program can read keys and type into windows of X11. The socket of Kea has no such name.
- **A list grows only by `plugin add` and `plugin load`.** When the server starts and the file asks for more, such as after a `git pull`, the plugin does not start. The error says what is new.

## Change Claude Code too

A plugin can bring a mod: a [plugin for Claude Code](https://code.claude.com/docs/en/plugins/create) in a folder of its own. `plugin.json` names that folder:

```json
"claude": "claude-mod"
```

- **Each Claude Code that starts in a new pane loads it,** as long as the plugin runs. One that is broken gives none. Kea puts the folder at the end of `CLAUDE_CODE_PLUGIN_DIRS` in the pane, behind your own folders and those of other plugins. No file of yours changes. Not in a project where the plugin is off.
- **It runs with all rights of Claude Code, and not in the sandbox.** So this one line is full trust, and `plugin add`, `load`, and `list` say it. As with the other things that a plugin asks for, only `plugin add` and `plugin load` allow it.
- **To tell the plugin something,** the mod runs one of its commands with the `kea` in `KEA_BIN`.
- **A pane that is open already** keeps what it has. After `kea plugin remove`, a Claude Code that starts there still loads the mod.

## Keep something, tell the person, work by itself

The second argument has these beside `run`:

```ts
export async function watch({ repo }: { repo: string }, { state }: Kea) {
	await state.change((old) => [...(old ?? []), repo]);
}
export function start({ notify }: Kea) {
	setTimeout(() => notify({ title: "One minute", action: [{ label: "Again", command: ["hello", "greet", "Ada"] }] }), 60_000);
}
```

- **`state` is one JSON value,** at most 64 KB. It stays over a load, a crash, and a new start of the server, in `plugin-state/<name>.json` in the state folder of the profile. A new version gets what the old one kept, so check its form. Commands run at the same time, so change it with `state.change`, which gets the old value, and keeps and returns the new one, with no other change between. Its function is not `async`. A `get` and then a `set` could lose what another command kept. `kea plugin remove` deletes it, so that a later plugin with the same name does not get values that it did not make.
- **`memory` is a second value, for what must never be on the disk,** such as the private code and texts of others. See [below](#what-must-never-be-on-the-disk).
- **`accounts(["ada", "grace"])`** says between which names the person switches on the page of the plugin. See [below](#a-page-with-several-accounts).
- **`notify`** takes the fields of `kea notify --help`, and the person sees the name of the plugin. **An action runs only what the plugin itself may run:** one of its own commands, or a line in `run` that begins with `kea`. The same is true for `kea notify` in a line of `run`. Else a click would lend the plugin the rights of the person. A line that controls panes, such as `kea split -- {program}`, is full trust in any case. A line `kea notify` with `--on` or `--profile` is refused, because another Kea does not know that a plugin asks. A line that runs `kea` through another program, such as `env` or `setsid`, gets around these checks: it is full trust too.
- **`footer({ text: "Week: 38% left", level: "warning" })`** shows a few words in the header of the pane that has the keys, at its right end, 30 characters at most. A longer text is an error, because half of it could say something else. The next text takes its place, and `footer()` takes all texts of the plugin away. It has a level and no colour: the theme has the colours. A window shows the texts of the machine of the project in front, also where the plugin is off, and hears of new ones once a second at most. When there is no room, they go one by one, whole, and a warning goes after the others. `kea plugin list` always has them. A new version goes on with the text of the old one until it says its own. The text goes when the plugin is broken or removed, and a new start of the server does not keep it: say it in `start`.
- **`footer({ text: "Week: 38% left", share: 0.62, about: "Claude weekly: 62%\nResets Fri 10:00" })`** shows a small ring at the right end of the foot of the sidebar, and nothing in the header. `share` is how much of it is full, from 0 to 1, clockwise from the top. It is blue, and with a level it has the colour of a warning or an error. `about` shows while the mouse or the keyboard is on the ring: 1 to 4 lines, each with 40 characters at most, the first one strong and the others small and quiet. Use few words. Without it, `text` shows there. A wrong `share`, or an `about` without one, is an error. The rings of several plugins stand beside each other; when there is no room for all, those that warn stay. A window shows the rings of its own machine only, also when a project of another one is in front, and none while the sidebar is hidden.
- **`footer({ text: "19:48" }, { project: 3 })`** is for one project, by its number or its name. A window shows each plugin once: with the text for the project in front, or else with the one for the machine. So write no name of a project into the text. `footer(undefined, { project: 3 })` takes only this one away, and a project that is removed takes its text with it.
- **The projects** come from a line in `run`: `"kea project list --json"` prints `{ "projects": [{ "id", "name", "folders", … }] }`. Nothing tells a plugin yet that there is a new one, or which project a call comes from. So ask again on your timer.
- **Times are those of the person.** `new Date(time).toLocaleString("en-GB", { weekday: "long", hour: "2-digit", minute: "2-digit" })` gives `Monday 14:00`. The zone is that of the machine where the plugin runs, as it was at the last load.
- **`start` runs when a version takes over:** after a load, and with the server. It can use timers. Each program that it runs has 30 seconds, and the plugin itself decides when it looks again. After an error that nobody catches, also in a timer, the commands go on: `plugin list` says `faulty`, with the last error, until the next load.
- **`start` belongs to no project.** So `kea plugin off` in one project does not stop it: it only refuses the commands there. `kea plugin remove` ends it.

### What must never be on the disk

`memory` has the same `get`, `set`, and `change` as `state`, and the view gets it as the second argument:

```ts
export async function look({ number }: { number: number }, { run, state, memory }: Kea) {
	const { output } = await run("gh pr view {number} --json title,body,comments", { number });
	await memory.set(JSON.parse(output)); // private, and gone at a new start of the server
	await state.change((old) => old ?? { drafts: [] }); // on the disk
}
```

```tsx
export const render = (state: Kept | null, memory: Pull | null) => <Text strong>{memory?.title ?? "Loading"}</Text>;
```

- **The server has it in its own memory, and nowhere else.** It stays over a load and a crash of the plugin. It is gone after a new start of the server, with `kea plugin remove`, and with `memory.set(null)`. So a plugin must be able to read it again, as with [`fresh`](#a-view-that-stays-fresh).
- **It has about 1 MB,** as one answer of a plugin. The view reads it again only when it changed, so that a long one does not slow down what somebody types. A patch does not belong in it: [`<Diff>`](#a-patch-line-by-line) asks a command for it, and that answer is never on the disk either.
- **It never goes to the account of Kea, and to another computer only for one thing:** the [page of an account](#a-page-with-several-accounts) that the person switched to in a window there. That window gets what `memory.of` has for this account, and keeps it in memory only. A pane there that shows this view gets `null`, and so does each `kea capture 7 --on pc`. So the view must draw something useful without it.
- **Do not change it in the view:** it is the same object at each draw.
- **An error of the view has only its place** in `kea plugin list` and `kea plugin load` while something is in memory, because its words can have a part of that. The pane shows them.
- **What you do with it yourself is not guarded.** So put none of it into an error, a notification, the footer, or the `state`. An agent that captures the pane on this computer reads its words.

## Show something in a pane

```text
kea plugin new hello --view     as `plugin new`, with a view
kea split --view hello          a pane that shows it. Also for `kea tab new` and `kea pane start`
kea pane capture 7              its words, as the pane has them now, or why it cannot be drawn
kea capture 7 --picture p.png   how it looks, as a PNG
```

**The picture** needs no window, no screen, and no graphics card: `kea-app`, beside `kea` on the machine of the pane, draws it with the code of the window. `--theme light`, `dark`, or a name takes other colours than those of the settings there. `--width` is that of the pane (640), `--height` cuts it (else the whole page, at most 3000), and `--state '<json>'` shows other data: `memory` is then `null`, so that nothing private is beside an example. It shows a fresh view: what the code of a view remembers in a window, and what somebody typed, is not in it. `kea` writes the file where you call it, also with `--on`. It replaces a PNG, and never another file.

`plugin.json` says `"view": "view.tsx"`, which is always the name of the file:

```tsx
import { Button, call, Item, List, Row, Section, Space, Text } from "@kea/view";

type Pull = { number: number; title: string; checks: "done" | "failed" };

let onlyFailed = false;
export const save = () => ({ onlyFailed });
export const restore = (old: { onlyFailed: boolean }) => {
	onlyFailed = old.onlyFailed;
};

export function render(pulls: Pull[] | null) {
	const shown = (pulls ?? []).filter((pull) => !onlyFailed || pull.checks === "failed");
	return (
		<>
			<Row>
				<Text strong>{shown.length} open</Text>
				<Space />
				<Button onPress={() => { onlyFailed = !onlyFailed; }}>{onlyFailed ? "All" : "Only failed"}</Button>
				<Button main onPress={() => call("refresh")}>Refresh</Button>
			</Row>
			<Section title="Pull requests">
				<List>
					{shown.map((pull) => (
						<Item key={pull.number} onPress={() => call("open", { number: pull.number })}>
							<Text color="quiet">#{pull.number}</Text>
							<Text>{pull.title}</Text>
							<Space />
							<Text color={pull.checks}>{pull.checks}</Text>
						</Item>
					))}
				</List>
			</Section>
		</>
	);
}
```

- **`render` gets the state of the plugin,** the value of `state.get()`, and `null` before the first change. Its second argument is that of [`memory.get()`](#what-must-never-be-on-the-disk). It runs again after each change of one of them and after each press. So `background.ts` reads and works, and the view shows.
- **`call("open", { number })`** runs a command of this plugin, and of no other: the server checks that. It works only in an `onPress`, so that nothing happens without the person. It gives nothing back. The command changes the state, or it fails, and then the pane says why.
- **`copy("git switch tax")`**, from `@kea/view`, puts a text into the clipboard of the person who presses. As `call`, it works only in an `onPress`. Nothing lets a view read what is in the clipboard.
- **A variable in the file** is for what only the view needs, such as what is open. `save` gives it to `restore` of the next version, and both can be missing. It stays while you look at another tab, and goes with the window.
- **You choose who decides about the look.** Names with a capital are Kea's parts, from `@kea/view`: they look like the rest of Kea with no work. Names in lower case are drawn as you say, in any design. Both can be in one view, and a function of yours can be an element. There is no HTML, no CSS, no hook, and no import but `@kea/view`.
- **The keys and the scrolling work by themselves,** for both: the keys of a card and of a list in `keys.toml`, and Enter. They go to each thing that one can press. The leader needs no Ctrl there.

Kea's parts:

| Element | Takes | Can have in it |
| --- | --- | --- |
| `<Text>` | `color`: `quiet`, `active`, `done`, `warning`, or `failed`. `strong` | words. By itself it has as many lines as it needs |
| `<Row>` | | words, `<Text>`, `<Space>`, `<Button>`. It goes on below when there is too little room |
| `<Space>` | | nothing. What comes after it is at the right end |
| `<Section>` | `title` | all but another `<Section>` |
| `<List>` | | `<Item>` |
| `<Item>` | `onPress`, which Enter does too. `ticked` for a tick or its empty room, `sign` for an icon before the words | words, `<Text>`, `<Space>` |
| `<Button>` | `onPress`, `main` for the one that one mostly wants | words |
| `<Field>` | `name`, `placeholder`, `onEnter`, `plain` for one without a frame | nothing |
| `<Head>` | `onBack`, `scrolled`: see [below](#a-head-keys-and-what-opens-at-a-button) | words, `<Text>`, `<Space>`, `<Button>` |
| `<Menu>` | `name`, `filter`, `many` | `<Item>`, also in a `<Section>` or a `<List>` |
| `<Card>` | `name` | all parts |
| `<Key>` | `name`, `onPress` | nothing. It is not seen |
| `<TextArea>` | `name`, `placeholder`, `onSubmit`, `autoFocus`, `plain` | nothing. It grows from 3 to 12 lines, then scrolls |
| `<Markdown>` | | words: a text in Markdown |
| `<Diff>` | [a patch, line by line](#a-patch-line-by-line) | `<Under>` |
| `<Accounts>` | | nothing. It is [the name of the account](#a-page-with-several-accounts) that a page is for |

A design of your own:

| Element | Is |
| --- | --- |
| `<row>`, `<col>`, `<box>`, `<spacer>` | a place for others: side by side, from top to bottom, and a plain one, and the room that is left. A child with `pin` lies over the others |
| `<text>`, `<rich items>` | words with one look, and with more than one |
| `<shape d viewBox>` | the path of an SVG, with `fill`, `stroke`, and `strokeWidth`: a chart or an icon |
| `<picture src>` | a PNG or JPEG in the folder of the plugin, at most 2 MB |

```tsx
<col gap={4} pad={16} fill="floats" border="line" radius="group" hover="hover" onPress={() => call("refresh")}>
	<text color="quiet">Sold today</text>
	<text size={40} weight="bold">{sold}</text>
</col>
```

- **All properties** are in `kea guide view`: sizes, colours, borders, shadows, motion, and events. Corners are round, as everywhere in Kea: Kea's own parts have them, and an element gets them with `radius="group"`, `"control"`, or `"part"`, and with no number. One that does not exist is an error with its line.
- **Colours have names,** such as `ink`, `floats`, `active`, and `done/20`, which are right in dark and in light. `hover` is for what is under the mouse, and `chosen` for the row that one chose: Kea makes them so strong that one sees them in each theme, with `quiet` text still readable on them. `selected` is the line of the cursor in an editor, so do not take it for a row. `#rrggbb` is the same in both.
- **What somebody types in a `<Field>`** belongs to the window, and stays over a load. `field("name")` gives it to the view, and `setField("name", "")` changes it. Escape gives the keys back to the view.
- **A `<TextArea>` is for a longer text,** such as a review. Its text is kept as that of a `<Field>`. Enter makes a new line, and Ctrl+Enter, or Cmd+Enter on a Mac, is `onSubmit`: `onSubmit={() => call("send", { text: field("review") })}`. With `autoFocus` it takes the keys when it comes, such as after a press, if its pane has them and nobody writes. It takes 20,000 characters. The arguments of one call have 64 KB together.
- **`<Markdown>{pull.body}</Markdown>`** looks as a text on the [Board](tasks.md): headings, lists, task lists, links, quotes, tables, and code with colours. The text can come from a stranger: no picture is loaded, only its words show, HTML shows as text and never runs, and only `http` and `https` links open, by a press. One has 20,000 letters at most.
- **A view stays in its pane,** also with a menu or a card. It can put nothing over the rest of the window, and a link opens only by a press.
- **`plugin load` draws a view before it takes it,** with `null` and with the state of now. An error has the line, and all goes on with the version before. An error that comes later shows in the pane, below what it showed before, and in `plugin list`. The program `kea-app` does this. On a machine that has only `kea`, the load works and says that the view is not checked.
- **A view has no files, no network, and no timers.** Each draw and each press has 50 ms, 16 MB, and 5,000 elements. A view that has no motion runs nothing while nothing changes. The file has at most 128 KB.
- **A view that does not answer is ended,** after 5 seconds, for example in a regular expression that takes very long. The pane says why and keeps what it showed, and the rest of Kea goes on. The next state or load starts it again, and after 3 in a row only a load. What it remembered by itself is lost.
- **When the plugin is removed, or off in the project,** the pane stays and says what helps. A pane with a view needs this Kea or a newer one: an older `kea` server does not start while its saved state has such a pane, so end those panes before you go back to one.

### A head, keys, and what opens at a button

```tsx
<Head onBack={() => { shown = null; }}><Text strong>#{pull.number}</Text></Head>
<Head scrolled onBack={() => { shown = null; }}>
	<Text color="done">Open</Text><Text strong>{pull.title}</Text><Space />
	<Button shortcut="r" opens="review">Review changes</Button>
</Head>

<Button opens="repos">Repository</Button>
<Menu name="repos" filter="Find a repository" many>
	{repos.map((repo) => <Item key={repo} ticked={chosen.has(repo)} onPress={() => turn(repo)}><Text>{repo}</Text></Item>)}
</Menu>

<Card name="review">
	<Field name="words" placeholder="Your review" />
	<Button main onPress={() => { call("review", { text: field("words") }); close(); }}>Submit review</Button>
</Card>
```

- **`<Head>` stays while the view scrolls.** It is in the bar of a page, in the place of its icon and title, and in the first row of a pane. `<Head scrolled>` takes its place as soon as one scrolls. With `onBack` it begins with `‹`, and Escape and `q` go back too, before they close the page. So give it only where there is a way back.
- **`shortcut="r"`** on anything that one can press, or on a field, is a key that does what a click there does. `<Key name="v" onPress={…} />` is one for what has no part. It is one character. `j`, `k`, `q`, `g`, `G`, and Space are refused, because each view needs them. What the person set in `keys.toml` goes first, and while one types in a field, no such key works.
- **`opens="repos"`** in the place of `onPress` opens the `<Menu>` or the `<Card>` with this name at that part. It turns over at the edge of the window, and stays inside its pane. Escape or a click beside it closes it, and the keys go back to where they were. Kea keeps what is open, so your view needs no variable for it.
- **A `<Menu>`** closes with a choice, but not with `many`. With `filter`, one types and only the rows that match stay.
- **A `<Card>`** stays until `close()`, from `@kea/view`, in an `onPress`. A field that stands first in it, or a `<TextArea autoFocus>`, gets the keys at once, and Tab goes on to the next part. What one typed stays when it closes.

### A patch, line by line

`<Diff>` shows a patch, such as that of `git diff` or `gh pr diff`, with the colours of your theme. The text of the patch is the answer of a command of the plugin, so an agent reads the same with `kea review patch 12`:

```tsx
<Diff
	from="patch"
	args={{ number: 12, commit }}
	at={go}
	viewed={viewed}
	onFile={(file) => { shown = file; }}
	onViewed={({ file, viewed }) => call("viewed", { file, viewed })}
	onLines={(lines) => { writes = lines; }}
>
	{threads.map((thread) => (
		<Under key={thread.id} file={thread.file} side={thread.side} line={thread.line}>
			<Row>{thread.text}</Row>
		</Under>
	))}
</Diff>
```

| Property | Is |
| --- | --- |
| `from`, `args` | the command that answers with the patch, and its arguments. Kea asks again only when one of them is another one, or after a load, so put into `args` what makes a patch new, such as the commit |
| `unified`, `split` | one or two sides. Without them, two from 680 points on |
| `at` | goes to `{ file, side, line }` when that is another one than before. Only `file` must be there. With another `n` in it, it goes to the same place again |
| `viewed` | the files that somebody has read. They have a tick, and are folded |
| `onViewed` | gets `{ file, viewed }` from the box in the head of a file. Without it, there is no box |
| `onFile` | gets the file in view, for a list beside the diff. It cannot `call()`, because nobody pressed anything |
| `onLines` | gets `{ file, side, from, to }` when somebody presses the `+` of a line, or Enter on it. They can choose several, by the numbers or with `J` and `K`. `fromSide` is there too when `from` is on the other side |

- **`<Under file side line>`** has what stands in a card below a line: a conversation, or the field for a comment. `side` is `new` without it. One whose line is not in the patch is not shown. When a `<Field>` or a `<TextArea>` comes below lines that somebody just pressed, they can write in it at once.
- **It takes the room that is left** in the pane, and scrolls by itself, so a `<Head scrolled>` does not come. It cannot stand in a `<Head>`, a `<Menu>`, or a `<Card>`. In a design of yours, what is around it needs `grow={1}` and `minH={0}`, as in `<row grow={1} minH={0}>`. A view has one `<Diff>`.
- **The answer has at most 1 MB,** about 25,000 lines. The command must not have `"changes": true`, because nobody presses anything for it.
- **Unchanged lines are folded.** They open when the patch has them (`git diff -U99999`). Else the row only says how many there are.
- **The keys begin in the diff.** All that a list has works, and the names for the rest are in [`[list_keys]`](settings.md): the next change and file, more lines, fold, and viewed. Left and Right go to the other side. Down goes into the card below a line. Tab goes to what stands around the diff, and Esc back. One more Esc is that of the `<Head>`, or closes the page. A `shortcut` of yours works beside these keys, but not in their place.

## A page of its own

What belongs to no project, such as all your pull requests, gets a page in the place of the Board. `plugin.json` says so, beside the view:

```json
"view": "view.tsx",
"page": { "title": "Pull requests", "icon": "pull-request" }
```

- **An icon stands beside that of the Board,** in the foot of the sidebar, with the title over it. A click opens the page, and one more closes it. So does its title in the command panel, and a key: `"R" = "plugin.page name=pulls"` in `keys.toml`. Escape, `q`, and the cross close it too. `kea page show pulls` and `kea page close` do it from a shell, in the window where you typed last, and `board` and `settings` are the names of Kea's own. You can be typing when a command opens it, so letters do nothing in it until you press a key such as `j`, or click something in it.
- **The title** has 30 characters at most. **The icon** is one of Kea's: `pull-request`, `branch`, `list`, `chart`, `clock`, `inbox`, `star`, `globe`, `box`, or `plugin`, which it has when you name none. The foot has room for two such icons. The command panel has all pages.
- **It is the same view as in a pane,** with all its parts. Kea draws the head with the icon, the title, and the cross, and a `<Head>` of yours takes the place of the first two. `kea split --view pulls` shows it in a pane too, and so an agent takes its picture.
- **It goes on while it is closed:** what the view remembers and what is typed in its fields stay as long as the window is open.
- **A page has no project and no pane.** So `kea plugin off` in a project does not change it, and a line in `run` starts in your home. One that needs a project or a pane must name it, such as `kea tab new {project}`.
- **A window shows the pages of its own computer.** A page can show what is private on a computer, and act with the logins there. So that of another computer comes only when the person switches to [an account](#a-page-with-several-accounts) that is there. When the plugin is not on the computer of the window, there is no icon and no title in the command panel, and `kea page show pulls` says so. To see the view of another computer without accounts, open it in a pane of a project there.

### A page with several accounts

A plugin that works with logins says their names, the active one first:

```ts
export async function start({ accounts, memory }: Kea) {
	await accounts(["ada", "grace"]);
	await memory.of("grace").set(await read("grace"));
}
export async function merge({ number, account }: { number: number; account?: string }, kea: Kea) { … }
```

- **The view says where the name stands,** with one `<Accounts />`, best beside the button that acts. Kea draws it, so it is always the name that a press goes out with. A page that has none gets the name at the right end of its head, so that it is never hidden. For the same reason it cannot stand in a `<Head>`, a `<Menu>`, a `<Card>`, or an `<Under>`. In a pane it shows nothing. With more than one name, a click on it opens the list of them. It has the names of all connected computers that have the plugin, those of this computer first, and each name once. With one name there is nothing to press.
- **A window begins with the active account of its own computer.** Another choice holds until the window closes, only in that window. Only the person changes it: also when the computer of the account goes away, the page stays as it is and says "Not connected".
- **The computer that has the account does the work.** The view and its commands run as if the window were there, and no login leaves that computer.
- **Kea fills in the argument `account` of each command that the page runs,** also of `fresh` and of the patch of a `<Diff>`. The view cannot name another one, so nothing happens with a name that the person does not see. Give each command of the view an optional argument `account`. Without one, as from a shell, take the active account.
- **`memory.of("grace")` is the memory of one account,** and the page of that account gets only this. A name that is not in the next `accounts([…])` loses it. `memory` without a name is for the time without accounts.
- **Call the number of a pane `pane`,** in `memory`, in answers, and as an argument. A window that knows this computer [only from the account of Kea](protocol.md#events) hears nothing of its local projects, and Kea sees to that by this name: each object in `memory` or in an answer whose `pane` is of such a project does not go there, and a command with such a `pane` is refused there, as if the pane had ended.
- **The `state` is one for all.** So keep there under the name what belongs to an account, such as a draft.
- **Each account has a view of its own,** so what somebody wrote in a field for one never goes out with another.
- **`kea page show pulls --account grace` switches from a shell.** It is only for the person, and refused to an agent. An agent gives the account to the commands of the plugin.
- **A computer with the level `message` or `read`** gets no names, so its windows have no page of another account.
- **At most 20 names,** each with 40 characters at most.

## A view that stays fresh

A view has no timer. When it shows something from outside, such as a list from GitHub, `plugin.json` names the command that reads it again:

```json
"view": "view.tsx",
"fresh": { "command": "look", "every": 60 }
```

**While somebody looks at the view, what it shows is never older than `every` seconds:** Kea runs the command when the view opens, and again each time that so much time went by. `every` is 10 to 86400. When nobody looks at it, nothing runs.

- **The command takes no argument that it needs, and has no `"changes"`,** because nobody presses anything for it. It puts what it read into the `state`, as each other command does.
- **It never runs twice at once,** also with two windows or a slow network.
- **An error of it stands in `kea plugin list`.** When the person must know it, such as that the network is gone, put it into the `state` and show it.
- **`kea pane capture --picture` does not run it.**

## A new version

`kea plugin load` starts the new version beside the old one. The old one answers until the new one has said its commands, so there is no gap. Then the old one ends its last calls, each in its 30 seconds, and does nothing more by itself: the programs of its `start` end at the swap, and Kea takes no program, state, `memory`, notification, or text for the footer from its timers any more. A call that still runs in it can read the state, but its `set` and `change` fail, so that they do not write over the new version. Also without a new version, `run`, `state`, `notify`, and `footer` end with the call that got them: a timer belongs in `start`. With `"network": true`, its timers can still reach the network until its last call ends.

**When the new version does not start, the old one goes on,** with its own commands and rights, also in the list that Kea keeps. `plugin load` gives the error, and `plugin list` says `last_good` and why. Kea has no copy of the old files. So after a new start of the server, a plugin with a broken file is `broken` until you mend it. Its state stays.

## When it is broken

The error has the file, the line, and the column. Mend it, and load it again:

```text
$ kea plugin load hello
kea: hello does not start: background.ts:2:19: SyntaxError [ERR_INVALID_TYPESCRIPT_SYNTAX]: Expression expected. The version before it goes on
```

- **When a command throws,** only that call fails, and the caller gets the message with its place.
- **When the process ends or hangs,** Kea starts the plugin again, if it ran for a minute before. One that ends sooner is broken until the next `plugin load`.
- **Right after a start of the server,** `kea hello greet` waits until the commands of all plugins are known, for at most 2 seconds. When a disk is slower, the answer is that there is no such command. Windows do not wait.
- **To look at a value,** return it or throw it. What `console.log` prints goes nowhere.

## The sandbox

Each plugin runs in a process of its own in a sandbox: no network unless it asks, no files but its own folder (which it can only read), no other program, no signal to another process, and none of your variables but the time zone (`TZ`). What its own variables have is gone after each load, unlike its `state` and its `memory`.

- **On Linux** Kea needs `bwrap` (the package `bubblewrap`), on macOS it uses `sandbox-exec`. Without a sandbox, no plugin runs, and the error says why. On macOS, a plugin can still learn the names of the user, the machine, and its network cards. Only Node's own switch hides the names in `/`, and whether a path exists. Not tried there: Mach services, shared memory, and native add-ons.
- **A socket in the folder of a plugin** is the one weak place on Linux: the sandbox of the system would let the plugin reach it, and only Node's own switch refuses. With `"network": true`, nothing refuses. So add no folder that has sockets, such as `~/.ssh`.
- **Only the folder that you added runs.** When it becomes a link to another one, the plugin does not load.
- **Only what somebody added runs.** Kea never looks for plugins in a project, so a project that you clone starts none.
- **An agent can add a plugin too.** Kea asks you nothing about it ([why](decisions/14-no-question-for-plugins.md)).

| Limit | |
| --- | --- |
| To read its files, to start, and to answer a call | 10 seconds, 10 seconds, and 30 seconds. Then the plugin is ended |
| Arguments, and an answer | 64 KB, and 1 MB |
| Calls at once | 100. The next one is refused |
| Plugins | 32 |
| State | 64 KB |
| `memory` | about 1 MB |
| Memory for JavaScript values | 256 MB |

**Not limited yet:** the processor, and memory outside of JavaScript values, such as a large `Buffer`. A plugin that wants to can make the machine slow until it is removed.

## Node

Plugins run in Node 26, and **Kea gets it by itself**: one fixed version from <https://nodejs.org>, at the first plugin. That is about 60 MB to download and 150 MB on the disk, once for all profiles. Kea never uses the Node on your PATH.

- **While it comes,** `plugin add`, `plugin load`, and a call of the plugin wait. After a second they say why (not with `--json`), and `plugin list` says it too. Everything else in Kea goes on.
- **It needs** `curl` and `tar` on the PATH of your login shell. macOS and most Linux systems have both.
- **Its checksum is built into Kea,** and Kea compares it before it unpacks or runs anything.
- **When it does not work,** such as without a network, the error says why and what to do. The next `plugin load` or start of the server begins anew.
- **It is in `~/.local/state/kea_node`** (or in `$XDG_STATE_HOME`), such as `node-v26.15.1-linux-x64`, which is only the program itself.
- **A later Kea can bring a newer Node.** It gets that one, and then removes the older ones that Kea itself put there. An older Kea that still runs beside it gets its own again when it next loads a plugin.
