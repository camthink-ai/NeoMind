use super::loop_guards::{
    failing_or_similar_shell_streak, image_failure_progress, loop_break_message,
    resolve_session_prefers_chinese, shell_loop_hint, shell_loop_hint_for_command,
    tool_round_fingerprint, ChatLoopProgress, ThrashGuard, LOOP_FINGERPRINT_RING,
};
use super::turn_prep::{continuation_source_turn_id, RESERVE_FOR_RESPONSE};
use super::*;

#[cfg(test)]
mod history_budget_tests {
    use super::*;

    #[test]
    fn thrash_guard_breaks_script_rewrite_failure_cycles_and_resets_on_success() {
        let mut g = ThrashGuard::default();
        // Alternating file_write (no error, unverified) and shell (error) must trip at 6 failures.
        for _ in 0..5 {
            assert!(!g.observe_round(true, false));
            assert!(!g.observe_round(false, false));
        }
        assert!(g.observe_round(true, false));

        // Any verified success resets the guard completely.
        assert!(!g.observe_round(false, true));
        assert_eq!(g.consecutive_failed_rounds, 0);
        assert_eq!(g.unverified_failure_streak, 0);

        // 5 consecutive failed rounds trip immediately.
        for _ in 0..4 {
            assert!(!g.observe_round(true, false));
        }
        assert!(g.observe_round(true, false));
    }

    #[test]
    fn repeated_poll_state_flip_counts_toward_loop_within_ring() {
        // Ring semantics (2026-11-02): a poll whose state flips BACK to a
        // recently-seen value still counts toward the loop budget — an
        // endless ping-pong poll is also a loop the model must exit by
        // acting or answering. A FIRST change still resets (see below).
        let mut progress = ChatLoopProgress::default();
        let pending = vec![("shell|status".into(), "pending".into())];
        let ready = vec![("shell|status".into(), "ready".into())];
        assert_eq!(progress.observe(1, &pending), 0);
        assert_eq!(progress.observe(0, &pending), 1);
        assert_eq!(progress.observe(0, &ready), 0); // first change = progress
        assert_eq!(progress.observe(0, &ready), 1);
        assert_eq!(progress.observe(0, &pending), 2); // flip-back: cycling
    }

    #[test]
    fn combination_cycles_of_same_results_are_loops() {
        // The production pattern (T4 2026-11-02, 30 rounds): the model
        // re-cycled COMBINATIONS of the same read-only calls — never one
        // byte-identical sequence, so the old consecutive-hash breaker
        // never fired. Set-hashing + the ring must catch the cycle.
        let mut progress = ChatLoopProgress::default();
        let abc = vec![
            ("shell|sysinfo".into(), "info".into()),
            ("shell|types".into(), "types".into()),
            ("shell|list".into(), "devices".into()),
        ];
        let ab = vec![
            ("shell|list".into(), "devices".into()),
            ("shell|sysinfo".into(), "info".into()),
        ];
        let abl = vec![
            ("shell|list".into(), "devices".into()),
            ("skill|load".into(), "guide".into()),
            ("shell|sysinfo".into(), "info".into()),
        ];
        assert_eq!(progress.observe(1, &abc), 0);
        assert_eq!(progress.observe(0, &ab), 0); // new combo, unseen set
        assert_eq!(progress.observe(0, &abl), 0);
        assert_eq!(progress.observe(0, &ab), 1); // ab seen within the ring
        assert_eq!(progress.observe(0, &abc), 2); // abc cycles back
        assert_eq!(progress.observe(0, &abl), 3); // abl cycles back → break
    }

    #[test]
    fn ring_forgets_old_rounds() {
        // Outside the ring window an old fingerprint no longer counts —
        // long-running verification work isn't punished for history.
        let mut progress = ChatLoopProgress::default();
        let a = vec![("shell|x".into(), "1".into())];
        let mut expected = 0;
        for i in 0..(LOOP_FINGERPRINT_RING + 2) {
            let v = vec![("shell|filler".into(), format!("f{i}"))];
            expected = progress.observe(1, &v);
        }
        assert_eq!(expected, 0);
        assert_eq!(progress.observe(0, &a), 0); // a fell out of the ring
    }

    #[test]
    fn repeated_unchanged_rounds_stop_but_new_calls_reset_progress() {
        let mut progress = ChatLoopProgress::default();
        let results = vec![("shell|status".into(), "pending".into())];
        assert_eq!(progress.observe(1, &results), 0);
        assert_eq!(progress.observe(0, &results), 1);
        assert_eq!(progress.observe(0, &results), 2);
        assert_eq!(progress.observe(0, &results), 3);
        assert_eq!(progress.observe(1, &results), 0);
    }

