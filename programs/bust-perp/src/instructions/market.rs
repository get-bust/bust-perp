//! Markets: listing a pool, its settings, and the two ways its price is kept.
//!
//! `update` adds an observation to the market's average, as the mark program's `Update` does: anyone may call it, and
//! whoever calls it chooses only when, never the price. The price read in a transaction carries no weight in the
//! average that transaction sees; it counts from then on, and it is held within `max_step_bps` of the one before.
//! `sample` adds the pool's price to the keeper's buckets for the gap; only the keeper may, so that a trader can never
//! be the only one sampling.
//!
//! The quote token's dollars come from Pyth (SOL), or, for a token Pyth does not keep on chain, from that
//! token's own PumpSwap pool against the collateral, as aggregators price it. Then every instruction that reads the
//! pool takes the token's vault in the quote price's place and the collateral vault as its first remaining account.

use anchor_lang::prelude::*;
use bust_perp_rules::{buckets, pools, quote, twap, twap::Obs};

use crate::{constants::*, error::PerpError, state::*};

/// A pool's kind from the program that owns it.
pub fn pool_kind(owner: &Pubkey) -> Option<u8> {
    if *owner == PUMPSWAP {
        Some(pools::KIND_PUMPSWAP)
    } else if *owner == RAYDIUM_CPMM || *owner == RAYDIUM_CPMM_DEVNET {
        Some(pools::KIND_RAYDIUM_CPMM)
    } else if *owner == RAYDIUM_AMM_V4 || *owner == RAYDIUM_AMM_V4_DEVNET {
        Some(pools::KIND_RAYDIUM_AMM_V4)
    } else {
        None
    }
}

/// A token account's amount, from an account owned by either token program.
fn token_amount(ai: &AccountInfo) -> Result<u64> {
    require!(*ai.owner == anchor_spl::token::ID || *ai.owner == TOKEN_2022, PerpError::WrongAccount);
    let d = ai.try_borrow_data()?;
    require!(d.len() >= 72, PerpError::WrongAccount);
    Ok(u64::from_le_bytes(d[64..72].try_into().unwrap()))
}

/// The pool's coin reserve in base atoms and its price in collateral atoms per contract, or None when it cannot be
/// read now (not open for swaps, or a stale or wide quote price). An account that is not the market's is an error.
/// `price` is the Pyth account, or the quote token's vault in its own pool with `quote_usdc` that pool's collateral vault.
pub fn read_pool(
    m: &Market,
    pool: &AccountInfo,
    base: &AccountInfo,
    quote_vault: &AccountInfo,
    price: Option<&AccountInfo>,
    quote_usdc: Option<&AccountInfo>,
    now: i64,
) -> Result<Option<(u64, u64)>> {
    require!(*pool.key == m.pool && *base.key == m.base_vault && *quote_vault.key == m.quote_vault, PerpError::WrongAccount);
    require!(pool_kind(pool.owner) == Some(m.pool_kind), PerpError::WrongAccount);
    let (base_amount, quote_amount) = (token_amount(base)?, token_amount(quote_vault)?);
    let Some((base_reserve, quote_reserve)) = pools::reserves(m.pool_kind, &pool.try_borrow_data()?, m.base_side, base_amount, quote_amount, now) else {
        return Ok(None);
    };
    let spot = if m.quote_source == QUOTE_FROM_POOL {
        let (token, usdc) = (price.ok_or(PerpError::WrongAccount)?, quote_usdc.ok_or(PerpError::WrongAccount)?);
        require!(*token.key == m.quote_feed && usdc.key.to_bytes() == m.quote_feed_id, PerpError::WrongAccount);
        twap::spot_through_pool(base_reserve, quote_reserve, m.contract_base_atoms, token_amount(token)?, token_amount(usdc)?)
    } else if m.quote_feed == Pubkey::default() {
        twap::spot(base_reserve, quote_reserve, m.contract_base_atoms)
    } else {
        let ai = price.ok_or(PerpError::WrongAccount)?;
        require!(*ai.key == m.quote_feed && *ai.owner == PYTH_RECEIVER, PerpError::WrongAccount);
        let Some((p, expo)) = quote::read(&ai.try_borrow_data()?, &m.quote_feed_id, now, m.max_quote_age_sec, m.max_quote_conf_bps) else {
            return Ok(None);
        };
        twap::spot_in_collateral(base_reserve, quote_reserve, m.contract_base_atoms, p, expo, m.quote_decimals)
    };
    Ok(spot.map(|s| (base_reserve, s)))
}

