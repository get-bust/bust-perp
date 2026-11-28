//! The quote token's dollar price, for a pool quoted in SOL: a Pyth `PriceUpdateV2` account, as the mark program reads
//! it (`read_quote_price`). On mainnet this is Pyth's sponsored SOL/USD account, which Pyth keeps pushing itself, so
//! it needs no API key.

/// The account's discriminator.
pub const PRICE_UPDATE_V2: [u8; 8] = [0x22, 0xf1, 0x23, 0x63, 0x9d, 0x7e, 0xf4, 0xcd];

/// The price as (price, expo) from the account's data: fully verified, the feed `feed_id`, published at most
/// `max_age_secs` before `now`, with a confidence within `max_conf_bps` of the price. None otherwise.
pub fn read(d: &[u8], feed_id: &[u8; 32], now: i64, max_age_secs: u64, max_conf_bps: u64) -> Option<(u64, i32)> {
    // discriminator, write authority, verification level (1: full), then the price feed message
    if d.len() < 134 || d[..8] != PRICE_UPDATE_V2 || d[40] != 1 || d[41..73] != *feed_id {
        return None;
    }
    let price = i64::from_le_bytes(d[73..81].try_into().ok()?);
    let conf = u64::from_le_bytes(d[81..89].try_into().ok()?);
    let expo = i32::from_le_bytes(d[89..93].try_into().ok()?);
    let publish_time = i64::from_le_bytes(d[93..101].try_into().ok()?);
    let price = u64::try_from(price).ok().filter(|&p| p > 0)?;
    let age = now.saturating_sub(publish_time);
    if age < 0 || age as u64 > max_age_secs || conf as u128 * 10_000 > price as u128 * max_conf_bps as u128 || !(-18..=0).contains(&expo) {
        return None;
    }
    Some((price, expo))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const SOL_USD: [u8; 32] = [0xef; 32];

    /// A full-verified update of `feed` at `price` × 10^-8 with `conf`, published at `t`.
    pub fn update(feed: &[u8; 32], price: i64, conf: u64, t: i64) -> Vec<u8> {
        let mut d = vec![0u8; 134];
        d[..8].copy_from_slice(&PRICE_UPDATE_V2);
        d[40] = 1;
        d[41..73].copy_from_slice(feed);
        d[73..81].copy_from_slice(&price.to_le_bytes());
        d[81..89].copy_from_slice(&conf.to_le_bytes());
        d[89..93].copy_from_slice(&(-8i32).to_le_bytes());
        d[93..101].copy_from_slice(&t.to_le_bytes());
        d
    }

    #[test]
    fn a_fresh_tight_price_is_read() {
        assert_eq!(read(&update(&SOL_USD, 8_000_000_000, 1_000_000, 100), &SOL_USD, 150, 120, 100), Some((8_000_000_000, -8)));
    }

    #[test]
    fn a_stale_wide_wrong_or_partial_price_is_not() {
        let good = update(&SOL_USD, 8_000_000_000, 1_000_000, 100);
        assert_eq!(read(&good, &SOL_USD, 221, 120, 100), None);
        assert_eq!(read(&good, &[1; 32], 150, 120, 100), None);
        assert_eq!(read(&update(&SOL_USD, 8_000_000_000, 90_000_000, 100), &SOL_USD, 150, 120, 100), None);
        assert_eq!(read(&update(&SOL_USD, -1, 0, 100), &SOL_USD, 150, 120, 100), None);
        let mut partial = good.clone();
        partial[40] = 0;
        assert_eq!(read(&partial, &SOL_USD, 150, 120, 100), None);
        // published in the future of the chain's clock
        assert_eq!(read(&good, &SOL_USD, 99, 120, 100), None);
        assert_eq!(read(&good[..100], &SOL_USD, 150, 120, 100), None);
    }
}
