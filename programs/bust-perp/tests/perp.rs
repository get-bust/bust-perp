//! The perp end to end against a pool written into the bank: an empty vault, the queue, the pool's rules, the mark.

mod common;
use bust_perp_rules::{gap, settle};
use common::*;

/// An open's fee for the gap at the mark now, as the program computes it.
fn expected_gap_fee(env: &Env, high: u64, low: u64, side: bust_perp_rules::Side, notional: u64) -> u64 {
    let bps = gap::gap_bps(high, low, env.mark(), side);
    gap::gap_fee(notional, bps, SETTINGS.free_gap_bps, SETTINGS.max_gap_bps).unwrap()
}

#[test]
fn an_empty_vault_trades_and_a_win_waits_for_the_losers_money() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let (a, b, c) = (env.trader(100.0), env.trader(100.0), env.trader(100.0));

    // the pool allows 100 USDC a side: 5% of its 2,000 USDC of coins
    let long = env.open(&a, Side::Long, usdc(10.0), 10).unwrap();
    let short = env.open(&b, Side::Short, usdc(10.0), 10).unwrap();
    assert_eq!(env.position_state(&long).entry_price, 4_000_000);
    assert_eq!(env.vault_state().cash, 0);
    env.assert_invariant();

    // the coin goes up 20% and stays there for 40 minutes: the average follows
    env.hold(4.8, 2_400);
    assert_eq!(env.mark(), 4_800_000);
    // the short is past its bust price (4.38): its whole margin goes to the vault, less the 2% fee
    env.liquidate(&short).unwrap();
    assert!(!env.exists(&short));
    assert_eq!(env.vault_state().cash, usdc(9.8));
    assert_eq!(env.user_state(&b.key()).balance, usdc(90.0));

    // the long closes 20 up: 9.80 of cash pays what it can, no fee is taken, the rest waits on a ticket
    env.close(&a, &long).unwrap();
    let (v, ua) = (env.vault_state(), env.user_state(&a.key()));
    assert_eq!(ua.balance, usdc(90.0 + 10.0 + 9.8));
    assert_eq!(ua.queued, usdc(9.8));
    assert_eq!((v.cash, v.queue_total), (0, usdc(9.8)));
    let ticket = env.ticket_state(&ticket_pda(&a.key(), 0));
    assert_eq!((ticket.start, ticket.amount), (0, usdc(9.8)));
    env.assert_invariant();

    // a new long at the top, then the coin falls back: its margin pays the queue
    let late = env.open(&c, Side::Long, usdc(10.0), 10).unwrap();
    env.hold(4.0, 2_400);
    env.liquidate(&late).unwrap();
    // with a ticket waiting no fee is taken: all of it goes to the queue
    assert_eq!(env.vault_state().cash, usdc(10.0));
    assert_eq!(env.vault_state().fees_accrued, usdc(0.2));
    env.harvest().unwrap();
    let v = env.vault_state();
    assert_eq!((v.cash, v.queue_total, v.queue_unclaimed, v.paid_cumulative), (usdc(0.2), 0, usdc(9.8), usdc(9.8)));
    env.claim(&a.key(), 0).unwrap();
    assert_eq!(env.user_state(&a.key()).balance, usdc(119.6));
    assert!(!env.exists(&ticket_pda(&a.key(), 0)));
    env.assert_invariant();

    // and the winner takes it all out
    env.withdraw_as(&a, &a.kp.insecure_clone(), usdc(119.6)).unwrap();
    assert_eq!(env.token_balance(&a.tokens), usdc(119.6));
    env.assert_invariant();
}

#[test]
fn a_win_the_cash_covers_is_paid_whole_less_the_fee() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let (loser, winner) = (env.trader(100.0), env.trader(100.0));
    // a loser first: 10% down liquidates a 10x long
    let p = env.open(&loser, Side::Long, usdc(10.0), 10).unwrap();
    env.hold(3.6, 2_400);
    env.liquidate(&p).unwrap();
    assert_eq!(env.vault_state().cash, usdc(9.8));
    // at 3.6 the pool's coins are worth 1,800 USDC: 90 a side, so 100 no longer fits
    expect_err(env.open(&winner, Side::Short, usdc(10.0), 10).map(|_| ()), "OpenInterestCap");
    // a short of 80 from 3.6 to 3.42 (5% down) gains 4, paid from the cash, less 2%
    let q = env.open(&winner, Side::Short, usdc(8.0), 10).unwrap();
    env.hold(3.42, 2_400);
    let exit = env.mark();
    let raw = settle::raw_pnl(bust_perp_rules::Side::Short, 3_600_000, exit, usdc(80.0)) as u64;
    env.close(&winner, &q).unwrap();
    let fee = settle::fee_of(raw, 20_000);
    assert_eq!(env.user_state(&winner.key()).balance, usdc(100.0) + raw - fee);
    let v = env.vault_state();
    assert_eq!((v.cash, v.queue_total, v.fees_accrued), (usdc(9.8) - raw, 0, usdc(0.2) + fee));
    env.assert_invariant();
}

