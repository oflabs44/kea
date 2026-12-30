//! What a caller of another machine may do here. It may do all, until the person limits its machine in the settings of
//! this one. One table says the level that each command and each request needs. A guard against mistakes, not a wall.

use kea_protocol::client::{Ask, Level};

/// Of a command. What this does not name needs everything, so a new command and each one of a plugin do.
pub fn of_command(name: &str) -> Level {
    match name {
        // Names, status, and messages. Of a local project here not even the name: see `hears.rs`. `message.list` gives such a caller only its own messages.
        "agent.list" | "project.list" | "project.show" | "plugin.list" | "message.send"
        | "message.list" => Level::Message,
        // What is on the screen of a pane, and what its agent said and did.
        "pane.capture" | "image.list" | "conversation.show" | "pane.wait" | "editor.show"
        | "editor.read" | "editor.diagnostics" | "editor.messages" | "task.list" => Level::Read,
        _ => Level::Control,
    }
}

/// Of a request. A call of a command has the level of that command.
pub fn of_ask(ask: &Ask) -> Level {
    match ask {
        Ask::Caller(_) | Ask::ListCommands {} | Ask::DescribeCommand { .. } | Ask::Unknown => {
            Level::Message
        }
        Ask::CallCommand { command, .. } => of_command(command),
        // The state has the titles of programs, comments on lines of files, and questions.
        Ask::GetState {}
        | Ask::Subscribe { .. }
        | Ask::SubscribeAccount { .. }
        | Ask::Attach { .. }
        | Ask::Earlier { .. }
        | Ask::Image { .. }
        | Ask::AttachEditor { .. } => Level::Read,
        // It searches in the text of files.
        // A caller of another machine can do neither, whatever its level: see `connection.rs`.
        Ask::OpenPick { .. }
        | Ask::Lend(_)
        | Ask::Join { .. }
        | Ask::Connections { .. }
        | Ask::Peek { .. }
        | Ask::Connect { .. }
        | Ask::BeginDrop { .. }
        | Ask::SendDrop { .. }
        | Ask::LinkPiece { .. } => Level::Control,
    }
}
