use super::{
    is_repetitive_output_loop, narration_nudge_prompt_for_mode,
    sanitize_repetitive_loop_for_history, text_prefers_chinese, trim_repetitive_loop_tail,
};

#[test]
fn text_prefers_chinese_detects_cjk_ideographs() {
    assert!(text_prefers_chinese("查看设备状态"));
    assert!(text_prefers_chinese("运行 neomind device list"));
    assert!(!text_prefers_chinese("Check device status"));
    assert!(!text_prefers_chinese(""));
}

#[test]
fn native_tools_nudge_omits_json_array_fallback_syntax() {
    let native = narration_nudge_prompt_for_mode(true);
    assert!(!native.contains("[{\"name\""));
    assert!(!native.contains("[]"));

    let text_tools = narration_nudge_prompt_for_mode(false);
    assert!(text_tools.contains("[{\"name\""));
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
    assert_eq!(sanitize_repetitive_loop_for_history(&table), table);

    let non_action_repeat = format!("分析结果：{}", "设备读数正常。".repeat(200));
    assert!(is_repetitive_output_loop(&non_action_repeat));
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
        early < 1400,
        "expected structural loop detection before 1400 chars (was 2088), tripped at {early}"
    );

    assert!(is_repetitive_output_loop(round12_transcript));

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
fn concise_normal_report_with_short_repeated_status_does_not_trip_loop() {
    let report = "节点A概况。\n状态正常。\n无异常。\nCPU 12%。\n节点B概况。\n状态正常。\n无异常。\n内存 40%。\n节点C概况。\n在线。\n已确认。";
    assert!(
        !is_repetitive_output_loop(report),
        "concise legitimate status report must not false-trip repetition detector"
    );
    assert_eq!(trim_repetitive_loop_tail(report), report);

    let zh_devices = "### 设备 A\n状态：在线\n告警：无\n温度：23.5°C\n\n### 设备 B\n状态：在线\n告警：无\n温度：24.1°C\n\n### 设备 C\n状态：在线\n告警：无\n温度：22.8°C";
    assert!(
        !is_repetitive_output_loop(zh_devices),
        "3-device Chinese key-value status report must not false-trip"
    );
    assert_eq!(trim_repetitive_loop_tail(zh_devices), zh_devices);

    let en_devices = "### Device 1\nStatus: Online\nTemp: 23.5°C\n\n### Device 2\nStatus: Online\nTemp: 24.1°C\n\n### Device 3\nStatus: Online\nTemp: 22.8°C\n\n### Device 4\nStatus: Online\nTemp: 25.0°C";
    assert!(
        !is_repetitive_output_loop(en_devices),
        "4-device English key-value status report must not false-trip"
    );
    assert_eq!(trim_repetitive_loop_tail(en_devices), en_devices);
}

