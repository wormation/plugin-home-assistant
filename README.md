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
with `GET /api/`. Import `smoke.json` for the matching component digest,
bind the credential, replace the example origin and supply an input such as:

```json
[{"entityId":"sensor.room_2"},{"entityId":"sensor.temperature"}]
```

The node sends one `GET /api/states/{entityId}` per valid input. Each
successful read emits one item in input order. Use `{{ $json.state }}` and
`{{ $json.attributes.nested }}` directly in the next node. Nested arrays
stay intact. For example, the two inputs above could produce:

```json
[
  {
    "entity_id": "sensor.room_2",
    "state": "20.1",
    "attributes": {"nested": [1, {"name": "Room"}], "unit_of_measurement": "°C"},
    "last_changed": "2026-01-02T03:04:05Z",
    "last_updated": "2026-01-02T03:04:06Z"
  },
  {
    "entity_id": "sensor.temperature",
    "state": "unavailable",
    "attributes": {"nested": [2, {"name": "Outside"}]},
    "last_changed": "2026-01-02T03:04:05Z",
    "last_updated": "2026-01-02T03:04:06Z",
    "last_reported": "2026-01-02T03:04:07Z"
  }
]
```

`unavailable` is a valid state. The node omits `context`, HTTP metadata
and absent or null `last_reported`. A mismatched entity ID, a redirect,
a missing entity or a response over 256 KiB fails that input. Use the error
output to collect the original failed item and continue. Keep plain HTTP
origins and workloads over 1,024 inputs native.

## Upgrade from 0.1.0

Version 0.1.1 uses SDK 0.3.0 with the same `guest-v3` protocol, form,
permissions, retry policy and direct state items. Existing expressions
and item counts stay the same. Install and enable the new package separately,
approve its authority and credential type, and select a compatible account
in a draft. Check both sensor results and downstream actions before publishing.
Retain 0.1.0, its grants and credentials for pinned workflows and queued runs.
To roll back, restore the previous flow revision. Native replacement still
targets the approved 0.1.0 package.

## Verification

Build the debug server and run `python3 crates/plugin-host/fixtures/mock_worker.py`
in the matching core checkout. With Docker running and a fresh output path,
run here:

```sh
cargo test --locked
sh build.sh
wasm-tools component wit plugin.wasm
../../wormation/target/debug/wormation-server plugin pack \
  --manifest manifest.toml --component plugin.wasm --output target/ha.wormation-plugin
python3 -B parity.py
```

The fixture checks the private address before routing to loopback TLS with
a temporary certificate. It binds a fixture account in an imported draft,
saves and reopens it, then verifies both sensors, downstream mappings,
batch errors and tenant isolation. No live instance is needed.

Use `--export-smoke smoke.json` to regenerate the pins after a verified
build with a different digest. Add `--previous PATH` with the published
[0.1.0 bundle](https://github.com/wormation/plugin-home-assistant/releases/tag/v0.1.0)
to test a reviewed draft upgrade and rollback. Use `--bundle PATH --marketplace
--migration` separately with the release pinned by the core replacement catalog.

Releases use the [Wormation release action](https://github.com/wormation/plugin-release-action) on version tags matching the package manifest.