#[test]
fn opens_keep_to_the_pool_and_to_the_trader_s_own_limits() {
    let mut env = Env::new();
    env.advance(15);
    let t = env.trader(100.0);
    // nothing opens before the keeper has sampled the pool
    expect_err(env.open(&t, Side::Long, usdc(1.0), 10).map(|_| ()), "Unsampled");
    env.tick();
    expect_err(env.open(&t, Side::Long, usdc(10.000001), 10).map(|_| ()), "OpenInterestCap");
    expect_err(env.open(&t, Side::Long, usdc(10.0), 11).map(|_| ()), "InvalidLeverage");
    expect_err(env.open(&t, Side::Long, usdc(0.5), 10).map(|_| ()), "MarginTooSmall");
    expect_err(env.open(&t, Side::Long, usdc(101.0), 1).map(|_| ()), "OpenInterestCap");
    let rich = env.trader(10.0);
    expect_err(env.open(&rich, Side::Long, usdc(11.0), 1).map(|_| ()), "InsufficientBalance");
    // the cap is per side: a full long side leaves the short side its own room
    env.open(&t, Side::Long, usdc(10.0), 10).unwrap();
    expect_err(env.open(&t, Side::Long, usdc(1.0), 1).map(|_| ()), "OpenInterestCap");
    env.open(&t, Side::Short, usdc(10.0), 10).unwrap();
    env.assert_invariant();
}

#[test]
fn a_stale_mark_is_refreshed_by_whoever_trades() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let t = env.trader(100.0);
    // 95 s with samples but no observation of the average: too old to open on
    env.advance(95);
    let keeper = env.keeper.insecure_clone();
    let sample = env.sample_ix();
    env.send(&[sample], &[&keeper]).unwrap();
    expect_err(env.open(&t, Side::Long, usdc(1.0), 10).map(|_| ()), "StaleMark");
    // the trader puts an update in front of its own open
    let ixs = [env.update_ix(), env.open_ix(&t.key(), &t.key(), Side::Long, usdc(1.0), 10, u64::MAX)];
    env.send(&ixs, &[&t.kp]).unwrap();
    // an update too soon after the last one does nothing, so it never blocks the trade it is in front of
    let ixs = [env.update_ix(), env.open_ix(&t.key(), &t.key(), Side::Long, usdc(1.0), 10, u64::MAX)];
    env.send(&ixs, &[&t.kp]).unwrap();
}

#[test]
fn the_side_the_mark_moves_toward_pays_the_gap() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let t = env.trader(100.0);
    // the pool jumps 10%: the keeper sees it, the 30-minute average has barely moved
    env.set_pool_price(4.4);
    env.advance(15);
    env.tick();
    let fee = expected_gap_fee(&env, 4_400_000, 4_000_000, bust_perp_rules::Side::Long, usdc(10.0));
    assert!(fee > usdc(0.9), "{fee}");
    expect_err(env.open_with_limit(&t, Side::Long, usdc(1.0), 10, fee - 1).map(|_| ()), "GapFeeTooHigh");
    let before = env.user_state(&t.key()).balance;
    env.open_with_limit(&t, Side::Long, usdc(1.0), 10, fee).unwrap();
    assert_eq!(before - env.user_state(&t.key()).balance, usdc(1.0) + fee);
    assert_eq!(env.vault_state().cash, fee);
    // the other side pays nothing
    let before = env.user_state(&t.key()).balance;
    env.open_with_limit(&t, Side::Short, usdc(1.0), 10, 0).unwrap();
    assert_eq!(before - env.user_state(&t.key()).balance, usdc(1.0));
    // the pool pushed back to the average in the trader's own transaction does not hide it: the keeper saw 4.4
    env.set_pool_price(4.0);
    expect_err(env.open_with_limit(&t, Side::Long, usdc(1.0), 10, 0).map(|_| ()), "GapFeeTooHigh");
    // past 20% nothing opens on the gaining side, whatever it would pay
    env.set_pool_price(5.0);
    env.advance(15);
    env.tick();
    expect_err(env.open(&t, Side::Long, usdc(1.0), 10).map(|_| ()), "Gap");
    env.open_with_limit(&t, Side::Short, usdc(1.0), 10, 0).unwrap();
    env.assert_invariant();
}

