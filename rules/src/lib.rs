//! The memecoin perp's rules, in plain integers so they can be tested off chain.
//!
//! The perp is Bust's: traders trade against a vault that starts empty. A loser's margin goes to the vault. A winner's
//! margin comes back at once and the profit is paid from the vault's cash; what the cash cannot cover waits in a queue,
//! first in, first out, and is paid as losers' money comes in. Open interest is capped by the vault's equity, with a
//! floor that lets an empty vault trade, shrinking as the queued debt grows past a bound.
//!
//! What changes for a memecoin is the price. It is the time-weighted average of the coin's pool, read on chain, and a
//! pool can be pushed by whoever trades in it. So on top of Bust's caps an open must also fit
//! - within a share of the pool's depth: the coin reserve valued at the lower of the pool price and the mark, which
//!   pushing the pool either way can only shrink in one of its two terms;
//! - the gap: on the side that would gain as the mark catches up to the pool, the widest gap the keeper sampled in the
//!   last minute is paid as a fee, up to a limit past which nothing opens;
//! - a fresh mark and a keeper sample within the window.
//!
//! `settle` is bust-program's settlement, `caps` its open interest caps; `twap`, `pools` and `quote` are the mark
//! program's average, pool layouts and Pyth reading, and `buckets` the matcher's samples, each kept here without the
//! chain around them.

#![forbid(unsafe_code)]

pub mod buckets;
pub mod caps;
pub mod gap;
pub mod open;
pub mod pools;
pub mod quote;
pub mod settle;
pub mod twap;

/// Rates are in parts per million.
pub const PPM: u128 = 1_000_000;
/// Fixed-point scale for intermediate values.
pub const SCALE: u128 = 1_000_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Long,
    Short,
}
