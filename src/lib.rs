use host::{HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use wormation_plugin_sdk::guest_v3::{self as api, *};

const KIND: &str = "homeassistant.state";
const FORM: &str = include_str!("form.json");
const MAX_STATE_BYTES: u32 = 256 * 1024;
const MAX_REPLY: u32 = 2 * 1024 * 1024;
const MAX_ROWS: usize = 10_000;
const INVALID: &str = "enter a Home Assistant entity ID in domain.object_id form";
const BAD_REPLY: &str = "Home Assistant returned an invalid state object";
struct HomeAssistant;

impl api::exports::wormation::node::node::Guest for HomeAssistant {
    fn descriptors() -> Vec<Descriptor> {
        vec![Descriptor {
            kind: KIND.into(),
            display_name: "Home Assistant".into(),
            category: "Integrations".into(),
            description: "Read states, history, logbook entries, calendars, available actions and system information.".into(),
            icon: "plugin:home-assistant".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            automatic_retry: true,
            requires: vec![Capability::Batch, Capability::Http, Capability::Expressions],
            config_schema: FORM.into(),
        }]
    }
    fn output_ports(_: String, _: String) -> Vec<String> {
        vec!["main".into()]
    }
    fn execute(kind: String, ctx: Context) -> Result<NodeResult, NodeError> {
        if kind != KIND || ctx.resumed {
            return Err(NodeError::Config(
                "Expected a fresh Home Assistant invocation".into(),
            ));
        }
        let batch = ctx
            .batch
            .ok_or_else(|| NodeError::Config("Expected a batch window".into()))?;
        let config: Value = serde_json::from_str(&ctx.config)
            .map_err(|_| NodeError::Config("Invalid configuration".into()))?;
        let base = origin(&config).map_err(NodeError::Config)?;
        let op = operation(&config).map_err(NodeError::Config)?;
        // Bound list expansion across all windows, including empty results.
        if op != Operation::GetState && batch.total > 8 {
            return Err(NodeError::Config(
                "Split this Home Assistant read into runs of at most 8 inputs.".into(),
            ));
        }
        let mut rows = Vec::new();
        for port in ctx.inputs.iter().filter(|p| p.port == "main") {
            let items: Vec<serde::de::IgnoredAny> = serde_json::from_str(&port.items)
                .map_err(|_| NodeError::Config("Invalid input".into()))?;
            for index in 0..items.len() {
                let source = Source {
                    port: "main".into(),
                    index: batch.offset + index as u32,
                };
                let result = request(
                    base,
                    op,
                    || host::render("entityId", &source),
                    |req| host::http_fetch(&req),
                );
                match result {
                    Ok(items) => rows.extend(items.into_iter().map(|item| {
                        Outcome::Item(OutputItem {
                            port: "main".into(),
                            item,
                            origin: Some(source.clone()),
                        })
                    })),
                    Err(message) => {
                        rows.push(Outcome::Failure(ItemError {
                            origin: source,
                            message,
                        }));
                        if !ctx.collect_item_errors {
                            break;
                        }
                    }
                }
            }
        }
        Ok(NodeResult::Output(rows))
    }
}
api::export_v3!(HomeAssistant with_types_in api);

#[derive(Debug, Copy, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Operation {
    GetState,
    ListStates,
    GetHistory,
    GetLogbook,
    ListCalendars,
    ListActions,
    ListEvents,
    ListComponents,
    GetConfig,
    GetCoreState,
    GetStatus,
}

fn operation(config: &Value) -> Result<Operation, String> {
    match config.get("operation") {
        None => Ok(Operation::GetState),
        Some(value) => {
            Operation::deserialize(value).map_err(|_| "Select a Home Assistant operation".into())
        }
    }
}

