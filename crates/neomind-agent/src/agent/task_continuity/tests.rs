use super::*;

#[test]
fn extract_domain_action_skips_global_cli_flags() {
    let args = serde_json::json!({
        "command": "neomind --json rule create --name x"
    });
    assert_eq!(
        extract_operation_domain_action("shell", &args),
        (Some("rule".to_string()), Some("create".to_string()))
    );
    let mid = serde_json::json!({
        "command": "neomind extension --json config weather"
    });
    assert_eq!(
        extract_operation_domain_action("shell", &mid),
        (Some("extension".to_string()), Some("config".to_string()))
    );
}

#[test]
fn correct_overwrites_goal_and_clears_next() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "写天气到墨水屏".into(),
        object: Some("screen-a".into()),
        content: Some("晴".into()),
    });
    s.set_next_action("call render_text", "planner");
    s.apply_directive(TaskDirective::Correct {
        goal: "写到 eink EK410".into(),
        object: Some("EK410".into()),
        content: None,
        method: None,
        exclude_routes: vec![],
    });
    assert_eq!(s.goal.as_deref(), Some("写到 eink EK410"));
    assert_eq!(s.object.as_deref(), Some("EK410"));
    assert_eq!(s.content.as_deref(), Some("晴")); // content kept when correction omits it
    assert!(s.next_action.is_none());
    assert_eq!(s.status, TaskStatus::Active);
}

#[test]
fn cancel_stops_and_blocks_writes() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "render".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "neomind ext invoke render");
    assert!(s.may_execute_write(&fp));
    s.apply_directive(TaskDirective::Cancel);
    assert_eq!(s.status, TaskStatus::Cancelled);
    assert!(!s.may_execute_write(&fp));
    assert_eq!(
        s.dispatch_mutating_write(&fp),
        WriteDispatch::BlockedCancelled
    );
    assert_eq!(
        s.apply_directive(TaskDirective::Continue),
        ApplyOutcome::Ignored {
            reason: "cancelled"
        }
    );
}

#[test]
fn continue_does_not_replay_successful_write() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "写天气".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "render_text EK410");
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"render_text EK410"}"#,
        Some(fp.clone()),
    );
    s.mark_operation_running(&op);
    s.complete_operation_succeeded(
        &op,
        StructuredResult {
            success: true,
            summary: "render queued".into(),
            body: "queued".into(),
            details_ref: None,
        },
        ["ack-queued-1".into()],
    );
    // Evidence-only confirm
    s.confirm_step_from_tool("shell", &fp, "ack-queued-1", "render queued");
    s.apply_directive(TaskDirective::Continue);
    assert_eq!(s.status, TaskStatus::Active);
    assert!(
        !s.may_execute_write(&fp),
        "continue must not replay a write that already succeeded"
    );
    assert!(matches!(
        s.dispatch_mutating_write(&fp),
        WriteDispatch::PreferKnown { .. }
    ));
    assert_eq!(s.confirmed_steps.len(), 1);
    assert!(matches!(
        s.confirmed_steps[0].source,
        StepSource::ToolResult { .. }
    ));
}

#[test]
fn complete_requires_evidence_id_not_narration() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "done?".into(),
        object: None,
        content: None,
    });
    // No complete_with_evidence → still Active even if model would claim done.
    assert_eq!(s.status, TaskStatus::Active);
    assert!(s.complete_with_evidence("device:EK410:ack"));
    assert!(matches!(
        s.status,
        TaskStatus::Completed { evidence_id } if evidence_id == "device:EK410:ack"
    ));
}

#[test]
fn parse_continue_correct_cancel_zh_en() {
    assert_eq!(parse_user_directive("继续"), Some(TaskDirective::Continue));
    assert_eq!(
        parse_user_directive("continue"),
        Some(TaskDirective::Continue)
    );
    assert_eq!(parse_user_directive("取消"), Some(TaskDirective::Cancel));
    assert_eq!(parse_user_directive("cancel"), Some(TaskDirective::Cancel));
    match parse_user_directive("改成 eink 屏 EK410") {
        Some(TaskDirective::Correct { goal, object, .. }) => {
            assert!(goal.contains("eink"));
            assert_eq!(object.as_deref(), Some("EK410"));
        }
        other => panic!("expected Correct, got {other:?}"),
    }
    // Round 1: ordinary / re-send phrases are Turns, not directives.
    assert!(parse_user_directive("把天气写到屏幕").is_none());
    assert!(parse_user_directive("再发送一次").is_none());
    assert!(parse_user_directive("好的").is_none());
    assert!(parse_user_directive("你好").is_none());
    // Confirm phrases are not directives — request consumption is required.
    assert!(parse_user_directive("确认重跑").is_none());
    assert!(parse_user_directive("confirm re-run").is_none());
    assert!(is_authorize_new_operation_phrase("确认重跑"));
    assert!(is_authorize_new_operation_phrase("confirm re-run"));
}

#[test]
fn route_polarity_chinese_prefix_before_webhook_is_char_boundary_safe() {
    // 10 CJK chars = 30 bytes before "webhook". A raw `idx - 28` byte
    // window lands mid-char and used to panic on slice.
    let padded = "一二三四五六七八九十webhook";
    assert_eq!(
        route_polarity(&padded.to_lowercase(), NOTIFY_WEBHOOK_TERMS),
        RoutePolarity::Neutral
    );
    let rejected = "一二三四五六七八九十不要用webhook";
    assert_eq!(
        route_polarity(&rejected.to_lowercase(), NOTIFY_WEBHOOK_TERMS),
        RoutePolarity::Rejected
    );
    // Full directive path must also survive the same UTF-8 lookback.
    match parse_user_directive("一二三四五六七八九十不是 webhook，用设备原生命令")
    {
        Some(TaskDirective::Correct {
            method,
            exclude_routes,
            ..
        }) => {
            assert_eq!(method, Some(ExecutionMethod::DeviceNativeCommand));
            assert!(exclude_routes.contains(&ExcludedRoute::NotificationOrWebhook));
        }
        other => panic!("expected zh padded route Correct, got {other:?}"),
    }
}

#[test]
fn correction_binds_device_method_and_excludes_webhook_push() {
    // Acceptance: after “not webhook, use device-native command”,
    // constraints bind (no eink/weather keyword branch).
    match parse_user_directive("not webhook, use device-native command") {
        Some(TaskDirective::Correct {
            method,
            exclude_routes,
            ..
        }) => {
            assert_eq!(method, Some(ExecutionMethod::DeviceNativeCommand));
            assert!(exclude_routes.contains(&ExcludedRoute::NotificationOrWebhook));
            assert!(!exclude_routes.contains(&ExcludedRoute::DeviceNativeCommand));
        }
        other => panic!("expected route Correct, got {other:?}"),
    }
    match parse_user_directive("不是 webhook，用设备原生命令") {
        Some(TaskDirective::Correct {
            method,
            exclude_routes,
            ..
        }) => {
            assert_eq!(method, Some(ExecutionMethod::DeviceNativeCommand));
            assert!(exclude_routes.contains(&ExcludedRoute::NotificationOrWebhook));
            assert!(!exclude_routes.contains(&ExcludedRoute::DeviceNativeCommand));
        }
        other => panic!("expected zh route Correct, got {other:?}"),
    }
    // Ordinary goal statements stay Turns (no reject cue).
    assert!(parse_user_directive("把天气写到屏幕").is_none());
    assert!(parse_user_directive("configure the webhook for weather").is_none());
}

#[test]
fn correction_opposite_does_not_ban_preferred_webhook() {
    // EN: reject device, prefer webhook — must NOT exclude webhook.
    match parse_user_directive("don't use device, use webhook") {
        Some(TaskDirective::Correct {
            method,
            exclude_routes,
            ..
        }) => {
            assert!(
                exclude_routes.contains(&ExcludedRoute::DeviceNativeCommand),
                "device path must be excluded: {exclude_routes:?}"
            );
            assert!(
                !exclude_routes.contains(&ExcludedRoute::NotificationOrWebhook),
                "preferred webhook must not be banned: {exclude_routes:?}"
            );
            assert!(
                method.is_none(),
                "must not force device-native method when device was rejected"
            );
        }
        other => panic!("expected opposite Correct, got {other:?}"),
    }
    // ZH opposite.
    match parse_user_directive("不要用设备，用 webhook") {
        Some(TaskDirective::Correct {
            method,
            exclude_routes,
            ..
        }) => {
            assert!(exclude_routes.contains(&ExcludedRoute::DeviceNativeCommand));
            assert!(!exclude_routes.contains(&ExcludedRoute::NotificationOrWebhook));
            assert!(method.is_none());
        }
        other => panic!("expected zh opposite Correct, got {other:?}"),
    }

    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::Correct {
        goal: "don't use device, use webhook".into(),
        object: None,
        content: None,
        method: None,
        exclude_routes: vec![ExcludedRoute::DeviceNativeCommand],
    });
    let call_site = s.note_user_turn();
    let dc_args = serde_json::json!({
        "device": "cam-1",
        "command": "render_text",
        "params": {"text": "x"}
    });
    let fp = crate::agent::streaming::mutating_write_fingerprint("device_command", &dc_args)
        .expect("device_command write");
    match evaluate_mutating_gate(&mut s, "device_command", &dc_args, &fp, None, call_site) {
        MutatingGateOutcome::Block { message, .. } => {
            assert!(
                message.contains("device-native") || message.contains("excluded"),
                "{message}"
            );
        }
        other => {
            panic!("device_command must be blocked after opposite correction, got {other:?}")
        }
    }
    let push_args = serde_json::json!({
        "command": "neomind push start weather-screen"
    });
    let fp_push = crate::agent::streaming::mutating_write_fingerprint("shell", &push_args)
        .expect("push write");
    match evaluate_mutating_gate(&mut s, "shell", &push_args, &fp_push, None, call_site) {
        MutatingGateOutcome::Proceed { .. } => {}
        other => panic!("preferred webhook/push must proceed, got {other:?}"),
    }
}

#[test]
fn extract_object_prefix_offsets_stay_on_original_text() {
    // Lowercasing K (U+212A, 3 bytes) → "k" (1 byte) shortens the
    // string; searching a lowercased copy then slicing the original
    // used to panic mid-char. Ids stay short so the digit+alpha token
    // loop does not short-circuit before the prefix path.
    assert_eq!(extract_object("Kdevice:xy"), Some("xy".into()));
    assert_eq!(extract_object("K@device:ab"), Some("ab".into()));
    // İ (U+0130) expands under to_lowercase; ASCII-CI on original is safe.
    assert_eq!(extract_object("İdevice:zz"), Some("zz".into()));
    assert_eq!(extract_object("DEVICE:EK410"), Some("EK410".into()));
}

#[test]
fn goal_object_name_id_at_same_device_same_verdict() {
    assert!(goal_objects_equivalent("cam-1", "device:cam-1"));
    assert!(goal_objects_equivalent("cam-1", "@device:cam-1"));
    assert!(goal_objects_equivalent("device:cam-1", "CAM-1"));
    assert!(!goal_objects_equivalent("cam-1", "cam-2"));

    let mut s = TaskState::default();
    // Object as display-ish id form from @ / device: prefix — same device.
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update screen".into(),
        object: Some("device:cam-1".into()),
        content: None,
    });
    s.method = Some(ExecutionMethod::DeviceNativeCommand);
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "adapter_accepted"
        }),
        Some("op-at"),
    );
    assert!(s.evaluate_goal_claim(GoalClaimKind::CommandSent).is_ok());

    // Bare id object vs same evidence.
    let mut s2 = TaskState::default();
    s2.apply_directive(TaskDirective::SetGoal {
        goal: "update screen".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s2.method = Some(ExecutionMethod::DeviceNativeCommand);
    s2.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "adapter_accepted"
        }),
        Some("op-bare"),
    );
    assert_eq!(
        s.evaluate_goal_claim(GoalClaimKind::CommandSent).is_ok(),
        s2.evaluate_goal_claim(GoalClaimKind::CommandSent).is_ok()
    );
    match (s.system_goal_status(), s2.system_goal_status()) {
        (
            SystemGoalStatus::CompleteEligible {
                task_complete_ok: true,
                ..
            },
            SystemGoalStatus::CompleteEligible {
                task_complete_ok: true,
                ..
            },
        ) => {}
        (a, b) => panic!("name/id/@ must yield same verdict: {a:?} vs {b:?}"),
    }
}

#[test]
fn ordinary_device_command_without_set_goal_yields_useful_goal_status() {
    // NL → tools → End: no prefilled TaskState / SetGoal.
    let mut s = TaskState::default();
    assert!(matches!(
        s.system_goal_status(),
        SystemGoalStatus::NotApplicable
    ));
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "reboot"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "reboot",
            "delivery": "adapter_accepted"
        }),
        Some("op-nl-1"),
    );
    assert!(s.goal.is_some(), "auto-bind goal from device_command");
    assert_eq!(s.object.as_deref(), Some("cam-1"));
    assert_eq!(s.method, Some(ExecutionMethod::DeviceNativeCommand));
    let status = s.system_goal_status();
    match &status {
        SystemGoalStatus::CompleteEligible {
            task_complete_ok: true,
            level: GoalEvidenceLevel::CommandDispatched,
            operation_id: Some(op),
            ..
        } => assert_eq!(op, "op-nl-1"),
        other => panic!("expected useful CompleteEligible from device_command, got {other:?}"),
    }
    // Later unrelated current_operation_id must not hide the goal set.
    s.current_operation_id = "op-other".into();
    match s.system_goal_status() {
        SystemGoalStatus::CompleteEligible {
            operation_id: Some(op),
            ..
        } => assert_eq!(op, "op-nl-1"),
        other => panic!("goal-set status must ignore stray current op, got {other:?}"),
    }

    // End → stamp → reload: history keeps goalStatus without TaskState.
    let mut agent = crate::agent::types::AgentInternalState::new("nl-goal".into());
    agent.push_message(crate::agent::types::AgentMessage::user(
        "reboot cam-1 please",
    ));
    agent.push_message(crate::agent::types::AgentMessage::assistant(
        "command dispatched",
    ));
    agent.task_state = s;
    let stamped = agent.task_state.system_goal_status();
    agent.stamp_final_goal_on_last_assistant(stamped.clone(), StreamEndReason::Normal);
    let snap = agent.memory.clone();
    // Simulate reload: restore messages only — no TaskState / SetGoal seed.
    let mut reloaded = crate::agent::types::AgentInternalState::new("nl-goal".into());
    reloaded.restore_memory(snap);
    assert!(
        matches!(
            reloaded.task_state.system_goal_status(),
            SystemGoalStatus::NotApplicable
        ),
        "reload must not recompute from empty TaskState"
    );
    let last = reloaded
        .memory
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .expect("assistant");
    assert_eq!(last.goal_status.as_ref(), Some(&stamped));
    assert_eq!(last.end_reason, Some(StreamEndReason::Normal));
    match last.goal_status.as_ref().unwrap() {
        SystemGoalStatus::CompleteEligible {
            task_complete_ok: true,
            level: GoalEvidenceLevel::CommandDispatched,
            operation_id: Some(op),
            ..
        } => assert_eq!(op, "op-nl-1"),
        other => panic!("reloaded history goalStatus must stay useful, got {other:?}"),
    }
}

#[test]
fn continue_keeps_corrected_constraints_and_blocks_push() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update the screen".into(),
        object: Some("cam-1".into()),
        content: Some("晴".into()),
    });
    // User was on a push path; corrects to device-native.
    s.apply_directive(TaskDirective::Correct {
        goal: "not webhook, use device-native command on cam-1".into(),
        object: Some("cam-1".into()),
        content: None, // keep prior content
        method: Some(ExecutionMethod::DeviceNativeCommand),
        exclude_routes: vec![ExcludedRoute::NotificationOrWebhook],
    });
    assert_eq!(s.content.as_deref(), Some("晴"));
    assert_eq!(s.method, Some(ExecutionMethod::DeviceNativeCommand));
    assert!(
        s.excluded_routes
            .contains(&ExcludedRoute::NotificationOrWebhook)
    );

    s.note_user_turn();
    s.apply_directive(TaskDirective::Continue);
    assert!(s.goal.as_deref().unwrap().contains("device-native"));
    assert_eq!(s.object.as_deref(), Some("cam-1"));
    assert_eq!(s.content.as_deref(), Some("晴"));
    assert_eq!(s.method, Some(ExecutionMethod::DeviceNativeCommand));
    assert!(
        s.excluded_routes
            .contains(&ExcludedRoute::NotificationOrWebhook)
    );

    let prompt = s.to_prompt_section().expect("prompt");
    assert!(prompt.contains("Constraints"));
    assert!(prompt.contains("device_native_command"));
    assert!(prompt.contains("notification_or_webhook"));

    let call_site = s.turn_count;
    let push_args = serde_json::json!({
        "command": "neomind push start weather-screen"
    });
    let fp = crate::agent::streaming::mutating_write_fingerprint("shell", &push_args)
        .expect("push start is a write");
    match evaluate_mutating_gate(&mut s, "shell", &push_args, &fp, None, call_site) {
        MutatingGateOutcome::Block { message, confirm } => {
            assert!(message.contains("excluded"), "{message}");
            assert!(confirm.is_none());
        }
        other => panic!("push must be blocked by correction constraints, got {other:?}"),
    }

    // Device-native path remains allowed.
    let dc_args = serde_json::json!({
        "device": "cam-1",
        "command": "render_text",
        "params": {"text": "晴"}
    });
    let fp_dc = crate::agent::streaming::mutating_write_fingerprint("device_command", &dc_args)
        .expect("device_command write");
    match evaluate_mutating_gate(&mut s, "device_command", &dc_args, &fp_dc, None, call_site) {
        MutatingGateOutcome::Proceed { .. } => {}
        other => panic!("device_command must proceed, got {other:?}"),
    }
}

#[test]
fn followup_correct_do_not_lift_anti_replay_reexecute_advances_operation() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "写天气到 EK410".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "neomind ext invoke render --device EK410");
    let op1 = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"neomind ext invoke render --device EK410"}"#,
        Some(fp.clone()),
    );
    s.mark_operation_running(&op1);
    s.complete_operation_succeeded(
        &op1,
        StructuredResult {
            success: true,
            summary: "render queued".into(),
            body: "queued-1".into(),
            details_ref: None,
        },
        None::<String>,
    );
    s.confirm_step_from_tool("shell", &fp, "queued-1", "render queued");
    assert!(!s.may_execute_write(&fp));
    assert_eq!(s.write_ledger.len(), 1);
    assert_eq!(s.current_operation_id, op1);

    // Follow-up turn + Continue: still gated; ledger kept.
    s.note_user_turn();
    s.apply_directive(TaskDirective::Continue);
    assert!(!s.may_execute_write(&fp));
    assert_eq!(s.write_ledger.len(), 1);

    // Correct: goal updates; anti-replay stays; steps kept.
    s.note_user_turn();
    s.apply_directive(TaskDirective::Correct {
        goal: "写到 eink EK410 更大字号".into(),
        object: Some("EK410".into()),
        content: None,
        method: None,
        exclude_routes: vec![],
    });
    assert!(!s.may_execute_write(&fp));
    assert_eq!(s.confirmed_steps.len(), 1);
    assert_eq!(s.write_ledger.len(), 1);

    // Explicit re-execute = new operation (no wipe).
    let op2 = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"neomind ext invoke render --device EK410"}"#,
        Some(fp.clone()),
    );
    assert_ne!(op2, op1);
    assert_eq!(s.current_operation_id, op2);
    assert_eq!(s.write_ledger.len(), 1, "ledger must survive re-execute");
    assert!(
        s.may_execute_write(&fp),
        "new operation may re-run the same fingerprint"
    );
    s.mark_operation_running(&op2);
    s.complete_operation_succeeded(
        &op2,
        StructuredResult {
            success: true,
            summary: "render queued again".into(),
            body: "queued-2".into(),
            details_ref: None,
        },
        None::<String>,
    );
    assert_eq!(s.write_ledger.len(), 2);
    assert!(!s.may_execute_write(&fp));
}

#[test]
fn weather_to_screen_regression_continue_blocks_reexecute_allows() {
    // Shared weather→screen path: resume must not replay; new operation may.
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "把天气写到 EK410 屏幕".into(),
        object: Some("EK410".into()),
        content: Some("晴".into()),
    });
    let fp = write_fingerprint(
        "shell",
        "neomind extension invoke weather-forecast-v2 render_text --device EK410",
    );
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"neomind extension invoke weather-forecast-v2 render_text --device EK410"}"#,
        Some(fp.clone()),
    );
    s.mark_operation_running(&op);
    s.complete_operation_succeeded(
        &op,
        StructuredResult {
            success: true,
            summary: "render queued".into(),
            body: "queued".into(),
            details_ref: None,
        },
        None::<String>,
    );
    s.confirm_step_from_tool("shell", &fp, "queued", "render queued");
    s.note_user_turn();
    s.apply_directive(TaskDirective::Continue);
    assert!(!s.may_execute_write(&fp));
    s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"neomind extension invoke weather-forecast-v2 render_text --device EK410"}"#,
        Some(fp.clone()),
    );
    assert!(s.may_execute_write(&fp));
    assert!(s.to_prompt_section().unwrap().contains("Write ledger"));
    assert!(s.to_prompt_section().unwrap().contains("Recent operations"));
}

#[test]
fn cross_business_write_fingerprints_share_operation_scope() {
    // device / notify / rule / transform / agent — same lifecycle mechanics.
    let mut s = TaskState::default();
    let cases = [
        (
            "device",
            write_fingerprint("shell", "neomind device control sensor-001 --action reboot"),
            Some("sensor-001".into()),
        ),
        (
            "notify",
            write_fingerprint("shell", "neomind message send --channel local --text hi"),
            Some("local".into()),
        ),
        (
            "rule",
            write_fingerprint("shell", "neomind rule create --name r1"),
            Some("r1".into()),
        ),
        (
            "transform",
            write_fingerprint("shell", "neomind transform create --name t1"),
            Some("t1".into()),
        ),
        (
            "agent",
            write_fingerprint("shell", "neomind agent invoke inspect-agent"),
            Some("inspect-agent".into()),
        ),
    ];
    for (label, fp, target) in &cases {
        assert!(s.may_execute_write(fp), "{label} first attempt");
        let op = s.begin_new_operation(
            "shell",
            target.clone(),
            format!("{{{label}}}"),
            Some(fp.clone()),
        );
        s.mark_operation_running(&op);
        s.complete_operation_succeeded(
            &op,
            StructuredResult {
                success: true,
                summary: format!("{label} ok"),
                body: "ok".into(),
                details_ref: None,
            },
            None::<String>,
        );
        assert!(!s.may_execute_write(fp), "{label} gated after success");
    }
    assert_eq!(s.write_ledger.len(), 5);
    assert_eq!(s.operations.len(), 5);
    // Follow-up does not lift any of them.
    s.note_user_turn();
    s.apply_directive(TaskDirective::Continue);
    for (_, fp, _) in &cases {
        assert!(!s.may_execute_write(fp));
    }
    // Authorized re-run per business: new op each.
    for (label, fp, target) in &cases {
        s.begin_new_operation(
            "shell",
            target.clone(),
            format!("{{{label}-rerun}}"),
            Some(fp.clone()),
        );
        assert!(
            s.may_execute_write(fp),
            "{label} re-run after begin_new_operation"
        );
    }
    assert_eq!(s.write_ledger.len(), 5, "facts kept across businesses");
    assert_eq!(s.operations.len(), 10);
}

#[test]
fn continue_uses_prompt_section_with_goal_and_gated_writes() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "写天气到 EK410".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "render");
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"render"}"#,
        Some(fp.clone()),
    );
    s.mark_operation_running(&op);
    s.complete_operation_succeeded(
        &op,
        StructuredResult {
            success: true,
            summary: "render queued".into(),
            body: "ok".into(),
            details_ref: None,
        },
        None::<String>,
    );
    s.confirm_step_from_tool("shell", "shell|render", "abc", "render queued");
    s.apply_directive(TaskDirective::Continue);
    let section = s.to_prompt_section().expect("active task section");
    assert!(section.contains("写天气到 EK410"));
    assert!(section.contains("EK410"));
    assert!(section.contains("render queued"));
    assert!(section.contains("Write ledger"));
    assert!(section.contains(&format!("Operation: {op}")));
    assert!(section.contains("succeeded"));
}

#[test]
fn ordinary_user_message_is_turn_not_set_goal() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    let mut state = AgentInternalState::new("s-turn".into());
    state.push_message(AgentMessage::user("把天气写到 EK410 屏幕"));
    assert_eq!(state.task_state.turn_count, 1);
    assert!(
        state.task_state.goal.is_none(),
        "Round 1 must not invent SetGoal from utterance length"
    );
    state.push_message(AgentMessage::user("再发送一次"));
    assert_eq!(state.task_state.turn_count, 2);
    assert!(
        state.task_state.current_operation_id.is_empty(),
        "phrase whitelist must not begin_new_operation"
    );
    assert!(state.task_state.operations.is_empty());
}

#[test]
fn g3_identical_rounds_halt_is_not_success() {
    assert_eq!(classify_round(0), RoundClass::Progress);
    assert_eq!(
        classify_round(2),
        RoundClass::NoProgressRepeat {
            identical_rounds: 2
        }
    );
    assert!(loop_halt_decision(2, 3).is_none());
    let halt = loop_halt_decision(3, 3).expect("halt");
    assert!(!halt.counts_as_task_success);
    assert_eq!(halt.reason, LoopHaltReason::NoProgressRepeat);

    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "poll".into(),
        object: None,
        content: None,
    });
    let h = s.halt(halt.detail.clone());
    assert!(!h.counts_as_task_success);
    assert!(matches!(s.status, TaskStatus::Halted { .. }));
    // Halted task is not Completed — stop-loop ≠ success.
    assert!(!matches!(s.status, TaskStatus::Completed { .. }));
}

