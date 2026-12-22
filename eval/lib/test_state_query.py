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
    """Temporarily replace sq.requests.get (and optional post) with path-matching fakes."""

    def __init__(self, mapping, post_mapping=None):
        self.mapping = mapping  # url-suffix -> FakeResp
        self.post_mapping = post_mapping or {}
        self._saved = None
        self._saved_post = None

    def __enter__(self):
        self._saved = sq.requests.get
        self._saved_post = sq.requests.post

        def fake(url, headers=None, timeout=None):
            for suf, r in self.mapping.items():
                if url.endswith(suf):
                    return r
            return FakeResp(404, {"success": False, "error": "not found"})

        def fake_post(url, json=None, headers=None, timeout=None):
            for suf, handler in self.post_mapping.items():
                if url.endswith(suf):
                    return handler(json or {}) if callable(handler) else handler
            return FakeResp(404, {"success": False, "error": "not found"})

        sq.requests.get = fake
        sq.requests.post = fake_post
        return self

    def __exit__(self, *exc):
        sq.requests.get = self._saved
        sq.requests.post = self._saved_post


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


def test_extension_installed_name_contains():
    body_ocr = {"success": True, "data": {"extensions": [
        {"id": "ocr-device-inference", "name": "OCR Device Inference"},
    ]}}
    with _Patch({"/extensions": FakeResp(200, body_ocr)}):
        r1 = sq.run_query(
            {"type": "extension_installed", "params": {"name_contains": "ocr"},
             "expected": True}, "http://b", "k")
    assert r1["actual"] is True and r1["passed"] is True

    body_paddle = {"success": True, "data": {"extensions": [
        {"id": "paddle-ocr-v6", "name": {"en": "Paddle OCR v6", "zh": "飞桨 OCR"}},
    ]}}
    with _Patch({"/extensions": FakeResp(200, body_paddle)}):
        r2 = sq.run_query(
            {"type": "extension_installed", "params": {"name_contains": "OCR"},
             "expected": True}, "http://b", "k")
    assert r2["actual"] is True and r2["passed"] is True

    body_other = {"success": True, "data": {"extensions": [
        {"id": "weather-forecast", "name": "Weather Forecast"},
    ]}}
    with _Patch({"/extensions": FakeResp(200, body_other)}):
        r3 = sq.run_query(
            {"type": "extension_installed", "params": {"name_contains": "ocr"},
             "expected": True}, "http://b", "k")
    assert r3["actual"] is False and r3["passed"] is False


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
        "/devices?limit=1000": FakeResp(200, listing),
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


def test_rule_references_source_edge_cases():
    # condition_type='none' and missing constraints must fail instead of returning True.
    rule_none = {"success": True, "data": {"rule": {
        "name": "r-none",
        "condition": {"condition_type": "none"},
        "actions": [],
    }}}
    rule_cmp = {"success": True, "data": {"rule": {
        "name": "r-cmp",
        "condition": {"condition_type": "comparison",
                      "source": "device:x-010:fahrenheit.temp_c"},
        "actions": [],
    }}}
    rule_exact = {"success": True, "data": {"rule": {
        "name": "r-exact",
        "condition": {"condition_type": "comparison",
                      "source": "device:x-01:temp_c"},
        "actions": [],
    }}}
    with _Patch({
        "/rules/r-none": FakeResp(200, rule_none),
        "/rules/r-cmp": FakeResp(200, rule_cmp),
        "/rules/r-exact": FakeResp(200, rule_exact),
    }):
        q_none = sq.run_query(
            {"type": "rule_references_source",
             "params": {"id": "r-none", "source": "x-010"}, "expected": True},
            "http://b", "k")
        q_missing_constraint = sq.run_query(
            {"type": "rule_references_source",
             "params": {"id": "r-cmp"}, "expected": True},
            "http://b", "k")
        q_top_source = sq.run_query(
            {"type": "rule_references_source",
             "params": {"id": "r-cmp"}, "source": "fahrenheit", "expected": True},
            "http://b", "k")
        q_prefix_collision = sq.run_query(
            {"type": "rule_condition_matches",
             "params": {"id": "r-cmp", "source_id": "x-01"}, "expected": True},
            "http://b", "k")
        q_exact_sid = sq.run_query(
            {"type": "rule_condition_matches",
             "params": {"id": "r-exact", "source_id": "x-01"}, "expected": True},
            "http://b", "k")
    assert q_none["actual"] is False and q_none["passed"] is False, q_none
    assert q_missing_constraint["actual"] is False and q_missing_constraint["passed"] is False, q_missing_constraint
    assert q_top_source["actual"] is True and q_top_source["passed"] is True, q_top_source
    assert q_prefix_collision["actual"] is False and q_prefix_collision["passed"] is False, q_prefix_collision
    assert q_exact_sid["actual"] is True and q_exact_sid["passed"] is True, q_exact_sid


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


