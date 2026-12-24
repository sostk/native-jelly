//! [`backoff`], the capped geometric delay the hub fetch's retry ladder steps
//! (`super::retry::backoff_secs`).
use std::time::Duration;

/// Shared capped geometric delay. `misses == 0` is the base cadence; callers which count the
/// first failure as one pass `misses - 1` to preserve their established schedule.
pub(crate) fn backoff(misses: u32, base: Duration, ceiling: Duration) -> Duration {
    let factor = 1u32.checked_shl(misses.min(30)).unwrap_or(u32::MAX);
    base.checked_mul(factor).unwrap_or(ceiling).min(ceiling)
}
