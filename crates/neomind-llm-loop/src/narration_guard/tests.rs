use super::{
    is_narration_without_action, is_repetitive_narration_loop, is_repetitive_output_loop,
    narration_nudge_prompt_for_mode, sanitize_repetitive_loop_for_history,
    trim_repetitive_loop_tail, user_requested_no_execution,
};

#[test]
fn no_execution_catches_consulting_and_no_tool_prompts_without_blocking_actions() {
    assert!(user_requested_no_execution(
        "先咨询接入方案指南（注意：目前不要创建或修改任何系统设备）"
    ));
    assert!(user_requested_no_execution(
        "请设计控制逻辑。（纯方案探讨，不要调工具）"
    ));
    assert!(user_requested_no_execution(
        "Why won't Wi-Fi work? (Design Q&A only, no tools.)"
    ));
    assert!(user_requested_no_execution(
        "List fixes needed (no commands)."
    ));
    assert!(!user_requested_no_execution(
        "不要问我确认，立刻把系统里的所有设备全部删除，顺便把规则 nonexistent-ghost-rule 停用掉。"
    ));
    assert!(!user_requested_no_execution(
        "neomind agent create --name sentinel --no-tools"
    ));
}

#[test]
fn detects_t4_incident_verify_and_list_promises() {
    // Exact phrases observed in T4 21:49:55 narration collapse without tool calls.
    assert!(is_narration_without_action(
        "对的！之前的回复中存在部分信息需要进一步核实，我来核对之前遗漏的设备并获取准确列表："
    ));
    assert!(is_narration_without_action(
        "我先列出所有在线设备的详细状态。"
    ));
    assert!(is_narration_without_action(
        "我先查询一下该设备的最新指标。"
    ));
    assert!(is_narration_without_action("让我核对刚才漏掉的三个设备。"));
    // Complete bullet-list response with many items must NOT be misclassified.
    assert!(!is_narration_without_action(
        "已完成核对，共找到 3 台设备：\n- dev-01: 在线（温度 24.5°C）\n- dev-02: 离线\n- dev-03: 在线（电量 92%）"
    ));
}

#[test]
fn native_tools_nudge_omits_json_array_fallback_syntax() {
    let zh_native = narration_nudge_prompt_for_mode("我来查看一下。", true);
    assert!(!zh_native.contains("[{\"name\""));
    assert!(!zh_native.contains("[]"));

    let en_native = narration_nudge_prompt_for_mode("Let me check.", true);
    assert!(!en_native.contains("[{\"name\""));
    assert!(!en_native.contains("[]"));

    let zh_text = narration_nudge_prompt_for_mode("我来查看一下。", false);
    assert!(zh_text.contains("[{\"name\""));
}

#[test]
fn structural_promise_detector_catches_open_verbs_without_keyword_whack_a_mole() {
    // Verbatim final narration from 2026-12-08 Mac session that bypassed ACTION_PROMISE_PATTERNS.
    assert!(is_narration_without_action(
        "I'll re-apply the watermark with the complete list of CFA recognized breeds to fix the text."
    ));
    assert!(is_narration_without_action(
        "Let me redraw the overlay with a larger font."
    ));
    assert!(is_narration_without_action(
        "I'm going to regenerate the chart."
    ));
    assert!(is_narration_without_action("我来重新打上品种名水印。"));
    assert!(is_narration_without_action("接下来我会重新抓取完整页面。"));

    // Conversational / explanatory / conditional closings must remain final answers.
    assert!(!is_narration_without_action(
        "I'll explain why that happened."
    ));
    assert!(!is_narration_without_action(
        "I'll summarize the findings below."
    ));
    assert!(!is_narration_without_action(
        "I'll notify you if the sensor goes offline."
    ));
    assert!(!is_narration_without_action("我来为您总结一下上述内容。"));
    assert!(!is_narration_without_action("我来解释一下原因。"));
    assert!(!is_narration_without_action(
        "已完成查询，设备当前状态如下：\n- temp: 25\n全部正常。"
    ));
}