fn origin(config: &Value) -> Result<&str, String> {
    let base = config["credential"]["origin"].as_str().unwrap_or_default();
    if !base.strip_prefix("https://").is_some_and(|s| {
        !s.is_empty() && !s.contains(['/', '@', '?', '#', '\\']) && !s.contains(char::is_whitespace)
    }) {
        return Err(
            "Use the approved HTTPS origin and port from your Home Assistant credential".into(),
        );
    }
    if let Some(value) = config.get("baseUrl") {
        let saved = value
            .as_str()
            .ok_or("Expected a Home Assistant origin")?
            .trim();
        if !saved.is_empty() && saved.trim_end_matches('/') != base {
            return Err("Home Assistant origin differs from the connection. Check the server and port or clear the origin field.".into());
        }
    }
    Ok(base)
}

#[derive(Serialize, Deserialize)]
struct State {
    entity_id: String,
    state: String,
    attributes: Map<String, Value>,
    last_changed: String,
    last_updated: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_reported: Option<String>,
}

fn valid_id(id: &str) -> bool {
    let segment = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    };
    id.len() <= 255
        && id
            .split_once('.')
            .is_some_and(|(a, b)| segment(a) && segment(b))
}

fn request(
    base: &str,
    op: Operation,
    render: impl FnOnce() -> Result<String, String>,
    send: impl FnOnce(HttpRequest) -> Result<HttpResponse, String>,
) -> Result<Vec<String>, String> {
    use Operation::*;
    let entity = match op {
        GetState | GetHistory | GetLogbook => {
            let value = serde_json::from_str::<String>(&render()?).map_err(|_| INVALID)?;
            let id = value.trim();
            if !valid_id(id) {
                return Err(INVALID.into());
            }
            id.to_owned()
        }
        _ => String::new(),
    };
    let path = match op {
        GetState => format!("states/{entity}"),
        GetHistory => format!("history/period?filter_entity_id={entity}"),
        GetLogbook => format!("logbook?entity={entity}"),
        ListStates => "states".into(),
        ListCalendars => "calendars".into(),
        ListActions => "services".into(),
        ListEvents => "events".into(),
        ListComponents => "components".into(),
        GetConfig => "config".into(),
        GetCoreState => "core/state".into(),
        GetStatus => String::new(),
    };
    let limit = if op == GetState {
        MAX_STATE_BYTES
    } else {
        MAX_REPLY
    };
    let reply = send(HttpRequest {
        method: "GET".into(),
        url: format!("{base}/api/{path}"),
        headers: vec![],
        body: None,
        timeout_ms: 30000,
        max_response_bytes: limit,
    })?;
    match reply.status {
        200..=299 => {}
        401 => return Err("Home Assistant rejected the token (HTTP 401). Replace the long-lived access token and test the connection.".into()),
        403 => return Err("Home Assistant denied access (HTTP 403). Check the user's permissions and any IP ban.".into()),
        404 if op == GetState => return Err(format!("Home Assistant entity {entity} was not found")),
        404 => return Err("Home Assistant endpoint not found (HTTP 404). Check the server version and enabled integrations.".into()),
        429 => return Err("Home Assistant rate limit reached (HTTP 429). Wait before retrying and reduce the polling frequency.".into()),
        500..=599 => return Err(format!("Home Assistant is unavailable (HTTP {}). Check the server and reverse proxy, then retry.", reply.status)),
        300..=399 => {
            return Err("Home Assistant redirected the request; use its final origin".into());
        }
        status => return Err(format!("Home Assistant returned HTTP {status}")),
    }
    if reply.body.len() > limit as usize {
        return Err("Home Assistant response exceeds the requested limit".into());
    }
    if op == GetState {
        let state: State = serde_json::from_slice(&reply.body).map_err(|_| BAD_REPLY)?;
        if state.entity_id != entity {
            return Err(BAD_REPLY.into());
        }
        return Ok(vec![serde_json::to_string(&state).map_err(|_| BAD_REPLY)?]);
    }
    records(op, &entity, &reply.body)
}

