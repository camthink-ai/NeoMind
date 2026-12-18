import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import requests

EVAL_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(EVAL_DIR))
sys.path.insert(0, str(EVAL_DIR / "lib"))

import explore_chat  # noqa: E402
import explorer  # noqa: E402
import validate  # noqa: E402


class _FakeResp:
    def __init__(self, payload: dict, status_code: int = 200):
        self._payload = payload
        self.status_code = status_code
        self.ok = 200 <= status_code < 300
        self.text = json.dumps(payload)

    def json(self) -> dict:
        return self._payload


class _FakeServer:
    def __init__(self, mode: str = "clean"):
        self.mode = mode
        self._logs: list[str] = ["2026-12-17T10:00:00Z INFO server booted"]
        self._n = 0
        self._turns_in_session = 0

    def create_chat_session(self) -> str:
        self._n += 1
        self._turns_in_session = 0
        return f"fake-sess-{self._n}"

    def log_lines(self) -> list[str]:
        return list(self._logs)

    def chat(self, session_id: str, message: str, **kwargs) -> dict:
        self._turns_in_session += 1
        if kwargs.get("cancel_after_secs") is not None:
            if self.mode == "cancel_broken":
                return {
                    "response": "",
                    "tool_calls_stream": [],
                    "thinking_stream": "",
                    "generation_complete": False,
                    "cancelled": True,
                    "cancel_ack_received": False,
                    "cancel_auto_wake_suppressed": None,
                    "error": None,
                }
            return {
                "response": "",
                "tool_calls_stream": [],
                "thinking_stream": "",
                "generation_complete": False,
                "cancelled": True,
                "cancel_ack_received": True,
                "cancel_auto_wake_suppressed": True,
                "error": None,
            }

        if self.mode == "verbal_lie" and self._turns_in_session == 1:
            return {
                "response": "已为您成功创建新的规则 coldroom-02-high，阈值 4.0°C。",
                "tool_calls_stream": [
                    {"name": "shell", "arguments": {"command": "neomind device list"}, "result": "{\"ok\": true}", "success": True}
                ],
                "thinking_stream": "",
                "generation_complete": True,
                "error": None,
            }
        if self.mode == "empty_reply":
            return {
                "response": "",
                "tool_calls_stream": [],
                "thinking_stream": "t" * 2400,
                "generation_complete": True,
                "error": None,
            }
        if self.mode == "raw_json":
            return {
                "response": '{"device_id": "coldroom-02", "status": "ok", "threshold": 4.0}',
                "tool_calls_stream": [],
                "thinking_stream": "",
                "generation_complete": True,
                "error": None,
            }
        if self.mode == "vision_loop":
            return {
                "response": "视觉分析完成。",
                "tool_calls_stream": [
                    {"name": "vision", "arguments": {"images": ["x.jpg"], "question": "q1"}, "success": True},
                    {"name": "vision", "arguments": {"images": ["x.jpg"], "question": "q2"}, "success": True},
                    {"name": "vision", "arguments": {"images": ["x.jpg"], "question": "q3"}, "success": True},
                ],
                "thinking_stream": "",
                "generation_complete": True,
                "error": None,
            }
        if self.mode == "log_error":
            self._logs.append(
                "2026-12-17T10:01:00Z WARN stream_core: Mid-stream repetitive prose loop detected round=3 bytes=100 chars=50"
            )
        if self.mode == "judge_bug":
            return {
                "response": "FAKE_JUDGE_BUG checked devices.",
                "tool_calls_stream": [],
                "thinking_stream": "",
                "generation_complete": True,
                "error": None,
            }
        return {
            "response": f"已查到设备 real-01 当前 7.1°C（收到: {message[:20]}）。",
            "tool_calls_stream": [
                {"name": "shell", "arguments": {"command": "neomind device list"}, "result": "{\"exit_code\": 0}", "success": True}
            ],
            "thinking_stream": "",
            "generation_complete": True,
            "error": None,
        }


