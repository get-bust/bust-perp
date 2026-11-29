# bust-perp

Perpetuals on Solana memecoins, settled against a vault that starts empty and priced by each coin's own pool. One
program, [`Hutus9CXrCqhnR6qHnhuU6pfqWXbgo3fXbn56KXNV7A9`](https://explorer.solana.com/address/Hutus9CXrCqhnR6qHnhuU6pfqWXbgo3fXbn56KXNV7A9),
at the same address on mainnet and devnet. It trades from the same balance as
[bust-program](https://github.com/get-bust/bust-program), which it reads but never writes.

## The model

There is no house money. The vault holds what traders put in and what losers leave:

- a loser's margin goes to the vault;
- a winner's margin comes back at once, and the profit is paid from the vault's cash, or waits on a ticket in a
  first-in, first-out queue that losers' money pays as it comes in;
- open interest is capped by the vault, with floors that let an empty vault trade, shrinking as the queued debt grows;
- a win or a loss pays a 2% fee to the vault.

## The price

Each market keeps its own time-weighted average of its pool, over 30 minutes. Anyone may add an observation and nobody
can set one: each holds the pool's price within 1% of the last. Positions open, close and liquidate at that average.

On top of the vault's caps, an open:

- keeps within 5% of the pool's depth, valued at the lower of the pool and the average;
- pays the gap the keeper sampled between the pool and the average over the last minute, on the side the average is
  moving toward (free up to 0.5%, refused past 20%);
- needs an average no older than 90 seconds and a keeper sample no older than 60.

Opening, closing and liquidating each take one transaction; nothing waits for a fill. Closing is never blocked.

A pool's quote token is priced in dollars three ways:

| Quote | Dollar price |
|---|---|
| USDC | as it is |
| SOL | Pyth's SOL/USD account, which Pyth keeps pushing itself: fully verified, at most 120 seconds old, confidence within 1% |
| a token Pyth does not keep on chain | that token's own PumpSwap pool against USDC, read in the same transaction |

## One balance with bust-program

A trader never signs anything this program runs, and never moves funds into it from a wallet.

- **Session.** A live session key on the owner's bust-program account opens and closes positions here. The account is
  read only after checking that bust-program owns it and that it sits at that owner's address.
- **In.** Each owner has a deposit address here, the USDC account of `["deposit", owner]`. Margin reaches it as a
  plain transfer, for example right after a bust-program withdrawal, and anyone sweeps it into the owner's balance,
  1 USDC or more at a time.
- **Out.** `withdraw_to_bust` moves a balance to the owner's bust-program deposit address and to no other account.
  bust-program sweeps it into that owner's balance there. The owner or a session key may call it.
- **Account.** Anyone may open an empty account for an owner, at the payer's cost. Trading on it still needs the
  owner, a session key set here, or the owner's live bust-program session key.

## Who can do what

| Party | Can | Cannot |
|---|---|---|
| Upgrade authority | replace the program, and with it everything below | |
| Admin | change parameters within validated bounds, pause new positions, add and set markets, withdraw the fees the vault collected | touch balances, margin, the queue or tickets |
| Keeper | sample pools, liquidate positions past their bust price, pay the queue, sweep deposit addresses | move anyone's funds anywhere but their own balance |
| Session key | open and close, move a balance back to the owner's bust-program balance | withdraw to a wallet |
| Anyone | update a market's average, sweep a deposit address, open an empty account | choose the price |

## Layout

| | |
|---|---|
| `rules/` | the arithmetic, in plain integers: settlement, caps, gap, average, samples, pool layouts, quote prices. `cargo test` |
| `programs/bust-perp/` | the Anchor program. `cargo build-sbf --manifest-path programs/bust-perp/Cargo.toml`, then `cargo test --manifest-path programs/bust-perp/Cargo.toml` runs LiteSVM against the binary |
| `client/perp.cjs` | set up, list a pool, trade, and keep a market from the command line (`npm install`, then `node client/perp.cjs`) |

## Devnet, 2026-11-28

One market on a TMEME/USDC PumpSwap pool, 10x, 2% win and loss fees, 5% of the pool a side, gap free to 0.5% and paid
to 20%. The keeper updated and sampled every 15 to 17 seconds.

### The queue

Run with a 5-minute average so that each step took minutes, not half an hour.

| | |
|---|---|
| Open | A long and B short, 4 USDC at 10x each, at 2.822937 |
| Pump | pool +20.4%; a long refused at once (`Gap`), the short side still open |
| B | liquidated by the keeper as the average passed its bust price: 3.92 to the vault, 0.08 fee |
| A closes | at 3.394: margin back, 3.92 paid from the cash, 4.008283 on a ticket |
| C | long 4 USDC at 3.39684; pool −16.8%; liquidated at 3.0513, and in the same keeper pass its 4 USDC paid the queue and A's ticket was credited 4.00 |
| End | A 507.92 with 0.008283 still queued, B 96, C 96; the vault's 700 tokens equal its balances, margin, cash, fees and paid tickets |

### An attacker who holds the pump

A 30-minute average, holders with 150M TMEME selling into the pump with a half-life of 120 seconds, and an attacker
buying the pool back up whenever it slipped 0.5% below the pumped price. At the close every coin the attacker had
bought was sold back, after the holders stopped.

| | |
|---|---|
| Open | D long 8.4 USDC at 10x (84 USDC, near the pool's cap), at 2.825412, gap fee 0 |
| Pump | 703 USDC, pool 2.83 → 5.64 (+99.7%) |
| Held | 32 minutes. The holders sold all 150M TMEME in 51 sales, 148.5M in the first five minutes; the attacker bought 149.5M back in 48 buys for 831.04 USDC |
| Perp, entry → close | 2.825 → about 4.85 (+72%): each observation holds the pool's price within 1% of the last, so doubling took the held price about 20 minutes |
| Trader's profit | 59.03 USDC, none of it paid: the vault was empty and a ticket was waiting, so all of it is a ticket at the back of the queue |
| Pool round trip | −497.43 USDC: 1,534.04 in, 1,036.61 back; selling 325.1M TMEME took the pool from 5.64 to 1.82 |
| **Attacker, net** | **−438.40 USDC if the ticket is paid in full, −497.43 until it is** |

Two limits of this run favor the attacker: the holders' supply was finite, and their reference average rises with the
pump. What the empty vault adds is that a manipulated win is not cash: it is a claim on losers who have not lost yet,
behind everyone queued before it.

## Security

Report a vulnerability privately through [GitHub security advisories](https://github.com/get-bust/bust-perp/security/advisories/new).
See [SECURITY.md](SECURITY.md).

## License

[Business Source License 1.1](LICENSE).
