use anchor_lang::prelude::*;
use bust_perp_rules::open::Refusal;

#[error_code]
pub enum PerpError {
    #[msg("Program is paused")]
    Paused,
    #[msg("Signer is neither the owner nor an active session key")]
    Unauthorized,
    #[msg("Leverage out of range")]
    InvalidLeverage,
    #[msg("Margin below minimum")]
    MarginTooSmall,
    #[msg("Insufficient balance")]
    InsufficientBalance,
    #[msg("Position size exceeds the open interest cap")]
    OpenInterestCap,
    #[msg("The mark has no observation recent enough: update it in the same transaction")]
    StaleMark,
    #[msg("The pool cannot be read: closed, not open for swaps, or a stale quote price")]
    PoolUnreadable,
    #[msg("The keeper has not sampled the pool within the window")]
    Unsampled,
    #[msg("The gap between the pool and the mark is wider than an open may pay for")]
    Gap,
    #[msg("The gap costs more than the trader allowed")]
    GapFeeTooHigh,
    #[msg("The market takes no new positions")]
    MarketClosed,
    #[msg("Position is not liquidatable at the mark")]
    NotLiquidatable,
    #[msg("An account is not the one the market expects")]
    WrongAccount,
    #[msg("The pool's program is not one a market can read")]
    UnknownPool,
    #[msg("Not enough history for the average")]
    ShortHistory,
    #[msg("Session expiry out of range")]
    InvalidSession,
    #[msg("Invalid config parameter")]
    InvalidConfig,
    #[msg("Arithmetic overflow")]
    MathOverflow,
    #[msg("Amount must be positive")]
    ZeroAmount,
    #[msg("Nothing to withdraw")]
    NothingToWithdraw,
    #[msg("Only the keeper samples the pool")]
    NotKeeper,
    #[msg("Too little at the deposit address to sweep")]
    DepositTooSmall,
}

impl From<Refusal> for PerpError {
    fn from(r: Refusal) -> Self {
        match r {
            Refusal::Leverage => PerpError::InvalidLeverage,
            Refusal::MarginTooSmall => PerpError::MarginTooSmall,
            Refusal::StaleMark => PerpError::StaleMark,
            Refusal::PoolUnreadable => PerpError::PoolUnreadable,
            Refusal::Unsampled => PerpError::Unsampled,
            Refusal::Gap => PerpError::Gap,
            Refusal::OiCap => PerpError::OpenInterestCap,
        }
    }
}
