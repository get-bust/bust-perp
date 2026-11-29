//! Opening, closing and liquidating, each in one transaction at the market's average. There is no order to fill
//! later: the price is the average up to now, which the trade's own transaction cannot move.

use anchor_lang::{
    prelude::*,
    system_program::{self as sys, Allocate, Assign, CreateAccount, Transfer},
};
use bust_perp_rules::{
    buckets,
    caps::Exposure,
    open::{quote_open, MarketView, PoolView, VaultView},
    settle::{self, Book, Closing, Settlement},
};

use crate::{
    constants::*,
    error::PerpError,
    events::{PositionClosed, PositionOpened},
    instructions::market::read_pool,
    state::*,
};

// ---------- open

#[derive(Accounts)]
pub struct Open<'info> {
    /// The owner or its session key
    pub authority: Signer<'info>,
    /// Pays the position's rent and gets it back when the position closes; can be a relayer
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [VAULT_SEED], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    #[account(mut)]
    pub market: AccountLoader<'info, Market>,
    #[account(mut, seeds = [USER_SEED, user.owner.as_ref()], bump = user.bump)]
    pub user: Account<'info, UserAccount>,
    #[account(
        init,
        payer = payer,
        space = 8 + Position::INIT_SPACE,
        seeds = [POSITION_SEED, user.owner.as_ref(), &user.next_position_id.to_le_bytes()],
        bump,
    )]
    pub position: Account<'info, Position>,
    /// CHECK: checked against the market
    pub pool: UncheckedAccount<'info>,
    /// CHECK: checked against the market
    pub base_vault: UncheckedAccount<'info>,
    /// CHECK: checked against the market
    pub quote_vault: UncheckedAccount<'info>,
    /// CHECK: checked against the market, when it has one
    pub quote_price: Option<UncheckedAccount<'info>>,
    pub system_program: Program<'info, System>,
    /// CHECK: the owner's bust-program account, when its session key signs; checked by address and owner
    pub bust_user: Option<UncheckedAccount<'info>>,
}

/// Opens `margin` × `leverage` on `side` at the mark. On the side the mark is moving toward, the gap the keeper saw is
/// paid on top of the margin, to the vault; `max_gap_fee` is the most the trader will pay, since the gap can move
/// between a quote and the transaction.
pub fn handle_open(ctx: Context<Open>, side: Side, margin: u64, leverage: u16, max_gap_fee: u64) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let a = &ctx.accounts;
    let params = a.config.params;
    require!(!a.config.paused, PerpError::Paused);
    let bust_user = a.bust_user.as_ref().map(|b| b.to_account_info());
    require!(a.user.can_trade_with(&a.authority.key(), now, bust_user.as_ref()), PerpError::Unauthorized);

    let market_key = a.market.key();
    let mut m = a.market.load_mut()?;
    require!(m.status == MARKET_ACTIVE, PerpError::MarketClosed);
    let mark = m.mark_now(now).ok_or(PerpError::ShortHistory)?;
    let price_ai = a.quote_price.as_ref().map(|a| a.to_account_info());
    let pool = read_pool(&m, &a.pool, &a.base_vault, &a.quote_vault, price_ai.as_ref(), ctx.remaining_accounts.first(), now)?.map(|(base_reserve, spot)| {
        let (high, low) = buckets::range(&m.buckets(), m.sample_window_sec, now, spot);
        PoolView { base_reserve, spot, high, low }
    });
    let view = MarketView {
        mark,
        mark_age_secs: m.mark_age(now),
        pool,
        sampled: m.last_sampled_at > 0 && now.saturating_sub(m.last_sampled_at) <= m.sample_window_sec as i64,
        contract_base_atoms: m.contract_base_atoms,
    };
    let vault_view = VaultView { net_equity: a.vault.net_equity(), queue_total: a.vault.queue_total };
    let on_side = match side {
        Side::Long => Exposure { market: m.oi_long, total: a.vault.oi_long_total },
        Side::Short => Exposure { market: m.oi_short, total: a.vault.oi_short_total },
    };
    let q = quote_open(&params.open(&m), &params.caps(), &view, &vault_view, on_side, side.into(), margin, leverage).map_err(PerpError::from)?;
    require!(q.gap_fee <= max_gap_fee, PerpError::GapFeeTooHigh);

    let oi = m.oi_mut(side);
    *oi = oi.checked_add(q.notional).ok_or(PerpError::MathOverflow)?;
    drop(m);

    let cost = margin.checked_add(q.gap_fee).ok_or(PerpError::MathOverflow)?;
    let a = ctx.accounts;
    let user = &mut a.user;
    user.balance = user.balance.checked_sub(cost).ok_or(PerpError::InsufficientBalance)?;
    let id = user.next_position_id;
    user.next_position_id = id.checked_add(1).ok_or(PerpError::MathOverflow)?;
    let vault = &mut a.vault;
    vault.user_balances = vault.user_balances.checked_sub(cost).ok_or(PerpError::MathOverflow)?;
    vault.open_margin = vault.open_margin.checked_add(margin).ok_or(PerpError::MathOverflow)?;
    vault.cash = vault.cash.checked_add(q.gap_fee).ok_or(PerpError::MathOverflow)?;
    let total = match side {
        Side::Long => &mut vault.oi_long_total,
        Side::Short => &mut vault.oi_short_total,
    };
    *total = total.checked_add(q.notional).ok_or(PerpError::MathOverflow)?;

    let owner = user.owner;
    a.position.set_inner(Position {
        owner,
        id,
        market: market_key,
        side,
        margin,
        leverage,
        notional: q.notional,
        entry_price: q.entry,
        bust_price: q.bust,
        opened_at: now,
        rent_payer: a.payer.key(),
        bump: ctx.bumps.position,
    });
    emit!(PositionOpened {
        owner,
        position: a.position.key(),
        market: market_key,
        side,
        margin,
        leverage,
        notional: q.notional,
        entry_price: q.entry,
        bust_price: q.bust,
        gap_fee: q.gap_fee,
    });
    Ok(())
}

