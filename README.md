# The perp

Perpetuals on Pump coins, traded against a vault that starts empty, priced by the coin's pool average
(`programs/bust-perp`, devnet [`Hutus9CXrCqhnR6qHnhuU6pfqWXbgo3fXbn56KXNV7A9`](https://explorer.solana.com/address/Hutus9CXrCqhnR6qHnhuU6pfqWXbgo3fXbn56KXNV7A9?cluster=devnet)).

Percolator's engine checks the initial margin of both sides of every trade that grows a position, the house's
included, so a house with nothing in it cannot take the other side of a single trade (tried on devnet: a 0.2 contract
open the matcher had filled was refused, error 14, against a house portfolio holding 0 USDC, and passed against one
holding 1 USDC). This program keeps Bust's rules instead:

- a loser's margin goes to the vault;
- a winner's margin comes back at once, and the profit is paid from the vault's cash, or waits on a ticket in a
  first-in, first-out queue that losers' money pays as it comes in;
- open interest is capped by the vault, with floors that let an empty vault trade, shrinking as the queued debt grows.

The price is each market's own time-weighted average of its pool, which anyone may update and nobody can set. On top
of the vault's caps an open keeps within a share of the pool's depth, pays the gap the keeper sampled between the pool
and the average on the side the average is moving toward, and needs a fresh average and a keeper sample. Opening,
closing and liquidating each take one transaction; nothing waits for a fill, and no price feed key is needed (a pool
quoted in SOL is priced in dollars with Pyth's sponsored SOL/USD account).

| | |
|---|---|
| `rules/` | the arithmetic, in plain integers: settlement, caps, gap, average, samples, pool layouts, the Pyth price. `cargo test` |
| `programs/bust-perp/` | the Anchor program. `cargo build-sbf --manifest-path programs/bust-perp/Cargo.toml`, then `cargo test` runs LiteSVM against the binary |
| `client/perp.cjs` | set up, list a pool, trade, and keep the market (update, sample, liquidate, pay the queue, claim tickets) |

## Devnet, 2026-11-28

One market on the TMEME/USDC PumpSwap pool used for the Percolator runs, 10x, 2% win and loss fees, 5% of the pool a
side, gap free to 0.5% and paid to 20%. The keeper updated and sampled every 15 to 17 seconds.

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

As run 5 of the Percolator runs (`docs/devnet-runs.md`): a 30-minute average, holders with 150M TMEME selling into
the pump with a half-life of 120 s, and an attacker buying the pool back up whenever it slipped 0.5% below the pumped
price. At the close every coin the attacker had bought was sold back, after the holders stopped.

| | |
|---|---|
| Open | D long 8.4 USDC at 10x (84 USDC, near the pool's cap), at 2.825412, gap fee 0 |
| Pump | 703 USDC, pool 2.83 → 5.64 (+99.7%) |
| Held | 32 minutes. The holders sold all 150M TMEME in 51 sales, 148.5M in the first five minutes; the attacker bought 149.5M back in 48 buys for 831.04 USDC |
| Perp, entry → close | 2.825 → about 4.85 (+72%): each observation holds the pool's price within 1% of the last, so doubling took the held price about 20 minutes |
| Trader's profit | 59.03 USDC, none of it paid: the vault was empty and a ticket was waiting, so all of it is a ticket at the back of the queue |
| Pool round trip | −497.43 USDC: 1,534.04 in, 1,036.61 back; selling 325.1M TMEME took the pool from 5.64 to 1.82 |
| **Attacker, net** | **−438.40 USDC if the ticket is paid in full, −497.43 until it is** |

The two limits of run 5's model hold here too: the holders' supply was finite and their reference average rises with
the pump, both in the attacker's favor. What the empty vault adds is that a manipulated win is not cash: it is a claim
on losers who have not lost yet, behind everyone queued before it.