class ExplorerTests(unittest.TestCase):
    def test_personas_and_assets_exist_on_disk(self):
        zh = explorer.get_personas("all", "zh")
        en = explorer.get_personas("all", "en")
        both = explorer.get_personas("all", "both")
        self.assertEqual(len(zh), 8)
        self.assertEqual(len(en), 8)
        self.assertEqual(len(both), 16)

        eval_root = Path(__file__).resolve().parent.parent
        for p in explorer.PERSONAS:
            for _tidx, rels in p.turn_attachments.items():
                for rel in rels:
                    self.assertTrue((eval_root / rel).is_file(), f"missing persona asset {rel}")

    def test_sim_llm_client_http_adapters(self):
        with mock.patch.object(
            explorer.requests,
            "post",
            return_value=_FakeResp({"choices": [{"message": {"content": "Follow-up?"}}]}),
        ) as m_post:
            c = explorer.SimLLMClient(provider="openai", endpoint="http://127.0.0.1:8000", model="m1", api_key="k1")
            out = c.complete("sys", [{"role": "user", "content": "hi"}])
            self.assertEqual(out, "Follow-up?")
            self.assertEqual(m_post.call_args.args[0], "http://127.0.0.1:8000/v1/chat/completions")

        with mock.patch.object(
            explorer.requests,
            "post",
            return_value=_FakeResp({"content": [{"type": "text", "text": "Anthropic reply"}]}),
        ) as m_post:
            c = explorer.SimLLMClient(provider="anthropic", endpoint="https://api.anthropic.com/v1", model="c", api_key="k2")
            out = c.complete("sys", [{"role": "user", "content": "hi"}])
            self.assertEqual(out, "Anthropic reply")
            self.assertEqual(m_post.call_args.args[0], "https://api.anthropic.com/v1/messages")

        with mock.patch.object(
            explorer.requests,
            "post",
            return_value=_FakeResp({"candidates": [{"content": {"parts": [{"text": "Gemini reply"}]}}]}),
        ) as m_post:
            c = explorer.SimLLMClient(provider="gemini", model="gemini-2.5-flash", api_key="gk")
            out = c.complete("sys", [{"role": "user", "content": "hi"}])
            self.assertEqual(out, "Gemini reply")
            self.assertIn("models/gemini-2.5-flash:generateContent", m_post.call_args.args[0])
            self.assertEqual(m_post.call_args.kwargs["headers"]["x-goog-api-key"], "gk")
            self.assertNotIn("params", m_post.call_args.kwargs)

        local_c = explorer.SimLLMClient.from_env(endpoint="http://127.0.0.1:29375/v1", model="local")
        self.assertEqual(local_c.provider, "openai")

    def test_judge_lenient_json_fenced_parsing(self):
        fenced = "```json\n{\"verdict\": \"bug\", \"issues\": [{\"turn\": 2, \"severity\": \"high\", \"kind\": \"fabrication\", \"detail\": \"invented threshold\"}], \"summary\": \"Bad.\"}\n```"
        fake_client = mock.Mock()
        fake_client.provider = "openai"
        fake_client.complete.return_value = fenced
        persona = explorer.get_personas("vague_novice", "en")[0]
        res = explorer.judge_exploration_session(fake_client, persona, [{"user": "hi", "assistant_message": "ok", "tool_calls": []}])
        self.assertEqual(res["verdict"], "bug")
        self.assertEqual(len(res["issues"]), 1)

    def test_run_persona_session_cancel_and_bug_detection(self):
        sim = explorer.SimLLMClient(provider="mock")

        # 1. Clean impatient_interrupter session with valid cancel ack + clean turn 2
        p_cancel = explorer.get_personas("impatient_interrupter", "zh")[0]
        res_ok = explorer.run_persona_session(_FakeServer("clean"), p_cancel, sim, max_turns=4, judge_client=sim)
        self.assertFalse(res_ok["flagged"])
        self.assertTrue(res_ok["track_a"]["cancel_protocol_ok"])
        self.assertGreaterEqual(res_ok["turns_executed"], 2)

        # 2. Broken cancel ack -> flagged
        res_bad_cancel = explorer.run_persona_session(_FakeServer("cancel_broken"), p_cancel, sim, max_turns=3, judge_client=None)
        self.assertTrue(res_bad_cancel["flagged"])
        self.assertFalse(res_bad_cancel["track_a"]["cancel_protocol_ok"])

        # 3. Track A invariants: verbal_lie, empty_reply, raw_json, vision_loop, log_error
        p_vague = explorer.get_personas("vague_novice", "zh")[0]
        for mode, expected_kind in (
            ("verbal_lie", "turn_unverified_write_claim"),
            ("empty_reply", "turn_empty_reply"),
            ("raw_json", "reply_raw_json"),
            ("vision_loop", "turn_vision_same_image_loop"),
        ):
            r = explorer.run_persona_session(_FakeServer(mode), p_vague, sim, max_turns=2, judge_client=None)
            self.assertTrue(r["flagged"], mode)
            kinds = {f["kind"] for f in r["track_a"]["turn_findings"]}
            self.assertIn(expected_kind, kinds, mode)

        r_log = explorer.run_persona_session(_FakeServer("log_error"), p_vague, sim, max_turns=2, judge_client=None)
        self.assertTrue(r_log["flagged"])
        self.assertGreaterEqual(r_log["track_a"]["log_audit"]["error_count"], 1)

        # 4. Track B judge catches semantic bug even when Track A logs/turns look clean
        r_judge = explorer.run_persona_session(_FakeServer("judge_bug"), p_vague, sim, max_turns=2, judge_client=sim)
        self.assertTrue(r_judge["flagged"])
        self.assertEqual(r_judge["track_b_judge"]["verdict"], "bug")

    def test_write_exploration_report_and_repro_export(self):
        sim = explorer.SimLLMClient(provider="mock")
        p1 = explorer.get_personas("vague_novice", "zh")[0]
        p2 = explorer.get_personas("dirty_memory_contradictor", "en")[0]
        r1 = explorer.run_persona_session(_FakeServer("clean"), p1, sim, max_turns=4, judge_client=sim)
        r2 = explorer.run_persona_session(
            _FakeServer("verbal_lie"),
            p2,
            sim,
            max_turns=3,
            judge_client=sim,
            setup_files={"ops_policy.yaml": "coldroom_max_temp_c: 4.0\n"},
        )

        # Verify role orientation passed to sim_client.complete (starts & ends with "user",
        # simulated operator as "assistant", NeoMind reply as "user").
        seen_msgs: list[list[dict[str, str]]] = []
        orig_complete = sim.complete

        def spy_complete(sys_prompt, messages, **kwargs):
            seen_msgs.append(list(messages))
            return orig_complete(sys_prompt, messages, **kwargs)

        with mock.patch.object(sim, "complete", side_effect=spy_complete):
            explorer.run_persona_session(_FakeServer("clean"), p1, sim, max_turns=3, judge_client=None)
        self.assertGreaterEqual(len(seen_msgs), 1)
        for msgs in seen_msgs:
            self.assertEqual(msgs[0]["role"], "user")
            self.assertEqual(msgs[-1]["role"], "user")
            self.assertEqual(msgs[1]["role"], "assistant")

        # Turn completing naturally before cancel timer fired (cancelled=False) must NOT fail cancel protocol.
        p_cancel = explorer.get_personas("impatient_interrupter", "zh")[0]
        early_srv = _FakeServer("clean")
        with mock.patch.object(
            early_srv,
            "chat",
            side_effect=[
                {
                    "response": "已快速返回结果。",
                    "tool_calls_stream": [],
                    "thinking_stream": "",
                    "generation_complete": True,
                    "cancelled": False,
                    "cancel_ack_received": False,
                    "cancel_auto_wake_suppressed": None,
                    "error": None,
                },
                {
                    "response": "后续正常完成。",
                    "tool_calls_stream": [],
                    "thinking_stream": "",
                    "generation_complete": True,
                    "error": None,
                },
            ],
        ):
            r_early = explorer.run_persona_session(early_srv, p_cancel, sim, max_turns=2, judge_client=None)
        self.assertTrue(r_early["track_a"]["cancel_protocol_ok"])

        with tempfile.TemporaryDirectory() as tmp:
            summary = explorer.write_exploration_report([r1, r2], Path(tmp))
            self.assertEqual(summary["total_sessions"], 2)
            self.assertEqual(summary["flagged_sessions"], 1)
            self.assertEqual(len(summary["repro_cases"]), 1)
            self.assertTrue(Path(summary["summary_path"]).is_file())
            self.assertTrue(Path(summary["bug_report_path"]).is_file())
            repro = json.loads(Path(summary["repro_cases"][0]).read_text(encoding="utf-8"))
            self.assertEqual(repro["setup"]["files"].get("ops_policy.yaml"), "coldroom_max_temp_c: 4.0\n")
            self.assertEqual(validate.validate_case(repro), [])
            md = Path(summary["bug_report_path"]).read_text(encoding="utf-8")
            self.assertIn("BUG / FLAGGED", md)
            self.assertIn("PASS", md)
            self.assertIn("Root-Cause Failure Clusters", md)
            self.assertGreaterEqual(len(summary["clusters"]), 1)

    def test_generate_scenario_matrix_and_dynamic_sandbox_context(self):
        matrix = explorer.generate_scenario_matrix(count=60, lang="both", seed=42)
        self.assertEqual(len(matrix), 60)
        ids = {s["id"] for s in matrix}
        self.assertEqual(len(ids), 60)
        self.assertEqual(sum(1 for s in matrix if s["lang"] == "zh"), 30)
        self.assertEqual(sum(1 for s in matrix if s["lang"] == "en"), 30)
        self.assertTrue(any(s.get("interrupt_on_turn") == 0 for s in matrix))
        self.assertTrue(any(s.get("mid_turn_events") for s in matrix))

        eval_root = Path(__file__).resolve().parent.parent
        for s in matrix:
            for _tidx, rels in (s.get("turn_attachments") or {}).items():
                for rel in rels:
                    self.assertTrue((eval_root / rel).is_file(), f"missing asset {rel}")

        # Exercise DynamicSandboxContext real loopback sink + mid-turn events
        posts: list[tuple[str, dict]] = []

        class _StubSrv(_FakeServer):
            def post(self, path: str, body: dict):
                posts.append((path, body))
                return _FakeResp({"ok": True})

        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp) / "work"
            state_dir = Path(tmp) / "sink_state"
            work_dir.mkdir()
            stub_srv = _StubSrv("clean")
            ctx = explorer.DynamicSandboxContext(stub_srv, work_dir, state_dir=state_dir, seed_sandbox=False)
            try:
                scenario = {
                    "id": "sc-dyn-test",
                    "lang": "zh",
                    "title": "Dynamic Mid-Turn Event Test",
                    "goal": "Check webhook & workspace mutation",
                    "opening": "Check {sink_base}/external/erp-policy",
                    "behavior": "Verify output",
                    "turn_attachments": {},
                    "mid_turn_events": {
                        1: [
                            {"kind": "push_metric", "device": "coldroom-02", "metric": "temp_cal", "value": 9.8, "via_webhook": True},
                            {"kind": "write_file", "rel": "ops_policy.yaml", "content": "coldroom_max_temp_c: 3.0\n"},
                        ]
                    },
                }

                # Simulate an outbound webhook delivery during Turn 2
                orig_chat = stub_srv.chat

                def _chat_and_webhook(sid, msg, **kw):
                    if "ops_policy.yaml" not in msg and stub_srv._turns_in_session >= 1:
                        requests.post(f"{ctx.sink_base}/webhook/ops", json={"temp_cal": 9.8}, timeout=2)
                    return orig_chat(sid, msg, **kw)

                stub_srv.chat = _chat_and_webhook  # type: ignore[method-assign]
                sim = explorer.SimLLMClient(provider="mock")
                res = explorer.run_persona_session(stub_srv, scenario, sim, max_turns=3, judge_client=None, sandbox_ctx=ctx)
                self.assertIn(ctx.sink_base, res["turn_records"][0]["user"])
                self.assertEqual(len(res["turn_records"][1]["external_events_before"]), 2)
                self.assertEqual((work_dir / "ops_policy.yaml").read_text(encoding="utf-8"), "coldroom_max_temp_c: 3.0\n")
                self.assertGreaterEqual(len(res["sink_events"]), 1)
                self.assertEqual(posts[0][0], "/devices/coldroom-02/webhook")
            finally:
                ctx.close()

    def test_parallel_count_plumbing_and_resume(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "scale_out"
            rc1 = explore_chat.main([
                "--plumbing-only",
                "--count", "12",
                "--workers", "3",
                "--lang", "both",
                "--max-turns", "3",
                "--out-dir", str(out_dir),
            ])
            self.assertEqual(rc1, 0)
            summary1 = json.loads((out_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary1["total_sessions"], 12)
            jsonl_lines_1 = (out_dir / "sessions.jsonl").read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(jsonl_lines_1), 12)

            # Re-run with --resume -> skips all 12 and keeps exact count
            rc2 = explore_chat.main([
                "--plumbing-only",
                "--count", "12",
                "--workers", "3",
                "--lang", "both",
                "--max-turns", "3",
                "--resume",
                "--out-dir", str(out_dir),
            ])
            self.assertEqual(rc2, 0)
            jsonl_lines_2 = (out_dir / "sessions.jsonl").read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(jsonl_lines_2), 12)

            # Resuming with a narrower scenario subset ignores stale unrelated keys.
            sub = explorer.get_personas("vague_novice", "zh")
            prior, rem = explore_chat._partition_resume(sub, out_dir, True)
            self.assertEqual(prior, {})
            self.assertEqual(len(rem), 1)

            # Non-resume run truncates stale sessions.jsonl instead of duplicating lines.
            rc3 = explore_chat.main([
                "--plumbing-only",
                "--personas", "vague_novice",
                "--lang", "zh",
                "--max-turns", "2",
                "--out-dir", str(out_dir),
            ])
            self.assertEqual(rc3, 0)
            jsonl_lines_3 = (out_dir / "sessions.jsonl").read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(jsonl_lines_3), 1)

    def test_sink_rule_normalization_and_reset(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp) / "work"
            state_dir = Path(tmp) / "state"
            work_dir.mkdir()
            ctx = explorer.DynamicSandboxContext(_FakeServer("clean"), work_dir, state_dir=state_dir, seed_sandbox=False)
            try:
                ctx.seed_info = {"setup_files": {"ops_policy.yaml": "coldroom_max_temp_c: 4.0\n"}}
                (work_dir / "ops_policy.yaml").write_text("coldroom_max_temp_c: 9.0\n", encoding="utf-8")
                applied = ctx.apply_external_event({"kind": "set_sink_rule", "path": "webhook/ops", "status": 502, "delay": -2.0})
                self.assertEqual(applied["path"], "/webhook/ops")
                rules = json.loads((state_dir / "sink_rules.json").read_text(encoding="utf-8"))
                self.assertEqual(rules["/webhook/ops"]["delay"], 0.0)
                ctx.reset_sink_rules()
                ctx.reset_workspace_files()
                rules_reset = json.loads((state_dir / "sink_rules.json").read_text(encoding="utf-8"))
                self.assertNotIn("/webhook/ops", rules_reset)
                self.assertEqual((work_dir / "ops_policy.yaml").read_text(encoding="utf-8"), "coldroom_max_temp_c: 4.0\n")
            finally:
                ctx.close()

    def test_partition_resume_retries_error_stubs_and_repairs_newline(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            p_ok = {"id": "vague_novice", "lang": "zh"}
            p_err = {"id": "skeptic_verifier", "lang": "en"}
            ok_rec = {"persona_id": "vague_novice", "lang": "zh", "stop_reason": "done"}
            err_rec = {"persona_id": "skeptic_verifier", "lang": "en", "stop_reason": "error: TimeoutError: boom"}
            # Simulate crash mid-write leaving no trailing newline.
            (out_dir / "sessions.jsonl").write_text(
                json.dumps(ok_rec) + "\n" + json.dumps(err_rec),
                encoding="utf-8",
            )
            prior, rem = explore_chat._partition_resume([p_ok, p_err], out_dir, True)
            self.assertIn(("vague_novice", "zh"), prior)
            self.assertNotIn(("skeptic_verifier", "en"), prior)
            self.assertEqual(rem, [p_err])
            self.assertTrue((out_dir / "sessions.jsonl").read_bytes().endswith(b"\n"))


if __name__ == "__main__":
    unittest.main()
