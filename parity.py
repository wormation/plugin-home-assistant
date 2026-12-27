"""Use real TLS on loopback after the worker checks the tenant's private IP policy."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import UUID, uuid4

AUTHORITY = "192.168.10.20:8123"
ORIGIN = "https://" + AUTHORITY
TOKEN = "fixture-ha-sentinel"
ITEM = {"entityId": "sensor.room_2"}
STATE = {"entity_id": ITEM["entityId"], "state": "20.1",
         "attributes": {"nested": [1, {"name": "Room"}], "unit_of_measurement": "°C"},
         "last_changed": "2026-01-02T03:04:05Z", "last_updated": "2026-01-02T03:04:06Z"}
SECOND = {"entityId": "sensor.temperature"}
UNAVAILABLE = dict(STATE, entity_id=SECOND["entityId"], state="unavailable",
                   attributes={"nested": [2, {"name": "Outside"}]},
                   last_reported="2026-01-02T03:04:07Z")
PREVIOUS_SHA = "8352f76104e8185d6cdc1c524096b5f5fb08b0797a630b52b095fd1da3e78d7d"


def smoke(kind, recipe):
    return {"format": 1, "variables": {}, "flows": [{
        "key": "4f566944-e720-44fa-8263-2dae0765d587", "name": "Home Assistant · entity state",
        "credentials": [{"type": recipe, "name": "Home Assistant smoke account"}],
        "settings": {"tags": ["node-smoke-test"]},
        "definition": {"edges": [{"from": "start", "to": "read"}], "nodes": [
            {"id": "start", "type": "trigger.start", "position": {"x": 0, "y": 0}, "config": {}},
            {"id": "read", "type": kind, "position": {"x": 270, "y": 0},
             "config": {"operation": "getState", "credential": "rustmation:credential:0",
                         "entityId": "{{ $json.entityId }}"}},
        ]},
    }]}


def save_and_reopen(call, flow):
    saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
    reopened = call("FlowService/GetFlow", id=flow["id"])["flow"]
    assert saved["draftVersion"] == reopened["draftVersion"] and saved["nodes"] == reopened["nodes"]
    return reopened


def bind_smoke(call, draft, kind, account):
    flow_id, = call("VersionService/ImportBundle", bundleJson=json.dumps(draft))["flowIds"]
    flow = call("FlowService/GetFlow", id=flow_id)["flow"]
    read = next(node for node in flow["nodes"] if node["id"] == "read")
    assert read["type"] == kind
    config = json.loads(read["configJson"])
    read["configJson"] = json.dumps(dict(config, credential=account))
    mapping = dict(keepOnlySet=True, assignments=[
        dict(name="state", value="{{ $json.state }}"),
        dict(name="nested", value="{{ $json.attributes.nested }}"),
        dict(name="source", value="{{ $('start').linked().entityId }}"),
    ])
    flow["nodes"].append(dict(id="inspect", type="core.set", configJson=json.dumps(mapping)))
    flow["edges"].append({"from": "read", "to": "inspect"})
    return save_and_reopen(call, flow)


def run_smoke(call, flow, calls):
    calls.clear()
    run = call("RunService/StartRun", flowId=flow["id"], draft=flow,
               inputJson=json.dumps([ITEM, SECOND]))["runId"]
    call("RunService/WatchRun", runId=run)
    state = call("RunService/GetRun", runId=run)["state"]["run"]
    assert state["status"] == "succeeded", state.get("error")
    assert calls == ["/api/states/sensor.room_2", "/api/states/sensor.temperature"]

    def output(node):
        data = call("RunService/GetNodeData", runId=run, nodeId=node, side="DATA_SIDE_OUTPUT")
        assert TOKEN not in json.dumps(data)
        return json.loads(data["itemsJson"])

    assert output("read") == [STATE, UNAVAILABLE]
    assert output("inspect") == [
        dict(state=row["state"], nested=row["attributes"]["nested"], source=row["entity_id"])
        for row in [STATE, UNAVAILABLE]]
    calls.clear()


def upgrade(call, pinned, kind, account, calls):
    flow = call("FlowService/GetFlow", id=pinned["id"])["flow"]
    assert flow["nodes"] == pinned["nodes"] and flow["draftVersion"] == pinned["draftVersion"]
    run_smoke(call, flow, calls)
    read = next(node for node in flow["nodes"] if node["id"] == "read")
    config = dict(json.loads(read["configJson"]), credential=account)
    selection = dict(nodeId="read", source=read["type"], target=kind, configJson=json.dumps(config))
    review = call("FlowService/ReviewPluginUpgrade", flow=flow, selection=[selection])
    assert review["diagnostics"][0]["status"] == "Ready", review["diagnostics"]
    patch, = review["patch"]
    assert patch["target"] == kind
    read.update(type=kind, configJson=patch["configJson"])
    updated = save_and_reopen(call, flow)
    run_smoke(call, updated, calls)
    restored = call("VersionService/RestoreVersion", flowId=flow["id"], version=pinned["draftVersion"],
                    expectedDraftVersion=updated["draftVersion"])["flow"]
    assert restored["nodes"] == pinned["nodes"] and not calls
    run_smoke(call, restored, calls)
    print("0.3.0 pin, reviewed upgrade and rollback passed")


def compare(api, args, tls):
    calls = []
    mode = "state"

    def respond(method, path, headers, raw):
        calls.append(path)
        assert method == "GET" and not raw and headers["x-fixture-origin"] == ORIGIN
        assert headers["Authorization"] == "Bearer " + TOKEN
        if path == "/api/":
            return 200, {"message": "API running."}
        if path == "/api/states":
            return 200, [dict(STATE, attributes={"friendly_name": "Room temperature"}), UNAVAILABLE]
        if path == "/api/history/period?filter_entity_id=sensor.temperature":
            return 200, []
        if path == "/api/history/period?filter_entity_id=sensor.room_2":
            return 200, [[dict(STATE, state="19"), STATE]]
        if path == "/api/states/sensor.temperature":
            return 200, dict(UNAVAILABLE, context={"id": "drop"})
        if path == "/api/states/sensor.missing":
            return 404, {"message": TOKEN}
        assert path == "/api/states/sensor.room_2"
        if mode == "redirect":
            return 307, {}, {"Location": "/api/states/sensor.temperature"}
        if mode in ("missing", "revoked", "limited", "down"):
            return {"missing": 404, "revoked": 401, "limited": 429, "down": 503}[mode], {"message": TOKEN}
        if mode == "wrong":
            return 200, dict(STATE, entity_id="sensor.other")
        if mode in ("boundary", "oversize"):
            body = json.dumps(STATE).encode()
            return 200, body.ljust(262144 + int(mode == "oversize"))
        return 200, dict(STATE, context={"id": "drop"}, last_reported=None)

    config = {"baseUrl": ORIGIN}
    fields = {"origin": ORIGIN, "token": TOKEN}
    native = "integration.homeAssistant"
    if args.migration:
        with api.tenant(respond, tls=tls) as call:
            old = call("CredentialService/CreateCredential", name="Native", type="httpBearer", fields=fields)["credential"]
            rows = api.native_resume(call, native, dict(config, credential=old["id"]), [ITEM])
            assert rows == [STATE] and len(calls) == 1
            calls.clear()
    with api.tenant(respond, tls=tls) as call:
        def install(bundle, marketplace=False):
            component = base64.b64decode(json.loads(bundle.read_bytes())["component"], validate=True)
            if bundle == Path("target/ha.wormation-plugin"):
                assert component == Path("plugin.wasm").read_bytes()
            digest = hashlib.sha256(component).hexdigest()
            plugin = api.install(call, bundle, "wormation/plugin-home-assistant" if marketplace else None)
            kind, = plugin["kinds"]
            assert kind == f"tenantpkg.home-assistant.homeassistant.state@{plugin['version']}:{digest}"
            request, = plugin["credentialRequests"]
            recipe = request["id"]
            if plugin["version"] in ("0.3.0", "1.0.0"):
                assert plugin["hostsFromCredentials"] and plugin["tenantHosts"]
                assert plugin.get("customIcon"), "Home Assistant package logo missing"
                call("PluginService/SetPluginActivation", package="home-assistant", version=plugin["version"],
                     enabled=True, hosts=[], approvedTypes=[recipe], installation=plugin["installation"],
                     acknowledgeUnsigned=True)
                call("CredentialService/CreateCredential", name="Standard HTTPS " + plugin["version"], type=recipe,
                     fields=dict(fields, origin="https://home.example.org"))
            activation = dict(package="home-assistant", version=plugin["version"], enabled=True,
                              hosts=[AUTHORITY], approvedTypes=[recipe],
                              installation=plugin["installation"], acknowledgeUnsigned=True)
            call("PluginService/SetPluginActivation", **activation)
            saved = call("CredentialService/CreateCredential", name="Plugin " + plugin["version"],
                         type=recipe, fields=fields)["credential"]
            assert TOKEN not in json.dumps(saved)
            return kind, recipe, activation, saved["id"]

        def network(account, allowed):
            calls.clear()
            job = UUID(call("CredentialService/TestCredential", id=account)["jobId"])
            def done():
                return call.sql(f"SELECT status FROM credential_jobs WHERE id='{job}'") in ("succeeded", "failed")
            api.cutover.ready(done)
            status = call.sql(f"SELECT status, error FROM credential_jobs WHERE id='{job}'")
            assert TOKEN not in status
            assert status.startswith("succeeded|" if allowed else "failed|"), status
            assert calls == (["/api/"] if allowed else [])
            result = api.run(call, kind, dict(config, credential=account), [ITEM])
            assert result.get("status") == ("succeeded" if allowed else "failed"), result.get("error")
            assert TOKEN not in json.dumps(result)
            assert calls == (["/api/", "/api/states/sensor.room_2"] if allowed else [])
            calls.clear()

        if args.previous:
            assert hashlib.sha256(args.previous.read_bytes()).hexdigest() == PREVIOUS_SHA
            previous, old_recipe, _, old_account = install(args.previous)
            old_draft = smoke(previous, old_recipe)
            old_draft["flows"][0]["key"] = str(uuid4())
            old_draft["flows"][0]["definition"]["nodes"][1]["config"]["baseUrl"] = ORIGIN
            pinned = bind_smoke(call, old_draft, previous, old_account)
        kind, recipe, activation, account = install(args.bundle, args.marketplace)
        network(account, False)
        owner = UUID(call.sql("SELECT DISTINCT tenant_id FROM plugin_versions"))
        call.sql(f"INSERT INTO tenant_network_allowlist(tenant_id,cidr,description,enabled) "
                 f"VALUES ('{owner}','192.168.10.20/32','TLS fixture',true)")
        network(account, True)
        print("First tenant: credential test and state read denied then allowed over TLS")
        if args.export_smoke or activation["version"] == "0.1.0":
            # The native replacement catalog still points at the previous reader.
            draft = smoke(kind, recipe)
            if activation["version"] == "0.1.0":
                draft["flows"][0]["definition"]["nodes"][1]["config"]["baseUrl"] = ORIGIN
        else:
            draft = json.loads(Path("smoke.json").read_text())
            assert draft == smoke(kind, recipe), "smoke.json must match the installed bundle"
        flow = bind_smoke(call, draft, kind, account)
        run_smoke(call, flow, calls)
        print("Saved and reopened smoke: two direct states, nested arrays and linked inputs passed")
        if activation["version"] in ("0.3.0", "1.0.0"):
            result = api.run(call, kind, dict(credential=account, operation="getHistory",
                             entityId="{{ $json.entityId }}"), [SECOND, ITEM])
            assert json.loads(result.get("itemsJson") or "[]") == [dict(STATE, state="19"), STATE], result.get("error")
            assert calls == ["/api/history/period?filter_entity_id=" + i["entityId"] for i in [SECOND, ITEM]]
            calls.clear()
            result = api.run(call, kind, dict(credential=account, operation="listStates"), [{}])
            assert len(json.loads(result.get("itemsJson") or "[]")) == 2 and calls == ["/api/states"], result.get("error")
            calls.clear()
        if args.previous:
            upgrade(call, pinned, kind, account, calls)
        accounts = [(kind, account)]
        if args.previous:
            accounts.insert(0, (previous, old_account))
        if activation["version"] not in ("0.1.0", "0.1.1"):
            operation = dict(kind=kind, operation="choices:entityId", approved=True)
            call("PluginService/SetPluginActivation", **activation, operations=[operation])
            def choices(search):
                calls.clear()
                result = call("PluginService/LookupPluginChoices", flowId=flow["id"], kind=kind,
                              field="entityId", credentialId=account, search=search)
                assert calls == ["/api/states"] and TOKEN not in json.dumps(result)
                return result["choices"]
            assert choices("Room temperature") == [dict(label="Room temperature", value=ITEM["entityId"],
                                                       detail=ITEM["entityId"])]
            assert choices("sensor.temperature")[0]["label"] == SECOND["entityId"]
            call("PluginService/SetPluginActivation", **activation, operations=[])
            run_smoke(call, flow, calls)
            for mode, expected in [("revoked", "Replace the long-lived"), ("limited", "polling frequency"),
                                   ("down", "reverse proxy")]:
                calls.clear()
                failure = api.run(call, kind, dict(credential=account), [ITEM])
                assert failure["status"] == "failed" and expected in failure["error"]
                assert TOKEN not in json.dumps(failure) and len(calls) == 1
            calls.clear()
        if args.migration:
            old = call("CredentialService/CreateCredential", name="Native", type="httpBearer", fields=fields)["credential"]
            accounts = [(native, old["id"]), (kind, account)]
            for base in ["http://" + AUTHORITY, "https://192.168.10.20"]:
                blocked = call("FlowService/CreateFlow", name="Unsupported endpoint")["flow"]
                start, = blocked["nodes"]
                blocked.update(nodes=[start, dict(id="step", type=native,
                    configJson=json.dumps(dict(baseUrl=base, credential=old["id"])))],
                    edges=[{"from": start["id"], "to": "step"}])
                saved = call("FlowService/SaveFlow", flow=blocked, expectedDraftVersion=blocked["draftVersion"])["flow"]
                preview = call("FlowService/ReviewPluginReplacement", flowId=saved["id"], nodeId="step",
                               draftVersion=saved["draftVersion"], credentialId=account)
                assert preview["blockers"] and not preview.get("review")
            api.migration(call, accounts, dict(config, entityId="{{ $json.entityId }}"), activation)
            assert not calls
        for mode, items, count, ok in [
            ("state", [ITEM], 1, True), ("unavailable", [ITEM, SECOND], 2, True),
            ("wrong", [ITEM], 1, False), ("missing", [ITEM], 1, False),
            ("revoked", [ITEM], 1, False), ("redirect", [ITEM], 1, False),
            ("invalid", [{"entityId": "light.a/b"}], 0, False),
            ("boundary", [ITEM], 1, True), ("oversize", [ITEM], 1, False),
            ("batch", [ITEM]*16, 16, True),
        ]:
            observed = []
            for node, credential in accounts:
                calls.clear()
                result = api.run(call, node, dict(config, credential=credential), items)
                assert TOKEN not in json.dumps(result)
                assert len(calls) == count and result.get("status") == ("succeeded" if ok else "failed"), (
                    mode, node, len(calls), result.get("error"))
                observed.append((list(calls), json.loads(result.get("itemsJson") or "[]")))
            if len(observed) == 2:
                assert observed[0] == observed[1], mode
            if ok:
                assert observed[-1][1] == [UNAVAILABLE if item == SECOND else STATE for item in items]
            print(mode, count, "GETs per implementation")
        mode = "state"
        items = [ITEM] * 15 + [{"entityId": "sensor.missing", "marker": 15}, SECOND]
        for collect in [False, True]:
            calls.clear()
            result = api.run(call, kind, dict(config, credential=account), items, collect=collect)
            assert TOKEN not in json.dumps(result)
            requested = items if collect else items[:16]
            assert calls == ["/api/states/" + item["entityId"] for item in requested]
            if collect:
                assert json.loads(result["itemsJson"]) == [STATE] * 15 + [UNAVAILABLE]
                assert result["failures"] == [{
                    "item": items[15], "error": "item 15: Home Assistant entity sensor.missing was not found"}]
            else:
                assert result["status"] == "failed" and "item 15:" in result["error"]
        print("Second window: stopped after 16 GETs or collected source 15 and continued through 17")
        calls.clear()
        def withdraw():
            call.sql(f"UPDATE tenant_network_allowlist SET enabled=false WHERE tenant_id='{owner}'")
        result = api.resume_snapshot(call, kind, dict(config, credential=account), [ITEM], before_resume=withdraw)
        assert result["status"] == "failed" and not calls and TOKEN not in json.dumps(result)
        network(account, False)
        call.sql(f"UPDATE tenant_network_allowlist SET enabled=true WHERE tenant_id='{owner}'")
        api.check_second_version(call, args.bundle, activation, flow["id"])
        other = call("TeamService/CreateTenant", name="Second", slug="second")["tenantId"]
        call("TeamService/SwitchTenant", tenantId=other)
        assert not call("PluginService/ListPlugins").get("plugins")
        second, _, _, second_account = install(args.bundle)
        assert second == kind and second_account != account
        network(second_account, False)
        print("Second tenant: same installation pin and authority, no network grant, zero GETs")
        if args.export_smoke:
            args.export_smoke.write_text(json.dumps(draft, indent=2, ensure_ascii=False) + "\n")
        print(kind, recipe, "sha256:", hashlib.sha256(args.bundle.read_bytes()).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wormation", type=Path, default=Path("../../wormation"))
    parser.add_argument("--bundle", type=Path, default=Path("target/ha.wormation-plugin"))
    parser.add_argument("--previous", type=Path, help="published 0.3.0 bundle for draft upgrade and rollback")
    parser.add_argument("--export-smoke", type=Path)
    parser.add_argument("--migration", action="store_true")
    parser.add_argument("--marketplace", action="store_true")
    args = parser.parse_args()
    sys.path.insert(0, str(args.wormation.resolve() / "crates/plugin-host/fixtures"))
    import integration
    with tempfile.TemporaryDirectory() as tmp:
        cert, key = Path(tmp) / "cert.pem", Path(tmp) / "key.pem"
        subprocess.run(["openssl", "req", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", "1",
                        "-subj", "/CN=fixture", "-addext", "subjectAltName=IP:127.0.0.1",
                        "-addext", "basicConstraints=CA:FALSE", "-out", cert, "-keyout", key],
                       check=True, capture_output=True)
        compare(integration, args, (cert, key))
