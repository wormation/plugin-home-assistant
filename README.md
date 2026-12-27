<p align="center">
  <img src="home-assistant.svg" width="96" height="96" alt="Home Assistant">
</p>

# Home Assistant for Wormation

Use **Home Assistant** to check a temperature sensor, review its history,
list calendars or monitor the server. The `homeassistant.state` node offers
11 read-only [REST operations](https://contributors.home-assistant.io/core/internals/rest-api/).
It cannot control devices, call actions or change states.

## Get started

1. Use Wormation 0.62.0 or newer with plugin protocol 0.3 enabled on the
   server and workers. Verify the `.wormation-plugin` file's SHA-256 against
   the GitHub release digest before installation.
2. Under **Plugins → Manage capabilities**, enable the release and approve
   the **Home Assistant** credential type. Standard HTTPS uses the host in
   the credential. For a non-default port, also approve the exact host and
   port, e.g. `home.example.org:8123`, before creating the credential. For a private
   address, ask the installation administrator to allow the address for this
   tenant under **Admin settings → Network access**. The worker must trust
   the HTTPS certificate.
3. In Home Assistant, use a dedicated user with the minimum permissions
   needed. A long-lived token inherits that user's rights. Create one under
   **Profile → Security → Long-lived access tokens**.
4. As a Wormation administrator, add **Home Assistant** to a flow and click
   **+ (Create credential)** beside the connection selector. Enter a name,
   your HTTPS origin (e.g. `https://home.example.org`, without `/api`) and
   the token without `Bearer`. Choose **Test connection** (`GET /api/`),
   then **Save credential**. The node selects the new connection.
5. Leave the node's separate **Home Assistant origin** blank. For **Get
   Entity State**, type an ID like
   `light.kitchen_lights` or click **Look up Entity ID** and search by
   name or ID. The picker saves the ID, so a change of friendly name is safe.

**Optional permission:** `choices:entityId` lets the worker fetch
`GET /api/states` from the selected connection when an editor requests
choices. Home Assistant returns all visible states in one response. The
worker filters by friendly name and ID and returns only names and IDs to
the picker. The ID doubles as the label when a name is missing. Manual
entry and expressions work with this permission disabled.

## Operations

Each input makes one GET. Lists emit one item per record in server order;
an empty list emits no items. Use a single input for server-wide reads.
The entity picker appears for state, history and logbook reads.

| Operation | Path under `/api/` | Output |
|---|---|---|
| Get Entity State (default) | `states/{id}` | Current state, attributes and timestamps |
| List Entity States | `states` | One state per visible entity |
| Get Entity History | `history/period?filter_entity_id={id}` | One state per significant change over the last 24 hours, including the initial state when available |
| Get Entity Logbook | `logbook?entity={id}` | Entries since local midnight |
| List Calendars | `calendars` | Calendar names and entity IDs |
| List Actions by Domain | `services` | Each domain with its nested `services` definitions |
| List Event Listeners | `events` | Event types and listener counts |
| List Loaded Components | `components` | Component names in `value` |
| Get Configuration Summary | `config` | Version, state, time zone, units, currency and language when available; omits coordinates, paths and URLs |
| Get Core State | `core/state` | Core and recorder status |
| Get API Status | `/api/` (full path) | API status message |

History, logbook and calendars require the corresponding integrations.
History and logbook use the server's default periods. These endpoints
offer no paging. Except for **Get Entity State**, use at most eight inputs
per run. Each reply and its serialized output are limited to 2 MiB each,
with at most 10,000 output items per input. The worker may impose lower
limits. The optional lookup grant controls the editor picker; **List
Entity States** is a workflow read using the connection's permissions.
Consider which state attributes and logbook entries may appear in run data.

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
| Missing **+** beside the connection | Use an administrator account. Check the installed node version and credential type approval. Reopen the editor after changing grants. |
| Cannot save an origin on port 8123 | Approve `host:8123` under Plugins. Use a trusted HTTPS endpoint or put an HTTPS reverse proxy in front of a plain HTTP installation. |
| HTTP 404 on an operation | Check your Home Assistant version and the required integration. For a single state, check the entity ID. |
| Connection refused, redirected or blocked | Use the final HTTPS origin. Check the worker's certificate trust, host and port grant and tenant network rule. A reverse proxy must forward the bearer header. |
| HTTP 401 or 403 | For 401, replace a revoked or incorrect token and test the connection. For 403, check user permissions and Home Assistant's IP bans before retrying. |
| No picker or no matching entity | Save the flow, choose the connection, use a fixed value and check `choices:entityId` approval. Narrow the search above 100 matches. The worker reads up to 2 MiB for this unpaged list; for larger installations enter the ID directly. |
| Invalid ID or entity not found | Check **Developer tools → States**. Use the full `domain.object_id`, including the dot, with lowercase letters, digits and underscores. Check that the input has an `entityId` when using the example. |
| HTTP 429 | Wait before retrying. Reduce the polling frequency and the number of inputs per run. |
| HTTP 5xx or timeout | Check Home Assistant and the reverse proxy. Test the connection again after recovery. |
| Response too large | Try one entity instead of all states. For large attributes, expose a smaller template sensor in Home Assistant and read its ID instead. |
| Invalid state object | Check that the proxy returns Home Assistant JSON for the requested ID, including attributes and timestamps. |

## Upgrade to 1.0.0

Version 1.0.0 keeps all eleven operations and the credential settings from
0.3.0. If upgrading from 0.1.1 or 0.2.0, review the change to standard HTTPS
origins supplied by credentials. Enable 1.0.0 and approve the credential type,
any custom port and the optional lookup for this version, then select
a compatible connection in the draft upgrade review. The previous `baseUrl`
still works if it matches the connection. If it differs, verify the intended
server before clearing the field. The default operation, expressions, retry policy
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
with the published [0.3.0 bundle](https://github.com/wormation/plugin-home-assistant/releases/tag/v0.3.0)
to compare results and test a reviewed draft upgrade and rollback.

Releases use the [Wormation release action](https://github.com/wormation/plugin-release-action) on version tags matching the package manifest.

## Attribution

The Home Assistant name and [logomark](https://github.com/OpenHomeFoundation/brand-assets/blob/5fa4cf7f50cc34966531d6b8eb60f3619eb60314/home-assistant/logo/screen/logomark/HA-logomark-color.svg)
are trademarks of the Open Home Foundation. This independent Wormation
integration uses the mark to identify the service. See the
[brand guidelines](https://contributors.home-assistant.io/brand/name-and-logo/)
for usage and commercial permission requirements.
