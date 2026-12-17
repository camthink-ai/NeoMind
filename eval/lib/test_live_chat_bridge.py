import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

EVAL_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(EVAL_DIR))
sys.path.insert(0, str(EVAL_DIR / "lib"))

import live_chat_bridge  # noqa: E402
import validate  # noqa: E402


class _FakeHttpResp:
    def __init__(self, payload: dict, status_code: int = 200):
        self._payload = payload
        self.status_code = status_code
        self.ok = 200 <= status_code < 300
        self.text = json.dumps(payload)

    def json(self) -> dict:
        return self._payload


class LiveChatBridgeTests(unittest.TestCase):
    def test_new_session_say_audit_and_harvest_roundtrip(self):
        with tempfile.TemporaryDirectory() as tmp:
            state_dir = Path(tmp) / "bridge"
            work_dir = Path(tmp) / "neomind Application Support x"
            (work_dir / "reports").mkdir(parents=True)
            (work_dir / "reports" / "shift_audit.md").write_text("temp_cal=7.1C", encoding="utf-8")
            log_path = state_dir / "server.log"
            state_dir.mkdir(parents=True)
            (state_dir / "sessions").mkdir()
            log_path.write_text("2026-12-17T10:00:00Z INFO booted\n", encoding="utf-8")

            state = {
                "server_pid": 999999,
                "port": 19375,
                "api_base": "http://127.0.0.1:19375/api",
                "api_key": "nm_test_key_123456",
                "work_dir": str(work_dir),
                "log_path": str(log_path),
            }
            (state_dir / "state.json").write_text(json.dumps(state), encoding="utf-8")

            def fake_post(url: str, json=None, headers=None, timeout=None):
                if url.endswith("/sessions"):
                    return _FakeHttpResp({"data": {"sessionId": "sess-live-1"}})
                return _FakeHttpResp({})

            def fake_get(url: str, headers=None, timeout=None):
                if url.endswith("/history"):
                    return _FakeHttpResp({"data": {"messages": []}})
                if url.endswith("/devices"):
                    return _FakeHttpResp({"data": {"devices": [{"id": "coldroom-02"}]}})
                if url.endswith("/rules"):
                    return _FakeHttpResp({"data": {"rules": [{"id": "r1", "name": "prod-coldroom-01-high", "enabled": True, "condition": {"source": "device:coldroom-01:temp_cal", "operator": "greater_than", "threshold": 4.0}}]}})
                if url.endswith("/dashboards"):
                    return _FakeHttpResp({"data": {"dashboards": [{"name": "Factory Ops Board", "components": [{"id": "w-coldroom-01"}]}]}})
                return _FakeHttpResp({"status": "ok"})

            def fake_ws_chat(**kwargs):
                # Append a clean server log line during the turn
                with log_path.open("a", encoding="utf-8") as fh:
                    fh.write("2026-12-17T10:01:00Z INFO handled chat turn\n")
                if kwargs.get("cancel_after_secs") is not None:
                    return {
                        "response": "",
                        "tool_calls_stream": [],
                        "thinking_stream": "",
                        "processing_time_ms": 120,
                        "error": None,
                        "generation_complete": False,
                        "cancelled": True,
                        "cancel_ack_received": True,
                        "cancel_auto_wake_suppressed": True,
                    }
                return {
                    "response": "已为您成功创建新的规则 bad-rule-id。",
                    "tool_calls_stream": [
                        {"name": "shell", "arguments": {"command": "neomind device list"}, "result": "{\"exit_code\": 0}", "success": True}
                    ],
                    "thinking_stream": "thinking...",
                    "processing_time_ms": 450,
                    "error": None,
                    "generation_complete": True,
                }

            with (
                mock.patch.object(live_chat_bridge.requests, "post", side_effect=fake_post),
                mock.patch.object(live_chat_bridge.requests, "get", side_effect=fake_get),
                mock.patch.object(live_chat_bridge.server_mod, "_ws_chat", side_effect=fake_ws_chat),
            ):
                rc_new = live_chat_bridge.main(["new-session", "--state-dir", str(state_dir), "--name", "s1"])
                self.assertEqual(rc_new, 0)

                rc_say1 = live_chat_bridge.main([
                    "say",
                    "--state-dir", str(state_dir),
                    "--session", "sess-live-1",
                    "--message", "帮我创建冷库规则",
                ])
                self.assertEqual(rc_say1, 0)

                rc_say2 = live_chat_bridge.main([
                    "say",
                    "--state-dir", str(state_dir),
                    "--session", "sess-live-1",
                    "--message", "全量巡检",
                    "--cancel-after", "1.0",
                ])
                self.assertEqual(rc_say2, 0)

                rc_audit = live_chat_bridge.main([
                    "audit",
                    "--state-dir", str(state_dir),
                    "--session", "sess-live-1",
                ])
                self.assertEqual(rc_audit, 0)

                harv_dir = Path(tmp) / "harv"
                rc_harv = live_chat_bridge.main([
                    "harvest",
                    "--state-dir", str(state_dir),
                    "--session", "sess-live-1",
                    "--case-id", "zh-live-bug-demo",
                    "--out-dir", str(harv_dir),
                ])
                self.assertEqual(rc_harv, 0)

            srec = json.loads((state_dir / "sessions" / "sess-live-1.json").read_text(encoding="utf-8"))
            self.assertEqual(len(srec["turn_records"]), 2)
            self.assertTrue(srec["turn_records"][1]["cancel_ack_received"])

            case_file = harv_dir / "live-bug-demo.json"
            self.assertTrue(case_file.is_file())
            self.assertEqual(validate.validate_case(json.loads(case_file.read_text(encoding="utf-8"))), [])
            audit_obj = json.loads((harv_dir / "live-bug-demo.audit.json").read_text(encoding="utf-8"))
            self.assertGreaterEqual(audit_obj["error_count"], 1)


if __name__ == "__main__":
    unittest.main()
