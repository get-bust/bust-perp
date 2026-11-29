use anchor_lang::prelude::*;
use bust_perp_rules::{
    buckets::{Bucket, BUCKETS},
    caps::CapParams,
    open::OpenParams,
    twap::{self, Obs},
};

use crate::constants::{BUST_PROGRAM, BUST_USER_SEED, RING};

/// The program's parameters, shared by every market.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, InitSpace, Debug, PartialEq, Eq)]
pub struct Params {
    pub max_leverage: u16,
    /// USDC base units (6 decimals)
    pub min_margin: u64,
    pub win_fee_ppm: u32,
    pub loss_fee_ppm: u32,
    /// Buffer on the bust price, so that the whole margin is still there when a position is liquidated
    pub liq_buffer_ppm: u32,
    /// Open interest cap per market and side = min(max(net vault × ratio, floor), the pool's share)
    pub oi_cap_ratio_ppm: u32,
    /// USDC base units. Lets an empty or indebted vault keep trading, so that it can earn its way back
    pub oi_floor: u64,
    /// Cap on the sum over all markets, per side = max(net vault × ratio, floor)
    pub oi_total_cap_ratio_ppm: u32,
    pub oi_total_floor: u64,
    /// Past this much queued debt the floors shrink in proportion, floor × max_debt / debt
    pub max_debt: u64,
    /// An open or a liquidation needs an observation of the average at most this old (anyone may add one)
    pub max_mark_age_sec: u64,
    pub max_session_sec: i64,
}

impl Params {
    pub const DEFAULT: Params = Params {
        max_leverage: 10,
        min_margin: 1_000_000,
        win_fee_ppm: 20_000,
        loss_fee_ppm: 20_000,
        liq_buffer_ppm: 5_000,
        oi_cap_ratio_ppm: 600_000,
        oi_floor: 2_000_000_000,
        oi_total_cap_ratio_ppm: 600_000,
        oi_total_floor: 10_000_000_000,
        max_debt: 5_000_000_000,
        max_mark_age_sec: 90,
        max_session_sec: 30 * 24 * 60 * 60,
    };

    pub fn validate(&self) -> bool {
        self.max_leverage >= 1
            && self.min_margin > 0
            && self.win_fee_ppm < 1_000_000
            && self.loss_fee_ppm < 1_000_000
            // the buffer must stay inside the margin at the highest leverage, or positions would open already bust
            && (self.liq_buffer_ppm as u64) * (self.max_leverage as u64) < 1_000_000
            && self.oi_cap_ratio_ppm <= 1_000_000
            && self.oi_total_cap_ratio_ppm <= 1_000_000
            && self.max_mark_age_sec > 0
            && self.max_session_sec > 0
    }

    pub fn caps(&self) -> CapParams {
        CapParams {
            oi_cap_ratio_ppm: self.oi_cap_ratio_ppm,
            oi_floor: self.oi_floor,
            oi_total_cap_ratio_ppm: self.oi_total_cap_ratio_ppm,
            oi_total_floor: self.oi_total_floor,
            max_debt: self.max_debt,
        }
    }

    pub fn open(&self, m: &Market) -> OpenParams {
        OpenParams {
            max_leverage: self.max_leverage,
            min_margin: self.min_margin,
            liq_buffer_ppm: self.liq_buffer_ppm,
            max_mark_age_secs: self.max_mark_age_sec,
            pool_oi_cap_bps: m.pool_oi_cap_bps,
            free_gap_bps: m.free_gap_bps,
            max_gap_bps: m.max_gap_bps,
        }
    }
}

#[account]
#[derive(InitSpace)]
pub struct Config {
    pub admin: Pubkey,
    /// Samples the pools for the gap. It holds no funds and can move none
    pub keeper: Pubkey,
    pub usdc_mint: Pubkey,
    pub paused: bool,
    pub params: Params,
    pub market_count: u16,
    pub bump: u8,
}

#[account]
#[derive(InitSpace, Debug)]
pub struct Vault {
    pub cash: u64,
    pub user_balances: u64,
    pub open_margin: u64,
    pub fees_accrued: u64,
    /// Owed to ticket holders and not paid yet; no tokens behind it
    pub queue_total: u64,
    /// Paid to tickets and not yet claimed into balances; the tokens are in the vault
    pub queue_unclaimed: u64,
    /// Every amount ever queued, and every amount ever paid against the queue
    pub queued_cumulative: u64,
    pub paid_cumulative: u64,
    /// Open interest summed over all markets, per side
    pub oi_long_total: u64,
    pub oi_short_total: u64,
    pub bump: u8,
    pub tokens_bump: u8,
}

impl Vault {
    /// Vault net of the queue (may go negative)
    pub fn net_equity(&self) -> i128 {
        self.cash as i128 - self.queue_total as i128
    }

    /// The tokens the vault must hold: every balance, open margin, fee and paid-but-unclaimed ticket, and its cash
    pub fn liabilities(&self) -> u128 {
        self.cash as u128 + self.user_balances as u128 + self.open_margin as u128 + self.fees_accrued as u128 + self.queue_unclaimed as u128
    }
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, InitSpace, Debug, PartialEq, Eq)]
pub enum Side {
    Long,
    Short,
}

