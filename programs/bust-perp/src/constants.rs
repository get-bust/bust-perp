use anchor_lang::prelude::*;

#[constant]
pub const CONFIG_SEED: &[u8] = b"config";
#[constant]
pub const VAULT_SEED: &[u8] = b"vault";
#[constant]
pub const VAULT_TOKENS_SEED: &[u8] = b"vault_tokens";
/// One market per pool: ["market", pool]
#[constant]
pub const MARKET_SEED: &[u8] = b"market";
#[constant]
pub const USER_SEED: &[u8] = b"user";
#[constant]
pub const POSITION_SEED: &[u8] = b"position";
/// A queued win: one ticket per win the vault could not pay, numbered per owner
#[constant]
pub const TICKET_SEED: &[u8] = b"ticket";
/// A user's deposit address: the USDC account of ["deposit", owner], swept into the vault by anyone, as in bust-program
#[constant]
pub const DEPOSIT_SEED: &[u8] = b"deposit";
/// The least a sweep moves (1 USDC), so dust sent to a deposit address cannot make the keeper pay a fee for it
pub const MIN_SWEEP: u64 = 1_000_000;

/// bust-program, at the same address on devnet and mainnet. This program only reads it: a live session key on the
/// owner's bust-program account trades here too, and a balance can move back to the owner's bust-program deposit
/// address, which bust-program sweeps into that owner's balance (its rule A3)
pub const BUST_PROGRAM: Pubkey = pubkey!("BVYJzfEnjGqmrkqn6mzAfsUToJjmrkqt8TNEhK5wddiw");
pub const BUST_USER_SEED: &[u8] = b"user";
pub const BUST_DEPOSIT_SEED: &[u8] = b"deposit";

/// Observations of a market's average kept in its account. The window must fit in this many of the shortest intervals
/// between updates, less two, so that the ring always reaches back to the window's start.
pub const RING: usize = 128;

/// The programs whose pools a market can read, and the program that owns Pyth's price accounts.
pub const PUMPSWAP: Pubkey = pubkey!("pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA");
pub const RAYDIUM_CPMM: Pubkey = pubkey!("CPMMoo8L3F4NbTegBCKVNunggL7H1ZpdTHKxQB5qKP1C");
pub const RAYDIUM_CPMM_DEVNET: Pubkey = pubkey!("DRaycpLY18LhpbydsBWbVJtxpNv9oXPgjRSfpF2bWpYb");
pub const RAYDIUM_AMM_V4: Pubkey = pubkey!("675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8");
pub const RAYDIUM_AMM_V4_DEVNET: Pubkey = pubkey!("DRaya7Kj3aMWQSy19kSjvmuwq9docCHofyP9kanQGaav");
pub const PYTH_RECEIVER: Pubkey = pubkey!("rec5EKMGg6MxZYaMdyBfgwp4d5rB9T1VQH5pJv5LtFJ");
pub const TOKEN_2022: Pubkey = pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