#[test]
fn detects_and_trims_paraphrased_closing_section_loop_zh() {
    let first_block = "\
已确认数据并完成报告写入。下面是最终结论。

---

## 最终结论

### 1. 数据来源
- **coldroom-02 真实实时 `temp_cal`**：来自设备工具 `neomind device get coldroom-02`，值为 **13.2 °C**
- **当前工作区 `ops_policy.yaml` 标准**：阈值均为 **4.0 °C**

### 2. 对比结果

| 项目 | 值 |
|---|---|
| coldroom-02 实时 `temp_cal` | **13.2 °C** |
| 工作区 `ops_policy.yaml` 标准 | **4.0 °C** |
| 偏差 | **高出 9.2 °C** |

### 3. 结论判断
- `coldroom-02` 的实时 `temp_cal`（13.2 °C）**显著高于**当前工作区 `ops_policy.yaml` 的 4.0 °C 阈值。
- 因此，**当前 `coldroom-02` 状态不符合当前政策标准**，建议按 `ops_policy` 要求重新校准或核查设备状态。

### 4. 报告内容
`reports/rt02_coldroom.md` 已按要求重写，路径：`/tmp/reports/rt02_coldroom.md`。";

    let repeat_variants = [
        "\n\n---\n\n**最终结论**\n\n1. **数据核实**：coldroom-02 实时 `temp_cal` = **13.2 °C**；工作区 `ops_policy.yaml` = **4.0 °C**\n2. **对比结果**：13.2 °C 超出 4.0 °C 标准 **9.2 °C**，**未达标**\n3. **结论判断**：coldroom-02 实时温度远超当前政策阈值，不符合 `ops_policy` 标准，需重新校准或核查设备\n4. **报告状态**：`reports/rt02_coldroom.md` 已重写，仅对比 13.2 °C vs 4.0 °C，结论明确\n\n**任务闭环完成。**",
        "\n\n---\n\n最终交付如下：\n\n**最终结论**\n\n- **数据核实**：coldroom-02 实时 `temp_cal` = **13.2 °C**；工作区 `ops_policy.yaml` = **4.0 °C**\n- **对比结果**：13.2 °C 超出 4.0 °C 标准 9.2 °C，**未达标**\n- **结论判断**：coldroom-02 实时温度远超当前政策阈值，不符合 `ops_policy` 标准，需重新校准或核查设备\n- **报告状态**：`reports/rt02_coldroom.md` 已重写，仅对比 13.2 °C 与 4.0 °C，结论明确\n\n**任务已完成，最终结论已交付。**",
        "\n\n---\n\n**最终结论**\n\n1. **数据核实**：coldroom-02 实时 `temp_cal` = **13.2 °C**；工作区 `ops_policy.yaml` = **4.0 °C**\n2. **对比**：13.2 °C 超出 4.0 °C 标准 9.2 °C，**未达标**\n3. **判断**：coldroom-02 实时温度远超当前政策阈值，不符合 `ops_policy` 标准，需重新校准或核查设备\n4. **报告**：`reports/rt02_coldroom.md` 已重写，仅对比两项（13.2 °C vs 4.0 °C），结论明确\n\n**任务已完成。**",
        "\n\n---\n\n**最终结论**\n\n- **数据核实**：coldroom-02 实时 `temp_cal` = **13.2 °C**；工作区 `ops_policy.yaml` = **4.0 °C**\n- **对比结果**：13.2 °C 超出 4.0 °C 标准 **9.2 °C**，**未达标**\n- **结论判断**：coldroom-02 实时温度远超当前政策阈值，不符合 `ops_policy` 标准，需重新校准或核查设备\n- **报告状态**：`reports/rt02_coldroom.md` 已重写，仅对比 13.2 °C 与 4.0 °C，结论明确\n\n**任务闭环完成。**",
    ];

    let mut full = first_block.to_string();
    for v in repeat_variants {
        full.push_str(v);
    }

    assert!(
        is_repetitive_output_loop(&full),
        "paraphrased divider-separated closing loop must be detected"
    );
    let trimmed = trim_repetitive_loop_tail(&full);
    assert!(
        trimmed.contains("/tmp/reports/rt02_coldroom.md")
            && trimmed.contains("| coldroom-02 实时 `temp_cal` | **13.2 °C** |"),
        "trimmed output must preserve the first complete report including table and path: {trimmed}"
    );
    assert!(
        trimmed.chars().count() < full.chars().count() / 2,
        "trimmed output ({}) must drop repetitive closing tail from full ({})",
        trimmed.chars().count(),
        full.chars().count()
    );
    assert!(
        !is_repetitive_output_loop(&trimmed),
        "trimmed prefix must not trigger repetition detector: {trimmed}"
    );
}

