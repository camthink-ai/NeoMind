import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

import log_audit  # noqa: E402
import report  # noqa: E402


class LogAuditTests(unittest.TestCase):
    def test_detects_all_log_red_flags(self):
        lines = [
            '2026-12-10T06:54:55Z WARN neomind_agent::llm_backends::backends::think_filter: think_filter_strip: repaired think markers misrouted into the content channel markers_stripped=3 chars_reclassified=0',
            '2026-12-10T06:54:55Z INFO neomind_agent::agent::streaming::stream_core: Same-op resume: preferring known Operation result tool=shell operation_id=op-123 fingerprint=shell|bash /tmp/x.sh',
            '2026-12-10T06:55:27Z INFO neomind_agent::agent::streaming::stream_core: Same-op resume: preferring known Operation result tool=shell operation_id=op-123 fingerprint=shell|bash /tmp/x.sh',
            '2026-12-10T06:55:27Z INFO neomind_agent::agent::streaming::stream_core: [streaming] loop-steering hint injected (streak 2 of \'bash x\', errors=true)',
            '2026-12-10T06:55:27Z WARN neomind_agent::agent::streaming::stream_core: Mid-stream repetitive prose loop detected — aborting stream early round=12 bytes=4165 chars=2179',
            '2026-12-10T06:55:27Z INFO neomind_agent::agent::streaming::guard: turn guard decision guard="foreshadow_continue" outcome="skipped" round=12 reason="repeated_tool_failures"',
            '2026-12-10T06:55:28Z INFO neomind_agent::toolkit::shell: Shell command completed command=bash /Users/u/Library/Application Support/com.neomind.neomind/data/a.sh exit_code=Some(127) timed_out=false',
            '2026-12-10T06:55:29Z INFO neomind_agent::agent::streaming::context: hard_budget_share category="context" assistant_tokens=200',
            '2026-12-10T06:55:30Z INFO neomind_agent::agent::streaming::context: hard_budget_share category="context" assistant_tokens=2200',
            '2026-12-10T06:55:31Z INFO neomind_agent::llm_backends::backends::llamacpp: kv_cache_hit category="kv_cache" cached_tokens=0 prompt_tokens=15000 hit_ratio="0.000"',
        ]
        res = log_audit.audit_log_lines(lines)
        counts = res["counts"]
        self.assertEqual(counts["think_filter_leak"], 1)
        self.assertEqual(counts["prefer_known_streak"], 1)
        self.assertEqual(counts["loop_steering_triggered"], 1)
        self.assertEqual(counts["mid_stream_loop_abort"], 1)
        self.assertEqual(counts["guard_repeated_failure_skip"], 1)
        self.assertEqual(counts["space_path_split_error"], 1)
        self.assertEqual(counts["assistant_token_spike"], 1)
        self.assertEqual(counts["kv_cache_thrash"], 1)
        self.assertEqual(res["error_count"], 3)
        self.assertEqual(res["warn_count"], 4)
        self.assertEqual(res["info_count"], 1)

    def test_file_write_spike_exclusion_and_quoted_path_exclusion(self):
        lines = [
            '2026-12-10T06:55:00Z INFO neomind_agent::toolkit::shell: Shell command completed command=ls -la "/Users/u/Library/Application Support/com.neomind.neomind/data/" exit_code=Some(0) timed_out=false',
            '2026-12-10T06:55:01Z INFO neomind_agent::toolkit::shell: Shell command completed command=bash "/Users/u/Library/Application Support/com.neomind.neomind/data/missing.sh" exit_code=Some(1) timed_out=false',
            '2026-12-10T06:58:00Z INFO neomind_agent::agent::streaming::context: hard_budget_share category="context" assistant_tokens=8730',
            '2026-12-10T06:58:33Z INFO neomind_agent::toolkit::file_write: File written path=/Users/u/Library/Application Support/com.neomind.neomind/data/collect_system_resources.py bytes=6829',
            '2026-12-10T06:58:33Z INFO neomind_agent::agent::streaming::context: hard_budget_share category="context" assistant_tokens=12251',
        ]
        res = log_audit.audit_log_lines(lines)
        self.assertEqual(res["error_count"], 0)
        self.assertEqual(res["warn_count"], 0)
        self.assertEqual(res["counts"], {})

    def test_audit_reply_text_and_turn_records(self):
        clean_turns = [{"assistant_message": "系统巡检完成，一切正常。"}]
        self.assertEqual(log_audit.audit_turn_records(clean_turns), [])

        dirty = (
            "结论如下。\n"
            "<think>oops</think>\n"
            "[Turn Context] internal\n"
            + "\n---\n\n**（最终答复结束）**\n" * 6
        )
        leaks = log_audit.audit_turn_records([{"response": dirty}])
        kinds = {f["kind"] for f in leaks}
        self.assertIn("reply_think_tag_leak", kinds)
        self.assertIn("reply_internal_prompt_leak", kinds)
        self.assertIn("reply_closing_loop", kinds)

    def test_report_aggregation_renders_hygiene_section(self):
        line1 = {
            "category": "device",
            "lang": "zh",
            "hard": {"passed": True},
            "log_audit": {"counts": {"mid_stream_loop_abort": 1}, "error_count": 1, "warn_count": 0},
            "reply_hygiene_leaks": [{"kind": "reply_closing_loop", "severity": "error", "turn_index": 0}],
        }
        import json
        agg = report.aggregate(json.dumps(line1) + "\n")
        self.assertEqual(agg["hygiene_errors"], 2)
        self.assertEqual(agg["hygiene_cases_with_errors"], 1)
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "grade-card.md"
            report.write_grade_card(agg, out)
            md = out.read_text()
            self.assertIn("## Runtime Hygiene Audit", md)
            self.assertIn("mid_stream_loop_abort", md)
            self.assertIn("reply_closing_loop", md)

    def test_ansi_codes_and_distinct_op_ids(self):
        lines = [
            '\x1b[2m2026-12-10T06:54:55Z\x1b[0m \x1b[33mWARN\x1b[0m think_filter_strip: \x1b[3mmarkers_stripped\x1b[0m\x1b[2m=\x1b[0m2 \x1b[3mchars_reclassified\x1b[0m\x1b[2m=\x1b[0m14',
            '\x1b[2m2026-12-10T06:54:56Z\x1b[0m INFO Same-op resume: preferring known Operation result \x1b[3moperation_id\x1b[0m\x1b[2m=\x1b[0mop-a \x1b[3mfingerprint\x1b[0m\x1b[2m=\x1b[0mshell|echo a',
            '\x1b[2m2026-12-10T06:54:57Z\x1b[0m INFO Same-op resume: preferring known Operation result \x1b[3moperation_id\x1b[0m\x1b[2m=\x1b[0mop-b \x1b[3mfingerprint\x1b[0m\x1b[2m=\x1b[0mshell|echo b',
            '\x1b[2m2026-12-10T06:54:58Z\x1b[0m INFO turn guard decision \x1b[3moutcome\x1b[0m\x1b[2m=\x1b[0m"skipped" \x1b[3mreason\x1b[0m\x1b[2m=\x1b[0m"repeated_tool_failures"',
            '\x1b[2m2026-12-10T06:54:59Z\x1b[0m INFO kv_cache_hit \x1b[3mcached_tokens\x1b[0m\x1b[2m=\x1b[0m0 \x1b[3mprompt_tokens\x1b[0m\x1b[2m=\x1b[0m4500',
        ]
        res = log_audit.audit_log_lines(lines)
        self.assertEqual(res["counts"].get("think_filter_leak"), 1)
        self.assertNotIn("prefer_known_streak", res["counts"])
        self.assertEqual(res["counts"].get("guard_repeated_failure_skip"), 1)
        self.assertEqual(res["counts"].get("kv_cache_thrash"), 1)

    def test_generic_space_path_and_two_path_exclusion(self):
        lines = [
            '2026-12-10T06:55:00Z INFO Shell command completed command=bash /Users/u/CamThink Project/NeoMind/a.sh exit_code=Some(127) timed_out=false',
            '2026-12-10T06:55:01Z INFO Shell command completed command=bash "/Users/u/CamThink Project/NeoMind/a.sh" exit_code=Some(1) timed_out=false',
            '2026-12-10T06:55:02Z INFO Shell command completed command=cp /tmp/src sub/dst exit_code=Some(1) timed_out=false',
        ]
        res = log_audit.audit_log_lines(lines)
        self.assertEqual(res["counts"].get("space_path_split_error"), 1)
        self.assertEqual(res["findings"][0]["line"], 1)

    def test_token_spike_session_scoping_user_turn_reset_and_file_edited(self):
        lines = [
            '2026-12-10T06:55:00Z INFO hard_budget_share category="context" session_id="s1" user_tokens=100 assistant_tokens=200',
            '2026-12-10T06:55:01Z INFO hard_budget_share category="context" session_id="s2" user_tokens=500 assistant_tokens=2800',
            '2026-12-10T06:55:02Z INFO hard_budget_share category="context" user_tokens=100 assistant_tokens=200',
            '2026-12-10T06:55:03Z INFO hard_budget_share category="context" user_tokens=300 assistant_tokens=2500',
            '2026-12-10T06:55:04Z INFO File edited path=/tmp/a.rs replacements=1 ops=1',
        ] + ['2026-12-10T06:55:05Z INFO unrelated noise line'] * 40 + [
            '2026-12-10T06:55:46Z INFO hard_budget_share category="context" session_id="s1" user_tokens=100 assistant_tokens=2400',
        ]
        res = log_audit.audit_log_lines(lines)
        self.assertEqual(res["counts"], {})

    def test_reply_audit_ignores_tables_lists_and_fenced_code_blocks(self):
        legit = "\n".join([
            "设备汇总：",
            "| ID | 状态 |",
            "| --- | --- |",
            "- Status: Online",
            "- Status: Online",
            "- Status: Online",
            "- Status: Online",
            "- Status: Online",
            "```json",
            '"enabled": true',
            '"enabled": true',
            '"enabled": true',
            '"enabled": true',
            '"enabled": true',
            "```",
        ])
        self.assertEqual(log_audit.audit_reply_text(legit), [])

        looped = "\n".join(["请稍后再试，正在确认。"] * 5)
        leaks = log_audit.audit_reply_text(looped)
        self.assertEqual([f["kind"] for f in leaks], ["reply_closing_loop"])

    def test_report_renders_hygiene_info_only(self):
        import json
        line1 = {
            "category": "device",
            "lang": "zh",
            "hard": {"passed": True},
            "log_audit": {"counts": {"kv_cache_thrash": 1}, "error_count": 0, "warn_count": 0, "info_count": 1},
            "reply_hygiene_leaks": [],
        }
        agg = report.aggregate(json.dumps(line1) + "\n")
        self.assertEqual(agg["hygiene_info"], 1)
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "grade-card.md"
            report.write_grade_card(agg, out)
            md = out.read_text()
            self.assertIn("info=1", md)
            self.assertIn("kv_cache_thrash", md)

    def test_detects_production_t4_patterns_and_lifecycle_reset(self):
        lines = [
            '2026-12-17T00:52:20Z WARN neomind_agent::llm_backends::backends::llamacpp: llama.cpp stream: dropping partial tool call(s) on finish_reason=length count=1',
            '2026-12-17T00:52:53Z WARN neomind_agent::agent::task_continuity::protocol: could not tokenize extension invoke command (shell construct outside quotes)',
            '2026-12-17T01:00:58Z WARN neomind_agent::toolkit::vision: VLM candidate timed out, trying next backend_id=builtin-vlm-minicpm-v-4.7-1b timeout_secs=57',
            '2026-12-17T01:09:50Z WARN neomind_agent::toolkit::shell::extension_bind: PreparedInvoke missing at Shell bind — host context had no ticket extension_id=weather-forecast-v2 command=get_weather',
            '2026-12-17T01:09:55Z WARN neomind_agent::agent::streaming::stream_core::tool_commit: Chat tool loop / unknown-write stop — forcing final summary (halt ≠ success)',
            '2026-12-17T01:10:07Z INFO neomind_agent::agent::types: Served $cached search via file_read reference="$cached:obs_shell#93ff852a" query=a total_matches=0 returned_matches=0',
            '2026-12-17T01:10:09Z INFO neomind_agent::agent::types: Served $cached search via file_read reference="$cached:obs_shell#93ff852a" query=b total_matches=0 returned_matches=0',
            # Single crash + single restart is a normal recovery, NOT a crash loop.
            '2026-12-17T01:10:30Z WARN neomind_core::extension::isolated::process: Extension process crashed extension_id="ext-single" crash_event=exit',
            '2026-12-17T01:10:31Z WARN neomind_core::extension::isolated::manager: Extension died, attempting auto-restart... extension_id="ext-single"',
            # Two crashes for the same extension within one boot IS a crash loop.
            '2026-12-17T01:11:00Z WARN neomind_core::extension::isolated::process: Extension process crashed extension_id="ext-a" crash_event=exit',
            '2026-12-17T01:11:05Z WARN neomind_core::extension::isolated::process: Extension process crashed extension_id="ext-a" crash_event=exit',
            '2026-12-17T01:12:00Z INFO neomind_api::shutdown: Received SIGTERM, starting graceful shutdown',
            '2026-12-17T01:12:01Z WARN neomind_core::extension::isolated::manager: Extension died, attempting auto-restart... extension_id="ext-b"',
            '2026-12-17T01:12:05Z INFO neomind_api::server: Server shutdown complete',
            # Still after Server shutdown complete (not yet rebooted) -> still flagged!
            '2026-12-17T01:12:06Z WARN neomind_core::extension::isolated::manager: Extension died, attempting auto-restart... extension_id="ext-after-shut"',
            # Genuine new boot clears shutdown / crash / cached_zero state:
            '2026-12-17T01:12:09Z INFO neomind_api::server: All parallel store opens completed',
            '2026-12-17T01:12:10Z INFO neomind_core::extension::isolated::manager: Extension died, attempting auto-restart... extension_id="ext-c"',
            '2026-12-17T01:12:11Z INFO neomind_agent::agent::types: Served $cached search via file_read reference="$cached:obs_shell#93ff852a" query=c total_matches=0 returned_matches=0',
        ]
        res = log_audit.audit_log_lines(lines)
        c = res["counts"]
        self.assertEqual(c.get("length_truncated_tool_call"), 1)
        self.assertEqual(c.get("ext_invoke_tokenize_err"), 1)
        self.assertEqual(c.get("vlm_timeout"), 1)
        self.assertEqual(c.get("prepared_invoke_missing"), 1)
        self.assertEqual(c.get("halt_no_progress"), 1)
        # Only 1 storm before boot reset; 3rd search on same ref after boot reset starts fresh at 1.
        self.assertEqual(c.get("cached_zero_match_storm"), 1)
        # ext-a crashed 2x, ext-b restarted after SIGTERM, ext-after-shut restarted before next boot reset; ext-single (1+1) & ext-c (1 after boot) do NOT trigger.
        self.assertEqual(c.get("extension_crash_loop"), 3)

    def test_detects_dangling_promise_without_false_positive_on_summary(self):
        for bad in (
            "I'll try a different approach to check the devices.",
            "Sorry, I'll check the logs right now.",
            "我来换一种方式重新查询设备数据。",
            "好的，我来尝试核对设备状态。",
        ):
            findings = log_audit.audit_reply_text(bad)
            self.assertEqual([f["kind"] for f in findings], ["reply_dangling_promise"], bad)

        for ok in (
            "共 40 台设备（在线 10 台，离线 30 台）。\n- NE302: 14 台\n- NE301: 15 台\n需要我继续查询某台设备的详情吗？",
            "Summary of all 40 devices completed: 10 online NE302 cameras and 30 offline sensors across 5 types. Let me know if you want more details.",
            "我来核对设备：已检测到共 40 台设备，其中 10 台在线，30 台离线。",
            "I'll check the status:\n| ID | Status |\n|:---|:---|\n| d1 | online |",
        ):
            self.assertEqual(log_audit.audit_reply_text(ok), [], ok)


if __name__ == "__main__":
    unittest.main()
