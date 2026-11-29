//! LiteSVM harness shared by the integration tests. The program binary comes from `cargo build-sbf`
//! (target/deploy/bust_perp.so). The pool is a PumpSwap pool written into the bank: its two vaults are real token
//! accounts whose balances the tests set, so the program reads it the way it reads a pool on chain.
#![allow(dead_code, unused_imports)]

pub use {
    anchor_lang::{
        prelude::{Clock, Pubkey},
        solana_program::{
            instruction::{AccountMeta, Instruction},
            program_pack::Pack,
            system_instruction, system_program,
        },
        AccountDeserialize, InstructionData, ToAccountMetas,
    },
    anchor_spl::token::spl_token,
    bust_perp::{Market, MarketSettings, Params, Side, PUMPSWAP},
    litesvm::LiteSVM,
    solana_account::Account,
    solana_keypair::Keypair,
    solana_message::{Message, VersionedMessage},
    solana_signer::Signer,
    solana_transaction::versioned::VersionedTransaction,
};

pub const NOW: i64 = 1_800_000_000;
/// One contract is 1M coins of 6 decimals
pub const CONTRACT: u64 = 1_000_000_000_000;
/// The pool holds 500M coins, 500 contracts
pub const POOL_COINS: u64 = 500_000_000_000_000;
pub const SETTINGS: MarketSettings = MarketSettings {
    window_sec: 1_800,
    min_interval_sec: 15,
    max_step_bps: 100,
    sample_window_sec: 60,
    max_quote_age_sec: 120,
    max_quote_conf_bps: 100,
    pool_oi_cap_bps: 500,
    free_gap_bps: 50,
    max_gap_bps: 2_000,
};

pub fn usdc(x: f64) -> u64 {
    (x * 1e6).round() as u64
}

pub fn pda(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &bust_perp::id()).0
}
pub fn config() -> Pubkey {
    pda(&[bust_perp::CONFIG_SEED])
}
pub fn vault() -> Pubkey {
    pda(&[bust_perp::VAULT_SEED])
}
pub fn vault_tokens() -> Pubkey {
    pda(&[bust_perp::VAULT_TOKENS_SEED])
}
pub fn market_pda(pool: &Pubkey) -> Pubkey {
    pda(&[bust_perp::MARKET_SEED, pool.as_ref()])
}
pub fn user_pda(owner: &Pubkey) -> Pubkey {
    pda(&[bust_perp::USER_SEED, owner.as_ref()])
}
pub fn position_pda(owner: &Pubkey, id: u64) -> Pubkey {
    pda(&[bust_perp::POSITION_SEED, owner.as_ref(), &id.to_le_bytes()])
}
pub fn ticket_pda(owner: &Pubkey, id: u64) -> Pubkey {
    pda(&[bust_perp::TICKET_SEED, owner.as_ref(), &id.to_le_bytes()])
}

pub fn expect_err(res: Result<(), String>, name: &str) {
    let logs = res.expect_err(&format!("expected {name}"));
    assert!(logs.contains(name), "expected {name}, got:\n{logs}");
}

pub struct Trader {
    pub kp: Keypair,
    pub tokens: Pubkey,
}

impl Trader {
    pub fn key(&self) -> Pubkey {
        self.kp.pubkey()
    }
}

pub struct Env {
    pub svm: LiteSVM,
    pub admin: Keypair,
    pub keeper: Keypair,
    pub mint: Pubkey,
    pub coin: Pubkey,
    pub pool: Pubkey,
    pub base_vault: Pubkey,
    pub quote_vault: Pubkey,
    pub market: Pubkey,
    pub now: i64,
    /// A pool quoted in SOL is priced in dollars with this Pyth account
    pub quote_price: Option<Pubkey>,
    /// A pool quoted in a token with no oracle is priced through that token's own pool against the collateral
    pub quote_pool: Option<QuotePool>,
    /// The bust-program account open and close pass, when a test sets one
    pub bust_user_for_ixs: Option<Pubkey>,
}

#[derive(Clone, Copy)]
pub struct QuotePool {
    pub pool: Pubkey,
    pub token_vault: Pubkey,
    pub usdc_vault: Pubkey,
}

#[derive(Clone, Copy, PartialEq)]
pub enum QuoteKind {
    Usdc,
    Sol,
    Token,
}

