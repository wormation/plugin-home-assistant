use host::{HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use wormation_plugin_sdk::guest_v3::{self as api, *};

const KIND: &str = "homeassistant.state";
const INVALID: &str = "enter a Home Assistant entity ID in domain.object_id form";
const BAD_REPLY: &str = "Home Assistant returned an invalid state object";
struct HomeAssistant;

impl api::exports::wormation::node::node::Guest for HomeAssistant {
    fn descriptors() -> Vec<Descriptor> {
        vec![Descriptor{kind:KIND.into(),display_name:"Home Assistant".into(),category:"Integrations".into(),
            description:"Read a Home Assistant entity's state, attributes, and timestamps.".into(),
            icon:"house-plug".into(),inputs:vec!["main".into()],outputs:vec!["main".into()],
            dynamic_outputs:false,automatic_retry:true,requires:vec![Capability::Batch,Capability::Http,Capability::Expressions],
            config_schema:json!({"fields":[
                {"name":"operation","label":"Operation","type":"select","options":[{"value":"getState","label":"Get Entity State"}],"default":"getState","runtimeExpression":false},
                {"name":"baseUrl","label":"Home Assistant origin","type":"string","required":true,"runtimeExpression":false},
                {"name":"entityId","label":"Entity ID","type":"string","required":true,"expression":true,"default":"{{ $json.entityId }}"}
            ]}).to_string()}]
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
    let base = config["baseUrl"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/');
    if config["credential"]["origin"].as_str() != Some(base)
        || !base
            .strip_prefix("https://")
            .is_some_and(|s| !s.is_empty() && !s.contains(['/', '@', '?', '#', '\\']))
    {
        return Err(
            "Use the approved HTTPS origin and port from your Home Assistant credential".into(),
        );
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
        max_response_bytes: 256 * 1024,
    })?;
    match reply.status {
        200..=299 => {}
        404 => return Err(format!("Home Assistant entity {id} was not found")),
        300..=399 => {
            return Err("Home Assistant redirected the request; use its final origin".into());
        }
        status => return Err(format!("Home Assistant returned HTTP {status}")),
    }
    let state: State = serde_json::from_slice(&reply.body).map_err(|_| BAD_REPLY)?;
    if state.entity_id != id {
        return Err(BAD_REPLY.into());
    }
    Ok(json!(state).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: &str = "https://ha.example.org:8123";
    #[test]
    fn exact_origin_only() {
        for base in [
            "http://ha.example.org:8123",
            "https://ha.example.org",
            "https://ha.example.org:8123/api",
        ] {
            assert!(origin(&json!({"baseUrl":base,"credential":{"origin":BASE}})).is_err());
        }
        assert_eq!(
            origin(&json!({"baseUrl":BASE,"credential":{"origin":BASE}})).unwrap(),
            BASE
        );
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
            (401, "Home Assistant returned HTTP 401"),
        ] {
            let result = read("sensor.room_2", status, json!({"message": "secret"}));
            assert_eq!(result.unwrap_err(), message);
        }
    }
}