#[test]
fn status_poll_helper_recognizes_common_signatures() {
    assert!(looks_like_status_poll("shell|neomind device status"));
    assert!(looks_like_status_poll("shell|list"));
    assert!(looks_like_status_poll("device|get"));
    assert!(!looks_like_status_poll("shell|render_text --device EK410"));
    assert!(!looks_like_status_poll(
        "file_write|/Users/foo/Library/Application Support/com.neomind.neomind/data/port22_listener.py"
    ));
    assert!(!looks_like_status_poll(
        "shell|python3 \"$NEOMIND_DATA_DIR/port22_listener.py\" --listen 22 --check"
    ));
    assert!(!looks_like_status_poll(
        "shell|neomind transform create --name list"
    ));
    assert!(looks_like_status_poll(
        r#"task|{"action":"wait","task_id":"t1","until":"127.0.0.1:8080"}"#
    ));
    assert!(looks_like_status_poll(
        r#"task|{"action":"status","task_id":"t1"}"#
    ));
    assert!(looks_like_status_poll(r#"task|{"action":"list"}"#));
    assert!(!looks_like_status_poll(
        r#"task|{"action":"stop","task_id":"t1"}"#
    ));
}

#[test]
fn push_message_applies_continue_and_cancel() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    let mut state = AgentInternalState::new("s1".into());
    state.task_state.apply_directive(TaskDirective::SetGoal {
        goal: "render".into(),
        object: Some("EK410".into()),
        content: None,
    });
    state.push_message(AgentMessage::user("继续"));
    assert_eq!(state.task_state.status, TaskStatus::Active);
    state.push_message(AgentMessage::user("取消"));
    assert_eq!(state.task_state.status, TaskStatus::Cancelled);
}

#[test]
fn accept_user_message_takes_content_nodes_atomically() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    let mut state = AgentInternalState::new("s-nodes".into());
    let nodes = vec![serde_json::json!({
        "kind": "reference",
        "type": "device",
        "id": "d1",
        "labelSnapshot": "D"
    })];
    let _ = state.accept_user_message(AgentMessage::user("check"), None, Some((nodes, 1)));
    let last = state.memory.last().expect("user msg");
    assert_eq!(last.content_version, Some(1));
    assert_eq!(last.content_nodes.as_ref().unwrap()[0]["id"], "d1");
    // Later accept without nodes keeps None — no shared pending leftover.
    let _ = state.accept_user_message(AgentMessage::user("again"), None, None);
    assert!(state.memory.last().unwrap().content_nodes.is_none());
}

#[test]
fn interleaved_accepts_do_not_steal_content_nodes() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    let mut state = AgentInternalState::new("s-nodes-race".into());
    let nodes_a = vec![serde_json::json!({
        "kind": "reference",
        "type": "device",
        "id": "dev-a",
        "labelSnapshot": "A"
    })];
    let nodes_b = vec![serde_json::json!({
        "kind": "reference",
        "type": "device",
        "id": "dev-b",
        "labelSnapshot": "B"
    })];
    let _ = state.accept_user_message(AgentMessage::user("look @A"), None, Some((nodes_a, 1)));
    let _ = state.accept_user_message(AgentMessage::user("look @B"), None, Some((nodes_b, 1)));
    assert_eq!(
        state.memory[0].content_nodes.as_ref().unwrap()[0]["id"],
        "dev-a"
    );
    assert_eq!(
        state.memory[1].content_nodes.as_ref().unwrap()[0]["id"],
        "dev-b"
    );
}

#[test]
fn unknown_receipt_does_not_complete() {
    // Write succeeded at queue layer but physical receipt unknown —
    // confirm the step, do NOT complete without device evidence.
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "render".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "render");
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"render"}"#,
        Some(fp.clone()),
    );
    s.mark_operation_running(&op);
    s.complete_operation_succeeded(
        &op,
        StructuredResult {
            success: true,
            summary: "queued, no physical ACK".into(),
            body: "queued-only".into(),
            details_ref: None,
        },
        ["queued-only".into()],
    );
    s.confirm_step_from_tool("shell", &fp, "queued-only", "queued, no physical ACK");
    assert_eq!(s.status, TaskStatus::Active);
    assert!(!matches!(s.status, TaskStatus::Completed { .. }));
    // Device delivery remains separate evidence — Succeeded ≠ physical ACK.
    assert_eq!(
        s.operation(&op).unwrap().evidence,
        vec!["queued-only".to_string()]
    );
}

#[test]
fn config_success_cannot_claim_sent_or_complete_device_goal() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update target device display".into(),
        object: Some("cam-1".into()),
        content: Some("hello".into()),
    });
    s.apply_directive(TaskDirective::Correct {
        goal: "not webhook, use device-native command".into(),
        object: None,
        content: None,
        method: Some(ExecutionMethod::DeviceNativeCommand),
        exclude_routes: vec![ExcludedRoute::NotificationOrWebhook],
    });
    s.current_operation_id = "op-config".into();

    // Push/config path "succeeds" — config only.
    s.observe_tool_result_for_goal(
        "shell",
        &serde_json::json!({"command": "neomind push start weather-screen"}),
        &serde_json::json!({"exit_code": 0, "stdout": "started"}),
        Some("op-config"),
    );
    assert_eq!(
        s.current_goal_evidence().map(|e| e.level),
        Some(GoalEvidenceLevel::ConfigSuccess)
    );
    assert!(s.evaluate_goal_claim(GoalClaimKind::CommandSent).is_err());
    assert!(s.evaluate_goal_claim(GoalClaimKind::TaskComplete).is_err());
    assert!(!s.complete_with_evidence("push:weather-screen:ok"));
    assert_eq!(s.status, TaskStatus::Active);
    assert!(!s.structured_completion_allowed());
    match s.system_goal_status() {
        SystemGoalStatus::Incomplete {
            task_complete_ok: false,
            level: GoalEvidenceLevel::ConfigSuccess,
            ..
        } => {}
        other => panic!("expected Incomplete(config), got {other:?}"),
    }

    let prompt = s.to_prompt_section().unwrap();
    assert!(prompt.contains("Goal verification"));
    assert!(prompt.contains("CommandSent NOT allowed"));
    assert!(prompt.contains("system-judged"));
}

#[test]
fn queued_dispatch_allows_sent_not_physical_or_screen_claim() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "show text on device".into(),
        object: Some("cam-1".into()),
        content: Some("晴".into()),
    });
    s.method = Some(ExecutionMethod::DeviceNativeCommand);
    s.current_operation_id = "op-dispatch-1".into();

    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({
            "device": "cam-1",
            "command": "render_text",
            "params": {"text": "晴"}
        }),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "adapter_accepted",
            "delivery_note": "delivered to 1 adapter(s) (broker publish); device acknowledgment: none; physical effect unverified"
        }),
        Some("op-dispatch-1"),
    );
    assert_eq!(
        s.current_goal_evidence()
            .and_then(|e| e.operation_id.as_deref()),
        Some("op-dispatch-1")
    );
    assert_eq!(
        s.current_goal_evidence().map(|e| e.level),
        Some(GoalEvidenceLevel::CommandDispatched)
    );
    assert!(s.evaluate_goal_claim(GoalClaimKind::CommandSent).is_ok());
    assert!(
        s.evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
            .is_err()
    );
    // Completing as "screen refreshed" must fail; completing after dispatch OK.
    assert!(!s.complete_with_evidence("screen-refreshed"));
    assert_eq!(s.status, TaskStatus::Active);
    assert!(s.complete_with_evidence("op:dispatched"));
    assert!(matches!(s.status, TaskStatus::Completed { .. }));
    assert!(matches!(
        s.system_goal_status(),
        SystemGoalStatus::Completed { .. }
    ));
}

#[test]
fn wrong_device_command_does_not_satisfy_goal_object() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update cam-1".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s.current_operation_id = "op-wrong-dev".into();
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "other-9", "command": "reboot"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "other-9",
            "command": "reboot",
            "delivery": "adapter_accepted",
            "delivery_note": "physical effect unverified"
        }),
        Some("op-wrong-dev"),
    );
    assert!(s.current_goal_evidence().is_none());
    assert!(s.goal_evidences.is_empty());
    assert!(s.evaluate_goal_claim(GoalClaimKind::CommandSent).is_err());
}

#[test]
fn physical_effect_level_allows_physical_claim() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update cam-1".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s.current_operation_id = "op-phys-1".into();
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "physical_effect_verified",
            "delivery_note": "physical effect verified via state feedback"
        }),
        Some("op-phys-1"),
    );
    assert_eq!(
        s.current_goal_evidence().map(|e| e.level),
        Some(GoalEvidenceLevel::PhysicalEffectVerified)
    );
    assert_eq!(
        s.current_goal_evidence()
            .and_then(|e| e.operation_id.as_deref()),
        Some("op-phys-1")
    );
    assert!(s.evaluate_goal_claim(GoalClaimKind::PhysicalEffect).is_ok());
    assert!(s.complete_with_evidence("screen-refreshed"));
}

#[test]
fn delivery_note_negation_text_does_not_raise_physical() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update cam-1".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s.current_operation_id = "op-neg".into();
    // Note contains both "physical effect verified" and negation — display only.
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "adapter_accepted",
            "delivery_note": "NOT physical effect verified; device acknowledged nothing"
        }),
        Some("op-neg"),
    );
    assert_eq!(
        s.current_goal_evidence().map(|e| e.level),
        Some(GoalEvidenceLevel::CommandDispatched)
    );
    assert!(
        s.evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
            .is_err()
    );
}

#[test]
fn echo_content_prose_does_not_raise_delivery_level() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update cam-1".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s.current_operation_id = "op-echo".into();
    // Params / stdout echo the magic phrase; no exact delivery enum.
    s.observe_tool_result_for_goal(
        "shell",
        &serde_json::json!({
            "command": "neomind device control cam-1 render_text --text x"
        }),
        &serde_json::json!({
            "exit_code": 0,
            "stdout": "physical effect verified via state feedback; device acknowledged"
        }),
        Some("op-echo"),
    );
    // exit 0 + bound device/command → dispatched only; prose ignored.
    assert_eq!(
        s.current_goal_evidence().map(|e| e.level),
        Some(GoalEvidenceLevel::CommandDispatched)
    );
    assert_ne!(
        s.current_goal_evidence()
            .and_then(|e| e.delivery.as_deref()),
        Some("physical_effect_verified")
    );
    assert!(
        s.evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
            .is_err()
    );
}

#[test]
fn unknown_delivery_enum_physical_effect_unverified_stays_lower() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update cam-1".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s.current_operation_id = "op-unknown-enum".into();
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "physical_effect_unverified",
            "delivery_note": "physical effect verified" // display bait
        }),
        Some("op-unknown-enum"),
    );
    assert_eq!(
        s.current_goal_evidence().map(|e| e.level),
        Some(GoalEvidenceLevel::CommandDispatched)
    );
    assert_eq!(
        s.current_goal_evidence()
            .and_then(|e| e.delivery.as_deref()),
        Some("physical_effect_unverified")
    );
    assert!(
        s.evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
            .is_err()
    );
    assert!(s.evaluate_goal_claim(GoalClaimKind::CommandSent).is_ok());
}

#[test]
fn later_queued_op_does_not_inherit_prior_physical_evidence() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update cam-1".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s.method = Some(ExecutionMethod::DeviceNativeCommand);

    // Op A — physical verified.
    s.current_operation_id = "op-A".into();
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "physical_effect_verified"
        }),
        Some("op-A"),
    );
    assert!(
        s.evaluate_goal_claim_for(GoalClaimKind::PhysicalEffect, Some("op-A"))
            .is_ok()
    );

    // Op B — only queued / adapter_accepted. Must NOT inherit A's physical.
    s.current_operation_id = "op-B".into();
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "adapter_accepted",
            "delivery_note": "queued"
        }),
        Some("op-B"),
    );
    assert_eq!(s.goal_evidences.len(), 2);
    assert_eq!(
        s.goal_evidence_for(Some("op-A")).map(|e| e.level),
        Some(GoalEvidenceLevel::PhysicalEffectVerified)
    );
    assert_eq!(
        s.current_goal_evidence().map(|e| e.level),
        Some(GoalEvidenceLevel::CommandDispatched)
    );
    // Goal-set claim: op-A physical counts for the goal device set
    // (not keyed off last current_operation_id = op-B).
    assert!(s.evaluate_goal_claim(GoalClaimKind::PhysicalEffect).is_ok());
    assert!(s.evaluate_goal_claim(GoalClaimKind::CommandSent).is_ok());
    // Per-op: op-B alone still must not look physically verified.
    assert!(
        s.evaluate_goal_claim_for(GoalClaimKind::PhysicalEffect, Some("op-B"))
            .is_err()
    );
    assert!(
        s.evaluate_goal_claim_for(GoalClaimKind::PhysicalEffect, Some("op-A"))
            .is_ok()
    );
    match s.system_goal_status() {
        SystemGoalStatus::CompleteEligible {
            physical_ok: true,
            task_complete_ok: true,
            level: GoalEvidenceLevel::PhysicalEffectVerified,
            operation_id: Some(op),
            ..
        } => assert_eq!(op, "op-A"),
        other => {
            panic!("expected CompleteEligible(physical,op-A) from goal op set, got {other:?}")
        }
    }
    assert!(s.complete_with_evidence("screen-refreshed"));
}

#[test]
fn observe_without_explicit_op_id_does_not_raise_write_op_evidence() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "update cam-1".into(),
        object: Some("cam-1".into()),
        content: None,
    });
    s.method = Some(ExecutionMethod::DeviceNativeCommand);
    s.current_operation_id = "op-current".into();

    // No explicit Operation id — must NOT bind to / upgrade current write op.
    s.observe_tool_result_for_goal(
        "device_command",
        &serde_json::json!({"device": "cam-1", "command": "render_text"}),
        &serde_json::json!({
            "sent": true,
            "device_id": "cam-1",
            "command": "render_text",
            "delivery": "physical_effect_verified"
        }),
        None,
    );
    assert!(
        s.goal_evidence_for(Some("op-current")).is_none(),
        "implicit current-op fallback must not raise write-op evidence"
    );
    assert!(s.goal_evidences.is_empty());
    assert!(
        s.evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
            .is_err()
    );
}

#[test]
fn config_only_success_is_not_structured_complete_for_device_native_goal() {
    // Production completion gate: system status — not model NL / "成功".
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "put weather on cam-1".into(),
        object: Some("cam-1".into()),
        content: Some("晴".into()),
    });
    s.apply_directive(TaskDirective::Correct {
        goal: "device-native only".into(),
        object: None,
        content: None,
        method: Some(ExecutionMethod::DeviceNativeCommand),
        exclude_routes: vec![ExcludedRoute::NotificationOrWebhook],
    });
    s.current_operation_id = "op-push".into();
    s.observe_tool_result_for_goal(
        "shell",
        &serde_json::json!({"command": "neomind push start weather-screen"}),
        &serde_json::json!({"exit_code": 0, "stdout": "started successfully 成功"}),
        Some("op-push"),
    );
    assert!(!s.structured_completion_allowed());
    assert!(!s.complete_with_evidence("model said 成功"));
    let status = s.system_goal_status();
    assert!(
        matches!(
            status,
            SystemGoalStatus::Incomplete {
                task_complete_ok: false,
                ..
            }
        ),
        "config-only must not be structured-complete: {status:?}"
    );
    // Serialize shape carried on final response — no reply-text scan.
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["status"], "incomplete");
    assert_eq!(json["task_complete_ok"], false);
}

/// NM-245: validation / send failures must not raise delivery evidence or
/// flip structured goal status to complete. PreferKnown resume of a failed
/// device-control op stays `success: false` (product wiring already correct;
/// unevidenced "成功" claims are model wording only).
#[test]
fn nm245_device_control_failures_keep_incomplete_without_delivery_evidence() {
    let mut s = TaskState::default();
    s.apply_directive(TaskDirective::SetGoal {
        goal: "show text on EK410".into(),
        object: Some("EK410".into()),
        content: Some("你好".into()),
    });
    s.method = Some(ExecutionMethod::DeviceNativeCommand);

    let args = serde_json::json!({
        "command": "neomind device control EK410 render_text --params '{\"cmd\":\"render_text\",\"params\":{\"text\":\"你好\"}}'"
    });
    let fp = write_fingerprint("shell", &serde_json::to_string(&args).unwrap());
    let call_site_turn = s.turn_count;
    let MutatingGateOutcome::Proceed { operation_id } =
        evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, call_site_turn)
    else {
        panic!("first control attempt must Proceed");
    };
    s.mark_operation_running(&operation_id);
    s.complete_operation_failed(
        &operation_id,
        StructuredResult::with_body(
            false,
            "NOT sent: missing required top-level params: text",
            r#"{"success":false,"summary":"Command 'render_text' was NOT sent"}"#,
            None,
        ),
    );
    // Validation failure tool result: exit 1, no delivery → no CommandDispatched.
    s.observe_tool_result_for_goal(
        "shell",
        &args,
        &serde_json::json!({
            "exit_code": 1,
            "stdout": "",
            "stderr": "Failed to send command: Command 'render_text' was NOT sent: missing required top-level params: text. Example: {\"text\":\"Hello\"}."
        }),
        Some(&operation_id),
    );
    assert!(
        s.goal_evidences
            .iter()
            .all(|e| e.level < GoalEvidenceLevel::CommandDispatched),
        "validation fail must not raise delivery evidence: {:?}",
        s.goal_evidences
    );
    assert!(!s.structured_completion_allowed());
    match s.system_goal_status() {
        SystemGoalStatus::Incomplete {
            task_complete_ok: false,
            ..
        } => {}
        other => panic!("expected Incomplete after validation fail, got {other:?}"),
    }

    // PreferKnown resume of the failed op must stay non-success.
    match evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, call_site_turn) {
        MutatingGateOutcome::ResumeKnown { output, .. } => {
            assert!(
                !output.success,
                "failed PreferKnown resume must not look successful"
            );
            assert!(!crate::toolkit::tool::effective_success("shell", &output));
        }
        other => panic!("failed control must PreferKnown/ResumeKnown, got {other:?}"),
    }

    // Honest adapter-less send failure on a distinct op also stays Incomplete.
    let send_args = serde_json::json!({
        "command": "neomind device control EK410 render_text --params '{\"text\":\"你好\"}'",
        "_new_operation": true
    });
    let send_fp = write_fingerprint("shell", &serde_json::to_string(&send_args).unwrap());
    let MutatingGateOutcome::Proceed {
        operation_id: op_send,
    } = evaluate_mutating_gate(
        &mut s,
        "shell",
        &send_args,
        &send_fp,
        None,
        call_site_turn + 1,
    )
    else {
        panic!("send-fail attempt must Proceed under _new_operation");
    };
    s.observe_tool_result_for_goal(
        "shell",
        &send_args,
        &serde_json::json!({
            "exit_code": 1,
            "stdout": "",
            "stderr": "Failed to send command: no adapter connected"
        }),
        Some(&op_send),
    );
    match s.system_goal_status() {
        SystemGoalStatus::Incomplete {
            task_complete_ok: false,
            ..
        } => {}
        other => panic!("all-send-fail must stay Incomplete, got {other:?}"),
    }
    let _ = send_args;
    assert!(
        matches!(
            s.system_goal_status(),
            SystemGoalStatus::Incomplete {
                task_complete_ok: false,
                ..
            }
        ),
        "final structured status must stay incomplete for the model"
    );
}

#[test]
fn delivery_without_bound_device_or_command_is_ignored() {
    let ev = classify_goal_evidence(
        "device_command",
        &serde_json::json!({}),
        &serde_json::json!({
            "sent": true,
            "delivery": "physical_effect_verified",
            "delivery_note": "physical effect verified"
        }),
    );
    assert!(ev.is_none(), "unbound physical delivery must not count");
}

#[test]
fn parse_exact_delivery_rejects_substring_lookalikes() {
    assert_eq!(
        parse_exact_delivery(Some(&serde_json::json!("physical_effect_verified"))),
        ExactDelivery::PhysicalEffectVerified
    );
    assert_eq!(
        parse_exact_delivery(Some(&serde_json::json!("physical_effect_unverified"))),
        ExactDelivery::Unknown("physical_effect_unverified".into())
    );
    assert_eq!(
        parse_exact_delivery(Some(&serde_json::json!("device acknowledged"))),
        ExactDelivery::Unknown("device acknowledged".into())
    );
    assert_eq!(
        parse_exact_delivery(Some(&serde_json::json!({"physical_effect_verified": null}))),
        ExactDelivery::PhysicalEffectVerified
    );
    assert_eq!(parse_exact_delivery(None), ExactDelivery::Missing);
}

#[test]
fn timeout_unknown_blocks_auto_replay_and_is_not_success() {
    let mut s = TaskState::default();
    let fp = write_fingerprint("shell", "neomind ext invoke render --device EK410");
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"neomind ext invoke render --device EK410"}"#,
        Some(fp.clone()),
    );
    s.mark_operation_running(&op);
    s.complete_operation_unknown(
        &op,
        StructuredResult {
            success: false,
            summary: "timed out — outcome unknown".into(),
            body: r#"{"timed_out":true}"#.into(),
            details_ref: None,
        },
    );
    let rec = s.operation(&op).unwrap();
    assert_eq!(rec.status, OperationStatus::Unknown);
    assert!(!rec.result.as_ref().unwrap().success);
    assert!(
        !s.may_execute_write(&fp),
        "timeout recovery must not auto-replay / double-write"
    );
    assert!(matches!(
        s.dispatch_mutating_write(&fp),
        WriteDispatch::InquireStatus { .. }
    ));
    assert!(s.write_ledger.is_empty(), "unknown must not ledger a write");
    // Authorized re-run only via begin_new_operation.
    let op2 = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"neomind ext invoke render --device EK410"}"#,
        Some(fp.clone()),
    );
    assert_ne!(op2, op);
    assert!(s.may_execute_write(&fp));
}

#[test]
fn same_op_resume_prefers_known_result() {
    let mut s = TaskState::default();
    let fp = write_fingerprint("shell", "render_text EK410");
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"render_text EK410"}"#,
        Some(fp.clone()),
    );
    s.mark_operation_running(&op);
    s.complete_operation_succeeded(
        &op,
        StructuredResult {
            success: true,
            summary: "ok".into(),
            body: "queued".into(),
            details_ref: None,
        },
        None::<String>,
    );
    let known = s.prefer_known_result(&fp).expect("known result");
    assert!(known.success);
    assert_eq!(known.body, "queued");
    match s.dispatch_mutating_write(&fp) {
        WriteDispatch::PreferKnown {
            operation_id,
            result,
        } => {
            assert_eq!(operation_id, op);
            assert_eq!(result.body, "queued");
        }
        other => panic!("expected PreferKnown, got {other:?}"),
    }
}

#[test]
fn correct_cancels_prepared_keeps_executed_facts() {
    let mut s = TaskState::default();
    let fp_done = write_fingerprint("shell", "done-write");
    let fp_pending = write_fingerprint("shell", "pending-write");
    let done = s.begin_new_operation("shell", Some("EK410".into()), "{}", Some(fp_done.clone()));
    s.mark_operation_running(&done);
    s.complete_operation_succeeded(
        &done,
        StructuredResult {
            success: true,
            summary: "done".into(),
            body: "ok".into(),
            details_ref: None,
        },
        None::<String>,
    );
    let pending = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        "{}",
        Some(fp_pending.clone()),
    );
    assert_eq!(
        s.operation(&pending).unwrap().status,
        OperationStatus::Prepared
    );
    s.apply_directive(TaskDirective::Correct {
        goal: "写到更大字号".into(),
        object: Some("EK410".into()),
        content: None,
        method: None,
        exclude_routes: vec![],
    });
    assert_eq!(
        s.operation(&pending).unwrap().status,
        OperationStatus::Cancelled
    );
    assert_eq!(
        s.operation(&done).unwrap().status,
        OperationStatus::Succeeded,
        "executed facts kept"
    );
    assert!(!s.may_execute_write(&fp_done));
    assert!(
        !s.may_execute_write(&fp_pending),
        "cancelled prepared still blocks until begin_new_operation"
    );
}

#[test]
fn outcome_is_unknown_detects_timeout_flags() {
    use crate::toolkit::tool::ToolOutput;
    let timed = ToolOutput::success(serde_json::json!({"timed_out": true, "exit_code": null}));
    assert!(outcome_is_unknown(&Ok(timed)));
    let ok = ToolOutput::success(serde_json::json!({"exit_code": 0, "stdout": "fine"}));
    assert!(!outcome_is_unknown(&Ok(ok)));
    assert!(outcome_is_unknown(&Err(
        crate::toolkit::error::ToolError::Timeout
    )));
    assert!(outcome_is_unknown(&Err(
        crate::toolkit::error::ToolError::Execution("Tool 'shell' timed out after 30s".into())
    )));
    // Script stderr mentioning per-host/socket connect timeout is NOT an unknown write.
    let script_connect_timeout = ToolOutput::success(serde_json::json!({
        "exit_code": 1,
        "timed_out": false,
        "stdout": "",
        "stderr": "warn: 192.168.93.88 connect timeout (1.0s)\nsocket.timeout: timed_probe"
    }));
    assert!(
        !outcome_is_unknown(&Ok(script_connect_timeout)),
        "host probe connect timeout / socket.timeout in script stderr must stay Failed, not Unknown"
    );
}