/// The token pool: 1M tokens in the coin's pool, and the token's own pool of 50M tokens against 100,000 USDC ($0.002)
pub const TOKEN_IN_POOL: u64 = 1_000_000_000_000;
pub const TOKEN_POOL_TOKENS: u64 = 50_000_000_000_000;
pub const TOKEN_POOL_USDC: u64 = 100_000_000_000;

pub const SOL_USD: [u8; 32] = [0xef; 32];
/// PriceUpdateV2's discriminator
const PRICE_UPDATE_V2: [u8; 8] = [0x22, 0xf1, 0x23, 0x63, 0x9d, 0x7e, 0xf4, 0xcd];

impl Env {
    /// A program with one market on a pool at 4 USDC a contract (500M coins against 2,000 USDC), an empty vault, and
    /// the floors off unless `params` sets them.
    pub fn new() -> Self {
        Self::with_params(Params::DEFAULT)
    }

    pub fn with_params(params: Params) -> Self {
        Self::build(params, QuoteKind::Usdc)
    }

    /// The same market on a pool quoted in SOL (9 decimals) at $80 a SOL: 500M coins against 25 SOL, $4 a contract
    pub fn with_sol_pool() -> Self {
        Self::build(Params::DEFAULT, QuoteKind::Sol)
    }

    /// The same market on a pool quoted in a token Pyth does not keep on chain: 500M coins against 1M tokens,
    /// the token at $0.002 in its own pool against the collateral, $4 a contract
    pub fn with_token_pool() -> Self {
        Self::build(Params::DEFAULT, QuoteKind::Token)
    }

    /// A PumpSwap pool written into the bank: base mint at 43, quote mint at 75, base vault at 139, quote vault at 171
    fn write_pumpswap_pool(&mut self, key: Pubkey, base_mint: &Pubkey, quote_mint: &Pubkey, base_vault: &Pubkey, quote_vault: &Pubkey) {
        let mut data = vec![0u8; 300];
        data[43..75].copy_from_slice(base_mint.as_ref());
        data[75..107].copy_from_slice(quote_mint.as_ref());
        data[139..171].copy_from_slice(base_vault.as_ref());
        data[171..203].copy_from_slice(quote_vault.as_ref());
        let lamports = self.svm.minimum_balance_for_rent_exemption(data.len());
        self.svm.set_account(key, Account { lamports, data, owner: PUMPSWAP, executable: false, rent_epoch: 0 }).unwrap();
    }

    fn build(params: Params, quote: QuoteKind) -> Self {
        let sol = quote == QuoteKind::Sol;
        let mut svm = LiteSVM::new();
        let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/deploy/bust_perp.so"));
        svm.add_program(bust_perp::id(), bytes).unwrap();
        let mut clock: Clock = svm.get_sysvar();
        clock.unix_timestamp = NOW;
        svm.set_sysvar(&clock);
        let admin = Keypair::new();
        let keeper = Keypair::new();
        svm.airdrop(&admin.pubkey(), 100_000_000_000).unwrap();
        svm.airdrop(&keeper.pubkey(), 10_000_000_000).unwrap();
        let mut env = Env {
            svm,
            admin,
            keeper,
            mint: Pubkey::default(),
            coin: Pubkey::default(),
            pool: Pubkey::new_unique(),
            base_vault: Pubkey::default(),
            quote_vault: Pubkey::default(),
            market: Pubkey::default(),
            now: NOW,
            quote_price: None,
            quote_pool: None,
            bust_user_for_ixs: None,
        };
        env.mint = env.create_mint(6);
        env.coin = env.create_mint(6);
        let pool_authority = Pubkey::new_unique();
        let (coin, usdc_mint) = (env.coin, env.mint);
        let quote_mint = match quote {
            QuoteKind::Usdc => usdc_mint,
            QuoteKind::Sol => env.create_mint(9),
            QuoteKind::Token => env.create_mint(6),
        };
        env.base_vault = env.token_account_of(&coin, &pool_authority, POOL_COINS);
        let quote_amount = match quote {
            QuoteKind::Usdc => usdc(2_000.0),
            QuoteKind::Sol => 25_000_000_000,
            QuoteKind::Token => TOKEN_IN_POOL,
        };
        env.quote_vault = env.token_account_of(&quote_mint, &pool_authority, quote_amount);
        if sol {
            let key = Pubkey::new_unique();
            env.quote_price = Some(key);
            env.set_sol_price(80.0, NOW);
        }
        if quote == QuoteKind::Token {
            let authority = Pubkey::new_unique();
            let token_vault = env.token_account_of(&quote_mint, &authority, TOKEN_POOL_TOKENS);
            let usdc_vault = env.token_account_of(&usdc_mint, &authority, TOKEN_POOL_USDC);
            let pool = Pubkey::new_unique();
            env.write_pumpswap_pool(pool, &quote_mint, &usdc_mint, &token_vault, &usdc_vault);
            env.quote_pool = Some(QuotePool { pool, token_vault, usdc_vault });
        }
        let (pool, base_vault, quote_vault) = (env.pool, env.base_vault, env.quote_vault);
        env.write_pumpswap_pool(pool, &coin, &quote_mint, &base_vault, &quote_vault);
        env.market = market_pda(&env.pool);
        env.initialize(params).unwrap();
        env.add_market_quoted(SETTINGS, quote_mint, if sol { 9 } else { 6 }).unwrap();
        env
    }

