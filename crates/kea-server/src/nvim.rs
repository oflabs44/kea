//! The connection to one Neovim: requests, and the picture that it draws. It knows no panes.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_nvim::rpc::{self, Message, Reader};
use kea_nvim::screen::Screen;
use kea_nvim::{Value, field};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, timeout};

/// How long Neovim may do something else, such as a long search, before a request gives up.
const SILENT: Duration = Duration::from_secs(5);
/// The pause between two looks whether Neovim waits for a key.
const LOOK: Duration = Duration::from_millis(100);

/// Why a request has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// Neovim waits for a key: the rest of a sequence (after `g`), or an answer to a question. Until
    /// then it does only a few requests (`:help api-fast`).
    Waits,
    Silent,
    /// The connection ended, and most likely Neovim too.
    Gone,
    /// Neovim did it, and it failed.
    Refused(String),
}

/// `editor.lua` raises it when somebody must end a command before Neovim can draw.
const WAITS: &str = "kea_waits";

impl Trouble {
    pub fn of(why: String) -> Trouble {
        match why.contains(WAITS) {
            true => Trouble::Waits,
            false => Trouble::Refused(why),
        }
    }
}

type Reply = oneshot::Sender<Result<Value, Trouble>>;

/// What the last `kea_panes` of `editor.lua` said, as it came. `None`: nothing yet, so the setup of
/// the person is not done.
pub type Said = Option<Vec<Value>>;

#[derive(Clone)]
pub struct Nvim {
    shared: Arc<Shared>,
    /// What this Neovim said about its panes. It ends with the connection.
    pub said: watch::Receiver<Said>,
}

struct Shared {
    out: mpsc::UnboundedSender<Vec<u8>>,
    open: Mutex<Open>,
    screen: Mutex<Screen>,
}

