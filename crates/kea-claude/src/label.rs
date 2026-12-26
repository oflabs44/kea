//! Who shows the person the file that their Claude Code hears of, and what the plugin of Kea shows.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::state::{PaneId, Seen};
use kea_protocol::text::Text;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::sleep;

use crate::Kea;

/// One question of the plugin waits so long. It ends one that a killed Claude Code left behind.
const ASKED: Duration = Duration::from_secs(60);
/// The plugin asks again within this time. It starts a program for that.
const AGAIN: Duration = Duration::from_secs(2);

/// Who shows the file while nothing is selected.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// Claude Code itself, inside its input, from the file that it hears of.
    Claude,
    /// The plugin of Kea, above the input, as long as it asks. Claude Code then hears of no file, and shows none.
    /// When the plugin is gone or fails, it asks no more, and that alone is the way back.
    Plugin,
}

/// What the plugin shows, and may tell the model. The same as the link tells Claude Code.
#[derive(Default, PartialEq, Eq)]
pub struct Shown {
    /// The file, and the lines when some are selected, such as `/srv/shop/cart.rs:12-20`. Empty: nothing.
    pub label: String,
    pub file: Option<String>,
    /// The line of the cursor, when nothing is selected.
    pub line: Option<u64>,
}

impl Shown {
    fn new(seen: Option<Seen>) -> Shown {
        let Some(Seen {
            file: Text::Utf8(file),
            cursor,
            selection,
            ..
        }) = seen
        else {
            return Shown::default();
        };
        let lines = selection.map(|range| {
            let (one, other) = (range.start.line, range.end.line);
            match (one.min(other), one.max(other)) {
                (first, last) if first == last => format!(":{first}"),
                (first, last) => format!(":{first}-{last}"),
            }
        });
        Shown {
            line: (cursor.filter(|_| lines.is_none())).map(|at| at.line),
            label: format!("{file}{}", lines.unwrap_or_default()),
            file: Some(file),
        }
    }
}

/// Who is in a pane.
#[derive(Clone, Copy)]
enum Who {
    /// A Claude Code that is connected.
    Claude,
    /// A plugin that asks.
    Plugin,
}

#[derive(Default)]
struct Count {
    claudes: usize,
    plugins: usize,
}

impl Count {
    fn of(&mut self, who: Who) -> &mut usize {
        match who {
            Who::Claude => &mut self.claudes,
            Who::Plugin => &mut self.plugins,
        }
    }
}

/// Who is in each pane.
#[derive(Clone, Default)]
pub struct Panes(Arc<watch::Sender<BTreeMap<PaneId, Count>>>);

/// Somebody is in the pane until this is dropped.
pub struct Inside {
    panes: Panes,
    pane: PaneId,
    who: Who,
}

impl Panes {
    /// A Claude Code of this pane is connected.
    pub fn connected(&self, pane: PaneId) -> Inside {
        self.enter(pane, Who::Claude)
    }

    fn enter(&self, pane: PaneId, who: Who) -> Inside {
        (self.0).send_modify(|panes| *panes.entry(pane).or_default().of(who) += 1);
        let panes = self.clone();
        Inside { panes, pane, who }
    }

    fn leave(&self, pane: PaneId, who: Who) {
        self.0.send_modify(|panes| {
            let count = panes.entry(pane).or_default();
            *count.of(who) -= 1;
            if count.claudes == 0 && count.plugins == 0 {
                panes.remove(&pane);
            }
        });
    }

    /// Wakes up when somebody comes or goes.
    pub fn changes(&self) -> watch::Receiver<impl Sized + use<>> {
        self.0.subscribe()
    }

    pub fn label(&self, pane: PaneId) -> Label {
        match self.0.borrow().get(&pane) {
            Some(Count { plugins: 1.., .. }) => Label::Plugin,
            Some(_) | None => Label::Claude,
        }
    }

    /// Nothing without a Claude Code that is connected: then the link tells nobody either.
    fn shown<K: Kea>(&self, kea: &K, pane: PaneId) -> Shown {
        let is_connected = (self.0.borrow().get(&pane)).is_some_and(|count| count.claudes > 0);
        Shown::new(is_connected.then(|| kea.seen_from(pane)).flatten())
    }

    /// With `known`, the label that the plugin shows, it waits for another one, and the label is the plugin's.
    pub async fn sees<K: Kea>(&self, kea: &K, pane: PaneId, known: Option<String>) -> Shown {
        let Some(known) = known else {
            return self.shown(kea, pane);
        };
        let _asks = self.enter(pane, Who::Plugin);
        let (mut changes, mut others) = (kea.changes(), self.changes());
        let end = sleep(ASKED);
        tokio::pin!(end);
        loop {
            changes.borrow_and_update();
            others.borrow_and_update();
            let shown = self.shown(kea, pane);
            if shown.label != known {
                return shown;
            }
            tokio::select! {
                Ok(()) = changes.changed() => {}
                Ok(()) = others.changed() => {}
                () = &mut end => return shown,
            }
        }
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        let (panes, pane, who) = (self.panes.clone(), self.pane, self.who);
        match (who, Handle::try_current()) {
            // Between two questions the label stays where it is.
            (Who::Plugin, Ok(runtime)) => drop(runtime.spawn(async move {
                sleep(AGAIN).await;
                panes.leave(pane, who);
            })),
            (Who::Claude, _) | (Who::Plugin, Err(_)) => panes.leave(pane, who),
        }
    }
}