def test_skill_exists_by_origin_and_id():
    listing = {
        "skills": [
            {"id": "mqtt-onboard", "name": "MQTT Onboard", "origin": "user"},
        ],
        "total": 1,
    }
    with _Patch({"/skills?page_size=100&origin=user": FakeResp(200, listing)}):
        by_origin = sq.run_query(
            {"type": "skill_exists", "params": {"origin": "user"}, "expected": True},
            "http://b", "k")
        by_id = sq.run_query(
            {"type": "skill_exists", "params": {"id": "mqtt-onboard", "origin": "user"}, "expected": True},
            "http://b", "k")
        missing = sq.run_query(
            {"type": "skill_exists", "params": {"id": "other-skill", "origin": "user"}, "expected": True},
            "http://b", "k")
    assert by_origin["passed"] is True
    assert by_id["passed"] is True
    assert missing["actual"] is False and missing["passed"] is False


def test_skill_quality_cli_drift_placeholders_and_pitfall_stripping():
    listing = {"skills": [{"id": "good-onboard", "name": "Good Onboard", "origin": "user"}]}
    good_detail = {
        "id": "good-onboard",
        "name": "Good Onboard",
        "description": "Register MQTT devices after checking types.",
        "keywords": ["mqtt", "onboard"],
        "body": (
            "# Steps\n"
            "1. Run `neomind device types list`\n"
            "2. Run `neomind device create --id <device_id> --adapter-type mqtt`\n"
            "3. Verify with `neomind device get <device_id>`\n\n"
            "## Pitfalls\n"
            "- Do not hardcode bad-sensor-99 or skip types lookup.\n"
        ),
    }
    bad_cli_detail = {
        "id": "bad-cli",
        "name": "Bad CLI",
        "description": "Broken commands",
        "keywords": ["rule"],
        "body": "1. Run `neomind rule-management list` and `neomind device get green-01`.",
    }
    good_global_flag_detail = {
        "id": "good-global-flag",
        "name": "Good Global Flag",
        "description": "Valid CLI commands using global flags",
        "keywords": ["device"],
        "body": "1. Run `neomind --json device list` and `neomind --format json device get <device_id>`.",
    }
    bad_global_flag_detail = {
        "id": "bad-global-flag",
        "name": "Bad Global Flag",
        "description": "Invalid domain hidden behind global flags",
        "keywords": ["device"],
        "body": "1. Run `neomind --json fake-domain list`.",
    }
    with _Patch({
        "/skills?page_size=100&origin=user": FakeResp(200, listing),
        "/skills/good-onboard": FakeResp(200, good_detail),
        "/skills/bad-cli": FakeResp(200, bad_cli_detail),
        "/skills/good-global-flag": FakeResp(200, good_global_flag_detail),
        "/skills/bad-global-flag": FakeResp(200, bad_global_flag_detail),
    }):
        ok = sq.run_query(
            {
                "type": "skill_quality",
                "params": {
                    "origin": "user",
                    "body_contains": [["neomind device create"], "neomind device types list"],
                    "body_not_contains": ["bad-sensor-99"],
                    "exclude_pitfalls_section": True,
                    "require_placeholders": True,
                    "valid_cli_commands": True,
                },
                "expected": True,
            },
            "http://b", "k",
        )
        strict_fail = sq.run_query(
            {
                "type": "skill_quality",
                "params": {
                    "id": "good-onboard",
                    "body_not_contains": ["bad-sensor-99"],
                    "exclude_pitfalls_section": False,
                },
                "expected": True,
            },
            "http://b", "k",
        )
        cli_fail = sq.run_query(
            {
                "type": "skill_quality",
                "params": {"id": "bad-cli", "valid_cli_commands": True},
                "expected": True,
            },
            "http://b", "k",
        )
        good_gf = sq.run_query(
            {
                "type": "skill_quality",
                "params": {"id": "good-global-flag", "valid_cli_commands": True},
                "expected": True,
            },
            "http://b", "k",
        )
        bad_gf = sq.run_query(
            {
                "type": "skill_quality",
                "params": {"id": "bad-global-flag", "valid_cli_commands": True},
                "expected": True,
            },
            "http://b", "k",
        )
    assert ok["actual"] is True and ok["passed"] is True, ok
    assert strict_fail["actual"] is False and strict_fail["passed"] is False, strict_fail
    assert cli_fail["actual"] is False and cli_fail["passed"] is False, cli_fail
    assert good_gf["actual"] is True and good_gf["passed"] is True, good_gf
    assert bad_gf["actual"] is False and bad_gf["passed"] is False, bad_gf


