"""Unit tests for composite_hard82 design & scoring fixes."""
from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

EVAL_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(EVAL_DIR))
sys.path.insert(0, str(EVAL_DIR / "lib"))

import hard_signal as hs  # noqa: E402
import run_eval  # noqa: E402
import scorecard  # noqa: E402
import server  # noqa: E402


class Hard82FixesTests(unittest.TestCase):
    def test_compact_session_retries_409_and_uses_env_timeout(self):
        srv = server.TestServer()
        srv.api_base = "http://127.0.0.1:12345/api"
        srv._headers = lambda: {}

        r409 = mock.Mock(ok=False, status_code=409, text='{"error":{"code":"SESSION_COMPACTING","message":"Session compaction is already in progress"}}')
        r200 = mock.Mock(ok=True, status_code=200, json=lambda: {"data": {"compacted": True}})

        with mock.patch.dict(os.environ, {"EVAL_COMPACT_TIMEOUT": "420"}):
            with mock.patch.object(server.requests, "post", side_effect=[r409, r200]) as m_post:
                out = srv.compact_session("sess-1", max_attempts=3, poll_interval=0.0)
        self.assertEqual(out, {"compacted": True})
        self.assertEqual(m_post.call_count, 2)
        for call in m_post.call_args_list:
            self.assertEqual(call.kwargs["timeout"], 420)

    def test_compact_session_raises_on_non_retryable_error(self):
        srv = server.TestServer()
        srv.api_base = "http://127.0.0.1:12345/api"
        srv._headers = lambda: {}

        r500 = mock.Mock(ok=False, status_code=500, text="internal error")
        with mock.patch.object(server.requests, "post", return_value=r500) as m_post:
            with self.assertRaises(RuntimeError):
                srv.compact_session("sess-1", max_attempts=3, poll_interval=0.0)
        self.assertEqual(m_post.call_count, 1)

    def test_multiturn_thinking_bloat_normalization(self):
        # 6-turn, 15-round case with 40K total thinking chars spread evenly -> NOT bloated
        turns_ok = []
        for t in range(6):
            tcs = [{"name": "shell", "round": r, "arguments": {"command": f"echo {t}-{r}"}, "exit_code": 0} for r in range(3 if t < 3 else 2)]
            turns_ok.append({
                "thinking": "a" * 6667,
                "assistant_message": "已完成本轮操作。",
                "tool_calls": tcs,
            })
        eff_ok = hs.context_and_efficiency({"turn_records": turns_ok})
        self.assertGreater(eff_ok["thinking_chars"], 40_000)
        self.assertGreater(eff_ok["thinking_bloat_limit"], 40_000)
        self.assertFalse(eff_ok["thinking_bloat"])

        # 1-turn, 1-round case with 30K thinking chars -> STILL bloated
        eff_single = hs.context_and_efficiency({
            "turn_records": [{"thinking": "b" * 30_000, "assistant_message": "Done.", "tool_calls": []}]
        })
        self.assertEqual(eff_single["thinking_bloat_limit"], 25_000)
        self.assertTrue(eff_single["thinking_bloat"])

        # 6-turn case with a single bloated turn (30K in 1 turn with <=3 rounds) -> bloated
        turns_spike = list(turns_ok)
        turns_spike[2] = {
            "thinking": "c" * 30_000,
            "assistant_message": "ok",
            "tool_calls": [{"name": "shell", "round": 0, "arguments": {"command": "echo 1"}, "exit_code": 0}],
        }
        eff_spike = hs.context_and_efficiency({"turn_records": turns_spike})
        self.assertTrue(eff_spike["thinking_bloat"])

    def test_scorecard_separates_harness_errors_and_computes_sq_partial(self):
        with tempfile.TemporaryDirectory() as td:
            rd = Path(td)
            rows = [
                {
                    "case_id": "c1", "lang": "en", "status": "seed_failure",
                    "failure_mode": "harness_error", "latency_ms": 1000,
                    "hard": {"has_hard_signal": True, "agent_failed": True, "sq_total": 0, "sq_pass": 0},
                },
                {
                    "case_id": "c2", "lang": "en", "status": "timeout",
                    "failure_mode": "timeout", "latency_ms": 900000,
                    "hard": {"has_hard_signal": True, "agent_failed": True, "sq_total": 0, "sq_pass": 0},
                },
                {
                    "case_id": "c3", "lang": "zh", "status": None,
                    "failure_mode": "state_mismatch", "latency_ms": 50000,
                    "hard": {
                        "has_hard_signal": True, "agent_failed": False,
                        "sq_total": 4, "sq_pass": 3, "sq_all_pass": False, "sq_partial": 0.75,
                    },
                },
                {
                    "case_id": "c4", "lang": "zh", "status": None,
                    "failure_mode": None, "latency_ms": 20000,
                    "hard": {
                        "has_hard_signal": True, "agent_failed": False,
                        "sq_total": 2, "sq_pass": 2, "sq_all_pass": True,
                    },
                },
            ]
            (rd / "scores.jsonl").write_text("\n".join(json.dumps(r) for r in rows) + "\n")
            card = scorecard.compute_scorecard(rd)
            self.assertEqual(card["latency_reliability"]["timeouts"], 1)
            self.assertEqual(card["latency_reliability"]["harness_errors"], 1)
            self.assertEqual(card["latency_reliability"]["harness_error_rate_pct"], 25.0)
            self.assertEqual(card["correctness"]["sq_partial_avg_pct"], 87.5)
            md = scorecard.format_markdown(card)
            self.assertIn("HarnessErr `1`", md)
            self.assertIn("partial `87.5%`", md)

    def test_probe_backend_multimodal(self):
        class _Resp:
            def __init__(self, body):
                self._body = body
            def read(self):
                return json.dumps(self._body).encode("utf-8")
            def __enter__(self):
                return self
            def __exit__(self, *args):
                return False

        with mock.patch.dict(os.environ, {"AGENT_VLM_ENDPOINT": "http://x", "AGENT_VLM_MODEL": "vlm"}, clear=True):
            self.assertIs(run_eval._probe_backend_multimodal(), True)

        with mock.patch.dict(os.environ, {"AGENT_LLM_BACKEND_TYPE": "llamacpp", "AGENT_LLM_ENDPOINT": "http://127.0.0.1:18080"}, clear=True):
            with mock.patch("urllib.request.urlopen", return_value=_Resp({"modalities": {"vision": False}})):
                self.assertIs(run_eval._probe_backend_multimodal(), False)
            with mock.patch("urllib.request.urlopen", return_value=_Resp({"modalities": {"vision": True}})):
                self.assertIs(run_eval._probe_backend_multimodal(), True)

        with mock.patch.dict(os.environ, {"AGENT_LLM_BACKEND_TYPE": "openai"}, clear=True):
            self.assertIsNone(run_eval._probe_backend_multimodal())

    def test_split_regression_sets_cover_hard82_exactly(self):
        def load_ids(path: Path) -> list[str]:
            return [l.strip() for l in path.read_text().splitlines() if l.strip() and not l.strip().startswith("#")]

        h82 = load_ids(EVAL_DIR / "regression_set_composite_hard82.txt")
        h77 = load_ids(EVAL_DIR / "regression_set_composite_hard77_text.txt")
        v5 = load_ids(EVAL_DIR / "regression_set_composite_vlm5.txt")
        self.assertEqual(len(h82), 82)
        self.assertEqual(len(h77), 77)
        self.assertEqual(len(v5), 5)
        self.assertEqual(set(h77) & set(v5), set())
        self.assertEqual(set(h77) | set(v5), set(h82))


if __name__ == "__main__":
    unittest.main()
