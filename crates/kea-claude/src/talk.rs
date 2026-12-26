//! What a Claude Code hears and asks, once it is in: JSON-RPC 2.0 in the way of MCP.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kea_protocol::state::PaneId;
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, interval, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::label::Label;
use crate::{Checked, Kea, Shared, words};

pub type Socket = WebSocketStream<TcpStream>;

/// Every Claude Code takes this version of MCP, also an old one.
const VERSION: &str = "2024-11-05";
const DIAGNOSTICS: &str = "getDiagnostics";

/// How often the other side is asked if it is still there, and how long it may be silent.
const PING: Duration = Duration::from_secs(30);
const SILENT: Duration = Duration::from_secs(75);
/// How long a message may take to go out.
const WRITE: Duration = Duration::from_secs(10);
/// So many questions of one client can wait for an answer. Claude Code asks one after the other.
const QUESTIONS: usize = 8;

// JSON-RPC 2.0.
const NO_JSON: i64 = -32700;
const NO_REQUEST: i64 = -32600;
const NO_METHOD: i64 = -32601;
const WRONG_PARAMS: i64 = -32602;

/// Keeps the notice of what the person sees in the project of this pane. A Claude Code that Kea finds in no pane
/// hears of no editor, because nobody knows which project it is for.
async fn follow<K: Kea>(
    shared: Arc<Shared<K>>,
    pane: Option<PaneId>,
    tell: watch::Sender<Option<Arc<str>>>,
) {
    let (kea, panes) = (&shared.kea, &shared.panes);
    let _inside = pane.map(|pane| panes.connected(pane));
    let (mut changes, mut others) = (kea.changes(), panes.changes());
    let mut last = None;
    loop {
        changes.borrow_and_update();
        others.borrow_and_update();
        let seen = pane.and_then(|pane| kea.seen_from(pane));
        let label = pane.map_or(Label::Claude, |pane| panes.label(pane));
        let now = Some((seen, label));
        if last != now {
            let seen = now.as_ref().and_then(|(seen, _)| seen.as_ref());
            let view = match seen {
                Some(seen) if seen.selection.is_some() => kea.clone().show(seen.pane).await,
                _ => None,
            };
            let notice = words::notice("selection_changed", words::shown(seen, view, label));
            tell.send_replace(Some(notice.to_string().into()));
            last = now;
        }
        tokio::select! {
            changed = changes.changed() => if changed.is_err() {
                return;
            },
            _ = others.changed() => {}
        }
    }
}

/// Until one of the two leaves.
pub async fn talk<K: Kea>(mut socket: Socket, shared: Arc<Shared<K>>) {
    let (tell, mut shown) = watch::channel(None);
    let mut following = JoinSet::new();
    let mut told: Option<Arc<str>> = None;
    let mut pane = None;
    let mut questions = JoinSet::new();
    let mut ping = interval(PING);
    let mut heard = Instant::now();
    loop {
        let message = tokio::select! {
            message = socket.next() => {
                heard = Instant::now();
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(_) | Err(_)) | None => return,
                };
                match read(text.as_str()) {
                    Heard::Connected(process) => {
                        pane = shared.kea.pane_of(process);
                        // The one of an earlier hello ends.
                        following.shutdown().await;
                        following.spawn(follow(shared.clone(), pane, tell.clone()));
                        continue;
                    }
                    Heard::Nothing => continue,
                    Heard::Request(answer) => Message::text(answer.to_string()),
                    Heard::Listens(answer) => {
                        told = None;
                        shown.mark_changed();
                        Message::text(answer.to_string())
                    }
                    Heard::Question { id, .. } if questions.len() >= QUESTIONS => {
                        let why = words::failure("too many questions at the same time");
                        Message::text(result(&id, why).to_string())
                    }
                    Heard::Question { id, question } => {
                        let shared = shared.clone();
                        questions.spawn(async move {
                            result(&id, answer(shared.kea.clone(), question, pane).await)
                        });
                        continue;
                    }
                }
            }
            Some(Ok(answer)) = questions.join_next() => Message::text(answer.to_string()),
            Ok(()) = shown.changed() => {
                let now = shown.borrow_and_update().clone();
                match now {
                    Some(now) if told.as_ref() != Some(&now) => {
                        told = Some(now.clone());
                        Message::text(&*now)
                    }
                    _ => continue,
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENT {
                    return;
                }
                Message::Ping(Default::default())
            }
        };
        if !matches!(timeout(WRITE, socket.send(message)).await, Ok(Ok(()))) {
            return;
        }
    }
}

