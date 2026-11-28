//! The gap between the pool and the mark, and what an open pays for it.
//!
//! The mark is a 30-minute average, so it lags the pool. Whoever opens on the side the mark will move toward gains the
//! gap for nothing, so that side pays it: an open on it costs the gap's share of the notional, as if it were entered at
//! the pool's price. The gap is the widest the keeper sampled over the last minute and the pool now (`buckets`), not
//! the pool in the open's own transaction alone, which the trader could push there and back.

use crate::Side;

/// The gap, in basis points of the mark, that an open on `side` would gain as the mark catches up: the highest price
/// seen above the mark for a long, the lowest below it for a short; zero when that side would not gain.
pub fn gap_bps(high: u64, low: u64, mark: u64, side: Side) -> u64 {
    if mark == 0 {
        return u64::MAX;
    }
    let atoms = match side {
        Side::Long => high.saturating_sub(mark),
        Side::Short => mark.saturating_sub(low),
    };
    (atoms as u128 * 10_000 / mark as u128).min(u64::MAX as u128) as u64
}

/// The fee an open of `notional` pays for a gap of `gap_bps`: nothing within `free_bps`, the gap's share of the
/// notional rounded up within `max_bps`, and None, refused, past it.
pub fn gap_fee(notional: u64, gap_bps: u64, free_bps: u64, max_bps: u64) -> Option<u64> {
    if gap_bps <= free_bps {
        return Some(0);
    }
    if gap_bps > max_bps {
        return None;
    }
    u64::try_from((notional as u128 * gap_bps as u128).div_ceil(10_000)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARK: u64 = 4_000_000;

    #[test]
    fn only_the_side_the_mark_moves_toward_gains() {
        // the pool seen 1% above the mark: longs gain, shorts do not
        assert_eq!(gap_bps(4_040_000, 4_000_000, MARK, Side::Long), 100);
        assert_eq!(gap_bps(4_040_000, 4_000_000, MARK, Side::Short), 0);
        // seen 2% below: shorts gain
        assert_eq!(gap_bps(4_000_000, 3_920_000, MARK, Side::Short), 200);
        // seen both ways in the window: each side pays its own gap
        assert_eq!(gap_bps(4_040_000, 3_920_000, MARK, Side::Long), 100);
        assert_eq!(gap_bps(4_040_000, 3_920_000, MARK, Side::Short), 200);
        assert_eq!(gap_bps(1, 1, 0, Side::Long), u64::MAX);
    }

    #[test]
    fn a_gap_is_free_within_the_limit_paid_past_it_and_refused_far_past_it() {
        assert_eq!(gap_fee(1_000_000_000, 40, 50, 2_000), Some(0));
        // 1% of a 1,000 USDC open: 10 USDC
        assert_eq!(gap_fee(1_000_000_000, 100, 50, 2_000), Some(10_000_000));
        // rounded up
        assert_eq!(gap_fee(1, 100, 50, 2_000), Some(1));
        assert_eq!(gap_fee(1_000_000_000, 2_001, 50, 2_000), None);
        assert_eq!(gap_fee(u64::MAX, 2_000, 0, 2_000), Some((u64::MAX as u128 * 2_000).div_ceil(10_000) as u64));
    }
}
