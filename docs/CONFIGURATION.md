# Configuration

The engine retains its existing TOML configuration format; runtime operator and registry state remain JSON. Packaging has not introduced a new configuration parser or strategy model.

## Configuration layers

| Layer | Location | Purpose |
| --- | --- | --- |
| Boot configuration | `deploy/copybot2.toml` | Custody, feeds, initial lanes, sizing, execution |
| Process environment | `deploy/copybot.env` | Signing key, observer configuration, feature gates |
| Operator state | Under configured `control_path` | Arm/off/halt intent and related state |
| Accounting and recovery | Configured ledger and `data/`, `run/` | Durable execution and reconciliation evidence |

Only examples ship. Do not commit any populated layer. The bot does not load `.env` files automatically; the service templates use systemd's `EnvironmentFile` mechanism.

## Bot keys for the Data API and order attribution

| Key | Default | Meaning |
| --- | --- | --- |
| `bot.builder_code` | none | Optional builder attribution: `0x` followed by exactly 64 hex characters. It is signed into every order and sent in the posted order. Leave it out for no builder (all zeros), which is what orders carried before this key existed. A malformed value stops the engine at startup rather than at the first order. |
| `bot.activity_poll_secs` | `600` | Seconds between re-reads of each leader's recent Data API activity, which refreshes the political-market exclusion set for lanes with `exclude_political`. The set only shrinks when every such leader's read succeeded and reached the end of its feed; a failed or partial refresh adds conditions and removes none, and one page of recent activity is all an active leader gives, so in practice the set accumulates. Allowed range is 10 to 86400. |

`HEALTH_PORT` is an environment variable, not a config key. It is for hosted deployments only: when set, the engine starts a listener on all interfaces that answers `GET /health` and nothing else. Unset, no such listener exists. See [Operations](OPERATIONS.md).

## Data API

The engine reads leader activity, trades and positions from Polymarket's Data API v2 (`/v2/activity`, `/v2/trades`, `/v2/positions`), as do the Python observers. Data API v1 was shut down on 2026-11-02 and answers HTTP 410; nothing here calls it. Reads follow cursors within each caller's existing page budget.

A read is complete only when the server says there is nothing further. A read that hits the page budget, fails partway, or does not come back as a v2 response is incomplete, and an incomplete read never closes a position or reconciles holdings. A v1-style bare array is a failed read, not an empty portfolio.

v2 has no size-threshold filter, so the engine applies the threshold after reading. That cannot go below v2's own server-side dust floor: the spec says holdings are filtered at 0.1 shares by default and documents no way to lower it, so a holding under 0.1 shares is most likely invisible to every positions read, including the zero-balance check behind a redemption booking. Less than $0.10 per token is at stake; the engine does not check token balances on chain.

v1's `includeArchived=true` does have a v2 counterpart: `include_archived=true` on `/v2/positions` adds positions on archived markets (accepted with the default open set and with redeemable, rejected with `status=CLOSED`, which the engine never requests). The engine sends it wherever a token missing from the rows would be read as "not held" or "the leader exited": the settlement snapshot, the reconciliation snapshot, boot reconciliation, and every leader snapshot (lane seeding and reactivation, merge pairing, reanchoring, the sweep). The remaining own-wallet reads (dashboard and matchup views, the custody audit, portfolio value, flatten and orphan-sweep pricing, the sweep's own candidate list, merge verification, the redeemable-payout poll) use v2's default view: they price, display or alarm, or only act on tokens they list, so an archived token missing from them is skipped rather than released or sold. v2 silently ignores a parameter it does not know, so the v1 spelling `includeArchived` does nothing.

The sweep builds its picture of a leader's holdings only from a read that reached the end of the leader's positions. A failed read, or a leader with more positions than one page, skips that lane for the cycle (`sweep_skip`, reason `leader_positions_unavailable`) instead of treating the missing tokens as a flat leader.

## Sizing

`mode = "pct"` uses a fractional copy percentage: `0.005` means 0.5%, not 5%. `shares` and `usd` are also accepted by the existing parser. Percentage copying is subject to minimum order sizes, budgets, execution prices, and the configured exit policy; it is not a guarantee of an exact share ratio.

Use either `bankroll_usd` with derived budget fractions or the parser's absolute-cap mode. Do not mix derived and absolute caps. Set measured `leader_max_order_usd` and `leader_peak_exposure_usd` for your selected leader. The engine validates these rather than borrowing another leader's statistics.

`compound` controls the existing realized-gain/loss sizing behavior. Set it intentionally. A lane budget is a strategy allocation inside a shared account, not security isolation between different owners.

## Execution

The parser accepts `taker` or `hybrid`. Split buy/sell slippage fields take precedence over the legacy combined field. `copy_makers` and `copy_maker_sells` are separate choices. Preserve them when transferring a lane between boot configuration and the runtime registry.

Do not infer units from the historical `_c` suffix alone: inspect `hot/src/config.rs` and `hot/src/lanes.rs` for the value's actual use. This export preserves those calculations.

`sell_all_frac = 0.0` requests the current any-sell flatten policy. A nonzero threshold changes when an exit becomes a full flatten. `sell_floor_frac` constrains the exit price relative to the leader; allowing broad slippage can fill at a substantially worse price. Setting it to zero does not guarantee a full fill in an empty market.

## Observers

All services need the same install directory and engine port. The legacy observer wallet environment variables must be supplied for your instance. Runtime lane discovery and shared-wallet checks still use the engine's API; these observers are not interchangeable with a multi-tenant permissions system.

Notification credentials and recipients are optional and empty in the template. `GUARDIAN_ENFORCE`, `MERGE_RECONCILE`, `COPYBOT_MERGE_ENABLE`, and `ORPHAN_SWEEP` retain their existing meanings. The example leaves optional live-action gates off; enabling an on-chain feature requires the corresponding custody/RPC setup. Do not set optional gates simply to clear a warning.
