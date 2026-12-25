//! Who may come in. Every program of this machine can reach the port, also a web page in a browser and the
//! programs of other users, so nobody hears anything before they showed the token of the lock file.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::accept_hdr_async_with_config;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderMap, HeaderValue, StatusCode, header};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::{Kea, Shared, talk};

const TOKEN: &str = "x-claude-code-ide-authorization";
/// So many can be at the door at the same time, and so many inside. One more is sent away at once. Each needs an
/// open file, and `kea-server` keeps so many free.
const AT_THE_DOOR: usize = 8;
const INSIDE: usize = 32;
/// How long somebody may take to show the token.
const PATIENCE: Duration = Duration::from_secs(5);
/// The longest message of a client. Those of Claude Code have less than 1 KiB.
const MOST: usize = 64 << 10;

pub async fn open<K: Kea>(listener: TcpListener, shared: Arc<Shared<K>>) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return;
    };
    let door = Arc::new(Semaphore::new(AT_THE_DOOR));
    let inside = Arc::new(Semaphore::new(INSIDE));
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // Out of descriptors, most likely: not again at once.
            sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(at_the_door) = door.clone().try_acquire_owned() else {
            continue;
        };
        let (shared, inside) = (shared.clone(), inside.clone());
        tokio::spawn(async move {
            let _ = stream.set_nodelay(true);
            let Ok(Some(socket)) = timeout(PATIENCE, greet(stream, &shared)).await else {
                return;
            };
            drop(at_the_door);
            if let Ok(_place) = inside.try_acquire() {
                talk::talk(socket, shared).await;
            }
        });
    }
}

async fn greet<K>(stream: TcpStream, shared: &Shared<K>) -> Option<talk::Socket> {
    let limits = WebSocketConfig::default()
        .read_buffer_size(4 << 10)
        .write_buffer_size(0)
        .max_message_size(Some(MOST))
        .max_frame_size(Some(MOST));
    let check = |request: &Request, mut response: Response| {
        let headers = request.headers();
        if !may_enter(headers, shared.port, &shared.token) {
            // The same for each reason, and nothing about who is here.
            let mut refusal = ErrorResponse::new(None);
            *refusal.status_mut() = StatusCode::FORBIDDEN;
            return Err(refusal);
        }
        // Claude Code offers this one, and its library wants it back.
        let mcp = HeaderValue::from_static("mcp");
        if headers.get(header::SEC_WEBSOCKET_PROTOCOL) == Some(&mcp) {
            (response.headers_mut()).insert(header::SEC_WEBSOCKET_PROTOCOL, mcp);
        }
        Ok(response)
    };
    accept_hdr_async_with_config(stream, check, Some(limits))
        .await
        .ok()
}

fn may_enter(headers: &HeaderMap, port: u16, token: &str) -> bool {
    // A browser always says from which page it comes, and Claude Code says nothing.
    let from_a_page = headers.contains_key(header::ORIGIN);
    // The name of a web page can be made to lead to this machine. Then the page's name is here.
    let host = only(headers, header::HOST.as_str());
    let is_here = host == Some(format!("127.0.0.1:{port}").as_bytes());
    let has_token = only(headers, TOKEN).is_some_and(|given| is_same(given, token.as_bytes()));
    !from_a_page && is_here && has_token
}

fn only<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a [u8]> {
    let mut all = headers.get_all(name).iter();
    let first = all.next()?;
    all.next().is_none().then_some(first.as_bytes())
}

/// Takes the same time wherever the first other byte is.
fn is_same(given: &[u8], token: &[u8]) -> bool {
    let different = given.iter().zip(token).fold(0, |all, (a, b)| all | (a ^ b));
    given.len() == token.len() && std::hint::black_box(different) == 0
}
