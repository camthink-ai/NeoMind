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
