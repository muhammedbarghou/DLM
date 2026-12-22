//! A shared speed limit for all downloads (token bucket).

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

/// Caps the total bytes per second of every download that holds a clone.
/// Clones are cheap and all share one bucket, whose rate can change.
#[derive(Clone)]
pub struct RateLimiter {
    shared: Arc<Shared>,
}

struct Shared {
    bucket: Mutex<Bucket>,
    /// Wakes everyone who waits for the budget when the rate changes.
    changed: Notify,
}

struct Bucket {
    /// Bytes that may be sent right now; negative is debt later callers wait out.
    tokens: f64,
    last: Instant,
    /// Bytes per second; `None` means no limit.
    rate: Option<u64>,
}

impl Bucket {
    /// A full bucket: the first second is free.
    fn full(rate: Option<u64>) -> Bucket {
        Bucket {
            tokens: rate.unwrap_or(0) as f64,
            last: Instant::now(),
            rate,
        }
    }
}

impl RateLimiter {
    /// `None` = unlimited. The bucket starts full: the first second is free.
    pub fn new(bytes_per_sec: Option<u64>) -> RateLimiter {
        RateLimiter {
            shared: Arc::new(Shared {
                bucket: Mutex::new(Bucket::full(bytes_per_sec)),
                changed: Notify::new(),
            }),
        }
    }

    pub fn unlimited() -> RateLimiter {
        RateLimiter::new(None)
    }

    /// Changes the limit for every clone, also for downloads that already run.
    /// `None` = unlimited.
    pub fn set_rate(&self, bytes_per_sec: Option<u64>) {
        let mut bucket = self.bucket();
        if bucket.rate != bytes_per_sec {
            *bucket = Bucket::full(bytes_per_sec);
            // Whoever waits does so for the old rate, perhaps for minutes.
            self.shared.changed.notify_waiters();
        }
    }

    /// Takes `bytes` from the budget, sleeping until they are paid for or the
    /// rate changes.
    pub async fn acquire(&self, bytes: u64) {
        let (wait, changed) = {
            let mut b = self.bucket();
            let Some(rate) = b.rate else { return };
            let rate = rate as f64;
            let now = Instant::now();
            let refill = now.duration_since(b.last).as_secs_f64() * rate;
            b.tokens = (b.tokens + refill).min(rate) - bytes as f64;
            b.last = now;
            if b.tokens >= 0.0 {
                return;
            }
            // Listen before unlocking, so a change right after isn't missed.
            (-b.tokens / rate, self.shared.changed.notified())
        }; // lock released here, never held across the sleep
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs_f64(wait)) => {}
            () = changed => {}
        }
    }

    fn bucket(&self) -> MutexGuard<'_, Bucket> {
        // A panic elsewhere can't leave the numbers half-written, so a
        // poisoned lock is still safe to use.
        self.shared.bucket.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Parses a speed like `500`, `500K`, `2m` or `1G` (binary: 1K = 1024) into
/// bytes per second. Zero, signs, decimals and other suffixes are errors.
pub fn parse_rate(s: &str) -> std::result::Result<u64, String> {
    let bad = || format!("invalid speed {s:?}: use a whole number with optional K, M or G");
    let (digits, multiplier) = match s.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&s[..s.len() - 1], 1024),
        Some('M') => (&s[..s.len() - 1], 1024 * 1024),
        Some('G') => (&s[..s.len() - 1], 1024 * 1024 * 1024),
        _ => (s, 1),
    };
    // u64::parse would accept a leading "+", so check the digits ourselves.
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    match digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
    {
        Some(n) if n > 0 => Ok(n),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rate_accepts_suffixes() {
        assert_eq!(parse_rate("500"), Ok(500));
        assert_eq!(parse_rate("500K"), Ok(500 * 1024));
        assert_eq!(parse_rate("2m"), Ok(2 * 1024 * 1024));
        assert_eq!(parse_rate("1G"), Ok(1024 * 1024 * 1024));
    }

    #[test]
    fn parse_rate_rejects_bad_values() {
        for bad in ["", "0", "0K", "-5", "+5", "1.5M", "2X", "M", "2 M"] {
            assert!(parse_rate(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parse_rate_error_names_value() {
        assert!(parse_rate("fast").unwrap_err().contains("fast"));
    }

    #[tokio::test(start_paused = true)]
    async fn first_second_is_free_then_waits() {
        let limiter = RateLimiter::new(Some(1000));
        let start = tokio::time::Instant::now();
        limiter.acquire(1000).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        limiter.acquire(500).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));
    }

    #[tokio::test(start_paused = true)]
    async fn clones_share_one_budget() {
        let a = RateLimiter::new(Some(1000));
        let b = a.clone();
        let start = tokio::time::Instant::now();
        tokio::join!(a.acquire(1000), b.acquire(1000));
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_never_waits() {
        let start = tokio::time::Instant::now();
        RateLimiter::unlimited().acquire(u64::MAX).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    /// How long `acquire(bytes)` takes if `limiter` is set to `rate` after
    /// `delay`.
    async fn acquire_with_change(
        limiter: &RateLimiter,
        bytes: u64,
        delay: Duration,
        rate: Option<u64>,
    ) -> Duration {
        let start = Instant::now();
        let change = async {
            tokio::time::sleep(delay).await;
            limiter.clone().set_rate(rate);
        };
        let acquire = async {
            limiter.acquire(bytes).await;
            start.elapsed()
        };
        tokio::join!(acquire, change).0
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[tokio::test(start_paused = true)]
    async fn raising_the_rate_ends_a_long_wait() {
        let limiter = RateLimiter::new(Some(1000));
        // Would wait 99 s at the old rate.
        let took = acquire_with_change(&limiter, 100_000, SECOND, Some(1_000_000)).await;
        assert!(took <= SECOND + Duration::from_millis(1), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn removing_the_limit_ends_waits() {
        let limiter = RateLimiter::new(Some(1000));
        let took = acquire_with_change(&limiter, 100_000, SECOND, None).await;
        assert!(took <= SECOND + Duration::from_millis(1), "{took:?}");
        let start = Instant::now();
        limiter.acquire(u64::MAX).await;
        assert_eq!(start.elapsed(), Duration::ZERO, "really unlimited now");
    }

    #[tokio::test(start_paused = true)]
    async fn adding_a_limit_slows_down() {
        let limiter = RateLimiter::unlimited();
        limiter.clone().set_rate(Some(1000));
        let start = Instant::now();
        limiter.acquire(3000).await; // the first second is free
        let took = start.elapsed();
        assert!(took >= 2 * SECOND, "{took:?}");
        assert!(took < 2 * SECOND + Duration::from_millis(10), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn same_rate_changes_nothing() {
        let limiter = RateLimiter::new(Some(1000));
        let took = acquire_with_change(&limiter, 3000, SECOND, Some(1000)).await;
        assert!(took >= 2 * SECOND, "the debt must stay: {took:?}");
    }
}