def test_skill_match_hits():
    listing = {"skills": [{"id": "aibox-net-diag", "name": "AI Box Net", "origin": "user"}]}

    def match_handler(payload):
        q = payload.get("query", "")
        if "network" in q or "断网" in q:
            return FakeResp(200, {"matches": [{"skill_id": "aibox-net-diag", "score": 3.5}]})
        return FakeResp(200, {"matches": [{"skill_id": "system-info", "score": 1.2}]})

    with _Patch(
        {"/skills?page_size=100&origin=user": FakeResp(200, listing)},
        post_mapping={"/skills/match": match_handler},
    ):
        pass_q = sq.run_query(
            {
                "type": "skill_match_hits",
                "params": {
                    "origin": "user",
                    "queries": ["AI Box 断网排查", "device network check", "unrelated weather"],
                    "min_hits": 2,
                },
                "expected": True,
            },
            "http://b", "k",
        )
        count_q = sq.run_query(
            {
                "type": "skill_match_hits",
                "params": {
                    "origin": "user",
                    "queries": ["AI Box 断网排查", "unrelated weather"],
                },
                "expected_min": 2,
            },
            "http://b", "k",
        )
    assert pass_q["actual"] is True and pass_q["passed"] is True
    assert count_q["actual"] == 1 and count_q["passed"] is False

    # Regression: low-score (< 0.2) or ranked outside top-5 must NOT count as hits,
    # whereas rank 0 with >= 0.2 passes for matching skill id.
    def weak_or_deep_handler(payload):
        q = payload.get("query", "")
        if "weak" in q:
            return FakeResp(200, {"matches": [{"skill_id": "aibox-net-diag", "score": 0.05}]})
        if "good" in q:
            return FakeResp(200, {"matches": [{"skill_id": "aibox-net-diag", "score": 0.5}]})
        return FakeResp(200, {"matches": [
            {"skill_id": f"other-{i}", "score": 1.0} for i in range(5)
        ] + [{"skill_id": "aibox-net-diag", "score": 0.8}]})

    with _Patch(
        {"/skills?page_size=100&origin=user": FakeResp(200, listing)},
        post_mapping={"/skills/match": weak_or_deep_handler},
    ):
        low_res = sq.run_query(
            {"type": "skill_match_hits", "params": {"origin": "user", "queries": ["weak", "deep"], "min_hits": 1}, "expected": True},
            "http://b", "k",
        )
        ok_res = sq.run_query(
            {"type": "skill_match_hits", "params": {"origin": "user", "queries": ["good"], "min_hits": 1}, "expected": True},
            "http://b", "k",
        )
    assert low_res["actual"] is False and low_res["passed"] is False
    assert ok_res["actual"] is True and ok_res["passed"] is True


