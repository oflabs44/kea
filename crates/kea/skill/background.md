The rest of a plugin for Kea: plugin.json, background.ts, and what they may do. The steps, and how
to look at what you made: "$KEA_BIN" guide plugin. A view: "$KEA_BIN" guide view.

plugin.json says what there is, and what the plugin may do outside its folder:
  { "name": "pr", "about": "Watches pull requests", "help": "More, for 'kea pr --help'",
    "run": ["gh pr view {number} --repo {repo} --json title", "kea edit {file}"],
    "network": false,
    "commands": [{ "name": "watch", "about": "Watch one", "changes": true, "args": [
      { "name": "repo", "type": "text", "about": "Such as owner/name" },
      { "name": "number", "type": "number", "about": "Its number", "optional": true }] }] }
A type is text, number, or flag. A name has small letters, digits, and _, but the name of the
plugin itself has - and not _. "claude": "mod" names a folder with a plugin for Claude Code, which
each Claude Code in a new pane loads, with all its rights and outside the sandbox.

background.ts exports a function for each command, and 'start' if it works by itself:
  export async function watch({ repo, number }, { run, state, notify, footer }) { return "a text, or JSON"; }
  export function start({ run, state, notify }) { setInterval(() => look(run).catch(tell), 60_000); }
What a command returns is printed, and an object as JSON. With --json it is { "text": "..." }, also for
an object: JSON in a text. A word that JavaScript has itself, such as delete: export { drop as delete }.
'start' runs when a version takes over: after a load, and with Kea. What the old one did by
itself ends then. An error in it, also in a timer, comes after 'plugin load' is done: look
with 'plugin list'. The commands go on. Catch what can fail for a moment, such as the network.

- await run("gh pr view {number} --repo {repo} --json title", { number, repo }) gives
  { output, errors, code }. The line is the same text as in "run". No shell reads it. A word
  in { } is one whole argument. It has 30 seconds, and ends with the call that it is for. It runs in the folder of the
  pane that called the command, and else in the
  home folder. 'start' has no pane: for the files of a project there, keep its folder with 'state'
  and run a line such as git -C {folder} status.
- await state.get() is the one JSON value that you kept, or null. To change it:
  await state.change((old) => [...(old ?? []), repo]), which gives the new value. The function
  is not async. 64 KB at most. It stays over a load, a crash, and a restart. 'plugin remove'
  deletes it.
- memory has the same get, set, and change, for a second value that must never be on the disk, such
  as private code of others. About 1 MB. It stays over a load and a crash, and is gone after a restart of Kea,
  after 'plugin remove', and with memory.set(null). The view gets it as the second argument of
  'render'. On another computer that is null. Put none of it into an error, 'notify', or 'state'.
- For a page that acts with logins: await accounts(["ada", "grace"]), the active one first. The view
  has <Accounts /> where the name stands, and the person switches there, also to those of other computers.
  memory.of("ada") is the memory of one, and the page gets only that. Give each command of the view an
  optional argument "account": Kea fills it in. 'state' is one for all, so keep drafts under the name.
- await notify({ title, text, level, key, action: [{ label, command: ["pr", "watch", "o/r"] }] })
  tells the person. Only 'title' must be there. A level is info, warning, or error. An action
  is a command of this plugin, or a 'kea' line in "run", as words without 'kea'. Each word is
  a text, so String(number).
- await footer({ text: "Week: 38% left", level }) shows it in the header of the pane with the keys, in 30
  characters at most, until the next one. footer() takes it away. 'plugin list' has it too.
  footer({ text }, { project: id }) shows it only while that project is in front, in the place of
  the one without a project. JSON.parse(output).projects of "kea project list --json" has each
  project with id, name, and folders. Ask again on a timer: nothing tells you of a new one.
- await footer({ text: "Week: 38% left", level, share: 0.62, about: "Claude weekly: 62%\nResets Fri 10:00" })
  shows a small ring in the foot of the sidebar in the place of the words, so much of it full.
  'share' is from 0 to 1. 'about' shows under the mouse: at most 4 lines of 40 characters,
  the first one strong and the others quiet. Few words. Without it, 'text' does. No ring shows while the sidebar is hidden.
- from is { pane: 7 } when a pane called, { pane: 7, far: true } when it is on another computer, and {}
  for no pane, such as the person in the window. 'start' has {}.
- These end with the call that got them. So a timer belongs in 'start'.
- It is TypeScript that Node 26 runs by itself: no enum, and an import of your own file ends
  in .ts. No types of Kea exist to import: write your own, or none. There are no other files,
  programs, or variables. console.log goes nowhere.
- new Date() has the time zone of the person. For "Monday 14:00": time.toLocaleString("en-GB",
  { weekday: "long", hour: "2-digit", minute: "2-digit" }).