#[test]
fn liquidation_needs_the_bust_price_and_a_fresh_mark() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let t = env.trader(100.0);
    let p = env.open(&t, Side::Long, usdc(10.0), 10).unwrap();
    // 2.5% down: not bust
    env.hold(3.9, 2_400);
    expect_err(env.liquidate(&p), "NotLiquidatable");
    env.hold(3.5, 2_400);
    // a mark nobody has observed for 100 s is not liquidated on
    env.advance(100);
    expect_err(env.liquidate(&p), "StaleMark");
    env.tick();
    env.liquidate(&p).unwrap();
    assert_eq!(env.user_state(&t.key()).balance, usdc(90.0));
    env.assert_invariant();
}

#[test]
fn closing_is_never_blocked() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let t = env.trader(100.0);
    let p = env.open(&t, Side::Long, usdc(10.0), 10).unwrap();
    env.set_paused(true);
    expect_err(env.open(&t, Side::Long, usdc(1.0), 10).map(|_| ()), "Paused");
    // paused, and no observation for an hour: the position still closes, at the average held since
    env.advance(3_600);
    env.close(&t, &p).unwrap();
    assert_eq!(env.user_state(&t.key()).balance, usdc(100.0));
    env.assert_invariant();
}

#[test]
fn a_session_key_trades_and_cannot_withdraw() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let t = env.trader(100.0);
    let session = Keypair::new();
    env.svm.airdrop(&session.pubkey(), 1_000_000_000).unwrap();
    let ix = Instruction::new_with_bytes(
        bust_perp::id(),
        &bust_perp::instruction::SetSession { session_key: session.pubkey(), expires_at: env.now + 3_600 }.data(),
        bust_perp::accounts::ManageSession { owner: t.key(), config: config(), user: user_pda(&t.key()) }.to_account_metas(None),
    );
    env.send(&[ix], &[&t.kp]).unwrap();
    let open = env.open_ix(&t.key(), &session.pubkey(), Side::Long, usdc(5.0), 10, u64::MAX);
    env.send(&[open], &[&session]).unwrap();
    let p = position_pda(&t.key(), 0);
    let close = env.close_ix(&session.pubkey(), &session.pubkey(), &p);
    env.send(&[close], &[&session]).unwrap();
    assert!(env.withdraw_as(&t, &session, usdc(1.0)).is_err());
    // a stranger can do neither
    let stranger = Keypair::new();
    env.svm.airdrop(&stranger.pubkey(), 1_000_000_000).unwrap();
    let open = env.open_ix(&t.key(), &stranger.pubkey(), Side::Long, usdc(5.0), 10, u64::MAX);
    expect_err(env.send(&[open], &[&stranger]), "Unauthorized");
}

#[test]
fn a_market_reads_only_its_own_pool() {
    let mut env = Env::new();
    env.advance(15);
    env.tick();
    let t = env.trader(100.0);
    let (coin, other) = (env.coin, Pubkey::new_unique());
    let fake = env.token_account_of(&coin, &other, POOL_COINS * 100);
    let mut ix = env.open_ix(&t.key(), &t.key(), Side::Long, usdc(10.0), 10, u64::MAX);
    // pool, base vault, quote vault come after the position
    let base = ix.accounts.iter().position(|m| m.pubkey == env.base_vault).unwrap();
    ix.accounts[base].pubkey = fake;
    expect_err(env.send(&[ix], &[&t.kp]), "WrongAccount");
}