    /// The shell tool reports success=true with the exit code in DATA —
    /// the guards must read the exit code, or failing shell commands count
    /// as successes (live: a failed add-components got the "already
    /// succeeded last round" advisory, and the failure-strike break never
    /// armed for shell).
    #[test]
    fn effective_success_reads_shell_exit_code() {
        use crate::toolkit::tool::ToolOutput;
        // shell exit 0 → success
        let ok = ToolOutput::success(serde_json::json!({"exit_code": 0, "stdout": "fine"}));
        assert!(crate::toolkit::tool::effective_success("shell", &ok));
        // shell exit 1 → FAILURE despite ToolOutput.success==true
        let bad = ToolOutput::success(
            serde_json::json!({"exit_code": 1, "stderr": "missing field `position`"}),
        );
        assert!(!crate::toolkit::tool::effective_success("shell", &bad));
        // timed out → failure
        let t = ToolOutput::success(serde_json::json!({"exit_code": null, "timed_out": true}));
        assert!(!crate::toolkit::tool::effective_success("shell", &t));
        // non-shell tools: ToolOutput.success is authoritative
        let w = ToolOutput::success(serde_json::json!({"path": "x"}));
        assert!(crate::toolkit::tool::effective_success("file_write", &w));
        let e = ToolOutput::error("nope");
        assert!(!crate::toolkit::tool::effective_success("web_fetch", &e));
    }

    /// Successful device/API payloads contain "error"/"invalid" as FIELD
    /// names; only the structured outcome may count as a failed call.
    /// 2026-10-30: 30 rounds of successful device reads were summarized as
    /// "the tool calls above returned errors".
    #[test]
    fn tool_result_error_detection_ignores_payload_words() {
        use crate::toolkit::tool::{effective_success, ToolOutput};
        let payload = serde_json::json!({"error": "none", "status": "invalid"});
        assert!(effective_success(
            "extension_status",
            &ToolOutput::success(payload)
        ));
        assert!(effective_success(
            "shell",
            &ToolOutput::success(
                serde_json::json!({"exit_code": 0, "stdout": "error: none, invalid: 0"})
            )
        ));
        assert!(!effective_success(
            "shell",
            &ToolOutput::success(serde_json::json!({"exit_code": 1, "stderr": "boom"}))
        ));
        assert!(!effective_success(
            "extension_status",
            &ToolOutput::error("bad request")
        ));
    }

    /// The loop breaker must treat a changed tool result as progress
    /// (verification/polling), not as a repeated round.
    #[test]
    fn round_fingerprint_distinguishes_changed_results() {
        let a = vec![(
            "shell".to_string(),
            r#"{"exit_code":0,"stdout":"online"}"#.to_string(),
        )];
        let b = a.clone();
        let changed = vec![(
            "shell".to_string(),
            r#"{"exit_code":0,"stdout":"offline"}"#.to_string(),
        )];
        assert_eq!(tool_round_fingerprint(&a), tool_round_fingerprint(&b));
        assert_ne!(tool_round_fingerprint(&a), tool_round_fingerprint(&changed));
    }

    /// Loop-break state machine: one failure never breaks; the refusal
    /// carries the previous error and the shell/CLI redirect.
    #[test]
    fn rotating_image_tools_with_repeated_errors_eventually_stop() {
        let mut guard = ChatLoopProgress::default();
        for i in 0..6 {
            let name = ["vision", "ocr", "detect"][i % 3];
            let args = serde_json::json!({"image_base64":format!("/tmp/retry-{i}.jpg")});
            let result = Err(crate::toolkit::ToolError::InvalidArguments(
                "missing image".into(),
            ));
            let entry = image_failure_progress(name, &args, &result).unwrap();
            let repeats = guard.observe(0, &[entry]);
            assert_eq!(repeats, if i < 3 { 0 } else { i - 2 });
        }
    }

    #[test]
    fn repeated_image_failures_ignore_path_churn_but_success_recovers() {
        use crate::toolkit::{ToolError, ToolOutput};
        let failure = Err(ToolError::PermissionDenied("system path".into()));
        let first = image_failure_progress(
            "vision",
            &serde_json::json!({"image":"/tmp/one.jpg"}),
            &failure,
        )
        .expect("image failure must have a stable progress key");
        let second = image_failure_progress(
            "vision",
            &serde_json::json!({"image":"/tmp/two.jpg"}),
            &failure,
        )
        .unwrap();
        assert_eq!(first, second);
        let mut guard = ChatLoopProgress::default();
        assert_eq!(guard.observe(0, std::slice::from_ref(&first)), 0);
        assert_eq!(guard.observe(0, std::slice::from_ref(&second)), 1);
        assert_eq!(guard.observe(0, std::slice::from_ref(&first)), 2);
        assert_eq!(guard.observe(0, std::slice::from_ref(&second)), 3);
        let ok = Ok(ToolOutput::success(
            serde_json::json!({"analysis":"visible scene"}),
        ));
        assert!(image_failure_progress(
            "vision",
            &serde_json::json!({"image":"/api/images/device/image/good.jpg"}),
            &ok
        )
        .is_none());
        assert_eq!(
            guard.observe(1, &[("vision".into(), "visible scene".into())]),
            0
        );
        assert!(
            image_failure_progress("shell", &serde_json::json!({"command":"probe"}), &failure)
                .is_none()
        );
        let corrected_error = Err(ToolError::InvalidArguments("invalid format".into()));
        assert_ne!(
            image_failure_progress("vision", &serde_json::json!({}), &corrected_error).unwrap(),
            first
        );
    }