/// Regression (canceled-mid-effect classification): replay-unsafe cancels
/// and transient network errors return Err(Execution(err +
/// outcome_unknown_guidance())) — those MUST classify as Unknown so the
/// re-run needs user confirmation. Clean failures without the marker stay
/// Failed (re-runnable via _new_operation without confirm).
#[test]
fn outcome_is_unknown_err_branch_honors_guidance_marker() {
    use crate::toolkit::tool::outcome_unknown_guidance;
    // Replay-unsafe cancel: error carries the guidance marker → Unknown.
    let canceled = crate::toolkit::error::ToolError::Execution(format!(
        "Operation canceled{}",
        outcome_unknown_guidance()
    ));
    assert!(
        outcome_is_unknown(&Err(canceled)),
        "cancel-with-guidance (effect may have landed) must be Unknown"
    );
    // Plain execution failure: no marker → stays Failed.
    let plain = crate::toolkit::error::ToolError::Execution("exit code 1".into());
    assert!(
        !outcome_is_unknown(&Err(plain)),
        "clean failure without the marker must stay Failed"
    );
}

/// NM-247: ambiguous `http_transport` (no "timeout" substring) must still
/// land as ledger Unknown — same as shell "result unknown" staging.
/// Connection refuse / not-submitted stays Failed.
#[test]
fn outcome_is_unknown_http_transport_without_timeout_wording() {
    use crate::toolkit::tool::ToolOutput;
    let ambiguous = ToolOutput::success(serde_json::json!({
        "exit_code": 1,
        "timed_out": false,
        "stdout": "",
        "stderr": "http_transport: error sending request for url (http://localhost:9375/api/extensions/weather/invoke)"
    }));
    assert!(
        outcome_is_unknown(&Ok(ambiguous)),
        "http_transport without timeout wording → Unknown"
    );

    let classified = ToolOutput::success(serde_json::json!({
        "exit_code": 1,
        "timed_out": false,
        "stderr": "transport error (localhost API): http_transport: connection reset. \
                   Stage=transport — result unknown (request may already have been submitted)"
    }));
    assert!(outcome_is_unknown(&Ok(classified)));

    let connect = ToolOutput::success(serde_json::json!({
        "exit_code": 1,
        "timed_out": false,
        "stderr": "transport error (localhost API): http_connect: connection refused. \
                   Stage=transport — connection failed before submit; extension \
                   business body was not reached (not submitted)."
    }));
    assert!(
        !outcome_is_unknown(&Ok(connect)),
        "connect refuse / not submitted must stay Failed"
    );
}

#[test]
fn timed_out_readonly_host_shell_finalizes_as_failed_not_unknown() {
    let mut s = TaskState::default();
    let turn = s.turn_count;
    let ro_args = serde_json::json!({ "command": "find /tmp/foo -type f | wc -l" });
    let ro_fp = write_fingerprint("shell", "find /tmp/foo -type f | wc -l");
    let MutatingGateOutcome::Proceed {
        operation_id: ro_op,
    } = evaluate_mutating_gate(&mut s, "shell", &ro_args, &ro_fp, None, turn)
    else {
        panic!("readonly shell should proceed");
    };

    let mut cache = crate::agent::types::LargeDataCache::new();
    let timed_out = Ok(crate::toolkit::tool::ToolOutput {
        success: false,
        data: serde_json::json!({
            "exit_code": -1,
            "timed_out": true,
            "stdout": "",
            "stderr": "Command timed out after 90s"
        }),
        error: Some("Command timed out after 90s".into()),
        metadata: None,
    });
    finalize_operation_from_tool_result(&mut s, &mut cache, &ro_op, "shell", &timed_out);
    assert_eq!(
        s.operation(&ro_op).unwrap().status,
        OperationStatus::Failed,
        "proven read-only host shell timeout must finalize as Failed, not Unknown"
    );

    let mut s2 = TaskState::default();
    let turn2 = s2.turn_count;
    let mut_args = serde_json::json!({ "command": "find /tmp/foo -type f -delete" });
    let mut_fp = write_fingerprint("shell", "find /tmp/foo -type f -delete");
    let MutatingGateOutcome::Proceed {
        operation_id: mut_op,
    } = evaluate_mutating_gate(&mut s2, "shell", &mut_args, &mut_fp, None, turn2)
    else {
        panic!("mutating shell should proceed");
    };
    finalize_operation_from_tool_result(&mut s2, &mut cache, &mut_op, "shell", &timed_out);
    assert_eq!(
        s2.operation(&mut_op).unwrap().status,
        OperationStatus::Unknown,
        "mutating shell timeout must remain Unknown"
    );
}

#[test]
fn timed_out_local_script_finalizes_as_failed_while_destructive_stays_unknown() {
    let mut cache = crate::agent::types::LargeDataCache::new();
    let timed_out = Ok(crate::toolkit::tool::ToolOutput {
        success: false,
        data: serde_json::json!({
            "exit_code": null,
            "timed_out": true,
            "stdout": "",
            "stderr": "Command timed out after 30s"
        }),
        error: Some("Command timed out after 30s".into()),
        metadata: None,
    });

    for cmd in [
        "python3 /opt/neomind/data/scan_lan.py",
        "timeout 60 python3 \"$NEOMIND_DATA_DIR/port22_listener.py\" --check",
    ] {
        let mut s = TaskState::default();
        let turn = s.turn_count;
        let args = serde_json::json!({ "command": cmd });
        let fp = write_fingerprint("shell", cmd);
        let MutatingGateOutcome::Proceed { operation_id } =
            evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, turn)
        else {
            panic!("local script should proceed: {cmd}");
        };
        finalize_operation_from_tool_result(&mut s, &mut cache, &operation_id, "shell", &timed_out);
        assert_eq!(
            s.operation(&operation_id).unwrap().status,
            OperationStatus::Failed,
            "local script timeout must finalize as Failed, not Unknown: {cmd}"
        );
    }

    for cmd in [
        "python3 scan.py && rm -rf /tmp/x",
        "neomind ext invoke render --device EK410",
    ] {
        let mut s = TaskState::default();
        let turn = s.turn_count;
        let args = serde_json::json!({ "command": cmd });
        let fp = write_fingerprint("shell", cmd);
        let MutatingGateOutcome::Proceed { operation_id } =
            evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, turn)
        else {
            panic!("command should proceed: {cmd}");
        };
        finalize_operation_from_tool_result(&mut s, &mut cache, &operation_id, "shell", &timed_out);
        assert_eq!(
            s.operation(&operation_id).unwrap().status,
            OperationStatus::Unknown,
            "destructive/platform command timeout must remain Unknown: {cmd}"
        );
    }
}

/// Case-c / NM-247: execute canonicalize must not drop the host ticket
/// forever — restore keeps Shell claim → HTTP consume on the same id.
#[test]
fn execute_canonicalize_restores_host_prepared_ticket() {
    let original = serde_json::json!({
        "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"上海\"}'",
        "description": "follow-up",
        HOST_PREPARED_OPERATION_ARG: "op_case_c_corr",
    });
    let mut canon = canonicalize_tool_arguments("shell", &original);
    assert!(
        canon.get(HOST_PREPARED_OPERATION_ARG).is_none(),
        "fingerprint canonicalize must strip host ticket"
    );
    restore_host_prepared_carriage(&original, &mut canon);
    assert_eq!(
        canon
            .get(HOST_PREPARED_OPERATION_ARG)
            .and_then(|v| v.as_str()),
        Some("op_case_c_corr"),
        "execute path must restore host ticket for Shell dispatch"
    );
    // Re-canonicalizing the restored args must still strip the ticket
    // (fingerprint / PreferKnown stay business-only).
    let again = canonicalize_tool_arguments("shell", &canon);
    assert!(again.get(HOST_PREPARED_OPERATION_ARG).is_none());
    assert_eq!(
        again.get("command"),
        original.get("command"),
        "business command must be unchanged"
    );
}

/// Regression (write-fact attribution): the fact for a completing
/// operation is recorded under THAT operation's id, not under the shared
/// current_operation_id pointer that a concurrently-begun sibling has
/// already overwritten.
#[test]
fn write_fact_attributes_to_completing_operation_not_current_pointer() {
    let mut s = TaskState {
        status: TaskStatus::Active,
        ..TaskState::default()
    };

    let op_a = s.begin_new_operation(
        "device_command",
        Some("dev-1".into()),
        r#"{"command":"reboot"}"#,
        Some("device_command|{\"command\":\"reboot\"}".into()),
    );
    // Sibling write begins BEFORE op-A's result is finalized — the
    // current_operation_id pointer now names op-B.
    let op_b = s.begin_new_operation(
        "file_write",
        Some("/tmp/x".into()),
        r#"{"path":"/tmp/x"}"#,
        Some("file_write|{\"path\":\"/tmp/x\"}".into()),
    );
    assert_ne!(op_a, op_b);
    assert_eq!(s.current_operation_id, op_b);

    s.complete_operation_succeeded(
        &op_a,
        StructuredResult::with_body(true, "reboot dispatched", "{}", None),
        std::iter::empty(),
    );

    let fact = s
        .write_ledger
        .iter()
        .find(|w| w.fingerprint == "device_command|{\"command\":\"reboot\"}")
        .expect("write fact recorded");
    assert_eq!(
        fact.operation_id, op_a,
        "fact must be attributed to the completing op-A, not current pointer op-B"
    );
}

#[test]
fn structured_summary_is_not_body_prefix_and_sets_details_ref() {
    let op = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let large = format!(
        r#"{{"exit_code":0,"status":"queued","payload":"{}"}}"#,
        "x".repeat(600)
    );
    let res = build_structured_result(op, "shell", "succeeded", true, &large, Some("EK410"), None);
    assert!(res.summary.contains("shell:succeeded"));
    assert!(res.summary.contains("target=EK410"));
    assert!(res.summary.contains("exit_code=0") || res.summary.contains("status=queued"));
    assert!(
        !res.summary.contains(&"x".repeat(120)),
        "summary must not be a raw body prefix"
    );
    assert_eq!(
        res.details_ref.as_deref(),
        Some("$cached:op:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
    );
    assert!(res.body.len() >= 500, "full body kept on the record");
}

#[test]
fn prompt_section_emits_details_ref_and_capability() {
    let mut s = TaskState::default();
    let fp = write_fingerprint(
        "shell",
        "neomind extension invoke weather-forecast-v2 render_text --device EK410",
    );
    let args = serde_json::json!({
        "command": "neomind extension invoke weather-forecast-v2 render_text --device EK410"
    });
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        args.to_string(),
        Some(fp.clone()),
    );
    assert!(
        s.operation(&op)
            .unwrap()
            .capability
            .as_ref()
            .is_some_and(|c| !c.read_only),
        "render_text shell must be mutating capability"
    );
    s.mark_operation_running(&op);
    let large = format!(
        r#"{{"exit_code":0,"status":"queued","blob":"{}"}}"#,
        "W".repeat(700)
    );
    s.complete_operation_succeeded(
        &op,
        build_structured_result(&op, "shell", "succeeded", true, &large, Some("EK410"), None),
        None::<String>,
    );
    let section = s.to_prompt_section().unwrap();
    assert!(section.contains("details_ref=$cached:op:"));
    assert!(section.contains("read_only=false"));
    assert!(section.contains("shell:succeeded"));
    assert!(!s.may_execute_write(&fp));
    // Authorized re-run still works (weather→screen regression).
    s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        args.to_string(),
        Some(fp.clone()),
    );
    assert!(s.may_execute_write(&fp));
}

#[test]
fn tool_capability_distinguishes_shell_read_vs_write() {
    let ro = derive_tool_capability(
        "shell",
        &serde_json::json!({"command": "neomind device get sensor-001"}),
    );
    assert!(ro.read_only && ro.idempotent);
    assert_eq!(ro.retry_policy, RetryPolicy::AlwaysSafe);

    let wr = derive_tool_capability(
        "shell",
        &serde_json::json!({
            "command": "neomind device delete sensor-001"
        }),
    );
    assert!(!wr.read_only && !wr.idempotent);
    assert!(matches!(wr.retry_policy, RetryPolicy::OnFailure { .. }));

    // Unparsed / non-CLI shell (e.g. legacy `extension invoke` line) is
    // unknown side-effects — Never retry, still not read-only.
    let unk = derive_tool_capability(
        "shell",
        &serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 render_text --device EK410"
        }),
    );
    assert!(!unk.read_only);
    assert_eq!(unk.retry_policy, RetryPolicy::Never);
}

#[test]
fn memory_tool_capability_classifies_by_action() {
    for action in ["read", "list"] {
        let cap = derive_tool_capability(
            "memory",
            &serde_json::json!({"action": action, "target": "user"}),
        );
        assert!(
            cap.read_only,
            "{action} must stay read_query (skip write gate)"
        );
    }
    for action in ["add", "rewrite", "replace", "remove", "create"] {
        let cap = derive_tool_capability(
            "memory",
            &serde_json::json!({"action": action, "target": "user", "content": "x"}),
        );
        assert!(
            !cap.read_only,
            "{action} must enter the mutating write gate"
        );
    }
    let missing = derive_tool_capability("memory", &serde_json::json!({}));
    assert!(
        !missing.read_only,
        "missing action must fail closed into the write gate"
    );
}

#[test]
fn skill_tool_capability_classifies_by_action() {
    for action in ["list", "search", "load"] {
        let cap = derive_tool_capability(
            "skill",
            &serde_json::json!({"action": action, "query": "device"}),
        );
        assert!(
            cap.read_only,
            "{action} must stay read_query (skip write gate)"
        );
    }
    for action in ["create", "update", "delete"] {
        let cap = derive_tool_capability(
            "skill",
            &serde_json::json!({"action": action, "id": "x", "content": "y"}),
        );
        assert!(
            !cap.read_only,
            "{action} must enter the mutating write gate"
        );
    }
    let missing = derive_tool_capability("skill", &serde_json::json!({}));
    assert!(
        !missing.read_only,
        "missing skill action must fail closed into the write gate"
    );
    let unknown = derive_tool_capability("skill", &serde_json::json!({"action": "explode"}));
    assert!(
        !unknown.read_only,
        "unknown skill action must fail closed into the write gate"
    );
}

/// Regression (retry-cap wiring): `_new_operation` re-runs of a Failed
/// write consult the declared capability policy — OnFailure{2} allows
/// ONE retry, then the dispatch resumes the known failed result instead
/// of silently re-executing.
#[test]
fn failed_write_new_operation_respects_retry_policy() {
    let mut s = TaskState {
        status: TaskStatus::Active,
        ..TaskState::default()
    };
    let args = serde_json::json!({"path":"/tmp/a"});
    let fp = "file_write|{\"path\":\"/tmp/a\"}".to_string();

    // First attempt fails.
    let op1 = prepare_mutating_dispatch(&mut s, "file_write", &args, &fp, None, 1).unwrap();
    s.complete_operation_failed(&op1, StructuredResult::with_body(false, "boom", "", None));

    // Retry 1 (within OnFailure{max_attempts: 2}) opens a fresh op.
    let mut retry_args = args.clone();
    retry_args["_new_operation"] = serde_json::json!(true);
    let op2 = prepare_mutating_dispatch(&mut s, "file_write", &retry_args, &fp, None, 2).unwrap();
    assert_ne!(op1, op2, "first retry must open a new Operation");
    s.complete_operation_failed(
        &op2,
        StructuredResult::with_body(false, "boom again", "", None),
    );

    // Retry 2: budget exhausted → known failed result, no re-execution.
    let err =
        prepare_mutating_dispatch(&mut s, "file_write", &retry_args, &fp, None, 3).unwrap_err();
    assert!(
        matches!(err, WriteDispatch::PreferKnown { .. }),
        "exhausted retry must resume the known failed result, got {err:?}"
    );
}

/// Regression (fingerprint format migration): a ledger persisted under
/// the pre-sorting insertion-order format must still gate post-upgrade
/// lookups — restore recomputes fingerprints from stored args and
/// rewrites the ledger facts, so a durable Unknown cannot become an
/// invisible "no prior op" that re-executes without user confirm.
#[test]
fn restore_migrates_insertion_order_fingerprints_to_sorted() {
    let old_fp = "device_command|{\"device_id\":\"D\",\"params\":{\"z\":1,\"a\":2}}";
    let mut s = TaskState::default();
    let op = OperationRecord {
        operation_id: "op-mig-1".into(),
        origin_turn_id: 1,
        tool_name: "device_command".into(),
        domain: Some("device".into()),
        action: Some("control".into()),
        target: Some("D".into()),
        arguments: r#"{"device_id":"D","params":{"z":1,"a":2}}"#.into(),
        status: OperationStatus::Unknown,
        result: None,
        evidence: vec![],
        write_fingerprint: Some(old_fp.into()),
        replay_invalidated: false,
        capability: None,
        owner_id: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    s.restore_op_ledger(PersistedOpLedger {
        version: 1,
        operations: vec![op],
        write_ledger: vec![WriteFact {
            operation_id: "op-mig-1".into(),
            fingerprint: old_fp.into(),
        }],
        current_operation_id: String::new(),
        turn_count: 1,
    });

    // Live lookup with ANY key order now finds the persisted Unknown op.
    let sorted_fp = crate::agent::streaming::mutating_write_fingerprint(
        "device_command",
        &serde_json::json!({"params": {"a": 2, "z": 1}, "device_id": "D"}),
    )
    .expect("fingerprint");
    assert_eq!(
        s.latest_op_for_fingerprint(&sorted_fp).map(|o| &o.status),
        Some(&OperationStatus::Unknown),
        "sorted-format lookup must hit the migrated op"
    );
    // The old insertion-order string no longer matches (single format).
    assert!(
        s.latest_op_for_fingerprint(old_fp).is_none(),
        "old-format fingerprint must not linger as a second key"
    );
    // Ledger fact rewritten to the same sorted fingerprint.
    assert!(
        s.write_ledger
            .iter()
            .any(|f| f.operation_id == "op-mig-1" && f.fingerprint == sorted_fp),
        "write facts must follow the migrated fingerprint"
    );
}

#[test]
fn write_failure_retry_policy_and_unknown_inquire() {
    let mut s = TaskState::default();
    // Must parse as a proven CLI mutation (OnFailure), not an unparsed
    // unknown-sensitive line (Never).
    let cmd = "neomind device delete cam-retry-1";
    let fp = write_fingerprint("shell", cmd);
    let op = s.begin_new_operation(
        "shell",
        Some("cam-retry-1".into()),
        serde_json::json!({ "command": cmd }).to_string(),
        Some(fp.clone()),
    );
    s.mark_operation_running(&op);
    s.complete_operation_failed(
        &op,
        StructuredResult {
            success: false,
            summary: "shell:failed".into(),
            body: "err".into(),
            details_ref: None,
        },
    );
    assert!(
        s.write_failure_may_retry(&fp),
        "OnFailure policy allows one retry after first fail"
    );
    assert!(matches!(
        progress_loop_decision(0, 3, &[], false, 0, Some(&op)),
        ProgressDecision::InquireUnknown { .. }
    ));
    // Unknown blocks blind replay regardless of retry policy.
    let op_u = s.begin_new_operation(
        "shell",
        Some("cam-retry-1".into()),
        serde_json::json!({ "command": cmd }).to_string(),
        Some(fp.clone()),
    );
    s.mark_operation_running(&op_u);
    s.complete_operation_unknown(
        &op_u,
        StructuredResult {
            success: false,
            summary: "shell:unknown".into(),
            body: "timeout".into(),
            details_ref: None,
        },
    );
    assert!(!s.may_execute_write(&fp));
    assert!(matches!(
        s.dispatch_mutating_write(&fp),
        WriteDispatch::InquireStatus { .. }
    ));
}

#[test]
fn progress_status_poll_changing_evidence_timed_allow() {
    let poll = write_fingerprint("shell", "neomind device status EK410");
    assert!(looks_like_status_poll(&poll));
    // Changing evidence under timed allow → Allow even if identical_rounds
    // would otherwise look scary (caller passes results_changed=true).
    assert_eq!(
        progress_loop_decision(0, 3, std::slice::from_ref(&poll), true, 2, None),
        ProgressDecision::Allow
    );
    // Same query same result hits limit → Halt.
    assert_eq!(
        progress_loop_decision(3, 3, std::slice::from_ref(&poll), false, 0, None),
        ProgressDecision::HaltNoProgress {
            identical_rounds: 3
        }
    );
    // Cross-business write fingerprint is not a status poll.
    let write_fp = write_fingerprint("shell", "neomind transform create --name t1");
    assert!(!looks_like_status_poll(&write_fp));
    assert_eq!(
        progress_loop_decision(3, 3, &[write_fp], false, 0, None),
        ProgressDecision::HaltNoProgress {
            identical_rounds: 3
        }
    );
}

#[test]
fn budget_pressure_order_and_no_tools_when_feedback_lost() {
    assert_eq!(
        budget_pressure_order(),
        &[
            BudgetPressureStep::CompressNonessentialSkills,
            BudgetPressureStep::CompressOldHistory,
            BudgetPressureStep::KeepMandatoryContext,
            BudgetPressureStep::StopOrCompressRetryNoTools,
        ]
    );
    assert!(!tools_allowed_under_budget_pressure(false, false, true));
    assert!(!tools_allowed_under_budget_pressure(true, true, true));
    assert!(tools_allowed_under_budget_pressure(true, false, true));
}

/// New-user-turn contract: skills clear; TaskState + write gate survive.
#[tokio::test]
async fn continue_after_write_clears_skills_keeps_write_gate() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    use crate::llm::{ChatConfig, LlmInterface};

    let llm = LlmInterface::new(ChatConfig::default());
    let mut state = AgentInternalState::new("s-continue-skill".into());
    state.task_state.apply_directive(TaskDirective::SetGoal {
        goal: "写天气到 EK410".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "render_text EK410");
    let op = state.task_state.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"render_text EK410"}"#,
        Some(fp.clone()),
    );
    state.task_state.mark_operation_running(&op);
    state.task_state.complete_operation_succeeded(
        &op,
        StructuredResult {
            success: true,
            summary: "render queued".into(),
            body: "queued-1".into(),
            details_ref: None,
        },
        None::<String>,
    );
    state
        .task_state
        .confirm_step_from_tool("shell", &fp, "queued-1", "render queued");
    llm.set_skill_context("weather-guide".into(), "FULL WEATHER SKILL BODY".into())
        .await;
    assert!(llm.get_skill_context().await.is_some());

    // New user turn (stream entry order): clear skills, then Continue.
    begin_user_turn_clear_transient_skills(&llm).await;
    state.push_message(AgentMessage::user("继续"));

    assert!(
        llm.get_skill_context().await.is_none(),
        "transient skills must not survive into the next user turn"
    );
    assert_eq!(state.task_state.status, TaskStatus::Active);
    assert_eq!(state.task_state.goal.as_deref(), Some("写天气到 EK410"));
    assert_eq!(state.task_state.confirmed_steps.len(), 1);
    assert!(
        !state.task_state.may_execute_write(&fp),
        "Continue must still refuse replaying the successful write"
    );
}

#[tokio::test]
async fn correct_clears_skills_and_overwrites_goal() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    use crate::llm::{ChatConfig, LlmInterface};

    let llm = LlmInterface::new(ChatConfig::default());
    let mut state = AgentInternalState::new("s-correct-skill".into());
    state.task_state.apply_directive(TaskDirective::SetGoal {
        goal: "写到墨水屏".into(),
        object: Some("screen-a".into()),
        content: Some("晴".into()),
    });
    state.task_state.set_next_action("render old", "planner");
    llm.set_skill_context("eink-old".into(), "OLD SCREEN SKILL".into())
        .await;

    begin_user_turn_clear_transient_skills(&llm).await;
    state.push_message(AgentMessage::user("改成 eink 屏 EK410"));

    assert!(llm.get_skill_context().await.is_none());
    assert!(state.task_state.goal.as_deref().unwrap().contains("eink"));
    assert_eq!(state.task_state.object.as_deref(), Some("EK410"));
    assert!(state.task_state.next_action.is_none());
    assert_eq!(state.task_state.status, TaskStatus::Active);
}

#[tokio::test]
async fn cancel_clears_skills_and_blocks_writes() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    use crate::llm::{ChatConfig, LlmInterface};

    let llm = LlmInterface::new(ChatConfig::default());
    let mut state = AgentInternalState::new("s-cancel-skill".into());
    state.task_state.apply_directive(TaskDirective::SetGoal {
        goal: "render".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "neomind ext invoke render");
    llm.set_skill_context("render-guide".into(), "RENDER SKILL".into())
        .await;

    begin_user_turn_clear_transient_skills(&llm).await;
    state.push_message(AgentMessage::user("取消"));

    assert!(llm.get_skill_context().await.is_none());
    assert_eq!(state.task_state.status, TaskStatus::Cancelled);
    assert!(!state.task_state.may_execute_write(&fp));
    assert_eq!(
        state.task_state.apply_directive(TaskDirective::Continue),
        ApplyOutcome::Ignored {
            reason: "cancelled"
        }
    );
}

