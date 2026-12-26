//! What a person can do in the window: the one table of all actions. The keys file calls them by their
//! names. Those that the server has too have its names (`kea commands`).

use kea_client::Direction::{self, Down, Left, Right, Up};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Split(Direction),
    Focus(Direction),
    Close,
    NewTab,
    /// Opens the panel with the folders of the machine, to make a project from one.
    OpenFolder,
    NextTab,
    PreviousTab,
    /// Copies what is selected in the pane.
    Copy,
    /// Shows what the editor of the pane said, as a list.
    Messages,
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
    /// Opens the panel with the hidden panes of the project.
    Hidden,
    /// Goes to the next agent that waits for the person.
    NextWaiting,
    /// Writes the file and the selected lines into the prompt of the agent.
    Mention,
    /// Opens the field for the name of the pane, in its title.
    Name,
    /// One pane fills the tab, or all have their places again.
    Zoom,
    /// Opens the panel with the themes.
    Theme,
    /// Shows the sidebar, or takes it away.
    Sidebar,
    /// Folds the project, or opens it.
    Fold,
    /// Opens the settings file of the window in an editor.
    Settings,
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
        "editor.mention",
        "Mention the selection to the agent",
        Action::Mention,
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
    command("pane.copy", "Copy what is selected", Action::Copy),
    command(
        "editor.messages",
        "Messages of this editor",
        Action::Messages,
    ),
    command("editor.setup", "Setup of the editor", Action::Setup),
    command("editor.restart", "Restart the editor", Action::Restart),
    command("pane.close", "Close this pane", Action::Close),
    command("panel.hidden", "Bring back a hidden pane", Action::Hidden),
    command("tab.new", "New tab", Action::NewTab),
    command(
        "project.open",
        "Open a folder as a project",
        Action::OpenFolder,
    ),
    command("tab.next", "Next tab", Action::NextTab),
    command("tab.previous", "Previous tab", Action::PreviousTab),
    command("panel.open", "Find anything", Action::Find),
    command("pick.files", "Find a file", Action::Files),
    command("pick.text", "Find text in all files", Action::Text),
    command("theme.choose", "Change the theme", Action::Theme),
    command("sidebar.toggle", "Sidebar on or off", Action::Sidebar),
    command("project.fold", "Fold this project", Action::Fold),
    command("settings.open", "Open the settings file", Action::Settings),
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

/// The one that this text calls. An error is for the person.
pub fn find(call: &str) -> Result<&'static Command, String> {
    let words: Vec<_> = call.split_whitespace().collect();
    let Some(name) = words.first() else {
        return Err("a command is missing".to_owned());
    };
    let same_name = |command: &&Command| command.call.split(' ').next() == Some(*name);
    let calls: Vec<_> = COMMANDS.iter().filter(same_name).collect();
    let found = calls.iter().find(|command| command.call == words.join(" "));
    if let Some(command) = found {
        return Ok(command);
    }
    let takes: Vec<_> = calls
        .iter()
        .filter_map(|command| Some(command.call.split_once(' ')?.1))
        .collect();
    Err(match (calls.is_empty(), takes.is_empty()) {
        (true, _) => format!("there is no command '{name}'"),
        (false, true) => format!("'{name}' takes no argument"),
        (false, false) => format!("'{name}' needs one of {}", takes.join(", ")),
    })
}