// ---------- settle (close and liquidate)

/// Takes the position out of the open interest and settles it at `exit` (bust-program's rules), crediting the owner
/// with what the cash paid. Returns the settlement and, when part of a win is queued, where its ticket starts.
fn settle_position(params: &Params, vault: &mut Vault, m: &mut Market, user: &mut UserAccount, pos: &Position, exit: u64, liquidate: bool) -> Result<(Settlement, u64)> {
    let oi = m.oi_mut(pos.side);
    *oi = oi.saturating_sub(pos.notional);
    let total = match pos.side {
        Side::Long => &mut vault.oi_long_total,
        Side::Short => &mut vault.oi_short_total,
    };
    *total = total.saturating_sub(pos.notional);
    vault.open_margin = vault.open_margin.checked_sub(pos.margin).ok_or(PerpError::MathOverflow)?;

    let mut book = Book { cash: vault.cash, queue_total: vault.queue_total, fees_accrued: vault.fees_accrued };
    let closing = Closing { side: pos.side.into(), margin: pos.margin, notional: pos.notional, entry: pos.entry_price, bust: pos.bust_price };
    let s = settle::settle(&mut book, &closing, exit, liquidate, params.win_fee_ppm, params.loss_fee_ppm);
    vault.cash = book.cash;
    vault.queue_total = book.queue_total;
    vault.fees_accrued = book.fees_accrued;

    user.balance = user.balance.checked_add(s.paid).ok_or(PerpError::MathOverflow)?;
    vault.user_balances = vault.user_balances.checked_add(s.paid).ok_or(PerpError::MathOverflow)?;
    let start = vault.queued_cumulative;
    if s.queued > 0 {
        vault.queued_cumulative = vault.queued_cumulative.checked_add(s.queued).ok_or(PerpError::MathOverflow)?;
        user.queued = user.queued.checked_add(s.queued).ok_or(PerpError::MathOverflow)?;
    }
    Ok((s, start))
}

fn emit_closed(pos: &Account<Position>, exit: u64, s: &Settlement) {
    emit!(PositionClosed {
        owner: pos.owner,
        position: pos.key(),
        market: pos.market,
        exit_price: exit,
        liquidated: s.liquidated,
        raw_pnl: s.raw_pnl.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
        paid: s.paid,
        queued: s.queued,
        fee: s.fee,
    });
}

/// Opens the owner's next ticket for the part of a win the vault could not pay. Whoever closes pays the rent and gets
/// it back when the ticket is fully claimed.
fn open_ticket<'info>(
    ticket: &UncheckedAccount<'info>,
    payer: &Signer<'info>,
    system: &Program<'info, System>,
    user: &mut UserAccount,
    bump: u8,
    start: u64,
    amount: u64,
) -> Result<()> {
    let (owner, id) = (user.owner, user.next_ticket_id);
    let space = 8 + Ticket::INIT_SPACE;
    let rent = Rent::get()?.minimum_balance(space);
    let (id_bytes, bump_bytes) = (id.to_le_bytes(), [bump]);
    let seeds: &[&[&[u8]]] = &[&[TICKET_SEED, owner.as_ref(), &id_bytes, &bump_bytes]];
    let info = ticket.to_account_info();
    // Anyone can send lamports to the PDA beforehand. Creating it must work then too, or one lamport would be enough
    // to block a winning close
    if info.lamports() == 0 {
        let accounts = CreateAccount { from: payer.to_account_info(), to: info.clone() };
        sys::create_account(CpiContext::new_with_signer(system.key(), accounts, seeds), rent, space as u64, &crate::ID)?;
    } else {
        let top_up = rent.saturating_sub(info.lamports());
        if top_up > 0 {
            let accounts = Transfer { from: payer.to_account_info(), to: info.clone() };
            sys::transfer(CpiContext::new(system.key(), accounts), top_up)?;
        }
        let accounts = Allocate { account_to_allocate: info.clone() };
        sys::allocate(CpiContext::new_with_signer(system.key(), accounts, seeds), space as u64)?;
        let accounts = Assign { account_to_assign: info.clone() };
        sys::assign(CpiContext::new_with_signer(system.key(), accounts, seeds), &crate::ID)?;
    }
    let record = Ticket { owner, id, start, amount, claimed: 0, rent_payer: payer.key(), bump };
    record.try_serialize(&mut &mut info.try_borrow_mut_data()?[..])?;
    user.next_ticket_id = id.checked_add(1).ok_or(PerpError::MathOverflow)?;
    Ok(())
}

