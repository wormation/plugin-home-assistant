use host::{HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wormation_plugin_sdk::guest_v3::{self as api, *};

const KIND: &str = "homeassistant.state";
const FORM: &str = include_str!("form.json");
const MAX_STATE_BYTES: u32 = 256 * 1024;
const INVALID: &str = "enter a Home Assistant entity ID in domain.object_id form";
const BAD_REPLY: &str = "Home Assistant returned an invalid state object";
struct HomeAssistant;

impl api::exports::wormation::node::node::Guest for HomeAssistant {
    fn descriptors() -> Vec<Descriptor> {
        vec![Descriptor {
            kind: KIND.into(),
            display_name: "Home Assistant".into(),
            category: "Integrations".into(),
            description: "Read a Home Assistant entity's state, attributes, and timestamps.".into(),
            icon: "house-plug".into(),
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
        let mut rows = Vec::new();
        for port in ctx.inputs.iter().filter(|p| p.port == "main") {
            let items: Vec<serde::de::IgnoredAny> = serde_json::from_str(&port.items)
                .map_err(|_| NodeError::Config("Invalid input".into()))?;
            for index in 0..items.len() {
                let source = Source {
                    port: "main".into(),
                    index: batch.offset + index as u32,
                };
                let result = host::render("entityId", &source)
                    .and_then(|s| serde_json::from_str::<String>(&s).map_err(|_| INVALID.into()))
                    .and_then(|id| state(base, id.trim(), |req| host::http_fetch(&req)));
                match result {
                    Ok(item) => rows.push(Outcome::Item(OutputItem {
                        port: "main".into(),
                        item,
                        origin: Some(source),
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

fn origin(config: &Value) -> Result<&str, String> {
    if config.get("operation").is_some_and(|v| v != "getState") {
        return Err("select Get Entity State".into());
    }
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

fn state(
    base: &str,
    id: &str,
    send: impl FnOnce(HttpRequest) -> Result<HttpResponse, String>,
) -> Result<String, String> {
    let segment = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    };
    if id.len() > 255
        || !id
            .split_once('.')
            .is_some_and(|(a, b)| segment(a) && segment(b))
    {
        return Err(INVALID.into());
    }
    let reply = send(HttpRequest {
        method: "GET".into(),
        url: format!("{base}/api/states/{id}"),
        headers: vec![],
        body: None,
        timeout_ms: 30000,
        max_response_bytes: MAX_STATE_BYTES,
    })?;
    match reply.status {
        200..=299 => {}
        401 => return Err("Home Assistant rejected the token (HTTP 401). Replace the long-lived access token and test the connection.".into()),
        403 => return Err("Home Assistant denied access (HTTP 403). Check the user's permissions and any IP ban.".into()),
        404 => return Err(format!("Home Assistant entity {id} was not found")),
        429 => return Err("Home Assistant rate limit reached (HTTP 429). Wait before retrying and reduce the polling frequency.".into()),
        500..=599 => return Err(format!("Home Assistant is unavailable (HTTP {}). Check the server and reverse proxy, then retry.", reply.status)),
        300..=399 => {
            return Err("Home Assistant redirected the request; use its final origin".into());
        }
        status => return Err(format!("Home Assistant returned HTTP {status}")),
    }
    let state: State = serde_json::from_slice(&reply.body).map_err(|_| BAD_REPLY)?;
    if state.entity_id != id {
        return Err(BAD_REPLY.into());
    }
    serde_json::to_string(&state).map_err(|_| BAD_REPLY.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const BASE: &str = "https://ha.example.org:8123";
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
        assert!(origin(&json!({"operation":"setState","credential":{"origin":BASE}})).is_err());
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
            assert_eq!(state(BASE, id, |_| panic!()).unwrap_err(), INVALID);
        }
    }
    fn read(id: &str, status: u16, body: Value) -> Result<Value, String> {
        let output = state(BASE, id, |req| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.url, format!("{BASE}/api/states/{id}"));
            assert_eq!(req.max_response_bytes, 262144);
            assert!(req.headers.is_empty() && req.body.is_none());
            Ok(HttpResponse {
                status,
                headers: vec![("x-test".into(), "omit".into())],
                body: serde_json::to_vec(&body).unwrap(),
            })
        })?;
        Ok(serde_json::from_str(&output).unwrap())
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
