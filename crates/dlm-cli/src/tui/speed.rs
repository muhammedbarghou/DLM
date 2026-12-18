//! Download speed over the last few seconds, for the speed and ETA columns.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Speed is measured over this much recent time, so it follows changes
/// quickly but doesn't jump with every chunk.
const WINDOW: Duration = Duration::from_secs(3);

/// Remembers `(time, bytes so far)` samples from the last few seconds.
/// The caller passes the time in, so tests can use any times they like.
#[derive(Debug, Default)]
pub struct SpeedMeter {
    samples: VecDeque<(Instant, u64)>,
}

impl SpeedMeter {
    pub fn new() -> SpeedMeter {
        SpeedMeter::default()
    }

    /// Notes that `downloaded` bytes were done at time `at`.
    pub fn record(&mut self, at: Instant, downloaded: u64) {
        // Fewer bytes than before means the download started over.
        if self
            .samples
            .back()
            .is_some_and(|&(_, last)| downloaded < last)
        {
            self.samples.clear();
        }
        self.samples.push_back((at, downloaded));
        while self
            .samples
            .front()
            .is_some_and(|&(t, _)| at.saturating_duration_since(t) > WINDOW)
        {
            self.samples.pop_front();
        }
    }

    /// Bytes per second over the window; `None` until there are two samples
    /// at different times.
    pub fn bytes_per_sec(&self) -> Option<u64> {
        let (&(t0, b0), &(t1, b1)) = (self.samples.front()?, self.samples.back()?);
        let seconds = t1.saturating_duration_since(t0).as_secs_f64();
        (seconds > 0.0).then(|| ((b1 - b0) as f64 / seconds) as u64)
    }

    /// Time left for `remaining` bytes at the current speed; `None` if the
    /// speed is unknown or zero.
    pub fn eta(&self, remaining: u64) -> Option<Duration> {
        let speed = self.bytes_per_sec().filter(|&s| s > 0)?;
        Some(Duration::from_secs_f64(remaining as f64 / speed as f64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn speed_from_two_samples() {
        let t0 = Instant::now();
        let mut meter = SpeedMeter::new();
        meter.record(t0, 0);
        meter.record(t0 + Duration::from_secs(1), MIB);
        assert_eq!(meter.bytes_per_sec(), Some(MIB));
    }

    #[test]
    fn old_samples_drop_out() {
        let t0 = Instant::now();
        let mut meter = SpeedMeter::new();
        meter.record(t0, 0);
        // A burst long ago must not count: only the last 3 s do.
        meter.record(t0 + Duration::from_secs(1), 10 * MIB);
        meter.record(t0 + Duration::from_secs(5), 12 * MIB);
        meter.record(t0 + Duration::from_secs(6), 13 * MIB);
        assert_eq!(meter.bytes_per_sec(), Some(MIB));
    }

    #[test]
    fn no_speed_with_one_sample() {
        let mut meter = SpeedMeter::new();
        assert_eq!(meter.bytes_per_sec(), None);
        meter.record(Instant::now(), 5);
        assert_eq!(meter.bytes_per_sec(), None);
    }

    #[test]
    fn eta_from_speed() {
        let t0 = Instant::now();
        let mut meter = SpeedMeter::new();
        meter.record(t0, 0);
        meter.record(t0 + Duration::from_secs(1), MIB);
        assert_eq!(meter.eta(10 * MIB), Some(Duration::from_secs(10)));
        assert_eq!(SpeedMeter::new().eta(10), None);
    }
}
