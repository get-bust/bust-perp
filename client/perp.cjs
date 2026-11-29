// A client for the perp program (perp/programs/bust-perp): setting it up, listing a pool, trading, and the keeper.
// Instructions are encoded as Anchor does (an 8-byte sha256 discriminator and Borsh arguments), so it needs no IDL.
//
//   RPC=... node perp/client/perp.cjs <command> [args]
//     init                         initialize with Params::DEFAULT, the admin HOUSE_KEYPAIR, the keeper KEEPER_KEYPAIR
//     add-market <pool.json>       list a pool (state/pool.json: pool, baseVault, quoteVault, quoteMint)
//     user <usdc>                  create the trader's account and deposit
//     open <long|short> <margin> <leverage> [max_gap_fee]
//     close <position>
//     show                         the vault, the market, the trader and every position
//     keeper [secs]                update and sample every market, liquidate, pay the queue, claim tickets
//     set-market <window_s> [status]  the market's settings with another window (status 0 active, 1 close only)
//     fund <keypair> <sol> <usdc>  the house sends a devnet trader SOL for fees and collateral to trade with
//
// Keys: HOUSE_KEYPAIR (admin, default ~/.config/solana/id.json), KEEPER_KEYPAIR (default keys/keeper.json),
// TRADER_KEYPAIR (default keys/trader.json). The RPC address is never printed: it can carry a key.

const fs = require("fs");
const os = require("os");
const path = require("path");
const crypto = require("crypto");
const root = path.join(__dirname, "..");
const req = require("module").createRequire(path.join(root, "package.json"));
const { Connection, Keypair, PublicKey, SystemProgram, Transaction, TransactionInstruction, ComputeBudgetProgram, sendAndConfirmTransaction } = req("@solana/web3.js");
const spl = req("@solana/spl-token");

const PROGRAM = new PublicKey("Hutus9CXrCqhnR6qHnhuU6pfqWXbgo3fXbn56KXNV7A9");
const TOKEN = spl.TOKEN_PROGRAM_ID;
// PERP_STATE names another state file (state/perp-mainnet.json for mainnet); devnet keeps state/perp.json
const STATE = path.join(root, "state", process.env.PERP_STATE || "perp.json");

const expand = (p) => (p.startsWith("~") ? path.join(os.homedir(), p.slice(1)) : p);
const load = (p) => Keypair.fromSecretKey(Uint8Array.from(JSON.parse(fs.readFileSync(expand(p)))));
const house = () => load(process.env.HOUSE_KEYPAIR || "~/.config/solana/id.json");
const keeper = () => load(process.env.KEEPER_KEYPAIR || path.join(root, "keys", "keeper.json"));
function trader() {
  const p = process.env.TRADER_KEYPAIR || path.join(root, "keys", "trader.json");
  return load(p);
}
const conn = new Connection(process.env.RPC || "https://api.devnet.solana.com", "confirmed");
const redact = (e) => String(e && e.message ? e.message : e).replace(/https?:\/\/\S+/g, "<rpc>");
const state = () => (fs.existsSync(STATE) ? JSON.parse(fs.readFileSync(STATE)) : {});
const save = (s) => fs.writeFileSync(STATE, JSON.stringify(s, null, 2));

// ---------- encoding

const disc = (kind, name) => crypto.createHash("sha256").update(`${kind}:${name}`).digest().subarray(0, 8);
const u8 = (v) => Buffer.from([v]);
const u16 = (v) => { const b = Buffer.alloc(2); b.writeUInt16LE(v); return b; };
const u32 = (v) => { const b = Buffer.alloc(4); b.writeUInt32LE(v); return b; };
const u64 = (v) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(v)); return b; };
const i64 = (v) => { const b = Buffer.alloc(8); b.writeBigInt64LE(BigInt(v)); return b; };
const ix = (name, keys, ...args) => new TransactionInstruction({ programId: PROGRAM, keys, data: Buffer.concat([disc("global", name), ...args]) });
const w = (pubkey, isSigner = false) => ({ pubkey, isSigner, isWritable: true });
const r = (pubkey, isSigner = false) => ({ pubkey, isSigner, isWritable: false });
/// An optional account Anchor reads as None: the program's own id in its place
const none = () => r(PROGRAM);