#[test]
fn a_pool_quoted_in_sol_is_priced_in_dollars_with_pyth() {
    let mut env = Env::with_sol_pool();
    // 25 SOL at $80 against 500 contracts: $4 a contract
    assert_eq!(env.mark(), 4_000_000);
    // Pyth's account is pushed by Pyth; the tests move its time along with the clock
    env.advance(15);
    let now = env.now;
    env.set_sol_price(80.0, now);
    env.tick();
    let t = env.trader(100.0);
    let p = env.open(&t, Side::Long, usdc(10.0), 10).unwrap();
    // SOL itself goes up 10%: the coin's dollar price with it
    for _ in 0..160 {
        env.advance(15);
        let now = env.now;
        env.set_sol_price(88.0, now);
        env.tick();
    }
    assert_eq!(env.mark(), 4_400_000);
    // a Pyth price older than two minutes: the pool cannot be read, nothing opens, the position still closes
    env.advance(15);
    let now = env.now;
    env.set_sol_price(88.0, now - 200);
    env.tick_update_only();
    expect_err(env.open(&t, Side::Long, usdc(1.0), 10).map(|_| ()), "PoolUnreadable");
    env.close(&t, &p).unwrap();
    assert_eq!(env.user_state(&t.key()).queued, settle::fee_of(usdc(10.0), 980_000));
    env.assert_invariant();
}

#[test]
fn a_pool_quoted_in_a_token_is_priced_through_the_token_s_own_pool() {
    let mut env = Env::with_token_pool();
    // 1M tokens at $0.002 against 500 contracts: $4 a contract
    assert_eq!(env.mark(), 4_000_000);
    env.advance(15);
    env.tick();
    let t = env.trader(100.0);
    let p = env.open(&t, Side::Long, usdc(10.0), 10).unwrap();
    // the token itself goes up 10% in its own pool: the coin's dollar price with it
    env.set_token_price(0.0022);
    for _ in 0..160 {
        env.advance(15);
        env.tick();
    }
    assert_eq!(env.mark(), 4_400_000);
    // the token's vault or its collateral vault swapped for another account, or the collateral vault left out: refused
    let fake = env.token_account_of(&env.mint.clone(), &Pubkey::new_unique(), usdc(1_000_000.0));
    let q = env.quote_pool.unwrap();
    for real in [q.token_vault, q.usdc_vault] {
        let mut ix = env.open_ix(&t.key(), &t.key(), Side::Long, usdc(1.0), 10, u64::MAX);
        let at = ix.accounts.iter().position(|m| m.pubkey == real).unwrap();
        ix.accounts[at].pubkey = fake;
        expect_err(env.send(&[ix], &[&t.kp]), "WrongAccount");
    }
    let mut ix = env.open_ix(&t.key(), &t.key(), Side::Long, usdc(1.0), 10, u64::MAX);
    ix.accounts.pop();
    expect_err(env.send(&[ix], &[&t.kp]), "WrongAccount");
    env.close(&t, &p).unwrap();
    assert_eq!(env.user_state(&t.key()).queued, settle::fee_of(usdc(10.0), 980_000));
    env.assert_invariant();
}

#[test]
fn usdc_sent_to_the_deposit_address_is_swept_into_the_owner_s_balance() {
    let mut env = Env::new();
    let t = env.trader(10.0);
    let authority = env.deposit_authority(&t.key());
    let mint = env.mint;
    // USDC sent from an exchange lands at the deposit address; the keeper, not the owner, sweeps it
    let address = env.token_account_of(&mint, &authority, usdc(25.0));
    env.sweep(&t.key(), &address).unwrap();
    assert_eq!(env.user_state(&t.key()).balance, usdc(35.0));
    assert_eq!(env.token_balance(&address), 0);
    // less than 1 USDC is left where it is, and a USDC account the deposit PDA does not own cannot be swept
    let dust = env.token_account_of(&mint, &authority, 500_000);
    expect_err(env.sweep(&t.key(), &dust), "DepositTooSmall");
    let other = env.token_account_of(&mint, &Pubkey::new_unique(), usdc(5.0));
    expect_err(env.sweep(&t.key(), &other), "ConstraintTokenOwner");
    // the swept USDC trades like any deposit
    env.tick();
    env.open(&t, Side::Long, usdc(30.0), 2).unwrap();
    env.assert_invariant();
}

