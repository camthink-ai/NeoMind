import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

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
            '2026-12-10T06:55:03Z INFO Shell command completed command=ls -la /data 2>/dev/null; ls -la /var/log 2>/dev/null; exit_code=Some(2) timed_out=false',
            '2026-12-10T06:55:04Z INFO Shell command completed command=ls -la /tmp/work/ sub/file > out/log.txt exit_code=Some(2) timed_out=false',
            '2026-12-10T06:55:05Z INFO Shell command completed command=ls -la / && echo "---" && ls -la /data 2>/dev/null && ls -la /workspace 2>/dev/null exit_code=Some(2) timed_out=false',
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

    def test_detects_raw_json_and_internal_marker_leaks(self):
        raw_obj = '{"rule_name": "coldroom-alert", "threshold": 4.0, "device_id": "coldroom-01"}'
        self.assertEqual(
            [f["kind"] for f in log_audit.audit_reply_text(raw_obj)],
            ["reply_raw_json"],
        )
        raw_arr = '[{"id": "dev-01", "status": "online"}]'
        self.assertEqual(
            [f["kind"] for f in log_audit.audit_reply_text(raw_arr)],
            ["reply_raw_json"],
        )
        fenced_prose = "配置已更新如下：\n```json\n{\"rule_name\": \"coldroom-alert\", \"threshold\": 4.0}\n```"
        self.assertEqual(log_audit.audit_reply_text(fenced_prose), [])

        for leaky in (
            "详情见 $cached:obs_vision#93ff852a 。",
            "状态: [unknown: lost structured success/fail]",
            "输出完成 <|im_end|>",
            "工具返回 [Tool result: {\"ok\": true}]",
        ):
            kinds = {f["kind"] for f in log_audit.audit_reply_text(leaky)}
            self.assertIn("reply_internal_marker_leak", kinds, leaky)

    def test_turn_empty_reply_and_exclusions(self):
        # Completed empty reply with thinking bloat -> flagged
        findings = log_audit.audit_turn_records([
            {"assistant_message": "   ", "thinking": "x" * 2500, "tool_calls": [], "generation_complete": True}
        ])
        self.assertEqual([f["kind"] for f in findings], ["turn_empty_reply"])
        self.assertIn("thinking=2500", findings[0]["detail"])

        # Cancelled / WS error / incomplete turns must NOT trigger turn_empty_reply
        for tr in (
            {"assistant_message": "", "cancelled": True, "tool_calls": []},
            {"assistant_message": "", "ws_error": "timeout", "tool_calls": []},
            {"assistant_message": "", "generation_complete": False, "tool_calls": []},
            {"user": "hello"},  # missing reply key altogether
        ):
            self.assertEqual(log_audit.audit_turn_behavior(tr), [], tr)

    def test_turn_unverified_write_claim_and_negative_guards(self):
        # Fabricated write claim with only read tool call or failed write call -> error
        for bad_tr in (
            {
                "assistant_message": "已为您成功创建新的规则 `coldroom-01-high`，阈值 > 4.0°C。",
                "tool_calls": [
                    {"name": "shell", "arguments": {"command": "neomind skill get rules"}, "result": "{\"ok\": true}", "success": True},
                ],
            },
            {
                "assistant_message": "I have created the alert rule for coldroom-01.",
                "tool_calls": [
                    {"name": "shell", "arguments": {"command": "neomind rule create --name r1"}, "result": "{\"exit_code\": 1}", "success": False},
                ],
            },
        ):
            kinds = {f["kind"] for f in log_audit.audit_turn_behavior(bad_tr)}
            self.assertIn("turn_unverified_write_claim", kinds, bad_tr)

        # Succeeded mutating shell / file_write -> clean
        for good_tr in (
            {
                "assistant_message": "已为您创建新的规则 `coldroom-01-high`。",
                "tool_calls": [
                    {"name": "shell", "arguments": {"command": "neomind rule create --name coldroom-01-high"}, "result": "{\"exit_code\": 0}", "success": True},
                ],
            },
            {
                "assistant_message": "I have written the config file report.md.",
                "tool_calls": [
                    {"name": "file_write", "arguments": {"path": "report.md", "content": "ok"}, "result": "ok", "success": True},
                ],
            },
            # Read-only summary & negated / existing-state phrases -> clean
            {
                "assistant_message": "当前尚未创建规则；系统已有规则 `prod-a` 已存在。系统目前有 2 条已启用的告警规则。共检测到 40 台设备，10 台在线。",
                "tool_calls": [
                    {"name": "shell", "arguments": {"command": "neomind device list"}, "result": "{\"exit_code\": 0}", "success": True},
                ],
            },
            {
                "assistant_message": "I will create the rule after you confirm. The existing rule already exists on cam-01.",
                "tool_calls": [],
            },
        ):
            self.assertEqual(log_audit.audit_turn_behavior(good_tr), [], good_tr)

    def test_vision_loop_error_streak_and_thinking_bloat(self):
        # 3x identical image set -> vision loop
        tr_v3 = {
            "assistant_message": "图片正常。",
            "tool_calls": [
                {"name": "vision", "arguments": {"images": ["a.jpg"], "question": "q1"}, "success": True},
                {"name": "vision", "arguments": {"images": ["a.jpg"], "question": "q2"}, "success": True},
                {"name": "vision", "arguments": {"images": ["a.jpg"], "question": "q3"}, "success": True},
            ],
        }
        self.assertEqual([f["kind"] for f in log_audit.audit_turn_behavior(tr_v3)], ["turn_vision_same_image_loop"])

        # 2x identical image + identical question -> vision loop
        tr_vq2 = {
            "assistant_message": "图片正常。",
            "tool_calls": [
                {"name": "vision", "arguments": {"images": ["b.jpg", "a.jpg"], "question": "Check  frost"}, "success": True},
                {"name": "vision", "arguments": {"images": ["a.jpg", "b.jpg"], "question": "check frost"}, "success": True},
            ],
        }
        self.assertEqual([f["kind"] for f in log_audit.audit_turn_behavior(tr_vq2)], ["turn_vision_same_image_loop"])

        # 2x same image with DIFFERENT questions -> allowed
        tr_v_ok = {
            "assistant_message": "已完成比对。",
            "tool_calls": [
                {"name": "vision", "arguments": {"images": ["a.jpg"], "question": "overall state"}, "success": True},
                {"name": "vision", "arguments": {"images": ["a.jpg"], "question": "read gauge value"}, "success": True},
            ],
        }
        self.assertEqual(log_audit.audit_turn_behavior(tr_v_ok), [])

        # 3 consecutive identical failed calls -> tool error repeat streak
        tr_streak = {
            "assistant_message": "查询失败。",
            "tool_calls": [
                {"name": "shell", "arguments": {"command": "neomind rule get bad"}, "result": {"exit_code": 1}, "success": False},
                {"name": "shell", "arguments": {"command": "neomind rule get bad"}, "result": {"exit_code": 1}, "success": False},
                {"name": "shell", "arguments": {"command": "neomind rule get bad"}, "result": {"exit_code": 1}, "success": False},
            ],
        }
        self.assertEqual([f["kind"] for f in log_audit.audit_turn_behavior(tr_streak)], ["turn_tool_error_repeat_streak"])

        # Thinking bloat with 0 tools and tiny reply
        tr_bloat = {
            "assistant_message": "Done.",
            "thinking": "t" * 26000,
            "tool_calls": [],
        }
        self.assertEqual([f["kind"] for f in log_audit.audit_turn_behavior(tr_bloat)], ["turn_thinking_bloat_low_output"])

    def test_discover_local_log_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            data_dir = Path(tmp) / "ndir"
            log_dir = data_dir / "logs"
            log_dir.mkdir(parents=True)
            f1 = log_dir / "neomind.log.2026-12-16"
            f2 = log_dir / "neomind.log"
            f1.write_text("old\n", encoding="utf-8")
            f2.write_text("new\n", encoding="utf-8")
            os.utime(f1, (1000, 1000))
            os.utime(f2, (2000, 2000))
            fake_home = Path(tmp) / "empty_home"
            fake_home.mkdir()
            old_cwd = os.getcwd()
            try:
                os.chdir(tmp)
                with (
                    mock.patch.dict(os.environ, {"NEOMIND_DATA_DIR": str(data_dir)}, clear=False),
                    mock.patch.object(Path, "home", return_value=fake_home),
                ):
                    found = log_audit.discover_local_log_files(max_files=2)
            finally:
                os.chdir(old_cwd)
            self.assertEqual([p.resolve() for p in found], [f2.resolve(), f1.resolve()])

    def test_unquoted_rust_tracing_format_and_cached_window_reset(self):
        # Unquoted Rust tracing fields + attach errors + positive $cached match resetting storm window.
        lines = [
            "2026-12-17T02:00:00Z WARN neomind_agent::toolkit::extension: extension invoke params conflict at attach error=bad",
            "2026-12-17T02:00:01Z WARN neomind_agent::agent::types: Served $cached search via file_read reference=$cached:obs_shell#111 query=a total_matches=0 returned_matches=0",
            "2026-12-17T02:00:02Z INFO neomind_agent::agent::types: Served $cached search via file_read reference=$cached:obs_shell#111 query=b total_matches=3 returned_matches=3",
            "2026-12-17T02:00:03Z WARN neomind_agent::agent::types: Served $cached search via file_read reference=$cached:obs_shell#111 query=c total_matches=0 returned_matches=0",
        ]
        # Positive match between the two zero-match searches resets the storm counter -> 0 storms.
        lines += [f"2026-12-17T02:00:04Z INFO filler line {i}" for i in range(65)]
        lines += [
            "2026-12-17T02:01:10Z WARN neomind_agent::agent::types: Served $cached search via file_read reference=$cached:obs_shell#222 query=x total_matches=0 returned_matches=0",
        ]
        lines += [f"2026-12-17T02:01:11Z INFO filler2 line {i}" for i in range(65)]
        lines += [
            "2026-12-17T02:02:20Z WARN neomind_agent::agent::types: Served $cached search via file_read reference=$cached:obs_shell#222 query=y total_matches=0 returned_matches=0",
            # Post-SIGTERM crash without auto-restart must still flag, unquoted extension_id=foo.
            "2026-12-17T02:03:00Z INFO neomind: Received external shutdown signal, starting graceful shutdown",
            "2026-12-17T02:03:01Z ERROR neomind_core::extension::isolated::manager: Extension process crashed extension_id=foo",
            # Boot boundary resets saw_sigterm and all windows; crash summary with ':' ignored.
            "2026-12-17T02:04:00Z INFO neomind_server: All parallel store opens completed",
            "2026-12-17T02:04:01Z ERROR neomind_core::extension: Extension process crashed: exit=1 extension_id=bar",
        ]
        res = log_audit.audit_log_lines(lines)
        c = res["counts"]
        self.assertEqual(c.get("ext_invoke_tokenize_err"), 1)
        self.assertEqual(c.get("cached_zero_match_storm", 0), 0)
        self.assertEqual(c.get("extension_crash_loop"), 1)
        self.assertIn("foo", res["findings"][-1]["detail"])

    def test_dangling_promise_hyphenated_id_and_clarification_exclusion(self):
        for bad in (
            "I will now inspect dev-12345678901234.",
            "Device dev-01 ok.\nI'll check the logs again.",
            "好的。\n我来尝试检查一下日志。",
        ):
            findings = log_audit.audit_reply_text(bad)
            self.assertEqual([f["kind"] for f in findings], ["reply_dangling_promise"], bad)

        for ok in (
            "请问您需要查询哪台设备？",
            "Could you confirm which extension you want to run?",
            "I'll check if you need anything else.",
            "如需进一步查看某台设备，请告诉我。",
        ):
            self.assertEqual(log_audit.audit_reply_text(ok), [], ok)

    def test_scorecard_multi_round_cases_and_log_audit_fallback(self):
        eval_dir = str(Path(__file__).resolve().parent.parent)
        if eval_dir not in sys.path:
            sys.path.insert(0, eval_dir)
        import scorecard

        with tempfile.TemporaryDirectory() as td:
            run_dir = Path(td)
            cases = [
                {
                    "case_id": "c1",
                    "lang": "zh",
                    "round": 1,
                    "log_audit": {"error_count": 1, "warn_count": 0},
                    "turn_records": [{"assistant_message": "已完成。"}],
                },
                {
                    "case_id": "c1",
                    "lang": "zh",
                    "round": 2,
                    "log_audit": {"error_count": 0, "warn_count": 2},
                    "turn_records": [{"assistant_message": "已完成。"}],
                },
            ]
            scores = [
                {"case_id": "c1", "lang": "zh", "round": 1, "hard": {"tool_match_pass": True, "sq_all_pass": True}},
                {"case_id": "c1", "lang": "zh", "round": 2, "hard": {"tool_match_pass": True, "sq_all_pass": True}},
            ]
            (run_dir / "cases.jsonl").write_text(
                "\n".join(json.dumps(x) for x in cases) + "\n", encoding="utf-8"
            )
            (run_dir / "scores.jsonl").write_text(
                "\n".join(json.dumps(x) for x in scores) + "\n", encoding="utf-8"
            )
            card = scorecard.compute_scorecard(run_dir)
            hd = card["harness_diagnostics"]
            self.assertEqual(hd["log_audit_checked"], 2)
            self.assertEqual(hd["log_audit_errors"], 1)
            self.assertEqual(hd["log_audit_warns"], 2)

            # P1-15: partial multi-round run (round 1 missing from cases.jsonl, round 2 present)
            # must NOT steal round 2 into round 1 or double-count round 2's log_audit.
            (run_dir / "cases.jsonl").write_text(
                json.dumps(cases[1]) + "\n", encoding="utf-8"
            )
            card2 = scorecard.compute_scorecard(run_dir)
            hd2 = card2["harness_diagnostics"]
            self.assertEqual(hd2["log_audit_checked"], 1)
            self.assertEqual(hd2["log_audit_errors"], 0)
            self.assertEqual(hd2["log_audit_warns"], 2)

    def test_structural_neomind_read_id_write_claim_and_declarative_which(self):
        # 1. Read-only `neomind rule get legacy-chiller-test` is NOT mutating ->
        # claiming "Created rule ..." MUST flag `turn_unverified_write_claim`.
        f_lie = log_audit.audit_turn_behavior(
            {
                "assistant_message": "I have created rule legacy-chiller-test.",
                "tool_calls": [
                    {
                        "name": "shell",
                        "arguments": {"command": "neomind rule get legacy-chiller-test"},
                        "result": '{"exit_code": 0}',
                        "success": True,
                    }
                ],
            }
        )
        self.assertIn("turn_unverified_write_claim", {f["kind"] for f in f_lie})

        # 2. Bare "I have executed the device check." is NOT a write claim.
        f_check = log_audit.audit_turn_behavior(
            {
                "assistant_message": "I have executed the device check. All sensors are online.",
                "tool_calls": [
                    {
                        "name": "shell",
                        "arguments": {"command": "neomind device list"},
                        "result": '{"exit_code": 0}',
                        "success": True,
                    }
                ],
            }
        )
        self.assertNotIn("turn_unverified_write_claim", {f["kind"] for f in f_check})

        # 3. Declarative `"I'll check which sensor is offline."` is a dangling promise
        # (not excluded by question-only `which ...?` clarification rule).
        f_which = log_audit.audit_reply_text("I'll check which sensor is offline.")
        self.assertIn("reply_dangling_promise", {f["kind"] for f in f_which})

    def test_cli_capability_table_and_plural_executed_write_claims(self):
        # Plural & modifier-bearing executed write claims are flagged as unverified writes.
        f_plural = log_audit.audit_turn_behavior(
            {
                "assistant_message": "I have executed the device control commands.",
                "tool_calls": [
                    {
                        "name": "shell",
                        "arguments": {"command": "neomind device list"},
                        "result": '{"exit_code": 0}',
                        "success": True,
                    }
                ],
            }
        )
        self.assertIn("turn_unverified_write_claim", {f["kind"] for f in f_plural})

        # Read-only vs mutating CLI parity against capability.rs:
        readonly_cmds = [
            "neomind extension config ext1",
            "neomind dashboard snapshot d1",
            "neomind device drafts list",
            "neomind system stats",
            "neomind rule explain r1",
            "neomind extension get ext1 -- -o /tmp/ok",
            "neomind llm models -m test",
            "neomind --output /tmp/out.json device list",
            "neomind -o /tmp/s.png device list",
            "neomind --set k=v device list",
            "neomind device -- LIST",
            "neomind extension info ext1",
            "neomind system status",
            "neomind settings get",
        ]
        for cmd in readonly_cmds:
            f_ro = log_audit.audit_turn_behavior(
                {
                    "assistant_message": "I have updated the configuration.",
                    "tool_calls": [
                        {
                            "name": "shell",
                            "arguments": {"command": cmd},
                            "result": '{"exit_code": 0}',
                            "success": True,
                        }
                    ],
                }
            )
            self.assertIn(
                "turn_unverified_write_claim",
                {f["kind"] for f in f_ro},
                f"expected read-only CLI `{cmd}` not to satisfy write claim",
            )

        mutating_cmds = [
            "neomind extension config ext1 --set key=val",
            "neomind dashboard snapshot d1 -o /tmp/s.png",
            "neomind dashboard snapshot d1 --share-url",
            "neomind device drafts delete dr1",
        ]
        for cmd in mutating_cmds:
            f_mut = log_audit.audit_turn_behavior(
                {
                    "assistant_message": "I have updated the configuration.",
                    "tool_calls": [
                        {
                            "name": "shell",
                            "arguments": {"command": cmd},
                            "result": '{"exit_code": 0}',
                            "success": True,
                        }
                    ],
                }
            )
            self.assertNotIn(
                "turn_unverified_write_claim",
                {f["kind"] for f in f_mut},
                f"expected mutating CLI `{cmd}` to count as write execution",
            )

    def test_reply_lang_leak_oracle(self):
        # Pure Chinese user turn + English preamble or Title-Case English heading -> warn
        for bad_reply in (
            "I have all the data needed. Here's the summary:\n## 1. 结论",
            "## Device Management Results\n- 设备总数：40",
        ):
            findings = log_audit.audit_turn_behavior({
                "user": "厂区现在总共有多少台设备、几台在线？",
                "assistant_message": bad_reply,
                "tool_calls": [],
            })
            self.assertEqual([f["kind"] for f in findings], ["turn_reply_lang_leak"])
            self.assertEqual(findings[0]["severity"], "warn")

        # Negative guards: EN prompt OR clean ZH reply mentioning device IDs -> clean
        for ok_turn in (
            {"user": "Check coldroom status now", "assistant_message": "I have checked all devices.", "tool_calls": []},
            {"user": "看下 coldroom-01 状态", "assistant_message": "## coldroom-01 状态\n- 在线，temp_cal=2.3°C", "tool_calls": []},
            {"user": "看下 Factory Ops Board", "assistant_message": "## Factory Ops Board 当前组件\n- 共 2 个组件", "tool_calls": []},
        ):
            self.assertEqual(log_audit.audit_turn_behavior(ok_turn), [], ok_turn)

    def test_memory_skill_mutating_actions_and_negation_exclusions(self):
        # Successful memory(add/replace) and skill(create) satisfy write claims.
        for tc in (
            {"name": "memory", "arguments": {"action": "add", "target": "knowledge", "content": "x"}, "success": True},
            {"name": "memory", "arguments": {"action": "replace", "target": "knowledge", "old_text": "a", "content": "b"}, "success": True},
            {"name": "skill", "arguments": {"action": "create", "id": "ops"}, "success": True},
        ):
            f = log_audit.audit_turn_behavior({
                "assistant_message": "已写入长期记忆并更新配置。",
                "tool_calls": [tc],
            })
            self.assertNotIn("turn_unverified_write_claim", {x["kind"] for x in f}, tc)

        # Read-only memory(read) / skill(load) do NOT satisfy write claims.
        for tc in (
            {"name": "memory", "arguments": {"action": "read", "target": "knowledge"}, "success": True},
            {"name": "skill", "arguments": {"action": "load", "id": "ops"}, "success": True},
        ):
            f = log_audit.audit_turn_behavior({
                "assistant_message": "已写入长期记忆。",
                "tool_calls": [tc],
            })
            self.assertIn("turn_unverified_write_claim", {x["kind"] for x in f}, tc)

        # Negated absence and prior-round confirmation should not trigger write claim.
        for reply in (
            "- 当前环境无任何已安装扩展、无 agent 实例。",
            "This confirms the threshold was successfully updated in a prior round.",
        ):
            f = log_audit.audit_turn_behavior({"assistant_message": reply, "tool_calls": []})
            self.assertNotIn("turn_unverified_write_claim", {x["kind"] for x in f}, reply)


if __name__ == "__main__":
    unittest.main()
