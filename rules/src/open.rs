//! Whether an open goes through, and what it costs. An open is all or nothing: it is the trader's margin times its
//! leverage at the mark, or it is refused and the trader sizes it down.

use crate::{
    caps::{self, CapParams, Exposure},
    gap,
    settle::bust_price,
    Side,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenParams {
    pub max_leverage: u16,
    pub min_margin: u64,
    pub liq_buffer_ppm: u32,
    /// The average must have an observation at most this old. Anyone may add one, so a stale mark is refreshed by
    /// whoever wants to trade, in the same transaction.
    pub max_mark_age_secs: u64,
    /// The share of the pool's coin reserve a side may reach, in bps.
    pub pool_oi_cap_bps: u64,
    /// The gap an open does not pay for, and the widest it may pay for.
    pub free_gap_bps: u64,
    pub max_gap_bps: u64,
}

impl OpenParams {
    pub fn validate(&self) -> bool {
        self.max_leverage >= 1
            && self.min_margin > 0
            // the buffer must stay inside the margin at the highest leverage, or positions would open already bust
            && (self.liq_buffer_ppm as u64) * (self.max_leverage as u64) < 1_000_000
            && self.max_mark_age_secs > 0
            && self.pool_oi_cap_bps <= 10_000
            && self.free_gap_bps <= self.max_gap_bps
            && self.max_gap_bps < 10_000
    }
}

/// The pool as read in the open's transaction, with the extremes the keeper sampled in the gap's window and the price
/// now among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolView {
    pub base_reserve: u64,
    pub spot: u64,
    pub high: u64,
    pub low: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketView {
    /// The average now, in collateral atoms per contract.
    pub mark: u64,
    pub mark_age_secs: u64,
    /// None when the pool cannot be read.
    pub pool: Option<PoolView>,
    /// Whether the keeper sampled the pool within the gap's window: without a sample of its own the gap could only be
    /// read in the open's transaction, which the trader controls.
    pub sampled: bool,
    pub contract_base_atoms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaultView {
    pub net_equity: i128,
    pub queue_total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Leverage,
    MarginTooSmall,
    StaleMark,
    PoolUnreadable,
    Unsampled,
    Gap,
    OiCap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenQuote {
    pub notional: u64,
    pub entry: u64,
    pub bust: u64,
    /// Paid on top of the margin, to the vault.
    pub gap_fee: u64,
}

/// The open of `margin` at `leverage` on `side`, or why not. `on_side` is the open interest already on that side.
#[allow(clippy::too_many_arguments)]
pub fn quote_open(p: &OpenParams, cap: &CapParams, m: &MarketView, v: &VaultView, on_side: Exposure, side: Side, margin: u64, leverage: u16) -> Result<OpenQuote, Refusal> {
    if leverage == 0 || leverage > p.max_leverage {
        return Err(Refusal::Leverage);
    }
    if margin < p.min_margin {
        return Err(Refusal::MarginTooSmall);
    }
    let notional = margin.checked_mul(leverage as u64).ok_or(Refusal::OiCap)?;
    if m.mark == 0 || m.mark_age_secs > p.max_mark_age_secs {
        return Err(Refusal::StaleMark);
    }
    let pool = m.pool.ok_or(Refusal::PoolUnreadable)?;
    if !m.sampled {
        return Err(Refusal::Unsampled);
    }
    let gap_fee = gap::gap_fee(notional, gap::gap_bps(pool.high, pool.low, m.mark, side), p.free_gap_bps, p.max_gap_bps).ok_or(Refusal::Gap)?;
    let by_pool = caps::pool_cap(pool.base_reserve, m.contract_base_atoms, pool.spot, m.mark, p.pool_oi_cap_bps);
    if !caps::fits(cap, v.net_equity, v.queue_total, on_side, by_pool, notional) {
        return Err(Refusal::OiCap);
    }
    Ok(OpenQuote { notional, entry: m.mark, bust: bust_price(side, m.mark, leverage, p.liq_buffer_ppm), gap_fee })
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: OpenParams = OpenParams { max_leverage: 10, min_margin: 1_000_000, liq_buffer_ppm: 5_000, max_mark_age_secs: 60, pool_oi_cap_bps: 500, free_gap_bps: 50, max_gap_bps: 2_000 };
    const CAP: CapParams = CapParams { oi_cap_ratio_ppm: 600_000, oi_floor: 1_000_000_000, oi_total_cap_ratio_ppm: 600_000, oi_total_floor: 2_000_000_000, max_debt: 600_000_000 };
    /// 500M coins at 4 USDC a contract of 1M: 2,000 USDC of coins, so the pool allows 100 USDC a side.
    const POOL: PoolView = PoolView { base_reserve: 500_000_000_000_000, spot: 4_000_000, high: 4_000_000, low: 4_000_000 };
    const M: MarketView = MarketView { mark: 4_000_000, mark_age_secs: 10, pool: Some(POOL), sampled: true, contract_base_atoms: 1_000_000_000_000 };
    const EMPTY: VaultView = VaultView { net_equity: 0, queue_total: 0 };
    const NONE: Exposure = Exposure { market: 0, total: 0 };

    fn open(m: &MarketView, side: Side, margin: u64, leverage: u16) -> Result<OpenQuote, Refusal> {
        quote_open(&P, &CAP, m, &EMPTY, NONE, side, margin, leverage)
    }

    #[test]
    fn the_params_are_sane() {
        assert!(P.validate());
        assert!(!OpenParams { liq_buffer_ppm: 100_000, ..P }.validate());
        assert!(!OpenParams { free_gap_bps: 3_000, ..P }.validate());
    }

    #[test]
    fn an_empty_vault_opens_within_the_pool_s_share() {
        let q = open(&M, Side::Long, 10_000_000, 10).unwrap();
        assert_eq!(q, OpenQuote { notional: 100_000_000, entry: 4_000_000, bust: 3_620_000, gap_fee: 0 });
        assert_eq!(open(&M, Side::Long, 10_000_001, 10), Err(Refusal::OiCap));
        // with the long side full, a long is refused; the short side's open interest is its own
        let full = Exposure { market: 100_000_000, total: 100_000_000 };
        assert_eq!(quote_open(&P, &CAP, &M, &EMPTY, full, Side::Long, 1_000_000, 1), Err(Refusal::OiCap));
        assert!(quote_open(&P, &CAP, &M, &EMPTY, NONE, Side::Short, 10_000_000, 10).is_ok());
    }

    #[test]
    fn size_is_checked_first() {
        assert_eq!(open(&M, Side::Long, 10_000_000, 11), Err(Refusal::Leverage));
        assert_eq!(open(&M, Side::Long, 10_000_000, 0), Err(Refusal::Leverage));
        assert_eq!(open(&M, Side::Long, 999_999, 10), Err(Refusal::MarginTooSmall));
    }

    #[test]
    fn a_stale_mark_an_unread_pool_or_no_keeper_sample_opens_nothing() {
        assert_eq!(open(&MarketView { mark_age_secs: 61, ..M }, Side::Long, 1_000_000, 10), Err(Refusal::StaleMark));
        assert_eq!(open(&MarketView { mark: 0, ..M }, Side::Long, 1_000_000, 10), Err(Refusal::StaleMark));
        assert_eq!(open(&MarketView { pool: None, ..M }, Side::Long, 1_000_000, 10), Err(Refusal::PoolUnreadable));
        assert_eq!(open(&MarketView { sampled: false, ..M }, Side::Long, 1_000_000, 10), Err(Refusal::Unsampled));
    }

    #[test]
    fn the_gaining_side_pays_the_gap_and_the_other_does_not() {
        // the keeper saw the pool 1% above the mark in the last minute
        let m = MarketView { pool: Some(PoolView { high: 4_040_000, ..POOL }), ..M };
        assert_eq!(open(&m, Side::Long, 5_000_000, 10).unwrap().gap_fee, 500_000);
        assert_eq!(open(&m, Side::Short, 5_000_000, 10).unwrap().gap_fee, 0);
        // 25% above: refused whatever it would pay
        let m = MarketView { pool: Some(PoolView { high: 5_000_000, ..POOL }), ..M };
        assert_eq!(open(&m, Side::Long, 1_000_000, 10), Err(Refusal::Gap));
        assert!(open(&m, Side::Short, 1_000_000, 10).is_ok());
    }

    #[test]
    fn a_dumped_pool_shrinks_the_room() {
        // the pool at half the mark: its coins count at 2, so 50 USDC a side
        let m = MarketView { pool: Some(PoolView { spot: 2_000_000, low: 2_000_000, ..POOL }), ..M };
        assert_eq!(open(&m, Side::Long, 5_000_000, 10).map(|q| q.notional), Ok(50_000_000));
        assert_eq!(open(&m, Side::Long, 5_000_001, 10), Err(Refusal::OiCap));
    }

    #[test]
    fn a_vault_with_equity_still_keeps_to_the_pool() {
        let rich = VaultView { net_equity: 1_000_000_000_000, queue_total: 0 };
        assert_eq!(quote_open(&P, &CAP, &M, &rich, NONE, Side::Long, 10_000_001, 10), Err(Refusal::OiCap));
        assert_eq!(quote_open(&P, &CAP, &M, &EMPTY, NONE, Side::Long, u64::MAX, 10), Err(Refusal::OiCap));
    }
}
