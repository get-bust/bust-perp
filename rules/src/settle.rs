//! Settlement, as bust-program settles a close or a liquidation. Amounts are collateral atoms (USDC, 6 decimals);
//! prices are collateral atoms per contract, as the pool's average gives them. Only ratios of prices are used, so the
//! unit of a price does not matter as long as entry and exit share it.

use crate::{Side, PPM, SCALE};

const PPM_TO_SCALE: u128 = SCALE / PPM;

/// The price at which a position has lost its margin, less a buffer so that the whole margin is still there to take.
pub fn bust_price(side: Side, entry: u64, leverage: u16, liq_buffer_ppm: u32) -> u64 {
    let entry = entry as u128;
    let inv_lev = SCALE / leverage.max(1) as u128;
    let buffer = liq_buffer_ppm as u128 * PPM_TO_SCALE;
    let factor = match side {
        Side::Long => (SCALE + buffer).saturating_sub(inv_lev),
        Side::Short => (SCALE + inv_lev).saturating_sub(buffer),
    };
    u64::try_from(entry * factor / SCALE).unwrap_or(u64::MAX)
}

pub fn is_bust(side: Side, price: u64, bust: u64) -> bool {
    match side {
        Side::Long => price <= bust,
        Side::Short => price >= bust,
    }
}

/// Profit (+) or loss (−) of `notional` from `entry` to `exit`.
pub fn raw_pnl(side: Side, entry: u64, exit: u64, notional: u64) -> i128 {
    if entry == 0 {
        return 0;
    }
    let diff = exit as i128 - entry as i128;
    let pnl = (notional as i128).saturating_mul(diff) / entry as i128;
    match side {
        Side::Long => pnl,
        Side::Short => -pnl,
    }
}

pub fn fee_of(amount: u64, fee_ppm: u32) -> u64 {
    (amount as u128 * fee_ppm as u128 / PPM) as u64
}

/// The vault's side of a settlement: the cash it pays wins from, what it owes the queue, and the fees it has taken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Book {
    pub cash: u64,
    pub queue_total: u64,
    pub fees_accrued: u64,
}

/// The position being settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closing {
    pub side: Side,
    pub margin: u64,
    pub notional: u64,
    pub entry: u64,
    pub bust: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settlement {
    pub liquidated: bool,
    pub raw_pnl: i128,
    /// Back to the trader's balance now: what is left of the margin, and the profit the cash paid.
    pub paid: u64,
    /// The profit the cash could not pay: a ticket in the queue.
    pub queued: u64,
    pub fee: u64,
}

