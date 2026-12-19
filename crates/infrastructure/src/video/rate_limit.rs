use std::{collections::VecDeque, time::Duration};

use tokio::{
    sync::Mutex,
    time::{Instant, sleep_until},
};

/// Lets through a number of requests per minute, and makes the rest wait.
#[derive(Debug)]
pub(super) struct RateLimiter {
    per_minute: usize,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    sent: VecDeque<Instant>,
    blocked_until: Option<Instant>,
}

const WINDOW: Duration = Duration::from_mins(1);

impl RateLimiter {
    pub fn new(per_minute: usize) -> Self {
        Self {
            per_minute: per_minute.max(1),
            state: Mutex::default(),
        }
    }

    /// Waits until the next request may be sent, and counts it.
    pub async fn acquire(&self) {
        // Kept locked while waiting, which puts the others in a fair queue.
        let mut state = self.state.lock().await;
        // Nothing is forgotten before the wait is over, because the caller can
        // give up while waiting.
        if let Some(until) = state.blocked_until {
            sleep_until(until).await;
            state.blocked_until = None;
        }
        while state
            .sent
            .front()
            .is_some_and(|sent| sent.elapsed() >= WINDOW)
        {
            state.sent.pop_front();
        }
        if state.sent.len() >= self.per_minute
            && let Some(oldest) = state.sent.front().copied()
        {
            sleep_until(oldest + WINDOW).await;
            state.sent.pop_front();
        }
        state.sent.push_back(Instant::now());
    }

    /// Holds back all requests, after the server said that there were too many.
    pub async fn block_for(&self, wait: Duration) {
        self.state.lock().await.blocked_until = Some(Instant::now() + wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_request_over_the_limit_waits_for_the_window() {
        let limiter = RateLimiter::new(3);
        let started = Instant::now();
        for _ in 0..3 {
            limiter.acquire().await;
        }
        assert_eq!(started.elapsed(), Duration::ZERO);
        limiter.acquire().await;
        assert!(started.elapsed() >= WINDOW);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_gives_up_does_not_lift_the_block() {
        let limiter = RateLimiter::new(100);
        limiter.block_for(Duration::from_secs(7)).await;
        let started = Instant::now();
        let impatient = tokio::time::timeout(Duration::from_secs(1), limiter.acquire()).await;
        assert!(impatient.is_err());
        limiter.acquire().await;
        assert!(started.elapsed() >= Duration::from_secs(7));
    }

    #[tokio::test(start_paused = true)]
    async fn a_block_holds_back_the_next_request() {
        let limiter = RateLimiter::new(100);
        limiter.block_for(Duration::from_secs(7)).await;
        let started = Instant::now();
        limiter.acquire().await;
        assert!(started.elapsed() >= Duration::from_secs(7));
    }
}
