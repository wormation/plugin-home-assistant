"""Use real TLS on loopback after the worker checks the tenant's private IP policy."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import UUID

AUTHORITY = "192.168.10.20:8123"
ORIGIN = "https://" + AUTHORITY
TOKEN = "fixture-ha-sentinel"
ITEM = {"entityId": "sensor.room_2"}
STATE = {"entity_id": ITEM["entityId"], "state": "20.1",
         "attributes": {"nested": [1, {"name": "Room"}], "unit_of_measurement": "°C"},
         "last_changed": "2026-01-02T03:04:05Z", "last_updated": "2026-01-02T03:04:06Z"}


def smoke(kind, recipe):
    return {"format": 1, "variables": {}, "flows": [{
        "key": "4f566944-e720-44fa-8263-2dae0765d587", "name": "Home Assistant · entity state",
        "credentials": [{"type": recipe, "name": "Home Assistant smoke account"}],
        "settings": {"tags": ["node-smoke-test"]},
        "definition": {"edges": [{"from": "start", "to": "read"}], "nodes": [
            {"id": "start", "type": "trigger.start", "position": {"x": 0, "y": 0}, "config": {}},
            {"id": "read", "type": kind, "position": {"x": 270, "y": 0},
             "config": {"operation": "getState", "credential": "rustmation:credential:0",
                        "baseUrl": "https://ha.example.org:8123", "entityId": "{{ $json.entityId }}"}},
        ]},
    }]}


def compare(api, args, tls):
    calls = []
    mode = "state"

    def respond(method, path, headers, raw):
        calls.append(path)
        assert method == "GET" and not raw and headers["x-fixture-origin"] == ORIGIN
        assert headers["Authorization"] == "Bearer " + TOKEN
        if path == "/api/":
            return 200, {"message": "API running."}
        assert path == "/api/states/sensor.room_2"
        if mode in ("missing", "redirect", "revoked"):
            return {"missing": 404, "redirect": 307, "revoked": 401}[mode], {}
        if mode == "wrong":
            return 200, dict(STATE, entity_id="sensor.other")
        if mode == "unavailable":
            return 200, dict(STATE, state="unavailable", last_reported="2026-01-02T03:04:07Z")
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
        def install(marketplace):
            plugin = api.install(call, args.bundle, "wormation/plugin-home-assistant" if marketplace else None)
            kind, = plugin["kinds"]
            request, = plugin["credentialRequests"]
            recipe = request["id"]
            activation = dict(package="home-assistant", version=plugin["version"], enabled=True,
                              hosts=[AUTHORITY], approvedTypes=[recipe],
                              installation=plugin["installation"], acknowledgeUnsigned=True)
            call("PluginService/SetPluginActivation", **activation)
            saved = call("CredentialService/CreateCredential", name="Plugin", type=recipe, fields=fields)["credential"]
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

        kind, recipe, activation, account = install(args.marketplace)
        network(account, False)
        owner = UUID(call.sql("SELECT tenant_id FROM plugin_versions"))
        call.sql(f"INSERT INTO tenant_network_allowlist(tenant_id,cidr,description,enabled) "
                 f"VALUES ('{owner}','192.168.10.20/32','TLS fixture',true)")
        network(account, True)
        print("First tenant: credential test and state read denied then allowed over TLS")
        draft = smoke(kind, recipe)
        if args.marketplace:
            assert json.loads(Path("smoke.json").read_text()) == draft
        flow_id, = call("VersionService/ImportBundle", bundleJson=json.dumps(draft))["flowIds"]
        old = call("CredentialService/CreateCredential", name="Native", type="httpBearer", fields=fields)["credential"]
        accounts = [(native, old["id"]), (kind, account)]
        if args.migration:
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
            ("state", [ITEM], 1, True), ("unavailable", [ITEM], 1, True),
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
            assert observed[0] == observed[1], mode
            print(mode, count, "GETs per implementation")
        calls.clear()
        def withdraw():
            call.sql(f"UPDATE tenant_network_allowlist SET enabled=false WHERE tenant_id='{owner}'")
        result = api.resume_snapshot(call, kind, dict(config, credential=account), [ITEM], before_resume=withdraw)
        assert result["status"] == "failed" and not calls and TOKEN not in json.dumps(result)
        network(account, False)
        call.sql(f"UPDATE tenant_network_allowlist SET enabled=true WHERE tenant_id='{owner}'")
        if args.migration:
            api.check_second_version(call, args.bundle, activation, flow_id)
        other = call("TeamService/CreateTenant", name="Second", slug="second")["tenantId"]
        call("TeamService/SwitchTenant", tenantId=other)
        assert not call("PluginService/ListPlugins").get("plugins")
        second, _, _, second_account = install(False)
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