const PARAMS = {
  max_leverage: 10, min_margin: 1_000_000, win_fee_ppm: 20_000, loss_fee_ppm: 20_000, liq_buffer_ppm: 5_000,
  oi_cap_ratio_ppm: 600_000, oi_floor: 2_000_000_000, oi_total_cap_ratio_ppm: 600_000, oi_total_floor: 10_000_000_000,
  max_debt: 5_000_000_000, max_mark_age_sec: 90, max_session_sec: 30 * 24 * 3600,
};
// PERP_PARAMS overrides fields of PARAMS for `init` (JSON, e.g. lower floors for a first mainnet run)
Object.assign(PARAMS, process.env.PERP_PARAMS ? JSON.parse(process.env.PERP_PARAMS) : {});
const params = (p) => Buffer.concat([u16(p.max_leverage), u64(p.min_margin), u32(p.win_fee_ppm), u32(p.loss_fee_ppm), u32(p.liq_buffer_ppm),
  u32(p.oi_cap_ratio_ppm), u64(p.oi_floor), u32(p.oi_total_cap_ratio_ppm), u64(p.oi_total_floor), u64(p.max_debt), u64(p.max_mark_age_sec), i64(p.max_session_sec)]);
const SETTINGS = { window_sec: 1800, min_interval_sec: 15, max_step_bps: 100, sample_window_sec: 60, max_quote_age_sec: 120, max_quote_conf_bps: 100, pool_oi_cap_bps: 500, free_gap_bps: 50, max_gap_bps: 2000 };
const settings = (s) => Buffer.concat(["window_sec", "min_interval_sec", "max_step_bps", "sample_window_sec", "max_quote_age_sec", "max_quote_conf_bps", "pool_oi_cap_bps", "free_gap_bps", "max_gap_bps"].map((k) => u64(s[k])));

// ---------- addresses

const pda = (...seeds) => PublicKey.findProgramAddressSync(seeds, PROGRAM)[0];
const config = () => pda(Buffer.from("config"));
const vault = () => pda(Buffer.from("vault"));
const vaultTokens = () => pda(Buffer.from("vault_tokens"));
const marketOf = (pool) => pda(Buffer.from("market"), pool.toBuffer());
const userOf = (owner) => pda(Buffer.from("user"), owner.toBuffer());
const positionOf = (owner, id) => pda(Buffer.from("position"), owner.toBuffer(), u64(id));
const ticketOf = (owner, id) => pda(Buffer.from("ticket"), owner.toBuffer(), u64(id));

// ---------- decoding