fn records(op: Operation, entity: &str, body: &[u8]) -> Result<Vec<String>, String> {
    use Operation::*;
    const INVALID_REPLY: &str =
        "Unexpected Home Assistant response. Check the server version and enabled integrations.";
    let data: Value = serde_json::from_slice(body).map_err(|_| INVALID_REPLY)?;
    let items = match (op, data) {
        (GetConfig, Value::Object(mut obj)) if obj.get("version").is_some_and(Value::is_string) => {
            // Avoid copying home coordinates, local paths and URLs into run data.
            obj.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "version" | "state" | "time_zone" | "unit_system" | "currency" | "language"
                )
            });
            vec![Value::Object(obj)]
        }
        (GetCoreState, v) if v["state"].is_string() => vec![v],
        (GetStatus, v) if v["message"].is_string() => vec![v],
        (GetHistory, Value::Array(mut groups)) if groups.len() <= 1 => match groups.pop() {
            None => vec![],
            Some(Value::Array(states)) => states,
            _ => return Err(INVALID_REPLY.into()),
        },
        (
            ListStates | ListCalendars | ListActions | ListEvents | ListComponents | GetLogbook,
            Value::Array(items),
        ) => items,
        _ => return Err(INVALID_REPLY.into()),
    };
    let mut output = Vec::new();
    let mut bytes = 2;
    for item in items {
        let row = match op {
            ListStates | GetHistory => {
                let state: State = serde_json::from_value(item).map_err(|_| BAD_REPLY)?;
                if op == GetHistory && state.entity_id != entity {
                    return Err(BAD_REPLY.into());
                }
                serde_json::to_string(&state).map_err(|_| BAD_REPLY)?
            }
            ListComponents if item.is_string() => json!({"value":item}).to_string(),
            ListCalendars if item["entity_id"].is_string() => item.to_string(),
            ListActions if item["domain"].is_string() && item["services"].is_object() => {
                item.to_string()
            }
            ListEvents if item["event"].is_string() && item["listener_count"].is_u64() => {
                item.to_string()
            }
            GetLogbook if item.is_object() => item.to_string(),
            GetConfig | GetCoreState | GetStatus => item.to_string(),
            _ => return Err(INVALID_REPLY.into()),
        };
        bytes += row.len() + usize::from(!output.is_empty());
        if output.len() >= MAX_ROWS || bytes > MAX_REPLY as usize {
            return Err(
                "Home Assistant result exceeds 10,000 rows or 2 MiB. Use a narrower read.".into(),
            );
        }
        output.push(row);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const BASE: &str = "https://ha.example.org:8123";
    #[test]
    fn form_operations_use_fixed_get_routes_and_project_results() {
        let state = json!({"entity_id":"light.one","state":"off","attributes":{},"last_changed":"a","last_updated":"b","context":{"id":"drop"}});
        let cases = [
            ("getState", "states/light.one", state.clone()),
            ("listStates", "states", json!([state, state])),
            (
                "getHistory",
                "history/period?filter_entity_id=light.one",
                json!([[state, state]]),
            ),
            (
                "getLogbook",
                "logbook?entity=light.one",
                json!([{"name":"Light"}]),
            ),
            (
                "listCalendars",
                "calendars",
                json!([{"entity_id":"calendar.home"}]),
            ),
            (
                "listActions",
                "services",
                json!([{"domain":"light","services":{"turn_on":{}}}]),
            ),
            (
                "listEvents",
                "events",
                json!([{"event":"test","listener_count":2}]),
            ),
            ("listComponents", "components", json!(["demo", "api"])),
            (
                "getConfig",
                "config",
                json!({"version":"1","latitude":42,"config_dir":"private"}),
            ),
            ("getCoreState", "core/state", json!({"state":"RUNNING"})),
            ("getStatus", "", json!({"message":"API running."})),
        ];
        let form: Value = serde_json::from_str(FORM).unwrap();
        let fields = &form["fields"];
        assert_eq!(operation(&json!({})).unwrap(), Operation::GetState);
        assert_eq!(fields[0]["options"].as_array().unwrap().len(), cases.len());
        for (i, (name, path, body)) in cases.into_iter().enumerate() {
            assert_eq!(fields[0]["options"][i]["value"], name);
            let op = operation(&json!({"operation":name})).unwrap();
            let mut rendered = false;
            let out = request(
                BASE,
                op,
                || {
                    rendered = true;
                    Ok(json!(" light.one ").to_string())
                },
                |req| {
                    assert_eq!(req.url, format!("{BASE}/api/{path}"));
                    assert_eq!(req.method, "GET");
                    assert!(req.body.is_none() && req.headers.is_empty());
                    assert_eq!(
                        req.max_response_bytes,
                        if i == 0 { MAX_STATE_BYTES } else { MAX_REPLY }
                    );
                    Ok(HttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&body).unwrap(),
                        headers: vec![],
                    })
                },
            )
            .unwrap();
            assert_eq!(
                rendered,
                fields[2]["showIf"]["operation"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(name))
            );
            assert_eq!(
                out.len(),
                if matches!(name, "listStates" | "getHistory" | "listComponents") {
                    2
                } else {
                    1
                }
            );
            assert!(out.iter().all(|row| !row.contains("context")));
            let first: Value = serde_json::from_str(&out[0]).unwrap();
            match name {
                "getConfig" => assert_eq!(first, json!({"version":"1"})),
                "listComponents" => assert_eq!(first, json!({"value":"demo"})),
                "listActions" => assert_eq!(first, body[0]),
                "getHistory" | "listStates" | "getState" => {
                    assert_eq!(first["entity_id"], "light.one")
                }
                _ => assert_eq!(
                    first,
                    if body.is_array() {
                        body[0].clone()
                    } else {
                        body
                    }
                ),
            }
        }
    }

    #[test]
    fn lists_are_atomic_bounded_and_can_be_empty() {
        use Operation::*;
        assert!(records(GetHistory, "sun.sun", b"[]").unwrap().is_empty());
        assert!(records(GetLogbook, "sun.sun", b"[]").unwrap().is_empty());
        assert!(records(GetHistory,"sun.sun",br#"[[{"entity_id":"sun.other","state":"on","attributes":{},"last_updated":"a","last_changed":"a"}]]"#).is_err());
        assert!(records(GetConfig, "", b"{}").is_err());
        assert!(
            records(
                ListEvents,
                "",
                br#"[{"event":"foo","listener_count":1},{}]"#
            )
            .is_err()
        );
        assert!(
            records(
                ListComponents,
                "",
                &serde_json::to_vec(&vec!["demo"; MAX_ROWS]).unwrap()
            )
            .is_ok()
        );
        assert!(
            records(
                ListComponents,
                "",
                &serde_json::to_vec(&vec!["demo"; MAX_ROWS + 1]).unwrap()
            )
            .is_err()
        );
        assert!(
            records(
                ListComponents,
                "",
                &serde_json::to_vec(&["x".repeat(MAX_REPLY as usize - 5)]).unwrap()
            )
            .is_err()
        );
    }
    #[test]
    fn entity_picker_keeps_manual_and_mapped_input() {
        let form: Value = serde_json::from_str(FORM).unwrap();
        wormation_plugin_sdk::forms::schema(form.clone()).unwrap();
        assert_eq!(
            form["lookups"],
            json!({"entityId":{
                "path":"/api/states","items":"","value":"/entity_id",
                "label":["/attributes/friendly_name","/entity_id"],"detail":"/entity_id"
            }})
        );
        let field = &form["fields"][2];
        assert_eq!(field["name"], "entityId");
        assert_eq!(field["type"], "string");
        assert_eq!(field["expression"], true);
        assert_eq!(field["default"], "{{ $json.entityId }}");
        for field in form["fields"].as_array().unwrap() {
            assert!(!field["description"].as_str().unwrap().is_empty());
        }
    }

    #[test]
    fn exact_origin_only() {
        let connection = json!({"credential":{"origin":BASE}});
        assert_eq!(origin(&connection).unwrap(), BASE);
        assert!(origin(&json!({"baseUrl":BASE})).is_err());
        assert!(operation(&json!({"operation":"setState","credential":{"origin":BASE}})).is_err());
        for saved in ["", "  ", BASE, &format!("{BASE}/")] {
            assert_eq!(
                origin(&json!({"baseUrl":saved,"credential":{"origin":BASE}})).unwrap(),
                BASE
            );
        }
        for invalid in [json!(false), Value::Null, json!("/")] {
            assert!(origin(&json!({"baseUrl":invalid,"credential":{"origin":BASE}})).is_err());
        }
        for invalid in [
            "http://ha.example.org",
            "https://",
            "https://ha.example.org/api",
            "https://user@ha.example.org",
            "https://ha.example.org?token",
        ] {
            assert!(origin(&json!({"credential":{"origin":invalid}})).is_err());
        }
        for base in [
            "http://ha.example.org:8123",
            "https://ha.example.org",
            "https://ha.example.org:8123/api",
        ] {
            assert!(origin(&json!({"baseUrl":base,"credential":{"origin":BASE}})).is_err());
        }
    }
    #[test]
    fn invalid_ids_never_send() {
        for id in [
            "",
            ".a",
            "a.",
            "a.b.c",
            "a.B",
            "a./b",
            "a.%2e",
            &format!("a.{}", "a".repeat(254)),
        ] {
            for op in [
                Operation::GetState,
                Operation::GetHistory,
                Operation::GetLogbook,
            ] {
                assert_eq!(
                    request(BASE, op, || Ok(json!(id).to_string()), |_| panic!()).unwrap_err(),
                    INVALID
                );
            }
        }
    }
    fn read(id: &str, status: u16, body: Value) -> Result<Value, String> {
        let output = request(
            BASE,
            Operation::GetState,
            || Ok(json!(id).to_string()),
            |req| {
                assert_eq!(req.method, "GET");
                assert_eq!(req.url, format!("{BASE}/api/states/{id}"));
                assert_eq!(req.max_response_bytes, 262144);
                assert!(req.headers.is_empty() && req.body.is_none());
                Ok(HttpResponse {
                    status,
                    headers: vec![("x-test".into(), "omit".into())],
                    body: serde_json::to_vec(&body).unwrap(),
                })
            },
        )?;
        assert_eq!(output.len(), 1);
        Ok(serde_json::from_str(&output[0]).unwrap())
    }

    #[test]
    fn direct_state_items_preserve_nested_attributes_and_optional_timestamp() {
        for (id, value, reported) in [
            ("sensor.room_2", "20.1", None),
            (
                "sensor.temperature",
                "unavailable",
                Some("2026-01-02T03:04:07Z"),
            ),
        ] {
            let mut expected = json!({
                "entity_id": id, "state": value,
                "attributes": {"nested": [1, {"values": [true, null, true]}]},
                "last_changed": "2026-01-02T03:04:05Z", "last_updated": "2026-01-02T03:04:06Z"
            });
            let mut reply = expected.clone();
            reply["context"] = json!({"id": "drop"});
            reply["last_reported"] = json!(reported);
            if let Some(timestamp) = reported {
                expected["last_reported"] = json!(timestamp);
            }
            assert_eq!(read(id, 200, reply).unwrap(), expected);
        }
    }

    #[test]
    fn reject_mismatched_entity_and_malformed_replies() {
        for body in [
            json!({"entity_id":"sensor.other","state":"on","attributes":{},
                   "last_changed":"a","last_updated":"b"}),
            json!({"entity_id":"sensor.room_2","state":"on","attributes":[],
                   "last_changed":"a","last_updated":"b"}),
            json!([]),
            Value::Null,
        ] {
            assert_eq!(read("sensor.room_2", 200, body).unwrap_err(), BAD_REPLY);
        }
    }

    #[test]
    fn reject_redirects_and_http_errors_without_exposing_response_body() {
        for (status, message) in [
            (
                307,
                "Home Assistant redirected the request; use its final origin",
            ),
            (404, "Home Assistant entity sensor.room_2 was not found"),
            (401, "Replace the long-lived access token"),
            (403, "Check the user's permissions"),
            (429, "reduce the polling frequency"),
            (500, "Check the server and reverse proxy"),
            (503, "Check the server and reverse proxy"),
            (418, "Home Assistant returned HTTP 418"),
        ] {
            let error = read("sensor.room_2", status, json!({"message": "secret"})).unwrap_err();
            assert!(error.contains(message));
            assert!(!error.contains("secret"));
            if status != 307 && status != 404 {
                assert!(error.contains(&format!("HTTP {status}")));
            }
        }
    }
}
