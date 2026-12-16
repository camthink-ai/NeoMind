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


if __name__ == "__main__":
    unittest.main()