// ---------- close

#[derive(Accounts)]
pub struct Close<'info> {
    /// The owner or its session key
    pub authority: Signer<'info>,
    /// Pays a ticket's rent when part of a win is queued
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [VAULT_SEED], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    #[account(mut, address = position.market @ PerpError::WrongAccount)]
    pub market: AccountLoader<'info, Market>,
    #[account(mut, seeds = [USER_SEED, position.owner.as_ref()], bump = user.bump)]
    pub user: Account<'info, UserAccount>,
    #[account(mut, close = rent_payer, seeds = [POSITION_SEED, position.owner.as_ref(), &position.id.to_le_bytes()], bump = position.bump)]
    pub position: Account<'info, Position>,
    /// CHECK: Paid the position's rent and gets it back (address stored on the position)
    #[account(mut, address = position.rent_payer @ PerpError::WrongAccount)]
    pub rent_payer: UncheckedAccount<'info>,
    /// CHECK: The PDA of the owner's next ticket; created only if the close queues part of a win
    #[account(mut, seeds = [TICKET_SEED, position.owner.as_ref(), &user.next_ticket_id.to_le_bytes()], bump)]
    pub ticket: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
    /// CHECK: the owner's bust-program account, when its session key signs; checked by address and owner
    pub bust_user: Option<UncheckedAccount<'info>>,
}

/// Closes at the mark, whatever its age and whether or not the program is paused: nobody is kept in a position. A
/// trader who wants a fresher mark puts an update in front.
pub fn handle_close(ctx: Context<Close>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let a = ctx.accounts;
    let bust_user = a.bust_user.as_ref().map(|b| b.to_account_info());
    require!(a.user.can_trade_with(&a.authority.key(), now, bust_user.as_ref()), PerpError::Unauthorized);
    let mut m = a.market.load_mut()?;
    let exit = m.mark_now(now).ok_or(PerpError::ShortHistory)?;
    let pos = (*a.position).clone();
    let (s, start) = settle_position(&a.config.params, &mut a.vault, &mut m, &mut a.user, &pos, exit, false)?;
    drop(m);
    if s.queued > 0 {
        open_ticket(&a.ticket, &a.payer, &a.system_program, &mut a.user, ctx.bumps.ticket, start, s.queued)?;
    }
    emit_closed(&a.position, exit, &s);
    Ok(())
}

// ---------- liquidate

#[derive(Accounts)]
pub struct Liquidate<'info> {
    /// Anyone; the keeper does it
    pub liquidator: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [VAULT_SEED], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    #[account(mut, address = position.market @ PerpError::WrongAccount)]
    pub market: AccountLoader<'info, Market>,
    #[account(mut, seeds = [USER_SEED, position.owner.as_ref()], bump = user.bump)]
    pub user: Account<'info, UserAccount>,
    #[account(mut, close = rent_payer, seeds = [POSITION_SEED, position.owner.as_ref(), &position.id.to_le_bytes()], bump = position.bump)]
    pub position: Account<'info, Position>,
    /// CHECK: Paid the position's rent and gets it back (address stored on the position)
    #[account(mut, address = position.rent_payer @ PerpError::WrongAccount)]
    pub rent_payer: UncheckedAccount<'info>,
}

/// Liquidates a position at or past its bust price at the mark. The mark must be fresh, so that nobody liquidates on
/// a price the market has left behind.
pub fn handle_liquidate(ctx: Context<Liquidate>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let a = ctx.accounts;
    let mut m = a.market.load_mut()?;
    require!(m.mark_age(now) <= a.config.params.max_mark_age_sec, PerpError::StaleMark);
    let exit = m.mark_now(now).ok_or(PerpError::ShortHistory)?;
    let pos = (*a.position).clone();
    require!(settle::is_bust(pos.side.into(), exit, pos.bust_price), PerpError::NotLiquidatable);
    let (s, _) = settle_position(&a.config.params, &mut a.vault, &mut m, &mut a.user, &pos, exit, true)?;
    drop(m);
    emit_closed(&a.position, exit, &s);
    Ok(())
}