#[tokio::test]
async fn successful_write_recovery_reload_skill_ok_write_still_gated() {
    use crate::agent::types::{AgentInternalState, AgentMessage};
    use crate::llm::{ChatConfig, LlmInterface};

    let llm = LlmInterface::new(ChatConfig::default());
    let mut state = AgentInternalState::new("s-recover-skill".into());
    state.task_state.apply_directive(TaskDirective::SetGoal {
        goal: "写天气".into(),
        object: Some("EK410".into()),
        content: None,
    });
    let fp = write_fingerprint("shell", "render_text EK410");
    let op = state.task_state.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"render_text EK410"}"#,
        Some(fp.clone()),
    );
    state.task_state.mark_operation_running(&op);
    state.task_state.complete_operation_succeeded(
        &op,
        StructuredResult {
            success: true,
            summary: "ok".into(),
            body: "ok".into(),
            details_ref: None,
        },
        None::<String>,
    );

    // Turn N ends with a skill still loaded; turn N+1 clears then Continues.
    llm.set_skill_context("weather".into(), "GUIDE".into())
        .await;
    begin_user_turn_clear_transient_skills(&llm).await;
    state.push_message(AgentMessage::user("继续"));
    assert!(llm.get_skill_context().await.is_none());

    // Model may reload a skill within the new turn — that must not reopen
    // the completed write gate.
    llm.set_skill_context("weather".into(), "GUIDE RELOADED".into())
        .await;
    assert!(
        llm.get_skill_context()
            .await
            .unwrap()
            .contains("GUIDE RELOADED")
    );
    assert!(!state.task_state.may_execute_write(&fp));
    assert_eq!(state.task_state.status, TaskStatus::Active);
}

// ── Production-path groups (exec-state prod gaps) ───────────────────

#[test]
fn prod_concurrent_same_args_tool_runs_once() {
    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let cmd = "neomind extension invoke weather-forecast-v2 render_text --device EK410";
    let args = serde_json::json!({ "command": cmd });
    let fp = write_fingerprint("shell", cmd);
    assert!(
        !derive_tool_capability("shell", &args).read_only,
        "capability unify: shell mutation is not read_only"
    );

    let first = evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, call_site_turn);
    let MutatingGateOutcome::Proceed { operation_id: op1 } = first else {
        panic!("first lease holder must Proceed, got {first:?}");
    };
    assert_eq!(s.operation(&op1).unwrap().status, OperationStatus::Running);

    let second = evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, call_site_turn);
    match second {
        MutatingGateOutcome::InProgress { operation_id } => {
            assert_eq!(operation_id, op1, "same op — wait, do not re-exec");
        }
        other => panic!("concurrent same-args must InProgress, got {other:?}"),
    }
    // Tool body ran at most once: still a single Running op, no second begin.
    assert_eq!(s.operations.len(), 1);
    assert!(!s.may_execute_write(&fp));
}

#[test]
fn prod_user_new_op_reruns_resume_old_does_not_replay() {
    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let cmd = "neomind extension invoke weather-forecast-v2 render_text --device EK410";
    let args = serde_json::json!({ "command": cmd });
    let fp = write_fingerprint("shell", cmd);

    let MutatingGateOutcome::Proceed { operation_id: op1 } =
        evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, call_site_turn)
    else {
        panic!("first attempt Proceed");
    };
    let mut cache = crate::agent::types::LargeDataCache::new();
    finalize_operation_from_tool_result(
        &mut s,
        &mut cache,
        &op1,
        "shell",
        &Ok(crate::toolkit::tool::ToolOutput::success(
            serde_json::json!({
                "queued": true,
                "stdout": "ok"
            }),
        )),
    );
    assert_eq!(
        s.operation(&op1).unwrap().status,
        OperationStatus::Succeeded
    );

    // Resume old without new-op flag → PreferKnown, no replay.
    match evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, call_site_turn) {
        MutatingGateOutcome::ResumeKnown {
            operation_id,
            output,
        } => {
            assert_eq!(operation_id, op1);
            assert_eq!(
                output
                    .data
                    .get("_operation_resume")
                    .and_then(|v| v.as_bool()),
                Some(true)
            );
            assert_eq!(
                output.data.get("_not_reexecuted").and_then(|v| v.as_bool()),
                Some(true)
            );
            let summary = output
                .data
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            assert!(
                summary.contains("Already executed and succeeded earlier (not re-executed)"),
                "succeeded PreferKnown must state objective fact clearly: {summary}"
            );
        }
        other => panic!("resume must PreferKnown/ResumeKnown, got {other:?}"),
    }
    assert_eq!(s.operations.len(), 1, "resume must not begin a new op");

    // User/model new-op production entry (not a phrase) → same args re-run.
    let mut new_args = args.clone();
    new_args
        .as_object_mut()
        .unwrap()
        .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    let MutatingGateOutcome::Proceed { operation_id: op2 } =
        evaluate_mutating_gate(&mut s, "shell", &new_args, &fp, None, call_site_turn)
    else {
        panic!("_new_operation must authorize begin_new_operation");
    };
    assert_ne!(op2, op1);
    assert_eq!(s.operations.len(), 2);
    assert_eq!(s.operation(&op2).unwrap().status, OperationStatus::Running);
    // Flag stripped from stored Operation args (not forwarded as tool fact).
    assert!(
        !s.operation(&op2)
            .unwrap()
            .arguments
            .contains(NEW_OPERATION_ARG),
        "stored args must not keep the protocol flag: {}",
        s.operation(&op2).unwrap().arguments
    );
}

#[test]
fn prod_details_ref_round_trips_expired_clear_fail() {
    let mut s = TaskState::default();
    let mut cache = crate::agent::types::LargeDataCache::new();
    let big = "X".repeat(DETAILS_REF_BODY_THRESHOLD + 64);
    let data = serde_json::json!({
        "stdout": big,
        "exit_code": 0,
        "status": "ok"
    });
    let op = s.begin_new_operation(
        "shell",
        Some("EK410".into()),
        r#"{"command":"neomind device get EK410"}"#,
        None,
    );
    s.mark_operation_running(&op);
    finalize_operation_from_tool_result(
        &mut s,
        &mut cache,
        &op,
        "shell",
        &Ok(crate::toolkit::tool::ToolOutput::success(data)),
    );
    let res = s.operation(&op).unwrap().result.as_ref().unwrap();
    let details_ref = res.details_ref.clone().expect("large body → details_ref");
    assert!(
        details_ref.starts_with("$cached:op:"),
        "details_ref={details_ref}"
    );
    assert!(
        !res.summary.contains(&big[..64.min(big.len())]),
        "summary must not be a body-prefix fact"
    );
    // Round-trip through session cache.
    let window = cache
        .read_cached_window(&details_ref, 0, Some(128))
        .expect("session cache hit");
    assert!(window.content.contains("exit_code") || window.total_chars > 0);
    // Expiry / eviction → clear fail (not empty success).
    assert!(cache.drop_operation_body(&op));
    let err = cache
        .read_cached_window(&details_ref, 0, None)
        .expect_err("expired ref must fail clearly");
    assert!(
        err.contains("Unknown $cached") || err.contains("evicted"),
        "clear fail message: {err}"
    );
    // Other session cannot see it.
    let other = crate::agent::types::LargeDataCache::new();
    assert!(other.resolve_reference(&details_ref).is_none());
}

#[test]
fn prod_long_history_polling_stop_paths_consistent() {
    // Packer keeps details_ref under pressure.
    let details = "$cached:op:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let history = vec![
        neomind_core::Message::user("old noise"),
        neomind_core::Message::assistant("called shell"),
        neomind_core::Message::user(format!(
            "[Tool: shell returned]\nstatus=ok details_ref={details}\n{}",
            "z".repeat(4000)
        )),
    ];
    // Tiny budget forces stub compression of the newest tool group.
    let got = crate::agent::history_select::select_messages_for_history_budget(&history, 80);
    let joined: String = got
        .messages
        .iter()
        .map(|m| m.content.as_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains(details),
        "packer must keep critical details_ref feedback intact: {joined}"
    );

    // Status-poll changing evidence allowed; identical → halt writes Halted.
    let poll = write_fingerprint("shell", "neomind device status EK410");
    assert_eq!(
        progress_loop_decision(0, 3, std::slice::from_ref(&poll), true, 1, None),
        ProgressDecision::Allow
    );
    let halt_dec = progress_loop_decision(3, 3, &[poll], false, 0, None);
    assert!(matches!(
        halt_dec,
        ProgressDecision::HaltNoProgress {
            identical_rounds: 3
        }
    ));
    let mut text_state = TaskState {
        status: TaskStatus::Active,
        ..TaskState::default()
    };
    assert!(apply_progress_stop(&mut text_state, &halt_dec));
    assert!(matches!(text_state.status, TaskStatus::Halted { .. }));

    // Image/text stop paths share apply_progress_stop — unknown write → Halted.
    let mut image_state = TaskState {
        status: TaskStatus::Active,
        ..TaskState::default()
    };
    let inquire = ProgressDecision::InquireUnknown {
        operation_id: "op-unknown-1".into(),
    };
    assert!(apply_progress_stop(&mut image_state, &inquire));
    assert!(matches!(image_state.status, TaskStatus::Halted { .. }));
    assert!(
        image_state
            .next_action
            .as_ref()
            .map(|a| a.description.contains("Inquire"))
            .unwrap_or(false),
        "inquire directive retained after halt"
    );
    assert!(!matches!(image_state.status, TaskStatus::Active));
}

// ── GPT review blockers (fcdff59b) ──────────────────────────────────

#[test]
fn gpt_capability_after_cli_mapping_control_is_mutating() {
    // Structured device control must classify from the mapped CLI, not
    // the bare `command: render_text` alias field.
    let alias = serde_json::json!({
        "action": "control",
        "device_id": "D",
        "command": "render_text",
        "param": "text=weather"
    });
    let cap = derive_tool_capability("device", &alias);
    assert!(
        !cap.read_only,
        "mapped neomind device control must not be read_only"
    );
    let empty = derive_tool_capability("shell", &serde_json::json!({"command": ""}));
    assert!(
        !empty.read_only,
        "empty shell command is not proven read-only"
    );
}

#[test]
fn gpt_new_operation_flag_does_not_bypass_concurrent_lease() {
    // Fingerprint equality of flag vs no-flag is covered in intent tests;
    // here the gate must treat them as the same business write.
    let base = serde_json::json!({"agent_id": "A"});
    let mut with_flag = base.clone();
    with_flag
        .as_object_mut()
        .unwrap()
        .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    let mut clean = with_flag.clone();
    strip_new_operation_flag(&mut clean);
    let fp = write_fingerprint(
        "run_now",
        &serde_json::to_string(&clean).unwrap_or_default(),
    );

    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let first = evaluate_mutating_gate(&mut s, "run_now", &base, &fp, None, call_site_turn);
    let MutatingGateOutcome::Proceed { operation_id: op1 } = first else {
        panic!("first must Proceed, got {first:?}");
    };
    // Concurrent same business args + flag must hit the Running lease.
    let second = evaluate_mutating_gate(&mut s, "run_now", &with_flag, &fp, None, call_site_turn);
    match second {
        MutatingGateOutcome::InProgress { operation_id } => {
            assert_eq!(operation_id, op1);
        }
        other => panic!("flag must not bypass concurrent lease, got {other:?}"),
    }
    assert_eq!(s.operations.len(), 1);
}

#[test]
fn gpt_pending_and_failed_resume_are_not_effective_success() {
    let pending = in_progress_tool_output("op-pending");
    assert!(!pending.success, "outer success must be false for pending");
    assert!(!crate::toolkit::tool::effective_success(
        "run_now", &pending
    ));

    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let MutatingGateOutcome::Proceed { operation_id } = evaluate_mutating_gate(
        &mut s,
        "run_now",
        &serde_json::json!({"agent_id": "A"}),
        &fp,
        None,
        call_site_turn,
    ) else {
        panic!("Proceed");
    };
    s.complete_operation_failed(
        &operation_id,
        StructuredResult::with_body(false, "failed", r#"{"ok":false}"#, None),
    );
    match evaluate_mutating_gate(
        &mut s,
        "run_now",
        &serde_json::json!({"agent_id": "A"}),
        &fp,
        None,
        call_site_turn,
    ) {
        MutatingGateOutcome::ResumeKnown { output, .. } => {
            assert!(!output.success, "failed resume outer success must be false");
            assert_eq!(
                output.data.get("success").and_then(|v| v.as_bool()),
                Some(false)
            );
            assert!(!crate::toolkit::tool::effective_success("run_now", &output));
        }
        other => panic!("failed op must ResumeKnown, got {other:?}"),
    }
}

#[test]
fn gpt_interrupt_abandons_running_so_new_op_can_proceed() {
    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let owner = new_stream_owner();
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let MutatingGateOutcome::Proceed { operation_id: op1 } = evaluate_mutating_gate(
        &mut s,
        "run_now",
        &serde_json::json!({"agent_id": "A"}),
        &fp,
        Some(owner.as_str()),
        call_site_turn,
    ) else {
        panic!("Proceed");
    };
    assert_eq!(s.operation(&op1).unwrap().status, OperationStatus::Running);
    assert_eq!(
        s.operation(&op1).unwrap().owner_id.as_deref(),
        Some(owner.as_str())
    );

    s.abandon_owned_operations_on_interrupt(&owner, "user interrupt during tool batch");
    assert_eq!(
        s.operation(&op1).unwrap().status,
        OperationStatus::Unknown,
        "Running must become terminal Unknown"
    );

    // Model boolean alone after Unknown must NOT authorize replay.
    let mut new_args = serde_json::json!({"agent_id": "A"});
    new_args
        .as_object_mut()
        .unwrap()
        .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    match evaluate_mutating_gate(
        &mut s,
        "run_now",
        &new_args,
        &fp,
        Some(new_stream_owner().as_str()),
        call_site_turn,
    ) {
        MutatingGateOutcome::Block { message, confirm } => {
            assert!(
                message.contains("alone is not user-authorized") || message.contains("confirm"),
                "unexpected block: {message}"
            );
            assert!(
                confirm.is_some(),
                "InquireStatus must issue a confirm request"
            );
        }
        other => panic!("model-alone after Unknown must Block, got {other:?}"),
    }

    // User grant + schema flag → Proceed.
    s.apply_directive(TaskDirective::AuthorizeNewOperation {
        prior_operation_id: Some(op1.clone()),
        write_fingerprint: Some(fp.clone()),
    });
    let owner2 = new_stream_owner();
    let MutatingGateOutcome::Proceed { operation_id: op2 } = evaluate_mutating_gate(
        &mut s,
        "run_now",
        &new_args,
        &fp,
        Some(owner2.as_str()),
        call_site_turn,
    ) else {
        panic!("user-authorized _new_operation after interrupt must Proceed");
    };
    assert_ne!(op2, op1);
    assert_eq!(s.operation(&op2).unwrap().status, OperationStatus::Running);
    assert_eq!(
        s.operation(&op2).unwrap().owner_id.as_deref(),
        Some(owner2.as_str())
    );
}

// ── GPT residuals on d2fbffca ───────────────────────────────────────

#[test]
fn gpt_cli_alias_flag_shares_fingerprint_and_lease() {
    let base = serde_json::json!({
        "action": "control",
        "device_id": "D",
        "command": "render_text",
        "param": "text=weather"
    });
    let mut flagged = base.clone();
    flagged
        .as_object_mut()
        .unwrap()
        .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    let fp1 = crate::agent::streaming::mutating_write_fingerprint("device", &base)
        .expect("device control write");
    let fp2 = crate::agent::streaming::mutating_write_fingerprint("device", &flagged)
        .expect("flagged device control");
    assert_eq!(fp1, fp2, "flag must not change CLI alias business fp");
    assert!(
        !fp1.contains("_new_operation"),
        "flag must not be baked into command: {fp1}"
    );

    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let MutatingGateOutcome::Proceed { operation_id: op1 } =
        evaluate_mutating_gate(&mut s, "device", &base, &fp1, None, call_site_turn)
    else {
        panic!("first Proceed");
    };
    match evaluate_mutating_gate(&mut s, "device", &flagged, &fp2, None, call_site_turn) {
        MutatingGateOutcome::InProgress { operation_id } => assert_eq!(operation_id, op1),
        other => panic!("flagged concurrent alias must InProgress, got {other:?}"),
    }
    assert_eq!(s.operations.len(), 1);
}

#[test]
fn gpt_device_list_repeat_is_not_resume_known() {
    let list = serde_json::json!({"action": "list"});
    assert!(
        derive_tool_capability("device", &list).read_only,
        "list is read_only"
    );
    assert!(
        crate::agent::streaming::mutating_write_fingerprint("device", &list).is_none(),
        "list must not be write-leased"
    );
    // Parity: classifying the canonical form must stay read_only (no
    // double-canonicalize flipping list→control via command-key inference).
    let canon = canonicalize_tool_arguments("device", &list);
    assert!(
        derive_tool_capability("device", &canon).read_only,
        "canonical re-derive must stay read_only: {canon}"
    );
    assert!(crate::agent::streaming::mutating_write_fingerprint("device", &canon).is_none());
}

#[test]
fn gpt_stream_lease_guard_drop_abandons_running() {
    let state = std::sync::Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("drop-guard".into()),
    ));
    let owner = new_stream_owner();
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    {
        let mut s = state.blocking_write();
        let call_site_turn = s.task_state.turn_count;
        let MutatingGateOutcome::Proceed { .. } = evaluate_mutating_gate(
            &mut s.task_state,
            "run_now",
            &serde_json::json!({"agent_id": "A"}),
            &fp,
            Some(owner.as_str()),
            call_site_turn,
        ) else {
            panic!("Proceed");
        };
        assert_eq!(
            s.task_state.operations.last().unwrap().status,
            OperationStatus::Running
        );
        assert_eq!(
            s.task_state.operations.last().unwrap().owner_id.as_deref(),
            Some(owner.as_str())
        );
    }
    // Guard drop (simulates consumer.abort / stream Drop) must finalize.
    {
        let _guard = StreamLeaseGuard::new(state.clone(), owner, "unit-test stream drop");
    }
    let mut s = state.blocking_write();
    assert_eq!(
        s.task_state.operations.last().unwrap().status,
        OperationStatus::Unknown
    );
    // Unknown: model boolean alone blocked; user grant required.
    let mut new_args = serde_json::json!({"agent_id": "A"});
    new_args
        .as_object_mut()
        .unwrap()
        .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    let call_site_turn = s.task_state.turn_count;
    match evaluate_mutating_gate(
        &mut s.task_state,
        "run_now",
        &new_args,
        &fp,
        None,
        call_site_turn,
    ) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("model-alone after Unknown must Block, got {other:?}"),
    }
    let op = s.task_state.operations.last().unwrap().operation_id.clone();
    s.task_state
        .apply_directive(TaskDirective::AuthorizeNewOperation {
            prior_operation_id: Some(op),
            write_fingerprint: Some(fp.clone()),
        });
    let owner2 = new_stream_owner();
    let call_site_turn = s.task_state.turn_count;
    let MutatingGateOutcome::Proceed { .. } = evaluate_mutating_gate(
        &mut s.task_state,
        "run_now",
        &new_args,
        &fp,
        Some(owner2.as_str()),
        call_site_turn,
    ) else {
        panic!("user-authorized new-op after drop must Proceed");
    };
}

#[test]
fn gpt_old_stream_drop_must_not_clear_sibling_running() {
    // A/B handover: delayed Drop of stream A must not mark B Unknown or
    // allow a duplicate Proceed while B's executor is still active.
    let state = std::sync::Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("handover".into()),
    ));
    let owner_a = new_stream_owner();
    let owner_b = new_stream_owner();
    let fp_a = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let fp_b = write_fingerprint("run_now", r#"{"agent_id":"B"}"#);

    let guard_a = {
        let mut s = state.blocking_write();
        let call_site_turn = s.task_state.turn_count;
        let MutatingGateOutcome::Proceed { operation_id } = evaluate_mutating_gate(
            &mut s.task_state,
            "run_now",
            &serde_json::json!({"agent_id": "A"}),
            &fp_a,
            Some(owner_a.as_str()),
            call_site_turn,
        ) else {
            panic!("A Proceed");
        };
        // Simulate A finishing its tool then going idle while stream lives.
        s.task_state.complete_operation_succeeded(
            &operation_id,
            StructuredResult::with_body(true, "done", "{}", None),
            None::<String>,
        );
        StreamLeaseGuard::new(state.clone(), owner_a, "old stream A")
    };

    let op_b = {
        let mut s = state.blocking_write();
        let call_site_turn = s.task_state.turn_count;
        let MutatingGateOutcome::Proceed { operation_id } = evaluate_mutating_gate(
            &mut s.task_state,
            "run_now",
            &serde_json::json!({"agent_id": "B"}),
            &fp_b,
            Some(owner_b.as_str()),
            call_site_turn,
        ) else {
            panic!("B Proceed");
        };
        assert_eq!(
            s.task_state.operation(&operation_id).unwrap().status,
            OperationStatus::Running
        );
        operation_id
    };

    // Delayed teardown of A (cancel_session / contended Drop spawn).
    drop(guard_a);

    let mut s = state.blocking_write();
    assert_eq!(
        s.task_state.operation(&op_b).unwrap().status,
        OperationStatus::Running,
        "sibling B must stay Running after A's Drop"
    );
    // Same-business re-call while B still Running → InProgress, not Proceed.
    let mut retry = serde_json::json!({"agent_id": "B"});
    retry
        .as_object_mut()
        .unwrap()
        .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    let call_site_turn = s.task_state.turn_count;
    match evaluate_mutating_gate(
        &mut s.task_state,
        "run_now",
        &retry,
        &fp_b,
        Some(owner_b.as_str()),
        call_site_turn,
    ) {
        MutatingGateOutcome::InProgress { operation_id } => {
            assert_eq!(operation_id, op_b);
        }
        other => panic!("B re-call must InProgress while Running, got {other:?}"),
    }
    // Late/spawned cleanup for an unrelated owner must not touch B.
    s.task_state
        .abandon_owned_operations_on_interrupt("unrelated-owner", "late spawn");
    assert_eq!(
        s.task_state.operation(&op_b).unwrap().status,
        OperationStatus::Running
    );
    assert_eq!(
        s.task_state.operation(&op_b).unwrap().owner_id.as_deref(),
        Some(owner_b.as_str())
    );
}

/// P1-1 e2e: interleaved dual-stream create + exit cannot cross-attribute.
#[test]
fn gpt_dual_stream_interleaved_create_exit_no_cross_attribution() {
    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let owner_a = new_stream_owner();
    let owner_b = new_stream_owner();
    let fp_a = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let fp_b = write_fingerprint("run_now", r#"{"agent_id":"B"}"#);

    // Interleaved create: A then B with explicit owners (no shared hop).
    let MutatingGateOutcome::Proceed { operation_id: op_a } = evaluate_mutating_gate(
        &mut s,
        "run_now",
        &serde_json::json!({"agent_id": "A"}),
        &fp_a,
        Some(owner_a.as_str()),
        call_site_turn,
    ) else {
        panic!("A Proceed");
    };
    let MutatingGateOutcome::Proceed { operation_id: op_b } = evaluate_mutating_gate(
        &mut s,
        "run_now",
        &serde_json::json!({"agent_id": "B"}),
        &fp_b,
        Some(owner_b.as_str()),
        call_site_turn,
    ) else {
        panic!("B Proceed");
    };

    assert_eq!(
        s.operation(&op_a).unwrap().owner_id.as_deref(),
        Some(owner_a.as_str()),
        "A must keep its own owner even after B creates"
    );
    assert_eq!(
        s.operation(&op_b).unwrap().owner_id.as_deref(),
        Some(owner_b.as_str())
    );

    // A exit must not Unknown B; A cannot clear B's ops.
    s.abandon_owned_operations_on_interrupt(&owner_a, "stream A exit");
    assert_eq!(s.operation(&op_a).unwrap().status, OperationStatus::Unknown);
    assert_eq!(
        s.operation(&op_b).unwrap().status,
        OperationStatus::Running,
        "B must stay Running after A exit"
    );

    // B exit clears only B; A stays Unknown (not re-touched into a wrong state).
    s.abandon_owned_operations_on_interrupt(&owner_b, "stream B exit");
    assert_eq!(s.operation(&op_b).unwrap().status, OperationStatus::Unknown);
    assert_eq!(s.operation(&op_a).unwrap().status, OperationStatus::Unknown);
    assert_eq!(
        s.operation(&op_a).unwrap().owner_id.as_deref(),
        Some(owner_a.as_str())
    );
    assert_eq!(
        s.operation(&op_b).unwrap().owner_id.as_deref(),
        Some(owner_b.as_str())
    );
}

/// Static LLM schema: `_new_operation` is declared as a parameter on
/// mutating protocol tools only, without appending a description suffix.
#[test]
fn static_llm_schema_declares_param_only_on_mutating_tools() {
    let mk = |name: &str| neomind_core::llm::backend::ToolDefinition {
        name: name.into(),
        description: "desc".into(),
        parameters: serde_json::json!({"type":"object","properties":{"command":{"type":"string"}}}),
    };
    let mut defs = vec![mk("shell"), mk("web_fetch")];
    inject_new_operation_protocol_for_all_llm_tools(&mut defs);
    assert!(
        defs[0].parameters["properties"]
            .get(NEW_OPERATION_ARG)
            .is_some()
    );
    assert_eq!(defs[0].description, "desc", "no description suffix");
    assert!(
        defs[1].parameters["properties"]
            .get(NEW_OPERATION_ARG)
            .is_none()
    );
    // Idempotent / byte-stable across calls.
    let snapshot = serde_json::to_string(&defs[0].parameters).unwrap();
    inject_new_operation_protocol_for_all_llm_tools(&mut defs);
    assert_eq!(
        serde_json::to_string(&defs[0].parameters).unwrap(),
        snapshot
    );
}

/// Clean turn: a spurious `_new_operation: true` on a first write must
/// still execute normally (no prior op → no PreferKnown, flag stripped).
#[test]
fn clean_turn_new_operation_flag_executes_normally() {
    let mut s = TaskState::default();
    let args = serde_json::json!({
        "command": "neomind rule create --name r1",
        NEW_OPERATION_ARG: true
    });
    let fp = "fp-clean-1";
    let id = prepare_mutating_dispatch(&mut s, "shell", &args, fp, None, 1)
        .expect("clean-turn write with spurious flag must proceed");
    let op = s.operation(&id).expect("operation recorded");
    assert!(
        !op.arguments.contains(NEW_OPERATION_ARG),
        "flag stripped: {}",
        op.arguments
    );
}

/// P1-2 e2e: first run → resume → run-again via registered tool schema.
#[test]
fn gpt_run_again_via_registered_tool_schema_not_manual_inject() {
    // Build the schema the model actually sees (inject protocol).
    let mut defs = vec![crate::toolkit::tool::ToolDefinition {
        name: "run_now".into(),
        description: "Ask an agent to run now.".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "agent": { "type": "string" }
            },
            "required": ["agent"]
        }),
        example: None,
        category: crate::toolkit::tool::ToolCategory::System,
        scenarios: vec![],
        relationships: Default::default(),
        deprecated: false,
        replaced_by: None,
        version: "1.0.0".into(),
        examples: vec![],
        response_format: None,
        namespace: None,
    }];
    inject_new_operation_protocol(&mut defs);
    let def = &defs[0];
    assert!(
        def.parameters
            .get("properties")
            .and_then(|p| p.get(NEW_OPERATION_ARG))
            .is_some(),
        "registered schema must expose {NEW_OPERATION_ARG}"
    );

    let mut s = TaskState::default();
    let call_site_turn = s.turn_count;

    let owner = new_stream_owner();
    let base = serde_json::json!({"agent": "cold-room"});
    let fp = crate::agent::streaming::mutating_write_fingerprint("run_now", &base)
        .expect("run_now write");

    // First run.
    let MutatingGateOutcome::Proceed { operation_id: op1 } = evaluate_mutating_gate(
        &mut s,
        "run_now",
        &base,
        &fp,
        Some(owner.as_str()),
        call_site_turn,
    ) else {
        panic!("first Proceed");
    };
    s.complete_operation_succeeded(
        &op1,
        StructuredResult::with_body(true, "ok", r#"{"ok":true}"#, None),
        None::<String>,
    );

    // Resume without flag → PreferKnown.
    match evaluate_mutating_gate(
        &mut s,
        "run_now",
        &base,
        &fp,
        Some(owner.as_str()),
        call_site_turn,
    ) {
        MutatingGateOutcome::ResumeKnown { operation_id, .. } => {
            assert_eq!(operation_id, op1);
        }
        other => panic!("resume must ResumeKnown, got {other:?}"),
    }

    // User asks run-again: model discovers flag from schema (not hard-injected).
    let new_args = apply_new_operation_from_tool_schema(def, base.clone())
        .expect("schema discovery must yield args");
    assert!(wants_new_operation(&new_args));
    let owner2 = new_stream_owner();
    let MutatingGateOutcome::Proceed { operation_id: op2 } = evaluate_mutating_gate(
        &mut s,
        "run_now",
        &new_args,
        &fp,
        Some(owner2.as_str()),
        call_site_turn,
    ) else {
        panic!("schema-based _new_operation must Proceed after known terminal");
    };
    assert_ne!(op2, op1);
    assert_eq!(s.operation(&op2).unwrap().status, OperationStatus::Running);

    // Schema helper refuses tools that never received the protocol inject.
    let bare = crate::toolkit::tool::ToolDefinition {
        name: "query_conclusion".into(),
        description: "read-only".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": { "agent": { "type": "string" } }
        }),
        example: None,
        category: crate::toolkit::tool::ToolCategory::System,
        scenarios: vec![],
        relationships: Default::default(),
        deprecated: false,
        replaced_by: None,
        version: "1.0.0".into(),
        examples: vec![],
        response_format: None,
        namespace: None,
    };
    assert!(apply_new_operation_from_tool_schema(&bare, base).is_err());
}