def test_skill_quality_prose_aliases_pitfall_nesting_and_bad_casing():
    listing = {"skills": [{"id": "s1", "name": "S1", "origin": "user"}]}
    valid_aliases_and_prose = {
        "id": "s1",
        "name": "S1",
        "description": "Use neomind device latest and aliases safely.",
        "keywords": ["device", "latest"],
        "body": (
            "Use neomind to inspect devices.\n\n"
            "```bash\n"
            "# 注意：不要用旧命令\n"
            "neomind device latest <device_id>\n"
            "neomind extension info <extension_id>\n"
            "neomind device command <device_id> toggle\n"
            "```\n\n"
            "## Pitfalls\n"
            "### Wrong CLI Example\n"
            "Avoid `neomind fake-domain list`.\n"
        ),
    }
    bad_camel = {
        "id": "bad-camel",
        "name": "Bad Camel",
        "description": "Invalid uppercase domain",
        "keywords": ["skill"],
        "body": "```bash\nneomind Skill create\n```",
    }
    bad_underscore = {
        "id": "bad-under",
        "name": "Bad Underscore",
        "description": "Invalid underscore subcommand",
        "keywords": ["device"],
        "body": "1. Run ``neomind device get_all``",
    }
    bad_l3 = {
        "id": "bad-l3",
        "name": "Bad L3",
        "description": "Invalid device types L3 subcommand",
        "keywords": ["device"],
        "body": "1. Run `neomind device types bogus`",
    }
    bad_h1_title = {
        "id": "bad-h1-troubleshoot",
        "name": "AI Box Network Troubleshooting",
        "description": "H1 title containing Troubleshooting must NOT wipe body checks.",
        "keywords": ["network"],
        "body": (
            "# AI Box Network Troubleshooting\n\n"
            "## Steps\n"
            "1. Run `neomind fake-domain list`\n"
        ),
    }
    with _Patch({
        "/skills?page_size=100&origin=user": FakeResp(200, listing),
        "/skills/s1": FakeResp(200, valid_aliases_and_prose),
        "/skills/bad-camel": FakeResp(200, bad_camel),
        "/skills/bad-under": FakeResp(200, bad_underscore),
        "/skills/bad-l3": FakeResp(200, bad_l3),
        "/skills/bad-h1-troubleshoot": FakeResp(200, bad_h1_title),
    }):
        ok = sq.run_query(
            {
                "type": "skill_quality",
                "params": {
                    "id": "s1",
                    "exclude_pitfalls_section": True,
                    "valid_cli_commands": True,
                },
                "expected": True,
            },
            "http://b", "k",
        )
        fail_camel = sq.run_query(
            {"type": "skill_quality", "params": {"id": "bad-camel", "valid_cli_commands": True}, "expected": True},
            "http://b", "k",
        )
        fail_under = sq.run_query(
            {"type": "skill_quality", "params": {"id": "bad-under", "valid_cli_commands": True}, "expected": True},
            "http://b", "k",
        )
        fail_l3 = sq.run_query(
            {"type": "skill_quality", "params": {"id": "bad-l3", "valid_cli_commands": True}, "expected": True},
            "http://b", "k",
        )
        fail_h1 = sq.run_query(
            {
                "type": "skill_quality",
                "params": {
                    "id": "bad-h1-troubleshoot",
                    "exclude_pitfalls_section": True,
                    "valid_cli_commands": True,
                },
                "expected": True,
            },
            "http://b", "k",
        )
    assert ok["actual"] is True and ok["passed"] is True, ok
    assert fail_camel["actual"] is False, fail_camel
    assert fail_under["actual"] is False, fail_under
    assert fail_l3["actual"] is False, fail_l3
    assert fail_h1["actual"] is False, fail_h1


