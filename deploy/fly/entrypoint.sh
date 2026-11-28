#!/bin/sh
# Runs as root only long enough to prepare root-owned things, then drops to the service user
# and execs the engine so it is PID 1 and receives SIGTERM directly.
#   * A Fly volume is mounted root-owned: hand it to the service user.
#   * A Fly [[files]] secret is written root-owned: hand the config to the service user,
#     read-only, and stop early with a clear message if it is missing.
set -eu
cfg="${1:-/app/config/copybot2.toml}"
if [ ! -f "$cfg" ]; then
  echo "entrypoint: no engine config at $cfg (set the COPYBOT_CONFIG_B64 secret)" >&2
  exit 78
fi
mkdir -p /data/data /data/run
chown -R 10001:10001 /data
chown 10001:10001 "$cfg"
chmod 0400 "$cfg"
exec setpriv --reuid=10001 --regid=10001 --clear-groups --no-new-privs /app/copybot-hot "$cfg"
