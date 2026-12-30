# 21. A plugin can have a page of the window

Oladayo decided on 29 December 2026 that there is such a page, for a plugin with all pull requests: "something global not tied to a project, like boards". Points 3 to 5, and the limit below them, are how it was built.

## Why

A view stood only in a pane, and each pane belongs to a project. What is about all projects had no place of its own: one had to open it in some project, and look for it there.

## Decision

1. **The manifest says that the view is a page too,** with a title and one of Kea's own icons. It is the same view, so it can still stand in a pane, and an agent takes its picture there.
2. **It stands where the Board stands,** with the same head. Its icon is beside that of the Board, and it has a line in the command panel and a command for a key.
3. **It belongs to no project.** So the switch of a plugin for one project does not count for it, and its commands start in the home of the person.
4. **The window shows each page once:** that of its own computer, or else of the first one in the settings that has the plugin.
5. **It goes on while it is closed,** as a view in a tab that nobody looks at.

A computer that is known only from the account shows no page. Its window hears only of the projects of the account ([decision 19](19-local-or-in-cloudflare.md)), and a page is in none.

**References:** adapted from Kea's own Board and settings page. This is one more page, and no general system of places.
