# Decisions

One short file for each decision, named `<number>-<topic>.md`: the question, what we looked at or measured, the decision, and what it costs.

Records 1 to 4 are the trials of milestone A. Their code is throwaway and is not on GitHub. It is in the local repository on the PC, one branch for each trial (`trial-1-plugin-reload`, `trial-2-typing-delay`, `trial-3-editor-layout`, `trial-4-worker-survives`), in the folder `trials/` of that branch. The `README.md` in each trial's folder says how to run its checks again.

Record 5 is a decision about the protocol, without a trial: its messages are JSON-RPC 2.0. Record 6 says where the keys of the window live. Record 7 says what a new pane is. Record 8 says whose setup the editor's Neovim has. Record 9 says that Kea draws everything in an editor pane. Record 10 says which parts of Neovim Kea keeps, replaces, or leaves out. Record 11 says what the picker searches with. Record 12 says how agents get the selection live, and what belongs in the core. Record 13 says what a plugin may run, and how it loads. Record 14 says that Kea asks nothing about a plugin. Record 15 says why the code of a view runs in a program of its own. Record 16 says why the servers of two machines have no SSH key of their own. Record 17 says that Kea asks for no permission between them. Record 18 says that a project has one owner, and what it starts elsewhere is its guest. Record 19 says that a project is in the Cloudflare account of the person, unless they make it local. Record 20 says that a conversation belongs to its project, and lives where the project lives, in one shape for all agents.

A record's "Proposed change to the architecture" shows the sentences as the trial proposed them. `docs/architecture.md` is what counts.