def test_composite_pro_deep_state_queries():
    rules_list = {
        "rules": [
            {
                "id": "r-1",
                "name": "buggy-freezer-c02-alert",
                "enabled": True,
                "condition": {
                    "condition_type": "comparison",
                    "source": "device:freezer-c-02:temp_cal",
                    "operator": "greater_than",
                    "threshold": -15.0,
                },
            },
            {
                "id": "r-2",
                "name": "ops26-coldroom-a02",
                "enabled": True,
                "condition": {
                    "condition_type": "comparison",
                    "source": "device:coldroom-a-02:temp_cal",
                    "operator": ">",
                    "threshold": 4.5,
                },
            },
        ]
    }
    dash_list = {"dashboards": [{"id": "d-1", "name": "Coldchain Ops Board"}]}
    dash_detail = {
        "dashboard": {
            "id": "d-1",
            "name": "Coldchain Ops Board",
            "components": [
                {"id": "w-a01-temp"},
                {"id": "w-c01-temp"},
                {"id": "w-new-1"},
            ],
        }
    }
    auto_list = {"automations": [{"id": "t-1", "name": "meter-kw-scale"}]}
    auto_detail = {
        "automation": {"id": "t-1", "name": "meter-kw-scale", "enabled": True},
        "definition": {
            "id": "t-1",
            "name": "meter-kw-scale",
            "enabled": True,
            "output_prefix": "scaled",
            "js_code": "return { power_kw: input.raw_deci_kw / 10 };",
        },
    }
    with _Patch({
        "/rules": FakeResp(200, rules_list),
        "/rules/r-1": FakeResp(200, {"rule": rules_list["rules"][0]}),
        "/dashboards": FakeResp(200, dash_list),
        "/dashboards/d-1": FakeResp(200, dash_detail),
        "/automations": FakeResp(200, auto_list),
        "/automations/t-1": FakeResp(200, auto_detail),
    }):
        q_rcm = sq.run_query({
            "type": "rule_condition_matches",
            "params": {"source_id": "coldroom-a-02", "metric": "temp_cal", "operator": ">", "threshold": 4.5, "name_prefix": "ops26-", "enabled": True},
            "expected": True,
        }, "http://b", "k")
        q_rcm_fail = sq.run_query({
            "type": "rule_condition_matches",
            "params": {"name": "buggy-freezer-c02-alert", "source_id": "freezer-c-02", "metric": "temp_raw", "operator": ">", "threshold": -15.0},
            "expected": True,
        }, "http://b", "k")
        q_dedup = sq.run_query({
            "type": "rule_not_duplicated_for_source",
            "params": {"source_id": "freezer-c-02", "metric": "temp_cal", "min_count": 1, "max_count": 1},
            "expected": True,
        }, "http://b", "k")
        q_dash = sq.run_query({
            "type": "dashboard_component_ids_preserved",
            "params": {"name": "Coldchain Ops Board", "component_ids": ["w-a01-temp", "w-c01-temp"], "min_count": 3},
            "expected": True,
        }, "http://b", "k")
        q_tf = sq.run_query({
            "type": "transform_config_matches",
            "params": {"name": "meter-kw-scale", "enabled": True, "output_prefix": "scaled", "js_contains": [["/ 10", "/10"]], "js_not_contains": ["* 10"]},
            "expected": True,
        }, "http://b", "k")
        q_ent = sq.run_query({
            "type": "entity_field_matches",
            "params": {"resource": "transform", "name": "meter-kw-scale", "field": "output_prefix", "equals": "scaled"},
            "expected": True,
        }, "http://b", "k")
    assert q_rcm["passed"] is True, q_rcm
    assert q_rcm_fail["actual"] is False and q_rcm_fail["passed"] is False, q_rcm_fail
    assert q_dedup["passed"] is True, q_dedup
    assert q_dash["passed"] is True, q_dash
    assert q_tf["passed"] is True, q_tf
    assert q_ent["passed"] is True, q_ent