/// Settles `pos` at `exit`, a liquidation when `liquidate` or when `exit` is at or past the bust price.
///
/// - Bust: the whole margin goes to the vault, less the loss fee.
/// - A loss: the loss goes to the vault, less the loss fee, and the rest of the margin back to the trader.
/// - A win: the margin always comes back. The profit less the win fee is paid from the cash when it covers it; when it
///   covers part, that part is paid and no fee is taken; the rest is queued. While anything is queued already, a win
///   is queued whole, so nobody is paid ahead of the queue, and a loss pays no fee, so all of it goes to the queue.
pub fn settle(book: &mut Book, pos: &Closing, exit: u64, liquidate: bool, win_fee_ppm: u32, loss_fee_ppm: u32) -> Settlement {
    let queue_empty = book.queue_total == 0;
    let raw = raw_pnl(pos.side, pos.entry, exit, pos.notional);
    let margin = pos.margin;
    let mut s = Settlement { raw_pnl: raw, ..Default::default() };

    if liquidate || is_bust(pos.side, exit, pos.bust) {
        s.liquidated = true;
        s.fee = if queue_empty { fee_of(margin, loss_fee_ppm) } else { 0 };
        book.cash = book.cash.saturating_add(margin - s.fee);
    } else if raw < 0 {
        let loss = u64::try_from(-raw).unwrap_or(u64::MAX).min(margin);
        s.fee = if queue_empty { fee_of(loss, loss_fee_ppm) } else { 0 };
        book.cash = book.cash.saturating_add(loss - s.fee);
        s.paid = margin - loss;
    } else {
        let gain = u64::try_from(raw).unwrap_or(u64::MAX);
        let fee = fee_of(gain, win_fee_ppm);
        let net = gain - fee;
        let profit = if queue_empty && book.cash >= gain {
            book.cash -= gain;
            s.fee = fee;
            net
        } else if queue_empty {
            let partial = book.cash.min(net);
            book.cash -= partial;
            partial
        } else {
            0
        };
        s.queued = net - profit;
        s.paid = margin.saturating_add(profit);
        book.queue_total = book.queue_total.saturating_add(s.queued);
    }
    book.fees_accrued = book.fees_accrued.saturating_add(s.fee);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEE: u32 = 20_000; // 2%

    fn usdc(x: f64) -> u64 {
        (x * 1e6).round() as u64
    }

    /// 100 USDC at 10x, long from a mark of 4.000000 a contract.
    fn long() -> Closing {
        let entry = 4_000_000;
        Closing { side: Side::Long, margin: usdc(100.0), notional: usdc(1_000.0), entry, bust: bust_price(Side::Long, entry, 10, 5_000) }
    }

    #[test]
    fn bust_prices_sit_inside_the_margin() {
        // 10x with a 0.5% buffer: a long busts 9.5% down, a short 9.5% up
        assert_eq!(bust_price(Side::Long, 4_000_000, 10, 5_000), 3_620_000);
        assert_eq!(bust_price(Side::Short, 4_000_000, 10, 5_000), 4_380_000);
        // bust-program's 1000x case, prices in 1e-8
        assert_eq!(bust_price(Side::Long, 10_000_000_000, 1000, 500), 9_995_000_000);
        assert!(is_bust(Side::Long, 3_620_000, 3_620_000) && !is_bust(Side::Long, 3_620_001, 3_620_000));
        assert!(is_bust(Side::Short, 4_380_000, 4_380_000) && !is_bust(Side::Short, 4_379_999, 4_380_000));
    }

    #[test]
    fn pnl_has_the_side_s_sign() {
        assert_eq!(raw_pnl(Side::Long, 4_000_000, 4_400_000, usdc(1_000.0)), usdc(100.0) as i128);
        assert_eq!(raw_pnl(Side::Short, 4_000_000, 4_400_000, usdc(1_000.0)), -(usdc(100.0) as i128));
        assert_eq!(raw_pnl(Side::Long, 0, 1, 1), 0);
    }

    #[test]
    fn a_loss_goes_to_the_vault_less_the_fee() {
        let mut book = Book::default();
        // 5% down: 50 lost, 1 fee, 49 to the cash, 50 back
        let s = settle(&mut book, &long(), 3_800_000, false, FEE, FEE);
        assert_eq!((s.paid, s.queued, s.fee, s.liquidated), (usdc(50.0), 0, usdc(1.0), false));
        assert_eq!(book, Book { cash: usdc(49.0), queue_total: 0, fees_accrued: usdc(1.0) });
    }

    #[test]
    fn a_bust_takes_the_whole_margin() {
        let mut book = Book::default();
        let s = settle(&mut book, &long(), 3_620_000, false, FEE, FEE);
        assert_eq!((s.paid, s.fee, s.liquidated), (0, usdc(2.0), true));
        assert_eq!(book.cash, usdc(98.0));
        // a keeper's liquidation at a price short of the bust still takes it all
        let mut book = Book::default();
        assert!(settle(&mut book, &long(), 3_700_000, true, FEE, FEE).liquidated);
        assert_eq!(book.cash, usdc(98.0));
    }

    #[test]
    fn an_empty_vault_queues_the_whole_profit_and_the_margin_comes_back() {
        let mut book = Book::default();
        // 10% up: 100 profit, 2 fee, 98 net; nothing in the cash, no fee taken, all of it queued
        let s = settle(&mut book, &long(), 4_400_000, false, FEE, FEE);
        assert_eq!((s.paid, s.queued, s.fee), (usdc(100.0), usdc(98.0), 0));
        assert_eq!(book, Book { cash: 0, queue_total: usdc(98.0), fees_accrued: 0 });
    }

    #[test]
    fn cash_pays_a_win_it_covers() {
        let mut book = Book { cash: usdc(500.0), ..Default::default() };
        let s = settle(&mut book, &long(), 4_400_000, false, FEE, FEE);
        assert_eq!((s.paid, s.queued, s.fee), (usdc(198.0), 0, usdc(2.0)));
        assert_eq!(book, Book { cash: usdc(400.0), queue_total: 0, fees_accrued: usdc(2.0) });
    }

    #[test]
    fn cash_pays_what_it_can_and_the_rest_waits() {
        let mut book = Book { cash: usdc(30.0), ..Default::default() };
        let s = settle(&mut book, &long(), 4_400_000, false, FEE, FEE);
        assert_eq!((s.paid, s.queued, s.fee), (usdc(130.0), usdc(68.0), 0));
        assert_eq!(book, Book { cash: 0, queue_total: usdc(68.0), fees_accrued: 0 });
    }

    #[test]
    fn nobody_is_paid_ahead_of_the_queue() {
        // cash in the vault, but a ticket waits: the win is queued whole, and a loss pays no fee
        let mut book = Book { cash: usdc(500.0), queue_total: usdc(10.0), fees_accrued: 0 };
        let s = settle(&mut book, &long(), 4_400_000, false, FEE, FEE);
        assert_eq!((s.paid, s.queued, s.fee), (usdc(100.0), usdc(98.0), 0));
        assert_eq!(book.cash, usdc(500.0));
        let s = settle(&mut book, &long(), 3_800_000, false, FEE, FEE);
        assert_eq!((s.paid, s.fee), (usdc(50.0), 0));
        assert_eq!(book.cash, usdc(550.0));
    }

    #[test]
    fn a_coin_that_goes_up_a_thousand_times_settles() {
        let mut book = Book::default();
        let s = settle(&mut book, &long(), 4_000_000_000, false, FEE, FEE);
        assert_eq!(s.queued, fee_of(usdc(999_000.0), 1_000_000 - FEE));
        let short = Closing { side: Side::Short, bust: bust_price(Side::Short, 4_000_000, 10, 5_000), ..long() };
        let s = settle(&mut Book::default(), &short, u64::MAX, false, FEE, FEE);
        assert!(s.liquidated);
    }
}
