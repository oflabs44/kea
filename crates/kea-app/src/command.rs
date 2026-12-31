//! What a person can do in the window: the one table of all actions. The keys file calls them by their
//! names. Those that the server has too have its names (`kea commands`).

use kea_client::Direction::{self, Down, Left, Right, Up};
use kea_client::PickSource;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Split(Direction),
    Focus(Direction),
    Close,
    /// Closes the tab for good. When something runs in it, the window asks.
    CloseTab,
    /// The same for the project, with all in it.
    RemoveProject,
    /// Puts the project away. All that it has stays.
    ArchiveProject,
    /// Opens the panel with the projects that are put away.
    Archived,
    NewTab,
    /// Opens the box for a new project.
    NewProject,
    /// Opens the panel with the folders of the machine, to make a project from one.
    OpenFolder,
    NextTab,
    PreviousTab,
    /// Copies what is selected in the pane.
    Copy,
    /// Shows what the editor of the pane said, as a list.
    Messages,
    /// Opens the panel with what the editors said last.
    Notices,
    /// Opens the setup of the editor.
    Setup,
    /// Restarts all editors, so that a change of their setup counts.
    Restart,
    /// Opens the panel.
    Find,
    /// Opens the panel with the files of the project.
    Files,
    /// Opens the panel with the lines in them that have a text.
    Text,
    /// The same with the rows of another source.
    Pick(PickSource),
    /// The same with the quickfix or location list of the editor.
    List,
    /// Opens the panel with the hidden panes of the project.
    Hidden,
    /// Finds a file that changed where this pane works.
    Changed,
    /// Goes to the next agent that waits for the person.
    NextWaiting,
    /// Goes through what changed where this pane works. In a review, it is [`Action::Compare`].
    Review,
    /// The server asks what the review compares with.
    Compare,
    /// Writes the file and the selected lines into the prompt of the agent.
    Mention,
    /// Opens the card to write about the selected lines, or about the line with the cursor.
    Comment,
    /// The server asks which agent, and shows the message.
    SendComments,
    RestoreComments,
    /// Opens the field for the name of the pane, in its title.
    Name,
    /// Makes the pane the orchestrator of its project, or takes that from it.
    Lead,
    /// One pane fills the tab, or all have their places again.
    Zoom,
    /// Opens the panel with the themes.
    Theme,
    /// Shows the sidebar, or takes it away.
    Sidebar,
    /// Folds the project, or opens it.
    Fold,
    /// Moves the project in the sidebar, above the one before it.
    ProjectUp,
    /// Fixes it to the top of the sidebar, or brings it back to the top of the list.
    ProjectTop,
    /// The same at the bottom.
    ProjectBottom,
    /// The same, below the next one.
    ProjectDown,
    /// Makes the project local, or puts it into the Cloudflare account of the person.
    Local,
    /// Shows the page with the tasks.
    Tasks,
    /// Shows there all tasks, or only those of this project.
    TurnTasks,
    /// Ends the chosen task of that page.
    FindTask,
    EndTask,
    /// Takes the chosen task there back from its agent.
    FreeTask,
    /// Asks there whether to take the chosen task away.
    CancelTask,
    /// Shows the page with the settings.
    Settings,
    /// Opens the settings file of the window in an editor.
    SettingsFile,
    /// Shows a Markdown file as a page, or its source.
    Page,
    /// Asks whether to get the finer colours for the language of the file.
    Colours,
    /// Shows what the language servers say in the middle of the code, or takes it away.
    Hints,
    /// Opens the keys file.
    Keys,
}

pub struct Command {
    /// The name, and the arguments if it needs some.
    pub call: &'static str,
    /// In the panel.
    pub says: &'static str,
    pub action: Action,
}

const fn command(call: &'static str, says: &'static str, action: Action) -> Command {
    Command { call, says, action }
}