impl From<Side> for bust_perp_rules::Side {
    fn from(s: Side) -> Self {
        match s {
            Side::Long => bust_perp_rules::Side::Long,
            Side::Short => bust_perp_rules::Side::Short,
        }
    }
}

/// One observation of a market's average: a unix time and the sum of price times seconds up to it.
#[zero_copy]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Observation {
    pub ts: i64,
    pub cum_lo: u64,
    pub cum_hi: u64,
}

impl Observation {
    pub fn from_obs(o: Obs) -> Self {
        Observation { ts: o.ts, cum_lo: o.cum as u64, cum_hi: (o.cum >> 64) as u64 }
    }
    pub fn obs(&self) -> Obs {
        Obs { ts: self.ts, cum: (self.cum_hi as u128) << 64 | self.cum_lo as u128 }
    }
}

/// One of the keeper's sample buckets: the start of its span and the highest and lowest pool price seen in it.
#[zero_copy]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Sample {
    pub start: i64,
    pub high: u64,
    pub low: u64,
}

pub const MARKET_ACTIVE: u8 = 0;
/// The quote token has no oracle: its dollars come from its own PumpSwap pool against the collateral
pub const QUOTE_FROM_POOL: u8 = 1;
/// Positions can close and be liquidated; nothing new opens
pub const MARKET_CLOSE_ONLY: u8 = 1;

/// A perp on one pool's coin. Prices are collateral atoms per contract of `contract_base_atoms` coin atoms.
#[account(zero_copy)]
pub struct Market {
    pub pool: Pubkey,
    pub base_vault: Pubkey,
    pub quote_vault: Pubkey,
    pub quote_mint: Pubkey,
    /// The quote token's Pyth price account and its feed id; the default key when the pool is quoted in the collateral.
    /// With `quote_source` QUOTE_FROM_POOL: the quote token's own pool against the collateral, its vault for the token
    /// here and its vault for the collateral in `quote_feed_id`
    pub quote_feed: Pubkey,
    pub quote_feed_id: [u8; 32],
    pub contract_base_atoms: u64,
    /// The average's window, and the shortest time between two observations
    pub window_sec: u64,
    pub min_interval_sec: u64,
    /// A sample is held within this many bps of the one before it, so a pushed pool moves the average one step
    pub max_step_bps: u64,
    /// The keeper's samples count for the gap over this many seconds
    pub sample_window_sec: u64,
    pub max_quote_age_sec: u64,
    pub max_quote_conf_bps: u64,
    /// A side's open interest stays within this share of the pool's coin reserve
    pub pool_oi_cap_bps: u64,
    /// The gap an open does not pay for, and the widest it may pay for
    pub free_gap_bps: u64,
    pub max_gap_bps: u64,
    /// The price read at the newest observation; it holds until the next one
    pub last_price: u64,
    pub last_sampled_at: i64,
    pub oi_long: u64,
    pub oi_short: u64,
    pub index: u16,
    /// Index of the newest observation, and how many are stored
    pub head: u16,
    pub len: u16,
    pub pool_kind: u8,
    /// Which of a Raydium pool's two tokens is the coin; 0 for PumpSwap
    pub base_side: u8,
    pub quote_decimals: u8,
    pub status: u8,
    pub bump: u8,
    /// How the quote token's dollars are read: 0 from Pyth or none (the collateral), QUOTE_FROM_POOL from its pool
    pub quote_source: u8,
    pub _pad: [u8; 4],
    pub samples: [Sample; BUCKETS],
    pub obs: [Observation; RING],
}

impl Market {
    pub const SPACE: usize = 8 + core::mem::size_of::<Market>();

    /// The stored observations, oldest first.
    pub fn observations(&self) -> Vec<Obs> {
        let len = self.len as usize;
        (0..len).map(|k| self.obs[(self.head as usize + RING + 1 - len + k) % RING].obs()).collect()
    }

    pub fn newest(&self) -> Obs {
        self.obs[self.head as usize % RING].obs()
    }

    /// Appends an observation, overwriting the oldest once the ring is full.
    pub fn push(&mut self, o: Obs) {
        self.head = ((self.head as usize + 1) % RING) as u16;
        self.len = (self.len as usize + 1).min(RING) as u16;
        self.obs[self.head as usize] = Observation::from_obs(o);
    }

    /// The average over the window ending now.
    pub fn mark_now(&self, now: i64) -> Option<u64> {
        twap::mark_now(&self.observations(), self.last_price, now, self.window_sec as i64)
    }

    pub fn mark_age(&self, now: i64) -> u64 {
        now.saturating_sub(self.newest().ts).max(0) as u64
    }

    pub fn buckets(&self) -> [Bucket; BUCKETS] {
        self.samples.map(|s| Bucket { start: s.start, high: s.high, low: s.low })
    }

