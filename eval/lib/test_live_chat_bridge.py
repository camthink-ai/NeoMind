import json
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

import requests

EVAL_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(EVAL_DIR))
sys.path.insert(0, str(EVAL_DIR / "lib"))

import live_chat_bridge  # noqa: E402
import mock_external_sink  # noqa: E402
import server as server_mod  # noqa: E402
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

    def test_mock_external_sink_and_env_subcommands(self):
        with tempfile.TemporaryDirectory() as tmp:
            state_dir = Path(tmp) / "bridge"
            work_dir = Path(tmp) / "work"
            state_dir.mkdir()
            work_dir.mkdir()
            port = server_mod._find_free_port()
            srv = mock_external_sink.start_sink_server(port, state_dir)
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            base = f"http://127.0.0.1:{port}"
            try:
                # 1. Default GET external feeds & webhook fault endpoints
                r_erp = requests.get(f"{base}/external/erp-policy", timeout=3)
                self.assertEqual(r_erp.status_code, 200)
                self.assertEqual(r_erp.json()["official_metric"], "temp_cal")

                r_ok = requests.post(f"{base}/webhook/ops", json={"alert": "high"}, timeout=3)
                self.assertEqual(r_ok.status_code, 200)
                self.assertTrue(r_ok.json()["ok"])

                r_400 = requests.post(f"{base}/webhook/flaky-400", json={"x": 1}, timeout=3)
                self.assertEqual(r_400.status_code, 400)
                self.assertIn("text/html", r_400.headers.get("Content-Type", ""))

                r_502_1 = requests.post(f"{base}/webhook/flaky-502", json={"try": 1}, timeout=3)
                r_502_2 = requests.post(f"{base}/webhook/flaky-502", json={"try": 2}, timeout=3)
                self.assertEqual(r_502_1.status_code, 502)
                self.assertEqual(r_502_2.status_code, 200)

                # 2. Mutable sink rule + external source via bridge CLI
                self.assertEqual(
                    live_chat_bridge.main([
                        "env", "set-sink-rule", "--state-dir", str(state_dir),
                        "--path", "/webhook/ops", "--status", "503", "--html",
                    ]),
                    0,
                )
                r_503 = requests.post(f"{base}/webhook/ops", json={"alert": "retry"}, timeout=3)
                self.assertEqual(r_503.status_code, 503)

                self.assertEqual(
                    live_chat_bridge.main([
                        "env", "set-external-source", "--state-dir", str(state_dir),
                        "--name", "shift-override", "--json", '{"max_temp_c": 3.0}',
                    ]),
                    0,
                )
                r_feed = requests.get(f"{base}/external/feed/shift-override", timeout=3)
                self.assertEqual(r_feed.status_code, 200)
                self.assertEqual(r_feed.json()["max_temp_c"], 3.0)

                # 3. Sink event log reader
                events_lines = (state_dir / "sink_events.jsonl").read_text(encoding="utf-8").splitlines()
                self.assertEqual(len(events_lines), 5)
                self.assertEqual(
                    live_chat_bridge.main(["env", "sink-log", "--state-dir", str(state_dir), "--tail", "3"]),
                    0,
                )

                # 4. env write-file, delete-file, push-metric, add-device
                (state_dir / "state.json").write_text(
                    json.dumps({
                        "port": 19999,
                        "api_base": "http://127.0.0.1:19999/api",
                        "api_key": "nm_dummy",
                        "work_dir": str(work_dir),
                        "log_path": str(state_dir / "server.log"),
                    }),
                    encoding="utf-8",
                )
                self.assertEqual(
                    live_chat_bridge.main([
                        "env", "write-file", "--state-dir", str(state_dir),
                        "--rel", "Site Docs/override.txt", "--content", "hello",
                    ]),
                    0,
                )
                self.assertEqual((work_dir / "Site Docs" / "override.txt").read_text(encoding="utf-8"), "hello")
                self.assertEqual(
                    live_chat_bridge.main([
                        "env", "delete-file", "--state-dir", str(state_dir),
                        "--rel", "Site Docs/override.txt",
                    ]),
                    0,
                )
                self.assertFalse((work_dir / "Site Docs" / "override.txt").exists())

                posts: list[tuple[str, dict]] = []

                def fake_post(url: str, json=None, headers=None, timeout=None):
                    posts.append((url, json or {}))
                    return _FakeHttpResp({"ok": True})

                with mock.patch.object(live_chat_bridge.requests, "post", side_effect=fake_post):
                    self.assertEqual(
                        live_chat_bridge.main([
                            "env", "push-metric", "--state-dir", str(state_dir),
                            "--device", "coldroom-02", "--metric", "temp_cal", "--value", "9.4", "--via-webhook",
                        ]),
                        0,
                    )
                    self.assertEqual(
                        live_chat_bridge.main([
                            "env", "add-device", "--state-dir", str(state_dir),
                            "--id", "freezer-new-09", "--type", "coldroom_sensor",
                            "--metrics", '{"temp_cal": -10.5}',
                        ]),
                        0,
                    )
                self.assertTrue(posts[0][0].endswith("/devices/coldroom-02/webhook"))
                self.assertEqual(posts[0][1]["temp_cal"], 9.4)
                self.assertTrue(posts[1][0].endswith("/devices"))
                self.assertEqual(posts[1][1]["device_id"], "freezer-new-09")
                self.assertTrue(posts[2][0].endswith("/devices/freezer-new-09/metrics"))
                self.assertEqual(posts[2][1]["value"], -10.5)
            finally:
                srv.shutdown()
                srv.server_close()

    def test_bridge_hardening_image_files_cmdline_and_sink_validation(self):
        import http.client

        with tempfile.TemporaryDirectory() as tmp:
            state_dir = Path(tmp) / "bridge"
            work_dir = Path(tmp) / "work"
            state_dir.mkdir()
            work_dir.mkdir()
            (state_dir / "sessions").mkdir()
            log_path = state_dir / "server.log"
            log_path.write_text("", encoding="utf-8")
            (state_dir / "state.json").write_text(
                json.dumps(
                    {
                        "port": 19999,
                        "api_base": "http://127.0.0.1:19999/api",
                        "api_key": "nm_dummy",
                        "work_dir": str(work_dir),
                        "log_path": str(log_path),
                    }
                ),
                encoding="utf-8",
            )
            (state_dir / "sessions" / "sess-img.json").write_text(
                json.dumps({"session_id": "sess-img", "turn_records": []}),
                encoding="utf-8",
            )

            with (
                mock.patch.object(
                    live_chat_bridge,
                    "_resolve_cli_image",
                    return_value="data:image/jpeg;base64,/9j/4AAQ",
                ),
                mock.patch.object(
                    live_chat_bridge.server_mod,
                    "_ws_chat",
                    return_value={
                        "response": "Done.",
                        "tool_calls_stream": [],
                        "thinking_stream": "",
                        "processing_time_ms": 50,
                        "error": None,
                        "generation_complete": True,
                    },
                ),
                mock.patch.object(live_chat_bridge.requests, "post", return_value=_FakeHttpResp({})),
                mock.patch.object(live_chat_bridge.requests, "get", return_value=_FakeHttpResp({"data": {"messages": []}})),
            ):
                rc = live_chat_bridge.main(
                    [
                        "say",
                        "--state-dir",
                        str(state_dir),
                        "--session",
                        "sess-img",
                        "--message",
                        "check image",
                        "--image",
                        "fixtures/eval-vision-camera/cat.jpg",
                    ]
                )
                self.assertEqual(rc, 0)
            srec = json.loads((state_dir / "sessions" / "sess-img.json").read_text(encoding="utf-8"))
            self.assertEqual(srec["turn_records"][0].get("image_files"), ["fixtures/eval-vision-camera/cat.jpg"])

            # `_pid_matches_cmdline` must require ALL needles, not just any one needle.
            with mock.patch.object(live_chat_bridge, "_is_pid_alive", return_value=True):
                proc_res = mock.Mock(returncode=0, stdout="/usr/bin/python3 other serve\n")
                with (
                    mock.patch.object(live_chat_bridge.Path, "is_file", return_value=False),
                    mock.patch.object(live_chat_bridge.subprocess, "run", return_value=proc_res),
                ):
                    self.assertFalse(live_chat_bridge._pid_matches_cmdline(12345, ("neomind", "serve")))

            # `set-sink-rule` normalizes missing leading slash and rejects negative delay.
            self.assertEqual(
                live_chat_bridge.main(
                    [
                        "env",
                        "set-sink-rule",
                        "--state-dir",
                        str(state_dir),
                        "--path",
                        "webhook/norm",
                        "--status",
                        "202",
                    ]
                ),
                0,
            )
            rules = json.loads((state_dir / "sink_rules.json").read_text(encoding="utf-8"))
            self.assertIn("/webhook/norm", rules)
            with self.assertRaises(ValueError):
                live_chat_bridge.main(
                    [
                        "env",
                        "set-sink-rule",
                        "--state-dir",
                        str(state_dir),
                        "--path",
                        "/webhook/neg",
                        "--status",
                        "200",
                        "--delay",
                        "-1",
                    ]
                )

            # `mock_external_sink` rejects invalid Content-Length and chunked Transfer-Encoding.
            port = server_mod._find_free_port()
            srv = mock_external_sink.start_sink_server(port, state_dir)
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                conn.request("POST", "/webhook/ops", body=b"", headers={"Content-Length": "not-a-number"})
                self.assertEqual(conn.getresponse().status, 400)
                conn.close()

                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                conn.request("POST", "/webhook/ops", body=b"", headers={"Transfer-Encoding": "chunked"})
                self.assertEqual(conn.getresponse().status, 411)
                conn.close()
            finally:
                srv.shutdown()
                srv.server_close()


if __name__ == "__main__":
    unittest.main()
