# Home Assistant for Wormation

Read the current state, attributes and timestamps of a Home Assistant entity.
For example, check a temperature sensor before sending a frost warning.
`homeassistant.state` is read-only. It cannot switch devices or call services.

## Get started

1. Use Wormation 0.62.0 or newer with plugin protocol 0.3 enabled on the
   server and workers. Verify the `.wormation-plugin` file's SHA-256 against
   the GitHub release digest before installation.
2. Approve the **Home Assistant** credential and the exact HTTPS host,
   including any non-default port, e.g. `ha.example.org:8123`. For a private
   address, ask the installation administrator to allow the address for this
   tenant under **Admin settings → Network access**. The worker must trust
   the HTTPS certificate.
3. In Home Assistant, use a dedicated user with the minimum permissions
   needed. A long-lived token inherits that user's rights. Create one under
   **Profile → Security → Long-lived access tokens**. Save it in a Wormation
   **Home Assistant** connection with the origin `https://ha.example.org:8123`
   (replace the host and port, omit `/api`). Click **Test connection** to
   check `GET /api/`.
4. Add **Home Assistant** to a flow, select the connection and leave
   **Home Assistant origin** blank. Under **Entity ID**, type an ID like
   `light.kitchen_lights` or click **Look up Entity ID** and search by
   name or ID. The picker saves the ID, so a change of friendly name is safe.

**Optional permission:** `choices:entityId` lets the worker fetch
`GET /api/states` from the selected connection when an editor requests
choices. Home Assistant returns all visible states in one response. The
worker filters by friendly name and ID and returns only names and IDs to
the picker. The ID doubles as the label when a name is missing. Manual
entry and expressions work with this permission disabled.

## Read several entities

Import [smoke.json](smoke.json) from the matching release tag, bind the
connection and keep `{{ $json.entityId }}`. Supply one input per entity,
using IDs that exist on your system:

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
output to collect the original failed item and continue. Split workloads
above 1,024 inputs into smaller batches. Each request has a 30-second timeout.

## Troubleshooting

| Symptom | What to check |
|---|---|
| Connection refused, redirected or blocked | Use the final HTTPS origin. Check the worker's certificate trust, host and port grant and tenant network rule. A reverse proxy must forward the bearer header. |
| HTTP 401 or 403 | For 401, replace a revoked or incorrect token and test the connection. For 403, check user permissions and Home Assistant's IP bans before retrying. |
| No picker or no matching entity | Save the flow, choose the connection, use a fixed value and check `choices:entityId` approval. Narrow the search above 100 matches. The worker reads up to 2 MiB for this unpaged list; for larger installations enter the ID directly. |
| Invalid ID or entity not found | Check **Developer tools → States**. Use the full `domain.object_id`, including the dot, with lowercase letters, digits and underscores. Check that the input has an `entityId` when using the example. |
| HTTP 429 | Wait before retrying. Reduce the polling frequency and the number of inputs per run. |
| HTTP 5xx or timeout | Check Home Assistant and the reverse proxy. Test the connection again after recovery. |
| Response exceeds requested limit | A single state can contain large attributes. Expose a smaller template sensor in Home Assistant and read its ID instead. |
| Invalid state object | Check that the proxy returns Home Assistant JSON for the requested ID, including attributes and timestamps. |

## Upgrade from 0.1.1

Version 0.2.0 uses SDK 0.10.0 and adds the optional entity lookup. Install
and enable it separately, approve the host and credential type, then select
a compatible connection in the draft upgrade review. The previous `baseUrl`
still works if it matches the connection. If it differs, verify the intended
server before clearing the field. The operation, expressions, retry policy
and output shape are unchanged. Test downstream steps before publishing.
Keep the previous version, grants and connection for pinned runs and flows.
Restore the previous revision to roll back.

## Verification

Build the debug server and run `python3 crates/plugin-host/fixtures/mock_worker.py`
in the matching core checkout. With Docker running and a fresh output path,
run here:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
sh build.sh
wasm-tools component wit plugin.wasm
../../wormation/target/debug/wormation-server plugin pack \
  --manifest manifest.toml --component plugin.wasm --output target/ha.wormation-plugin
python3 -B parity.py --export-smoke target/local-smoke.json
```

The fixture checks the private address before routing to loopback TLS with
a temporary certificate. It binds a fixture account in an imported draft,
saves and reopens it, then verifies both sensors, downstream mappings,
batch errors, lookup projection, grant withdrawal, the 256 KiB boundary
and tenant isolation. No live instance is needed.

Local builds can differ from CI. Use `--bundle PATH` with the CI artifact
and `--export-smoke smoke.json` to refresh the example pins. Omit
`--export-smoke` to verify the checked-in example. Add `--previous PATH`
with the published [0.1.1 bundle](https://github.com/wormation/plugin-home-assistant/releases/tag/v0.1.1)
to compare results and test a reviewed draft upgrade and rollback.

Releases use the [Wormation release action](https://github.com/wormation/plugin-release-action) on version tags matching the package manifest.
