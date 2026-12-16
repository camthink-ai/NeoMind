"""Tests for seed.py — run: `python3 eval/lib/test_seed.py`.

Verifies the template-seeding-race retry in _seed_devices (no live server):
races are retried; real errors raise immediately.
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
import seed  # noqa: E402


class FakeResp:
    def __init__(self, ok=True, status=200, text=""):
        self.ok = ok
        self.status_code = status
        self.text = text


class FakeServer:
    def __init__(self, responses):
        self.responses = list(responses)
        self.calls = 0

    def post(self, path, body):
        self.calls += 1
        if self.responses:
            return self.responses.pop(0)
        return FakeResp(True, 200, "")


class _NoSleep:
    """Null out seed.time.sleep so retry tests don't wait real time."""

    def __enter__(self):
        self._saved = seed.time.sleep
        seed.time.sleep = lambda *a, **k: None
        return self

    def __exit__(self, *exc):
        seed.time.sleep = self._saved


def test_is_template_race_signature():
    assert seed._is_template_race(
        "Device type template 'ne101_camera' not found") is True
    assert seed._is_template_race("invalid device id") is False
    assert seed._is_template_race("") is False


def test_template_race_retried_then_succeeds():
    with _NoSleep():
        srv = FakeServer([
            FakeResp(False, 500, "Device type template 'ne101_camera' not found"),
            FakeResp(False, 500, "...template... not found..."),
            FakeResp(True, 200, ""),
        ])
        seed._seed_devices(srv, [{"device_id": "x", "device_type": "ne101_camera"}])
    assert srv.calls == 3, f"expected 3 attempts, got {srv.calls}"


def test_non_template_error_raises_immediately():
    srv = FakeServer([FakeResp(False, 400, "invalid device id")])
    raised = False
    try:
        seed._seed_devices(srv, [{"device_id": "x"}])
    except RuntimeError as e:
        raised = True
        assert "400" in str(e)
    assert raised and srv.calls == 1, "real errors must not retry"


def test_success_first_try():
    srv = FakeServer([FakeResp(True, 200, "")])
    seed._seed_devices(srv, [{"device_id": "x"}])
    assert srv.calls == 1


def test_seed_device_types_posts_each_template():
    srv = FakeServer([FakeResp(True, 201, '{"success":true}')])
    seed._seed_device_types(srv, [
        {"device_type": "soil_moisture_probe", "name": "Probe"},
        {"device_type": "irrigation_valve", "name": "Valve"},
    ])
    assert srv.calls == 2, f"expected 2 register POSTs, got {srv.calls}"


def test_seed_device_types_re_register_conflict_is_idempotent():
    # Re-seeding an existing type returns a conflict — must NOT raise.
    srv = FakeServer([FakeResp(False, 400, "device type already exists")])
    seed._seed_device_types(srv, [{"device_type": "x", "name": "X"}])
    assert srv.calls == 1


def test_seed_device_types_real_error_raises():
    srv = FakeServer([FakeResp(False, 400, "invalid metric definition")])
    raised = False
    try:
        seed._seed_device_types(srv, [{"device_type": "x"}])
    except RuntimeError:
        raised = True
    assert raised, "non-conflict errors must raise"


def test_apply_mutation_rules_files_and_http():
    import json
    import tempfile
    from pathlib import Path

    class MutResp:
        def __init__(self, ok: bool, status_code: int, text: str = ""):
            self.ok = ok
            self.status_code = status_code
            self.text = text

        def json(self):
            return json.loads(self.text)

    class MutServer:
        def __init__(self):
            self.calls = []

        def get(self, path):
            self.calls.append(("GET", path, None))
            if path == "/rules":
                return MutResp(True, 200, '{"rules":[{"id":"r-101","name":"prod-haccp-a01"}]}')
            return MutResp(True, 200, "{}")

        def post(self, path, body):
            self.calls.append(("POST", path, body))
            return MutResp(True, 200, "{}")

        def delete(self, path):
            self.calls.append(("DELETE", path, None))
            return MutResp(True, 200, "{}")

    srv = MutServer()
    with tempfile.TemporaryDirectory() as td:
        seed.apply_mutation(
            srv,
            {
                "metrics": [{"device_id": "freezer-c-01", "metric": "temp_cal", "value": -9.4}],
                "disable_rules": ["prod-haccp-a01"],
                "enable_rules": ["prod-haccp-a01"],
                "delete_rules": ["prod-haccp-a01"],
                "files": {"incident.txt": "line3 fault"},
                "http": [{"method": "POST", "path": "/devices/x/webhook", "body": {"a": 1}}],
            },
            work_dir=td,
        )
        assert (Path(td) / "incident.txt").read_text(encoding="utf-8") == "line3 fault"
    methods = [(m, p, b) for m, p, b in srv.calls]
    assert ("POST", "/devices/freezer-c-01/metrics", {"metric": "temp_cal", "value": -9.4}) in methods
    assert ("POST", "/rules/r-101/enable", {"enabled": False}) in methods
    assert ("POST", "/rules/r-101/enable", {"enabled": True}) in methods
    assert ("DELETE", "/rules/r-101", None) in methods
    assert ("POST", "/devices/x/webhook", {"a": 1}) in methods


def test_seed_agents_applies_non_active_status():
    import json

    class AgentResp:
        def __init__(self, ok, status_code, body_dict):
            self.ok = ok
            self.status_code = status_code
            self._b = body_dict
            self.text = json.dumps(body_dict)

        def json(self):
            return self._b

    class AgentSrv:
        def __init__(self):
            self.calls = []

        def post(self, path, body):
            self.calls.append((path, body))
            if path == "/agents":
                return AgentResp(True, 201, {"data": {"agent": {"id": "agt_pause1"}}})
            return AgentResp(True, 200, {"success": True})

    srv = AgentSrv()
    seed._seed_agents(srv, [{"name": "night-watch", "user_prompt": "check", "status": "paused"}])
    assert ("/agents/agt_pause1/status", {"status": "paused"}) in srv.calls, srv.calls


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