    pub fn set_buckets(&mut self, b: &[Bucket; BUCKETS]) {
        self.samples = b.map(|b| Sample { start: b.start, high: b.high, low: b.low });
    }

    pub fn oi_mut(&mut self, side: Side) -> &mut u64 {
        match side {
            Side::Long => &mut self.oi_long,
            Side::Short => &mut self.oi_short,
        }
    }
}

/// A market's settings, at listing and after.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketSettings {
    pub window_sec: u64,
    pub min_interval_sec: u64,
    pub max_step_bps: u64,
    pub sample_window_sec: u64,
    pub max_quote_age_sec: u64,
    pub max_quote_conf_bps: u64,
    pub pool_oi_cap_bps: u64,
    pub free_gap_bps: u64,
    pub max_gap_bps: u64,
}

impl MarketSettings {
    pub fn validate(&self) -> bool {
        self.window_sec > 0
            && self.window_sec <= i64::MAX as u64
            && self.min_interval_sec > 0
            // the window must be covered by the ring at the shortest interval
            && self.window_sec <= self.min_interval_sec.saturating_mul(RING as u64 - 2)
            && self.max_step_bps <= 10_000
            && self.sample_window_sec >= BUCKETS as u64
            && self.max_quote_age_sec > 0
            && self.pool_oi_cap_bps <= 10_000
            && self.free_gap_bps <= self.max_gap_bps
            && self.max_gap_bps < 10_000
    }

    pub fn apply(&self, m: &mut Market) {
        m.window_sec = self.window_sec;
        m.min_interval_sec = self.min_interval_sec;
        m.max_step_bps = self.max_step_bps;
        m.sample_window_sec = self.sample_window_sec;
        m.max_quote_age_sec = self.max_quote_age_sec;
        m.max_quote_conf_bps = self.max_quote_conf_bps;
        m.pool_oi_cap_bps = self.pool_oi_cap_bps;
        m.free_gap_bps = self.free_gap_bps;
        m.max_gap_bps = self.max_gap_bps;
    }
}

#[account]
#[derive(InitSpace)]
pub struct UserAccount {
    pub owner: Pubkey,
    pub balance: u64,
    /// Still owed on this user's open tickets, paid or not, until claimed into the balance
    pub queued: u64,
    /// Pubkey::default() when there is no session
    pub session_key: Pubkey,
    pub session_expires_at: i64,
    pub next_position_id: u64,
    pub next_ticket_id: u64,
    pub bump: u8,
}

impl UserAccount {
    pub fn can_trade(&self, signer: &Pubkey, now: i64) -> bool {
        *signer == self.owner || (self.session_key != Pubkey::default() && *signer == self.session_key && now < self.session_expires_at)
    }

    /// `can_trade`, or the signer is the live session key on the owner's bust-program account, when one is passed
    pub fn can_trade_with(&self, signer: &Pubkey, now: i64, bust_user: Option<&AccountInfo>) -> bool {
        self.can_trade(signer, now) || bust_user.is_some_and(|b| bust_session_signs(b, &self.owner, signer, now))
    }
}

/// The owner's bust-program account, read as bust-program lays it out (discriminator, owner at 8, balance, reserved and
/// queued, session key at 64, its expiry at 96). True when it is that owner's account at bust-program's own address
/// and `signer` is its live session key
pub fn bust_session_signs(bust_user: &AccountInfo, owner: &Pubkey, signer: &Pubkey, now: i64) -> bool {
    if *bust_user.owner != BUST_PROGRAM {
        return false;
    }
    let (expected, _) = Pubkey::find_program_address(&[BUST_USER_SEED, owner.as_ref()], &BUST_PROGRAM);
    if *bust_user.key != expected {
        return false;
    }
    let Ok(d) = bust_user.try_borrow_data() else {
        return false;
    };
    if d.len() < 104 || d[8..40] != owner.to_bytes() {
        return false;
    }
    let key = &d[64..96];
    let expires = i64::from_le_bytes(d[96..104].try_into().unwrap());
    key != [0u8; 32] && key == signer.as_ref() && now < expires
}

#[account]
#[derive(InitSpace)]
pub struct Position {
    pub owner: Pubkey,
    pub id: u64,
    pub market: Pubkey,
    pub side: Side,
    pub margin: u64,
    pub leverage: u16,
    pub notional: u64,
    pub entry_price: u64,
    pub bust_price: u64,
    pub opened_at: i64,
    /// Paid the rent and gets it back when the position closes
    pub rent_payer: Pubkey,
    pub bump: u8,
}

/// A win the vault could not pay, waiting in the queue: it covers [start, start + amount) of everything ever queued,
/// and is paid as paid_cumulative passes over it
#[account]
#[derive(InitSpace)]
pub struct Ticket {
    pub owner: Pubkey,
    pub id: u64,
    pub start: u64,
    pub amount: u64,
    pub claimed: u64,
    pub rent_payer: Pubkey,
    pub bump: u8,
}

impl Ticket {
    pub fn paid(&self, paid_cumulative: u64) -> u64 {
        paid_cumulative.saturating_sub(self.start).min(self.amount)
    }
}
