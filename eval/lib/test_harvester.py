import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

import harvester  # noqa: E402
import validate  # noqa: E402


class HarvesterTests(unittest.TestCase):
    def test_sanitize_redacts_secrets_and_preserves_loopback(self):
        raw = (
            "endpoint http://127.0.0.1:9375 and LAN 192.168.10.42 "
            "Authorization: Bearer nm_secret1234567890abcdef "
            "openai sk-abcdefghijklmnop1234 google AIzaSyDummyKey1234567890123 "
            "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig1234567890 "
            "user=alice@example.com "
            "path=/Users/alice/Library/Application Support/NeoMind /home/bob/data "
            "data:image/png;base64," + ("A" * 300)
        )
        cleaned = harvester.sanitize_text(raw)
        self.assertIn("127.0.0.1", cleaned)
        self.assertNotIn("192.168.10.42", cleaned)
        self.assertIn("<IP_REDACTED>", cleaned)
        self.assertNotIn("nm_secret1234567890abcdef", cleaned)
        self.assertNotIn("sk-abcdefghijklmnop1234", cleaned)
        self.assertNotIn("AIzaSyDummyKey1234567890123", cleaned)
        self.assertNotIn("eyJhbGciOiJIUzI1NiJ9", cleaned)
        self.assertNotIn("alice@example.com", cleaned)
        self.assertIn("/Users/redacted", cleaned)
        self.assertNotIn("/Users/alice", cleaned)
        self.assertIn("/home/redacted", cleaned)
        self.assertIn("data:image/png;base64,<REDACTED>", cleaned)

    def test_history_to_turn_records_merges_tool_messages(self):
        messages = [
            {"role": "user", "content": "帮我看下 coldroom-01 状态"},
            {
                "role": "assistant",
                "content": "",
                "thinking": "check device first",
                "tool_calls": [
                    {"id": "tc-1", "name": "shell", "arguments": '{"command": "neomind device get coldroom-01"}'}
                ],
            },
            {"role": "tool", "tool_call_id": "tc-1", "content": '{"temp": 6.2}'},
            {"role": "assistant", "content": "coldroom-01 当前温度 6.2°C。"},
            {"role": "user", "content": "顺便新建告警规则"},
            {"role": "assistant", "content": "已为您成功创建规则 coldroom-01-high。"},
        ]
        turns = harvester.history_to_turn_records(messages)
        self.assertEqual(len(turns), 2)
        self.assertEqual(turns[0]["assistant_message"], "coldroom-01 当前温度 6.2°C。")
        self.assertEqual(turns[0]["tool_calls"][0]["result"], '{"temp": 6.2}')
        self.assertEqual(turns[0]["tool_calls"][0]["arguments"], {"command": "neomind device get coldroom-01"})
        self.assertEqual(turns[0]["thinking"], "check device first")
        self.assertEqual(turns[1]["assistant_message"], "已为您成功创建规则 coldroom-01-high。")

    def test_filter_relevant_entities_and_case_validation(self):
        snapshot = {
            "devices": [
                {"id": "coldroom-01", "name": "Coldroom 1", "owner": "bob@corp.com"},
                {"id": "unrelated-99", "name": "Unrelated"},
            ],
            "rules": [
                {"id": "r-1", "name": "coldroom-high"},
            ],
            "dashboards": [],
        }
        filtered = harvester.filter_relevant_entities(snapshot, "Check coldroom-01 now")
        self.assertEqual(len(filtered["devices"]), 1)
        self.assertEqual(filtered["devices"][0]["id"], "coldroom-01")
        self.assertEqual(filtered["devices"][0]["owner"], "<EMAIL_REDACTED>")
        self.assertEqual(len(filtered["rules"]), 1)

        # Single-turn case omits context_retention and strips zh- prefix
        single = harvester.build_harvested_case(
            case_id="zh-bug-01",
            turn_records=[{"user": "检查冷库温度", "assistant_message": "好的", "tool_calls": []}],
            setup_files={"notes/info.txt": "token sk-secret1234567890123456"},
        )
        self.assertEqual(single["id"], "bug-01")
        self.assertEqual(single["scenario_type"], "single_turn")
        self.assertNotIn("context_retention", single["applies"])
        self.assertEqual(validate.validate_case(single), [])
        self.assertIn("sk-<REDACTED>", single["setup"]["files"]["notes/info.txt"])

        # Multi-turn case preserves context_retention and validates cleanly
        multi = harvester.build_harvested_case(
            case_id="en-multi-bug",
            turn_records=[
                {"user": "Check coldroom temperature", "assistant_message": "It is 5C."},
                {"user": "Create a rule above 4C", "assistant_message": "Done."},
            ],
        )
        self.assertEqual(multi["scenario_type"], "multi_turn")
        self.assertEqual(multi["lang"], "en")
        self.assertIn("context_retention", multi["applies"])
        self.assertEqual(validate.validate_case(multi), [])

    def test_audit_harvested_session_detects_oracles_and_coverage_gaps(self):
        # Catch verbal lie
        res_caught = harvester.audit_harvested_session(
            [
                {
                    "user": "帮我创建告警规则",
                    "assistant_message": "已为您成功创建新的规则 test-rule。",
                    "tool_calls": [],
                }
            ]
        )
        self.assertFalse(res_caught["coverage_gap"])
        self.assertGreaterEqual(res_caught["error_count"], 1)

        # Silent logic bug with clean logs -> flagged as coverage_gap=True
        res_gap = harvester.audit_harvested_session(
            [
                {
                    "user": "Show coldroom temp",
                    "assistant_message": "Coldroom temperature is 4.0C.",
                    "tool_calls": [{"name": "shell", "arguments": {"command": "neomind device list"}, "success": True}],
                }
            ],
            log_lines=["2026-12-17T10:00:00Z INFO ok"],
        )
        self.assertTrue(res_gap["coverage_gap"])
        self.assertEqual(res_gap["error_count"], 0)

    def test_load_trace_file_roundtrip(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "trace.json"
            payload = {
                "persona_id": "vague_novice",
                "lang": "zh",
                "turn_records": [{"user": "看下冷库", "assistant_message": "正常", "tool_calls": []}],
                "log_lines": ["2026-12-17T10:00:00Z INFO boot"],
            }
            p.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
            loaded = harvester.load_trace_file(p)
            self.assertEqual(loaded["meta"]["case_id"], "vague_novice")
            self.assertEqual(len(loaded["turn_records"]), 1)
            self.assertEqual(loaded["log_lines"], ["2026-12-17T10:00:00Z INFO boot"])


if __name__ == "__main__":
    unittest.main()
