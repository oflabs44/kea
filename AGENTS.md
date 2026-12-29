# Kea: for agents

Read `docs/architecture.md` first, then the current milestone in `docs/milestones.md`.

- **The architecture is a decision of Oladayo.** Do not change a rule in it on your own. When a trial or the code shows that a rule is wrong, say so with the evidence and a recommendation. A part marked "(to prove)" or "Open" is yours to settle by a trial.
- **Look before you build.** For each part, check `docs/references.md` and say: copy, adapt, or differ.
- **Keep the core thin.** Ask: does it work the same for a plain shell, Claude Code, and Codex? If not, it is a plugin.
- **A feature without a command is not finished.**
- **Only the app may depend on Rune.** The worker stays small.
- **`kea-v1` and the research clones are read only.** Copy from them, never edit them.
- **`main` is the profile of Oladayo's daily Kea: never touch it.** A debug build uses `dev`. Give a release build `KEA_PROFILE` yourself.
- States are one explicit type. Check input at the edges.
- **Run `just check` before each commit.** CI runs the same: format, Clippy, tests, and which crate may depend on which. `mise.toml` pins the tools, and the `justfile` has the tasks.
- A new crate, or a new dependency between Kea crates, must fit the table in the architecture, section 4. `crates/kea/tests/dependency_rules.rs` mirrors it.
- Work on a branch. The orchestrator of this project merges a pull request to `main` without asking when all 4 checks are green and nothing in it is open (Oladayo, 29 December 2026). One that changes `docs/architecture.md` or where the product goes still waits for Oladayo's yes. Every other agent leaves the merge to the orchestrator.
- Write docs and messages in short, simple English.
