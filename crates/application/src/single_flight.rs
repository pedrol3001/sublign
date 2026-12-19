use std::{collections::HashMap, future::Future, sync::Arc};

use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use tokio::sync::Mutex;

type Flight<T> = Shared<BoxFuture<'static, Option<T>>>;

/// Lets callers that want the same thing at the same time share the work.
///
/// Players ask again when a subtitle takes long, and several requests arrive
/// when a video starts. The work runs in a task of its own, so it goes on when
/// the player gives up: the next try then finds the result in the cache.
pub(crate) struct SingleFlight<T> {
    flights: Arc<Mutex<HashMap<String, Flight<T>>>>,
}

impl<T: Clone + Send + Sync + 'static> SingleFlight<T> {
    pub fn new() -> Self {
        Self {
            flights: Arc::default(),
        }
    }

    /// `None` means that the work panicked.
    pub async fn run<F>(&self, key: String, work: impl FnOnce() -> F) -> Option<T>
    where
        F: Future<Output = T> + Send + 'static,
    {
        let flight = {
            let mut flights = self.flights.lock().await;
            if let Some(flight) = flights.get(&key) {
                flight.clone()
            } else {
                let task = tokio::spawn(work());
                let flight = async move { task.await.ok() }.boxed().shared();
                flights.insert(key.clone(), flight.clone());
                let (all, landing) = (Arc::clone(&self.flights), flight.clone());
                tokio::spawn(async move {
                    landing.await;
                    all.lock().await.remove(&key);
                });
                flight
            }
        };
        flight.await
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn simultaneous_callers_share_one_computation() {
        let flights = SingleFlight::new();
        let runs = Arc::new(AtomicUsize::new(0));
        let call = || {
            let runs = Arc::clone(&runs);
            flights.run("key".into(), move || async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                runs.fetch_add(1, Ordering::SeqCst)
            })
        };
        let results = futures::future::join_all([call(), call(), call()]).await;
        assert_eq!(results, [Some(0), Some(0), Some(0)]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(call().await, Some(1), "a later call starts over");
    }

    #[tokio::test(start_paused = true)]
    async fn work_goes_on_when_the_caller_leaves() {
        let flights = SingleFlight::new();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let work = || async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            sender.send(()).unwrap();
        };
        let call = flights.run("key".into(), work);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), call)
                .await
                .is_err()
        );
        receiver.await.unwrap();
    }

    #[tokio::test]
    async fn a_panic_does_not_block_the_key() {
        let flights = SingleFlight::<u8>::new();
        assert_eq!(
            flights.run("key".into(), || async { panic!("boom") }).await,
            None
        );
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(flights.run("key".into(), || async { 1 }).await, Some(1));
    }
}
