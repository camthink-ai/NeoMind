"""Unit tests for external sandbox asset loading, validation, and mirror checks."""
from __future__ import annotations

import base64
from pathlib import Path
import sys
import tempfile
import unittest

EVAL_DIR = Path(__file__).resolve().parent.parent
LIB_DIR = Path(__file__).resolve().parent
for p in (str(EVAL_DIR), str(LIB_DIR)):
    if p not in sys.path:
        sys.path.insert(0, p)

import check_mirror  # noqa: E402
import run_eval  # noqa: E402
import seed  # noqa: E402
import server  # noqa: E402
import state_query  # noqa: E402
import validate  # noqa: E402


_PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
)


class _DummyServer:
    def __init__(self):
        self.calls: list[tuple[str, dict]] = []

    def post(self, path: str, body: dict):
        self.calls.append((path, body))

        class _Resp:
            ok = True
            status_code = 200
            text = "ok"

        return _Resp()


def _base_case(**overrides) -> dict:
    case = {
        "id": "sandbox-asset-unit-test",
        "lang": "en",
        "category": "composite-pro",
        "workflow": "composite-pro",
        "scenario_type": "single_turn",
        "setup": {"fixture": "seed-default"},
        "turns": [{"user": "Inspect workspace"}],
        "applies": ["tool_accuracy", "task_completion", "language_adherence"],
        "expectations": {"per_turn": ["Turn 1"], "overall": "Ok"},
    }
    case.update(overrides)
    return case


class SandboxAssetsTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp_assets: list[Path] = []

    def tearDown(self) -> None:
        for p in self._tmp_assets:
            if p.exists():
                p.unlink()

    def _make_eval_asset(self, rel_path: str, payload: bytes = _PNG_1X1) -> str:
        target = EVAL_DIR / rel_path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(payload)
        self._tmp_assets.append(target)
        return rel_path

    def test_load_asset_data_uri_and_traversal_guard(self) -> None:
        rel = self._make_eval_asset("fixtures/_unit_tmp_asset.png")
        uri = seed._load_asset_data_uri(rel)
        self.assertTrue(uri.startswith("data:image/png;base64,"))
        raw = base64.b64decode(uri.split(",", 1)[1])
        self.assertEqual(raw, _PNG_1X1)

        with self.assertRaises(ValueError):
            seed._load_asset_data_uri("../secret.png")
        with self.assertRaises(ValueError):
            seed._load_asset_data_uri("/etc/passwd")
        with self.assertRaises(FileNotFoundError):
            seed._load_asset_data_uri("fixtures/does_not_exist_12345.png")

    def test_seed_metrics_uses_value_file_when_value_missing(self) -> None:
        rel = self._make_eval_asset("fixtures/_unit_tmp_cam.jpg", b"\xff\xd8\xff\xe0dummy")
        srv = _DummyServer()
        seed._seed_metrics(srv, [{"device_id": "cam-1", "metric": "image", "value_file": rel}])
        self.assertEqual(len(srv.calls), 1)
        path, body = srv.calls[0]
        self.assertEqual(path, "/devices/cam-1/metrics")
        self.assertEqual(body["metric"], "image")
        self.assertTrue(body["value"].startswith("data:image/jpeg;base64,"))

    def test_resolve_image_list_and_setup_binary_files(self) -> None:
        rel = self._make_eval_asset("fixtures/_unit_tmp_inline.png")
        imgs = run_eval._resolve_image_list(["data:image/png;base64,AAA="], [rel])
        self.assertIsNotNone(imgs)
        self.assertEqual(len(imgs), 2)
        self.assertEqual(imgs[0], "data:image/png;base64,AAA=")
        self.assertTrue(imgs[1].startswith("data:image/png;base64,"))
        self.assertIsNone(run_eval._resolve_image_list(None, None))

        with tempfile.TemporaryDirectory() as tmpdir:
            ws = Path(tmpdir).resolve()
            run_eval._write_setup_binary_files(ws, {"sub/img.png": rel})
            self.assertEqual((ws / "sub/img.png").read_bytes(), _PNG_1X1)
            with self.assertRaises(ValueError):
                run_eval._write_setup_binary_files(ws, {"../escape.png": rel})

    def test_validate_case_new_asset_and_runtime_contracts(self) -> None:
        rel = self._make_eval_asset("fixtures/_unit_tmp_valid.png")
        ok_case = _base_case(
            setup={
                "fixture": "seed-default",
                "binary_files": {"ir.png": rel},
                "extras": {"metrics": [{"device_id": "d1", "metric": "image", "value_file": rel}]},
            },
            turns=[{
                "user": "Check",
                "image_files": [rel],
                "mutate_before": {"metrics": [{"device_id": "d1", "metric": "image", "value_file": rel}]},
            }],
            runtime={"expect": [{"type": "message_count", "expected_min": 1}]},
        )
        self.assertEqual(validate.validate_case(ok_case), [])

        bad_case = _base_case(
            setup={"fixture": "seed-default", "binary_files": {"../bad.png": "../outside.png"}},
            turns=[{"user": "Check", "image_files": ["fixtures/missing_nope.png"]}],
            runtime={"expect": [{"type": "nonexistent_query_type"}]},
        )
        errs = validate.validate_case(bad_case)
        self.assertTrue(any("setup.binary_files" in e for e in errs))
        self.assertTrue(any("turns[0].image_files" in e for e in errs))
        self.assertTrue(any("runtime.expect[0]" in e for e in errs))

    def test_mirror_fingerprint_tracks_binary_images_and_runtime(self) -> None:
        en = _base_case(
            setup={"fixture": "seed-default", "binary_files": {"a.png": "fixtures/x.png"}},
            turns=[{"user": "en", "image_files": ["fixtures/y.png"]}],
            runtime={"wait_ms": 1000, "expect": []},
        )
        zh = _base_case(
            lang="zh",
            setup={"fixture": "seed-default", "binary_files": {"b.png": "fixtures/x.png"}},
            turns=[{"user": "zh", "image_files": []}],
        )
        fe, fz = check_mirror.fingerprint(en), check_mirror.fingerprint(zh)
        self.assertNotEqual(fe["setup_binary_files_keys"], fz["setup_binary_files_keys"])
        self.assertNotEqual(fe["turn_image_files"], fz["turn_image_files"])
        self.assertNotEqual(fe["has_runtime"], fz["has_runtime"])

    def test_resolve_device_id_and_state_query_pagination_override(self) -> None:
        self.assertEqual(state_query._list_fetch_path("/devices"), "/devices?limit=1000")
        self.assertEqual(state_query._list_fetch_path("/rules"), "/rules")

        class _FakeSrv:
            def __init__(self, direct_ok: bool):
                self.direct_ok = direct_ok
                self.gets: list[str] = []

            def get(self, path: str):
                self.gets.append(path)

                class _Resp:
                    def __init__(self, ok: bool, data: dict):
                        self.ok = ok
                        self.status_code = 200 if ok else 404
                        self.text = "ok" if ok else "not found"
                        self._data = data

                    def json(self):
                        return self._data

                if path == "/devices/coldroom-a-05":
                    return _Resp(self.direct_ok, {"device_id": "coldroom-a-05"})
                if path == "/devices?limit=1000":
                    return _Resp(True, {"devices": [{"device_id": "coldroom-a-06", "name": "Coldroom A Sensor 06"}]})
                return _Resp(False, {})

        srv_direct = _FakeSrv(direct_ok=True)
        self.assertEqual(seed._resolve_device_id(srv_direct, "coldroom-a-05"), "coldroom-a-05")
        self.assertEqual(srv_direct.gets, ["/devices/coldroom-a-05"])

        srv_fallback = _FakeSrv(direct_ok=False)
        self.assertEqual(seed._resolve_device_id(srv_fallback, "Coldroom A Sensor 06"), "coldroom-a-06")
        self.assertEqual(srv_fallback.gets, ["/devices/Coldroom%20A%20Sensor%2006", "/devices?limit=1000"])

    def test_ws_parallel_tool_call_tracker_with_call_ids_out_of_order(self) -> None:
        tracker = server._ToolCallTracker()
        tracker.on_start({
            "type": "ToolCallStart",
            "tool": "vision",
            "arguments": {"prompt": "inspect"},
            "round": 2,
            "callId": "tc-2-0",
        })
        tracker.on_start({
            "type": "ToolCallStart",
            "tool": "shell",
            "arguments": {"command": "neomind device list"},
            "round": 2,
            "callId": "tc-2-1",
        })
        # Out-of-order completion: tc-2-1 (shell) finishes BEFORE tc-2-0 (vision)
        # without swapping names/args, plus missing-callId legacy fallback recovers args.
        r_sh = tracker.on_end({
            "type": "ToolCallEnd",
            "tool": "shell",
            "result": {"exit_code": 0, "stdout": "ok"},
            "success": True,
            "round": 2,
            "callId": "tc-2-1",
        })
        r_vis = tracker.on_end({
            "type": "ToolCallEnd",
            "tool": "vision",
            "result": {"analysis": "smoke detected"},
            "success": True,
            "round": 2,
            "callId": "tc-2-0",
        })
        self.assertEqual(r_vis["name"], "vision")
        self.assertEqual(r_vis["arguments"], {"prompt": "inspect"})
        self.assertEqual(r_vis["result"], {"analysis": "smoke detected"})
        self.assertEqual(r_vis["tool_call_id"], "tc-2-0")
        self.assertEqual(r_sh["name"], "shell")
        self.assertEqual(r_sh["arguments"], {"command": "neomind device list"})
        self.assertEqual(r_sh["tool_call_id"], "tc-2-1")

    def test_ws_parallel_tool_call_tracker_fifo_fallback_without_call_id(self) -> None:
        tracker = server._ToolCallTracker()
        tracker.on_start({"tool": "shell", "arguments": {"command": "cmd-1"}, "round": 3})
        tracker.on_start({"tool": "shell", "arguments": {"command": "cmd-2"}, "round": 3})
        tracker.on_start({"tool": "vision", "arguments": {"prompt": "check"}, "round": 3})
        e_vis = tracker.on_end({"tool": "vision", "result": {"analysis": "ok"}, "success": True, "round": 3})
        e_sh1 = tracker.on_end({"tool": "shell", "result": {"exit_code": 0}, "success": True, "round": 3})
        e_sh2 = tracker.on_end({"tool": "shell", "result": {"exit_code": 0}, "success": True, "round": 3})
        self.assertEqual(e_vis["arguments"], {"prompt": "check"})
        self.assertEqual(e_sh1["arguments"], {"command": "cmd-1"})
        self.assertEqual(e_sh2["arguments"], {"command": "cmd-2"})

    def test_sandbox_fixtures_have_no_command_bearing_webhook_devices(self) -> None:
        for fname in ("sandbox-campus-80.json", "sandbox-factory-100.json"):
            data = __import__("json").loads((EVAL_DIR / "fixtures" / fname).read_text())
            cmd_types = {
                dt["device_type"]
                for dt in data.get("device_types", [])
                if dt.get("commands")
            }
            bad = [
                dev.get("device_id") or dev.get("id")
                for dev in data.get("devices", [])
                if dev.get("adapter_type") == "webhook" and dev.get("device_type") in cmd_types
            ]
            self.assertEqual(bad, [], f"{fname} has command-bearing webhook devices: {bad}")


if __name__ == "__main__":
    unittest.main()
