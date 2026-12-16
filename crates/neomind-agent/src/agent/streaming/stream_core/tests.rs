use super::loop_guards::{
    ChatLoopProgress, FAMILY_LOOP_BREAK_AFTER_FAILURES, LOOP_BREAK_AFTER_FAILURES,
    LOOP_FINGERPRINT_RING, ThrashGuard, failing_or_similar_shell_streak, image_failure_progress,
    loop_break_message, loop_break_message_with_limit, resolve_session_prefers_chinese,
    shell_loop_hint, shell_loop_hint_for_command, tool_round_fingerprint,
};
use super::turn_prep::{RESERVE_FOR_RESPONSE, continuation_source_turn_id};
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
        use crate::toolkit::tool::{ToolOutput, effective_success};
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
        assert!(
            image_failure_progress(
                "vision",
                &serde_json::json!({"image":"/api/images/device/image/good.jpg"}),
                &ok
            )
            .is_none()
        );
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

        // Family payload-churn tier uses limit = 4 while exact identical retry stays 2.
        assert_eq!(LOOP_BREAK_AFTER_FAILURES, 2);
        assert_eq!(FAMILY_LOOP_BREAK_AFTER_FAILURES, 4);
        assert!(
            loop_break_message_with_limit(2, FAMILY_LOOP_BREAK_AFTER_FAILURES, "err").is_none()
        );
        assert!(
            loop_break_message_with_limit(3, FAMILY_LOOP_BREAK_AFTER_FAILURES, "err").is_none()
        );
        let fam_msg =
            loop_break_message_with_limit(4, FAMILY_LOOP_BREAK_AFTER_FAILURES, "conflict")
                .expect("4 family failures must break the loop");
        assert!(fam_msg.contains("FAILED 4"), "{fam_msg}");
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
        // Short numeric / IP-range replies inherit prior Chinese/English turns cleanly.
        assert!(resolve_session_prefers_chinese(
            "",
            &["1", "93.1-93.255", "局域网扫描看看"]
        ));
        assert!(!resolve_session_prefers_chinese("", &["1", "scan the LAN"]));
    }

    #[test]
    fn is_background_task_action_detects_task_tool_and_legacy_task_id_calls() {
        assert!(super::loop_guards::is_background_task_action(
            "task",
            &serde_json::json!({ "action": "list" })
        ));
        assert!(super::loop_guards::is_background_task_action(
            "task",
            &serde_json::json!({ "action": "wait", "task_id": "t1", "until": "READY" })
        ));
        assert!(super::loop_guards::is_background_task_action(
            "shell",
            &serde_json::json!({ "task_id": "t1", "task_action": "wait" })
        ));
        assert!(!super::loop_guards::is_background_task_action(
            "shell",
            &serde_json::json!({ "command": "ls" })
        ));
        assert!(!super::loop_guards::is_background_task_action(
            "shell",
            &serde_json::json!({ "task_id": "   ", "command": "ls" })
        ));
        assert!(!super::loop_guards::is_background_task_action(
            "file_read",
            &serde_json::json!({ "task_id": "t1" })
        ));
    }

    #[tokio::test]
    async fn shell_and_task_tool_schemas_stay_static_after_handoff() {
        use crate::llm::LlmInterface;
        use crate::toolkit::shell::{ShellConfig, ShellTool};
        use crate::toolkit::{TaskTool, Tool, ToolRegistry};
        use std::sync::Arc;

        let tm = Arc::new(crate::toolkit::shell::SessionTaskManager::with_timeouts(
            std::time::Duration::from_millis(20),
            std::time::Duration::from_secs(5),
        ));
        let shell = Arc::new(ShellTool::new(ShellConfig::default()).for_chat_session("s-schema"));
        shell.set_task_manager(Arc::clone(&tm));
        let task_tool = Arc::new(TaskTool::new().for_chat_session("s-schema"));
        task_tool.set_task_manager(Arc::clone(&tm));

        let mut registry = ToolRegistry::new();
        registry.register(shell.clone());
        registry.register(task_tool.clone());

        let defs = vec![
            neomind_core::llm::backend::ToolDefinition {
                name: shell.name().to_string(),
                description: shell.description().to_string(),
                parameters: shell.parameters(),
            },
            neomind_core::llm::backend::ToolDefinition {
                name: task_tool.name().to_string(),
                description: task_tool.description().to_string(),
                parameters: task_tool.parameters(),
            },
        ];
        let llm = LlmInterface::new(Default::default());
        llm.set_tool_definitions(defs).await;

        assert!(
            llm.get_tool_definitions().await[0]
                .parameters
                .get("properties")
                .and_then(|p| p.get("task_id"))
                .is_none()
        );

        #[cfg(unix)]
        let mut cmd = tokio::process::Command::new("/bin/sh");
        #[cfg(unix)]
        cmd.arg("-c").arg("sleep 0.5");
        #[cfg(windows)]
        let mut cmd = tokio::process::Command::new("cmd");
        #[cfg(windows)]
        cmd.arg("/C").arg("ping -n 2 127.0.0.1 >nul");
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let child = cmd.spawn().unwrap();
        match tm.adopt_running_process(
            "s-schema",
            "sleep 0.5".to_string(),
            child,
            Arc::new(std::sync::Mutex::new(
                crate::toolkit::shell::tasks::ByteRing::new(1024),
            )),
            Arc::new(std::sync::Mutex::new(
                crate::toolkit::shell::tasks::ByteRing::new(1024),
            )),
            None,
            None,
            std::time::Instant::now(),
            0,
            std::time::Duration::from_secs(5),
        ) {
            crate::toolkit::shell::AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected Adopted"),
        }

        // After adoption, shell stays strictly 5 fields and task stays 4 fields.
        let shell_props = shell.parameters()["properties"].as_object().unwrap().len();
        let task_props = task_tool.parameters()["properties"]
            .as_object()
            .unwrap()
            .len();
        assert_eq!(shell_props, 5);
        assert_eq!(task_props, 4);
        assert!(shell.parameters()["properties"].get("task_id").is_none());
        assert!(task_tool.parameters()["properties"].get("until").is_some());
        tm.stop_all_for_session("s-schema").await;
    }

    #[test]
    fn freshly_injected_failed_bg_result_is_not_prior_folded_on_round_1() {
        use super::turn_prep::prior_len_excluding_unanswered_bg_results;
        use crate::agent::types::{AgentInternalState, AgentMessage, ToolCall};

        let failed_payload = serde_json::json!({
            "task_id": "t1",
            "command": "python3 fail.py",
            "status": "failed",
            "exit_code": 1,
            "stdout": "",
            "stderr": format!("Traceback (most recent call last): {}", "E".repeat(360)),
            "background_result": true,
            "timed_out": false
        })
        .to_string();
        assert!(failed_payload.len() >= 300);

        let bg_call = ToolCall {
            name: "task".to_string(),
            id: "bg_t1".to_string(),
            arguments: serde_json::json!({
                "action": "status",
                "task_id": "t1",
            }),
            result: Some(serde_json::from_str(&failed_payload).unwrap()),
            round: Some(1),
        };

        // Path B (idle auto-continue): [user, assistant, assistant(bg_t1), tool(bg_t1)]
        let mut st = AgentInternalState::new("s-bg-fold".to_string());
        st.push_message(AgentMessage::user("run fail.py"));
        st.push_message(AgentMessage::assistant("started t1"));
        st.push_message(AgentMessage::assistant_with_tools(
            "",
            vec![bg_call.clone()],
        ));
        st.push_message(AgentMessage::tool_result("task", &failed_payload));

        let prior_b = st.memory.len();
        let fold_b = prior_len_excluding_unanswered_bg_results(&st.memory, prior_b);
        assert_eq!(fold_b, 2, "Path B must exclude trailing unanswered bg_t1");
        let mut win_b = st.memory.clone();
        crate::agent::streaming::context::apply_turn_observation_masking_with_opts(
            &mut win_b,
            0,
            None,
            None,
            64_000,
            &mut st,
            false,
            None,
            Some(fold_b),
        );
        assert!(
            !win_b[3].content.starts_with("[masked observation:"),
            "Path B failed bg_t1 must stay verbatim for Round 1, got: {}",
            win_b[3].content
        );

        // Path A (budget reached -> next user turn): [... bg_t1, user("怎么报错了")]
        st.push_message(AgentMessage::user("怎么报错了"));
        let prior_a = st.memory.len().saturating_sub(1);
        let fold_a = prior_len_excluding_unanswered_bg_results(&st.memory, prior_a);
        assert_eq!(fold_a, 2, "Path A must still exclude unanswered bg_t1");

        // Next turn AFTER assistant already answered bg_t1: fold_next includes bg_t1.
        st.push_message(AgentMessage::assistant("失败原因是脚本抛出异常。"));
        st.push_message(AgentMessage::user("下一个问题"));
        let prior_next = st.memory.len().saturating_sub(1);
        let fold_next = prior_len_excluding_unanswered_bg_results(&st.memory, prior_next);
        assert_eq!(fold_next, prior_next);
        let mut win_next = st.memory.clone();
        crate::agent::streaming::context::apply_turn_observation_masking_with_opts(
            &mut win_next,
            0,
            None,
            None,
            64_000,
            &mut st,
            false,
            None,
            Some(fold_next),
        );
        assert!(
            win_next[3].content.starts_with("[masked observation:"),
            "Prior answered failed bg_t1 should fold on subsequent turn, got: {}",
            win_next[3].content
        );
    }

    #[test]
    fn xml_tool_call_helpers_detect_and_hold_back_arg_key_prefixes() {
        use super::stream_phase::{find_xml_tool_block_open, partial_xml_tool_prefix_pos};

        assert_eq!(
            find_xml_tool_block_open("ok <tool_call>task<arg_key>action</arg_key>"),
            Some((3, "<tool_call>", "</tool_call>"))
        );
        assert_eq!(
            find_xml_tool_block_open("ok <tool_calls><invoke name=\"x\"/>"),
            Some((3, "<tool_calls>", "</tool_calls>"))
        );
        assert_eq!(partial_xml_tool_prefix_pos("hello <tool_ca"), Some(6));
        assert_eq!(partial_xml_tool_prefix_pos("hello <"), Some(6));
        assert_eq!(partial_xml_tool_prefix_pos("hello < 5"), None);
    }

    #[test]
    fn format_running_bg_tasks_note_handles_empty_and_truncates_safely() {
        use super::round_prep::format_running_bg_tasks_note;
        use crate::toolkit::shell::tasks::BackgroundTaskSnapshot;

        assert!(format_running_bg_tasks_note(&[], true).is_none());
        assert!(format_running_bg_tasks_note(&[], false).is_none());

        let long_cn = format!("python3 /tmp/{}/mock_bridge.py", "目录".repeat(70));
        let snap = BackgroundTaskSnapshot {
            id: "t1".to_string(),
            session_id: "s1".to_string(),
            command: long_cn,
            status: "running".to_string(),
            started_at_ms: 0,
            finished_at_ms: None,
            elapsed_ms: 33_000,
            exit_code: None,
            output_tail: String::new(),
            manually_stopped: false,
            ttl_remaining_secs: Some(267),
        };

        let note = format_running_bg_tasks_note(std::slice::from_ref(&snap), true).unwrap();
        assert!(note.contains("t1"), "{note}");
        assert!(note.contains("..."), "{note}");
        assert!(
            note.contains(r#"task({"action":"stop","task_id":"t1"})"#),
            "{note}"
        );
        assert!(note.contains("auto-resume on exit"), "{note}");
        assert!(note.contains("do NOT claim completion"), "{note}");
        // Command preview comes from `snap.command`; verify the framing itself uses no CJK prose.
        assert!(!note.contains("当前仍在运行"), "{note}");
        assert!(!note.contains("自动续写"), "{note}");

        let tool_free_note =
            format_running_bg_tasks_note(std::slice::from_ref(&snap), false).unwrap();
        assert!(
            tool_free_note.contains("Do NOT output any tool calls"),
            "{tool_free_note}"
        );
        assert!(
            !tool_free_note.contains(r#"call `task({"action":"stop""#),
            "{tool_free_note}"
        );
    }

    #[test]
    fn file_mutation_wave_split_defers_trailing_shell_and_reads() {
        use super::tool_batch::should_defer_after_file_mutation;

        // [file_edit, shell] -> first_file_mut_idx = Some(0) -> defer idx=1 shell
        assert!(!should_defer_after_file_mutation(0, "file_edit", Some(0)));
        assert!(should_defer_after_file_mutation(1, "shell", Some(0)));

        // [file_write, file_read] -> defer idx=1 file_read
        assert!(!should_defer_after_file_mutation(0, "file_write", Some(0)));
        assert!(should_defer_after_file_mutation(1, "file_read", Some(0)));
        assert!(should_defer_after_file_mutation(2, "task", Some(0)));

        // [shell, file_write] -> leading shell idx=0 is NOT deferred behind idx=1 file_write
        assert!(!should_defer_after_file_mutation(0, "shell", Some(1)));
        assert!(!should_defer_after_file_mutation(1, "file_write", Some(1)));

        // [file_read, shell] -> first_file_mut_idx = None -> nothing deferred
        assert!(!should_defer_after_file_mutation(0, "file_read", None));
        assert!(!should_defer_after_file_mutation(1, "shell", None));
    }

    #[test]
    fn xml_tool_stream_filter_suppresses_chunked_tool_calls_and_preserves_prose() {
        use super::stream_phase::XmlToolStreamFilter;

        let mut f = XmlToolStreamFilter::default();
        let chunks = [
            "已完成，",
            "我将先写入 <to",
            "ol_call>file_write<arg_key>path</arg_key>",
            "<arg_value>/tmp/calc tool.py</arg_value>\n<arg_key>content</arg_key>",
            "<arg_value>print(400)\n</arg_value></to",
            "ol_call> 然后汇总结论。遗留截断 <tool_ca",
        ];
        let mut emitted = String::new();
        for c in chunks {
            emitted.push_str(&f.push(c));
        }
        emitted.push_str(&f.flush());
        assert_eq!(emitted, "已完成，我将先写入  然后汇总结论。遗留截断 ");

        let mut f2 = XmlToolStreamFilter::default();
        let out2 = format!("{}{}", f2.push("数值满足 x < 5"), f2.flush());
        assert_eq!(out2, "数值满足 x < 5");
    }

    #[test]
    fn is_incomplete_tool_tail_catches_truncated_xml_and_json_only() {
        use super::stream_phase::is_incomplete_tool_tail;

        assert!(is_incomplete_tool_tail(
            "<tool_call>file_write<arg_key>path"
        ));
        assert!(is_incomplete_tool_tail("   <tool_ca"));
        assert!(is_incomplete_tool_tail(
            "[{\"name\":\"shell\",\"arguments\":{"
        ));
        assert!(!is_incomplete_tool_tail("x < 5"));
        assert!(!is_incomplete_tool_tail("[note] normal list prefix"));
    }

    #[test]
    fn should_defer_after_task_stop_splits_shell_and_task_behind_stop() {
        use super::tool_batch::{is_task_stop_call, should_defer_after_task_stop};

        assert!(is_task_stop_call(
            "task",
            &serde_json::json!({"action": "stop", "task_id": "t2"})
        ));
        assert!(is_task_stop_call(
            "task",
            &serde_json::json!({"task_action": " stop ", "task_id": "t2"})
        ));
        assert!(is_task_stop_call(
            "shell",
            &serde_json::json!({"task_id": "t2", "action": "stop"})
        ));
        assert!(is_task_stop_call(
            "shell",
            &serde_json::json!({"command": "stop t2"})
        ));
        assert!(is_task_stop_call(
            "shell",
            &serde_json::json!({"command": "task_id=t2 action=stop"})
        ));
        assert!(!is_task_stop_call(
            "task",
            &serde_json::json!({"action": "status", "task_id": "t2"})
        ));
        assert!(!is_task_stop_call(
            "shell",
            &serde_json::json!({"command": "python3 timer.py"})
        ));

        // Any stop stays in wave1 regardless of position; non-stop shell/task defer to wave2.
        assert!(!should_defer_after_task_stop("task", true, true));
        assert!(should_defer_after_task_stop("shell", false, true));
        assert!(should_defer_after_task_stop("task", false, true));
        assert!(!should_defer_after_task_stop("file_read", false, true));
        assert!(!should_defer_after_task_stop("shell", false, false));
    }

    #[test]
    fn host_shell_loop_hint_omits_neomind_cli_help() {
        let hint = shell_loop_hint_for_command("python3 timer.py", 4, false, false)
            .expect("host streak hint at threshold");
        assert!(hint.contains("host shell"));
        assert!(!hint.contains("neomind <domain> --help"));
        assert!(!hint.contains("Domain index"));

        let cli_hint = shell_loop_hint_for_command("device list", 4, false, true)
            .expect("cli streak hint at threshold");
        assert!(cli_hint.contains("neomind <domain> --help"));
    }

    #[test]
    fn no_tool_reply_only_treats_bg_tasks_active_when_turn_has_context_or_continuation() {
        use super::no_tool_reply::should_treat_bg_tasks_as_active_for_no_tool_turn as active;

        // Fresh user turn with zero tools (e.g. "stop t1" or "create alert rule") must NOT short-circuit.
        assert!(!active(true, false, 0, true, false));
        // Undelivered platform action must NOT short-circuit even if a sibling daemon is running.
        assert!(!active(true, true, 1, false, false));
        // Current turn handed off a task or consumed injected bg results or is synthetic continuation.
        assert!(active(true, false, 1, false, false));
        assert!(active(true, false, 0, false, false));
        assert!(active(true, false, 0, true, true));
        assert!(!active(false, false, 1, false, true));
    }

    #[test]
    fn synthetic_continuation_resolves_real_user_message_instead_of_english_trigger() {
        use crate::agent::types::AgentMessage;

        let synthetic_prompt = "Background task(s) t1 finished, while t2 is still running — output only a 1–2 sentence progress note and wait for auto-resume.";
        let memory = vec![
            AgentMessage::user("帮我编写 timer.py 并运行后总结".to_string()),
            AgentMessage::assistant("已启动后台任务".to_string()),
        ];

        let effective = super::resolve_effective_user_message(true, synthetic_prompt, &memory);
        assert_eq!(effective, "帮我编写 timer.py 并运行后总结");

        let mut bb = crate::tool_graph::EntityBlackboard::default();
        // Simulating empty CLI list failing to trigger memory note heuristic from "progress note".
        bb.observe_tool_result(
            "shell",
            &serde_json::json!({"command": "neomind device list"}),
            true,
            "[]",
        );
        let hint =
            crate::tool_graph::build_frontier_hint_for_turn(&effective, &mut bb, true, false);
        assert!(
            !hint
                .as_deref()
                .unwrap_or("")
                .contains("memory(action=\"read\""),
            "must not infer memory note from synthetic prompt: {:?}",
            hint
        );
    }
}