const key = (d, o) => new PublicKey(d.subarray(o, o + 32));
const rd = (d, o) => d.readBigUInt64LE(o);
const rdi = (d, o) => d.readBigInt64LE(o);
function decodeVault(d) {
  const f = ["cash", "user_balances", "open_margin", "fees_accrued", "queue_total", "queue_unclaimed", "queued_cumulative", "paid_cumulative", "oi_long_total", "oi_short_total"];
  return Object.fromEntries(f.map((k, i) => [k, rd(d, 8 + 8 * i)]));
}
function decodeUser(d) {
  return { owner: key(d, 8), balance: rd(d, 40), queued: rd(d, 48), session_key: key(d, 56), session_expires_at: rdi(d, 88), next_position_id: rd(d, 96), next_ticket_id: rd(d, 104) };
}
function decodePosition(d) {
  return { owner: key(d, 8), id: rd(d, 40), market: key(d, 48), side: d[80] === 0 ? "long" : "short", margin: rd(d, 81), leverage: d.readUInt16LE(89), notional: rd(d, 91), entry: rd(d, 99), bust: rd(d, 107), opened_at: rdi(d, 115), rent_payer: key(d, 123) };
}
function decodeTicket(d) {
  return { owner: key(d, 8), id: rd(d, 40), start: rd(d, 48), amount: rd(d, 56), claimed: rd(d, 64), rent_payer: key(d, 72) };
}
const RING = 128;
function decodeMarket(d) {
  const o = 8;
  const m = {
    pool: key(d, o), base_vault: key(d, o + 32), quote_vault: key(d, o + 64), quote_mint: key(d, o + 96), quote_feed: key(d, o + 128),
    contract_base_atoms: rd(d, o + 192), window_sec: rd(d, o + 200), min_interval_sec: rd(d, o + 208), sample_window_sec: rd(d, o + 224),
    last_price: rd(d, o + 272), last_sampled_at: rdi(d, o + 280), oi_long: rd(d, o + 288), oi_short: rd(d, o + 296),
    index: d.readUInt16LE(o + 304), head: d.readUInt16LE(o + 306), len: d.readUInt16LE(o + 308), status: d[o + 313],
  };
  const obs = (i) => { const b = o + 464 + i * 24; return { ts: rdi(d, b), cum: (rd(d, b + 16) << 64n) | rd(d, b + 8) }; };
  m.observations = Array.from({ length: m.len }, (_, k) => obs((m.head + RING + 1 - m.len + k) % RING));
  return m;
}
/// twap::average over the window ending at the newest observation (perp/rules/src/twap.rs)
function average(obs, window) {
  const newest = obs[obs.length - 1];
  const start = newest.ts - window;
  let i = -1;
  for (let k = obs.length - 1; k >= 0; k--) if (obs[k].ts <= start) { i = k; break; }
  if (i < 0 || i + 1 >= obs.length) return null;
  const [a, b] = [obs[i], obs[i + 1]];
  const cumStart = a.cum + ((b.cum - a.cum) * BigInt(start - a.ts)) / BigInt(b.ts - a.ts);
  return (newest.cum - cumStart) / window;
}
/// twap::mark_now: the price held since the newest observation counts up to now
function markNow(m, now) {
  const newest = m.observations[m.observations.length - 1];
  const t = BigInt(now);
  const obs = t > newest.ts ? [...m.observations, { ts: t, cum: newest.cum + m.last_price * (t - newest.ts) }] : m.observations;
  return average(obs, m.window_sec);
}
const usd = (v) => (Number(v) / 1e6).toFixed(6);

// ---------- sending

async function send(ixs, signers, units = 400_000) {
  const tx = new Transaction().add(ComputeBudgetProgram.setComputeUnitLimit({ units }), ComputeBudgetProgram.setComputeUnitPrice({ microLamports: 1_000 }), ...ixs);
  return sendAndConfirmTransaction(conn, tx, signers, { commitment: "confirmed" });
}

function poolKeys(s) {
  const m = s.market;
  const quote = m.quotePool ? r(new PublicKey(m.quotePool.baseVault)) : m.quotePrice ? r(new PublicKey(m.quotePrice)) : none();
  return [r(new PublicKey(m.pool)), r(new PublicKey(m.baseVault)), r(new PublicKey(m.quoteVault)), quote];
}
/// A quote token priced through its own pool: that pool's collateral vault, after the instruction's own accounts
const quoteExtra = (s) => (s.market.quotePool ? [r(new PublicKey(s.market.quotePool.quoteVault))] : []);
const updateIx = (s) => ix("update_mark", [w(new PublicKey(s.market.address)), ...poolKeys(s), ...quoteExtra(s)]);
const sampleIx = (s, k) => ix("sample_pool", [r(k, true), r(config()), w(new PublicKey(s.market.address)), ...poolKeys(s), ...quoteExtra(s)]);

// ---------- commands

async function init() {
  const admin = house();
  const s = state();
  if (!s.usdcMint) throw new Error("put the collateral mint in the state file as usdcMint");
  const mint = new PublicKey(s.usdcMint);
  const sig = await send([ix("initialize", [w(admin.publicKey, true), r(mint), w(config()), w(vault()), w(vaultTokens()), r(TOKEN), r(SystemProgram.programId)], params(PARAMS), keeper().publicKey.toBuffer())], [admin]);
  save({ ...s, program: PROGRAM.toBase58(), usdcMint: mint.toBase58(), admin: admin.publicKey.toBase58(), keeper: keeper().publicKey.toBase58() });
  console.log(`initialized: config ${config().toBase58()} vault ${vault().toBase58()} (${sig})`);
}

