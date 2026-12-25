//! Nanosecond HDR latency histogram with microsecond summary conversion.

use ferrodisc_core::{LatencyStats, sanitize_f64};
use hdrhistogram::Histogram;

pub const MIN_LATENCY_NS: u64 = 1;
pub const MAX_LATENCY_NS: u64 = 60_000_000_000;
pub const LATENCY_SIGFIGS: u8 = 3;

#[derive(Debug, Clone)]
pub struct LatencyHistogram {
    hist: Histogram<u64>,
}

impl Default for LatencyHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyHistogram {
    pub fn new() -> Self {
        match Histogram::<u64>::new_with_bounds(MIN_LATENCY_NS, MAX_LATENCY_NS, LATENCY_SIGFIGS) {
            Ok(hist) => Self { hist },
            Err(err) => panic!("invalid latency histogram bounds: {err}"),
        }
    }

    pub fn record_ns(&mut self, ns: u64) {
        self.hist.saturating_record(ns.max(1));
    }

    pub fn len(&self) -> u64 {
        self.hist.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hist.is_empty()
    }

    pub fn merge(&mut self, other: &Self) {
        if other.hist.is_empty() {
            return;
        }
        let _ = self.hist.add(&other.hist);
    }

    pub fn to_stats(&self) -> LatencyStats {
        if self.hist.is_empty() {
            return LatencyStats::default();
        }
        let quantile_us = |q: f64| self.hist.value_at_quantile(q) / 1_000;
        LatencyStats {
            mean_us: sanitize_f64(self.hist.mean() / 1_000.0),
            p50_us: quantile_us(0.5),
            p95_us: quantile_us(0.95),
            p99_us: quantile_us(0.99),
            p999_us: quantile_us(0.999),
            max_us: self.hist.max() / 1_000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_histogram_maps_to_zero_stats() {
        let hist = LatencyHistogram::new();
        assert!(hist.is_empty());
        assert_eq!(hist.len(), 0);
        let stats = hist.to_stats();
        assert_eq!(stats.mean_us, 0.0);
        assert_eq!(stats.p50_us, 0);
        assert_eq!(stats.p95_us, 0);
        assert_eq!(stats.p99_us, 0);
        assert_eq!(stats.p999_us, 0);
        assert_eq!(stats.max_us, 0);
    }

    #[test]
    fn stats_convert_nanoseconds_to_microseconds() {
        let mut hist = LatencyHistogram::new();
        for sample in [1_000_000u64, 2_000_000, 5_000_000, 20_000_000] {
            hist.record_ns(sample);
        }
        assert_eq!(hist.len(), 4);

        let stats = hist.to_stats();
        assert_eq!(stats.p50_us, hist.hist.value_at_quantile(0.5) / 1_000);
        assert_eq!(stats.p95_us, hist.hist.value_at_quantile(0.95) / 1_000);
        assert_eq!(stats.p99_us, hist.hist.value_at_quantile(0.99) / 1_000);
        assert_eq!(stats.p999_us, hist.hist.value_at_quantile(0.999) / 1_000);
        assert_eq!(stats.max_us, hist.hist.max() / 1_000);
        assert!((stats.mean_us - hist.hist.mean() / 1_000.0).abs() < 1e-9);
        assert!(stats.p50_us <= stats.p95_us);
        assert!(stats.p95_us <= stats.p99_us);
        assert!(stats.p99_us <= stats.p999_us);
        assert!(stats.p999_us <= stats.max_us);
        assert!(stats.max_us >= 1_000);
    }

    #[test]
    fn record_clamps_zero_and_saturates_extremes() {
        let mut hist = LatencyHistogram::new();
        hist.record_ns(0);
        assert_eq!(hist.len(), 1);

        hist.record_ns(u64::MAX);
        assert_eq!(hist.len(), 2);
        assert_eq!(hist.hist.max(), hist.hist.value_at_quantile(1.0));
        let stats = hist.to_stats();
        // HDR histogram reports the highest value equivalent to the 60 s bound.
        assert!(stats.max_us <= MAX_LATENCY_NS / 1_000 + MAX_LATENCY_NS / 500);
        assert!(stats.mean_us.is_finite());
    }

    #[test]
    fn merge_combines_samples() {
        let mut a = LatencyHistogram::new();
        a.record_ns(1_000_000);
        let mut b = LatencyHistogram::new();
        b.record_ns(10_000_000);
        b.record_ns(10_000_000);
        a.merge(&b);
        assert_eq!(a.len(), 3);
        let stats = a.to_stats();
        assert!(stats.max_us >= 10_000);

        let before = a.clone();
        a.merge(&LatencyHistogram::new());
        assert_eq!(a.len(), before.len());
    }
}