    #[test]
    fn loop_break_fires_only_after_repeated_failure() {
        assert!(loop_break_message(0, "err").is_none());
        assert!(loop_break_message(1, "err").is_none());
        let msg = loop_break_message(
            2,
            "error sending request for url (https://api.neomind.com/dashboards)",
        )
        .expect("2 failures must break the loop");
        assert!(msg.contains("FAILED 2"), "{msg}");
        assert!(
            msg.contains("api.neomind.com"),
            "must carry the last error: {msg}"
        );
        assert!(
            msg.contains("Tool map"),
            "must state the tool division: {msg}"
        );
        assert!(
            msg.contains("`shell` tool"),
            "must name shell for CLI domains: {msg}"
        );
        assert!(
            msg.contains("file_read/file_write/file_edit"),
            "must route file work: {msg}"
        );
        assert!(
            msg.contains("vision/image_edit"),
            "must route image work: {msg}"
        );
        assert!(msg.contains("neomind dashboard add-components"), "{msg}");
    }

    /// The regression that motivated the extraction: a 8K-class model whose
    /// platform prompt + tools overhead crosses ~5.5K tokens. The old floor
    /// forced ~1.6K of history back in, constructing a prompt larger than
    /// the window itself. The budget must respect the subtraction.
    #[test]
    fn budget_never_exceeds_remaining_capacity() {
        for (max_ctx, overhead) in [
            (8192usize, 6000usize), // the reported-bug zone
            (8192, 7100),           // overhead nearly fills the window
            (8192, 8192),           // overhead alone fills it
            (4096, 2500),           // small custom backend
            (16384, 5000),          // healthy 16K
            (131072, 6000),         // LFM-class
        ] {
            let budget = effective_history_budget(max_ctx, overhead);
            // Saturating form: when the overhead alone fills the window no
            // budget can satisfy the plain inequality — the real claim is
            // that the BUDGET never adds overflow beyond the subtraction.
            let ceiling = max_ctx
                .saturating_sub(overhead)
                .saturating_sub(RESERVE_FOR_RESPONSE);
            assert!(
                budget <= ceiling,
                "budget exceeds remaining capacity: budget={budget} ceiling={ceiling} \
                 overhead={overhead} max={max_ctx}"
            );
        }
    }

    #[test]
    fn healthy_budget_keeps_normal_arithmetic() {
        // 16K window, 5K overhead: 16384 - 5000 - 1024 = 10360.
        assert_eq!(effective_history_budget(16384, 5000), 10360);
        // The old code returned max(10360, 3276) = 10360 too — unchanged here.
    }

    #[test]
    fn starved_budget_degrades_to_zero_not_negative() {
        assert_eq!(effective_history_budget(8192, 8192), 0);
        assert_eq!(effective_history_budget(8192, 9000), 0);
    }

    #[test]
    fn overflow_free_floor_still_helps_small_overheads() {
        // Overhead small → floor (20%) is below the raw budget → no effect.
        // Overhead moderate → raw budget governs. Both directions must hold.
        let b = effective_history_budget(8192, 3000);
        assert_eq!(b, 8192 - 3000 - RESERVE_FOR_RESPONSE);
        assert!(b >= (8192 * 20) / 100);
    }

    #[test]
    fn calibrated_outer_history_budget_aligns_with_inner_and_ewma() {
        // 64K window, thinking prompt budget 51,119, overhead 2,000, EWMA 0.80:
        // hard_max = 65536 - 2000 - 1024 = 62,512;
        // inner_cap = 51119 - 2000 - 200 = 48,919;
        // calibrated raw budget = floor(48919 / 0.80) = 61,148 (< hard_max 62,512).
        let outer = calibrated_outer_history_budget(62_512, 51_119, 2_000, 0.80);
        assert_eq!(outer, 61_148);
        assert!(outer < 62_512);

        // At cold start (factor=1.0), outer aligns cleanly to inner_cap (48,919)
        // instead of waiting until 92% (62,512) so tool-result slimming fires first.
        let cold = calibrated_outer_history_budget(62_512, 51_119, 2_000, 1.0);
        assert_eq!(cold, 48_919);
    }

