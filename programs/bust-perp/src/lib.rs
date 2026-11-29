//! Perpetuals on Pump coins, traded against a vault that starts empty, priced by the coin's pool average.
//!
//! The rules are Bust's (bust-program): a loser's margin goes to the vault; a winner's margin comes back at once and
//! its profit is paid from the vault's cash, or waits on a ticket in a first-in, first-out queue that losers' money
//! pays; open interest is capped by the vault, with floors that let an empty vault trade. The price is a market's own
//! time-weighted average of its pool, which anyone may update and nobody can set. On top of Bust's caps an open keeps
//! within a share of the pool's depth, pays the gap the keeper saw between the pool and the average on the side the
//! average is moving toward, and needs a fresh average and a keeper sample. Everything is in one transaction: no
//! order waits for a fill. The arithmetic lives in `bust-perp-rules`, tested without the chain.

pub mod constants;
pub mod error;
pub mod events;
pub mod instructions;
pub mod state;

use anchor_lang::prelude::*;

// Read by explorers, wallets and researchers looking for a way to report a bug. Left out of CPI builds so that a
// program depending on this crate does not carry a second copy.
#[cfg(not(feature = "no-entrypoint"))]
solana_security_txt::security_txt! {
    name: "Bust perp",
    project_url: "https://getbust.trade",
    contacts: "link:https://github.com/get-bust/bust-perp/security/advisories/new,twitter:getbusttrade",
    policy: "https://github.com/get-bust/bust-perp/blob/main/SECURITY.md",
    preferred_languages: "en",
    source_code: "https://github.com/get-bust/bust-perp",
    auditors: "None"
}

pub use constants::*;
pub use instructions::*;
pub use state::*;

declare_id!("Hutus9CXrCqhnR6qHnhuU6pfqWXbgo3fXbn56KXNV7A9");

#[program]
pub mod bust_perp {
    use super::*;

    // ---------- admin
    pub fn initialize(ctx: Context<Initialize>, params: Params, keeper: Pubkey) -> Result<()> {
        instructions::admin::handle_initialize(ctx, params, keeper)
    }

    pub fn update_config(ctx: Context<AdminOnly>, params: Params, keeper: Pubkey) -> Result<()> {
        instructions::admin::handle_update_config(ctx, params, keeper)
    }

    pub fn set_paused(ctx: Context<AdminOnly>, paused: bool) -> Result<()> {
        instructions::admin::handle_set_paused(ctx, paused)
    }

    pub fn withdraw_fees(ctx: Context<WithdrawFees>) -> Result<()> {
        instructions::admin::handle_withdraw_fees(ctx)
    }

    // ---------- markets
    pub fn add_market(
        ctx: Context<AddMarket>,
        contract_base_atoms: u64,
        quote_mint: Pubkey,
        quote_feed_id: [u8; 32],
        quote_decimals: u8,
        settings: MarketSettings,
    ) -> Result<()> {
        instructions::market::handle_add_market(ctx, contract_base_atoms, quote_mint, quote_feed_id, quote_decimals, settings)
    }

    pub fn set_market(ctx: Context<SetMarket>, settings: MarketSettings, status: u8) -> Result<()> {
        instructions::market::handle_set_market(ctx, settings, status)
    }

    /// Anyone: adds an observation to the market's average
    pub fn update_mark(ctx: Context<ReadPool>) -> Result<()> {
        instructions::market::handle_update(ctx)
    }

    /// The keeper: samples the pool for the gap
    pub fn sample_pool(ctx: Context<SamplePool>) -> Result<()> {
        instructions::market::handle_sample(ctx)
    }

    // ---------- users
    pub fn create_user(ctx: Context<CreateUser>) -> Result<()> {
        instructions::user::handle_create_user(ctx)
    }

    pub fn deposit(ctx: Context<MoveFunds>, amount: u64) -> Result<()> {
        instructions::user::handle_deposit(ctx, amount)
    }

    pub fn withdraw(ctx: Context<MoveFunds>, amount: u64) -> Result<()> {
        instructions::user::handle_withdraw(ctx, amount)
    }

    /// Anyone: the USDC at an owner's deposit address into the vault, credited to that owner
    pub fn sweep_deposit(ctx: Context<SweepDeposit>) -> Result<()> {
        instructions::user::handle_sweep_deposit(ctx)
    }

    /// The owner or a session key (here or on bust-program): part of the balance to the owner's bust-program deposit
    /// address
    pub fn withdraw_to_bust(ctx: Context<WithdrawToBust>, amount: u64) -> Result<()> {
        instructions::user::handle_withdraw_to_bust(ctx, amount)
    }

    pub fn set_session(ctx: Context<ManageSession>, session_key: Pubkey, expires_at: i64) -> Result<()> {
        instructions::user::handle_set_session(ctx, session_key, expires_at)
    }

    pub fn revoke_session(ctx: Context<ManageSession>) -> Result<()> {
        instructions::user::handle_revoke_session(ctx)
    }

    // ---------- trading
    pub fn open_position(ctx: Context<Open>, side: Side, margin: u64, leverage: u16, max_gap_fee: u64) -> Result<()> {
        instructions::trade::handle_open(ctx, side, margin, leverage, max_gap_fee)
    }

    pub fn close_position(ctx: Context<Close>) -> Result<()> {
        instructions::trade::handle_close(ctx)
    }

    pub fn liquidate(ctx: Context<Liquidate>) -> Result<()> {
        instructions::trade::handle_liquidate(ctx)
    }

    // ---------- the queue
    pub fn harvest(ctx: Context<Harvest>) -> Result<()> {
        instructions::queue::handle_harvest(ctx)
    }

    pub fn claim_ticket(ctx: Context<ClaimTicket>) -> Result<()> {
        instructions::queue::handle_claim_ticket(ctx)
    }
}
