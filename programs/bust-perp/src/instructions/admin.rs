use anchor_lang::prelude::*;
use anchor_spl::token::{transfer_checked, Mint, Token, TokenAccount, TransferChecked};

use crate::{constants::*, error::PerpError, state::*};

// ---------- initialize

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    pub usdc_mint: Account<'info, Mint>,
    #[account(init, payer = admin, space = 8 + Config::INIT_SPACE, seeds = [CONFIG_SEED], bump)]
    pub config: Account<'info, Config>,
    #[account(init, payer = admin, space = 8 + Vault::INIT_SPACE, seeds = [VAULT_SEED], bump)]
    pub vault: Account<'info, Vault>,
    #[account(init, payer = admin, seeds = [VAULT_TOKENS_SEED], bump, token::mint = usdc_mint, token::authority = vault)]
    pub vault_tokens: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

/// The vault starts empty: no capital is put in, and none is needed for anyone to trade
pub fn handle_initialize(ctx: Context<Initialize>, params: Params, keeper: Pubkey) -> Result<()> {
    require!(params.validate(), PerpError::InvalidConfig);
    ctx.accounts.config.set_inner(Config {
        admin: ctx.accounts.admin.key(),
        keeper,
        usdc_mint: ctx.accounts.usdc_mint.key(),
        paused: false,
        params,
        market_count: 0,
        bump: ctx.bumps.config,
    });
    ctx.accounts.vault.set_inner(Vault {
        cash: 0,
        user_balances: 0,
        open_margin: 0,
        fees_accrued: 0,
        queue_total: 0,
        queue_unclaimed: 0,
        queued_cumulative: 0,
        paid_cumulative: 0,
        oi_long_total: 0,
        oi_short_total: 0,
        bump: ctx.bumps.vault,
        tokens_bump: ctx.bumps.vault_tokens,
    });
    Ok(())
}

// ---------- update_config / set_paused

#[derive(Accounts)]
pub struct AdminOnly<'info> {
    pub admin: Signer<'info>,
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump, has_one = admin)]
    pub config: Account<'info, Config>,
}

pub fn handle_update_config(ctx: Context<AdminOnly>, params: Params, keeper: Pubkey) -> Result<()> {
    require!(params.validate(), PerpError::InvalidConfig);
    let config = &mut ctx.accounts.config;
    config.params = params;
    config.keeper = keeper;
    Ok(())
}

/// Stops new positions. Closing, liquidating and claiming go on: nobody is kept in a position
pub fn handle_set_paused(ctx: Context<AdminOnly>, paused: bool) -> Result<()> {
    ctx.accounts.config.paused = paused;
    Ok(())
}

// ---------- withdraw_fees

#[derive(Accounts)]
pub struct WithdrawFees<'info> {
    pub admin: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = admin, has_one = usdc_mint)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [VAULT_SEED], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    #[account(mut, seeds = [VAULT_TOKENS_SEED], bump = vault.tokens_bump)]
    pub vault_tokens: Account<'info, TokenAccount>,
    #[account(mut, token::mint = usdc_mint)]
    pub destination: Account<'info, TokenAccount>,
    pub usdc_mint: Account<'info, Mint>,
    pub token_program: Program<'info, Token>,
}

/// Moves the fees taken so far out of the vault. Only fees: the vault's cash, which pays winners and the queue,
/// cannot be withdrawn by anyone
pub fn handle_withdraw_fees(ctx: Context<WithdrawFees>) -> Result<()> {
    let amount = ctx.accounts.vault.fees_accrued;
    require!(amount > 0, PerpError::NothingToWithdraw);
    ctx.accounts.vault.fees_accrued = 0;
    let bump = [ctx.accounts.vault.bump];
    let seeds: &[&[&[u8]]] = &[&[VAULT_SEED, &bump]];
    transfer_checked(
        CpiContext::new_with_signer(
            ctx.accounts.token_program.key(),
            TransferChecked {
                from: ctx.accounts.vault_tokens.to_account_info(),
                mint: ctx.accounts.usdc_mint.to_account_info(),
                to: ctx.accounts.destination.to_account_info(),
                authority: ctx.accounts.vault.to_account_info(),
            },
            seeds,
        ),
        amount,
        ctx.accounts.usdc_mint.decimals,
    )
}