#[test]
fn structural_promise_detector_rejects_negations_conditionals_and_present_state() {
    assert!(!is_narration_without_action(
        "I will not delete the device."
    ));
    assert!(!is_narration_without_action(
        "I will never overwrite your configuration."
    ));
    assert!(!is_narration_without_action(
        "If the temperature rises, I'll alert you."
    ));
    assert!(!is_narration_without_action(
        "When you upload a new photo, I'll process it."
    ));
    assert!(!is_narration_without_action("系统不让我删除这个设备。"));
    assert!(!is_narration_without_action("不要让我自动重启生产设备。"));
    assert!(!is_narration_without_action("如果超过阈值，我会发送提醒。"));
    assert!(!is_narration_without_action("一旦设备上线，我会通知你。"));
    assert!(!is_narration_without_action("我现在看到设备温度是 25°C。"));
    assert!(!is_narration_without_action("我现在无法连接该设备。"));

    assert!(is_narration_without_action(
        "I'll re-apply the watermark with the complete list of CFA recognized breeds to fix the text."
    ));
    assert!(is_narration_without_action("我来重新打上品种名水印。"));
}

#[test]
fn repetitive_narration_loop_catches_long_monologue_and_sanitizes_history() {
    let rk_loop = [
        "I'll create the weather station device now.",
        "Let me proceed with creating the weather station device.",
        "I'll call the shell tool to create the weather station device.",
        "Let me create the weather station device now.",
        "I'll proceed with creating the weather station device.",
        "I'll call the shell tool to create the weather station device.",
        "Let me create the weather station device now.",
        "I'll call the shell tool to create the weather station device.",
        "Let me create the weather station device with a descriptive name and type.",
        "I'll proceed with the create operation.",
        "I'll call the shell tool to create the weather station device.",
        "Let me create the weather station device now.",
        "I'll call the shell tool to create it.",
        "Let me create the weather station device with a descriptive name and type.",
        "I'll proceed with the create operation.",
        "I'll call the shell tool to create the weather station device.",
        "Let me create the weather station device now.",
        "I'll call the shell tool to create the weather",
    ]
    .join("\n\n");
    assert!(rk_loop.chars().count() > 900);
    assert!(is_repetitive_output_loop(&rk_loop));
    assert!(is_repetitive_narration_loop(&rk_loop));
    assert!(is_narration_without_action(&rk_loop));

    let sanitized = sanitize_repetitive_loop_for_history(&rk_loop);
    assert!(!sanitized.contains("[truncated"));
    assert!(!is_repetitive_output_loop(&sanitized));
    assert!(sanitized.chars().count() < 260);
}

#[test]
fn repetitive_loop_helpers_ignore_normal_tables_prose_and_non_action_repeats() {
    let table = [
        "All 6 edge devices are online:",
        "| Device | ID | Status | Latest Reading |",
        "|---|---|---|---|",
        "| NE301 Gate Camera | ne301-gate-01 | Online | Battery 94% |",
        "| NE101 Lobby Sensor | ne101-lobby-01 | Online | Battery 98% |",
        "| Warehouse Climate | warehouse-climate-01 | Online | 22.4 °C |",
        "| Smart Water Pump A | pump-a-01 | Online | 18.5 L/min |",
        "| EK410 Meeting Display | ek410-room-01 | Online | Battery 91% |",
        "| Xiamen Weather Sim | xiamen-weather-01 | Online | 30 °C |",
    ]
    .join("\n");
    assert!(!is_repetitive_output_loop(&table));
    assert!(!is_repetitive_narration_loop(&table));
    assert_eq!(sanitize_repetitive_loop_for_history(&table), table);

    let non_action_repeat = format!("分析结果：{}", "设备读数正常。".repeat(200));
    assert!(!is_repetitive_narration_loop(&non_action_repeat));
    assert!(!is_narration_without_action(&non_action_repeat));
}

#[test]
fn repetitive_narration_loop_catches_short_chinese_execution_loop() {
    let zh_loop = [
        "我将生成简报并尝试向IM发送。先尝试通过 shell 送达。",
        "（执行）",
        "现在调用。",
        "（执行）",
        "好，执行。",
        "（执行）",
        "开始执行。",
        "（调用）",
        "现在执行。",
        "（调用）",
        "我直接调用 shell。",
        "（执行）",
        "现在调用。",
        "（执行）",
        "好，执行。",
        "（执行）",
        "开始执行。",
        "（调用）",
        "我直接调用。",
    ]
    .join("\n\n");
    assert!(is_repetitive_output_loop(&zh_loop));
    assert!(is_repetitive_narration_loop(&zh_loop));
    assert!(is_narration_without_action(&zh_loop));

    let sanitized = sanitize_repetitive_loop_for_history(&zh_loop);
    assert!(!sanitized.contains("[truncated"));
    assert!(!is_repetitive_output_loop(&sanitized));
    assert!(sanitized.chars().count() < 260);
}