async function addMarket(file) {
  const admin = house();
  const p = JSON.parse(fs.readFileSync(path.resolve(file)));
  const pool = new PublicKey(p.pool);
  const market = marketOf(pool);
  const quoteMint = new PublicKey(p.quoteMint);
  const s = state();
  const inUsdc = quoteMint.toBase58() === s.usdcMint;
  // a quote token Pyth does not keep on chain is priced through its own pool against the collateral: that pool in
  // the price account's place, its token and collateral vaults after the instruction's own accounts
  const viaPool = !inUsdc && Boolean(p.quotePool);
  const feedId = Buffer.alloc(32);
  if (!inUsdc && !viaPool) Buffer.from(p.quoteFeedId, "hex").copy(feedId);
  // the mint's decimals from its data, so a Token-2022 quote token reads the same as a classic one
  const decimals = (await conn.getAccountInfo(quoteMint)).data[44];
  const quoteKey = inUsdc ? none() : r(new PublicKey(viaPool ? p.quotePool.pool : p.quotePrice));
  const extra = viaPool ? [r(new PublicKey(p.quotePool.baseVault)), r(new PublicKey(p.quotePool.quoteVault))] : [];
  // a contract of this many coin atoms: 1M coins unless the pool file says otherwise (1,000 for coins under a cent)
  const contract = BigInt(p.contractBaseAtoms || 1_000_000_000_000);
  const keys = [w(admin.publicKey, true), w(config()), w(market), r(pool), r(new PublicKey(p.baseVault)), r(new PublicKey(p.quoteVault)), quoteKey, r(SystemProgram.programId), ...extra];
  const sig = await send([ix("add_market", keys, u64(contract), quoteMint.toBuffer(), feedId, u8(decimals), settings(SETTINGS))], [admin]);
  const entry = {
    address: market.toBase58(),
    pool: p.pool,
    baseVault: p.baseVault,
    quoteVault: p.quoteVault,
    quotePrice: inUsdc || viaPool ? null : p.quotePrice,
    quotePool: viaPool ? p.quotePool : null,
    contractBaseAtoms: contract.toString(),
  };
  save({ ...s, market: entry, markets: { ...(s.markets || {}), [entry.address]: entry } });
  console.log(`market ${market.toBase58()} on pool ${p.pool} (${sig})`);
}

async function setMarket(window, status = 0) {
  const admin = house();
  const s = state();
  const sig = await send([ix("set_market", [r(admin.publicKey, true), r(config()), w(new PublicKey(s.market.address))], settings({ ...SETTINGS, window_sec: window }), u8(status))], [admin]);
  console.log(`market window ${window} s, status ${status} (${sig})`);
}

async function fund(file, sol, amount) {
  const from = house();
  const to = load(file).publicKey;
  const mint = new PublicKey(state().usdcMint);
  const src = spl.getAssociatedTokenAddressSync(mint, from.publicKey);
  const dst = spl.getAssociatedTokenAddressSync(mint, to);
  const ixs = [
    SystemProgram.transfer({ fromPubkey: from.publicKey, toPubkey: to, lamports: Math.round(sol * 1e9) }),
    spl.createAssociatedTokenAccountIdempotentInstruction(from.publicKey, dst, to, mint),
    spl.createTransferInstruction(src, dst, from.publicKey, BigInt(Math.round(amount * 1e6))),
  ];
  console.log(`funded ${to.toBase58()} with ${sol} SOL and ${amount} USDC (${await send(ixs, [from])})`);
}