/// In the order of the panel.
pub const COMMANDS: &[Command] = &[
    command(
        "agent.next-waiting",
        "Next waiting agent",
        Action::NextWaiting,
    ),
    command(
        "tasks.show",
        "Board: what the tasks do and did",
        Action::Tasks,
    ),
    command(
        "tasks.turn",
        "Board: all projects, or this one",
        Action::TurnTasks,
    ),
    command("tasks.find", "Find a task", Action::FindTask),
    command("task.done", "End the chosen task", Action::EndTask),
    command(
        "task.free",
        "Take the chosen task back from its agent",
        Action::FreeTask,
    ),
    command("task.cancel", "Cancel the chosen task", Action::CancelTask),
    command(
        "comment.add",
        "Write a comment on the lines for an agent",
        Action::Comment,
    ),
    command(
        "pick.comments",
        "Find a comment",
        Action::Pick(PickSource::Comments),
    ),
    command(
        "comment.send",
        "Send the comments to an agent",
        Action::SendComments,
    ),
    command(
        "comment.restore",
        "Bring back the comments that you sent last",
        Action::RestoreComments,
    ),
    command(
        "editor.mention",
        "Mention the selection to the agent",
        Action::Mention,
    ),
    command("editor.review", "Review what changed here", Action::Review),
    command(
        "editor.compare",
        "Review the branch, or one commit",
        Action::Compare,
    ),
    command(
        "editor.page",
        "Read as a page, or see the source",
        Action::Page,
    ),
    command(
        "editor.hints",
        "Hints in the code: show or hide",
        Action::Hints,
    ),
    command(
        "pane.split direction=right",
        "Split to the right",
        Action::Split(Right),
    ),
    command(
        "pane.split direction=down",
        "Split down",
        Action::Split(Down),
    ),
    command(
        "pane.split direction=left",
        "Split to the left",
        Action::Split(Left),
    ),
    command("pane.split direction=up", "Split up", Action::Split(Up)),
    command("pane.zoom", "Zoom this pane", Action::Zoom),
    command("pane.rename", "Name this pane", Action::Name),
    command(
        "pane.orchestrator",
        "Make this the orchestrator, or end that",
        Action::Lead,
    ),
    command("pane.copy", "Copy what is selected", Action::Copy),
    command("panel.notifications", "Notifications", Action::Notices),
    command(
        "editor.messages",
        "Messages of this editor",
        Action::Messages,
    ),
    command(
        "editor.colours",
        "Finer colours for this file",
        Action::Colours,
    ),
    command("editor.setup", "Setup of the editor", Action::Setup),
    command("editor.restart", "Restart the editor", Action::Restart),
    command("pane.close", "Close this pane", Action::Close),
    command("panel.hidden", "Bring back a hidden pane", Action::Hidden),
    command("tab.new", "New tab", Action::NewTab),
    command("project.new", "New project", Action::NewProject),
    command(
        "project.open",
        "Open a folder as a project",
        Action::OpenFolder,
    ),
    command("tab.close", "Close this tab", Action::CloseTab),
    command(
        "project.archive",
        "Archive this project",
        Action::ArchiveProject,
    ),
    command("panel.archived", "Archived projects", Action::Archived),
    command(
        "project.remove",
        "Remove this project",
        Action::RemoveProject,
    ),
    command("tab.next", "Next tab", Action::NextTab),
    command("tab.previous", "Previous tab", Action::PreviousTab),
    command("panel.open", "Find anything", Action::Find),
    command("pick.files", "Find a file", Action::Files),
    command("pick.text", "Find text in all files", Action::Text),
    command(
        "pick.symbols",
        "Find a symbol in the project",
        Action::Pick(PickSource::Symbols),
    ),
    command(
        "pick.outline",
        "Symbols of this file",
        Action::Pick(PickSource::Outline),
    ),
    command(
        "pick.diagnostics",
        "Errors and warnings",
        Action::Pick(PickSource::Diagnostics),
    ),
    command("pick.changed", "Changed files", Action::Changed),
    command("pick.list", "The quickfix or location list", Action::List),
    command("theme.choose", "Change the theme", Action::Theme),
    command("sidebar.toggle", "Sidebar on or off", Action::Sidebar),
    command("project.fold", "Fold or open this project", Action::Fold),
    command("project.up", "Move this project up", Action::ProjectUp),
    command(
        "project.down",
        "Move this project down",
        Action::ProjectDown,
    ),
    command(
        "project.top",
        "Fix this project to the top, or end that",
        Action::ProjectTop,
    ),
    command(
        "project.bottom",
        "Move this project to the bottom, or back up",
        Action::ProjectBottom,
    ),
    command(
        "project.local",
        "Make this project local, or end that",
        Action::Local,
    ),
    command("settings.show", "Open the settings", Action::Settings),
    command(
        "settings.open",
        "Open the settings file",
        Action::SettingsFile,
    ),
    command("keys.open", "Open the keys file", Action::Keys),
    // Nobody looks for these in the panel, so they come last.
    command(
        "pane.focus direction=left",
        "Go to the pane on the left",
        Action::Focus(Left),
    ),
    command(
        "pane.focus direction=right",
        "Go to the pane on the right",
        Action::Focus(Right),
    ),
    command(
        "pane.focus direction=up",
        "Go to the pane above",
        Action::Focus(Up),
    ),
    command(
        "pane.focus direction=down",
        "Go to the pane below",
        Action::Focus(Down),
    ),
];

/// The one that this text calls.
pub fn find(call: &str) -> Option<&'static Command> {
    let call: Vec<_> = call.split_whitespace().collect();
    let call = call.join(" ");
    COMMANDS.iter().find(|command| command.call == call)
}

/// Of this action, for a person.
pub fn says(action: Action) -> &'static str {
    let mut commands = COMMANDS.iter();
    let command = commands.find(|command| command.action == action);
    command.map_or("", |command| command.says)
}