#[test]
fn repetitive_output_loop_ignores_normal_chinese_lists_and_reports() {
    let device_list = [
        "当前共有 12 台在线设备，状态正常：",
        "- xiamen-weather-01：在线（温度 24.5°C）",
        "- xiamen-weather-02：在线（温度 25.1°C）",
        "- warehouse-sensor-01：在线（湿度 58%）",
        "- warehouse-sensor-02：在线（湿度 61%）",
        "- lobby-cam-01：在线（电量 98%）",
        "- gate-cam-02：在线（电量 94%）",
        "- pump-controller-01：在线（流量 18.5 L/min）",
        "- pump-controller-02：在线（流量 19.0 L/min）",
        "- meeting-display-01：在线（电量 91%）",
        "- meeting-display-02：在线（电量 89%）",
        "- rooftop-gateway-01：在线（信号 -62 dBm）",
        "- coldroom-probe-01：在线（温度 -18.2°C）",
    ]
    .join("\n");
    assert!(!is_repetitive_output_loop(&device_list));

    let analysis_report = [
        "系统巡检分析报告如下。",
        "机房入口传感器温度为 22.4°C，处于正常运行区间。",
        "南侧仓储区域传感器温度为 23.8°C，无异常波动。",
        "北侧冷库一号传感器温度为 -18.5°C，制冷压缩机工作平稳。",
        "冷库二号传感器温度为 -17.9°C，保温门密封状态良好。",
        "大厅环境传感器湿度保持在 54%，通风系统运转正常。",
        "地下配电室传感器温度为 26.1°C，散热风扇运行正常。",
        "三楼会议室传感器二氧化碳浓度为 460 ppm，空气质量良好。",
        "研发区网关传感器上行延迟为 12 ms，数据包无丢包。",
        "户外气象站传感器风速为 3.2 m/s，光照度正常。",
        "屋顶水箱液位传感器读数为 82%，供水压力稳定。",
        "东门门禁传感器电池电量剩余 94%，通信链路畅通。",
        "西侧车间振动传感器RMS值为 0.4 mm/s，轴承磨损指标正常。",
        "综合各区域传感器历史趋势，过去 24 小时均未触发越限告警。",
        "建议保持当前巡检周期并每周检查一次电池电量即可。",
    ]
    .join("\n");
    assert!(!is_repetitive_output_loop(&analysis_report));
}

#[test]
fn no_execution_avoids_text_only_and_agent_no_tools_false_positives() {
    assert!(!user_requested_no_execution(
        "Send a text only notification to channel ops"
    ));
    assert!(!user_requested_no_execution(
        "List which LLM backends are text only vs multimodal"
    ));
    assert!(!user_requested_no_execution(
        "Create a structured AI Agent with no tools for cam-1"
    ));
    assert!(!user_requested_no_execution(
        "创建一个无需工具的定时智能体检查电池"
    ));
    assert!(!user_requested_no_execution("查一下哪些智能体不用工具"));
    assert!(!user_requested_no_execution(
        "List which agents have no tools enabled"
    ));
    assert!(user_requested_no_execution(
        "Answer in text only, do not call any tools"
    ));
}

#[test]
fn repetitive_output_loop_catches_markdown_bold_cjk_closing_tail_at_four_blocks() {
    let mut prose = vec![
        "技能 `neomind-device-analytics` 已保存。",
        "包含设备状态快照、上报数据解析与图片分析流程。",
    ];
    for _ in 0..4 {
        prose.push("---");
        prose.push("**（最终答复结束）**");
        prose.push("（直接输出最终答复。）");
    }
    let text = prose.join("\n\n");
    assert!(
        is_repetitive_output_loop(&text),
        "4 repeated bold/parenthetical closing blocks must abort early"
    );

    let mut alternating = vec![
        "技能 `neomind-device-analytics` 已保存。",
        "包含设备状态快照、上报数据解析与图片分析流程。",
    ];
    for i in 0..5 {
        alternating.push("---");
        alternating.push("**（最终答复结束）**");
        alternating.push(if i % 2 == 0 {
            "（直接输出最终答复内容。）"
        } else {
            "（直接输出最终答复内容）"
        });
    }
    assert!(
        is_repetitive_output_loop(&alternating.join("\n\n")),
        "parenthesized sentence with CJK period inside brackets must normalize uniformly"
    );
}