// ---------- add_market

#[derive(Accounts)]
pub struct AddMarket<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump, has_one = admin)]
    pub config: Account<'info, Config>,
    #[account(init, payer = admin, space = Market::SPACE, seeds = [MARKET_SEED, pool.key().as_ref()], bump)]
    pub market: AccountLoader<'info, Market>,
    /// CHECK: its owner decides its layout, and the vaults are read from it
    pub pool: UncheckedAccount<'info>,
    /// CHECK: must be the pool's own vault for the coin
    pub base_vault: UncheckedAccount<'info>,
    /// CHECK: must be the pool's own vault for the quote token
    pub quote_vault: UncheckedAccount<'info>,
    /// CHECK: for a pool not quoted in the collateral: the quote token's Pyth price account, or its own PumpSwap pool
    /// against the collateral (then the remaining accounts are that pool's token vault and collateral vault)
    pub quote_price: Option<UncheckedAccount<'info>>,
    pub system_program: Program<'info, System>,
}

/// Lists a pool. The vaults are the pool's own, read from its account. The average starts at the pool's price as if
/// that price had held for a whole window, rather than at the few seconds the market has seen.
pub fn handle_add_market(
    ctx: Context<AddMarket>,
    contract_base_atoms: u64,
    quote_mint: Pubkey,
    quote_feed_id: [u8; 32],
    quote_decimals: u8,
    settings: MarketSettings,
) -> Result<()> {
    require!(settings.validate() && contract_base_atoms > 0, PerpError::InvalidConfig);
    let pool = &ctx.accounts.pool;
    let kind = pool_kind(pool.owner).ok_or(PerpError::UnknownPool)?;
    let (base_vault, quote_vault, base_side) = pools::vaults(kind, &pool.try_borrow_data()?, &quote_mint.to_bytes()).ok_or(PerpError::UnknownPool)?;
    require!(
        ctx.accounts.base_vault.key().to_bytes() == base_vault && ctx.accounts.quote_vault.key().to_bytes() == quote_vault,
        PerpError::WrongAccount
    );
    let usdc_mint = ctx.accounts.config.usdc_mint;
    let in_collateral = quote_mint == usdc_mint;
    let mut quote_source = 0u8;
    let (quote_feed, feed_id) = if in_collateral {
        (Pubkey::default(), [0u8; 32])
    } else {
        let ai = ctx.accounts.quote_price.as_ref().ok_or(PerpError::WrongAccount)?;
        if *ai.owner == PUMPSWAP {
            // the quote token's own pool: its base mint the quote token, quoted in the collateral
            let d = ai.try_borrow_data()?;
            require!(d.len() >= 203 && d[43..75] == quote_mint.to_bytes(), PerpError::UnknownPool);
            let (token_vault, usdc_vault, _) = pools::vaults(pools::KIND_PUMPSWAP, &d, &usdc_mint.to_bytes()).ok_or(PerpError::UnknownPool)?;
            quote_source = QUOTE_FROM_POOL;
            (Pubkey::new_from_array(token_vault), usdc_vault)
        } else {
            require!(*ai.owner == PYTH_RECEIVER && quote_feed_id != [0u8; 32], PerpError::WrongAccount);
            (ai.key(), quote_feed_id)
        }
    };

    let config = &mut ctx.accounts.config;
    let index = config.market_count;
    config.market_count = index.checked_add(1).ok_or(PerpError::MathOverflow)?;

    let mut m = ctx.accounts.market.load_init()?;
    m.pool = pool.key();
    m.base_vault = ctx.accounts.base_vault.key();
    m.quote_vault = ctx.accounts.quote_vault.key();
    m.quote_mint = quote_mint;
    m.quote_feed = quote_feed;
    m.quote_feed_id = feed_id;
    m.quote_source = quote_source;
    m.quote_decimals = quote_decimals;
    m.contract_base_atoms = contract_base_atoms;
    settings.apply(&mut m);
    m.index = index;
    m.pool_kind = kind;
    m.base_side = base_side;
    m.status = MARKET_ACTIVE;
    m.bump = ctx.bumps.market;
    m.head = (RING - 1) as u16;

    let now = Clock::get()?.unix_timestamp;
    let a = &ctx.accounts;
    let read = if quote_source == QUOTE_FROM_POOL {
        let rest = ctx.remaining_accounts;
        read_pool(&m, &a.pool, &a.base_vault, &a.quote_vault, rest.first(), rest.get(1), now)?
    } else {
        let price_ai = a.quote_price.as_ref().map(|a| a.to_account_info());
        read_pool(&m, &a.pool, &a.base_vault, &a.quote_vault, price_ai.as_ref(), None, now)?
    };
    let (_, spot) = read.ok_or(PerpError::PoolUnreadable)?;
    let window = settings.window_sec;
    m.push(Obs { ts: now - window as i64, cum: 0 });
    m.push(Obs { ts: now, cum: spot as u128 * window as u128 });
    m.last_price = spot;
    msg!("market {} at {}", index, spot);
    Ok(())
}

