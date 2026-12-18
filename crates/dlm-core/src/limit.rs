//! A shared speed limit for all downloads (token bucket).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

/// Caps the total bytes per second of every download that holds a clone.
/// Clones are cheap and all share one bucket.
#[derive(Clone)]
pub struct RateLimiter {
    /// `None` means no limit.
    bucket: Option<Arc<Mutex<Bucket>>>,
}

struct Bucket {
    /// Bytes that may be sent right now; negative is debt later callers wait out.
    tokens: f64,
    last: Instant,
    rate: u64,
}

impl RateLimiter {
    /// `None` = unlimited. The bucket starts full: the first second is free.
    pub fn new(bytes_per_sec: Option<u64>) -> RateLimiter {
        let bucket = bytes_per_sec.map(|rate| {
            Arc::new(Mutex::new(Bucket {
                tokens: rate as f64,
                last: Instant::now(),
                rate,
            }))
        });
        RateLimiter { bucket }
    }

    pub fn unlimited() -> RateLimiter {
        RateLimiter::new(None)
    }

    /// Takes `bytes` from the budget, sleeping until they are paid for.
    pub async fn acquire(&self, bytes: u64) {
        let Some(bucket) = &self.bucket else { return };
        let wait = {
            // A panic elsewhere can't leave the numbers half-written, so a
            // poisoned lock is still safe to use.
            let mut b = bucket.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let rate = b.rate as f64;
            let refill = now.duration_since(b.last).as_secs_f64() * rate;
            b.tokens = (b.tokens + refill).min(rate) - bytes as f64;
            b.last = now;
            if b.tokens < 0.0 {
                -b.tokens / rate
            } else {
                0.0
            }
        }; // lock released here, never held across the sleep
        if wait > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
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
}