/// The requests that wait for their answer.
enum Open {
    Live {
        last: u32,
        waiting: BTreeMap<u32, Reply>,
    },
    /// The connection ended.
    Over,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Nvim {
    /// Talks over this connection, until it ends or the last copy of what this gives is gone.
    pub fn over(stream: UnixStream) -> Nvim {
        let (mut from, mut to) = stream.into_split();
        let (out, mut frames) = mpsc::unbounded_channel::<Vec<u8>>();
        let (tell, said) = watch::channel(None);
        let shared = Arc::new(Shared {
            out,
            open: Mutex::new(Open::Live {
                last: 0,
                waiting: BTreeMap::new(),
            }),
            screen: Mutex::default(),
        });
        let reads = Arc::downgrade(&shared);
        tokio::spawn(async move {
            let read = async {
                let mut reader = Reader::default();
                let mut bytes = vec![0; 64 << 10];
                loop {
                    let n = from.read(&mut bytes).await?;
                    let Some(shared) = reads.upgrade().filter(|_| n > 0) else {
                        return Ok::<_, io::Error>(());
                    };
                    reader.push(&bytes[..n]);
                    for message in reader.read()? {
                        shared.hear(message, &tell);
                    }
                }
            };
            let write = async {
                while let Some(frame) = frames.recv().await {
                    to.write_all(&frame).await?;
                }
                Ok::<_, io::Error>(())
            };
            // Either end is the end of both.
            let _ = tokio::select! {
                ended = read => ended,
                ended = write => ended,
            };
            if let Some(shared) = reads.upgrade() {
                // Whoever waits hears it, because its reply is dropped.
                *lock(&shared.open) = Open::Over;
            }
        });
        Nvim { shared, said }
    }

    /// The picture, as far as Neovim sent it.
    pub fn screen<R>(&self, look: impl FnOnce(&Screen) -> R) -> R {
        look(&lock(&self.shared.screen))
    }

    /// Sends at once, and gives what waits for the answer. For one of the few requests that Neovim
    /// always does, or one that may wait for ever.
    pub fn send(
        &self,
        method: &str,
        params: Vec<Value>,
    ) -> impl Future<Output = Result<Value, Trouble>> + use<> {
        let (reply, answer) = oneshot::channel();
        if let Open::Live { last, waiting } = &mut *lock(&self.shared.open) {
            *last = last.wrapping_add(1);
            waiting.insert(*last, reply);
            // In the lock, so that the numbers go out in order.
            let _ = self.shared.out.send(rpc::request(*last, method, params));
        }
        async move { answer.await.unwrap_or(Err(Trouble::Gone)) }
    }

    pub fn tell(&self, method: &str, params: Vec<Value>) {
        let _ = self.shared.out.send(rpc::notice(method, params));
    }

    /// The same for one of the few requests that Neovim always does. Only one that is stuck, as in a
    /// loop without an end, does not answer in time. It can still do it later.
    pub async fn send_soon(&self, method: &str, params: Vec<Value>) -> Result<Value, Trouble> {
        let answer = timeout(SILENT, self.send(method, params)).await;
        answer.unwrap_or(Err(Trouble::Silent))
    }

    /// Whether Neovim waits for a key. Neovim 0.14 does requests while it shows a long message until
    /// Enter (the mode `r`), but draws no window then.
    pub async fn waits(&self) -> Result<bool, Trouble> {
        let mode = self.send_soon("nvim_get_mode", vec![]).await?;
        let name = field(&mode, "mode").and_then(Value::as_str);
        let message = name.is_some_and(|name| name.starts_with('r'));
        Ok(message || field(&mode, "blocking").and_then(Value::as_bool) == Some(true))
    }

    /// Whether its setup asks something: it waits for a key, or for a line (`input()`).
    pub async fn asks(&self) -> Result<bool, Trouble> {
        let mode = self.send_soon("nvim_get_mode", vec![]).await?;
        let name = field(&mode, "mode").and_then(Value::as_str);
        Ok(name.is_some_and(|name| name.starts_with('c')) || self.waits().await?)
    }

    /// Refuses while Neovim waits for a key.
    pub async fn is_free(&self) -> Result<(), Trouble> {
        match self.waits().await? {
            true => Err(Trouble::Waits),
            false => Ok(()),
        }
    }

    /// Asks for something that Neovim does only while it waits for no key, and never waits longer
    /// than Neovim may. Neovim runs the keys that it has first.
    pub async fn ask(&self, method: &str, params: Vec<Value>) -> Result<Value, Trouble> {
        self.is_free().await?;
        self.ask_now(method, params).await
    }

    /// The same without a look before it. So Neovim has the request in any case, and can still do it
    /// after [`Trouble::Waits`] and [`Trouble::Silent`].
    pub async fn ask_now(&self, method: &str, params: Vec<Value>) -> Result<Value, Trouble> {
        let answer = self.send(method, params);
        tokio::pin!(answer);
        let until = Instant::now() + SILENT;
        loop {
            tokio::select! {
                answer = &mut answer => return answer,
                () = sleep(LOOK) => {}
            }
            // A mapping or an autocommand can ask a question only now.
            if self.waits().await? {
                return Err(Trouble::Waits);
            }
            if Instant::now() > until {
                return Err(Trouble::Silent);
            }
        }
    }

    /// Calls a function of `editor.lua`.
    pub async fn lua(&self, name: &str, args: Vec<Value>) -> Result<Value, Trouble> {
        self.ask("nvim_exec_lua", lua(name, args)).await
    }
}

/// The parameters of `nvim_exec_lua` for a function of `editor.lua`.
pub fn lua(name: &str, args: Vec<Value>) -> Vec<Value> {
    let code = format!("return kea_editor.{name}(...)");
    vec![code.into(), Value::Array(args)]
}

impl Shared {
    fn hear(&self, message: Message, tell: &watch::Sender<Said>) {
        match message {
            Message::Answer { id, result } => {
                if let Open::Live { waiting, .. } = &mut *lock(&self.open)
                    && let Some(reply) = waiting.remove(&id)
                {
                    let _ = reply.send(result.map_err(Trouble::of));
                }
            }
            Message::Notice { name, args } if name == "redraw" => {
                lock(&self.screen).redraw(&args);
            }
            Message::Notice { name, args } if name == "kea_panes" => {
                tell.send_replace(Some(args));
            }
            Message::Notice { .. } | Message::Other => {}
        }
    }
}
