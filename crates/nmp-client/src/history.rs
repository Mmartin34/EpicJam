//! Per-second history of the session counters, for display: dropouts over a recent
//! window (a total since the start hides whether a problem is still going on) and
//! the traffic rates.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Seconds of history kept (the dropout curve).
pub const SPAN_S: usize = 120;
/// Window of the "recent dropouts" figure.
pub const WINDOW_S: usize = 20;

/// Cumulative counters of a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    /// Frames played as concealment: lost + underruns.
    pub dropouts: u64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
}

#[derive(Debug, Default)]
pub struct History {
    last: Option<(Instant, Totals)>,
    /// Dropouts of each elapsed second, oldest first.
    dropouts: VecDeque<u32>,
    /// Traffic over the last second (bit/s): sent, received.
    rates_bps: [f64; 2],
    seconds: u64,
}

impl History {
    /// Feeds the counters (as often as wanted; sampled once per second). Every
    /// [`WINDOW_S`] seconds, returns the dropouts of that window (for the logs).
    pub fn update(&mut self, now: Instant, totals: Totals) -> Option<u64> {
        let Some((at, prev)) = self.last else {
            self.last = Some((now, totals));
            return None;
        };
        let elapsed = now.saturating_duration_since(at);
        if elapsed < Duration::from_secs(1) {
            return None;
        }
        // A pause in the updates (window hidden...): the missed seconds count as
        // clean, everything lands in the last one.
        let whole = (elapsed.as_secs() as usize).min(SPAN_S);
        for _ in 1..whole {
            self.push(0);
        }
        let new = totals.dropouts.saturating_sub(prev.dropouts);
        self.push(new.min(u64::from(u32::MAX)) as u32);
        let secs = elapsed.as_secs_f64();
        self.rates_bps = [
            totals.tx_bytes.saturating_sub(prev.tx_bytes) as f64 * 8.0 / secs,
            totals.rx_bytes.saturating_sub(prev.rx_bytes) as f64 * 8.0 / secs,
        ];
        self.last = Some((now, totals));
        let before = self.seconds;
        self.seconds += whole as u64;
        (before / WINDOW_S as u64 != self.seconds / WINDOW_S as u64).then(|| self.recent(WINDOW_S))
    }

    fn push(&mut self, n: u32) {
        if self.dropouts.len() == SPAN_S {
            self.dropouts.pop_front();
        }
        self.dropouts.push_back(n);
    }

    /// Dropouts of the last `secs` seconds.
    pub fn recent(&self, secs: usize) -> u64 {
        self.dropouts
            .iter()
            .rev()
            .take(secs)
            .map(|&n| u64::from(n))
            .sum()
    }

    /// Dropouts per second, oldest first (at most [`SPAN_S`]).
    pub fn per_second(&self) -> &VecDeque<u32> {
        &self.dropouts
    }

    /// Sent / received traffic over the last second, bit/s.
    pub fn rates_bps(&self) -> [f64; 2] {
        self.rates_bps
    }
}

/// `950 B`, `12.3 kB`, `4.56 MB`, `1.23 GB` (decimal units, like network rates).
pub fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..1_000 => t!("unit.bytes", value = bytes),
        1_000..1_000_000 => t!("unit.kilobytes", value = format_args!("{:.1}", b / 1e3)),
        1_000_000..1_000_000_000 => t!("unit.megabytes", value = format_args!("{:.2}", b / 1e6)),
        _ => t!("unit.gigabytes", value = format_args!("{:.2}", b / 1e9)),
    }
}

/// `850 kbit/s`, `1.62 Mbit/s`.
pub fn format_rate(bps: f64) -> String {
    if bps < 1e6 {
        format!("{:.0} kbit/s", bps / 1e3)
    } else {
        format!("{:.2} Mbit/s", bps / 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn totals(dropouts: u64, bytes: u64) -> Totals {
        Totals {
            dropouts,
            tx_bytes: bytes,
            rx_bytes: 2 * bytes,
        }
    }

    #[test]
    fn recent_dropouts_forget_old_ones() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut h = History::default();
        h.update(at(0), totals(0, 0));
        h.update(at(1), totals(5, 0)); // a burst in the first second
        for s in 2..=20 {
            h.update(at(s), totals(5, 0));
        }
        assert_eq!(h.recent(WINDOW_S), 5);
        h.update(at(21), totals(6, 0));
        assert_eq!(h.recent(WINDOW_S), 1, "the burst left the window");
        assert_eq!(h.per_second().len(), 21);
    }

    #[test]
    fn a_window_summary_comes_every_twenty_seconds_and_gaps_count_as_clean() {
        let t0 = Instant::now();
        let mut h = History::default();
        h.update(t0, totals(0, 0));
        let summaries: Vec<_> = (1..=40)
            .filter_map(|s| h.update(t0 + Duration::from_secs(s), totals(s, 0)))
            .collect();
        assert_eq!(summaries, [20, 20]);
        // 30 s without updates, 3 more dropouts.
        assert_eq!(
            h.update(t0 + Duration::from_secs(70), totals(43, 0)),
            Some(3)
        );
        assert_eq!(h.recent(30), 3);
    }

    #[test]
    fn rates_follow_the_last_second() {
        let t0 = Instant::now();
        let mut h = History::default();
        h.update(t0, totals(0, 0));
        h.update(t0 + Duration::from_millis(500), totals(0, 1_000));
        h.update(t0 + Duration::from_secs(2), totals(0, 200_000));
        assert_eq!(h.rates_bps(), [800_000.0, 1_600_000.0]);
        assert_eq!(format_rate(800_000.0), "800 kbit/s");
        assert_eq!(format_bytes(12_345), "12.3 kB");
        assert_eq!(format_bytes(4_560_000), "4.56 MB");
    }
}