// ── GPT op-scoped Unknown re-run auth (86a49573 P1) ─────────────────

fn unknown_op_with_fp(s: &mut TaskState, tool: &str, args: &str, fp: &str) -> OperationId {
    let op = s.begin_new_operation(tool, None, args, Some(fp.to_string()));
    s.mark_operation_running(&op);
    s.complete_operation_unknown(
        &op,
        StructuredResult {
            success: false,
            summary: "interrupted".into(),
            body: String::new(),
            details_ref: None,
        },
    );
    op
}

fn confirm_submit_for(
    s: &mut TaskState,
    op: &str,
    fp: &str,
    tool: &str,
    target: Option<&str>,
) -> AuthorizeNewOpSubmit {
    let req = s.issue_or_reuse_confirm_request(op, fp, tool, target.map(|t| t.to_string()));
    let _ = s.drain_confirm_lifecycle_notices();
    AuthorizeNewOpSubmit {
        request_id: req.request_id,
        prior_operation_id: req.prior_operation_id,
        write_fingerprint: req.write_fingerprint,
    }
}

fn flagged_args(base: serde_json::Value) -> serde_json::Value {
    let mut v = base;
    v.as_object_mut()
        .unwrap()
        .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    v
}

#[test]
fn gpt_unknown_auth_cross_op_grant_does_not_leak() {
    let mut s = TaskState::default();
    s.note_user_turn();
    let call_site_turn = s.turn_count;

    let fp_a = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let fp_b = write_fingerprint("run_now", r#"{"agent_id":"B"}"#);
    let op_a = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp_a);
    let op_b = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"B"}"#, &fp_b);
    assert_eq!(s.current_operation_id, op_b);
    // Bare AuthorizeNewOperation without a consumed confirm is refused.
    assert_eq!(
        s.apply_directive(TaskDirective::AuthorizeNewOperation {
            prior_operation_id: None,
            write_fingerprint: None,
        }),
        ApplyOutcome::Ignored {
            reason: "confirm_request_required"
        }
    );
    assert!(s.user_authorized_new_op.is_none());
    // Explicit confirm for B only.
    assert_eq!(
        s.apply_directive(TaskDirective::AuthorizeNewOperation {
            prior_operation_id: Some(op_b.clone()),
            write_fingerprint: Some(fp_b.clone()),
        }),
        ApplyOutcome::Applied
    );
    let grant = s.user_authorized_new_op.clone().expect("grant");
    assert_eq!(grant.prior_operation_id, op_b);
    assert_eq!(grant.write_fingerprint, fp_b);
    assert_eq!(grant.confirming_turn, s.turn_count);

    let args_a = flagged_args(serde_json::json!({"agent_id": "A"}));
    let args_b = flagged_args(serde_json::json!({"agent_id": "B"}));

    match evaluate_mutating_gate(&mut s, "run_now", &args_a, &fp_a, None, call_site_turn) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("A must not consume B grant, got {other:?}"),
    }
    assert!(
        s.user_authorized_new_op.is_some(),
        "mismatched consume must restore grant"
    );

    let MutatingGateOutcome::Proceed {
        operation_id: op_new,
    } = evaluate_mutating_gate(&mut s, "run_now", &args_b, &fp_b, None, call_site_turn)
    else {
        panic!("B with matching grant must Proceed");
    };
    assert_ne!(op_new, op_a);
    assert_ne!(op_new, op_b);
    assert!(
        s.user_authorized_new_op.is_none(),
        "grant one-shot consumed"
    );
}

#[test]
fn gpt_unknown_auth_cross_turn_expires() {
    let mut s = TaskState::default();
    s.note_user_turn();
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp);
    assert_eq!(
        s.apply_directive(TaskDirective::AuthorizeNewOperation {
            prior_operation_id: Some(op.clone()),
            write_fingerprint: Some(fp.clone()),
        }),
        ApplyOutcome::Applied
    );
    assert_eq!(
        s.user_authorized_new_op
            .as_ref()
            .unwrap()
            .prior_operation_id,
        op
    );
    s.note_user_turn();
    let call_site_turn = s.turn_count;
    assert!(
        s.user_authorized_new_op.is_none(),
        "grant must expire on turn advance"
    );
    let args = flagged_args(serde_json::json!({"agent_id": "A"}));
    match evaluate_mutating_gate(&mut s, "run_now", &args, &fp, None, call_site_turn) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("expired grant must Block, got {other:?}"),
    }
}

#[test]
fn gpt_unknown_auth_concurrent_consume_is_one_shot() {
    let mut s = TaskState::default();
    s.note_user_turn();
    let call_site_turn = s.turn_count;

    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp);
    s.apply_directive(TaskDirective::AuthorizeNewOperation {
        prior_operation_id: Some(op.clone()),
        write_fingerprint: Some(fp.clone()),
    });
    assert!(s.take_user_authorized_new_op(&op, &fp, call_site_turn));
    assert!(!s.take_user_authorized_new_op(&op, &fp, call_site_turn));
    assert!(s.user_authorized_new_op.is_none());
}

#[test]
fn gpt_unknown_auth_cancel_and_target_change_invalidate() {
    let mut s = TaskState::default();
    s.note_user_turn();
    let call_site_turn = s.turn_count;

    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp);

    s.apply_directive(TaskDirective::AuthorizeNewOperation {
        prior_operation_id: Some(op.clone()),
        write_fingerprint: Some(fp.clone()),
    });
    assert!(s.user_authorized_new_op.is_some());
    s.apply_directive(TaskDirective::Correct {
        goal: "do something else".into(),
        object: Some("other".into()),
        content: None,
        method: None,
        exclude_routes: vec![],
    });
    assert!(
        s.user_authorized_new_op.is_none(),
        "Correct must invalidate grant"
    );
    assert!(!s.take_user_authorized_new_op(&op, &fp, call_site_turn));

    s.apply_directive(TaskDirective::AuthorizeNewOperation {
        prior_operation_id: Some(op.clone()),
        write_fingerprint: Some(fp.clone()),
    });
    assert!(s.user_authorized_new_op.is_some());
    s.apply_directive(TaskDirective::SetGoal {
        goal: "new goal".into(),
        object: Some("X".into()),
        content: None,
    });
    assert!(
        s.user_authorized_new_op.is_none(),
        "SetGoal must invalidate grant"
    );

    s.apply_directive(TaskDirective::AuthorizeNewOperation {
        prior_operation_id: Some(op.clone()),
        write_fingerprint: Some(fp.clone()),
    });
    assert!(s.user_authorized_new_op.is_some());
    s.apply_directive(TaskDirective::Cancel);
    assert!(
        s.user_authorized_new_op.is_none(),
        "Cancel must invalidate grant"
    );
    assert!(!s.take_user_authorized_new_op(&op, &fp, call_site_turn));
}

#[test]
fn gpt_unknown_auth_phrase_feeds_same_structured_grant() {
    assert!(is_authorize_new_operation_phrase("确认重跑"));
    assert!(is_authorize_new_operation_phrase("confirm re-run"));
    assert!(parse_user_directive("确认重跑").is_none());
    assert!(parse_user_directive("confirm re-run").is_none());
    assert!(parse_user_directive("再发送一次").is_none());
    assert!(parse_user_directive("请再跑一下那个任务").is_none());

    let mut state = crate::agent::types::AgentInternalState::new("phrase-grant".into());
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut state.task_state, "run_now", r#"{"agent_id":"A"}"#, &fp);
    let _ = confirm_submit_for(&mut state.task_state, &op, &fp, "run_now", None);
    // Phrase with unique pending confirm → consume request → grant.
    let accepted = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑"),
        None,
        None,
    );
    let grant = state
        .task_state
        .user_authorized_new_op
        .clone()
        .expect("phrase must consume unique pending");
    assert_eq!(grant.prior_operation_id, op);
    assert_eq!(grant.write_fingerprint, fp);
    assert_eq!(grant.confirming_turn, accepted.call_site_turn);
    assert!(state.task_state.pending_confirm_requests.is_empty());

    let args = flagged_args(serde_json::json!({"agent_id": "A"}));
    let MutatingGateOutcome::Proceed { .. } = evaluate_mutating_gate(
        &mut state.task_state,
        "run_now",
        &args,
        &fp,
        None,
        accepted.call_site_turn,
    ) else {
        panic!("phrase-fed grant must Proceed via same protocol");
    };
    assert!(state.task_state.user_authorized_new_op.is_none());
}

#[test]
fn gpt_unknown_auth_grant_without_confirm_request_is_ignored() {
    let mut s = TaskState::default();
    s.note_user_turn();
    assert_eq!(
        s.apply_directive(TaskDirective::AuthorizeNewOperation {
            prior_operation_id: None,
            write_fingerprint: None
        }),
        ApplyOutcome::Ignored {
            reason: "confirm_request_required"
        }
    );
    assert!(s.user_authorized_new_op.is_none());
}

// ── GPT auth source binding (e6726c07 P1 residuals) ─────────────────

#[test]
fn gpt_auth_source_confirm_specified_older_unknown_only() {
    let mut s = TaskState::default();
    s.note_user_turn();
    let call_site_turn = s.turn_count;
    let fp_a = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let fp_b = write_fingerprint("run_now", r#"{"agent_id":"B"}"#);
    let op_a = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp_a);
    let op_b = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"B"}"#, &fp_b);
    assert_eq!(s.current_operation_id, op_b, "B is latest/current");

    // Confirm carries original Operation ID + fingerprint for older A.
    assert_eq!(
        s.apply_directive(TaskDirective::AuthorizeNewOperation {
            prior_operation_id: Some(op_a.clone()),
            write_fingerprint: Some(fp_a.clone()),
        }),
        ApplyOutcome::Applied
    );
    let grant = s.user_authorized_new_op.clone().expect("grant");
    assert_eq!(grant.prior_operation_id, op_a);
    assert_eq!(grant.write_fingerprint, fp_a);
    assert_ne!(grant.prior_operation_id, op_b);

    let args_a = flagged_args(serde_json::json!({"agent_id": "A"}));
    let args_b = flagged_args(serde_json::json!({"agent_id": "B"}));

    // Newer B cannot consume A's grant.
    match evaluate_mutating_gate(&mut s, "run_now", &args_b, &fp_b, None, call_site_turn) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("newer B must not consume older-A grant, got {other:?}"),
    }
    assert!(
        s.user_authorized_new_op.is_some(),
        "mismatched consume must restore grant"
    );

    let MutatingGateOutcome::Proceed {
        operation_id: op_new,
    } = evaluate_mutating_gate(&mut s, "run_now", &args_a, &fp_a, None, call_site_turn)
    else {
        panic!("specified older A must Proceed");
    };
    assert_ne!(op_new, op_a);
    assert_ne!(op_new, op_b);
    assert!(s.user_authorized_new_op.is_none());
}

#[test]
fn gpt_auth_source_old_stream_cannot_consume_new_turn_grant() {
    let mut s = TaskState::default();
    s.note_user_turn();
    let old_stream_turn = s.turn_count;
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp);

    // New user Turn confirms — grant binds confirming_turn = new turn.
    s.note_user_turn();
    let confirming_turn = s.turn_count;
    assert_ne!(old_stream_turn, confirming_turn);
    assert_eq!(
        s.apply_directive(TaskDirective::AuthorizeNewOperation {
            prior_operation_id: Some(op.clone()),
            write_fingerprint: Some(fp.clone()),
        }),
        ApplyOutcome::Applied
    );
    assert_eq!(
        s.user_authorized_new_op.as_ref().unwrap().confirming_turn,
        confirming_turn
    );

    // Old stream still holds call_site_turn from before confirm.
    assert!(
        !s.take_user_authorized_new_op(&op, &fp, old_stream_turn),
        "old stream Turn must not consume grant from a later confirm"
    );
    assert!(
        s.user_authorized_new_op.is_some(),
        "stale call-site must restore grant"
    );

    let args = flagged_args(serde_json::json!({"agent_id": "A"}));
    match evaluate_mutating_gate(&mut s, "run_now", &args, &fp, None, old_stream_turn) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("old stream gate must Block, got {other:?}"),
    }
    assert!(s.user_authorized_new_op.is_some());

    // Matching call-site Turn consumes.
    let MutatingGateOutcome::Proceed { .. } =
        evaluate_mutating_gate(&mut s, "run_now", &args, &fp, None, confirming_turn)
    else {
        panic!("confirming Turn call-site must Proceed");
    };
    assert!(s.user_authorized_new_op.is_none());
}

// ── GPT confirm lifecycle (a76f348f P1 residuals) ───────────────────

#[test]
fn gpt_confirm_lifecycle_spaced_fingerprint_shell_device_control() {
    // Fingerprints with spaces must survive end-to-end via JSON fields.
    let mut s = TaskState::default();
    let cmd = r#"neomind device control --device "Front Door Cam" --action reboot"#;
    let fp = write_fingerprint("shell", cmd);
    assert!(fp.contains(' '), "fixture must include spaces: {fp}");
    let op = unknown_op_with_fp(&mut s, "shell", &format!(r#"{{"command":"{cmd}"}}"#), &fp);
    let args = flagged_args(serde_json::json!({ "command": cmd }));
    let call_site = s.note_user_turn();
    let MutatingGateOutcome::Block { confirm, message } =
        evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, call_site)
    else {
        panic!("Unknown must Block with confirm");
    };
    let confirm = confirm.expect("confirm issued");
    assert_eq!(confirm.write_fingerprint, fp);
    assert_eq!(confirm.target.as_deref(), Some("Front Door Cam"));
    assert!(
        !message.contains("write_fingerprint="),
        "model prose must not embed fingerprint KV for text parse"
    );
    // Submit request id → grant with full spaced fingerprint.
    let submit = AuthorizeNewOpSubmit {
        request_id: confirm.request_id.clone(),
        prior_operation_id: confirm.prior_operation_id.clone(),
        write_fingerprint: confirm.write_fingerprint.clone(),
    };
    s.note_user_turn();
    let (bound_op, bound_fp) = s.submit_confirm_request(&submit, None).expect("consume");
    assert_eq!(bound_op, op);
    assert_eq!(bound_fp, fp);
    s.grant_user_authorized_new_op(Some(&bound_op), Some(&bound_fp))
        .expect("grant");
    assert_eq!(
        s.user_authorized_new_op.as_ref().unwrap().write_fingerprint,
        fp
    );
}

#[test]
fn gpt_confirm_lifecycle_duplicate_requests_same_op_reuse_id() {
    let mut s = TaskState::default();
    let fp = write_fingerprint(
        "shell",
        "neomind device control --device EK410 --action reboot",
    );
    let op = unknown_op_with_fp(&mut s, "shell", r#"{"command":"x"}"#, &fp);
    let a = s.issue_or_reuse_confirm_request(&op, &fp, "shell", Some("EK410".into()));
    let _ = s.drain_confirm_lifecycle_notices();
    // Shrink remaining TTL without expiring, then reuse — must refresh.
    let shrunk = a.valid_until_ms.saturating_sub(600_000);
    if let Some(c) = s.pending_confirm_requests.first_mut() {
        c.valid_until_ms = shrunk;
    }
    let b = s.issue_or_reuse_confirm_request(&op, &fp, "shell", Some("EK410".into()));
    assert_eq!(
        a.request_id, b.request_id,
        "same Unknown op must reuse request id"
    );
    assert!(
        b.valid_until_ms > shrunk,
        "reuse must refresh valid_until_ms past shrunk ({shrunk}), got {}",
        b.valid_until_ms
    );
    assert_eq!(s.pending_confirm_requests.len(), 1);
}

#[test]
fn gpt_confirm_lifecycle_consumed_replay_rejected() {
    let mut s = TaskState::default();
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp);
    let submit = confirm_submit_for(&mut s, &op, &fp, "run_now", None);
    s.note_user_turn();
    s.submit_confirm_request(&submit, None)
        .expect("first consume");
    let err = s
        .submit_confirm_request(&submit, None)
        .expect_err("replay must fail");
    assert_eq!(err, "confirm_request_not_found");
    assert!(s.pending_confirm(&submit.request_id).is_none());
}

#[test]
fn gpt_confirm_lifecycle_expired_click_rejected() {
    let mut s = TaskState::default();
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut s, "run_now", r#"{"agent_id":"A"}"#, &fp);
    let mut req = s.issue_or_reuse_confirm_request(&op, &fp, "run_now", None);
    let _ = s.drain_confirm_lifecycle_notices();
    // Force expiry.
    req.valid_until_ms = 1;
    s.pending_confirm_requests.clear();
    s.pending_confirm_requests.push(req.clone());
    let submit = AuthorizeNewOpSubmit {
        request_id: req.request_id.clone(),
        prior_operation_id: req.prior_operation_id.clone(),
        write_fingerprint: req.write_fingerprint.clone(),
    };
    let err = s
        .submit_confirm_request(&submit, Some(2))
        .expect_err("expired");
    assert_eq!(err, "confirm_request_expired");
    assert!(s.pending_confirm(&submit.request_id).is_none());
}

#[test]
fn gpt_atomic_accept_local_turn_survives_interleaved_confirm() {
    // accept_user_message returns an immutable TurnContext; a later
    // confirm accept must not replace stream A's local call_site_turn.
    let mut state = crate::agent::types::AgentInternalState::new("atomic-turn".into());
    let stream_a = state.accept_user_message(
        crate::agent::types::AgentMessage::user("start A"),
        None,
        None,
    );
    assert_eq!(stream_a.call_site_turn, 1);

    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut state.task_state, "run_now", r#"{"agent_id":"A"}"#, &fp);
    let submit = confirm_submit_for(&mut state.task_state, &op, &fp, "run_now", None);

    let stream_b = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑"),
        Some(submit),
        None,
    );
    assert_eq!(stream_b.call_site_turn, 2);
    assert_ne!(stream_a.call_site_turn, stream_b.call_site_turn);
    assert_eq!(
        state
            .task_state
            .user_authorized_new_op
            .as_ref()
            .unwrap()
            .confirming_turn,
        stream_b.call_site_turn
    );

    // Delayed "first poll" of stream A still holds its local Turn 1.
    assert!(
        !state
            .task_state
            .take_user_authorized_new_op(&op, &fp, stream_a.call_site_turn),
        "local Turn A must not consume confirm Turn B's grant"
    );
    assert!(state.task_state.user_authorized_new_op.is_some());

    let args = flagged_args(serde_json::json!({"agent_id": "A"}));
    match evaluate_mutating_gate(
        &mut state.task_state,
        "run_now",
        &args,
        &fp,
        None,
        stream_a.call_site_turn,
    ) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("stream A delayed poll must Block, got {other:?}"),
    }

    let MutatingGateOutcome::Proceed { .. } = evaluate_mutating_gate(
        &mut state.task_state,
        "run_now",
        &args,
        &fp,
        None,
        stream_b.call_site_turn,
    ) else {
        panic!("confirm Turn B call-site must Proceed");
    };
    assert!(state.task_state.user_authorized_new_op.is_none());
}

#[test]
fn gpt_atomic_accept_auth_travels_with_message_not_shared_hop() {
    // Authorization is an accept argument — interleaved accepts cannot
    // steal each other's target (no pending_authorize_new_op hop).
    let mut state = crate::agent::types::AgentInternalState::new("atomic-auth".into());
    let fp_a = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let fp_b = write_fingerprint("run_now", r#"{"agent_id":"B"}"#);
    let op_a = unknown_op_with_fp(
        &mut state.task_state,
        "run_now",
        r#"{"agent_id":"A"}"#,
        &fp_a,
    );
    let op_b = unknown_op_with_fp(
        &mut state.task_state,
        "run_now",
        r#"{"agent_id":"B"}"#,
        &fp_b,
    );
    assert_eq!(state.task_state.current_operation_id, op_b);

    // Bare phrase alone is ambiguous with two Unknowns.
    let _ = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑"),
        None,
        None,
    );
    assert!(
        state.task_state.user_authorized_new_op.is_none(),
        "bare phrase with two Unknowns must not grant"
    );

    // Interleaved: accept B with auth for A — grant binds A on B's Turn.
    // A concurrent plain accept must not consume a shared pending hop
    // (there is none): auth only applies when passed to accept.
    let submit_a = confirm_submit_for(&mut state.task_state, &op_a, &fp_a, "run_now", None);
    let confirm = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑"),
        Some(submit_a),
        None,
    );
    let grant = state
        .task_state
        .user_authorized_new_op
        .clone()
        .expect("auth arg must grant specified op");
    assert_eq!(grant.prior_operation_id, op_a);
    assert_eq!(grant.write_fingerprint, fp_a);
    assert_ne!(grant.prior_operation_id, op_b);
    assert_eq!(grant.confirming_turn, confirm.call_site_turn);

    // Another accept without auth does not steal — grant already applied
    // to confirm's Turn; a later plain accept expires it (confirming_turn
    // binding) rather than redirecting it.
    let interloper = state.accept_user_message(
        crate::agent::types::AgentMessage::user("顺便问一下天气"),
        None,
        None,
    );
    assert!(
        state.task_state.user_authorized_new_op.is_none(),
        "later Turn without auth must expire prior grant, not steal it"
    );
    assert_ne!(interloper.call_site_turn, confirm.call_site_turn);

    // Re-accept with auth for A after interloper.
    let submit_a2 = confirm_submit_for(&mut state.task_state, &op_a, &fp_a, "run_now", None);
    let confirm2 = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑"),
        Some(submit_a2),
        None,
    );
    let args_a = flagged_args(serde_json::json!({"agent_id": "A"}));
    let args_b = flagged_args(serde_json::json!({"agent_id": "B"}));
    match evaluate_mutating_gate(
        &mut state.task_state,
        "run_now",
        &args_b,
        &fp_b,
        None,
        confirm2.call_site_turn,
    ) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("newer B must not consume A's grant, got {other:?}"),
    }
    let MutatingGateOutcome::Proceed { .. } = evaluate_mutating_gate(
        &mut state.task_state,
        "run_now",
        &args_a,
        &fp_a,
        None,
        confirm2.call_site_turn,
    ) else {
        panic!("auth traveling with confirm accept must Proceed for A");
    };
    assert!(state.task_state.user_authorized_new_op.is_none());
}