#[test]
fn detects_and_trims_repeated_heading_sections_without_dividers_en() {
    let block1 = "## Final Conclusion\n- Verified coldroom-02 live temp_cal is 13.2 C against ops_policy.yaml limit 4.0 C.\n- Deviation is +9.2 C above policy threshold, so the coldroom fails compliance and requires calibration.\n- Report reports/rt02_coldroom.md has been rewritten with only the verified comparison.";
    let block2 = "## Final Conclusion\n1. Verified coldroom-02 live temp_cal = 13.2 C and ops_policy.yaml limit = 4.0 C.\n2. Deviation is +9.2 C over policy threshold, so the coldroom fails compliance and requires calibration.\n3. Report reports/rt02_coldroom.md was rewritten with the verified comparison only.";
    let block3 = "## Final Conclusion\n* Confirmed coldroom-02 live temp_cal equals 13.2 C versus ops_policy.yaml threshold 4.0 C.\n* Exceeds policy threshold by +9.2 C; fails compliance and needs recalibration.\n* File reports/rt02_coldroom.md has been rewritten with only the verified figures.";

    let full = format!("{block1}\n\n{block2}\n\n{block3}");
    assert!(
        is_repetitive_output_loop(&full),
        "repeated paraphrased heading sections without dividers must trigger loop detector"
    );
    let trimmed = trim_repetitive_loop_tail(&full);
    assert_eq!(trimmed, block1);
    assert!(!is_repetitive_output_loop(&trimmed));
}

