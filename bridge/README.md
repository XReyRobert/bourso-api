# bourso-simplefin-bridge

A local, read-only [SimpleFIN v2](https://www.simplefin.org/protocol.html) bridge for one
BoursoBank login and one self-hosted consumer. Tested with the HTTP provider from
[Sure v2026.12.9](https://github.com/we-promise/sure/blob/v2026.12.9/app/models/provider/simplefin.rb).
This is a pilot. The live Rails database and actual banking data have not been used.

~~~text
Collector (interactive or scheduled)                 Web process
bourso-cli history --verify-ofx                      Sure SimpleFIN
              |                                            |
              v                                            v
       bridge refresh  ---> encrypted snapshot <--- bridge serve
~~~

Only the collector needs bank credentials and access to the bank. Bank MFA remains
interactive when requested. A Sure sync reads the latest snapshot. It cannot
trigger a bank login. Keep credentials out of the web process.

## Build and test

On Linux or macOS with current stable Rust and Python 3, from the repository root:

~~~sh
cargo build --release --locked
cd bridge
cargo test --locked
cargo build --locked
python3 -B tests/pilot.py
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
~~~

The pilot starts a real HTTP listener on loopback with temporary keys, two
fictional accounts, three entries, a mock collector and two reads. No network
service or bank credentials are required. It checks replay, access controls,
date boundaries, balance signs, stable IDs, revocation, tamper detection and a
failed refresh. To also run the upstream Ruby provider, use Ruby 3.4 with
httparty 0.24.0 and activesupport 8.1.4.1. Place an unmodified copy of
app/models/provider/simplefin.rb and app/models/network_address.rb from the
Sure tag above in one trusted directory. Set SURE_PROVIDER_DIR to its absolute
path and repeat the Python test. Only use trusted Ruby source. The harness
supplies self-hosted Rails settings, a logger and default SSL options. It does
not execute Rails, Sidekiq or the database importer.

## Operator walkthrough

The following example assumes a private working directory outside the clone,
two binaries on PATH, and previously configured CLI customer ID. Use a fixed
start date covering the full desired period. Set the collector timezone to
Europe/Paris. For real deployments, mount a separate, persistent 32-byte
random key from a secrets manager with restricted permissions, outside the
snapshot directory. The local init command creates a missing key only when
initializing a fresh snapshot. Keep the key and backups separate.

~~~sh
umask 077
export BRIDGE_STATE="$PWD/state"
export BRIDGE_KEY_FILE="$PWD/bridge.key"
export BRIDGE_URL=http://127.0.0.1:8787
export TZ=Europe/Paris
bourso-simplefin-bridge init
bourso-simplefin-bridge refresh --cli "$(command -v bourso-cli)" --from-date 01/01/2025
bourso-simplefin-bridge pair --out "$PWD/setup.token"
bourso-simplefin-bridge serve
~~~

- For local use, the loopback example requires Sure and the bridge to share a
  network namespace. For separate hosts, set the same BRIDGE_URL on pair and
  serve to a private HTTPS origin accessible from both Sure web and Sidekiq.
  Terminate TLS at a trusted proxy, keep the HTTP listener private and disable
  request path, Authorization header and response body logging. Use --listen
  to bind a private interface only where firewall policy isolates the listener.
- The collector may use BOURSO_PASSWORD_FILE and refresh --credentials PATH
  as documented in [banking history](../HISTORY.md). The ingest subcommand
  also accepts a complete history JSON array on stdin for a trusted collector.
  Never feed it a partial export. Timestamp is collection start for refresh
  and ingestion time for ingest. Use ingest only on fresh data.
- In Sure, use Settings → Bank sync → SimpleFIN. Paste the setup file contents
  privately. Never log the token. It is valid for ten minutes and can be
  claimed once. Keep the generated access URL encrypted in Sure. Pairing again
  replaces the pending token. Claiming the new token revokes the previous URL.
  Use revoke to invalidate both pending and current access. Remove the consumed
  setup file securely. No public token creation endpoint is exposed.
- Use one collector and one server per state directory. Snapshot replacement
  is atomic, encrypted with XChaCha20-Poly1305. The collector refuses dropped
  accounts, missing previous entries and overlapping refreshes. An unavailable,
  damaged or stale snapshot returns HTTP 503. Default maximum age is 36 hours
  (serve --max-age in seconds). Investigate a rejected refresh before changing
  the baseline. Do not silently drop corrections or force a reset.
- Serve only EUR banking accounts and booked entries. The API supports
  GET /info, POST /claim/{token} and Basic-authenticated GET /simplefin/accounts
  with version=2, start-date inclusive, end-date exclusive, balances-only=1 and
  repeated account filters. There are no pending entries. Calendar dates become
  noon UTC. The signed balance is observed at collection time.
- The export has no immutable transaction identifier. IDs use account, date,
  signed cents, normalized description and duplicate occurrence. A bank edit
  to any of these can block replacement. The bridge preserves repeated identical
  entries. User edits in Sure do not change the stored source data.
- Sure's [initial SimpleFIN import](https://github.com/we-promise/sure/blob/v2026.12.9/app/models/simplefin_item/importer.rb#L399)
  requests at most eight 45-day ranges and can stop earlier. The bridge never
  fabricates dates. Test any older backfill separately with disjoint windows
  and verify it on an isolated Sure database before importing real history.