async function user(amount) {
  const t = trader();
  const s = state();
  const mint = new PublicKey(s.usdcMint);
  const tokens = spl.getAssociatedTokenAddressSync(mint, t.publicKey);
  const ixs = [];
  if (!(await conn.getAccountInfo(userOf(t.publicKey)))) ixs.push(ix("create_user", [r(t.publicKey, true), w(t.publicKey, true), w(userOf(t.publicKey)), r(SystemProgram.programId)]));
  const move = [r(t.publicKey, true), r(config()), w(vault()), w(vaultTokens()), w(userOf(t.publicKey)), w(tokens), r(mint), r(TOKEN)];
  ixs.push(ix("deposit", move, u64(Math.round(amount * 1e6))));
  console.log(`deposited ${amount} for ${t.publicKey.toBase58()} (${await send(ixs, [t])})`);
}

async function open(sideName, margin, leverage, maxFee) {
  const t = trader();
  const s = state();
  const u = decodeUser((await conn.getAccountInfo(userOf(t.publicKey))).data);
  const position = positionOf(t.publicKey, u.next_position_id);
  const side = sideName === "long" ? 0 : 1;
  // no bust-program account (the program's own id stands for none): the trader here signs as the owner
  const keys = [r(t.publicKey, true), w(t.publicKey, true), r(config()), w(vault()), w(new PublicKey(s.market.address)), w(userOf(t.publicKey)), w(position), ...poolKeys(s), r(SystemProgram.programId), none(), ...quoteExtra(s)];
  const fee = maxFee === undefined ? 2n ** 64n - 1n : BigInt(Math.round(maxFee * 1e6));
  // an update in front, so the mark is never too old to open on; it does nothing if one came within 15 s
  const sig = await send([updateIx(s), ix("open_position", keys, u8(side), u64(Math.round(margin * 1e6)), u16(leverage), u64(fee))], [t]);
  console.log(`opened ${sideName} ${margin} x${leverage}: position ${position.toBase58()} (${sig})`);
}

async function close(positionKey) {
  const t = trader();
  const pk = new PublicKey(positionKey);
  const p = decodePosition((await conn.getAccountInfo(pk)).data);
  const u = decodeUser((await conn.getAccountInfo(userOf(p.owner))).data);
  const keys = [r(t.publicKey, true), w(t.publicKey, true), r(config()), w(vault()), w(p.market), w(userOf(p.owner)), w(pk), w(p.rent_payer), w(ticketOf(p.owner, u.next_ticket_id)), r(SystemProgram.programId), none()];
  console.log(`closed ${positionKey} (${await send([updateIx(state()), ix("close_position", keys)], [t])})`);
}

const B58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
function base58(buf) {
  let n = BigInt("0x" + Buffer.from(buf).toString("hex"));
  let out = "";
  while (n > 0n) { out = B58[Number(n % 58n)] + out; n /= 58n; }
  for (const b of buf) { if (b !== 0) break; out = "1" + out; }
  return out;
}
const programAccounts = (name) => conn.getProgramAccounts(PROGRAM, { filters: [{ memcmp: { offset: 0, bytes: base58(disc("account", name)) } }] });

async function show() {
  const s = state();
  const now = Math.floor(Date.now() / 1000);
  const v = decodeVault((await conn.getAccountInfo(vault())).data);
  console.log(`vault: cash ${usd(v.cash)} queued ${usd(v.queue_total)} paid ${usd(v.paid_cumulative)} fees ${usd(v.fees_accrued)} balances ${usd(v.user_balances)} open margin ${usd(v.open_margin)}`);
  if (s.market) {
    const m = decodeMarket((await conn.getAccountInfo(new PublicKey(s.market.address))).data);
    console.log(`market ${s.market.address}: mark ${usd(markNow(m, now))} held ${usd(m.last_price)} last observation ${now - Number(m.observations[m.observations.length - 1].ts)} s ago, sampled ${now - Number(m.last_sampled_at)} s ago, oi long ${usd(m.oi_long)} short ${usd(m.oi_short)}`);
  }
  for (const { pubkey, account } of await programAccounts("Position")) {
    const p = decodePosition(account.data);
    console.log(`position ${pubkey.toBase58()}: ${p.side} ${usd(p.margin)} x${p.leverage} entry ${usd(p.entry)} bust ${usd(p.bust)} owner ${p.owner.toBase58().slice(0, 8)}`);
  }
  for (const { pubkey, account } of await programAccounts("Ticket")) {
    const t = decodeTicket(account.data);
    console.log(`ticket ${pubkey.toBase58()}: ${usd(t.amount)} from ${usd(t.start)}, claimed ${usd(t.claimed)}`);
  }
}