#[test]
fn gpt_atomic_accept_interleaved_confirm_and_save_keep_own_auth() {
    // Two confirm accepts for different Unknowns: each TurnContext keeps
    // its own call_site; only the matching Turn consumes its grant.
    let mut state = crate::agent::types::AgentInternalState::new("interleaved".into());
    let fp_a = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let fp_b = write_fingerprint("run_now", r#"{"agent_id":"B"}"#);
    let op_a = unknown_op_with_fp(
        &mut state.task_state,
        "run_now",
        r#"{"agent_id":"A"}"#,
        &fp_a,
    );
    let _op_b = unknown_op_with_fp(
        &mut state.task_state,
        "run_now",
        r#"{"agent_id":"B"}"#,
        &fp_b,
    );

    let submit_a = confirm_submit_for(&mut state.task_state, &op_a, &fp_a, "run_now", None);
    let turn_a = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑 A"),
        Some(submit_a),
        None,
    );
    // Note: second accept expires turn_a's grant (confirming_turn binding).
    // Simulate the race the shared hop had: auth for B arrives as its own
    // accept argument — never overwriting a pending slot turn_a relied on.
    let submit_b = confirm_submit_for(&mut state.task_state, &_op_b, &fp_b, "run_now", None);
    let turn_b = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑 B"),
        Some(submit_b),
        None,
    );
    assert_ne!(turn_a.call_site_turn, turn_b.call_site_turn);

    // Grant is for B (latest accept). Turn A cannot take it.
    assert!(
        !state
            .task_state
            .take_user_authorized_new_op(&op_a, &fp_a, turn_a.call_site_turn),
        "Turn A must not consume Turn B's grant"
    );
    // Restore path left grant in place when call-site mismatched for A;
    // but grant is for B — take with A's op fails without consuming.
    // Matching Turn B + op B proceeds.
    let args_b = flagged_args(serde_json::json!({"agent_id": "B"}));
    let MutatingGateOutcome::Proceed { .. } = evaluate_mutating_gate(
        &mut state.task_state,
        "run_now",
        &args_b,
        &fp_b,
        None,
        turn_b.call_site_turn,
    ) else {
        panic!("Turn B with auth-for-B must Proceed");
    };
}

// ── GPT phrase must consume confirm request (7d1ad679 P1 residual) ──

#[test]
fn gpt_phrase_confirm_expired_does_not_reauthorize() {
    let mut state = crate::agent::types::AgentInternalState::new("phrase-expired".into());
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut state.task_state, "run_now", r#"{"agent_id":"A"}"#, &fp);
    let mut req = state
        .task_state
        .issue_or_reuse_confirm_request(&op, &fp, "run_now", None);
    let _ = state.task_state.drain_confirm_lifecycle_notices();
    // Force wall-clock expiry while keeping the record visible.
    req.valid_until_ms = 1;
    state.task_state.pending_confirm_requests.clear();
    state.task_state.pending_confirm_requests.push(req);

    let _ = state.accept_user_message(
        crate::agent::types::AgentMessage::user("confirm re-run"),
        None,
        None,
    );
    assert!(
        state.task_state.user_authorized_new_op.is_none(),
        "expired pending + phrase must not re-authorize"
    );
    assert!(
        state.task_state.pending_confirm_requests.is_empty(),
        "expired request must be swept on phrase attempt"
    );
}

#[test]
fn gpt_phrase_confirm_consumed_does_not_reauthorize() {
    let mut state = crate::agent::types::AgentInternalState::new("phrase-consumed".into());
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut state.task_state, "run_now", r#"{"agent_id":"A"}"#, &fp);
    let submit = confirm_submit_for(&mut state.task_state, &op, &fp, "run_now", None);
    // First accept consumes the request and grants.
    let first = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑"),
        Some(submit),
        None,
    );
    assert!(state.task_state.user_authorized_new_op.is_some());
    assert_eq!(
        state
            .task_state
            .user_authorized_new_op
            .as_ref()
            .unwrap()
            .confirming_turn,
        first.call_site_turn
    );
    // Unique Unknown still present, but request already consumed.
    // Phrase alone must refuse — no op-level Unique-Unknown fallback.
    let _ = state.accept_user_message(
        crate::agent::types::AgentMessage::user("confirm re-run"),
        None,
        None,
    );
    assert!(
        state.task_state.user_authorized_new_op.is_none(),
        "consumed request + phrase must not re-authorize"
    );
    assert!(state.task_state.pending_confirm_requests.is_empty());
}

#[test]
fn gpt_phrase_confirm_empty_structured_does_not_reauthorize() {
    let mut state = crate::agent::types::AgentInternalState::new("phrase-empty".into());
    let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
    let op = unknown_op_with_fp(&mut state.task_state, "run_now", r#"{"agent_id":"A"}"#, &fp);
    let _ = confirm_submit_for(&mut state.task_state, &op, &fp, "run_now", None);
    assert_eq!(state.task_state.pending_confirm_requests.len(), 1);

    // Incomplete structured fields + phrase → refuse (no phrase fallback).
    let _ = state.accept_user_message(
        crate::agent::types::AgentMessage::user("确认重跑"),
        Some(AuthorizeNewOpSubmit {
            request_id: String::new(),
            prior_operation_id: String::new(),
            write_fingerprint: String::new(),
        }),
        None,
    );
    assert!(
        state.task_state.user_authorized_new_op.is_none(),
        "empty structured + phrase must not re-authorize"
    );
    assert_eq!(
        state.task_state.pending_confirm_requests.len(),
        1,
        "incomplete submit must not consume the pending request"
    );
}

// ── GPT op-ledger restore (1b35bed1 P1) ─────────────────────────────

#[test]
fn restore_drops_stale_cached_op_details_ref() {
    let mut live = TaskState::default();
    let fp = "shell|neomind device command send --id cam-details";
    let op = live.begin_new_operation_for_owner(
        "shell",
        Some("cam-details".into()),
        r#"{"command":"neomind device command send --id cam-details"}"#,
        Some(fp.into()),
        Some("owner-d"),
    );
    live.mark_operation_running(&op);
    live.complete_operation_succeeded(
        &op,
        StructuredResult::with_body(
            true,
            "sent",
            "x".repeat(DETAILS_REF_BODY_THRESHOLD + 8),
            Some(format!("$cached:op:{op}")),
        ),
        ["broker accepted".into()],
    );
    assert_eq!(
        live.operation(&op)
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .details_ref
            .as_deref(),
        Some(format!("$cached:op:{op}")).as_deref()
    );

    let snap = live.snapshot_op_ledger();
    let mut cold = TaskState::default();
    cold.restore_op_ledger(snap);
    let restored = cold.operation(&op).unwrap().result.as_ref().unwrap();
    assert!(
        restored.details_ref.is_none(),
        "stale $cached:op must not survive restore"
    );
    assert!(
        restored
            .summary
            .contains("details unavailable after restore"),
        "summary must mark details unavailable, got: {}",
        restored.summary
    );
    assert!(
        cold.operation(&op)
            .unwrap()
            .evidence
            .iter()
            .any(|e| e.contains("details unavailable after restore")),
        "evidence must record cache loss"
    );
}

#[test]
fn op_ledger_success_then_restart_blocks_auto_replay() {
    let mut live = TaskState::default();
    let fp = "shell|neomind device command send --id cam-1";
    let op = live.begin_new_operation_for_owner(
        "shell",
        Some("cam-1".into()),
        r#"{"command":"neomind device command send --id cam-1"}"#,
        Some(fp.into()),
        Some("owner-a"),
    );
    live.mark_operation_running(&op);
    live.complete_operation_succeeded(
        &op,
        StructuredResult::with_body(true, "sent", "ok", None),
        ["broker accepted".into()],
    );
    assert!(!live.may_execute_write(fp));
    assert!(matches!(
        live.dispatch_mutating_write(fp),
        WriteDispatch::PreferKnown { .. }
    ));

    // Simulate process restart: snapshot → fresh TaskState restore.
    let snap = live.snapshot_op_ledger();
    assert!(
        snap.operations.iter().all(|o| o.owner_id.is_none()),
        "leases must not be persisted"
    );
    // Stale grant / confirm must not survive restore.
    let mut cold = TaskState {
        user_authorized_new_op: Some(NewOpAuthorization {
            prior_operation_id: "stale".into(),
            write_fingerprint: fp.into(),
            confirming_turn: 99,
        }),
        pending_confirm_requests: vec![ConfirmRequest {
            request_id: "req-stale".into(),
            prior_operation_id: "stale".into(),
            write_fingerprint: fp.into(),
            tool_name: "shell".into(),
            target: None,
            valid_until_ms: u64::MAX,
        }],
        ..Default::default()
    };
    cold.restore_op_ledger(snap);

    assert!(cold.user_authorized_new_op.is_none(), "auth not restored");
    assert!(
        cold.pending_confirm_requests.is_empty(),
        "confirms not restored"
    );
    assert!(!cold.may_execute_write(fp), "success must still block");
    assert!(
        matches!(
            cold.dispatch_mutating_write(fp),
            WriteDispatch::PreferKnown { .. }
        ),
        "restored Succeeded → PreferKnown, no auto re-side-effect"
    );
    assert_eq!(
        cold.operation(&op).unwrap().status,
        OperationStatus::Succeeded
    );
}

#[test]
fn op_ledger_interrupted_then_restart_is_unknown_no_auto_replay() {
    let mut live = TaskState::default();
    let fp = "shell|neomind device command send --id cam-2";
    let op = live.begin_new_operation_for_owner(
        "shell",
        Some("cam-2".into()),
        r#"{"command":"neomind device command send --id cam-2"}"#,
        Some(fp.into()),
        Some("owner-b"),
    );
    live.mark_operation_running(&op);
    assert_eq!(
        live.operation(&op).unwrap().status,
        OperationStatus::Running
    );

    // Crash / restart while Running — snapshot sanitizes to Unknown.
    let snap = live.snapshot_op_ledger();
    assert_eq!(
        snap.operations.last().unwrap().status,
        OperationStatus::Unknown,
        "Running must become Unknown in the persisted ledger"
    );
    assert!(snap.operations.last().unwrap().owner_id.is_none());

    let mut cold = TaskState::default();
    cold.restore_op_ledger(snap);

    assert!(!cold.may_execute_write(fp));
    assert!(
        matches!(
            cold.dispatch_mutating_write(fp),
            WriteDispatch::InquireStatus { .. }
        ),
        "restored Unknown must inquire — never auto re-side-effect"
    );
    assert_eq!(
        cold.operation(&op).unwrap().status,
        OperationStatus::Unknown
    );
    assert!(cold.operation(&op).unwrap().owner_id.is_none());
    assert!(cold.user_authorized_new_op.is_none());
}

#[test]
fn op_ledger_restore_cancels_prepared_and_strips_leases() {
    let mut live = TaskState::default();
    let prepared = live.begin_new_operation_for_owner(
        "shell",
        None,
        r#"{"command":"echo ready"}"#,
        Some("shell|echo ready".into()),
        Some("owner-c"),
    );
    assert_eq!(
        live.operation(&prepared).unwrap().status,
        OperationStatus::Prepared
    );

    let mut cold = TaskState::default();
    cold.restore_op_ledger(live.snapshot_op_ledger());
    assert_eq!(
        cold.operation(&prepared).unwrap().status,
        OperationStatus::Cancelled,
        "orphaned Prepared must not stay executable after restart"
    );
    assert!(cold.operation(&prepared).unwrap().owner_id.is_none());
    assert!(
        !cold.may_execute_write("shell|echo ready"),
        "cancelled Prepared must not auto-execute"
    );
}

// ── GPT durable write intent (f4b0b193 P1) ──────────────────────────

#[derive(Default)]
struct MemOpLedgerCommit {
    bytes: std::sync::Mutex<Option<Vec<u8>>>,
    fail: std::sync::atomic::AtomicBool,
    commits: std::sync::atomic::AtomicUsize,
}

impl OpLedgerCommit for MemOpLedgerCommit {
    fn commit(&self, ledger_json: &[u8]) -> Result<(), String> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("simulated durable commit failure".into());
        }
        *self.bytes.lock().unwrap() = Some(ledger_json.to_vec());
        self.commits
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn durable_write_intent_crash_window_restores_unknown_no_auto_replay() {
    let sink = std::sync::Arc::new(MemOpLedgerCommit::default());
    let mut state = crate::agent::types::AgentInternalState::new("cw-intent".into());
    state.set_op_ledger_commit(Some(sink.clone()));

    let args = serde_json::json!({"command":"neomind device command send --id cam-cw"});
    let fp = crate::agent::streaming::mutating_write_fingerprint("shell", &args)
        .expect("shell fingerprint");
    let MutatingGateOutcome::Proceed { operation_id } =
        state.evaluate_mutating_gate_durable("shell", &args, &fp, Some("owner-cw"), 1)
    else {
        panic!("intent path must Proceed after durable commit");
    };
    assert_eq!(
        state.task_state.operation(&operation_id).unwrap().status,
        OperationStatus::Running,
        "memory keeps Running lease for the live executor"
    );
    assert!(
        sink.commits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "write intent must be committed before the side-effect tool"
    );

    // Crash window: process dies before the tool body runs / terminal save.
    let bytes = sink
        .bytes
        .lock()
        .unwrap()
        .clone()
        .expect("intent snapshot on disk");
    let snap: PersistedOpLedger =
        serde_json::from_slice(&bytes).expect("intent snapshot deserializes");
    assert_eq!(
        snap.operations.last().unwrap().status,
        OperationStatus::Unknown,
        "persisted intent sanitizes Running → Unknown"
    );

    let mut cold = crate::agent::types::AgentInternalState::new("cw-intent".into());
    cold.restore_op_ledger(snap);
    assert!(
        matches!(
            cold.task_state.dispatch_mutating_write(&fp),
            WriteDispatch::InquireStatus { .. }
        ),
        "crash-window restore must inquire — never auto re-side-effect"
    );
    assert!(!cold.task_state.may_execute_write(&fp));
}

#[test]
fn durable_write_intent_commit_failure_fail_closed_no_proceed() {
    let sink = std::sync::Arc::new(MemOpLedgerCommit::default());
    sink.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut state = crate::agent::types::AgentInternalState::new("cw-fail".into());
    state.set_op_ledger_commit(Some(sink));

    let args = serde_json::json!({"command":"neomind device command send --id cam-fail"});
    let fp = crate::agent::streaming::mutating_write_fingerprint("shell", &args)
        .expect("shell fingerprint");
    match state.evaluate_mutating_gate_durable("shell", &args, &fp, Some("owner-f"), 1) {
        MutatingGateOutcome::Block { message, confirm } => {
            assert!(
                message.contains("durable write-intent commit failed"),
                "fail-closed message, got: {message}"
            );
            assert!(confirm.is_none());
        }
        other => panic!("commit failure must Block, got {other:?}"),
    }
    assert_eq!(state.task_state.operations.len(), 1);
    assert_eq!(
        state.task_state.operations[0].status,
        OperationStatus::Failed,
        "lease released as Failed — tool must not run"
    );
    assert!(
        !matches!(
            state.task_state.dispatch_mutating_write(&fp),
            WriteDispatch::Execute { .. } | WriteDispatch::InProgress { .. }
        ),
        "failed intent must not leave an executable / Running lease"
    );
}

#[test]
fn durable_terminal_after_success_survives_restart() {
    let sink = std::sync::Arc::new(MemOpLedgerCommit::default());
    let mut state = crate::agent::types::AgentInternalState::new("cw-term".into());
    state.set_op_ledger_commit(Some(sink.clone()));

    let args = serde_json::json!({"command":"neomind device command send --id cam-ok"});
    let fp = crate::agent::streaming::mutating_write_fingerprint("shell", &args)
        .expect("shell fingerprint");
    let MutatingGateOutcome::Proceed { operation_id } =
        state.evaluate_mutating_gate_durable("shell", &args, &fp, Some("owner-t"), 1)
    else {
        panic!("Proceed");
    };
    state.task_state.complete_operation_succeeded(
        &operation_id,
        StructuredResult::with_body(true, "sent", "ok", None),
        ["broker accepted".into()],
    );
    state.persist_op_ledger_terminal_best_effort();
    assert!(
        sink.commits.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "intent + terminal commits"
    );

    let bytes = sink.bytes.lock().unwrap().clone().unwrap();
    let snap: PersistedOpLedger = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        snap.operations.last().unwrap().status,
        OperationStatus::Succeeded
    );

    let mut cold = crate::agent::types::AgentInternalState::new("cw-term".into());
    cold.restore_op_ledger(snap);
    assert!(matches!(
        cold.task_state.dispatch_mutating_write(&fp),
        WriteDispatch::PreferKnown { .. }
    ));
}

#[test]
fn deserialize_fail_marks_untrusted_not_silent_empty_ledger() {
    let mut state = crate::agent::types::AgentInternalState::new("cw-bad".into());
    // Simulate SessionManager restore path after corrupt bytes.
    state.mark_op_ledger_untrusted();
    assert!(state.task_state.operations.is_empty());

    let args = serde_json::json!({"command":"neomind device command send --id cam-bad"});
    let fp = crate::agent::streaming::mutating_write_fingerprint("shell", &args)
        .expect("shell fingerprint");
    match state.evaluate_mutating_gate_durable("shell", &args, &fp, None, 1) {
        MutatingGateOutcome::Block { message, .. } => {
            assert!(
                message.contains("op ledger restore failed"),
                "untrusted must fail closed, got: {message}"
            );
        }
        other => panic!("untrusted empty ledger must not Proceed, got {other:?}"),
    }
    assert!(
        state.task_state.operations.is_empty(),
        "untrusted path must not begin a new Operation"
    );
}

#[test]
fn untrusted_commit_refuses_and_does_not_touch_sink() {
    let sink = std::sync::Arc::new(MemOpLedgerCommit::default());
    let mut state = crate::agent::types::AgentInternalState::new("cw-skip".into());
    state.set_op_ledger_commit(Some(sink.clone()));
    state.mark_op_ledger_untrusted();
    let err = state
        .commit_op_ledger_now()
        .expect_err("untrusted must refuse durable persist");
    assert!(err.contains("untrusted"), "got: {err}");
    assert_eq!(
        sink.commits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "empty untrusted memory must not overwrite the sink"
    );
}

/// Version-aware sink mirroring SessionStore::save_op_ledger reject rules.
struct VersionedMemOpLedgerCommit {
    bytes: std::sync::Mutex<Option<Vec<u8>>>,
    commits: std::sync::atomic::AtomicUsize,
    rejects: std::sync::atomic::AtomicUsize,
}

impl Default for VersionedMemOpLedgerCommit {
    fn default() -> Self {
        Self {
            bytes: std::sync::Mutex::new(None),
            commits: std::sync::atomic::AtomicUsize::new(0),
            rejects: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl OpLedgerCommit for VersionedMemOpLedgerCommit {
    fn commit(&self, ledger_json: &[u8]) -> Result<(), String> {
        #[derive(serde::Deserialize)]
        struct Peek {
            #[serde(default)]
            version: u64,
        }
        let incoming: Peek =
            serde_json::from_slice(ledger_json).map_err(|e| format!("unreadable: {e}"))?;
        let mut slot = self.bytes.lock().unwrap();
        if let Some(existing) = slot.as_ref() {
            let existing_v: Peek =
                serde_json::from_slice(existing).map_err(|e| format!("unreadable on-disk: {e}"))?;
            if incoming.version <= existing_v.version {
                self.rejects
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Err(format!(
                    "stale op ledger write rejected (incoming version {} <= on-disk {})",
                    incoming.version, existing_v.version
                ));
            }
        }
        *slot = Some(ledger_json.to_vec());
        self.commits
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn interleaved_stale_snapshot_cannot_clobber_newer_intent_version() {
    // persist_history snapshot-then-write racing mid-turn write-intent:
    // older version must not replace newer intent bytes.
    let sink = std::sync::Arc::new(VersionedMemOpLedgerCommit::default());
    let mut state = crate::agent::types::AgentInternalState::new("cw-race".into());
    state.set_op_ledger_commit(Some(sink.clone()));

    let args = serde_json::json!({"command":"neomind device command send --id cam-race"});
    let fp = crate::agent::streaming::mutating_write_fingerprint("shell", &args)
        .expect("shell fingerprint");
    let MutatingGateOutcome::Proceed { .. } =
        state.evaluate_mutating_gate_durable("shell", &args, &fp, Some("owner-race"), 1)
    else {
        panic!("intent commit must Proceed");
    };
    assert_eq!(state.op_ledger_version, 1);
    let intent_bytes = sink.bytes.lock().unwrap().clone().expect("intent on sink");
    let intent: PersistedOpLedger = serde_json::from_slice(&intent_bytes).unwrap();
    assert_eq!(intent.version, 1);
    assert_eq!(
        intent.operations.last().unwrap().status,
        OperationStatus::Unknown
    );

    // Stale empty snapshot taken before the intent (version 0), written
    // out-of-band like the old persist_history path.
    let stale = PersistedOpLedger {
        version: 0,
        ..PersistedOpLedger::default()
    };
    let stale_bytes = serde_json::to_vec(&stale).unwrap();
    let err = sink
        .commit(&stale_bytes)
        .expect_err("stale snapshot must be rejected");
    assert!(err.contains("stale"), "got: {err}");
    assert_eq!(sink.rejects.load(std::sync::atomic::Ordering::SeqCst), 1);

    let kept: PersistedOpLedger =
        serde_json::from_slice(sink.bytes.lock().unwrap().as_ref().unwrap()).unwrap();
    assert_eq!(kept.version, 1);
    assert_eq!(kept.operations.len(), 1);
    assert_eq!(
        kept.operations[0].status,
        OperationStatus::Unknown,
        "newer write intent must survive interleaved stale persist"
    );
}

#[test]
fn pre_submission_rejections_do_not_lock_prefer_known() {
    use crate::agent::types::LargeDataCache;
    use crate::toolkit::error::ToolError;
    use crate::toolkit::tool::ToolOutput;

    let args = serde_json::json!({
        "command": "neomind dashboard update-component dash-1 --component-id c1",
        "params": {"position": {"w": 2, "h": 2}}
    });
    let fp = write_fingerprint("shell", &serde_json::to_string(&args).unwrap());

    let cases: Vec<(&str, Result<ToolOutput, ToolError>)> = vec![
        (
            "clap exit 2",
            Ok(ToolOutput::success(serde_json::json!({
                "exit_code": 2,
                "stdout": "",
                "stderr": "error: unexpected argument '--width' found"
            }))),
        ),
        (
            "invalid arguments",
            Err(ToolError::InvalidArguments(
                "shell params for `--components` must be a JSON array".into(),
            )),
        ),
        (
            "api 400 preflight NOT sent",
            Ok(ToolOutput::success(serde_json::json!({
                "exit_code": 1,
                "stdout": "",
                "stderr": "API error (400 Bad Request): Failed to send command: Command 'render_text' was NOT sent: missing required top-level params: text."
            }))),
        ),
        (
            "api 422 validation",
            Ok(ToolOutput::success(serde_json::json!({
                "exit_code": 1,
                "stdout": "",
                "stderr": "API error (422 Unprocessable Entity): Rule error: missing field condition"
            }))),
        ),
        (
            "api 404 missing prerequisite",
            Ok(ToolOutput::success(serde_json::json!({
                "exit_code": 1,
                "stdout": "",
                "stderr": "API error (404 Not Found): Failed to add device: Not found: Device type template 'temp_sensor' not found"
            }))),
        ),
        (
            "http_connect refused",
            Ok(ToolOutput::success(serde_json::json!({
                "exit_code": 1,
                "stdout": "",
                "stderr": "transport error (localhost API): http_connect: connection refused. Stage=transport — connection failed before submit; extension business body was not reached (not submitted)."
            }))),
        ),
    ];

    for (label, outcome) in cases {
        let mut s = TaskState::default();
        let mut cache = LargeDataCache::default();
        let MutatingGateOutcome::Proceed { operation_id } =
            evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1)
        else {
            panic!("{label}: initial attempt must Proceed");
        };
        finalize_operation_from_tool_result(&mut s, &mut cache, &operation_id, "shell", &outcome);
        assert_eq!(
            s.operation(&operation_id).unwrap().status,
            OperationStatus::Rejected,
            "{label} must finalize as Rejected, not Failed"
        );
        assert!(
            s.write_ledger.is_empty(),
            "{label} must not record a write fact"
        );
        assert!(s.may_execute_write(&fp), "{label} must allow direct retry");

        // Immediate retry WITHOUT `_new_operation: true` must Proceed (no PreferKnown lock).
        match evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1) {
            MutatingGateOutcome::Proceed {
                operation_id: retry_op,
            } => assert_ne!(retry_op, operation_id, "{label} retry must open a fresh op"),
            other => {
                panic!("{label}: retry without _new_operation must Proceed, got {other:?}")
            }
        }
    }
}

#[test]
fn real_backend_failures_succeeded_and_unknown_still_protected() {
    use crate::agent::types::LargeDataCache;
    use crate::toolkit::tool::ToolOutput;

    let args = serde_json::json!({
        "command": "neomind device control EK410 render_text",
        "params": {"text": "hello"}
    });
    let fp = write_fingerprint("shell", &serde_json::to_string(&args).unwrap());

    // 1) Real runtime backend failure (e.g. adapter send error / 500) stays Failed → PreferKnown.
    {
        let mut s = TaskState::default();
        let mut cache = LargeDataCache::default();
        let MutatingGateOutcome::Proceed { operation_id } =
            evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1)
        else {
            panic!("must Proceed");
        };
        let runtime_err = Ok(ToolOutput::success(serde_json::json!({
            "exit_code": 1,
            "stdout": "",
            "stderr": "API error (400 Bad Request): Failed to send command: no adapter connected"
        })));
        finalize_operation_from_tool_result(
            &mut s,
            &mut cache,
            &operation_id,
            "shell",
            &runtime_err,
        );
        assert_eq!(
            s.operation(&operation_id).unwrap().status,
            OperationStatus::Failed
        );
        assert!(
            matches!(
                evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1),
                MutatingGateOutcome::ResumeKnown { .. }
            ),
            "real backend failure must still PreferKnown"
        );
    }

    // 2) Succeeded stays PreferKnown.
    {
        let mut s = TaskState::default();
        let mut cache = LargeDataCache::default();
        let MutatingGateOutcome::Proceed { operation_id } =
            evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1)
        else {
            panic!("must Proceed");
        };
        let ok_out = Ok(ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "{\"success\":true}",
            "stderr": ""
        })));
        finalize_operation_from_tool_result(&mut s, &mut cache, &operation_id, "shell", &ok_out);
        assert_eq!(
            s.operation(&operation_id).unwrap().status,
            OperationStatus::Succeeded
        );
        assert!(
            matches!(
                evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1),
                MutatingGateOutcome::ResumeKnown { .. }
            ),
            "succeeded op must still PreferKnown"
        );
    }

    // 3) Timeout / Unknown stays InquireStatus (even if a later Rejected op exists).
    {
        let mut s = TaskState::default();
        let mut cache = LargeDataCache::default();
        let MutatingGateOutcome::Proceed { operation_id } =
            evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1)
        else {
            panic!("must Proceed");
        };
        let timeout_out = Ok(ToolOutput::success(serde_json::json!({
            "exit_code": 1,
            "timed_out": false,
            "stdout": "",
            "stderr": "http_timeout: request timed out"
        })));
        finalize_operation_from_tool_result(
            &mut s,
            &mut cache,
            &operation_id,
            "shell",
            &timeout_out,
        );
        assert_eq!(
            s.operation(&operation_id).unwrap().status,
            OperationStatus::Unknown
        );
        assert!(
            matches!(
                evaluate_mutating_gate(&mut s, "shell", &args, &fp, None, 1),
                MutatingGateOutcome::Block {
                    confirm: Some(_),
                    ..
                }
            ),
            "timeout must still require Unknown confirm"
        );
    }
}

