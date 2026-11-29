use anchor_lang::prelude::*;

use crate::state::Side;

#[event]
pub struct PositionOpened {
    pub owner: Pubkey,
    pub position: Pubkey,
    pub market: Pubkey,
    pub side: Side,
    pub margin: u64,
    pub leverage: u16,
    pub notional: u64,
    pub entry_price: u64,
    pub bust_price: u64,
    pub gap_fee: u64,
}

#[event]
pub struct PositionClosed {
    pub owner: Pubkey,
    pub position: Pubkey,
    pub market: Pubkey,
    pub exit_price: u64,
    pub liquidated: bool,
    pub raw_pnl: i64,
    /// Back to the balance now
    pub paid: u64,
    /// Waiting in the queue on a ticket
    pub queued: u64,
    pub fee: u64,
}

#[event]
pub struct QueuePaid {
    pub amount: u64,
    pub paid_cumulative: u64,
    pub queue_total: u64,
}

#[event]
pub struct TicketClaimed {
    pub owner: Pubkey,
    pub ticket: Pubkey,
    pub amount: u64,
    pub closed: bool,
}

#[event]
pub struct DepositSwept {
    pub owner: Pubkey,
    pub amount: u64,
}

#[event]
pub struct MovedToBust {
    pub owner: Pubkey,
    pub amount: u64,
}