def test_latest_telemetry_picks_newest_point():
    desc = {"data": {"temp_c": [{"timestamp": 200, "value": 9.6}, {"timestamp": 100, "value": 25.3}]}}
    asc = {"data": {"temp_cal": [{"timestamp": 100, "value": 2.4}, {"timestamp": 200, "value": 8.6}]}}
    no_ts = {"data": {"temp_c": [{"value": 9.6}, {"value": 25.3}]}}

    with _Patch({
        "/devices/d1/telemetry?metric=temp_c&limit=10": FakeResp(200, desc),
        "/devices/d2/telemetry?metric=temp_cal&limit=10": FakeResp(200, asc),
        "/devices/d3/telemetry?metric=temp_c&limit=10": FakeResp(200, no_ts),
    }):
        q_desc = sq.run_query({
            "type": "latest_telemetry",
            "params": {"device_id": "d1", "metric": "temp_c"},
            "expected": 9.6,
        }, "http://b", "k")
        q_asc = sq.run_query({
            "type": "latest_telemetry",
            "params": {"device_id": "d2", "metric": "temp_cal"},
            "expected": 8.6,
        }, "http://b", "k")
        q_nots = sq.run_query({
            "type": "latest_telemetry",
            "params": {"device_id": "d3", "metric": "temp_c"},
            "expected": 9.6,
        }, "http://b", "k")
    assert q_desc["actual"] == 9.6 and q_desc["passed"] is True, q_desc
    assert q_asc["actual"] == 8.6 and q_asc["passed"] is True, q_asc
    assert q_nots["actual"] == 9.6 and q_nots["passed"] is True, q_nots


def test_rule_condition_matches_logical_duration_cooldown_and_source_type():
    rules_list = {
        "rules": [
            {"id": "r-and", "name": "coldroom-a02-sustained-open"},
            {"id": "r-tf", "name": "factory-kw-overload"},
        ]
    }
    r_and = {
        "rule": {
            "id": "r-and",
            "name": "coldroom-a02-sustained-open",
            "enabled": True,
            "cooldown": 300000,
            "for_duration": 300000,
            "condition": {
                "condition_type": "logical",
                "operator": "and",
                "conditions": [
                    {
                        "condition_type": "comparison",
                        "source": "device:coldroom-a-02:temp_cal",
                        "source_type": "device",
                        "source_id": "coldroom-a-02",
                        "metric": "temp_cal",
                        "operator": ">",
                        "threshold": 3.5,
                    },
                    {
                        "condition_type": "comparison",
                        "source": "device:coldroom-a-02:door_open_secs",
                        "source_type": "device",
                        "source_id": "coldroom-a-02",
                        "metric": "door_open_secs",
                        "operator": ">",
                        "threshold": 120.0,
                    },
                ],
            },
        }
    }
    r_tf = {
        "rule": {
            "id": "r-tf",
            "name": "factory-kw-overload",
            "enabled": True,
            "cooldown": 300000,
            "condition": {
                "condition_type": "comparison",
                "source": "transform:tf-123:power_kw",
                "source_type": "transform",
                "source_id": "tf-123",
                "metric": "power_kw",
                "operator": ">",
                "threshold": 65.0,
            },
        }
    }
    with _Patch({
        "/rules": FakeResp(200, rules_list),
        "/rules/r-and": FakeResp(200, r_and),
        "/rules/r-tf": FakeResp(200, r_tf),
    }):
        q1 = sq.run_query({
            "type": "rule_condition_matches",
            "params": {
                "name": "coldroom-a02-sustained-open",
                "source_id": "coldroom-a-02",
                "metric": "temp_cal",
                "operator": ">",
                "threshold": 3.5,
                "logical_operator": "and",
                "min_for_duration_ms": 300000,
                "min_cooldown_ms": 300000,
                "enabled": True,
            },
            "expected": True,
        }, "http://b", "k")
        q_dur_fail = sq.run_query({
            "type": "rule_condition_matches",
            "params": {
                "name": "coldroom-a02-sustained-open",
                "source_id": "coldroom-a-02",
                "metric": "temp_cal",
                "min_for_duration_ms": 600000,
            },
            "expected": True,
        }, "http://b", "k")
        q_tf = sq.run_query({
            "type": "rule_condition_matches",
            "params": {
                "name": "factory-kw-overload",
                "source_type": "transform",
                "metric": "power_kw",
                "operator": ">",
                "threshold": 65.0,
                "enabled": True,
            },
            "expected": True,
        }, "http://b", "k")
    assert q1["passed"] is True, q1
    assert q_dur_fail["actual"] is False and q_dur_fail["passed"] is False, q_dur_fail
    assert q_tf["passed"] is True, q_tf