    /// The quote token's dollar price in its own pool, keeping its tokens
    pub fn set_token_price(&mut self, price: f64) {
        let q = self.quote_pool.unwrap();
        let tokens = self.token_balance(&q.token_vault);
        self.set_balance(q.usdc_vault, (tokens as f64 / 1e6 * price * 1e6).round() as u64);
    }

    /// The account in the quote price's place: the Pyth account, or the quote token's vault in its own pool
    fn quote_price_account(&self) -> Option<Pubkey> {
        self.quote_pool.map(|q| q.token_vault).or(self.quote_price)
    }

    /// Accounts after the instruction's own: the quote token's collateral vault, for a pool priced through it
    pub fn quote_extra(&self) -> Vec<AccountMeta> {
        self.quote_pool.map(|q| vec![AccountMeta::new_readonly(q.usdc_vault, false)]).unwrap_or_default()
    }

    /// Writes the Pyth SOL/USD account: `price` dollars at expo -8, a 0.01% confidence, published at `t`
    pub fn set_sol_price(&mut self, price: f64, t: i64) {
        let key = self.quote_price.unwrap();
        let mantissa = (price * 1e8).round() as i64;
        let mut d = vec![0u8; 134];
        d[..8].copy_from_slice(&PRICE_UPDATE_V2);
        d[40] = 1;
        d[41..73].copy_from_slice(&SOL_USD);
        d[73..81].copy_from_slice(&mantissa.to_le_bytes());
        d[81..89].copy_from_slice(&((mantissa / 10_000) as u64).to_le_bytes());
        d[89..93].copy_from_slice(&(-8i32).to_le_bytes());
        d[93..101].copy_from_slice(&t.to_le_bytes());
        let lamports = self.svm.minimum_balance_for_rent_exemption(d.len());
        self.svm.set_account(key, Account { lamports, data: d, owner: bust_perp::PYTH_RECEIVER, executable: false, rent_epoch: 0 }).unwrap();
    }

