//! The keeper's samples of the pool, as the matcher keeps them (`matcher/src/rules.rs`).
//!
//! Each of `BUCKETS` buckets keeps the highest and lowest pool price it saw in its span of `window / BUCKETS` seconds.
//! Adding prices cannot lower a highest or raise a lowest, so hiding a move from the gap means faking every sample in
//! the window. A new bucket takes the slot of the oldest, so the window holds the last 50 to 60 seconds of a 60-second
//! setting. Only the keeper adds samples: with samples anyone could add, a trader could be the only one sampling.

pub const BUCKETS: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bucket {
    pub start: i64,
    pub high: u64,
    pub low: u64,
}

fn span(window: u64) -> i64 {
    (window / BUCKETS as u64).max(1).min(i64::MAX as u64) as i64
}

/// Adds a price seen at `now` to its bucket, starting the bucket afresh when its span has moved on.
pub fn record(buckets: &mut [Bucket; BUCKETS], window: u64, now: i64, spot: u64) {
    let span = span(window);
    let start = now.div_euclid(span) * span;
    let b = &mut buckets[now.div_euclid(span).rem_euclid(BUCKETS as i64) as usize];
    if b.start != start || b.high == 0 {
        *b = Bucket { start, high: spot, low: spot };
    } else {
        b.high = b.high.max(spot);
        b.low = b.low.min(spot);
    }
}

/// The highest and lowest prices of the buckets that overlap the last `window` seconds, and `spot`.
pub fn range(buckets: &[Bucket; BUCKETS], window: u64, now: i64, spot: u64) -> (u64, u64) {
    let span = span(window);
    let oldest = now.saturating_sub(window.min(i64::MAX as u64) as i64);
    buckets
        .iter()
        .filter(|b| b.high != 0 && b.start.saturating_add(span) > oldest && b.start <= now)
        .fold((spot, spot), |(hi, lo), b| (hi.max(b.high), lo.min(b.low)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_keep_the_extremes_of_their_span_and_forget_old_ones() {
        let mut b = [Bucket::default(); BUCKETS];
        // a 60 s window: 10 s buckets
        record(&mut b, 60, 1_000, 100);
        record(&mut b, 60, 1_003, 140);
        record(&mut b, 60, 1_005, 90);
        record(&mut b, 60, 1_009, 100);
        assert_eq!(range(&b, 60, 1_009, 100), (140, 90));
        record(&mut b, 60, 1_030, 100);
        assert_eq!(range(&b, 60, 1_030, 100), (140, 90));
        // the bucket that saw 140 spans 1,000 to 1,010: gone from the window at 1,070
        assert_eq!(range(&b, 60, 1_069, 100), (140, 90));
        assert_eq!(range(&b, 60, 1_070, 100), (100, 100));
        // its slot comes round again at 1,060 and starts afresh
        record(&mut b, 60, 1_061, 105);
        assert_eq!(range(&b, 60, 1_061, 100), (105, 100));
    }

    #[test]
    fn the_price_now_always_counts() {
        let b = [Bucket::default(); BUCKETS];
        assert_eq!(range(&b, 60, 1_000, 120), (120, 120));
        let _ = range(&b, u64::MAX, i64::MIN, 1);
    }
}