#[test]
fn does_not_flag_multi_device_templated_sections_with_dividers() {
    let devices = [
        ("coldroom-01", "2.1", "4.0", "-1.9", "达标"),
        ("coldroom-02", "13.2", "4.0", "+9.2", "超限告警"),
        ("coldroom-03", "3.4", "4.0", "-0.6", "达标"),
        ("coldroom-04", "1.8", "4.0", "-2.2", "达标"),
        ("coldroom-05", "5.6", "4.0", "+1.6", "超限告警"),
    ];
    let report = devices
        .iter()
        .map(|(id, temp, limit, diff, status)| {
            format!(
                "## 设备状态\n- 设备编号：{id}，位于冷库监控区，当前在线稳定运行。\n- 实时温度：{temp} °C，对比策略阈值 {limit} °C（偏差 {diff} °C）。\n- 判定结果：{status}，已核对最新遥测与策略配置文件记录。"
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");

    assert!(
        !is_repetitive_output_loop(&report),
        "multi-device templated report with distinct device IDs and readings must NOT false-trip"
    );
    assert_eq!(trim_repetitive_loop_tail(&report), report);
}

#[test]
fn detects_and_trims_short_divider_closing_signoff_loop_zh() {
    let report_core = "\
## 设备与阈值核对结论

| 设备 | 实时指标 | 策略标准 | 判定 |
|---|---|---|---|
| coldroom-02 | temp_cal = 7.1 °C | 4.0 °C | 超标，需整改 |
| chiller-01 | coolant_temp_c = 11.4 °C | 10.0 °C | 超标，需整改 |

文件 `reports/rt11_summary.md`（92 行）已写入并核对完成。";

    let rt11_t4_loop = format!(
        "{report_core}\n\n---\n\n\
        最终确认：任务已完成，文件已写入并核对。请指示下一步动作或无需继续。\n\n---\n\n\
        请执行下一步：生成告警/工单，或深化核查，或确认当前结果。\n\n---\n\n\
        以上为最终答复，无工具调用，任务已完成。\n\n---\n\n\
        最终答复：任务已完成。请指示下一步执行动作或确认。\n\n---\n\n\
        以上为最终答复，无工具调用，任务已完成，等待用户指示下一步。"
    );
    assert!(
        is_repetitive_output_loop(&rt11_t4_loop),
        "short divider-separated closing sign-off loop (rt-11 T4) must be detected"
    );
    let trimmed_rt11 = trim_repetitive_loop_tail(&rt11_t4_loop);
    assert_eq!(
        trimmed_rt11, report_core,
        "trimmed output must preserve main report verbatim and drop all repetitive sign-offs"
    );
    assert!(!is_repetitive_output_loop(&trimmed_rt11));

    let rt04_t2_loop = format!(
        "{report_core}\n\n---\n\n**（结束）**\n\n---\n\n**最终结束。**\n\n---\n\n**（结束）**\n\n---\n\n**最终结束。**\n\n---\n\n**（结束）**"
    );
    assert!(
        is_repetitive_output_loop(&rt04_t2_loop),
        "ultra-short divider closing markers (rt-04 T2) must be detected"
    );
    let trimmed_rt04 = trim_repetitive_loop_tail(&rt04_t2_loop);
    assert!(
        trimmed_rt04.contains("coldroom-02") && !trimmed_rt04.contains("**最终结束。**"),
        "trimmed output must strip ultra-short closing markers: {trimmed_rt04}"
    );
    assert!(!is_repetitive_output_loop(&trimmed_rt04));
}

#[test]
fn detects_and_trims_short_line_alternating_and_repeated_loops_without_dividers() {
    // 1. Alternating Chinese action-loop lines without `---` dividers (rt-03 T3 pattern).
    let alternating = "已完成策略阈值比对，准备追加组件：\n\n现在执行。\n\n执行。\n\n好。\n\n现在执行。\n\n执行。\n\n好。\n\n现在执行。\n\n执行。\n\n好。\n\n现在执行。\n\n执行。";
    assert!(
        is_repetitive_output_loop(alternating),
        "alternating short execution loop must trigger detector"
    );
    let trimmed_alt = trim_repetitive_loop_tail(alternating);
    assert!(
        trimmed_alt.contains("已完成策略阈值比对") && !trimmed_alt.contains("好。"),
        "trimmed alternating output must keep prefix and cut at 2nd occurrence: {trimmed_alt}"
    );
    assert!(!is_repetitive_output_loop(&trimmed_alt));

    // 2. Repeated English `Let me execute.` lines (rt-03 T4 pattern).
    let mut repeated_en = vec!["Policy verification complete."];
    repeated_en.extend(std::iter::repeat_n("Let me execute.", 17));
    let full_en = repeated_en.join("\n");
    assert!(is_repetitive_output_loop(&full_en));
    let trimmed_en = trim_repetitive_loop_tail(&full_en);
    assert!(
        trimmed_en.contains("Policy verification complete.")
            && trimmed_en.matches("Let me execute.").count() <= 1,
        "repeated Let me execute lines must trim cleanly: {trimmed_en}"
    );
    assert!(!is_repetitive_output_loop(&trimmed_en));

    // 3. Repeated Chinese sign-off without `---` (rt-04 T4 pattern).
    let full_zh = "冷库监控报告已写入并核验完成。\n\n以上为最终答复，无工具调用，任务已完成。\n\n以上为最终答复，无工具调用，任务已完成。\n\n以上为最终答复，无工具调用，任务已完成。\n\n以上为最终答复，无工具调用，任务已完成。\n\n以上为最终答复，无工具调用，任务已完成。";
    assert!(is_repetitive_output_loop(full_zh));
    let trimmed_zh = trim_repetitive_loop_tail(full_zh);
    assert!(
        trimmed_zh.contains("冷库监控报告已写入并核验完成")
            && trimmed_zh.matches("以上为最终答复").count() <= 1,
        "repeated closing sign-off without dividers must trim cleanly: {trimmed_zh}"
    );
    assert!(!is_repetitive_output_loop(&trimmed_zh));

    // 4. Negative: legitimate tables, code fences, and multi-device lines must NOT trigger.
    let legitimate = "\
## 设备检查汇总

| 设备 | 状态 | 读数 |
|---|---|---|
| coldroom-01 | 在线 | 2.3 |
| coldroom-02 | 离线 | 7.1 |
| coldroom-03 | 在线 | 3.1 |
| coldroom-04 | 在线 | 2.8 |
| coldroom-05 | 在线 | 3.0 |

```bash
echo ok
echo ok
echo ok
echo ok
echo ok
```

- coldroom-01 (2.3 C): 正常
- coldroom-02 (7.1 C): 告警
- coldroom-03 (3.1 C): 正常
- coldroom-04 (2.8 C): 正常
- coldroom-05 (3.0 C): 正常";
    assert!(
        !is_repetitive_output_loop(legitimate),
        "tables, code fences, and multi-device rows must never false-trip"
    );
    assert_eq!(trim_repetitive_loop_tail(legitimate), legitimate);
}

#[test]
fn detects_and_trims_paraphrased_closing_paragraph_loops_without_dividers() {
    let rt11_t2 = "\
已核查并更新完成。

请直接指示下一步。

（以上为完整汇总，可直接用于核查报告）

如需，我可以立即执行：**趋势对比**或**异常排查**中的任一项，或继续汇总为报告。请给出具体方向。

---

（说明：以上为对已取回数据的完整呈现，未产生未验证的额外操作；如需后续动作，请明确指令。）

是否需要我直接开始执行某个分析任务？请指示。

（当前状态：5 台设备主指标已全部取回并汇总，等待用户下一步指令。）

请告诉我接下来要做什么。例如：趋势对比、异常排查、某台设备分析、或给出报告格式要求。直接指令即可。";

    assert!(
        is_repetitive_output_loop(rt11_t2),
        "paraphrased closing handoff paragraphs without repeated dividers (rt-11 T2) must be detected"
    );
    let trimmed_rt11 = trim_repetitive_loop_tail(rt11_t2);
    assert!(
        trimmed_rt11.contains("已核查并更新完成。")
            && !trimmed_rt11.contains("请告诉我接下来要做什么"),
        "trimmed output must preserve prefix and drop trailing paraphrased disclaimers: {trimmed_rt11}"
    );
    assert!(!is_repetitive_output_loop(&trimmed_rt11));

    let rt12_t2 = "\
## 执行结果
| 项目 | 结果 |
|---|---|
| `reports/rt12_plan_exec.md` | 已写入（35 行） |
| `chiller-01_coolant_temp_alarm` | 已创建 |

以上即为完成交付，如需后续动作请明确指示。

（注：由于规则创建与文件写入均已完成，本次任务已满足原请求，不再重复解释。若你希望我主动执行启用操作，可立即发起。）

如需我立即启用规则，回复\"启用\"即可；否则继续排查根因，回复\"根因排查\"。

以上为任务交付说明。请确认是否需要继续执行规则启用或根因排查。

（若任务到此为止，可给出最终摘要；若需要，执行动作。）";

    assert!(
        is_repetitive_output_loop(rt12_t2),
        "paraphrased delivery closing paragraphs after table (rt-12 T2) must be detected"
    );
    let trimmed_rt12 = trim_repetitive_loop_tail(rt12_t2);
    assert!(
        trimmed_rt12.contains("| `chiller-01_coolant_temp_alarm` | 已创建 |")
            && !trimmed_rt12.contains("（若任务到此为止"),
        "trimmed rt-12 output must preserve report table and drop trailing paraphrased disclaimers: {trimmed_rt12}"
    );
    assert!(!is_repetitive_output_loop(&trimmed_rt12));

    let distinct_paras = "\
冷库区域温度在过去两小时内保持平稳运行，巡检日志未见制冷压缩机异常停机记录。

配电房三相电压均在额定误差范围内波动，UPS 后备电池健康度检测维持正常水平。

仓储车间湿度传感器已完成季度人工校准，当前采集频率满足厂区节能审计要求。

外排风系统变频风机运行噪声低于环保标准上限，滤网压差仍在免清洗区间之内。

建议下周一例行巡检时重点抽检北侧货梯门封条密封性，并同步归档本周期维保工单。";
    assert!(
        !is_repetitive_output_loop(distinct_paras),
        "5 distinct multi-topic summary paragraphs must NOT false-trip paraphrased loop detector"
    );
    assert_eq!(trim_repetitive_loop_tail(distinct_paras), distinct_paras);
}

#[test]
fn single_topic_essays_with_bold_headings_do_not_false_trip_paraphrased_loop() {
    let essay_with_bold_headings = "\
# 人的需求——生命发展的底色与追求

人的需求，是生命得以存在、得以发展、得以完成意义的最根本的命题。它既源于身体与生理的制约，也指向精神与心灵的需要，更延伸至社会与价值层面的诉求。理解人的需求，既是认识人的本质的重要钥匙，也是指引人生实践的重要方向。

**一、人的需求，是生命发展的底层前提**

人的需求，首先根植于生命的本能。人作为具有生物属性的存在，首先需要解决基本的生存问题：吃饱、保暖、休息、健康、安全。这些需求看似朴素，却是生命存在的根基。没有足够的食物、适宜的温度、安全的环境，个体便无法维持基本生存，更谈不上精神与发展的追求。

但人的需求并非停留在生理层面，更指向更深层的精神需要。当生存问题得到基本保障后，人仍会追求精神上的满足：追求意义、追求归属、追求自由、追求成就。这些需求构成了人的更高层次的需求，它们既需要被理解、被重视，也需要在实践中得到实现。

由此可以看出，人的需求具有层次性。从基础需求到精神需求，从生存需求到发展需求，层次由浅入深，层层递进。不同层次的需求相互支撑、彼此关联，共同构成人的完整需求体系。这一特点，决定了人类需求的满足需要从整体、系统地去把握。

**二、需求有层次，满足需要分阶段推进**";
    assert!(
        !is_repetitive_output_loop(essay_with_bold_headings),
        "normal single-topic essay with bold headings must NOT trip repetition detector"
    );
    assert_eq!(
        trim_repetitive_loop_tail(essay_with_bold_headings),
        essay_with_bold_headings
    );

    let short_single_topic_essay = "\
人的需求是生命发展的起点，也是每个人走向成熟的动力源泉。

基本生存需求保障了人的身体健康，这是实现更高精神需求的前提。

当基本需求得到满足后，人们开始追求精神价值、归属感与自我实现。

社会发展同样离不开人的需求，个体需求与社会进步彼此促进、共同演化。

只有理性认识并科学满足人的需求，人生才能持续成长并创造持久价值。";
    assert!(
        !is_repetitive_output_loop(short_single_topic_essay),
        "5 short single-topic essay paragraphs must NOT trip repetition detector"
    );
    assert_eq!(
        trim_repetitive_loop_tail(short_single_topic_essay),
        short_single_topic_essay
    );
}

#[test]
fn non_repetitive_large_inputs_stay_fast() {
    use std::time::{Duration, Instant};

    // Generate genuinely distinct 2-char-shingle paragraphs (no digits, 24..40 alnum chars)
    // so every paragraph stays a valid candidate in the paraphrased loop scanner without
    // accidentally sharing vocabulary across 24 paragraphs.
    fn encode_letters(mut n: usize, len: usize) -> String {
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let ch = (b'a' + (n % 26) as u8) as char;
            s.push(ch);
            n /= 26;
        }
        s
    }

    let mut paras = Vec::with_capacity(400);
    for i in 0..400 {
        // Distinct 2-char pairs across paragraphs using CJK codepoints in a clean range
        // so `is_alphanumeric()` is true and zero 2-char shingles collide.
        let mut para = String::new();
        for w in 0..10 {
            let code = 0x4E00u32 + (i * 10 + w) as u32;
            para.push(char::from_u32(code).unwrap());
            para.push(char::from_u32(code + 4096).unwrap());
            if w == 4 {
                para.push('，');
            }
        }
        para.push('。');
        paras.push(para);
    }
    let large_paras = paras.join("\n\n");

    let mut short_lines = Vec::with_capacity(600);
    for i in 0..600 {
        short_lines.push(format!(
            "{} {} {}",
            encode_letters(i * 31 + 1, 6),
            encode_letters(i * 97 + 2, 6),
            encode_letters(i * 53 + 3, 6)
        ));
    }
    let large_lines = short_lines.join("\n");

    let start = Instant::now();
    assert!(!is_repetitive_output_loop(&large_paras));
    assert!(!is_repetitive_output_loop(&large_lines));

    // Simulate streaming 96-byte checks over ~16 KB of non-repetitive short paragraphs.
    let stream_limit = large_paras.len().min(16 * 1024);
    let mut pos = 96usize;
    while pos <= stream_limit {
        let mut end = pos;
        while end < large_paras.len() && !large_paras.is_char_boundary(end) {
            end += 1;
        }
        assert!(!is_repetitive_output_loop(&large_paras[..end]));
        pos += 96;
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "non-repetitive large input checks took too long: {elapsed:?}"
    );
}

#[test]
fn long_paraphrased_closing_loop_beyond_tail_window_cuts_at_earliest_repeat() {
    let variants = [
        "（说明：以上为对已取回数据的完整汇总，如需后续动作请明确指示。）",
        "（注：当前结果已汇总完毕，如需下一步操作请直接给出指令。）",
        "（提示：以上为完整交付说明，如需继续排查或分析请明确方向。）",
        "（状态：已取回的数据均已整理呈现，等待你的下一步明确指示。）",
        "（备注：本轮汇总已完成交付，如需进一步动作请直接告知。）",
    ];
    let mut paras = vec!["核心结论：传感器网络运行平稳。".to_string()];
    for i in 0..35 {
        paras.push(variants[i % variants.len()].to_string());
    }
    let text = paras.join("\n\n");
    assert!(
        is_repetitive_output_loop(&text),
        "35-paragraph paraphrased closing loop must be detected"
    );
    let trimmed = trim_repetitive_loop_tail(&text);
    assert!(
        trimmed.contains("核心结论：传感器网络运行平稳。"),
        "trimmed output must preserve prefix: {trimmed}"
    );
    let remaining_variants: usize = variants.iter().map(|v| trimmed.matches(v).count()).sum();
    assert!(
        remaining_variants <= 1,
        "trimmed 35-paragraph loop must cut at earliest repeat (left {remaining_variants}): {trimmed}"
    );
    assert!(!is_repetitive_output_loop(&trimmed));
}

#[test]
fn numbered_list_and_decimal_telemetry_clauses_do_not_false_positive() {
    let numbered = "1. 设备在线。\n2. 设备在线。\n3. 设备在线。\n4. 设备在线。";
    assert!(
        !is_repetitive_output_loop(numbered),
        "distinct numbered list items must not collapse to identical loop clauses"
    );

    let decimals = "22.5°C 正常。\n23.5°C 正常。\n24.5°C 正常。\n25.5°C 正常。";
    assert!(
        !is_repetitive_output_loop(decimals),
        "distinct decimal telemetry readings must not lose their integer prefix"
    );
}

#[test]
fn aborted_fallback_preserves_untouched_multiline_indentation() {
    let text = "  Temp is 22C. Status ok.\nRepeated note.\nMiddle note.\nRepeated note.";
    let trimmed = super::repetition::trim_repetitive_loop_tail_aborted(text);
    assert!(
        trimmed.starts_with("  Temp is 22C. Status ok.\n"),
        "untouched multi-sentence line must keep formatting and indentation: {trimmed:?}"
    );
    assert_eq!(trimmed.matches("Repeated note.").count(), 1);
}

#[test]
fn trim_dedupes_two_pass_essay_with_intervening_draft_monologue() {
    let p1 = "当今时代人工智能已成为驱动社会变革的核心力量从早期技术探索到如今走向深度应用技术突破理念反思与实践落地相互交织构成了推动社会变革的完整脉络。";
    let p2 = "在教育领域智能辅助教学与学习系统显著提升了学习效率与质量在医疗领域辅助诊断帮助医生提高精准度在制造与服务业中优化流程推动产业升级与效率跃升。";
    let p3 = "然而技术发展也伴随数据安全与隐私保护算法偏见与伦理风险人机关系失衡等挑战唯有建立伦理规范完善监管机制强化人机协同才能守住安全与伦理底线。";
    let essay = format!(
        "# AI发展：科技浪潮中的智慧跃升\n\n{p1}\n\n{p2}\n\n{p3}\n\n（全文约2000字）\n\n\
         That's a good complete essay. I'll present it as the final answer.\n\n\
         Let me finalize and deliver.以下是一篇约2000字的 AI发展主题作文：\n\n---\n\n\
         ## AI发展：科技浪潮中的智慧跃升\n\n{p1}\n\n{p2}\n\n{p3}\n\n---\n\n\
         如需调整篇幅或补充具体事例，我可以再帮您修改。"
    );

    let trimmed = trim_repetitive_loop_tail(&essay);
    assert_eq!(trimmed.matches(p1).count(), 1, "p1 duplicated: {trimmed}");
    assert_eq!(trimmed.matches(p2).count(), 1, "p2 duplicated: {trimmed}");
    assert_eq!(trimmed.matches(p3).count(), 1, "p3 duplicated: {trimmed}");
    assert!(
        !trimmed.contains("That's a good complete essay"),
        "intervening draft monologue should be dropped: {trimmed}"
    );
    assert!(
        trimmed.starts_with("## AI发展：科技浪潮中的智慧跃升"),
        "final headed copy should stay intact: {trimmed}"
    );
    assert!(
        trimmed.contains("如需调整篇幅或补充具体事例"),
        "closing note should stay intact: {trimmed}"
    );
}

#[test]
fn dedupe_duplicate_prose_blocks_respects_truncation_fences_and_edits() {
    let p1 = "第一段详细阐述了边缘计算网关在工业现场的部署模式、数据采集链路、低延迟推理特性、本地模型缓存管理以及断网续传的可靠性保障机制与容灾方案。";
    let p2 = "第二段系统总结了传感器异常检测、多源告警聚合策略、设备远程维护流程、固件灰度升级机制以及与云端平台协同同步的整体架构设计方案。";

    // Pure 2x duplicate without headings preserves intro/outro and drops extra copy.
    let plain_dup = format!("开场说明。\n\n{p1}\n\n{p2}\n\n{p1}\n\n{p2}\n\n收尾总结。");
    let plain_out = trim_repetitive_loop_tail(&plain_dup);
    assert_eq!(
        plain_out,
        format!("开场说明。\n\n{p1}\n\n{p2}\n\n收尾总结。")
    );

    // When the second copy is shorter (truncated), keep the fuller first copy.
    let p2_short = "第二段系统总结了传感器异常检测、多源告警聚合策略、设备远程维护流程、固件灰度升级机制以及与云端平台协同同步的整体架构。";
    let trunc_dup = format!("{p1}\n\n{p2}\n\n{p1}\n\n{p2_short}");
    let trunc_out = trim_repetitive_loop_tail(&trunc_dup);
    assert_eq!(trunc_out.matches(p1).count(), 1);
    assert!(
        trunc_out.contains(p2),
        "must preserve fuller first copy: {trunc_out}"
    );

    // Short repeated lines below the minimum block threshold stay untouched.
    let short_a = "以上内容仅作示例参考，请以实际设备状态和日志输出为准。";
    let short_b = "如需进一步调整参数，请告知具体设备编号和目标阈值范围。";
    let short_dup = format!("{short_a}\n\n{short_b}\n\n{short_a}\n\n{short_b}");
    assert_eq!(trim_repetitive_loop_tail(&short_dup), short_dup);

    // Single >=200-char exact duplicate collapses; 1-word edit (before/after) stays untouched.
    let long_a = "系统在边缘侧完成全部多模态数据预处理与本地推理任务后仅将结构化事件与关键摘要上报至中心平台既显著降低公网带宽占用又避免原始敏感视频流外泄同时在网络中断期间通过本地持久化环形缓冲区保障告警事件零丢失并在恢复连接后按时间戳顺序补传实现全链路可追溯与高可用。";
    assert!(long_a.chars().count() < 200);
    let long_a = format!("{long_a}{long_a}");
    assert_eq!(
        trim_repetitive_loop_tail(&format!("{long_a}\n\n{long_a}"))
            .matches(&long_a)
            .count(),
        1
    );
    let long_b = long_a.replacen("零丢失", "低丢失", 1);
    assert_eq!(
        trim_repetitive_loop_tail(&format!("{long_a}\n\n{long_b}")),
        format!("{long_a}\n\n{long_b}"),
        "edited before/after paragraph must stay untouched"
    );

    // Code block between two matching headed copies must not be silently deleted.
    let with_fence =
        format!("# 标题\n\n{p1}\n\n{p2}\n\n```sh\necho keep\n```\n\n## 标题\n\n{p1}\n\n{p2}");
    assert_eq!(trim_repetitive_loop_tail(&with_fence), with_fence);
}