enum Heard {
    /// Claude Code says its process.
    Connected(u32),
    /// A notice that needs nothing.
    Nothing,
    /// A request, with its answer.
    Request(Value),
    /// The last request of a Claude Code that connects, with its answer. It loses each notice from before that.
    Listens(Value),
    Question {
        id: Value,
        question: Question,
    },
}

/// A question about diagnostics.
struct Question {
    file: Option<String>,
    asks: Asks,
}

/// Who asks. Claude Code itself does so around each edit, and goes on without the answer when it comes late.
#[derive(Clone, Copy)]
enum Asks {
    /// The model called the tool. It waits.
    Model,
    /// Claude Code compares what it hears before an edit, and waits 0.5 seconds for it.
    BeforeEdit,
    /// With this, and waits 2 seconds.
    AfterEdit,
}

impl Asks {
    fn wait(self) -> Option<Duration> {
        match self {
            Asks::Model => None,
            Asks::BeforeEdit => Some(Duration::from_millis(350)),
            Asks::AfterEdit => Some(Duration::from_millis(1700)),
        }
    }
}

fn read(text: &str) -> Heard {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return Heard::Request(error(&Value::Null, NO_JSON, "this is no JSON"));
    };
    let id = &message["id"];
    let method = match (message["jsonrpc"].as_str(), message["method"].as_str()) {
        (Some("2.0"), Some(method)) if id.is_null() || id.is_string() || id.is_number() => method,
        _ => return Heard::Request(error(&Value::Null, NO_REQUEST, "this is no request")),
    };
    let params = &message["params"];
    if message.get("id").is_none() {
        let process = params["pid"].as_u64().and_then(|pid| pid.try_into().ok());
        return match (method, process) {
            ("ide_connected", Some(process)) => Heard::Connected(process),
            _ => Heard::Nothing,
        };
    }
    Heard::Request(match method {
        "initialize" => result(
            id,
            json!({
                "protocolVersion": VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "Kea", "version": env!("CARGO_PKG_VERSION") },
            }),
        ),
        "ping" => result(id, json!({})),
        "tools/list" => return Heard::Listens(result(id, json!({ "tools": [tool()] }))),
        "tools/call" if params["name"] == DIAGNOSTICS => {
            let none = Map::new();
            let args = params["arguments"].as_object().unwrap_or(&none);
            let by_model = !params["_meta"]["claudecode/toolUseId"].is_null();
            let (file, asks) = match args.get("uri") {
                None | Some(Value::Null) => (None, Asks::AfterEdit),
                Some(Value::String(uri)) => (Some(uri.clone()), Asks::BeforeEdit),
                Some(_) => return Heard::Request(error(id, WRONG_PARAMS, "`uri` is a text")),
            };
            let asks = if by_model { Asks::Model } else { asks };
            let id = id.clone();
            let question = Question { file, asks };
            return Heard::Question { id, question };
        }
        // Claude Code also calls `closeAllDiffTabs`, whether it is in the list or not.
        "tools/call" => error(id, WRONG_PARAMS, "there is no such tool"),
        _ => error(id, NO_METHOD, "there is no such method"),
    })
}

async fn answer<K: Kea>(kea: Arc<K>, question: Question, pane: Option<PaneId>) -> Value {
    let of = match (&question.file, pane) {
        (Some(uri), _) => match words::path(uri) {
            Some(file) => Checked::File(file),
            None => return words::failure("`uri` must be a whole path, such as file:///srv/a.rs"),
        },
        (None, Some(pane)) => Checked::ProjectOf(pane),
        (None, None) => {
            let why = "Kea does not know which pane this Claude Code runs in, so give a `uri`";
            return words::failure(why);
        }
    };
    match kea.diagnostics(of, question.asks.wait()).await {
        Ok((diagnosis, notices)) => words::diagnosis(diagnosis, notices),
        Err(why) => words::failure(&why),
    }
}

/// The name is the only one that Claude Code gives to its model, beside one for notebooks.
fn tool() -> Value {
    json!({
        "name": DIAGNOSTICS,
        "description": "The errors and warnings of the language servers in the person's editor, for the files that \
                        it has open",
        "inputSchema": {
            "type": "object",
            "properties": {
                "uri": {
                    "type": "string",
                    "description": "Only this file, such as file:///srv/shop/cart.rs. Without it: the whole project",
                },
            },
        },
    })
}

fn result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: &Value, code: i64, why: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": why } })
}