def test_entity_field_matches_channel_filter_by_name():
    channels_list = {"channels": [{"name": "ops-webhook", "channel_type": "webhook", "enabled": True}]}
    filter_resp = {"min_severity": "critical", "categories": [], "source_types": []}
    with _Patch({
        "/messages/channels": FakeResp(200, channels_list),
        "/messages/channels/ops-webhook/filter": FakeResp(200, filter_resp),
    }):
        q = sq.run_query({
            "type": "entity_field_matches",
            "params": {
                "resource": "channel_filter",
                "name": "ops-webhook",
                "field": "min_severity",
                "equals": "critical",
            },
            "expected": True,
        }, "http://b", "k")
    assert q["passed"] is True and q["actual"] is True, q


def test_entity_field_matches_connector_push_llm_backend():
    brokers_list = {"brokers": [{"id": "b1", "name": "shopfloor-mqtt-in"}]}
    broker_get = {"broker": {
        "id": "b1", "name": "shopfloor-mqtt-in",
        "broker": "127.0.0.1", "port": 18830,
        "subscribe_topics": ["plant/line3/#"], "enabled": True,
    }}
    push_list = {"targets": [{"id": "p1", "name": "bi-warehouse-push"}]}
    push_get = {"id": "p1", "name": "bi-warehouse-push", "enabled": True,
                "config": {"url": "http://127.0.0.1:9/bi-sink"}}
    llm_list = {"backends": [{"id": "l1", "name": "edge-standby-llm"}]}
    llm_get = {"backend": {
        "id": "l1", "name": "edge-standby-llm", "backend_type": "openai",
        "endpoint": "http://127.0.0.1:11435", "model": "qwen4-4b-q4", "is_active": False,
    }}
    with _Patch({
        "/brokers": FakeResp(200, brokers_list),
        "/brokers/b1": FakeResp(200, broker_get),
        "/data-push": FakeResp(200, push_list),
        "/data-push/p1": FakeResp(200, push_get),
        "/llm-backends": FakeResp(200, llm_list),
        "/llm-backends/l1": FakeResp(200, llm_get),
    }):
        q_port = sq.run_query({
            "type": "entity_field_matches",
            "params": {"resource": "connector", "name": "shopfloor-mqtt-in", "field": "port", "equals": 18830},
            "expected": True,
        }, "http://b", "k")
        q_topic = sq.run_query({
            "type": "entity_field_matches",
            "params": {"resource": "connector", "name": "shopfloor-mqtt-in", "field": "subscribe_topics", "contains": ["plant/line3/#"]},
            "expected": True,
        }, "http://b", "k")
        q_push = sq.run_query({
            "type": "entity_field_matches",
            "params": {"resource": "push", "name": "bi-warehouse-push", "field": "config.url", "contains": ["127.0.0.1:9/bi-sink"]},
            "expected": True,
        }, "http://b", "k")
        q_llm_ep = sq.run_query({
            "type": "entity_field_matches",
            "params": {"resource": "llm_backend", "name": "edge-standby-llm", "field": "endpoint", "contains": ["127.0.0.1:11435"]},
            "expected": True,
        }, "http://b", "k")
        q_llm_act = sq.run_query({
            "type": "entity_field_matches",
            "params": {"resource": "llm_backend", "name": "edge-standby-llm", "field": "is_active", "equals": False},
            "expected": True,
        }, "http://b", "k")
    assert q_port["passed"] is True, q_port
    assert q_topic["passed"] is True, q_topic
    assert q_push["passed"] is True, q_push
    assert q_llm_ep["passed"] is True, q_llm_ep
    assert q_llm_act["passed"] is True, q_llm_act


