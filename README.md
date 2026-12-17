# Home Assistant for Wormation

Read entity state with `homeassistant.state` on Wormation v0.29.0 or later
with plugin protocol 0.3 activated. Verify the release asset's SHA-256
against the GitHub release digest before installation.

Approve the exact HTTPS authority including any non-default port, e.g.
`ha.example.org:8123`, and the Home Assistant credential type. For private
instances the installation administrator must also allow the address or
subnet for this tenant under **Admin settings → Network access**. Use an
HTTPS certificate trusted by the worker.

Create a long-lived access token in your Home Assistant profile under
Security. Save it in a Home Assistant credential with the exact origin,
e.g. `https://ha.example.org:8123`, without a path. Test the connection
with `GET /api/`. Import `smoke.json`, bind the credential, replace the
example origin and supply `{"entityId":"sensor.temperature"}` as input.

The node sends one `GET /api/states/{entityId}` per item. It returns state,
nested attributes and timestamps, including `last_reported` when present.
The response limit is 256 KiB. Keep plain HTTP origins and workloads over
1,024 inputs native. Redirects are rejected.

## Verification

Run `cargo test --locked`, `sh build.sh` and `wormation-server plugin pack
--manifest manifest.toml --component plugin.wasm --output target/ha.wormation-plugin`.
Build the debug server and run `python3 crates/plugin-host/fixtures/mock_worker.py`
in the matching core checkout. Run `python3 -B parity.py` here. The disposable
worker checks the original private address before routing to loopback TLS
with a temporary test certificate. No live instance is needed.
Add `--bundle PATH --marketplace --migration` to verify a published release
against the corresponding core replacement catalog.

Releases use the [Wormation release action](https://github.com/wormation/plugin-release-action) on version tags matching the package manifest.