// ---------- set_market

#[derive(Accounts)]
pub struct SetMarket<'info> {
    pub admin: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = admin)]
    pub config: Account<'info, Config>,
    #[account(mut)]
    pub market: AccountLoader<'info, Market>,
}

/// A longer window needs history the ring may not hold yet: the average refuses until it does.
pub fn handle_set_market(ctx: Context<SetMarket>, settings: MarketSettings, status: u8) -> Result<()> {
    require!(settings.validate() && (status == MARKET_ACTIVE || status == MARKET_CLOSE_ONLY), PerpError::InvalidConfig);
    let mut m = ctx.accounts.market.load_mut()?;
    settings.apply(&mut m);
    m.status = status;
    Ok(())
}

// ---------- update (anyone) and sample (the keeper)

#[derive(Accounts)]
pub struct ReadPool<'info> {
    #[account(mut)]
    pub market: AccountLoader<'info, Market>,
    /// CHECK: checked against the market
    pub pool: UncheckedAccount<'info>,
    /// CHECK: checked against the market
    pub base_vault: UncheckedAccount<'info>,
    /// CHECK: checked against the market
    pub quote_vault: UncheckedAccount<'info>,
    /// CHECK: checked against the market, when it has one
    pub quote_price: Option<UncheckedAccount<'info>>,
}

/// Adds an observation once `min_interval_sec` have passed since the last one, and does nothing before, so that it
/// can go in front of any trade. When the pool cannot be read the held price carries on.
pub fn handle_update(ctx: Context<ReadPool>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let mut m = ctx.accounts.market.load_mut()?;
    let last = m.newest();
    if now < last.ts.saturating_add(m.min_interval_sec as i64) {
        return Ok(());
    }
    let cum = twap::cum_at_now(last, m.last_price, now).ok_or(PerpError::MathOverflow)?;
    m.push(Obs { ts: now, cum });
    let a = &ctx.accounts;
    let price_ai = a.quote_price.as_ref().map(|a| a.to_account_info());
    if let Some((_, spot)) = read_pool(&m, &a.pool, &a.base_vault, &a.quote_vault, price_ai.as_ref(), ctx.remaining_accounts.first(), now)? {
        m.last_price = twap::clamp_step(spot, m.last_price, m.max_step_bps);
    }
    Ok(())
}

#[derive(Accounts)]
pub struct SamplePool<'info> {
    pub keeper: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = keeper @ PerpError::NotKeeper)]
    pub config: Account<'info, Config>,
    pub read: ReadPool<'info>,
}

pub fn handle_sample(ctx: Context<SamplePool>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let a = &ctx.accounts.read;
    let mut m = a.market.load_mut()?;
    let price_ai = a.quote_price.as_ref().map(|a| a.to_account_info());
    let (_, spot) = read_pool(&m, &a.pool, &a.base_vault, &a.quote_vault, price_ai.as_ref(), ctx.remaining_accounts.first(), now)?.ok_or(PerpError::PoolUnreadable)?;
    let mut b = m.buckets();
    buckets::record(&mut b, m.sample_window_sec, now, spot);
    m.set_buckets(&b);
    m.last_sampled_at = now;
    Ok(())
}
