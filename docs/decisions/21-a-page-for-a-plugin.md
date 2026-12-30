# 21. A plugin can have a page of the window

Oladayo decided on 29 December 2026 that there is such a page, for a plugin with all pull requests: "something global not tied to a project, like boards". Points 3 to 5 are how it was built.

## Why

A view stood only in a pane, and each pane belongs to a project. What is about all projects had no place of its own: one had to open it in some project, and look for it there.

## Decision

1. **The manifest says that the view is a page too,** with a title and one of Kea's own icons. It is the same view, so it can still stand in a pane, and an agent takes its picture there.
2. **It stands where the Board stands,** with the same head. Its icon is beside that of the Board, and it has a line in the command panel and a command for a key.
3. **It belongs to no project.** So the switch of a plugin for one project does not count for it, and its commands start in the home of the person.
4. **A window shows only the pages of its own computer.** *Changed by Oladayo on 30 December 2026: before, it showed that of the first computer in the settings that had the plugin. So a work computer could show private pull requests of another one, and act with its login.* *Since the same day, the person can switch the page to an account of another connected computer, by its name alone. The name always shows, a window begins with the active one of its own computer, and only the person changes it.*
5. **It goes on while it is closed,** as a view in a tab that nobody looks at.

**References:** adapted from Kea's own Board and settings page. This is one more page, and no general system of places.
