//! Dynamic token-bucket bandwidth limiter.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

#[derive(Debug)]
struct BucketState {
    last_refill: Instant,
    tokens: f64,
    seen_generation: u64,
    last_bps: u64,
}

/// Thread-safe, dynamically reconfigurable token-bucket speed limiter.
///
/// A configured limit of `None` represents unlimited throughput and causes
/// [`SpeedLimiter::acquire`] to return immediately.
#[derive(Debug)]
pub struct SpeedLimiter {
    /// Encoded rate limit: `0` means `None` (unlimited); `n > 0` means `Some(n)` bytes/sec.
    limit_bps: AtomicU64,
    /// Incremented whenever the active rate limit changes so bucket debt resets cleanly.
    generation: AtomicU64,
    state: Mutex<BucketState>,
}

impl SpeedLimiter {
    /// Creates a new [`SpeedLimiter`] wrapped in an [`Arc`].
    ///
    /// When `bytes_per_sec` is `Some(rate)`, the bucket starts empty (`0` tokens) so
    /// initial traffic is paced smoothly at `rate` bytes/sec.
    pub fn new(bytes_per_sec: Option<u64>) -> Arc<Self> {
        let encoded = encode_limit(bytes_per_sec);
        Arc::new(Self {
            limit_bps: AtomicU64::new(encoded),
            generation: AtomicU64::new(0),
            state: Mutex::new(BucketState {
                last_refill: Instant::now(),
                tokens: 0.0,
                seen_generation: 0,
                last_bps: encoded,
            }),
        })
    }

    /// Updates the rate limit dynamically (`None` disables throttling immediately).
    pub fn set_limit(&self, bytes_per_sec: Option<u64>) {
        let encoded = encode_limit(bytes_per_sec);
        let prev = self.limit_bps.swap(encoded, Ordering::SeqCst);
        if prev != encoded {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Acquires permission to transfer `bytes`, sleeping outside the mutex if throttled.
    pub async fn acquire(&self, bytes: usize) {
        if bytes == 0 || self.limit_bps.load(Ordering::Relaxed) == 0 {
            return;
        }

        let wait_duration = {
            let mut state = self.state.lock().await;
            let current_gen = self.generation.load(Ordering::SeqCst);
            let bps = self.limit_bps.load(Ordering::SeqCst);
            if bps == 0 {
                return;
            }

            if state.seen_generation != current_gen || state.last_bps != bps {
                state.seen_generation = current_gen;
                state.last_bps = bps;
                state.tokens = 0.0;
                state.last_refill = Instant::now();
            }

            let now = Instant::now();
            let elapsed = now.saturating_duration_since(state.last_refill).as_secs_f64();
            let rate = bps as f64;
            let max_burst = (rate * 0.25).max(1.0);

            state.tokens = (state.tokens + elapsed * rate).min(max_burst);
            state.last_refill = now;
            state.tokens -= bytes as f64;

            if state.tokens < 0.0 {
                Duration::from_secs_f64((-state.tokens) / rate)
            } else {
                Duration::ZERO
            }
        };

        if !wait_duration.is_zero() {
            tokio::time::sleep(wait_duration).await;
        }
    }
}

fn encode_limit(bytes_per_sec: Option<u64>) -> u64 {
    match bytes_per_sec {
        None => 0,
        Some(bps) => bps.max(1),
    }
}