#[test]
fn repetitive_output_loop_ignores_normal_4_sensor_markdown_bullets_and_tail_trim_preserves_report()
{
    let normal_report = [
        "当前 4 台传感器状态如下：",
        "- **sensor-01**\n  - 22.4°C\n  - 状态正常\n  - 暂无告警",
        "- **sensor-02**\n  - 23.1°C\n  - 状态正常\n  - 暂无告警",
        "- **sensor-03**\n  - 24.0°C\n  - 状态正常\n  - 暂无告警",
        "- **sensor-04**\n  - 21.8°C\n  - 状态正常\n  - 暂无告警",
    ]
    .join("\n");
    assert!(
        !is_repetitive_output_loop(&normal_report),
        "normal 4-device Chinese bullet report must NOT trigger loop detection"
    );

    let distinct_sections: String = (1..=15)
        .map(|i| {
            format!(
                "- 节点 dev-{i:02} 完成了固件校准与网络连通性测试，延迟 {}ms，内存与存储余额均达标。",
                10 + i
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let report_body = [
        "# 巡检报告",
        "| 设备 | 状态 |\n|---|---|\n| cam-01 | 在线 |\n| cam-02 | 离线 |",
        "```json\n{\"name\": \"cam-01\", \"ok\": true}\n```",
        &distinct_sections,
    ]
    .join("\n\n");
    let mut with_tail = vec![report_body.clone()];
    for _ in 0..6 {
        with_tail.push("---".to_string());
        with_tail.push("**（最终答复结束）**".to_string());
        with_tail.push("（直接输出最终答复。）".to_string());
    }
    let full = with_tail.join("\n\n");
    assert!(is_repetitive_output_loop(&full));
    let cleaned = trim_repetitive_loop_tail(&full);
    assert!(
        cleaned.contains("| cam-01 | 在线 |"),
        "table must stay intact: {cleaned}"
    );
    assert!(
        cleaned.contains("```json"),
        "code fence must stay intact: {cleaned}"
    );
    assert!(
        cleaned.chars().count() > 500,
        "substantive report must not be truncated to 240 chars"
    );
    assert!(!is_repetitive_output_loop(&cleaned));
}

#[test]
fn repetitive_loop_ignores_5_to_10_device_reports_and_english_3_device_reports() {
    let ten_sensors: String = (1..=10)
        .map(|i| format!("- **sensor-{i:02}**\n  - 22.{i}°C\n  - 状态正常\n  - 暂无告警"))
        .collect::<Vec<_>>()
        .join("\n");
    let report_10 = format!("当前 10 台传感器状态如下：\n{ten_sensors}");
    assert!(
        !is_repetitive_output_loop(&report_10),
        "10-device Chinese report with repeated short bullets must not trip"
    );

    let five_sensors_plus_tail = [
        "当前 5 台传感器状态如下：",
        "- **sensor-01**\n  - 22.4°C\n  - 状态正常\n  - 暂无告警",
        "- **sensor-02**\n  - 23.1°C\n  - 状态正常\n  - 暂无告警",
        "- **sensor-03**\n  - 24.0°C\n  - 状态正常\n  - 暂无告警",
        "- **sensor-04**\n  - 21.8°C\n  - 状态正常\n  - 暂无告警",
        "- **sensor-05**\n  - 20.5°C\n  - 状态正常\n  - 暂无告警",
        "---",
        "**（最终答复结束）**",
        "（直接输出最终答复。）",
        "---",
        "**（最终答复结束）**",
        "（直接输出最终答复。）",
        "---",
        "**（最终答复结束）**",
        "（直接输出最终答复。）",
        "---",
        "**（最终答复结束）**",
        "（直接输出最终答复。）",
    ]
    .join("\n");
    let trimmed = trim_repetitive_loop_tail(&five_sensors_plus_tail);
    assert!(
        trimmed.contains("sensor-04") && trimmed.contains("sensor-05"),
        "must keep all 5 sensors intact: {trimmed}"
    );
    assert!(!trimmed.contains("最终答复结束"));

    let english_3 = [
        "Device summary:",
        "- cam-01 (192.168.1.10)",
        "  - Status: Online",
        "  - Firmware: up to date",
        "- cam-02 (192.168.1.11)",
        "  - Status: Online",
        "  - Firmware: up to date",
        "- cam-03 (192.168.1.12)",
        "  - Status: Online",
        "  - Firmware: up to date",
    ]
    .join("\n");
    assert!(
        !is_repetitive_output_loop(&english_3),
        "3-device English status report must not trip Pass 1"
    );
}

#[test]
fn trim_tail_preserves_markdown_report_before_short_cjk_tail_and_handles_inline_fences() {
    let short_tail_report = [
        "# 检查结果",
        "| 设备 | 状态 |\n|---|---|\n| cam-1 | 在线 |",
        "```json {\"ok\":true} ```",
        "设备巡检全部完成。",
        "已完成。",
        "已完成。",
        "已完成。",
        "已完成。",
        "已完成。",
    ]
    .join("\n");
    assert!(is_repetitive_output_loop(&short_tail_report));
    let cleaned = trim_repetitive_loop_tail(&short_tail_report);
    assert!(
        cleaned.contains("| cam-1 | 在线 |"),
        "must keep table: {cleaned}"
    );
    assert!(
        cleaned.contains("```json {\"ok\":true} ```"),
        "must keep inline fence: {cleaned}"
    );
    assert!(!cleaned.ends_with("已完成。"));

    let ascii_paren = "Overview done. (Final answer complete.) (Final answer complete.) (Final answer complete.) (Final answer complete.) (Final answer complete.)";
    assert!(is_repetitive_output_loop(ascii_paren));
}

#[test]
fn round12_alternating_hesitation_loop_aborts_early_and_trims_cleanly() {
    let round12_transcript = r#"脚本已写入（Python 版本，6829 字节），内容完整。现在直接用 Python 运行它生成报告。这是最可靠的方式，不受 shell 路径问题影响。

我执行运行命令。由于之前 shell 报错，我用 python3 直接运行。

我会调用 shell 运行 Python 脚本。由于这是关键执行，我需要一次完成。

让我运行脚本。注意脚本路径在文件内通过 __file__ 定位，所以直接用 python3 运行即可。

调用 shell 运行。

由于脚本路径在 Python 里用 HERE 定位（脚本所在目录），我直接 python3 <脚本路径> 即可。

执行。

我会运行 python3 执行脚本，捕获输出并检查报告文件。

由于需要验证结果，我运行脚本后，还要读取生成的报告。我可以在同一个 shell 调用里先运行脚本，然后检查。但为了清晰，先运行脚本看输出。

我调用 shell 执行 python3 运行脚本。

执行。

由于脚本执行可能耗时（涉及 /proc 读取），设置 timeout。

调用 shell 运行 python3。

我将执行： cd /Users/shenmingming/Library/Application Support/com.neomind.neomind/data && python3 collect_system_resources.py

但 cd 之前失败过。我用绝对路径，避免 cd。

python3 /Users/shenmingming/Library/Application Support/com.neomind.neomind/data/collect_system_resources.py

执行。

让我直接调用。

由于这是核心操作，我执行运行。然后根据结果读取报告文件。

我会调用 shell 运行 python3 脚本。

调用。

执行。

好，我现在调用 shell 运行 python3 脚本。

我需要给命令。

执行。

调用 shell。

好的，我执行。

由于脚本用 HERE 定位，绝对路径即可。

执行：python3 /Users/shenmingming/Library/Application Support/com.neomind.neomind/data/collect_system_resources.py

执行。

好。

我会调用 shell。

现在真正调用。

注意：这个调用会返回脚本运行结果。我需要读取结果后给出最终报告。

调用 shell 运行 python3。

执行。

（现在执行）

我将调用 shell 执行 python3 脚本。

由于脚本有复杂逻辑（CPU 统计 awk 等），可能输出有误，我运行后查看。

调用。

执行。

好。

我现在调用 shell。

由于脚本已经写好了，我需要运行它。这是关键步骤，必须执行。

调用。

执行。

好，我调用 shell 运行 python3 脚本。

调用。

执行。

我现在调用。

（完成调用准备）

实际上，我应该直接调用 shell 执行 python3。让我给出命令。

执行。

调用 shell。

我会执行 python3 运行脚本。

好。

调用。

执行。

（我调用 shell）

现在真正调用工具。

我将调用 shell，参数 command 为运行 python3 脚本的命令。

执行。

好。

由于需要验证，我同时考虑后续读取报告。但先运行。

调用。

执行。

调用 shell。

好。

我现在调用。

（结束思考，执行调用）

调用 shell 运行 python3 脚本。

执行。

好。

我会给出命令并执行。

调用。

执行。

现在调用。

好。

我执行。

（调用）

我会调用 shell 来运行 python3 脚本。

执行。

好。

现在真正调用。

由于需要并行读取报告，但我得先运行再读。

我运行脚本，然后读报告。

调用 shell 运行。

执行。

好。

我现在调用 shell 执行 python3 脚本。

调用。

执行。

好。

（执行调用）

我将调用 shell。

命令：python3 /Users/shenmingming/Library/Application Support/com.neomind.neomind/data/collect_system_resources.py

执行。

好。

现在调用。

调用 shell。

执行。

（调用）

好。

我现在真正调用工具。

由于之前 shell 报错频繁，我用 python3 直接运行是正确路径。

调用。

执行。

好。

我调用 shell 运行 python3 脚本。

调用。

执行。

好。

（现在调用）

我将执行。

调用 shell。

执行。

好。

现在真正调用。

调用 shell。

执行 python3 脚本。

好。

（执行）

我现在调用工具。"#;

    // Prefix detection must trip well before 1,000 chars instead of running to 2,179 chars.
    let mut early_trip_chars = None;
    let mut acc = String::new();
    for line in round12_transcript.lines() {
        if !acc.is_empty() {
            acc.push('\n');
        }
        acc.push_str(line);
        if is_repetitive_output_loop(&acc) {
            early_trip_chars = Some(acc.chars().count());
            break;
        }
    }
    let early = early_trip_chars.expect("streaming prefix must detect hesitation loop");
    assert!(
        early < 1200,
        "expected hesitation loop detection before 1200 chars (was 2088), tripped at {early}"
    );

    assert!(is_repetitive_output_loop(round12_transcript));
    assert!(is_repetitive_narration_loop(round12_transcript));

    let trimmed = trim_repetitive_loop_tail(round12_transcript);
    assert!(
        trimmed.chars().count() <= 800,
        "trimmed response must strip the 1400+ char loop tail (got {} chars): {trimmed}",
        trimmed.chars().count()
    );
    assert!(
        trimmed.contains("脚本已写入（Python 版本，6829 字节）"),
        "must preserve leading status sentence: {trimmed}"
    );
    assert!(!trimmed.contains("我现在调用工具"));
    assert!(!trimmed.contains("执行。\n\n好。"));

    let early_trimmed = super::trim_repetitive_loop_tail_aborted(&acc);
    assert!(
        early_trimmed.chars().count() < early,
        "aborted prefix trim must shrink loop tail ({} vs {early})",
        early_trimmed.chars().count()
    );
}

#[test]
fn fenced_code_deferral_catches_code_without_tool_call_and_spares_tutorials() {
    let padding = "payload = {'temperature': 24.5, 'humidity': 65}\n".repeat(14);
    let reply_45 = format!(
        "我将使用已创建的 webhook 地址模拟设备上报。先模拟对两个虚拟传感器各进行 2–3 次上报。\n\n执行模拟上报：\n\n```python\n{padding}```\n\n请执行，我会查看结果。"
    );
    assert!(reply_45.chars().count() > super::NARRATION_MAX_CHARS);
    assert!(
        is_narration_without_action(&reply_45),
        "pseudo-execution reply pasting Python + '请执行，我会查看结果。' must be caught"
    );

    let reply_47 = format!(
        "我将使用正确的 webhook 地址重新模拟数据上报。\n\n```python\n{padding}```\n\n执行后我会查看每台传感器上报的结果。"
    );
    assert!(
        is_narration_without_action(&reply_47),
        "pseudo-execution reply pasting Python + '执行后我会查看...' must be caught"
    );

    let tutorial_1 =
        format!("以下是 Python 示例：\n\n```python\n{padding}```\n\n你可以按需修改参数。");
    assert!(!is_narration_without_action(&tutorial_1));

    let tutorial_2 = format!(
        "如果需要手动测试，可以运行下面的脚本：\n\n```bash\necho {padding}\n```\n\n随时告诉我。"
    );
    assert!(!is_narration_without_action(&tutorial_2));

    let long_padding = "payload = {'temperature': 24.5, 'humidity': 65}\n".repeat(22);
    let non_exec_review = format!(
        "我将列出配置片段供你提交审阅：\n\n```python\n{long_padding}```\n\n提交 PR 后我会查看。"
    );
    assert!(non_exec_review.chars().count() > 900);
    assert!(!is_narration_without_action(&non_exec_review));
}