#[test]
fn a_live_bust_session_trades_here_and_nothing_else_does() {
    let mut env = Env::new();
    let t = env.trader(50.0);
    let session = Keypair::new();
    env.svm.airdrop(&session.pubkey(), 1_000_000_000).unwrap();
    env.tick();
    // the session key on the owner's bust-program account opens and closes, with no session set here
    let now = env.now;
    let bust_user = env.set_bust_user(&t.key(), &session.pubkey(), now + 3600, bust_perp::BUST_PROGRAM);
    env.bust_user_for_ixs = Some(bust_user);
    let ix = env.open_ix(&t.key(), &session.pubkey(), Side::Long, usdc(5.0), 5, u64::MAX);
    env.send(&[ix], &[&session]).unwrap();
    let position = position_pda(&t.key(), 0);
    let ix = env.close_ix(&session.pubkey(), &session.pubkey(), &position);
    env.send(&[ix], &[&session]).unwrap();
    // expired, owned by another program, or another owner's account: refused
    let refused = |env: &mut Env, expires: i64, program: Pubkey, of: Pubkey| {
        env.set_bust_user(&of, &session.pubkey(), expires, program);
        let ix = env.open_ix(&t.key(), &session.pubkey(), Side::Long, usdc(5.0), 5, u64::MAX);
        expect_err(env.send(&[ix], &[&session]), "Unauthorized");
    };
    refused(&mut env, now - 1, bust_perp::BUST_PROGRAM, t.key());
    refused(&mut env, now + 3600, Pubkey::new_unique(), t.key());
    let stranger = Keypair::new().pubkey();
    env.set_bust_user(&t.key(), &Pubkey::new_unique(), now + 3600, bust_perp::BUST_PROGRAM);
    let other = env.set_bust_user(&stranger, &session.pubkey(), now + 3600, bust_perp::BUST_PROGRAM);
    env.bust_user_for_ixs = Some(other);
    let ix = env.open_ix(&t.key(), &session.pubkey(), Side::Long, usdc(5.0), 5, u64::MAX);
    expect_err(env.send(&[ix], &[&session]), "Unauthorized");
    env.assert_invariant();
}

#[test]
fn a_balance_goes_back_only_to_the_owner_s_bust_deposit_address() {
    let mut env = Env::new();
    let t = env.trader(40.0);
    let session = Keypair::new();
    env.svm.airdrop(&session.pubkey(), 1_000_000_000).unwrap();
    let now = env.now;
    let bust_user = env.set_bust_user(&t.key(), &session.pubkey(), now + 3600, bust_perp::BUST_PROGRAM);
    let to = env.bust_deposit_tokens(&t.key());
    // the bust session key moves 15 there: the balance falls by 15, the deposit address holds 15
    env.withdraw_to_bust(&session, &t.key(), &to, usdc(15.0), Some(bust_user)).unwrap();
    assert_eq!(env.user_state(&t.key()).balance, usdc(25.0));
    assert_eq!(env.token_balance(&to), usdc(15.0));
    // another USDC account, more than the balance, or a stranger's key: refused
    let mint = env.mint;
    let elsewhere = env.token_account_of(&mint, &session.pubkey(), 0);
    expect_err(env.withdraw_to_bust(&session, &t.key(), &elsewhere, usdc(1.0), Some(bust_user)), "WrongAccount");
    expect_err(env.withdraw_to_bust(&session, &t.key(), &to, usdc(26.0), Some(bust_user)), "InsufficientBalance");
    let stranger = Keypair::new();
    env.svm.airdrop(&stranger.pubkey(), 1_000_000_000).unwrap();
    expect_err(env.withdraw_to_bust(&stranger, &t.key(), &to, usdc(1.0), Some(bust_user)), "Unauthorized");
    // the owner may too, with no bust-program account
    env.withdraw_to_bust(&t.kp.insecure_clone(), &t.key(), &to, usdc(5.0), None).unwrap();
    assert_eq!(env.token_balance(&to), usdc(20.0));
    env.assert_invariant();
}

#[test]
fn anyone_may_open_an_empty_account_for_an_owner() {
    let mut env = Env::new();
    let owner = Pubkey::new_unique();
    let payer = Keypair::new();
    env.svm.airdrop(&payer.pubkey(), 1_000_000_000).unwrap();
    let ix = Instruction::new_with_bytes(
        bust_perp::id(),
        &bust_perp::instruction::CreateUser {}.data(),
        bust_perp::accounts::CreateUser { owner, payer: payer.pubkey(), user: user_pda(&owner), system_program: system_program::ID }.to_account_metas(None),
    );
    env.send(&[ix], &[&payer]).unwrap();
    assert_eq!(env.user_state(&owner).owner, owner);
    assert_eq!(env.user_state(&owner).balance, 0);
}

