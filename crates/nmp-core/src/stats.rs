//! Network quality estimators.

/// RFC 3550 (RTP) inter-arrival jitter estimator.
///
/// For consecutive packets i-1 and i, the transit-time difference is
/// `D = (arrival_i - arrival_{i-1}) - (send_i - send_{i-1})`, where the send
/// spacing is deduced from sequence numbers (one frame duration per seq step).
/// The estimate is smoothed with gain 1/16: `J += (|D| - J) / 16`.
#[derive(Debug, Default, Clone)]
pub struct JitterEstimator {
    last: Option<(u32, u64)>,
    jitter_us: f64,
}

impl JitterEstimator {
    /// Feeds a packet with sequence `seq` received at `arrival_us` (monotonic clock).
    pub fn update(&mut self, seq: u32, arrival_us: u64, frame_duration_us: u64) {
        if let Some((last_seq, last_arrival)) = self.last {
            let seq_delta = seq.wrapping_sub(last_seq) as i32;
            if seq_delta <= 0 {
                // Reordered or duplicate packet: does not tell us anything about spacing.
                return;
            }
            let expected = seq_delta as f64 * frame_duration_us as f64;
            let actual = arrival_us as f64 - last_arrival as f64;
            let d = (actual - expected).abs();
            self.jitter_us += (d - self.jitter_us) / 16.0;
        }
        self.last = Some((seq, arrival_us));
    }

    /// Current smoothed jitter in microseconds.
    pub fn jitter_us(&self) -> f64 {
        self.jitter_us
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perfectly_paced_stream_has_zero_jitter() {
        let mut j = JitterEstimator::default();
        for i in 0..100u32 {
            j.update(i, i as u64 * 2_666, 2_666);
        }
        assert!(j.jitter_us() < 1.0);
    }

    #[test]
    fn irregular_stream_has_positive_jitter() {
        let mut j = JitterEstimator::default();
        for i in 0..100u32 {
            let wobble = if i % 2 == 0 { 0 } else { 1_000 };
            j.update(i, i as u64 * 2_666 + wobble, 2_666);
        }
        assert!(j.jitter_us() > 500.0);
    }
}