    #[test]
    fn clap_exit_2_usage_errors_do_not_advance_halt_no_progress() {
        let mut progress = ChatLoopProgress::default();
        let clap_err_1 = vec![(
            "shell:bad1".to_string(),
            serde_json::json!({
                "exit_code": 2,
                "stderr": "error: unexpected argument '--bad' found\n\nUsage: neomind device list"
            })
            .to_string(),
        )];
        let clap_err_2 = vec![(
            "shell:bad2".to_string(),
            serde_json::json!({
                "exit_code": 2,
                "stderr": "error: unexpected argument '--other' found\n\nUsage: neomind device list"
            })
            .to_string(),
        )];
        // Distinct clap exit-2 flag retries (active syntax exploration) do not advance the streak
        assert_eq!(progress.observe(1, &clap_err_1), 0);
        assert_eq!(progress.observe(1, &clap_err_2), 0);

        // Repeating the IDENTICAL clap exit-2 call with zero new calls DOES advance the streak
        assert_eq!(progress.observe(0, &clap_err_2), 1);
        assert_eq!(progress.observe(0, &clap_err_2), 2);

        // Non-clap identical results still count normally
        let ok_same = vec![(
            "shell:ok".to_string(),
            serde_json::json!({"exit_code": 0, "stdout": "[]"}).to_string(),
        )];
        assert_eq!(progress.observe(1, &ok_same), 0);
        assert_eq!(progress.observe(0, &ok_same), 1);
        assert_eq!(progress.observe(0, &ok_same), 2);
    }

    #[test]
    fn shell_loop_hint_fires_early_on_failing_streaks() {
        let mut cmds = std::collections::VecDeque::from([
            "neomind dashboard remove-components --id d1".to_string(),
            "neomind dashboard remove-components --ids d1".to_string(),
        ]);
        // Failing round triggers sharper syntax hint right at streak == 2
        let (key, streak) = failing_or_similar_shell_streak(&cmds, true).unwrap();
        assert_eq!(key, "dashboard remove-components");
        assert_eq!(streak, 2);
        let hint = shell_loop_hint(&key, streak, true).unwrap();
        assert!(hint.contains("neomind dashboard remove-components --help"));
        assert!(hint.contains("params"));

        // Non-failing round still waits for LOOP_STREAK_THRESHOLD (4)
        assert!(failing_or_similar_shell_streak(&cmds, false).is_none());
        cmds.push_back("neomind dashboard remove-components d1".to_string());
        assert!(shell_loop_hint(&key, 3, true).is_none());
        assert!(shell_loop_hint(&key, 3, false).is_none());
        cmds.push_back("neomind dashboard remove-components d1 --ids a".to_string());
        let (_, streak4) = failing_or_similar_shell_streak(&cmds, false).unwrap();
        assert_eq!(streak4, 4);
        assert!(shell_loop_hint(&key, streak4, false).is_some());

        // Host shell command streaks must NOT tell the model to run `neomind <host_cmd> --help`.
        let host_hint =
            shell_loop_hint_for_command("bash /Users/x/Library/Application", 2, true, false)
                .expect("host hint at streak 2");
        assert!(!host_hint.contains("neomind bash"));
        assert!(host_hint.contains("$NEOMIND_DATA_DIR"));
    }

    #[test]
    fn continuation_source_turn_id_handles_user_message_and_inline_resume() {
        // Normal user "continue" turn: the user message was appended and
        // `call_site_turn` was incremented, so prior work lives on turn - 1.
        assert_eq!(continuation_source_turn_id(5, true), 4);
        assert_eq!(continuation_source_turn_id(0, true), 0);

        // Same-turn auto-resume after inline compaction: no synthetic user
        // message is appended and `turn_count` stays at `call_site_turn`.
        assert_eq!(continuation_source_turn_id(5, false), 5);
        assert_eq!(continuation_source_turn_id(1, false), 1);
    }

    #[test]
    fn resolve_session_prefers_chinese_respects_most_recent_language_switch() {
        assert!(resolve_session_prefers_chinese(
            "继续",
            &["你好，帮我查下设备"]
        ));
        // Switching to English must not be hijacked back to Chinese by an older turn.
        assert!(!resolve_session_prefers_chinese(
            "Why?",
            &["Please explain MQTT", "你好"]
        ));
        assert!(resolve_session_prefers_chinese(
            "Why?",
            &["继续", "帮我查一下"]
        ));
        assert!(!resolve_session_prefers_chinese(
            "Reply in English only",
            &["帮我查一下"]
        ));
    }
}