async function keeperRun(secs = 15) {
  const k = keeper();
  const s = state();
  console.log(`keeper ${k.publicKey.toBase58()} every ${secs} s`);
  for (;;) {
    const line = [];
    try {
      line.push(`tick ${(await send([updateIx(s), sampleIx(s, k.publicKey)], [k], 200_000)).slice(0, 8)}`);
      const now = Math.floor(Date.now() / 1000);
      const m = decodeMarket((await conn.getAccountInfo(new PublicKey(s.market.address))).data);
      const mark = markNow(m, now);
      line.push(`mark ${usd(mark)}`);
      for (const { pubkey, account } of await programAccounts("Position")) {
        const p = decodePosition(account.data);
        const bust = p.side === "long" ? mark <= p.bust : mark >= p.bust;
        if (!bust) continue;
        const keys = [r(k.publicKey, true), r(config()), w(vault()), w(p.market), w(userOf(p.owner)), w(pubkey), w(p.rent_payer)];
        try {
          line.push(`liquidated ${pubkey.toBase58().slice(0, 8)} (${(await send([ix("liquidate", keys)], [k], 200_000)).slice(0, 8)})`);
        } catch (e) {
          line.push(`liquidation ${pubkey.toBase58().slice(0, 8)} failed: ${redact(e).slice(0, 80)}`);
        }
      }
      const v = decodeVault((await conn.getAccountInfo(vault())).data);
      if (v.cash > 0n && v.queue_total > 0n) line.push(`harvest ${(await send([ix("harvest", [w(vault())])], [k], 100_000)).slice(0, 8)}`);
      const paid = v.cash > 0n && v.queue_total > 0n ? decodeVault((await conn.getAccountInfo(vault())).data).paid_cumulative : v.paid_cumulative;
      for (const { pubkey, account } of await programAccounts("Ticket")) {
        const t = decodeTicket(account.data);
        const due = (paid > t.start ? (paid - t.start < t.amount ? paid - t.start : t.amount) : 0n) - t.claimed;
        if (due <= 0n) continue;
        const keys = [w(vault()), w(userOf(t.owner)), w(pubkey), w(t.rent_payer)];
        line.push(`claimed ${usd(due)} on ${pubkey.toBase58().slice(0, 8)} (${(await send([ix("claim_ticket", keys)], [k], 100_000)).slice(0, 8)})`);
      }
    } catch (e) {
      line.push(`error: ${redact(e).slice(0, 160)}`);
    }
    console.log(`${new Date().toISOString()} ${line.join(" | ")}`);
    await new Promise((res) => setTimeout(res, secs * 1000));
  }
}

const [cmd, ...args] = process.argv.slice(2);
const commands = {
  init: () => init(),
  "add-market": () => addMarket(args[0] || path.join(root, "state", "pool.json")),
  user: () => user(Number(args[0])),
  open: () => open(args[0], Number(args[1]), Number(args[2]), args[3] === undefined ? undefined : Number(args[3])),
  close: () => close(args[0]),
  show: () => show(),
  keeper: () => keeperRun(Number(args[0] || 15)),
  "set-market": () => setMarket(Number(args[0]), Number(args[1] || 0)),
  fund: () => fund(args[0], Number(args[1]), Number(args[2])),
};
if (!commands[cmd]) {
  console.log("commands: " + Object.keys(commands).join(", "));
  process.exit(1);
}
commands[cmd]().catch((e) => {
  console.error(redact(e));
  if (e && e.logs) console.error(e.logs.join("\n"));
  process.exit(1);
});