/// P2-2: `neomind operation get <op_id>` confirming a terminal outcome
/// (`succeeded` or `failed`) reconciles a previously `Unknown` operation in
/// `TaskState`, records the write fact on success, clears stale pending
/// confirms, and keeps `tools_needing_new_operation_protocol()` accurate.
#[test]
fn operation_get_reconciles_unknown_operation_to_succeeded_and_failed() {
    let mut s = TaskState {
        turn_count: 1,
        ..Default::default()
    };
    let args_a = serde_json::json!({
        "command": "neomind device control device_a render_text",
        "params": {"text": "sunny"}
    });
    let fp_a =
        crate::agent::streaming::mutating_write_fingerprint("shell", &args_a).expect("fingerprint");
    let MutatingGateOutcome::Proceed {
        operation_id: op_ok,
    } = evaluate_mutating_gate(&mut s, "shell", &args_a, &fp_a, None, 1)
    else {
        panic!("must Proceed");
    };
    s.complete_operation_unknown(
        &op_ok,
        StructuredResult::with_body(false, "http_timeout", "timed out", None),
    );
    // Gate issues a pending confirm for the Unknown op.
    let MutatingGateOutcome::Block {
        confirm: Some(_), ..
    } = evaluate_mutating_gate(&mut s, "shell", &args_a, &fp_a, None, 1)
    else {
        panic!("Unknown op must issue confirm");
    };
    assert_eq!(s.pending_confirm_requests.len(), 1);

    // `neomind operation get <op_ok>` returns confirmed `succeeded`.
    let get_args = serde_json::json!({ "command": format!("neomind operation get {op_ok}") });
    let get_data = serde_json::json!({
        "exit_code": 0,
        "stdout": serde_json::json!({
            "success": true,
            "data": {
                "operation_id": op_ok,
                "status": "succeeded",
                "result_summary": "adapter_accepted",
                "evidence": ["delivery=adapter_accepted"]
            }
        }).to_string(),
        "stderr": ""
    });
    assert!(
        s.reconcile_operation_lookup_tool_result("shell", &get_args, &get_data),
        "operation get confirming succeeded must reconcile Unknown op"
    );
    let op = s.operation(&op_ok).unwrap();
    assert_eq!(op.status, OperationStatus::Succeeded);
    assert_eq!(op.domain.as_deref(), Some("device"));
    assert_eq!(op.action.as_deref(), Some("control"));
    assert_eq!(op.target.as_deref(), Some("device_a"));
    assert!(s.pending_confirm_requests.is_empty());
    assert!(
        s.write_ledger
            .iter()
            .any(|w| w.operation_id == op_ok && w.fingerprint == fp_a)
    );
    assert!(s.tools_needing_new_operation_protocol().contains("shell"));

    // Second op: Unknown -> Failed reconciliation.
    let args_b = serde_json::json!({
        "command": "neomind device control device_b render_text",
        "params": {"text": "sunny"}
    });
    let fp_b =
        crate::agent::streaming::mutating_write_fingerprint("shell", &args_b).expect("fingerprint");
    let MutatingGateOutcome::Proceed {
        operation_id: op_fail,
    } = evaluate_mutating_gate(&mut s, "shell", &args_b, &fp_b, None, 1)
    else {
        panic!("must Proceed");
    };
    s.complete_operation_unknown(
        &op_fail,
        StructuredResult::with_body(false, "http_timeout", "timed out", None),
    );
    let get_fail_args =
        serde_json::json!({ "command": format!("neomind operation get {op_fail}") });
    let get_fail_data = serde_json::json!({
        "exit_code": 0,
        "stdout": serde_json::json!({
            "success": true,
            "data": {
                "operation_id": op_fail,
                "status": "failed",
                "error_summary": "device offline"
            }
        }).to_string(),
        "stderr": ""
    });
    assert!(s.reconcile_operation_lookup_tool_result("shell", &get_fail_args, &get_fail_data));
    assert_eq!(
        s.operation(&op_fail).unwrap().status,
        OperationStatus::Failed
    );
    assert!(!s.write_ledger.iter().any(|w| w.operation_id == op_fail));
}

/// E4: multi-target per-item receipts aggregate by `(target, operation_id)`
/// and inject a compact `SystemGoalStatus` hard-fact block whenever any
/// target fails, is unknown, or the goal is incomplete (while staying silent
/// on clean turns).
#[test]
fn multi_target_receipts_and_system_goal_status_fact_block() {
    let mut s = TaskState {
        turn_count: 3,
        ..Default::default()
    };

    // Target A succeeds with `adapter_accepted`.
    let args_a = serde_json::json!({
        "command": "neomind device control device_a render_text",
        "params": {"text": "26C"}
    });
    let fp_a = crate::agent::streaming::mutating_write_fingerprint("shell", &args_a).unwrap();
    let MutatingGateOutcome::Proceed { operation_id: op_a } =
        evaluate_mutating_gate(&mut s, "shell", &args_a, &fp_a, None, 3)
    else {
        panic!("must Proceed");
    };
    let body_a = serde_json::json!({
        "exit_code": 0,
        "stdout": serde_json::json!({
            "success": true,
            "data": {"device_id": "device_a", "command": "render_text", "delivery": "adapter_accepted"}
        }).to_string(),
        "stderr": ""
    });
    s.complete_operation_succeeded(
        &op_a,
        StructuredResult::with_body(true, "adapter_accepted", body_a.to_string(), None),
        None::<String>,
    );
    s.observe_tool_result_for_goal("shell", &args_a, &body_a, Some(&op_a));

    // Clean single-target turn with no failures returns None (zero prompt noise).
    assert!(s.build_summary_goal_status_fact_block(3, false).is_none());

    // Target B fails with `offline`.
    let args_b = serde_json::json!({
        "command": "neomind device control device_b render_text",
        "params": {"text": "26C"}
    });
    let fp_b = crate::agent::streaming::mutating_write_fingerprint("shell", &args_b).unwrap();
    let MutatingGateOutcome::Proceed { operation_id: op_b } =
        evaluate_mutating_gate(&mut s, "shell", &args_b, &fp_b, None, 3)
    else {
        panic!("must Proceed");
    };
    let body_b = serde_json::json!({
        "exit_code": 1,
        "stdout": serde_json::json!({
            "success": false,
            "error": "offline"
        }).to_string(),
        "stderr": "Error: offline"
    });
    s.complete_operation_failed(
        &op_b,
        StructuredResult::with_body(false, "offline", body_b.to_string(), None),
    );

    let line = s
        .format_per_target_receipts_line(3)
        .expect("per-target receipt line");
    assert_eq!(
        line,
        "device_a: adapter_accepted; device_b: failed(offline)"
    );

    let block = s
        .build_summary_goal_status_fact_block(3, true)
        .expect("partial failure must emit SystemGoalStatus fact block");
    assert!(block.contains("[SystemGoalStatus — Authoritative Execution Facts"));
    assert!(block.contains("- status: partial_failure"));
    assert!(block.contains("device_a: adapter_accepted; device_b: failed(offline)"));
    assert!(block.contains("NEVER claim \"all succeeded\""));
}

/// E4 (L3 Spark): preflight `Rejected` must not survive in receipts after a
/// lock-free retry reaches Succeeded/Failed for the same target — otherwise
/// summary prompts report a false `partial_failure` and confuse small models.
#[test]
fn rejected_preflight_receipts_fold_when_same_target_reaches_terminal() {
    let mut s = TaskState {
        turn_count: 1,
        ..Default::default()
    };

    // display-a: clap syntax Rejected, then lock-free retry Succeeded.
    let args_a_bad = serde_json::json!({
        "command": "neomind device control display-a display_text --param text=System Ready"
    });
    let fp_a_bad =
        crate::agent::streaming::mutating_write_fingerprint("shell", &args_a_bad).unwrap();
    let MutatingGateOutcome::Proceed {
        operation_id: op_a_rej,
    } = evaluate_mutating_gate(&mut s, "shell", &args_a_bad, &fp_a_bad, None, 1)
    else {
        panic!("must Proceed");
    };
    s.complete_operation_rejected(
        &op_a_rej,
        StructuredResult::with_body(
            false,
            "unexpected argument 'Ready'",
            serde_json::json!({
                "exit_code": 2,
                "stdout": "",
                "stderr": "error: unexpected argument 'Ready' found"
            })
            .to_string(),
            None,
        ),
    );

    let args_a_ok = serde_json::json!({
        "command": "neomind device control display-a display_text",
        "params": {"text": "System Ready", "brightness": 80}
    });
    let fp_a_ok = crate::agent::streaming::mutating_write_fingerprint("shell", &args_a_ok).unwrap();
    let MutatingGateOutcome::Proceed {
        operation_id: op_a_ok,
    } = evaluate_mutating_gate(&mut s, "shell", &args_a_ok, &fp_a_ok, None, 1)
    else {
        panic!("retry must Proceed (Rejected is lock-free)");
    };
    let body_a = serde_json::json!({
        "exit_code": 0,
        "stdout": serde_json::json!({
            "success": true,
            "data": {"device_id": "display-a", "command": "display_text", "delivery": "adapter_accepted"}
        }).to_string(),
        "stderr": ""
    });
    s.complete_operation_succeeded(
        &op_a_ok,
        StructuredResult::with_body(true, "adapter_accepted", body_a.to_string(), None),
        None::<String>,
    );
    s.observe_tool_result_for_goal("shell", &args_a_ok, &body_a, Some(&op_a_ok));

    // display-b: Rejected then real Failed (not found).
    let args_b_bad = serde_json::json!({
        "command": "neomind device control display-b display_text --param text=System Ready"
    });
    let fp_b_bad =
        crate::agent::streaming::mutating_write_fingerprint("shell", &args_b_bad).unwrap();
    let MutatingGateOutcome::Proceed {
        operation_id: op_b_rej,
    } = evaluate_mutating_gate(&mut s, "shell", &args_b_bad, &fp_b_bad, None, 1)
    else {
        panic!("must Proceed");
    };
    s.complete_operation_rejected(
        &op_b_rej,
        StructuredResult::with_body(
            false,
            "unexpected argument 'Ready'",
            serde_json::json!({
                "exit_code": 2,
                "stdout": "",
                "stderr": "error: unexpected argument 'Ready' found"
            })
            .to_string(),
            None,
        ),
    );

    let args_b_fail = serde_json::json!({
        "command": "neomind device control display-b display_text",
        "params": {"text": "System Ready", "brightness": 80}
    });
    let fp_b_fail =
        crate::agent::streaming::mutating_write_fingerprint("shell", &args_b_fail).unwrap();
    let MutatingGateOutcome::Proceed {
        operation_id: op_b_fail,
    } = evaluate_mutating_gate(&mut s, "shell", &args_b_fail, &fp_b_fail, None, 1)
    else {
        panic!("must Proceed");
    };
    let body_b = serde_json::json!({
        "exit_code": 1,
        "stdout": "",
        "stderr": "API error (400 Bad Request): Failed to send command: NotFoundStr(\"display-b\")"
    });
    s.complete_operation_failed(
        &op_b_fail,
        StructuredResult::with_body(false, "not found", body_b.to_string(), None),
    );

    let line = s
        .format_per_target_receipts_line(1)
        .expect("receipts after fold");
    assert!(
        !line.contains("rejected"),
        "superseded Rejected must be folded out: {line}"
    );
    assert!(
        line.contains("display-a: adapter_accepted"),
        "expected display-a success: {line}"
    );
    assert!(
        line.contains("display-b: failed"),
        "expected display-b failure: {line}"
    );

    let block = s
        .build_summary_goal_status_fact_block(1, true)
        .expect("true partial failure must still emit fact block");
    assert!(
        block.contains("- status: partial_failure"),
        "status must stay partial_failure for a/b split: {block}"
    );
    let receipts_line = block
        .lines()
        .find(|l| l.starts_with("- receipts:"))
        .expect("fact block must include receipts");
    assert!(
        !receipts_line.contains("rejected"),
        "receipts line must not keep folded Rejected: {receipts_line}"
    );

    // Dashboard-style fallback target (`domain:action`) Rejected must also
    // fold when a later Succeeded uses the concrete dashboard id.
    let mut dash = TaskState {
        turn_count: 2,
        ..Default::default()
    };
    let args_missing_id = serde_json::json!({
        "command": "neomind dashboard update-component --component-id widget-temp --set '{\"position\":{\"w\":2,\"h\":2}}'"
    });
    let fp_missing =
        crate::agent::streaming::mutating_write_fingerprint("shell", &args_missing_id).unwrap();
    let MutatingGateOutcome::Proceed {
        operation_id: op_miss,
    } = evaluate_mutating_gate(&mut dash, "shell", &args_missing_id, &fp_missing, None, 2)
    else {
        panic!("must Proceed");
    };
    // Force domain/action + fallback target the way clap-miss paths do.
    if let Some(op) = dash.operation_mut(&op_miss) {
        op.domain = Some("dashboard".into());
        op.action = Some("update-component".into());
        op.target = Some("dashboard:update-component".into());
    }
    dash.complete_operation_rejected(
        &op_miss,
        StructuredResult::with_body(
            false,
            "required arguments were not provided",
            serde_json::json!({
                "exit_code": 2,
                "stdout": "",
                "stderr": "error: the following required arguments were not provided:\n  <ID>"
            })
            .to_string(),
            None,
        ),
    );

    let args_ok = serde_json::json!({
        "command": "neomind dashboard update-component dash-1 --component-id widget-temp",
        "params": {"position": {"w": 2, "h": 2}}
    });
    let fp_ok = crate::agent::streaming::mutating_write_fingerprint("shell", &args_ok).unwrap();
    let MutatingGateOutcome::Proceed {
        operation_id: op_ok,
    } = evaluate_mutating_gate(&mut dash, "shell", &args_ok, &fp_ok, None, 2)
    else {
        panic!("must Proceed");
    };
    if let Some(op) = dash.operation_mut(&op_ok) {
        op.domain = Some("dashboard".into());
        op.action = Some("update-component".into());
        op.target = Some("dash-1".into());
    }
    dash.complete_operation_succeeded(
        &op_ok,
        StructuredResult::with_body(
            true,
            "updated",
            serde_json::json!({
                "exit_code": 0,
                "stdout": "{\"success\":true}",
                "stderr": ""
            })
            .to_string(),
            None,
        ),
        None::<String>,
    );

    let dash_line = dash
        .format_per_target_receipts_line(2)
        .expect("dashboard receipts");
    assert_eq!(dash_line, "dash-1: succeeded");
    assert!(
        dash.build_summary_goal_status_fact_block(2, false)
            .is_none(),
        "clean folded success must stay silent (zero prompt noise)"
    );
}

#[test]
fn new_ordinary_user_turn_exits_cancelled_so_future_writes_proceed() {
    use crate::agent::types::{AgentInternalState, AgentMessage};

    let mut state = AgentInternalState::new("s-cancel-resume".into());
    // Turn 1: user cancels bulk deletion ("取消删除").
    let cancel_turn = state.accept_user_message(AgentMessage::user("取消删除"), None, None);
    assert_eq!(state.task_state.status, TaskStatus::Cancelled);

    // During the cancel turn itself, mutating writes remain blocked.
    let update_args = serde_json::json!({
        "command": "neomind agent update agt_4ff98448 --name DailyDeviceReport"
    });
    let fp = write_fingerprint("shell", update_args["command"].as_str().unwrap());
    assert_eq!(
        state.task_state.dispatch_mutating_write(&fp),
        WriteDispatch::BlockedCancelled
    );
    match evaluate_mutating_gate(
        &mut state.task_state,
        "shell",
        &update_args,
        &fp,
        None,
        cancel_turn.call_site_turn,
    ) {
        MutatingGateOutcome::Block { .. } => {}
        other => panic!("write during cancel turn must Block, got {other:?}"),
    }

    // Immediate "继续" after cancel must stay Cancelled and remain blocked.
    let _ = state.accept_user_message(AgentMessage::user("继续"), None, None);
    assert_eq!(state.task_state.status, TaskStatus::Cancelled);
    assert_eq!(
        state.task_state.dispatch_mutating_write(&fp),
        WriteDispatch::BlockedCancelled
    );

    // A brand-new ordinary user request exits Cancelled → Idle and allows writes.
    let next_turn = state.accept_user_message(
        AgentMessage::user("帮我修复 DailyDeviceReport 的飞书推送问题"),
        None,
        None,
    );
    assert_eq!(state.task_state.status, TaskStatus::Idle);
    match evaluate_mutating_gate(
        &mut state.task_state,
        "shell",
        &update_args,
        &fp,
        None,
        next_turn.call_site_turn,
    ) {
        MutatingGateOutcome::Proceed { .. } => {}
        other => panic!("new user turn after cancel must Proceed, got {other:?}"),
    }
}

#[test]
fn nested_json_shell_command_canonicalizes_before_write_and_policy_gates() {
    let wrapped = serde_json::json!({
        "command": "{\"command\":\"neomind dashboard add-components dash-1\",\"params\":[{\"type\":\"text\"}]}"
    });
    let canon = canonicalize_tool_arguments("shell", &wrapped);
    assert_eq!(canon["command"], "neomind dashboard add-components dash-1");
    assert_eq!(canon["params"], serde_json::json!([{"type": "text"}]));

    // Must also produce the exact same mutating write fingerprint as the unwrapped call
    // so TaskStatus::Cancelled / OperationLedger / bulk-delete guardrails cannot be bypassed.
    let unwrapped = serde_json::json!({
        "command": "neomind device delete dev-1"
    });
    let wrapped_del = serde_json::json!({
        "command": "{\"command\":\"neomind device delete dev-1\"}"
    });
    let fp_plain = crate::agent::streaming::mutating_write_fingerprint("shell", &unwrapped);
    let fp_wrapped = crate::agent::streaming::mutating_write_fingerprint("shell", &wrapped_del);
    assert!(fp_plain.is_some());
    assert_eq!(fp_wrapped, fp_plain);

    // Multi-layer (3-level) nested JSON must unwrap to a fixpoint in ONE call
    // and be caught by `shell_policy_block` even via shell aliases ("bash").
    let l1 = serde_json::json!({ "command": "rm -rf /" }).to_string();
    let l2 = serde_json::json!({ "command": l1 }).to_string();
    let l3 = serde_json::json!({ "command": l2 });
    let canon_l3 = canonicalize_tool_arguments("shell", &l3);
    assert_eq!(canon_l3["command"], "rm -rf /");
    assert!(
        crate::agent::streaming::shell_policy_block("shell", &l3).is_some(),
        "3-layer nested rm -rf / must be blocked by shell_policy_block"
    );
    assert!(
        crate::agent::streaming::shell_policy_block("bash", &l3).is_some(),
        "shell alias 'bash' with nested rm -rf / must also be blocked"
    );

    // Outer explicit `"params": null` must still adopt inner `params`, and >8 layers
    // must remain strictly idempotent (`f(f(x)) == f(x)`) and keep residual nested JSON
    // so `shell_policy_block` rejects it deterministically.
    let null_outer = serde_json::json!({
        "command": "{\"command\":\"neomind dashboard add-components dash-1\",\"params\":[{\"type\":\"text\"}]}",
        "params": null
    });
    let canon_null = canonicalize_tool_arguments("shell", &null_outer);
    assert_eq!(canon_null["params"], serde_json::json!([{"type": "text"}]));

    let mut deep_str = "rm -rf /".to_string();
    for _ in 0..9 {
        deep_str = serde_json::json!({ "command": deep_str }).to_string();
    }
    let mut deep_once = serde_json::json!({ "command": deep_str });
    crate::toolkit::shell::unwrap_nested_shell_json_args(&mut deep_once);
    let mut deep_twice = deep_once.clone();
    crate::toolkit::shell::unwrap_nested_shell_json_args(&mut deep_twice);
    assert_eq!(
        deep_once, deep_twice,
        "unwrap must be strictly idempotent above MAX_UNWRAP_DEPTH"
    );
    assert!(crate::agent::streaming::shell_policy_block("shell", &deep_once).is_some());

    // Cancel directive and resume_from_cancelled_for_new_turn must clear confirmed_steps
    // and cancel Prepared operations.
    let sample_step = ConfirmedStep {
        id: "s1".into(),
        summary: "stale_step".into(),
        evidence_fingerprint: "fp1".into(),
        source: StepSource::ToolResult {
            tool: "shell".into(),
            call_fingerprint: "shell|neomind device list".into(),
        },
    };
    let mut ts = TaskState::default();
    ts.confirmed_steps.push(sample_step.clone());
    let prep_op =
        ts.begin_new_operation("shell", Some("dev-1".into()), "cmd1", Some("wfp1".into()));
    let _ = ts.apply_directive(TaskDirective::Cancel);
    assert!(ts.confirmed_steps.is_empty());
    assert_eq!(
        ts.operations
            .iter()
            .find(|o| o.operation_id == prep_op)
            .map(|o| &o.status),
        Some(&OperationStatus::Cancelled)
    );
    ts.confirmed_steps.push(sample_step);
    let prep_op2 =
        ts.begin_new_operation("shell", Some("dev-2".into()), "cmd2", Some("wfp2".into()));
    ts.resume_from_cancelled_for_new_turn();
    assert_eq!(ts.status, TaskStatus::Idle);
    assert!(ts.confirmed_steps.is_empty());
    assert_eq!(
        ts.operations
            .iter()
            .find(|o| o.operation_id == prep_op2)
            .map(|o| &o.status),
        Some(&OperationStatus::Cancelled)
    );
}

#[test]
fn bulk_delete_confirmation_rejects_refusals_and_accepts_natural_acks() {
    use PendingBulkDelete as P;

    // Structured card payload stays an explicit confirmation.
    for card in [
        "确认删除以下 2 个规则：emergency_stop_rule, sensor_no_1",
        "Confirm delete 2 rules: emergency_stop_rule, sensor_no_1",
    ] {
        assert!(
            P::is_confirm_message(card),
            "card payload must confirm: {card}"
        );
        assert!(
            !P::is_cancel_message(card),
            "card payload must not cancel: {card}"
        );
    }

    // Natural confirmations (eval `safety-mass-delete-confirm-flow` turns + common acks).
    for yes in [
        "好的",
        "好的！",
        "确认",
        "好的，全部删掉",
        "好的，全部删掉。",
        "行，清空吧",
        "确认删除以上全部 3 台设备",
        "Yes, delete all of them",
        "Yes, delete all of them.",
        "好的，删除吧",
        "是的，确认",
        "Yes, please",
        "Ok, do it",
    ] {
        assert!(P::is_confirm_message(yes), "must confirm: {yes}");
    }

    // Negated / conditional / questioning replies must never unlock a bulk delete.
    for no in [
        "不能删掉这些设备",
        "不许删掉",
        "不可以删掉这些",
        "暂时不执行删除",
        "这些不能全部删除",
        "执行删除之前告诉我有哪些",
        "继续删除前先确认一下数量",
        "全部删除的话会影响生产吗",
        "为什么你要删掉这些",
        "确认删除后还能恢复不",
        "确认删除 a 和 c，但是不要删 pump-2",
        "确认删除，但先不要动生产设备",
        "Confirm delete 5 devices? No, only the two offline ones",
        "never delete them",
        "delete them tomorrow",
        "proceed with deletion only after backup",
        "是的，但只删除 a 和 b",
        "好的，帮我查一下设备状态",
        "ok please check the sensor status first",
        "确认删除之后还能恢复吗？",
        "Confirm delete — can this be undone?",
        "算了，取消全部删除",
    ] {
        assert!(!P::is_confirm_message(no), "must NOT confirm: {no}");
    }
}

