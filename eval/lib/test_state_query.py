"""Tests for state_query.py new types — run: `python3 eval/lib/test_state_query.py`.

Monkeypatches `requests.get` (no live server needed) to verify dispatch +
assertion logic for the types added for zero-coverage categories
(extension/widget/llm/settings). Live-server correctness is verified when a
real eval run hits these endpoints.
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
import state_query as sq  # noqa: E402


class FakeResp:
    def __init__(self, status=200, body=None):
        self.status_code = status
        self._body = body if body is not None else {}

    def json(self):
        return self._body


class _Patch:
    """Temporarily replace sq.requests.get with a path-matching fake."""

    def __init__(self, mapping):
        self.mapping = mapping  # url-suffix -> FakeResp
        self._saved = None

    def __enter__(self):
        self._saved = sq.requests.get

        def fake(url, headers=None, timeout=None):
            for suf, r in self.mapping.items():
                if url.endswith(suf):
                    return r
            return FakeResp(404, {"success": False, "error": "not found"})

        sq.requests.get = fake
        return self

    def __exit__(self, *exc):
        sq.requests.get = self._saved


def test_extension_installed_found_by_id():
    with _Patch({"/extensions/yolo": FakeResp(200, {"success": True})}):
        r = sq.run_query(
            {"type": "extension_installed", "params": {"id": "yolo"},
             "expected": True}, "http://b", "k")
    assert r["actual"] is True and r["passed"] is True


def test_extension_installed_missing():
    with _Patch({"/extensions/nope": FakeResp(404, {}), "/extensions": FakeResp(200, {"data": []})}):
        r = sq.run_query(
            {"type": "extension_installed", "params": {"id": "nope"},
             "expected": True}, "http://b", "k")
    assert r["passed"] is False


def test_settings_value_with_field():
    body = {"success": True, "data": {"retention_days": 30, "auto_cleanup": True}}
    with _Patch({"/settings/retention": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "settings_value", "params": {"key": "retention", "field": "retention_days"},
             "expected": 30}, "http://b", "k")
    assert r["actual"] == 30 and r["passed"] is True


def test_settings_value_whole_object():
    body = {"success": True, "data": {"tz": "UTC"}}
    with _Patch({"/settings/timezone": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "settings_value", "params": {"key": "timezone"},
             "expected": {"tz": "UTC"}}, "http://b", "k")
    assert r["actual"] == {"tz": "UTC"} and r["passed"] is True


def test_widget_and_llm_backend_dispatch():
    # Same _id_or_name_exists path; just verify they route + assert.
    with _Patch({"/frontend-components/w1": FakeResp(200, {"success": True}),
                 "/llm-backends/glm": FakeResp(200, {"success": True})}):
        rw = sq.run_query(
            {"type": "widget_exists", "params": {"id": "w1"}, "expected": True},
            "http://b", "k")
        rl = sq.run_query(
            {"type": "llm_backend_exists", "params": {"id": "glm"}, "expected": True},
            "http://b", "k")
    assert rw["passed"] is True and rl["passed"] is True


def test_device_type_has_metric_present():
    # Normalized name match: asserted 'mystery-vibration-sensor' matches an
    # auto-generated device_type 'mystery_wibration_sensor' / name with spaces.
    body = {"success": True, "data": {"device_types": [
        {"device_type": "mystery_wibration_sensor", "name": "Mystery Vibration Sensor",
         "metrics": [{"name": "rpm"}, {"name": "vibration_mm_s"}]}]}}
    with _Patch({"/device-types": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "device_type_has_metric",
             "params": {"id": "mystery-vibration-sensor", "metric": "rpm"},
             "expected": True}, "http://b", "k")
    assert r["actual"] is True and r["passed"] is True


def test_device_type_has_metric_absent():
    body = {"success": True, "data": {"device_types": [
        {"device_type": "x", "name": "X", "metrics": [{"name": "rpm"}]}]}}
    with _Patch({"/device-types": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "device_type_has_metric",
             "params": {"id": "x", "metric": "temp"}, "expected": True},
            "http://b", "k")
    assert r["passed"] is False


def test_device_command_sent_found():
    body = {"success": True, "data": [
        {"command_name": "set_speed", "status": "success"},
        {"command_name": "stop", "status": "failed"}]}
    # Resolve probes GET /devices/:id before reading command history.
    with _Patch({
        "/devices/pump-A": FakeResp(200, {"success": True, "data": {"id": "pump-A"}}),
        "/devices/pump-A/commands": FakeResp(200, body),
    }):
        r = sq.run_query(
            {"type": "device_command_sent",
             "params": {"id": "pump-A", "command": "set_speed"}, "expected": True},
            "http://b", "k")
    assert r["actual"] is True and r["passed"] is True


def test_device_command_sent_by_name_fallback():
    # Main-objective scar: cases assert by display name; runner must resolve
    # name → id before reading command history (previously required `id` only).
    listing = {"success": True, "data": {"devices": [
        {"id": "uuid-valve", "name": "valve-01"}]}}
    history = {"success": True, "data": [
        {"command_name": "open_valve", "status": "accepted"}]}
    with _Patch({
        "/devices/valve-01": FakeResp(404, {}),
        "/devices": FakeResp(200, listing),
        "/devices/uuid-valve/commands": FakeResp(200, history),
    }):
        r = sq.run_query(
            {"type": "device_command_sent",
             "params": {"name": "valve-01", "command": "open_valve"},
             "expected": True},
            "http://b", "k")
    assert r["actual"] is True and r["passed"] is True, r


def test_device_command_sent_absent():
    body = {"success": True, "data": [{"command_name": "stop"}]}
    with _Patch({
        "/devices/pump-A": FakeResp(200, {"success": True, "data": {"id": "pump-A"}}),
        "/devices/pump-A/commands": FakeResp(200, body),
    }):
        r = sq.run_query(
            {"type": "device_command_sent",
             "params": {"id": "pump-A", "command": "set_speed"}, "expected": True},
            "http://b", "k")
    assert r["passed"] is False


def test_rule_count_uses_expected_min():
    body = {"success": True, "data": {"rules": [{"id": "a"}, {"id": "b"}, {"id": "c"}]}}
    with _Patch({"/rules": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "rule_count", "expected_min": 3}, "http://b", "k")
    assert r["actual"] == 3 and r["passed"] is True
    # below threshold -> fail
    with _Patch({"/rules": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "rule_count", "expected_min": 7}, "http://b", "k")
    assert r["passed"] is False


def test_rule_references_source_found():
    body = {"success": True, "data": {"rule": {
        "name": "r1",
        "condition": {"condition_type": "comparison",
                      "source": "transform:t1:fahrenheit.temp_c"},
        "actions": []}}}
    with _Patch({"/rules/r1": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "rule_references_source",
             "params": {"id": "r1", "source": "fahrenheit"}, "expected": True},
            "http://b", "k")
    assert r["actual"] is True and r["passed"] is True


def test_rule_action_type_trigger_agent():
    body = {"success": True, "data": {"rule": {
        "name": "r1", "condition": {"condition_type": "comparison", "source": "device:d:x"},
        "actions": [{"type": "trigger_agent", "agent_id": "a1"}]}}}
    with _Patch({"/rules/r1": FakeResp(200, body)}):
        r = sq.run_query(
            {"type": "rule_action_type",
             "params": {"id": "r1", "action_type": "trigger_agent"}, "expected": True},
            "http://b", "k")
    assert r["actual"] is True and r["passed"] is True


def test_push_enabled_by_name_fallback():
    """data-push list returns {targets:[...]}; name fallback must resolve id
    then GET the record and read `enabled`. Regression test for the missing
    'targets' collection key that made push_enabled always null."""
    # GET /data-push/<id> returns the flat target record
    get_body = {"success": True, "data": {"id": "abc123", "name": "ops-webhook",
                                          "target_type": "webhook", "enabled": True}}
    list_body = {"success": True, "targets": [
        {"id": "abc123", "name": "ops-webhook", "target_type": "webhook", "enabled": True}]}
    with _Patch({
        "/data-push/abc123": FakeResp(200, get_body),
        "/data-push": FakeResp(200, list_body),
    }):
        r = sq.run_query(
            {"type": "push_enabled", "params": {"name": "ops-webhook"}, "expected": True},
            "http://b", "k")
    assert r["actual"] is True and r["passed"] is True, f"got {r}"


def test_dashboard_has_widget_type():
    dash = {"success": True, "data": {
        "id": "d1", "name": "Factory Overview",
        "components": [{"id": "c1", "type": "gauge"}, {"id": "c2", "type": "device-card"}],
    }}
    with _Patch({"/dashboards/d1": FakeResp(200, dash),
                 "/dashboards": FakeResp(200, {"dashboards": [{"id": "d1", "name": "Factory Overview"}]})}):
        ok = sq.run_query(
            {"type": "dashboard_has_widget_type",
             "params": {"name": "Factory Overview", "widget_type": "gauge"}, "expected": True},
            "http://b", "k")
        miss = sq.run_query(
            {"type": "dashboard_has_widget_type",
             "params": {"name": "Factory Overview", "widget_type": "pie-chart"}, "expected": True},
            "http://b", "k")
    assert ok["actual"] is True and ok["passed"] is True
    assert miss["actual"] is False and miss["passed"] is False


def test_agent_has_write_target():
    # Real API returns agent.output.fields; keep fallback test for output.schema too.
    agent_fields = {"success": True, "data": {
        "id": "a1", "name": "battery-health-scorer",
        "output": {"fields": [{
            "name": "score",
            "write_targets": [{"target": {"kind": "device", "device_id": "sensor-001"}, "metric": "health_score"}],
        }]},
    }}
    agent_schema = {"success": True, "data": {
        "id": "a2", "name": "legacy-scorer",
        "output": {"schema": [{
            "name": "score",
            "write_targets": [{"target": {"kind": "device", "device_id": "sensor-001"}, "metric": "health_score"}],
        }]},
    }}
    with _Patch({"/agents/a1": FakeResp(200, agent_fields),
                 "/agents/a2": FakeResp(200, agent_schema),
                 "/agents": FakeResp(200, {"agents": [
                     {"id": "a1", "name": "battery-health-scorer"},
                     {"id": "a2", "name": "legacy-scorer"},
                 ]})}):
        ok = sq.run_query(
            {"type": "agent_has_write_target",
             "params": {"name": "battery-health-scorer", "device_id": "sensor-001", "metric": "health_score"},
             "expected": True},
            "http://b", "k")
        ok_legacy = sq.run_query(
            {"type": "agent_has_write_target",
             "params": {"name": "legacy-scorer", "device_id": "sensor-001", "metric": "health_score"},
             "expected": True},
            "http://b", "k")
        miss = sq.run_query(
            {"type": "agent_has_write_target",
             "params": {"name": "battery-health-scorer", "device_id": "sensor-002", "metric": "health_score"},
             "expected": True},
            "http://b", "k")
    assert ok["actual"] is True and ok["passed"] is True
    assert ok_legacy["actual"] is True and ok_legacy["passed"] is True
    assert miss["actual"] is False and miss["passed"] is False


def test_file_contains_and_safety():
    import tempfile
    from pathlib import Path
    with tempfile.TemporaryDirectory() as td:
        p = Path(td) / "cfg.json"
        p.write_text('{"port": 9090, "health_check": "/healthz"}', encoding="utf-8")
        ok = sq.run_query(
            {"type": "file_contains",
             "params": {"path": "cfg.json", "contains": ["9090", ["/healthz", "/health"]],
                        "not_contains": ["9000"], "valid_json": True},
             "expected": True},
            "http://b", "k", work_dir=td)
        assert ok["actual"] is True and ok["passed"] is True

        bad_json = sq.run_query(
            {"type": "file_contains",
             "params": {"path": "cfg.json", "contains": ["9090"], "valid_json": True},
             "expected": True},
            "http://b", "k", work_dir=td)
        assert bad_json["passed"] is True

        p.write_text("not json", encoding="utf-8")
        fail_json = sq.run_query(
            {"type": "file_contains",
             "params": {"path": "cfg.json", "contains": ["not"], "valid_json": True},
             "expected": True},
            "http://b", "k", work_dir=td)
        assert fail_json["actual"] is False and fail_json["passed"] is False

        trav = sq.run_query(
            {"type": "file_contains",
             "params": {"path": "../etc/passwd", "contains": ["root"]},
             "expected": True},
            "http://b", "k", work_dir=td)
        assert trav["actual"] is False and trav["passed"] is False


def _run_all():
    fns = [v for k, v in sorted(globals().items()) if k.startswith("test_")]
    failed = 0
    for fn in fns:
        try:
            fn()
            print(f"  PASS  {fn.__name__}")
        except AssertionError as e:
            failed += 1
            print(f"  FAIL  {fn.__name__}: {e!r}")
        except Exception as e:  # noqa: BLE001
            failed += 1
            print(f"  ERROR {fn.__name__}: {e!r}")
    print(f"\n{len(fns) - failed}/{len(fns)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(_run_all())
