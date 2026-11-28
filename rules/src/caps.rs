//! Open interest caps: bust-program's, by the vault, and the matcher's, by the pool. Notional is in collateral atoms.

use crate::PPM;

/// The vault's caps, as bust-program's parameters set them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapParams {
    /// Per market and side: max(net vault × ratio, floor).
    pub oi_cap_ratio_ppm: u32,
    pub oi_floor: u64,
    /// Over all markets, per side, so that markets moving together cannot put more than this on one side.
    pub oi_total_cap_ratio_ppm: u32,
    pub oi_total_floor: u64,
    /// Past this much queued debt the floors shrink in proportion, floor × max_debt / debt: trading never stops, but
    /// the more the vault owes, the less new risk it takes.
    pub max_debt: u64,
}

impl CapParams {
    /// The floors under the per-market and total caps, given the queued debt.
    pub fn floors(&self, queue_total: u64) -> (u64, u64) {
        if queue_total <= self.max_debt {
            return (self.oi_floor, self.oi_total_floor);
        }
        let scale = |floor: u64| (floor as u128 * self.max_debt as u128 / queue_total as u128) as u64;
        (scale(self.oi_floor), scale(self.oi_total_floor))
    }
}

/// max(max(0, net vault) × ratio, floor).
pub fn vault_cap(net_equity: i128, ratio_ppm: u32, floor: u64) -> u64 {
    let by_vault = if net_equity <= 0 { 0 } else { (net_equity as u128 * ratio_ppm as u128 / PPM).min(u64::MAX as u128) as u64 };
    by_vault.max(floor)
}

/// `a * b / c` rounded down, without overflowing when `a * b` would.
fn mul_div(a: u128, b: u128, c: u128) -> u128 {
    if c == 0 {
        return 0;
    }
    (a / c).saturating_mul(b).saturating_add((a % c) * b / c)
}

/// The notional a side may reach by the pool: `bps` of the pool's coin reserve, valued at the lower of the pool price
/// and the mark. Prices are collateral atoms per contract of `contract_base_atoms` coin atoms.
pub fn pool_cap(base_reserve: u64, contract_base_atoms: u64, spot: u64, mark: u64, bps: u64) -> u64 {
    let value = mul_div(base_reserve as u128, spot.min(mark) as u128, contract_base_atoms as u128);
    mul_div(value, bps as u128, 10_000).min(u64::MAX as u128) as u64
}

/// The open interest an open of `notional` on one side adds to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exposure {
    /// This market, this side.
    pub market: u64,
    /// All markets, this side.
    pub total: u64,
}

/// Whether an open of `notional` fits every cap: the vault's per market and in total, and the pool's.
pub fn fits(p: &CapParams, net_equity: i128, queue_total: u64, on_side: Exposure, pool_cap: u64, notional: u64) -> bool {
    let (floor, total_floor) = p.floors(queue_total);
    let within = |open: u64, cap: u64| open.checked_add(notional).is_some_and(|n| n <= cap);
    within(on_side.market, vault_cap(net_equity, p.oi_cap_ratio_ppm, floor).min(pool_cap))
        && within(on_side.total, vault_cap(net_equity, p.oi_total_cap_ratio_ppm, total_floor))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: CapParams = CapParams { oi_cap_ratio_ppm: 600_000, oi_floor: 1_000_000_000, oi_total_cap_ratio_ppm: 600_000, oi_total_floor: 2_000_000_000, max_debt: 600_000_000 };
    /// 500M coins (6 decimals) at 4 USDC a contract of 1M coins: 2,000 USDC of coins.
    const RESERVE: u64 = 500_000_000_000_000;
    const CONTRACT: u64 = 1_000_000_000_000;

    #[test]
    fn an_empty_vault_trades_on_its_floor() {
        assert_eq!(vault_cap(0, 600_000, 1_000), 1_000);
        assert_eq!(vault_cap(-5, 600_000, 1_000), 1_000);
        assert_eq!(vault_cap(10_000, 600_000, 1_000), 6_000);
    }

    #[test]
    fn floors_shrink_past_the_debt_bound() {
        assert_eq!(P.floors(600_000_000), (1_000_000_000, 2_000_000_000));
        assert_eq!(P.floors(1_200_000_000), (500_000_000, 1_000_000_000));
    }

    #[test]
    fn the_pool_caps_by_its_coins_at_the_lower_price() {
        // 5% of 2,000 USDC of coins: 100 USDC
        assert_eq!(pool_cap(RESERVE, CONTRACT, 4_000_000, 4_000_000, 500), 100_000_000);
        // pumped to 5 against a mark of 4: valued at the mark
        assert_eq!(pool_cap(RESERVE, CONTRACT, 5_000_000, 4_000_000, 500), 100_000_000);
        // dumped to 2: valued at 2, half
        assert_eq!(pool_cap(RESERVE, CONTRACT, 2_000_000, 4_000_000, 500), 50_000_000);
        let _ = pool_cap(u64::MAX, 1, u64::MAX, u64::MAX, u64::MAX);
        assert_eq!(pool_cap(RESERVE, 0, 1, 1, 1), 0);
    }

    #[test]
    fn an_open_fits_the_smallest_of_the_caps() {
        let pool = pool_cap(RESERVE, CONTRACT, 4_000_000, 4_000_000, 500);
        let on = Exposure { market: 0, total: 0 };
        // the floor allows 1,000 USDC, the pool 100
        assert!(fits(&P, 0, 0, on, pool, 100_000_000));
        assert!(!fits(&P, 0, 0, on, pool, 100_000_001));
        // the pool allows plenty, the market's floor 1,000
        assert!(fits(&P, 0, 0, on, u64::MAX, 1_000_000_000));
        assert!(!fits(&P, 0, 0, Exposure { market: 1, total: 1 }, u64::MAX, 1_000_000_000));
        // the total cap, across markets
        assert!(!fits(&P, 0, 0, Exposure { market: 0, total: 1_500_000_000 }, u64::MAX, 600_000_000));
        // deep in debt the floor shrinks: 1,200 queued halves it
        assert!(!fits(&P, -1_200_000_000, 1_200_000_000, on, u64::MAX, 600_000_000));
        assert!(fits(&P, -1_200_000_000, 1_200_000_000, on, u64::MAX, 500_000_000));
        assert!(!fits(&P, 0, 0, Exposure { market: u64::MAX, total: 0 }, u64::MAX, 1));
    }
}