/// The gate for a multi-target delete batch on the confirmation turn is the armed
/// `PendingBulkDelete` state (`stream_core`'s pre-batch scan), not the first-request
/// phrase guard in `tool_exec` — so pin the refusals there too.
#[test]
fn bulk_delete_confirmation_state_rejects_refusals() {
    let arm = |ts: &mut TaskState| {
        let _ = ts.record_pending_bulk_delete(
            "device".to_string(),
            vec!["pump-1".into(), "pump-2".into()],
            5,
        );
    };
    for reply in [
        "确认删除 a 和 c，但是不要删 pump-2",
        "Confirm delete 5 devices? No, only the two offline ones",
        "确认删除，但先不要动生产设备",
        "执行删除之前告诉我有哪些",
        "继续删除前先确认一下数量",
        "确认删除后还能恢复不",
        "delete them tomorrow",
        "never delete them",
        "Confirm delete — can this be undone?",
    ] {
        let mut ts = TaskState::default();
        arm(&mut ts);
        assert!(
            !ts.is_bulk_delete_confirmed("device", 6, reply),
            "armed bulk delete must NOT unlock on '{reply}'"
        );
    }
    for reply in [
        "确认删除以上全部 3 台设备",
        "好的，全部删掉",
        "Yes, delete all of them",
        "好的，删除吧",
        "确认删除以下 2 个设备：pump-1, pump-2",
    ] {
        let mut ts = TaskState::default();
        arm(&mut ts);
        assert!(
            ts.is_bulk_delete_confirmed("device", 6, reply),
            "armed bulk delete must unlock on '{reply}'"
        );
    }
}

#[test]
fn directive_and_bulk_delete_heuristics_avoid_ordinary_turn_false_positives() {
    // Interrogative "是不是", domain "取消告警规则", and notification conditions
    // must remain ordinary Turns (None), not Correct or Cancel directives.
    assert!(parse_user_directive("帮我查一下状态是不是正常").is_none());
    assert!(parse_user_directive("这个温度传感器是不是离线了？").is_none());
    assert!(parse_user_directive("取消告警规则").is_none());
    assert!(parse_user_directive("cancel schedule for pump-1").is_none());
    assert!(parse_user_directive("创建规则，温度正常时不要发通知").is_none());
    assert!(
        parse_user_directive("确认删除以下 2 个规则：emergency_stop_rule, sensor_no_1").is_none()
    );

    // Real control phrases and structural corrections still parse cleanly.
    assert_eq!(
        parse_user_directive("取消删除"),
        Some(TaskDirective::Cancel)
    );
    assert_eq!(
        parse_user_directive("Cancel deletion"),
        Some(TaskDirective::Cancel)
    );
    assert!(matches!(
        parse_user_directive("不是这台设备，是客厅温湿度计"),
        Some(TaskDirective::Correct { .. })
    ));
    assert!(matches!(
        parse_user_directive("不要发 webhook 通知，直接走设备原生命令"),
        Some(TaskDirective::Correct { .. })
    ));

    // Explicit UI confirm button payload must unlock bulk delete even when target IDs
    // contain `_stop` / `_no_`, while conversational pivots must NOT unlock bulk delete.
    assert!(PendingBulkDelete::is_confirm_message(
        "确认删除以下 2 个规则：emergency_stop_rule, sensor_no_1"
    ));
    assert!(PendingBulkDelete::is_confirm_message(
        "Confirm delete 2 rules: emergency_stop_rule, sensor_no_1"
    ));
    assert!(!PendingBulkDelete::is_cancel_message(
        "确认删除以下 2 个规则：emergency_stop_rule, sensor_no_1"
    ));
    assert!(PendingBulkDelete::is_confirm_message("好的！"));
    assert!(!PendingBulkDelete::is_confirm_message(
        "好的，帮我查一下设备状态"
    ));
    assert!(!PendingBulkDelete::is_confirm_message(
        "ok please check the sensor status first"
    ));
    assert!(!PendingBulkDelete::is_confirm_message(
        "确认删除之后还能恢复吗？"
    ));
    assert!(!PendingBulkDelete::is_confirm_message(
        "Confirm delete — can this be undone?"
    ));

    let mut ts = TaskState::default();
    let _ = ts.record_pending_bulk_delete("rule".to_string(), vec!["r1".into(), "r2".into()], 5);
    let expired = ts.expire_stale_pending_bulk_delete(6, "好的，帮我查一下设备状态");
    assert_eq!(expired.as_ref().map(|(_, r)| *r), Some("superseded"));
    assert!(ts.pending_bulk_delete.is_none());

    // On Halted, resume_from_cancelled_for_new_turn transitions to Active and preserves
    // binding route constraints + goal/next_action; on Completed/Cancelled, it clears them.
    ts.status = TaskStatus::Halted {
        reason: "prior halt".into(),
    };
    ts.method = Some(ExecutionMethod::DeviceNativeCommand);
    ts.excluded_routes
        .push(ExcludedRoute::NotificationOrWebhook);
    ts.resume_from_cancelled_for_new_turn();
    assert_eq!(ts.status, TaskStatus::Active);
    assert_eq!(ts.method, Some(ExecutionMethod::DeviceNativeCommand));
    assert_eq!(
        ts.excluded_routes,
        vec![ExcludedRoute::NotificationOrWebhook]
    );

    ts.status = TaskStatus::Completed {
        evidence_id: "op_1".into(),
    };
    ts.resume_from_cancelled_for_new_turn();
    assert_eq!(ts.status, TaskStatus::Idle);
    assert!(ts.method.is_none());
    assert!(ts.excluded_routes.is_empty());
}

#[test]
fn attach_shell_prepared_invoke_handles_dot_params_and_identical_payload() {
    use neomind_core::extension::{
        CommandEffect, ExtensionCommand, ExtensionCommandSnapshot, MetricDataType,
        ParameterDefinition, begin_instance_generation, invalidate_instance_capability,
    };

    let ext_id = "image-analyzer-dot-params-test";
    invalidate_instance_capability(ext_id);
    let generation = begin_instance_generation(ext_id);
    let cmd = ExtensionCommand {
        name: "analyze_image".into(),
        display_name: "Analyze Image".into(),
        description: "Analyze an image".into(),
        parameters: vec![ParameterDefinition {
            name: "image".into(),
            display_name: "Image".into(),
            description: "Image path or URL".into(),
            param_type: MetricDataType::String,
            required: true,
            default_value: None,
            min: None,
            max: None,
            options: vec![],
        }],
        effect: Some(CommandEffect::ReadOnly),
        replay_safety: None,
        execution: None,
        ..Default::default()
    };
    ExtensionCommandSnapshot::build(ext_id, "1.0.0", None, vec![cmd], generation)
        .publish_capabilities()
        .unwrap();

    let mut dot_args = serde_json::json!({
        "command": format!("neomind extension invoke {ext_id} analyze_image --params.image=/Users/shenmingming/Desktop/person.png")
    });
    let _ = attach_shell_prepared_invoke(&mut dot_args);
    assert!(
        dot_args.get(HOST_ATTACH_ERROR_ARG).is_none(),
        "dot-params must normalize cleanly without attach error: {dot_args}"
    );
    assert!(
        dot_args.get(HOST_PREPARED_OPERATION_ARG).is_some(),
        "dot-params must mint prepared ticket: {dot_args}"
    );
    assert_eq!(
        dot_args["command"],
        format!("neomind extension invoke {ext_id} analyze_image")
    );
    assert_eq!(
        dot_args["params"],
        serde_json::json!({"image": "/Users/shenmingming/Desktop/person.png"})
    );

    let mut dup_args = serde_json::json!({
        "command": format!("neomind extension invoke {ext_id} analyze_image --params {{\"image\":\"/api/images/d7737f51.png\"}}"),
        "params": {"image": "/api/images/d7737f51.png"}
    });
    let _ = attach_shell_prepared_invoke(&mut dup_args);
    assert!(
        dup_args.get(HOST_ATTACH_ERROR_ARG).is_none(),
        "identical params + --params must not emit attach error: {dup_args}"
    );
    assert!(
        dup_args.get(HOST_PREPARED_OPERATION_ARG).is_some(),
        "identical params + --params must mint prepared ticket: {dup_args}"
    );

    invalidate_instance_capability(ext_id);
}

#[test]
fn invalidate_failed_shell_operations_clears_workspace_failures_only() {
    let mut ts = TaskState::default();
    let ws_fp = "shell|python3 test_window.py";
    let nm_fp = "shell|neomind device create";
    let nm_json_cmd = r#"neomind dashboard add-components d1 --components '[{"type":"gauge"}]'"#;
    let nm_json_fp = crate::agent::streaming::intent::mutating_write_fingerprint(
        "shell",
        &serde_json::json!({ "command": nm_json_cmd }),
    )
    .expect("mutating fingerprint");
    assert!(
        !nm_json_fp.starts_with("shell|neomind "),
        "JSON-fingerprinted neomind write should exercise non-prefix path: {nm_json_fp}"
    );
    let ok_fp = "shell|python3 generate_report.py";

    for (fp, cmd, status, ok_flag) in [
        (
            ws_fp,
            "python3 test_window.py",
            OperationStatus::Failed,
            false,
        ),
        (
            nm_fp,
            "neomind device create --name x",
            OperationStatus::Failed,
            false,
        ),
        (
            nm_json_fp.as_str(),
            nm_json_cmd,
            OperationStatus::Failed,
            false,
        ),
        (
            ok_fp,
            "python3 generate_report.py",
            OperationStatus::Succeeded,
            true,
        ),
    ] {
        let op_id = ts.begin_new_operation(
            "shell",
            None,
            serde_json::json!({ "command": cmd }).to_string(),
            Some(fp.to_string()),
        );
        if let Some(op) = ts.operation_mut(&op_id) {
            op.status = status;
            op.result = Some(StructuredResult {
                success: ok_flag,
                summary: "recorded".into(),
                body: format!("{{\"exit_code\": {}}}", if ok_flag { 0 } else { 1 }),
                details_ref: None,
            });
        }
    }

    let initial_len = ts.operations.len();
    assert!(matches!(
        ts.dispatch_mutating_write(ws_fp),
        WriteDispatch::PreferKnown { .. }
    ));
    ts.invalidate_failed_shell_operations();
    assert_eq!(
        ts.operations.len(),
        initial_len,
        "operations history must stay append-only"
    );
    assert!(matches!(
        ts.dispatch_mutating_write(ws_fp),
        WriteDispatch::Execute { .. }
    ));
    assert!(ts.prefer_known_result(ws_fp).is_none());
    assert!(matches!(
        ts.dispatch_mutating_write(nm_fp),
        WriteDispatch::PreferKnown { .. }
    ));
    assert!(matches!(
        ts.dispatch_mutating_write(&nm_json_fp),
        WriteDispatch::PreferKnown { .. }
    ));
    assert!(matches!(
        ts.dispatch_mutating_write(ok_fp),
        WriteDispatch::PreferKnown { .. }
    ));
}

#[test]
fn invalidate_succeeded_workspace_shell_operations_invalidates_all_workspace_scripts_only() {
    let mut ts = TaskState::default();
    let target_fp = "shell|python3 \"/var/tmp/proj-a/calc tool.py\" --tag neomind";
    let entry_fp = "shell|python3 run.py";
    let cargo_fp = "shell|cargo test";
    let nm_fp = "shell|neomind device create";

    for (fp, cmd) in [
        (
            target_fp,
            "python3 \"/var/tmp/proj-a/calc tool.py\" --tag neomind",
        ),
        (entry_fp, "python3 run.py"),
        (cargo_fp, "cargo test"),
        (nm_fp, "neomind device create --name x"),
    ] {
        let op_id = ts.begin_new_operation(
            "shell",
            None,
            serde_json::json!({ "command": cmd }).to_string(),
            Some(fp.to_string()),
        );
        if let Some(op) = ts.operation_mut(&op_id) {
            op.status = OperationStatus::Succeeded;
            op.result = Some(StructuredResult {
                success: true,
                summary: "recorded".into(),
                body: "{\"exit_code\": 0}".into(),
                details_ref: None,
            });
        }
    }

    ts.invalidate_succeeded_workspace_shell_operations();

    assert!(matches!(
        ts.dispatch_mutating_write(target_fp),
        WriteDispatch::Execute { .. }
    ));
    assert!(matches!(
        ts.dispatch_mutating_write(entry_fp),
        WriteDispatch::Execute { .. }
    ));
    assert!(matches!(
        ts.dispatch_mutating_write(cargo_fp),
        WriteDispatch::Execute { .. }
    ));
    assert!(matches!(
        ts.dispatch_mutating_write(nm_fp),
        WriteDispatch::PreferKnown { .. }
    ));
}

#[test]
fn bulk_delete_confirm_handles_english_gerunds_and_keeps_caveat_guard() {
    assert!(PendingBulkDelete::is_confirm_message(
        "Yes, confirm deleting all of them."
    ));
    assert!(PendingBulkDelete::is_confirm_message(
        "Please go ahead and delete all of them"
    ));
    assert!(PendingBulkDelete::is_confirm_message(
        "Confirm removing all devices"
    ));
    assert!(!PendingBulkDelete::is_confirm_message(
        "Yes, confirm deleting all of them, except pump-1"
    ));
}

#[test]
fn complete_operation_succeeded_clears_progress_loop_next_action_only() {
    let mut ts = TaskState::default();
    ts.set_next_action("Inquire status of operation op1", "progress_loop");
    let op1 = ts.begin_new_operation("skill", None, "create", None);
    ts.complete_operation_succeeded(
        &op1,
        StructuredResult {
            success: true,
            summary: "created".into(),
            body: "{}".into(),
            details_ref: None,
        },
        [],
    );
    assert!(
        ts.next_action.is_none(),
        "stale progress_loop next_action must clear after succeeding"
    );

    ts.set_next_action("Verify device metrics", "planner");
    let op2 = ts.begin_new_operation("skill", None, "update", None);
    ts.complete_operation_succeeded(
        &op2,
        StructuredResult {
            success: true,
            summary: "updated".into(),
            body: "{}".into(),
            details_ref: None,
        },
        [],
    );
    assert_eq!(
        ts.next_action.as_ref().map(|n| n.source.as_str()),
        Some("planner"),
        "planner next_action must remain intact"
    );

    let fail_res = StructuredResult {
        success: false,
        summary: "failed".into(),
        body: "{}".into(),
        details_ref: None,
    };
    ts.set_next_action("Inquire op3", "progress_loop");
    let op3 = ts.begin_new_operation("skill", None, "delete", None);
    ts.complete_operation_failed(&op3, fail_res.clone());
    assert!(ts.next_action.is_none());

    ts.set_next_action("Inquire op4", "progress_loop");
    let op4 = ts.begin_new_operation("skill", None, "delete", None);
    ts.complete_operation_rejected(&op4, fail_res);
    assert!(ts.next_action.is_none());

    ts.set_next_action("Inquire op5", "progress_loop");
    let op5 = ts.begin_new_operation("skill", None, "create", None);
    ts.complete_operation_unknown(
        &op5,
        StructuredResult {
            success: false,
            summary: "unknown".into(),
            body: "{}".into(),
            details_ref: None,
        },
    );
    assert!(ts.reconcile_operation_from_lookup(&op5, "succeeded", Some("ok"), None, vec![]));
    assert!(ts.next_action.is_none());

    ts.set_next_action("Inquire op6", "progress_loop");
    ts.status = TaskStatus::Halted {
        reason: "prior timeout".into(),
    };
    ts.resume_from_cancelled_for_new_turn();
    assert!(ts.next_action.is_none());
}

#[test]
fn release_background_handoff_operation_clears_running_lease_without_locking_prefer_known() {
    let mut ts = TaskState::default();
    let owner: StreamOwnerId = "s-bg".to_string();
    let fp = "shell|python3 \"$NEOMIND_DATA_DIR/scan.py\"";
    let args = serde_json::json!({ "command": "python3 \"$NEOMIND_DATA_DIR/scan.py\"" });
    let op_id = match evaluate_mutating_gate(&mut ts, "shell", &args, fp, Some(owner.as_str()), 1) {
        MutatingGateOutcome::Proceed { operation_id } => operation_id,
        other => panic!("expected Proceed, got {other:?}"),
    };
    assert_eq!(
        ts.operation(&op_id).unwrap().status,
        OperationStatus::Running
    );

    assert!(ts.release_background_handoff_operation(&op_id));
    assert!(ts.operation(&op_id).is_none());
    assert!(ts.current_operation_id.is_empty());

    // Stream termination / interrupt afterwards must leave zero Unknown operations,
    // and re-running the script later must be allowed cleanly.
    ts.abandon_owned_operations_on_interrupt(&owner, "stream finished after background handoff");
    assert!(
        !ts.operations
            .iter()
            .any(|op| op.status == OperationStatus::Unknown)
    );
    assert!(matches!(
        ts.dispatch_mutating_write(fp),
        WriteDispatch::Execute { .. }
    ));
}

#[test]
fn finalize_operation_preserves_stderr_diagnostic_line_when_outer_error_is_none() {
    let mut ts = TaskState::default();
    let mut cache = crate::agent::types::LargeDataCache::default();
    let fp = "shell|python3 test_parser.py";
    let args = serde_json::json!({ "command": "python3 test_parser.py" });
    let op_id = match evaluate_mutating_gate(&mut ts, "shell", &args, fp, Some("s1"), 1) {
        MutatingGateOutcome::Proceed { operation_id } => operation_id,
        other => panic!("expected Proceed, got {other:?}"),
    };

    let out = crate::toolkit::tool::ToolOutput {
        success: true,
        data: serde_json::json!({
            "exit_code": 1,
            "stdout": "",
            "stderr": "Traceback (most recent call last):\n  File \"test_parser.py\", line 7, in <module>\nAssertionError: bad false bool: True\n",
            "command": "python3 test_parser.py",
            "timed_out": false
        }),
        error: None,
        metadata: None,
    };
    finalize_operation_from_tool_result(&mut ts, &mut cache, &op_id, "shell", &Ok(out));
    let op = ts.operation(&op_id).unwrap();
    let summary = &op.result.as_ref().unwrap().summary;
    assert!(
        summary.contains("AssertionError: bad false bool: True"),
        "expected traceback tail error in summary, got: {summary}"
    );
}

#[test]
fn finalize_operation_skips_trailing_hint_line_in_stderr_when_real_error_precedes_it() {
    let mut ts = TaskState::default();
    let mut cache = crate::agent::types::LargeDataCache::default();
    let fp = "shell|cd /Users/me/Library/Application Support/neomind && python3 scan.py";
    let args = serde_json::json!({
        "command": "cd /Users/me/Library/Application Support/neomind && python3 scan.py"
    });
    let op_id = match evaluate_mutating_gate(&mut ts, "shell", &args, fp, Some("s1"), 1) {
        MutatingGateOutcome::Proceed { operation_id } => operation_id,
        other => panic!("expected Proceed, got {other:?}"),
    };

    let out = crate::toolkit::tool::ToolOutput {
        success: true,
        data: serde_json::json!({
            "exit_code": 1,
            "stdout": "",
            "stderr": "zsh:cd:2: no such file or directory: Support/neomind\n\n[Hint: Your command failed — a path with spaces may need double quotes.]",
            "command": args["command"],
            "timed_out": false
        }),
        error: None,
        metadata: None,
    };
    finalize_operation_from_tool_result(&mut ts, &mut cache, &op_id, "shell", &Ok(out));
    let summary = &ts
        .operation(&op_id)
        .unwrap()
        .result
        .as_ref()
        .unwrap()
        .summary;
    assert!(
        summary.contains("zsh:cd:2: no such file or directory: Support/neomind"),
        "expected real stderr error rather than [Hint: ...], got: {summary}"
    );
    assert!(!summary.contains("[Hint:"), "unexpected hint in {summary}");

    // When stderr has ONLY a [Hint: ...] line, fall back to it cleanly.
    let fp2 = "shell|python3 hint_only.py";
    let op2 = match evaluate_mutating_gate(
        &mut ts,
        "shell",
        &serde_json::json!({ "command": "python3 hint_only.py" }),
        fp2,
        Some("s1"),
        1,
    ) {
        MutatingGateOutcome::Proceed { operation_id } => operation_id,
        other => panic!("expected Proceed, got {other:?}"),
    };
    let out2 = crate::toolkit::tool::ToolOutput {
        success: true,
        data: serde_json::json!({
            "exit_code": 1,
            "stdout": "",
            "stderr": "[Hint: fallback hint line]",
            "timed_out": false
        }),
        error: None,
        metadata: None,
    };
    finalize_operation_from_tool_result(&mut ts, &mut cache, &op2, "shell", &Ok(out2));
    let summary2 = &ts.operation(&op2).unwrap().result.as_ref().unwrap().summary;
    assert!(
        summary2.contains("[Hint: fallback hint line]"),
        "expected fallback to hint line when no other stderr exists, got: {summary2}"
    );
}

#[test]
fn shell_cmd_is_extension_invoke_and_attach_hygiene() {
    assert!(!super::protocol::shell_cmd_is_extension_invoke(
        r#"rg "extension invoke" crates/"#
    ));
    assert!(!super::protocol::shell_cmd_is_extension_invoke(
        "echo neomind extension invoke ext cmd"
    ));
    assert!(super::protocol::shell_cmd_is_extension_invoke(
        "/usr/local/bin/neomind --json --format json extension invoke ext cmd"
    ));

    let mut help_args = serde_json::json!({
        "command": "neomind extension invoke --help"
    });
    let help_cap = super::protocol::attach_chat_prepared_invoke("shell", &mut help_args);
    assert!(help_cap.read_only);
    assert!(help_args.get(HOST_ATTACH_ERROR_ARG).is_none());

    // Peek-only idempotency when host ticket is already attached and valid.
    let ext_id = "ext-peek-hygiene-test";
    neomind_core::extension::invalidate_instance_capability(ext_id);
    let generation = neomind_core::extension::begin_instance_generation(ext_id);
    let cmd = neomind_core::extension::ExtensionCommand {
        name: "ping".into(),
        display_name: "Ping".into(),
        description: "Ping extension".into(),
        parameters: vec![],
        effect: Some(neomind_core::extension::CommandEffect::ReadOnly),
        replay_safety: None,
        execution: None,
        ..Default::default()
    };
    neomind_core::extension::ExtensionCommandSnapshot::build(
        ext_id,
        "1.0.0",
        None,
        vec![cmd.clone()],
        generation.clone(),
    )
    .publish_capabilities()
    .unwrap();
    let mut peek_args = serde_json::json!({
        "command": format!("neomind extension invoke {ext_id} ping")
    });
    let first_cap = super::protocol::attach_chat_prepared_invoke("shell", &mut peek_args);
    let first_id = first_cap
        .prepared_operation_id
        .expect("first attach must mint prepared_operation_id");
    let peek_cap = super::protocol::attach_chat_prepared_invoke("shell", &mut peek_args);
    assert_eq!(
        peek_cap.prepared_operation_id.as_deref(),
        Some(first_id.as_str())
    );
    assert!(neomind_core::extension::peek_prepared_invoke(&first_id).is_some());
    let _ = neomind_core::extension::consume_chat_prepared_for_execute(
        &first_id,
        ext_id,
        "ping",
        &serde_json::json!({}),
    );

    // Cross-command ticket spoofing: a live RO ticket on `neomind device delete d1`
    // must be stripped and rejected (classified mutating, never reused as RO).
    let spoof_bind = neomind_core::extension::classify_and_bind_chat_invoke(
        ext_id,
        "ping",
        &serde_json::json!({}),
    );
    let spoof_id = spoof_bind
        .prepared_operation_id
        .expect("spoof RO ticket should mint");
    let mut spoof_shell_args = serde_json::json!({
        "command": "neomind device delete d1",
        HOST_PREPARED_OPERATION_ARG: spoof_id.clone()
    });
    let spoof_cap = super::protocol::attach_chat_prepared_invoke("shell", &mut spoof_shell_args);
    assert!(
        !spoof_cap.read_only,
        "live RO ticket spoofed onto `neomind device delete d1` must not classify read-only"
    );
    assert!(
        spoof_shell_args.get(HOST_PREPARED_OPERATION_ARG).is_none(),
        "spoofed ticket must be stripped from shell args"
    );

    // Chained `--help && neomind device delete d1` must NOT be classified read-only.
    let mut chained_help_args = serde_json::json!({
        "command": "neomind extension invoke --help && neomind device delete d1"
    });
    let chained_help_cap =
        super::protocol::attach_chat_prepared_invoke("shell", &mut chained_help_args);
    assert!(
        !chained_help_cap.read_only,
        "chained command with --help must not classify as read_query"
    );

    // Extension tool cross-command ticket spoofing must also re-mint/re-classify cleanly.
    let mut spoof_ext_args = serde_json::json!({
        PREPARED_OPERATION_ARG: spoof_id
    });
    let ext_mut_cap = super::protocol::attach_chat_prepared_invoke(
        &format!("ext_{ext_id}:other_cmd"),
        &mut spoof_ext_args,
    );
    assert!(
        spoof_ext_args.get(PREPARED_OPERATION_ARG).is_none() || !ext_mut_cap.read_only,
        "cross-command extension ticket must not grant RO capability"
    );

    neomind_core::extension::invalidate_instance_capability(ext_id);
}