    pub fn send(&mut self, ixs: &[Instruction], signers: &[&Keypair]) -> Result<(), String> {
        let blockhash = self.svm.latest_blockhash();
        let msg = Message::new_with_blockhash(ixs, Some(&signers[0].pubkey()), &blockhash);
        let tx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), signers).unwrap();
        let res = self.svm.send_transaction(tx);
        self.svm.expire_blockhash();
        res.map(|_| ()).map_err(|e| format!("{:?}\n{}", e.err, e.meta.logs.join("\n")))
    }

    pub fn create_mint(&mut self, decimals: u8) -> Pubkey {
        let mint = Keypair::new();
        let rent = self.svm.minimum_balance_for_rent_exemption(spl_token::state::Mint::LEN);
        let ixs = [
            system_instruction::create_account(&self.admin.pubkey(), &mint.pubkey(), rent, spl_token::state::Mint::LEN as u64, &spl_token::ID),
            spl_token::instruction::initialize_mint2(&spl_token::ID, &mint.pubkey(), &self.admin.pubkey(), None, decimals).unwrap(),
        ];
        let admin = self.admin.insecure_clone();
        self.send(&ixs, &[&admin, &mint]).unwrap();
        mint.pubkey()
    }

    pub fn token_account_of(&mut self, mint: &Pubkey, owner: &Pubkey, amount: u64) -> Pubkey {
        let acc = Keypair::new();
        let rent = self.svm.minimum_balance_for_rent_exemption(spl_token::state::Account::LEN);
        let mut ixs = vec![
            system_instruction::create_account(&self.admin.pubkey(), &acc.pubkey(), rent, spl_token::state::Account::LEN as u64, &spl_token::ID),
            spl_token::instruction::initialize_account3(&spl_token::ID, &acc.pubkey(), mint, owner).unwrap(),
        ];
        if amount > 0 {
            ixs.push(spl_token::instruction::mint_to(&spl_token::ID, mint, &acc.pubkey(), &self.admin.pubkey(), &[], amount).unwrap());
        }
        let admin = self.admin.insecure_clone();
        self.send(&ixs, &[&admin, &acc]).unwrap();
        acc.pubkey()
    }

    pub fn token_balance(&self, account: &Pubkey) -> u64 {
        let data = self.svm.get_account(account).unwrap().data;
        spl_token::state::Account::unpack_from_slice(&data[..spl_token::state::Account::LEN]).unwrap().amount
    }

    /// Writes a vault's balance directly, as swaps would move it.
    fn set_balance(&mut self, account: Pubkey, amount: u64) {
        let mut acc = self.svm.get_account(&account).unwrap();
        acc.data[64..72].copy_from_slice(&amount.to_le_bytes());
        self.svm.set_account(account, acc).unwrap();
    }

    /// Sets the pool's price, in USDC a contract, keeping its coins. A SOL pool holds that much in SOL at $80
    pub fn set_pool_price(&mut self, price: f64) {
        let dollars = price * (POOL_COINS / CONTRACT) as f64;
        let quote = if let Some(q) = self.quote_pool {
            let token_price = (self.token_balance(&q.usdc_vault) as f64) / (self.token_balance(&q.token_vault) as f64);
            (dollars / token_price * 1e6).round() as u64
        } else if self.quote_price.is_some() {
            (dollars / 80.0 * 1e9).round() as u64
        } else {
            usdc(dollars)
        };
        let (base, q) = (self.base_vault, self.quote_vault);
        self.set_balance(base, POOL_COINS);
        self.set_balance(q, quote);
    }

    pub fn set_time(&mut self, t: i64) {
        self.now = t;
        let mut clock: Clock = self.svm.get_sysvar();
        clock.unix_timestamp = t;
        clock.slot += 1;
        self.svm.set_sysvar(&clock);
    }

    pub fn advance(&mut self, secs: i64) {
        let t = self.now + secs;
        self.set_time(t);
    }

    // ---------- admin and market

    pub fn initialize(&mut self, params: Params) -> Result<(), String> {
        let ix = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::Initialize { params, keeper: self.keeper.pubkey() }.data(),
            bust_perp::accounts::Initialize {
                admin: self.admin.pubkey(),
                usdc_mint: self.mint,
                config: config(),
                vault: vault(),
                vault_tokens: vault_tokens(),
                token_program: spl_token::ID,
                system_program: system_program::ID,
            }
            .to_account_metas(None),
        );
        let admin = self.admin.insecure_clone();
        self.send(&[ix], &[&admin])
    }

    fn add_market_quoted(&mut self, settings: MarketSettings, quote_mint: Pubkey, quote_decimals: u8) -> Result<(), String> {
        let feed_id = if self.quote_price.is_some() { SOL_USD } else { [0; 32] };
        // a token priced through its own pool: that pool in the quote price's place, its two vaults after
        let (quote_price, extra) = match self.quote_pool {
            Some(q) => (Some(q.pool), vec![AccountMeta::new_readonly(q.token_vault, false), AccountMeta::new_readonly(q.usdc_vault, false)]),
            None => (self.quote_price, vec![]),
        };
        let mut metas = bust_perp::accounts::AddMarket {
            admin: self.admin.pubkey(),
            config: config(),
            market: self.market,
            pool: self.pool,
            base_vault: self.base_vault,
            quote_vault: self.quote_vault,
            quote_price,
            system_program: system_program::ID,
        }
        .to_account_metas(None);
        metas.extend(extra);
        let ix = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::AddMarket { contract_base_atoms: CONTRACT, quote_mint, quote_feed_id: feed_id, quote_decimals, settings }.data(),
            metas,
        );
        let admin = self.admin.insecure_clone();
        self.send(&[ix], &[&admin])
    }

    pub fn set_paused(&mut self, paused: bool) {
        let ix = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::SetPaused { paused }.data(),
            bust_perp::accounts::AdminOnly { admin: self.admin.pubkey(), config: config() }.to_account_metas(None),
        );
        let admin = self.admin.insecure_clone();
        self.send(&[ix], &[&admin]).unwrap();
    }

    fn read_pool_accounts(&self) -> bust_perp::accounts::ReadPool {
        bust_perp::accounts::ReadPool { market: self.market, pool: self.pool, base_vault: self.base_vault, quote_vault: self.quote_vault, quote_price: self.quote_price_account() }
    }

    pub fn update_ix(&self) -> Instruction {
        let mut metas = self.read_pool_accounts().to_account_metas(None);
        metas.extend(self.quote_extra());
        Instruction::new_with_bytes(bust_perp::id(), &bust_perp::instruction::UpdateMark {}.data(), metas)
    }

    pub fn sample_ix(&self) -> Instruction {
        let mut metas = bust_perp::accounts::SamplePool { keeper: self.keeper.pubkey(), config: config(), read: self.read_pool_accounts() }.to_account_metas(None);
        metas.extend(self.quote_extra());
        Instruction::new_with_bytes(bust_perp::id(), &bust_perp::instruction::SamplePool {}.data(), metas)
    }

    /// The keeper's tick: an observation of the average and a sample of the pool
    pub fn tick(&mut self) {
        let ixs = [self.update_ix(), self.sample_ix()];
        let keeper = self.keeper.insecure_clone();
        self.send(&ixs, &[&keeper]).unwrap();
    }

    /// An observation of the average alone, as anyone may send
    pub fn tick_update_only(&mut self) {
        let ix = self.update_ix();
        let keeper = self.keeper.insecure_clone();
        self.send(&[ix], &[&keeper]).unwrap();
    }

    /// Holds the pool at `price` for `secs`, the keeper ticking every 15 s
    pub fn hold(&mut self, price: f64, secs: i64) {
        self.set_pool_price(price);
        let mut left = secs;
        while left > 0 {
            let step = left.min(15);
            self.advance(step);
            self.tick();
            left -= step;
        }
    }

    // ---------- traders

    pub fn trader(&mut self, deposit: f64) -> Trader {
        let kp = Keypair::new();
        self.svm.airdrop(&kp.pubkey(), 1_000_000_000).unwrap();
        let mint = self.mint;
        let tokens = self.token_account_of(&mint, &kp.pubkey(), usdc(deposit));
        let create = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::CreateUser {}.data(),
            bust_perp::accounts::CreateUser { owner: kp.pubkey(), payer: kp.pubkey(), user: user_pda(&kp.pubkey()), system_program: system_program::ID }.to_account_metas(None),
        );
        self.send(&[create], &[&kp]).unwrap();
        let t = Trader { kp, tokens };
        if deposit > 0.0 {
            self.deposit(&t, usdc(deposit)).unwrap();
        }
        t
    }

    fn move_funds(&self, t: &Trader) -> Vec<AccountMeta> {
        bust_perp::accounts::MoveFunds {
            owner: t.key(),
            config: config(),
            vault: vault(),
            vault_tokens: vault_tokens(),
            user: user_pda(&t.key()),
            owner_tokens: t.tokens,
            usdc_mint: self.mint,
            token_program: spl_token::ID,
        }
        .to_account_metas(None)
    }

    pub fn deposit(&mut self, t: &Trader, amount: u64) -> Result<(), String> {
        let ix = Instruction::new_with_bytes(bust_perp::id(), &bust_perp::instruction::Deposit { amount }.data(), self.move_funds(t));
        self.send(&[ix], &[&t.kp])
    }

    pub fn withdraw_as(&mut self, t: &Trader, signer: &Keypair, amount: u64) -> Result<(), String> {
        let mut metas = self.move_funds(t);
        metas[0] = AccountMeta::new_readonly(signer.pubkey(), true);
        let ix = Instruction::new_with_bytes(bust_perp::id(), &bust_perp::instruction::Withdraw { amount }.data(), metas);
        self.send(&[ix], &[signer])
    }

    pub fn open_ix(&self, owner: &Pubkey, authority: &Pubkey, side: Side, margin: u64, leverage: u16, max_gap_fee: u64) -> Instruction {
        let id = self.user_state(owner).next_position_id;
        let mut metas = bust_perp::accounts::Open {
            authority: *authority,
            payer: *authority,
            config: config(),
            vault: vault(),
            market: self.market,
            user: user_pda(owner),
            position: position_pda(owner, id),
            pool: self.pool,
            base_vault: self.base_vault,
            quote_vault: self.quote_vault,
            quote_price: self.quote_price_account(),
            system_program: system_program::ID,
            bust_user: self.bust_user_for_ixs,
        }
        .to_account_metas(None);
        metas.extend(self.quote_extra());
        Instruction::new_with_bytes(bust_perp::id(), &bust_perp::instruction::OpenPosition { side, margin, leverage, max_gap_fee }.data(), metas)
    }

    /// Opens at `leverage` with a fee limit of the whole margin; returns the position
    pub fn open(&mut self, t: &Trader, side: Side, margin: u64, leverage: u16) -> Result<Pubkey, String> {
        self.open_with_limit(t, side, margin, leverage, u64::MAX)
    }

    pub fn open_with_limit(&mut self, t: &Trader, side: Side, margin: u64, leverage: u16, max_gap_fee: u64) -> Result<Pubkey, String> {
        let id = self.user_state(&t.key()).next_position_id;
        let ix = self.open_ix(&t.key(), &t.key(), side, margin, leverage, max_gap_fee);
        self.send(&[ix], &[&t.kp]).map(|_| position_pda(&t.key(), id))
    }

    pub fn close_ix(&self, authority: &Pubkey, payer: &Pubkey, position: &Pubkey) -> Instruction {
        let p = self.position_state(position);
        let user = self.user_state(&p.owner);
        Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::ClosePosition {}.data(),
            bust_perp::accounts::Close {
                authority: *authority,
                payer: *payer,
                config: config(),
                vault: vault(),
                market: p.market,
                user: user_pda(&p.owner),
                position: *position,
                rent_payer: p.rent_payer,
                ticket: ticket_pda(&p.owner, user.next_ticket_id),
                system_program: system_program::ID,
                bust_user: self.bust_user_for_ixs,
            }
            .to_account_metas(None),
        )
    }

    pub fn close(&mut self, t: &Trader, position: &Pubkey) -> Result<(), String> {
        let ix = self.close_ix(&t.key(), &t.key(), position);
        self.send(&[ix], &[&t.kp])
    }

    pub fn liquidate(&mut self, position: &Pubkey) -> Result<(), String> {
        let p = self.position_state(position);
        let ix = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::Liquidate {}.data(),
            bust_perp::accounts::Liquidate {
                liquidator: self.keeper.pubkey(),
                config: config(),
                vault: vault(),
                market: p.market,
                user: user_pda(&p.owner),
                position: *position,
                rent_payer: p.rent_payer,
            }
            .to_account_metas(None),
        );
        let keeper = self.keeper.insecure_clone();
        self.send(&[ix], &[&keeper])
    }

    /// The owner's bust-program account at its real address, written as bust-program lays it out: a session key that
    /// expires at `expires`. `program` is who owns the account (bust-program, or another to test that it is refused)
    pub fn set_bust_user(&mut self, owner: &Pubkey, session: &Pubkey, expires: i64, program: Pubkey) -> Pubkey {
        let key = Pubkey::find_program_address(&[bust_perp::BUST_USER_SEED, owner.as_ref()], &bust_perp::BUST_PROGRAM).0;
        let mut d = vec![0u8; 8 + 32 + 8 * 3 + 32 + 8 * 4 + 1];
        d[8..40].copy_from_slice(owner.as_ref());
        d[64..96].copy_from_slice(session.as_ref());
        d[96..104].copy_from_slice(&expires.to_le_bytes());
        let lamports = self.svm.minimum_balance_for_rent_exemption(d.len());
        self.svm.set_account(key, Account { lamports, data: d, owner: program, executable: false, rent_epoch: 0 }).unwrap();
        key
    }

    /// The token account of the owner's bust-program deposit address
    pub fn bust_deposit_tokens(&mut self, owner: &Pubkey) -> Pubkey {
        let authority = Pubkey::find_program_address(&[bust_perp::BUST_DEPOSIT_SEED, owner.as_ref()], &bust_perp::BUST_PROGRAM).0;
        let mint = self.mint;
        self.token_account_of(&mint, &authority, 0)
    }

    pub fn withdraw_to_bust(&mut self, signer: &Keypair, owner: &Pubkey, to: &Pubkey, amount: u64, bust_user: Option<Pubkey>) -> Result<(), String> {
        let ix = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::WithdrawToBust { amount }.data(),
            bust_perp::accounts::WithdrawToBust {
                authority: signer.pubkey(),
                config: config(),
                vault: vault(),
                vault_tokens: vault_tokens(),
                user: user_pda(owner),
                bust_deposit_tokens: *to,
                usdc_mint: self.mint,
                token_program: spl_token::ID,
                bust_user,
            }
            .to_account_metas(None),
        );
        self.send(&[ix], &[signer])
    }

    /// The owner's deposit address authority: ["deposit", owner]
    pub fn deposit_authority(&self, owner: &Pubkey) -> Pubkey {
        pda(&[bust_perp::DEPOSIT_SEED, owner.as_ref()])
    }

    /// The keeper sweeps a deposit address into its owner's balance; anyone may
    pub fn sweep(&mut self, owner: &Pubkey, deposit_tokens: &Pubkey) -> Result<(), String> {
        let ix = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::SweepDeposit {}.data(),
            bust_perp::accounts::SweepDeposit {
                config: config(),
                vault: vault(),
                vault_tokens: vault_tokens(),
                user: user_pda(owner),
                deposit_authority: self.deposit_authority(owner),
                deposit_tokens: *deposit_tokens,
                usdc_mint: self.mint,
                token_program: spl_token::ID,
            }
            .to_account_metas(None),
        );
        let keeper = self.keeper.insecure_clone();
        self.send(&[ix], &[&keeper])
    }

    pub fn harvest(&mut self) -> Result<(), String> {
        let ix = Instruction::new_with_bytes(bust_perp::id(), &bust_perp::instruction::Harvest {}.data(), bust_perp::accounts::Harvest { vault: vault() }.to_account_metas(None));
        let keeper = self.keeper.insecure_clone();
        self.send(&[ix], &[&keeper])
    }

    pub fn claim(&mut self, owner: &Pubkey, id: u64) -> Result<(), String> {
        let ticket = ticket_pda(owner, id);
        let rent_payer = self.ticket_state(&ticket).rent_payer;
        let ix = Instruction::new_with_bytes(
            bust_perp::id(),
            &bust_perp::instruction::ClaimTicket {}.data(),
            bust_perp::accounts::ClaimTicket { vault: vault(), user: user_pda(owner), ticket, rent_payer }.to_account_metas(None),
        );
        let keeper = self.keeper.insecure_clone();
        self.send(&[ix], &[&keeper])
    }

    // ---------- state

    pub fn decode<T: AccountDeserialize>(&self, key: &Pubkey) -> T {
        let data = self.svm.get_account(key).unwrap().data;
        T::try_deserialize(&mut data.as_slice()).unwrap()
    }
    pub fn exists(&self, key: &Pubkey) -> bool {
        self.svm.get_account(key).is_some_and(|a| a.lamports > 0)
    }
    pub fn vault_state(&self) -> bust_perp::Vault {
        self.decode(&vault())
    }
    pub fn user_state(&self, owner: &Pubkey) -> bust_perp::UserAccount {
        self.decode(&user_pda(owner))
    }
    pub fn position_state(&self, key: &Pubkey) -> bust_perp::Position {
        self.decode(key)
    }
    pub fn ticket_state(&self, key: &Pubkey) -> bust_perp::Ticket {
        self.decode(key)
    }
    pub fn market_state(&self) -> Market {
        let data = self.svm.get_account(&self.market).unwrap().data;
        bytemuck::pod_read_unaligned::<Market>(&data[8..8 + core::mem::size_of::<Market>()])
    }
    pub fn mark(&self) -> u64 {
        self.market_state().mark_now(self.now).unwrap()
    }

    /// Every token in the vault is somebody's: a balance, open margin, the vault's cash, fees, or a paid ticket not yet
    /// claimed. Nothing queued has tokens behind it.
    pub fn assert_invariant(&self) {
        let v = self.vault_state();
        assert_eq!(self.token_balance(&vault_tokens()) as u128, v.liabilities(), "{v:?}");
    }
}
