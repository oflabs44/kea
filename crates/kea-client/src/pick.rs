//! A picker of the server, for a window that shows its rows.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use kea_protocol::client::{Ask, PickSource, Picked, Query};
use kea_protocol::state::ProjectId;
use kea_protocol::worker::Done;
use tokio::sync::{mpsc, watch};

use crate::task::{Job, Shared};
use crate::{Connection, Error};

/// Counts pickers and their queries together, so that each has a number of its own.
static LAST: AtomicU64 = AtomicU64::new(0);

/// A search that is open. It closes when this is dropped, unless another one took its place meanwhile.
pub struct Pick {
    id: u64,
    /// Of the last query.
    number: u64,
    jobs: mpsc::UnboundedSender<Job>,
    rows: watch::Receiver<Option<Picked>>,
    shared: Arc<Shared>,
}

impl Connection {
    /// Opens a picker. A connection has one, so it takes the place of the one before.
    pub async fn pick(
        &self,
        source: PickSource,
        project: Option<ProjectId>,
    ) -> Result<Pick, Error> {
        let id = LAST.fetch_add(1, Relaxed) + 1;
        let (tell, rows) = watch::channel(None);
        // First, so that this also closes one whose answer nobody waited for.
        let pick = Pick {
            id,
            number: id,
            jobs: self.jobs.clone(),
            rows,
            shared: self.shared.clone(),
        };
        let ask = Ask::OpenPick {
            source,
            project,
            all: false,
        };
        let Done {} = crate::task::read(
            self.wait(|answer| Job::Pick {
                id,
                ask,
                rows: tell,
                answer,
            })
            .await?,
        )?;
        Ok(pick)
    }
}

impl Pick {
    /// What the field has, and which rows the window shows. The rows of queries before this one do not come any more.
    pub fn ask(&mut self, text: String, first: u64, rows: u64) {
        self.number = LAST.fetch_add(1, Relaxed) + 1;
        let query = Query {
            number: self.number,
            text,
            first,
            rows,
        };
        let _ = self.jobs.send(Job::Query(self.id, query));
    }

    /// Waits for the next rows of the last query. It can be dropped at any moment without losing them.
    pub async fn next(&mut self) -> Result<Picked, Error> {
        loop {
            if self.rows.changed().await.is_err() {
                return Err(self.shared.ended());
            }
            let rows = self.rows.borrow_and_update();
            if let Some(picked) = rows.as_ref().filter(|rows| rows.number == self.number) {
                return Ok(picked.clone());
            }
        }
    }
}

impl Drop for Pick {
    fn drop(&mut self) {
        let _ = self.jobs.send(Job::ClosePick(self.id));
    }
}