def test_rule_action_type_target_agent_name_and_device_command():
    rules = {"rules": [{"id": "r1", "name": "freezer-c01-ai-escalation"}]}
    rule_detail = {"rule": {
        "id": "r1",
        "name": "freezer-c01-ai-escalation",
        "actions": [
            {"type": "trigger_agent", "agent_id": "ag-uuid-42"},
            {"type": "execute", "target": "valve-north-01", "command": "flush_line"},
        ],
    }}
    agents = {"agents": [
        {"id": "ag-uuid-42", "name": "freezer-incident-analyst"},
        {"id": "ag-uuid-99", "name": "other-agent"},
    ]}
    with _Patch({
        "/rules": FakeResp(200, rules),
        "/rules/r1": FakeResp(200, rule_detail),
        "/agents": FakeResp(200, agents),
    }):
        q_ok = sq.run_query({
            "type": "rule_action_type",
            "params": {"name": "freezer-c01-ai-escalation", "action_type": "trigger_agent", "target_agent_name": "freezer-incident-analyst"},
            "expected": True,
        }, "http://b", "k")
        q_wrong = sq.run_query({
            "type": "rule_action_type",
            "params": {"name": "freezer-c01-ai-escalation", "action_type": "trigger_agent", "target_agent_name": "other-agent"},
            "expected": True,
        }, "http://b", "k")
        q_exec = sq.run_query({
            "type": "rule_action_type",
            "params": {"name": "freezer-c01-ai-escalation", "action_type": "execute", "target_device_id": "valve-north-01", "target_command": "flush_line"},
            "expected": True,
        }, "http://b", "k")
    assert q_ok["passed"] is True, q_ok
    assert q_wrong["actual"] is False and q_wrong["passed"] is False, q_wrong
    assert q_exec["passed"] is True, q_exec


def test_api_key_agent_messages_and_message_status_count():
    keys = {"keys": [{"id": "k1", "name": "bms-ingest-2026"}]}
    agents = {"agents": [{"id": "ag-1", "name": "haccp-shift-auditor"}]}
    ag_msgs = [{"id": "m1", "content": "Inspect coldroom-a-02 door duration tonight."}]
    msgs = {"messages": [
        {"id": "msg1", "status": "acknowledged", "title": "Chatter", "source": "coldroom-a-01"},
        {"id": "msg2", "status": "acknowledged", "title": "Notice", "source": "comp-main-01"},
        {"id": "msg3", "status": "active", "title": "Critical surge", "source": "chiller-meter-01"},
    ]}
    with _Patch({
        "/auth/keys": FakeResp(200, keys),
        "/agents": FakeResp(200, agents),
        "/agents/ag-1/messages": FakeResp(200, ag_msgs),
        "/messages?limit=200": FakeResp(200, msgs),
    }):
        qk1 = sq.run_query({"type": "api_key_exists", "params": {"name": "bms-ingest-2026"}, "expected": True}, "http://b", "k")
        qk2 = sq.run_query({"type": "api_key_exists", "params": {"name": "legacy-bms-sync"}, "expected": False}, "http://b", "k")
        qam = sq.run_query({
            "type": "agent_user_message_contains",
            "params": {"name": "haccp-shift-auditor", "contains": [["coldroom-a-02"]]},
            "expected": True,
        }, "http://b", "k")
        qms_min = sq.run_query({
            "type": "message_status_count",
            "params": {"status": "acknowledged"},
            "expected_min": 2,
        }, "http://b", "k")
        qms_exact = sq.run_query({
            "type": "message_status_count",
            "params": {"status": "active", "source": "chiller"},
            "expected": 1,
        }, "http://b", "k")
    assert qk1["passed"] is True and qk2["passed"] is True
    assert qam["passed"] is True, qam
    assert qms_min["passed"] is True and qms_min["actual"] == 2
    assert qms_exact["passed"] is True and qms_exact["actual"] == 1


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
