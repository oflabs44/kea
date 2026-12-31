//! Looks on the disk that must not stop the server: a network drive that is gone never answers.

use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

/// A disk that needs longer does not answer.
const ANSWERS: Duration = Duration::from_secs(1);

/// One that does not answer keeps its thread, so there are not more than these.
static PLACES: Semaphore = Semaphore::const_new(64);

/// What `look` gives. `None`: the disk does not answer.
pub async fn look<T: Send + 'static>(look: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let looked = async {
        let place = PLACES.acquire().await;
        let look = move || {
            let _place = place;
            look()
        };
        spawn_blocking(look).await.ok()
    };
    timeout(ANSWERS, looked).await.ok()?
}
