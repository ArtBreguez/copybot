# Operations

## Three controls, three different effects

| Operator state | Effect |
| --- | --- |
| Armed | Entries and exits may execute if all other checks permit them |
| Halt buys | Stops new entries while allowing the existing exit path |
| Off | Disarms that lane; both entry and exit execution are stopped |

A guardian halt is not necessarily a full disarm. Read the specific incident and lane state. Do not repeatedly re-arm to suppress an unexplained fault.

## Stop the process

```sh
sudo systemctl stop copybot-hot.service
sudo systemctl is-active copybot-hot.service
```

Stopping the engine does not liquidate holdings and does not prove that venue-resting orders were canceled. Check the venue separately. Stopping a service is different from changing persistent arm intent. If you also stop observation services or timers, document that monitoring is no longer running.

## Restart and recovery

Keep the ledger, signal guard, operator state, registry, funding records, and pending-execution evidence together. A restart is not a reset. Never delete state to make a reconciliation warning disappear. The engine's existing recovery logic depends on those files to avoid repeating or forgetting execution.

Before an upgrade, stop the instance cleanly and take a consistent backup of its configuration, environment, runtime state, and exact executable. Store backups outside Git and restrict access. Record the source commit. Start only one live execution process for a funded account.

Roll back the executable and configuration deliberately. Do not blindly overwrite newer accounting with an old backup after trades have occurred: restoring old state can duplicate orders or discard fills. Reconcile changed holdings and unknown outcomes before resuming.

## Deploying to Fly.io (dry mode)

`deploy/fly/` is a dry-run deployment of the engine to Fly.io: a `Dockerfile`, `entrypoint.sh` and `fly.toml` for the app `polyquant-engine` in region `ams`, one `shared-cpu-1x` machine with 512 MB that is never auto-stopped. Run it only with `mode = "dry"`. It carries no signing key, and live trading from Fly is not set up. The engine enforces the mode: on a Fly machine (`FLY_APP_NAME` or `FLY_MACHINE_ID` set) it exits at boot with a config error for any `mode` other than `dry`, unless `COPYBOT_ALLOW_LIVE_ON_FLY=1` is set. It does not enforce a single machine: the execution lease is a local file lock, so keep `--ha=false` and never start a second machine.

**Build on Fly's builder only.** The release profile uses fat LTO and needs more memory than a small workstation has. Always pass `--remote-only`. Do not use `--local-only` or run `docker build` on a small machine.

**What is reachable.** The machine publishes one port, 8080, from a separate listener that answers `GET /health` with `200 ok` and everything else with `404`. It is liveness only and reports no engine state: it stays `200` while the process accepts connections, even if an engine worker has died or the feed has stalled, so Fly restarts a crashed process but not a wedged engine. Watch feed and observer timestamps (see "Things to check") instead of reading a passing check as "working". A health check driven by an engine heartbeat is not implemented. The dashboard stays bound to `127.0.0.1:8807` inside the machine and is not routed by Fly, so it is not reachable from the internet. To look at it, open a shell in the machine and make the request from there (the image has no `curl`; `bash` can open the socket itself):

```sh
fly ssh console --app polyquant-engine
bash -c 'exec 3<>/dev/tcp/127.0.0.1/8807; printf "GET /api/status HTTP/1.0\r\n\r\n" >&3; cat <&3'
```

**One-time setup**, from the repository root. The configuration is a Fly secret that Fly writes to `/app/config/copybot2.toml` at boot, so it must be base64. Use your populated, `mode = "dry"` copy of `deploy/copybot2.toml`, never the example, and keep it out of Git. Relative paths in it (`data/...`, `run/...`) resolve under `/data`, the persistent volume.

```sh
fly apps create polyquant-engine
fly volumes create engine_data --app polyquant-engine --region ams --size 1
printf 'COPYBOT_CONFIG_B64=%s\n' "$(base64 -w0 deploy/copybot2.toml)" \
  | fly secrets import --stage --app polyquant-engine
```

**Deploy**, from the repository root:

```sh
fly deploy --remote-only --ha=false \
  --config deploy/fly/fly.toml --dockerfile deploy/fly/Dockerfile
```

`--ha=false` keeps a single machine; without it Fly creates a standby. Never run a second engine against the same funded account. A changed secret takes effect on the next deploy or machine restart.

**Check it came up:**

```sh
fly status --app polyquant-engine
curl -fsS https://polyquant-engine.fly.dev/health
fly logs --app polyquant-engine
```

The log should show `[health] GET /health on 0.0.0.0:8080` and the engine starting in `dry` mode. The image has not been built or run as part of the change that added these files; treat the first deploy as the first test, and confirm the health check passes before relying on it.

The build context is an allowlist (`.dockerignore`): only the paths the `Dockerfile` copies are uploaded to the builder, so a populated file elsewhere in the tree is not sent. If you add a `COPY`, add its source to `.dockerignore`; `deploy/test_dockerignore.py` fails until you do.

The container starts as root only to hand the freshly mounted volume to the service user, then `entrypoint.sh` drops to uid 10001 before it executes the engine.

## Things to check

- Fresh feed and observer timestamps, not just an active process.
- Intended mode and lane state; startup can restore existing operator intent.
- Ledger/custody agreement and unresolved or ambiguous execution.
- Correct funding basis before interpreting P&L.
- Guardian and watcher journals, notification delivery, and writable state paths.
- Venue-resting orders independently of dashboard connection status.
- A flatten that reports `flatten_deferred` has sold nothing: the wallet's positions could not be read, and it retries every second until the request expires after 60 seconds. `flatten_unpriced` and a non-zero `positions_unpriced` on `flatten_done` name held tokens the read did not list; they were not sold and are still held.

Engine logs go to journald through the service template. Configure bounded journal retention on the host. The provided logrotate template covers file-based observer logs; adjust paths before installing it. Never commit logs, screenshots, backup archives, or portfolio exports to report a bug. Use a synthetic reproduction.
