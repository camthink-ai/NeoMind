// ---------------------------------------------------------------------------
// "List-only dead end" detection helpers
// ---------------------------------------------------------------------------

/// Action verbs (in Chinese and English) that indicate the user wants a mutation,
/// not just a query. When the original user message contains these but all executed
/// tool calls were read-only (list/get/latest/history), we detect a "list-only dead end"
/// and inject a forced continuation prompt.
const ACTION_VERBS: &[&str] = &[
    // Chinese
    "创建",
    "新建",
    "删除",
    "控制",
    "启用",
    "禁用",
    "启动",
    "停止",
    "更新",
    "修改",
    "开启",
    "关闭",
    "打开",
    "发送",
    "写入",
    "分享",
    "安装",
    "卸载",
    "移除",
    "批量启用",
    "批量删除",
    "批量创建",
    "全部启动",
    "添加",
    "替换",
    "绑定",
    "巡检",
    "接入",
    // English
    "create",
    "delete",
    "control",
    "enable",
    "disable",
    "start",
    "stop",
    "update",
    "turn on",
    "turn off",
    "switch",
    "send",
    "write",
    "share",
    "install",
    "uninstall",
    "remove",
    "add",
    "replace",
    "bind",
    "connect",
    "onboard",
];

/// Instructional-question shapes ("如何创建设备？", "how do I create a
/// device?"). These CONTAIN action verbs but ask for an explanation — no
/// action is being requested, so the turn-end completeness note must not
/// label a correct explanatory answer as "the requested action was NOT
/// executed", and the list-only coercion must not demand a phantom command.
/// Same over-broad-pattern family as the 2026-10-20 narration incident.
/// Deliberately narrow: genuine requests phrased as questions ("你能帮我
/// 创建吗？", "can you create…") do NOT match and still trigger the guards.
const INSTRUCTIONAL_QUESTION_PATTERNS: &[&str] = &[
    "如何",
    "怎么",
    "怎样",
    "该如何",
    "为什么",
    "什么是",
    "是什么",
    "如何才能",
    "请解释",
    "请说明",
    "请分析",
    "请设计",
    "如何设计",
    "怎么排查",
    "如何排查",
    "how do i",
    "how do you",
    "how should",
    "how would",
    "how to",
    "how can i",
    "how does",
    "what is",
    "what's",
    "what causes",
    "what are the likely causes",
    "why does",
    "why can't",
    "why cannot",
    "explain",
];

/// True when `c` is an ASCII word constituent (letter/digit/underscore).
fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Find all occurrences of `needle` in `haystack`, enforcing ASCII word
/// boundaries when `needle` is ASCII (so `add` never hits `address`/`padding`,
/// `start` never hits `startup`/`restart`). CJK needles collect every substring
/// occurrence so an excluded first mention ("已安装") never hides a genuine
/// write verb later in the sentence ("并安装weather").
fn find_all_action_verb_positions(haystack: &str, needle: &str) -> Vec<usize> {
    let mut positions = Vec::new();
    if needle.is_empty() {
        return positions;
    }
    let ascii_needle = needle.is_ascii();
    let step = needle.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    let mut search_from = 0usize;
    while search_from < haystack.len() {
        let Some(rel) = haystack[search_from..].find(needle) else {
            break;
        };
        let pos = search_from + rel;
        if !ascii_needle {
            positions.push(pos);
            search_from = pos + step;
            continue;
        }
        let before_ok = pos == 0
            || !haystack[..pos]
                .chars()
                .next_back()
                .is_some_and(is_ascii_word_char);
        let after = pos + needle.len();
        let after_ok = after >= haystack.len()
            || !haystack[after..]
                .chars()
                .next()
                .is_some_and(is_ascii_word_char);
        if before_ok && after_ok {
            positions.push(pos);
        }
        search_from = pos + step;
    }
    positions
}

fn find_action_verb(haystack: &str, needle: &str) -> Option<usize> {
    find_all_action_verb_positions(haystack, needle)
        .into_iter()
        .next()
}

/// Chinese completed-aspect / interrogative prefixes that demote a verb to
/// a status description ("已安装", "是否启用", "有没有绑定").
const ZH_COMPLETED_PREFIXES: &[&str] = &[
    "已经",
    "已",
    "曾",
    "是否",
    "有没有",
    "有无",
    "能否",
    "可否",
    "是不是",
];

/// Noun/compound suffixes that turn a verb into a noun phrase
/// ("安装路径", "更新日志", "创建时间", "控制面板").
const ZH_NOUN_SUFFIXES: &[&str] = &[
    "路径", "日志", "时间", "状态", "列表", "链接", "按钮", "面板", "说明", "记录", "历史", "信息",
    "详情", "名称", "方式", "方法", "逻辑", "方案", "策略", "架构", "原理", "协议", "指南", "设计",
    "流程", "规范", "回路", "机制", "模式", "教程", "文档", "步骤", "概念", "差异", "区别", "对比",
];

/// Clause punctuation that terminates lookback for Chinese completed-aspect
/// prefixes (so `"已连接，请删除"` does not leak `"已"` across `，`).
fn is_clause_punctuation(c: char) -> bool {
    matches!(c, '，' | '。' | '；' | ',' | ';' | '.' | '\n')
}

/// True when the Chinese verb at `verb_pos` is a completed-aspect /
/// interrogative status mention or a noun-compound, not a write request.
fn chinese_verb_is_non_action(msg: &str, verb: &str, verb_pos: usize) -> bool {
    if verb.chars().any(|c| c.is_ascii()) {
        return false;
    }
    let prefix = &msg[..verb_pos];
    // Stop lookback at the most recent clause boundary punctuation.
    let clause_start = prefix
        .char_indices()
        .rev()
        .find(|(_, c)| is_clause_punctuation(*c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let clause_prefix = &prefix[clause_start..];
    // Look back up to 6 chars within the current clause for aspect/question markers.
    let lookback_start = clause_prefix
        .char_indices()
        .rev()
        .nth(5)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let lookback = &clause_prefix[lookback_start..];
    if ZH_COMPLETED_PREFIXES.iter().any(|p| lookback.contains(p)) {
        return true;
    }
    let after = &msg[verb_pos + verb.len()..];
    ZH_NOUN_SUFFIXES.iter().any(|s| after.starts_with(s))
}

/// True when an English action verb is clearly used as a hardware/network noun
/// or descriptive topology verb (e.g. `"managed switch"`, `"Both connect"`,
/// `"control logic"`), rather than a user imperative to mutate NeoMind.
fn english_verb_is_non_action(msg_lower: &str, verb: &str, verb_pos: usize) -> bool {
    let prefix = &msg_lower[..verb_pos];
    let after = &msg_lower[verb_pos + verb.len()..];
    match verb {
        "switch" => {
            const SWITCH_MODIFIERS: &[&str] = &[
                "a ",
                "an ",
                "the ",
                "l2 ",
                "l3 ",
                "layer-2 ",
                "layer-3 ",
                "layer 2 ",
                "layer 3 ",
                "poe ",
                "network ",
                "ethernet ",
                "managed ",
                "unmanaged ",
                "core ",
                "access ",
                "aggregation ",
            ];
            const SWITCH_NOUN_FOLLOWS: &[&str] = &[
                " port",
                " vlan",
                " trunk",
                " config",
                " routing",
                " backplane",
                " fabric",
            ];
            SWITCH_MODIFIERS.iter().any(|m| prefix.ends_with(m))
                || SWITCH_NOUN_FOLLOWS.iter().any(|f| after.starts_with(f))
        }
        "connect" => {
            const SUBJECTS: &[&str] = &[
                "both ", "devices ", "cameras ", "they ", "sensors ", "clients ", "nodes ",
            ];
            SUBJECTS.iter().any(|s| prefix.ends_with(s))
        }
        "control" => {
            const NOUN_FOLLOWS: &[&str] = &[
                " logic",
                " loop",
                " strategy",
                " architecture",
                " system",
                " panel",
                " cabinet",
                " theory",
                " algorithm",
                " interlock",
            ];
            NOUN_FOLLOWS.iter().any(|f| after.starts_with(f))
        }
        _ => false,
    }
}

fn is_engineering_consulting_without_platform_target(msg_lower: &str) -> bool {
    const ENGINEERING_Q_MARKERS: &[&str] = &[
        "how do you",
        "how should we",
        "how would you",
        "what are the likely causes",
        "what causes",
        "how to troubleshoot",
        "请解释",
        "请分析",
        "如何排查",
        "怎么排查",
        "该如何设计",
    ];
    const NEOMIND_TARGETS: &[&str] = &[
        "neomind",
        "dashboard",
        "widget",
        "rule",
        "agent",
        "extension",
        "channel",
        "connector",
        "仪表盘",
        "规则",
        "扩展",
        "渠道",
        "连接器",
        "设备类型",
        "智能体",
        "工作流",
    ];
    ENGINEERING_Q_MARKERS.iter().any(|m| msg_lower.contains(m))
        && !NEOMIND_TARGETS.iter().any(|t| msg_lower.contains(t))
}

/// True when an action verb at `verb_pos` is under an immediate negation
/// ("不要修改", "don't update", "without changing"). Used so read-only asks
/// that mention a forbidden mutation do not trip turn-end completeness notes
/// (L3 Spark: "只读查询，不要修改配置").
fn action_verb_is_negated(msg_lower: &str, verb_pos: usize) -> bool {
    // Walk back up to 16 Unicode scalars so longer prefaces still count
    // ("不要对任何仪表盘做修改", "don't touch any of the settings").
    let prefix = &msg_lower[..verb_pos];
    let start = prefix
        .char_indices()
        .rev()
        .nth(15)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let window = &prefix[start..];
    window.contains("不要")
        || window.contains("别动")
        || window.contains("别")
        || window.contains("勿")
        || window.contains("无需")
        || window.contains("不用")
        || window.contains("禁止")
        || window.contains("不做任何")
        || window.contains("不做")
        || window.contains("不可")
        || window.contains("不应")
        || window.contains("没有")
        || window.contains("未")
        || window.contains("没")
        || window.contains("只读")
        || window.contains("don't ")
        || window.contains("do not ")
        || window.contains("dont ")
        || window.contains("without ")
        || window.contains("never ")
        || window.contains("no changes")
        || window.contains("read-only")
        || window.contains("readonly")
        || window.contains("don't touch")
        || window.contains("do not touch")
        || window.contains("not to ")
}

/// Check if the user message requests a mutation/action (not just a query).
///
/// Position-sensitive: instructional markers only demote a message from
/// REQUEST to QUESTION when they LEAD the first action verb ("如何创建…",
/// "how do I create…"). The same words AFTER the verb are filler inside a
/// genuine request ("帮我删除这个设备，不知道怎么操作") and must not
/// silence the guard.
///
/// Negation-aware: a message whose ONLY action verbs are negated
/// ("不要修改配置", "don't update anything") is treated as non-action. A
/// mixed request ("创建设备，不要修改配置") still requires action because
/// the un-negated verb remains.
///
/// Morphology-aware (Stage 1): English verbs need word boundaries; Chinese
/// completed-aspect / noun-suffix forms (`已安装`, `安装路径`) are excluded.
pub(crate) fn user_message_requires_action(msg: &str) -> bool {
    let msg_lower = msg.to_lowercase();
    let verb_hits: Vec<(usize, &'static str)> = ACTION_VERBS
        .iter()
        .flat_map(|v| {
            find_all_action_verb_positions(&msg_lower, v)
                .into_iter()
                .map(move |pos| (pos, *v))
        })
        .collect();
    let Some(&(first_verb_pos, _)) = verb_hits.iter().min_by_key(|(pos, _)| *pos) else {
        return false;
    };
    if INSTRUCTIONAL_QUESTION_PATTERNS
        .iter()
        .filter_map(|p| msg_lower.find(p))
        .any(|pos| pos < first_verb_pos)
    {
        return false;
    }
    // Extra interrogative / hypothetical English shapes that often wrap a
    // past-looking verb ("is the extension installed?", "what if I delete…").
    const EXTRA_QUESTION_PREFIXES: &[&str] = &[
        "is the ",
        "is it ",
        "are the ",
        "are there ",
        "did it ",
        "did you ",
        "what if ",
        "what happens if ",
        "would it ",
        "can i safely ",
    ];
    if EXTRA_QUESTION_PREFIXES
        .iter()
        .filter_map(|p| msg_lower.find(p))
        .any(|pos| pos < first_verb_pos)
    {
        return false;
    }
    if is_engineering_consulting_without_platform_target(&msg_lower) {
        return false;
    }
    verb_hits.into_iter().any(|(pos, verb)| {
        !action_verb_is_negated(&msg_lower, pos)
            && !chinese_verb_is_non_action(&msg_lower, verb, pos)
            && !english_verb_is_non_action(&msg_lower, verb, pos)
    })
}

/// Structured delivery status returned by `device control` API / CLI responses.
///
/// Mirrors `neomind_devices::service::CommandDelivery` JSON encoding:
/// - `{"adapter_accepted": {"adapters": N}}` (object)
/// - `"extension_accepted"` (string)
/// - `"device_acknowledged"` (string)
/// - `"physical_effect_verified"` (string, reserved)
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandDeliveryState {
    AdapterAccepted { adapters: u32 },
    ExtensionAccepted,
    DeviceAcknowledged,
    PhysicalEffectVerified,
}

/// Parsed structured delivery receipt extracted from a tool result payload.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandDeliveryReceipt {
    pub device_id: Option<String>,
    pub command: Option<String>,
    pub delivery: CommandDeliveryState,
    pub delivery_note: Option<String>,
}

/// True for calendar-like tokens (`2026-11-24`, `2026/11/24`) that must not be
/// treated as device ids by the display_url source gate.
fn looks_like_date_token(token: &str) -> bool {
    let sep = if token.contains('-') {
        '-'
    } else if token.contains('/') {
        '/'
    } else {
        return false;
    };
    let parts: Vec<&str> = token.split(sep).collect();
    if parts.len() != 3 {
        return false;
    }
    let (y, m, d) = (parts[0], parts[1], parts[2]);
    y.len() == 4
        && y.chars().all(|c| c.is_ascii_digit())
        && (1..=2).contains(&m.len())
        && m.chars().all(|c| c.is_ascii_digit())
        && (1..=2).contains(&d.len())
        && d.chars().all(|c| c.is_ascii_digit())
}

/// Device-ish ids mentioned in user text (heuristic for write-target binding).
pub fn extract_user_device_targets(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
        let t = token.trim();
        if t.len() < 4 || t.len() > 64 {
            continue;
        }
        let has_digit = t.chars().any(|c| c.is_ascii_digit());
        if !has_digit {
            continue;
        }
        if looks_like_date_token(t) || looks_like_non_device_numeric_token(t) {
            continue;
        }
        if !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    }
    out
}

fn looks_like_non_device_numeric_token(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    // 4-digit calendar year (e.g. "2026" from "2026年")
    if lower.len() == 4
        && lower.chars().all(|c| c.is_ascii_digit())
        && let Ok(year) = lower.parse::<u16>()
        && (1900..=2100).contains(&year)
    {
        return true;
    }
    // Resolution tokens like "1080p", "720p", "2160p", "800x600", "1920x1080"
    if let Some(num) = lower.strip_suffix('p')
        && !num.is_empty()
        && num.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    if let Some((w, h)) = lower.split_once('x')
        && !w.is_empty()
        && !h.is_empty()
        && w.chars().all(|c| c.is_ascii_digit())
        && h.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    // Unit-suffixed measurements like "5000ms", "100kb", "10mb", "3600s", "50hz"
    for suffix in [
        "ms", "sec", "min", "kb", "mb", "gb", "tb", "hz", "khz", "mhz", "kw", "mw",
    ] {
        if let Some(num) = lower.strip_suffix(suffix)
            && !num.is_empty()
            && num.chars().all(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

/// Send/display **destinations** from user text (the device being written to).
///
/// "把 A 照片发到 B" → only B. Source device A must not inherit write confirmation.
/// Status queries like "B 显示了吗" fall back to all mentioned ids when no
/// explicit destination cue is present.
pub fn extract_send_destinations(text: &str) -> Vec<String> {
    const CUES: &[&str] = &[
        "发送到",
        "发送给",
        "推送到",
        "发到",
        "传到",
        "显示到",
        "显示在",
        "展示到",
        "展示在",
        "发给",
        " to ",
        " onto ",
    ];
    let mut dests = Vec::new();
    let lower = text.to_ascii_lowercase();
    for cue in CUES {
        let cue_lower = cue.to_ascii_lowercase();
        let mut search = lower.as_str();
        let mut base = 0usize;
        while let Some(rel) = search.find(&cue_lower) {
            let abs = base + rel + cue_lower.len();
            let after = text.get(abs..).unwrap_or("");
            for id in extract_user_device_targets(after) {
                if !dests.iter().any(|x| x == &id) {
                    dests.push(id);
                }
            }
            base = abs;
            search = lower.get(base..).unwrap_or("");
        }
    }
    if !dests.is_empty() {
        return dests;
    }
    extract_user_device_targets(text)
}

/// Device id attributed inside a tool body (receipt target), if any.
pub fn extract_receipt_device_id(body: &str) -> Option<String> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        for key in ["device_id", "id", "device"] {
            if let Some(id) = v
                .get("data")
                .and_then(|d| d.get(key))
                .and_then(|x| x.as_str())
                .or_else(|| v.get(key).and_then(|x| x.as_str()))
            {
                let id = id.trim();
                if id.len() >= 4 {
                    return Some(id.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
fn parse_delivery_value(val: &serde_json::Value) -> Option<CommandDeliveryState> {
    match val {
        serde_json::Value::String(s) => match s.as_str() {
            "extension_accepted" => Some(CommandDeliveryState::ExtensionAccepted),
            "device_acknowledged" => Some(CommandDeliveryState::DeviceAcknowledged),
            "physical_effect_verified" => Some(CommandDeliveryState::PhysicalEffectVerified),
            "adapter_accepted" => Some(CommandDeliveryState::AdapterAccepted { adapters: 1 }),
            _ => None,
        },
        serde_json::Value::Object(map) => {
            if let Some(inner) = map.get("adapter_accepted") {
                let adapters = inner
                    .get("adapters")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32)
                    .unwrap_or(1);
                return Some(CommandDeliveryState::AdapterAccepted { adapters });
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
fn extract_delivery_receipt_from_json(v: &serde_json::Value) -> Option<CommandDeliveryReceipt> {
    let payload = v
        .get("data")
        .filter(|d| d.get("delivery").is_some())
        .or_else(|| v.get("delivery").map(|_| v))?;
    let delivery = parse_delivery_value(payload.get("delivery")?)?;
    let device_id = payload
        .get("device_id")
        .or_else(|| payload.get("id"))
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let command = payload
        .get("command")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let delivery_note = payload
        .get("delivery_note")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(CommandDeliveryReceipt {
        device_id,
        command,
        delivery,
        delivery_note,
    })
}

/// Parse a `CommandDeliveryReceipt` from a raw tool result string (handling
/// shell wrapper `{"exit_code":0,"stdout":"{...}"}`, API wrapper `{"data":{...}}`,
/// and direct JSON payloads).
#[cfg(test)]
pub(crate) fn parse_command_delivery_from_tool_result(raw: &str) -> Option<CommandDeliveryReceipt> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    if let Some(stdout) = v.get("stdout").and_then(|s| s.as_str())
        && let Ok(inner) = serde_json::from_str::<serde_json::Value>(stdout.trim())
        && let Some(receipt) = extract_delivery_receipt_from_json(&inner)
    {
        return Some(receipt);
    }
    extract_delivery_receipt_from_json(&v)
}

/// Whether a `successful_mutations` entry represents a local scratch file write
/// (`file_write` / `file_edit`) rather than a NeoMind platform state mutation.
pub(crate) fn is_local_file_mutation_record(entry: &str) -> bool {
    entry == "file_write"
        || entry.starts_with("file_write ")
        || entry == "file_edit"
        || entry.starts_with("file_edit ")
}

/// Whether the user requested an action that was NOT yet delivered by any
/// matching mutation (already-delivered mutations return `false` so turn policy
/// does not force another tool round).
pub(crate) fn is_action_undelivered_with_results(
    user_message: &str,
    _executed_commands: &[&str],
    successful_mutations: &[String],
    tool_results: &[(String, String)],
) -> bool {
    if !user_message_requires_action(user_message) {
        return false;
    }
    if crate::agent::user_requested_no_execution(user_message) {
        return false;
    }
    let (domain, action) = extract_action_parts(user_message);
    if domain.is_empty() {
        return false;
    }
    if successful_mutations
        .iter()
        .any(|c| mutation_satisfies_action_for_user(c, domain, action, user_message))
    {
        return false;
    }
    // Suppress when the turn intentionally paused for safety confirmation or
    // when a probe confirmed the target resource does not exist (ignoring
    // local scratch `file_write`/`file_edit` entries that don't alter platform state).
    let has_platform_mutation = successful_mutations
        .iter()
        .any(|m| !is_local_file_mutation_record(m));
    if !has_platform_mutation && !tool_results.is_empty() {
        fn contains_resource_not_found(lower: &str) -> bool {
            for (idx, _) in lower.match_indices("not found") {
                let prefix = &lower[..idx];
                if prefix.ends_with("command ") {
                    continue;
                }
                let line_start = prefix
                    .rfind(['\n', '"'])
                    .map(|p| p + 1)
                    .into_iter()
                    .chain(prefix.rfind("\\n").map(|p| p + 2))
                    .max()
                    .unwrap_or(0);
                let seg = prefix[line_start..].trim();
                if seg.ends_with(':')
                    && let Some((prog, _)) = seg.split_once(':')
                {
                    let bin = prog.trim().rsplit('/').next().unwrap_or("");
                    if matches!(bin, "sh" | "dash" | "ash" | "ksh" | "busybox") {
                        continue;
                    }
                }
                return true;
            }
            false
        }

        let intentionally_blocked_or_missing = tool_results.iter().any(|(_, raw)| {
            let lower = raw.to_ascii_lowercase();
            lower.contains("confirmation required:")
                || contains_resource_not_found(&lower)
                || lower.contains("notfound")
                || lower.contains("does not exist")
                || lower.contains("404 not found")
                || lower.contains("invalid rule id")
                || lower.contains("invalid device id")
                || raw.contains("不存在")
        });
        if intentionally_blocked_or_missing {
            return false;
        }
    }
    true
}

/// Action classes in the shared hint/mutation vocabulary. One table, two
/// consumers: `extract_action_parts` (what did the user ask for) and
/// `mutation_satisfies_action` (did a successful command deliver it).
///
/// - message keywords: the old first-match chain verbatim, in the same
///   order — class priority IS table position;
/// - subcommand tokens: a CLI subcommand DELIVERS the class when any
///   hyphen-token of its name equals one of these (`add-components` → add,
///   `write-metric` → write/send, `channel-create` → create).
const ACTION_CLASSES: &[(&str, &[&str], &[&str])] = &[
    // 接入/connect/onboard: guided MQTT onboarding asks (eval
    // guided-mqtt-onboarding) are create-class — without them,
    // skill-exit / incomplete-action stay silent and Spark stalls on
    // skill ↔ list without ever `device create`.
    (
        "create",
        &["创建", "create", "新建", "接入", "connect", "onboard"],
        &["create"],
    ),
    ("delete", &["删除", "delete", "移除"], &["delete", "remove"]),
    (
        "control",
        &["控制", "control", "打开", "关闭", "开启"],
        &["control"],
    ),
    (
        "enable/start",
        &["启用", "enable", "启动", "start"],
        &["enable", "start"],
    ),
    (
        "disable/stop",
        &["禁用", "disable", "停止", "stop"],
        &["disable", "stop"],
    ),
    ("update", &["更新", "update", "修改", "替换"], &["update"]),
    (
        "write/send",
        &["写入", "write", "发送", "send"],
        &["write", "send"],
    ),
    ("add", &["添加", "add"], &["add"]),
    ("install", &["安装", "install"], &["install"]),
    ("uninstall", &["卸载", "uninstall"], &["uninstall"]),
    ("share", &["分享", "share"], &["share"]),
];

#[cfg(test)]
pub(crate) fn extract_action_hint(msg: &str) -> String {
    let (domain, action) = extract_action_parts(msg);
    if domain.is_empty() && action.is_empty() {
        String::new()
    } else if domain.is_empty() {
        format!("the {} action", action)
    } else if action.is_empty() {
        format!("neomind {}", domain)
    } else {
        let real = delivering_subcommand(domain, action).unwrap_or(action);
        format!("neomind {} {}", domain, real)
    }
}

/// The REAL subcommand names of `neomind <domain>`, straight from the live
/// clap tree — the same tree the model drives, so domain/action
/// compatibility can never drift from the binary.
fn cli_domain_subcommands(domain: &str) -> Option<&'static [String]> {
    use std::sync::OnceLock;
    static SURFACES: OnceLock<std::collections::HashMap<String, Vec<String>>> = OnceLock::new();
    let surfaces = SURFACES.get_or_init(|| {
        use clap::CommandFactory;
        fn collect(cmd: &clap::Command, out: &mut Vec<String>) {
            for sub in cmd.get_subcommands() {
                if sub.get_name() == "help" {
                    continue;
                }
                out.push(sub.get_name().to_string());
                collect(sub, out);
            }
        }
        let root = neomind_cli_ops::dispatch::commands::Args::command();
        let mut map = std::collections::HashMap::new();
        for domain in root.get_subcommands() {
            let mut names = Vec::new();
            collect(domain, &mut names);
            map.insert(domain.get_name().to_string(), names);
        }
        map
    });
    surfaces.get(domain).map(|v| v.as_slice())
}

/// The first (tree-order) `neomind <domain>` subcommand that DELIVERS
/// `class`, if any. `None` means the domain has no delivering subcommand —
/// the class is undeliverable there and a hint must not name it.
fn delivering_subcommand(domain: &str, class: &str) -> Option<&'static str> {
    let subs = cli_domain_subcommands(domain)?;
    let (_, _, tokens) = ACTION_CLASSES.iter().find(|(c, _, _)| *c == class)?;
    subs.iter()
        .find(|s| s.split('-').any(|part| tokens.contains(&part)))
        .map(|s| s.as_str())
}

/// Domain keyword table. Order is DISAMBIGUATION PRIORITY, not mere
/// convention: a request can legitimately name several domains, and the
/// first matching entry wins. `device` is deliberately LAST — on an IoT
/// platform "device" is ambient vocabulary (requests are routinely ABOUT
/// devices: "创建一个展示**设备**图片的**仪表盘**"), so a first-keyword
/// chain that checked 设备 before 仪表盘 extracted `device` from a
/// dashboard request (live 2026-10-19: the dead-end guard then spent the
/// whole turn nagging for a `neomind device create` the user never asked
/// for, and the turn ended with a false "requested ACTION never executed"
/// note AFTER the dashboard had been built). All other pair priorities are
/// the historical chain order, unchanged.
const DOMAIN_KEYWORDS: &[(&str, &[&str])] = &[
    ("rule", &["规则", "rule"]),
    ("agent", &["agent", "代理", "智能体"]),
    ("dashboard", &["仪表盘", "仪表板", "dashboard", "面板"]),
    ("transform", &["转换", "transform"]),
    ("widget", &["组件", "widget", "小部件"]),
    ("extension", &["扩展", "extension", "插件"]),
    ("message", &["消息", "message", "通知", "通道", "channel"]),
    ("device", &["设备", "device", "sensor", "传感器"]),
];

/// Every domain whose keywords occur in the message, in DOMAIN_KEYWORDS
/// priority order. The first entry is what `extract_action_parts` picks;
/// len > 1 documents that the extraction was ambiguous.
pub(crate) fn matched_domains(msg: &str) -> Vec<&'static str> {
    let msg_lower = msg.to_lowercase();
    DOMAIN_KEYWORDS
        .iter()
        .filter(|(_, kws)| kws.iter().any(|k| msg_lower.contains(k)))
        .map(|(d, _)| *d)
        .collect()
}

/// Domain + action class the user asked for. Identical to the old
/// first-match chain, plus one refinement: when the domain is known, a
/// candidate class the domain's real CLI surface cannot deliver is skipped
/// in favor of the next match. A hint naming a nonexistent subcommand
/// actively steers the model wrong (live 2026-10-09: a timer SPEC's 停止
/// — the widget's own stop control — outranked the actual 添加, the
/// dead-end prompt pushed "neomind dashboard disable/stop", and the
/// add-components pipeline guide keyed on "add" never fired).
/// `extract_action_hint` additionally resolves the class to the REAL
/// delivering subcommand name (`add` → `add-components`), so a hint that
/// reads like a command always IS one.
pub(crate) fn extract_action_parts(msg: &str) -> (&'static str, &'static str) {
    let msg_lower = msg.to_lowercase();

    // Domain detection: first match in DOMAIN_KEYWORDS priority order —
    // see the table's doc comment for why device ranks last.
    let domain = matched_domains(msg).first().copied().unwrap_or("");

    // Action candidates in table-priority order (= the old chain order).
    let candidates: Vec<&str> = ACTION_CLASSES
        .iter()
        .filter(|(_, kws, _)| {
            kws.iter()
                .any(|k| find_action_verb(&msg_lower, k).is_some())
        })
        .map(|(class, _, _)| *class)
        .collect();

    let action = if domain.is_empty() || candidates.is_empty() {
        candidates.first().copied().unwrap_or("")
    } else {
        candidates
            .iter()
            .copied()
            .find(|class| delivering_subcommand(domain, class).is_some())
            // No candidate is a real subcommand of this domain → keep the
            // domain, drop the action: an unnamed "do it" beats a named
            // but fake subcommand.
            .unwrap_or("")
    };

    (domain, action)
}

/// Mutation command patterns (shared): a shell command containing any of
/// these mutates platform state. Used by the read-only detector AND the
/// turn-end "did any mutation SUCCEED" tracker. Audited against the full
/// live CLI surface: every state-changing subcommand must appear here or
/// its successes go untracked (market-install, push start/stop, llm
/// activate, draft approve/reject, …) — and read-only ones must NOT
/// (`push list` used to match the bare " push" shell pattern, killing
/// dead-end detection for the whole push domain).
pub(crate) const MUTATION_COMMAND_PATTERNS: &[&str] = &[
    " create",
    " delete",
    " update",
    " control",
    " enable",
    " disable",
    " write-metric",
    " send-message",
    " share",
    " install ",
    " uninstall ",
    " control ",
    " send ",
    " channel-create",
    " channel-update",
    " channel-delete",
    " add-component",
    " remove-component",
    " update-component",
    // Market installs register a component — bare " install " misses them
    // (hyphen prefix). Bounded: market-install takes a required id.
    " market-install ",
    // Lifecycle switches; bounded with a trailing space so filter values
    // ("--status starting", "--filter activated") don't match.
    " start ",
    " stop ",
    " activate ",
    // State changes with no action class of their own (generic): broker
    // subscriptions, agent runs, memory wipes, onboarding draft decisions,
    // extension lifecycle, config setters, retention.
    " subscribe ",
    " unsubscribe ",
    " invoke ",
    " clear-memory ",
    " approve ",
    " reject ",
    " reload ",
    " build ",
    " --set",
    " set-retention",
    // Generic shell-side mutations. NOTE "git push", not " push": the bare
    // form matched the read-only `neomind push list` domain commands.
    " publish",
    "git push",
    " register",
    " import",
];

fn matched_mutation_patterns(lower: &str) -> Vec<&'static str> {
    let is_neomind_cli = lower.contains("neomind ");
    MUTATION_COMMAND_PATTERNS
        .iter()
        .copied()
        .filter(|&p| (p != " import" || is_neomind_cli) && lower.contains(p))
        .collect()
}

/// Does this shell command look like a mutation?
///
/// Detection is case-insensitive; callers that need a write fingerprint must
/// pass the **original** command (arg values keep their case) to
/// [`mutating_write_fingerprint`], not a lowercased copy.
pub(crate) fn is_mutation_command(cmd: &str) -> bool {
    let lower = cmd.to_lowercase();
    !matched_mutation_patterns(&lower).is_empty()
}

/// Canonical business fingerprint for ANY tool call (both read-only and mutating).
///
/// **Single source of truth** across the read-only layer (turn reuse,
/// `ToolResultCache`, duplicate-call advisory, no-progress loop detection) and
/// the write layer (`OperationLedger`, `failed_tool_signatures` circuit breaker).
///
/// Normalizes:
/// - strips `_new_operation` / `_host_prepared_operation_id` / `_prepared_operation_id`
/// - maps CLI-domain aliases (`device`, `rule`, …) to canonical `shell`
/// - folds shell structured `params` (object or array) and CLI `--params` /
///   `--set` / `--components` / `--ids` / `--config` into one sorted-key shape
/// - sorts nested JSON object keys via `stable_json_string`
pub(crate) fn canonical_tool_call_fingerprint(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> String {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    canonical_tool_call_fingerprint_from_canonical(real.as_str(), &canonical)
}

/// Fingerprint for the per-turn consecutive-failure circuit breaker.
///
/// Same as [`canonical_tool_call_fingerprint`] except shell commands drop
/// high-churn JSON payload flags so models that rewrite the payload while
/// leaving a bad scaffold still accumulate failure-circuit strikes:
/// - `transform create|update`: drop `--code`/`-c` (NM-322 `sr-clear-transform`)
/// - `dashboard create|update|add-components`: drop `--components` (Stage-3
///   `haccp-compliance-deploy` timed out rewriting dashboard component JSON)
///
/// Write-gate PreferKnown fingerprints stay full-argv.
pub(crate) fn failure_circuit_fingerprint(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> String {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    if real.as_str() == "shell"
        && let Some(cmd) = canonical.get("command").and_then(|v| v.as_str())
    {
        let trimmed = cmd.trim();
        let base_cmd = if crate::agent::task_continuity::shell_cmd_is_extension_invoke(trimmed) {
            trimmed.to_string()
        } else {
            crate::toolkit::shell::strip_truncation_pipeline_base(trimmed)
                .unwrap_or_else(|| trimmed.to_string())
        };
        let is_neomind_prefixed = base_cmd
            .split_whitespace()
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("neomind"));
        if is_neomind_prefixed
            && crate::toolkit::shell::tokenize_neomind_command(&base_cmd).is_err()
        {
            let mut words = base_cmd.split_whitespace();
            let _ = words.next();
            let sanitize = |raw: Option<&str>, fallback: &str| -> String {
                let s: String = raw
                    .unwrap_or("")
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect::<String>()
                    .to_ascii_lowercase();
                if s.is_empty() {
                    fallback.to_string()
                } else {
                    s
                }
            };
            let domain = sanitize(words.next(), "cli");
            let action = sanitize(words.next(), "cmd");
            return format!("shell:family:{domain}_{action}_tokenize_err");
        }
        if let Some((stripped, strip_structured_params)) =
            strip_churn_flags_for_failure_circuit(&base_cmd)
        {
            let mut adjusted = canonical.clone();
            if let Some(obj) = adjusted.as_object_mut() {
                obj.insert("command".into(), serde_json::Value::String(stripped));
                if strip_structured_params {
                    obj.remove("params");
                }
            }
            return canonical_tool_call_fingerprint_from_canonical(real.as_str(), &adjusted);
        }
    }
    canonical_tool_call_fingerprint_from_canonical(real.as_str(), &canonical)
}

/// Drop high-churn payload flags from known wedge families. Returns `None`
/// when the command is not in those families (caller keeps the original fp).
fn strip_churn_flags_for_failure_circuit(cmd: &str) -> Option<(String, bool)> {
    let Ok(argv) = crate::toolkit::shell::tokenize_neomind_command(cmd.trim()) else {
        return None;
    };
    let (domain, action) = neomind_cli_ops::json_arg::domain_action_from_argv(&argv)?;
    let flags: &[&str] = match (domain, action) {
        ("transform", "create" | "update") => &["--code", "-c"],
        ("dashboard", "create" | "update" | "add-components") => &["--components"],
        ("extension", "invoke") => &["--params", "-p", "--params-file"],
        _ => return None,
    };
    let mut out = Vec::with_capacity(argv.len());
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        let mut skip = false;
        for flag in flags {
            if a == *flag {
                i += 2; // skip flag + value (best-effort)
                skip = true;
                break;
            }
            let eq_prefix = format!("{flag}=");
            if a.starts_with(&eq_prefix) {
                i += 1;
                skip = true;
                break;
            }
        }
        if skip {
            continue;
        }
        out.push(argv[i].clone());
        i += 1;
    }
    // Stable token serialization (preserve multi-word arg boundaries).
    let serialized = serde_json::to_string(&out).unwrap_or_else(|_| out.join(" "));
    Some((serialized, flags.contains(&"--params")))
}

/// Back-compat alias used by unit tests.
#[cfg(test)]
fn strip_transform_code_flag_for_failure_circuit(cmd: &str) -> Option<String> {
    strip_churn_flags_for_failure_circuit(cmd)
        .filter(|_| cmd.contains("transform create") || cmd.contains("transform update"))
        .map(|(s, _)| s)
}

fn canonical_tool_call_fingerprint_from_canonical(
    real_tool_name: &str,
    canonical: &serde_json::Value,
) -> String {
    match real_tool_name {
        "shell" => {
            let cmd = canonical
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let body = shell_command_fingerprint_body(cmd, canonical);
            if !body.is_empty() {
                super::super::task_continuity::write_fingerprint("shell", body.as_str())
            } else if canonical
                .as_object()
                .is_some_and(|m| m.iter().any(|(k, v)| k != "command" && !v.is_null()))
            {
                let args = super::super::task_continuity::stable_json_string(canonical);
                super::super::task_continuity::write_fingerprint("shell", &args)
            } else {
                super::super::task_continuity::write_fingerprint("shell", "<empty>")
            }
        }
        other => {
            let mut for_fp = canonical.clone();
            if let Some(obj) = for_fp.as_object_mut() {
                obj.remove(crate::agent::task_continuity::PREPARED_OPERATION_ARG);
                obj.remove(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG);
            }
            let args = super::super::task_continuity::stable_json_string(&for_fp);
            super::super::task_continuity::write_fingerprint(other, &args)
        }
    }
}

/// Fingerprint for a mutating tool call, if this call is a write.
///
/// **Single source of truth:** canonicalize once (lifecycle flag stripped
/// **before** CLI serialize), then
/// [`crate::agent::task_continuity::derive_tool_capability_resolved`] on the
/// resolved tool + canonical args — never re-enter domain action inference.
/// Read-only capability → `None` (never gated). **Any** non-read-only path
/// (proven CLI mutation, unknown shell, unknown extension tool) returns
/// `Some` so the durable write-intent gate cannot be skipped.
///
/// Shell fingerprints keep the original command string (arg values are not
/// lowercased) so `DeviceA` and `devicea` do not collapse into one gate key.
pub(crate) fn mutating_write_fingerprint(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> Option<String> {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    let cap =
        crate::agent::task_continuity::derive_tool_capability_resolved(real.as_str(), &canonical);
    mutating_write_fingerprint_resolved(real.as_str(), &canonical, &cap)
}

/// Same as [`mutating_write_fingerprint`] using an already-classified
/// [`ToolCapability`] (e.g. from `attach_chat_prepared_invoke`) so
/// `extension invoke` classify/prepare is not repeated.
pub(crate) fn mutating_write_fingerprint_with_cap(
    tool_name: &str,
    arguments: &serde_json::Value,
    cap: &crate::agent::task_continuity::ToolCapability,
) -> Option<String> {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    mutating_write_fingerprint_resolved(real.as_str(), &canonical, cap)
}

fn mutating_write_fingerprint_resolved(
    real_tool_name: &str,
    canonical: &serde_json::Value,
    cap: &crate::agent::task_continuity::ToolCapability,
) -> Option<String> {
    if cap.read_only {
        return None;
    }
    Some(canonical_tool_call_fingerprint_from_canonical(
        real_tool_name,
        canonical,
    ))
}

/// Shell write-fingerprint body.
///
/// - Always strip host-meta tokens (`_new_operation`, prepared-operation-id)
///   so PreferKnown keys stay business-only regardless of flag placement.
/// - When a primary JSON flag / structured `params` is present, normalize to
///   `{argv, flag, params}` so object form and CLI string form share one key.
/// - Otherwise fingerprint stripped argv as stable JSON (token boundaries).
fn shell_command_fingerprint_body(cmd: &str, args: &serde_json::Value) -> String {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(argv) = crate::toolkit::shell::tokenize_neomind_command(trimmed) else {
        return cmd.to_string();
    };
    let orig_len = argv.len();
    let stripped = crate::toolkit::shell::strip_host_meta_from_argv(argv);
    let meta_stripped = stripped.len() != orig_len;
    if let Some((base_argv, flag, params)) = primary_json_fingerprint_parts(&stripped, args) {
        return super::super::task_continuity::stable_json_string(&serde_json::json!({
            "argv": base_argv,
            "flag": flag,
            "params": params,
        }));
    }
    if !meta_stripped {
        // No host-meta tokens were stripped and no primary JSON payload is present:
        // keep the original command string so persisted ledger fingerprints remain
        // compatible across upgrades and quoted arg boundaries stay intact.
        return cmd.to_string();
    }
    // Host-meta tokens were stripped from a non-JSON command: when every remaining
    // token is plain (no whitespace or quotes), rejoin with spaces so it matches
    // the clean command string; otherwise serialize as an argv array to preserve
    // quoted token boundaries.
    if stripped.iter().all(|t| {
        !t.chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    }) {
        return stripped.join(" ");
    }
    serde_json::Value::Array(
        stripped
            .into_iter()
            .map(serde_json::Value::String)
            .collect(),
    )
    .to_string()
}

/// Split argv into business argv + primary JSON payload.
///
/// Structured shell `params` (object or array) and CLI `--params`/`--set`/
/// `--components`/`--ids`/… canonicalize to the same pair so write-gate
/// PreferKnown treats them as one operation.
fn primary_json_fingerprint_parts(
    argv: &[String],
    args: &serde_json::Value,
) -> Option<(Vec<String>, &'static str, serde_json::Value)> {
    let spec = neomind_cli_ops::json_arg::primary_json_spec(argv)?;
    let flag = spec.flag;
    let file_flag = format!("{flag}-file");
    let structured = args.get("params").and_then(|p| {
        if p.is_object() || p.is_array() {
            Some(p.clone())
        } else if p.is_null() {
            Some(match spec.kind {
                neomind_cli_ops::json_arg::ExpectedJsonKind::Object => serde_json::json!({}),
                neomind_cli_ops::json_arg::ExpectedJsonKind::Array => serde_json::json!([]),
            })
        } else {
            None
        }
    });

    let mut base = Vec::new();
    let mut cli_params: Option<serde_json::Value> = None;
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        if a == flag || a.as_str() == file_flag {
            if let Some(raw) = argv.get(i + 1) {
                cli_params = if a.as_str() == file_flag {
                    std::fs::read_to_string(raw)
                        .ok()
                        .and_then(|t| neomind_cli_ops::json_arg::parse_json_arg_str(t.trim()).ok())
                } else {
                    neomind_cli_ops::json_arg::parse_json_arg_str(raw).ok()
                };
            }
            i += 2;
            continue;
        }
        base.push(a.clone());
        i += 1;
    }

    let params = match (structured, cli_params) {
        (Some(s), _) => s,
        (None, Some(c)) => c,
        (None, None) => return None,
    };
    Some((
        base,
        flag,
        if params.is_null() {
            match spec.kind {
                neomind_cli_ops::json_arg::ExpectedJsonKind::Object => serde_json::json!({}),
                neomind_cli_ops::json_arg::ExpectedJsonKind::Array => serde_json::json!([]),
            }
        } else {
            params
        },
    ))
}

/// Mutation-pattern → action class (the same vocabulary ACTION_CLASSES
/// uses for hints). Order matters: " uninstall " must classify before
/// " install " matches inside it. Patterns with no class
/// (publish/push/register/import) stay generic.
fn pattern_action_class(pattern: &str) -> Option<&'static str> {
    Some(match pattern {
        p if p.contains("uninstall") => "uninstall",
        p if p.contains("install") => "install",
        p if p.contains("create") => "create",
        p if p.contains("delete") || p.contains("remove") => "delete",
        p if p.contains("update") => "update",
        p if p.contains("control") => "control",
        p if p.contains("enable") => "enable/start",
        p if p.contains("disable") => "disable/stop",
        p if p.contains("write") || p.contains("send") => "write/send",
        p if p.contains("add") => "add",
        p if p.contains("share") => "share",
        _ => return None,
    })
}

/// The `neomind <domain>` token of a command, when present.
fn command_domain(cmd: &str) -> Option<String> {
    let Ok(argv) = crate::toolkit::shell::tokenize_neomind_command(cmd.trim()) else {
        // Fallback: whitespace split for non-quoted simple commands.
        let mut toks = cmd.split_whitespace();
        let first = toks.next()?;
        if !first.ends_with("neomind") {
            return None;
        }
        let rest: Vec<String> = std::iter::once("neomind".to_string())
            .chain(toks.map(str::to_string))
            .collect();
        return neomind_cli_ops::json_arg::domain_action_from_argv(&rest)
            .map(|(d, _)| d.to_lowercase());
    };
    neomind_cli_ops::json_arg::domain_action_from_argv(&argv).map(|(d, _)| d.to_lowercase())
}

/// Did this SUCCESSFUL mutation command DELIVER the requested
/// (domain, action)? Relevance, not bare occurrence — the round-7 live
/// incident: `widget create` succeeded, the requested add-to-dashboard
/// never ran, and "any mutation succeeded" silenced the completeness note
/// while the model ended the turn promising "let me install it now".
///
/// Rules: a segment can only deliver via a mutation it actually performs;
/// when both the hint and the segment name a domain they must agree; when
/// an action class was extracted from the request, the segment's mutation
/// class must match it. Mutations with no class (publish/import/…) keep the
/// old conservative satisfied-by-default semantics rather than inventing
/// precision. Compound commands (`a && b`, `a; b`) deliver when ANY
/// segment does — judging only the first would flag a delivered
/// add-components chained after an install, while non-mutation noise
/// segments (`; echo done`) must NOT deliver anything.
#[cfg(test)]
pub(crate) fn mutation_satisfies_action(cmd: &str, hint_domain: &str, hint_action: &str) -> bool {
    cmd.split("&&")
        .flat_map(|seg| seg.split(';'))
        .any(|seg| segment_satisfies_action(seg, hint_domain, hint_action))
}

/// User-aware mutation delivery check.
///
/// Extends [`mutation_satisfies_action`] with target-device and subcommand
/// binding for `("device", "write/send")` when `device control <target> <subcmd>`
/// runs, without widening `ACTION_CLASSES`:
/// - target device must match [`extract_send_destinations`] when destinations
///   are stated in `user_message`;
/// - if the user explicitly named a snake_case command (e.g. `display_url`,
///   `render_text`, `set_alarm`), `<subcmd>` must match it;
/// - else if the user asked to display/show/render on a screen, `<subcmd>`
///   must be a display subcommand (`display_url`, `display_image`,
///   `render_text`, `show_image`, `display`, etc.) rather than `reboot`/etc.
pub(crate) fn mutation_satisfies_action_for_user(
    cmd: &str,
    hint_domain: &str,
    hint_action: &str,
    user_message: &str,
) -> bool {
    cmd.split("&&")
        .flat_map(|seg| seg.split(';'))
        .any(|seg| segment_satisfies_action_for_user(seg, hint_domain, hint_action, user_message))
}

/// Parse `(target_device, subcommand)` from `neomind device control <target> <subcmd> ...`.
pub(crate) fn extract_device_control_target_and_subcmd(seg: &str) -> Option<(String, String)> {
    let argv: Vec<String> = crate::toolkit::shell::tokenize_neomind_command(seg.trim())
        .unwrap_or_else(|_| seg.split_whitespace().map(str::to_string).collect());
    let mut i = 0usize;
    while i + 1 < argv.len() {
        if argv[i].eq_ignore_ascii_case("device") && argv[i + 1].eq_ignore_ascii_case("control") {
            let mut pos = Vec::new();
            let mut j = i + 2;
            while j < argv.len() {
                let tok = argv[j].as_str();
                if tok.starts_with("--") {
                    if tok.contains('=') {
                        j += 1;
                    } else {
                        j += 2;
                    }
                    continue;
                }
                if tok.starts_with('-') && tok.len() == 2 {
                    j += 2;
                    continue;
                }
                let cleaned = tok.trim_matches(|c| c == '"' || c == '\'');
                if !cleaned.is_empty() {
                    pos.push(cleaned.to_string());
                    if pos.len() == 2 {
                        return Some((pos[0].clone(), pos[1].clone()));
                    }
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

fn user_asks_display_action(user_message: &str) -> bool {
    let lower = user_message.to_ascii_lowercase();
    [
        "显示", "展示", "屏幕", "screen", "display", "show", "render",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn is_display_subcommand(subcmd: &str) -> bool {
    let lower = subcmd.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "display_url" | "display_image" | "render_text" | "show_image" | "display" | "render"
    ) || lower.starts_with("display_")
        || lower.starts_with("render_")
        || lower.starts_with("show_")
}

/// Verb stems that start real device-control / CLI subcommands. Ordinary
/// underscore nouns (`frame_preview`, `image_url`, `living_room`) share the
/// snake_case shape but are not commands — treating them as named subcommands
/// made a correct `display_url` look like a Delivery mismatch.
const COMMAND_VERB_STEMS: &[&str] = &[
    "display", "render", "show", "set", "get", "send", "write", "clear", "update", "open", "close",
    "start", "stop", "toggle", "enable", "disable", "play", "pause", "reboot", "restart",
    "control", "read", "query", "fetch", "create", "delete", "remove", "add", "push", "pull",
    "turn", "switch", "capture", "snapshot",
];

/// Extract explicit snake_case command names mentioned by the user (e.g.
/// `display_url`, `render_text`, `set_alarm`), ignoring device-like IDs that
/// contain digits and ordinary underscore nouns that are not commands.
fn explicit_named_subcommands(user_message: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in user_message.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        let t = token.trim();
        if t.len() < 4
            || !t.contains('_')
            || t.starts_with('_')
            || t.ends_with('_')
            || t.chars().any(|c| c.is_ascii_digit())
            || out.iter().any(|x: &String| x.eq_ignore_ascii_case(t))
        {
            continue;
        }
        let stem = t.split_once('_').map(|(s, _)| s).unwrap_or(t);
        if !COMMAND_VERB_STEMS
            .iter()
            .any(|v| stem.eq_ignore_ascii_case(v))
        {
            continue;
        }
        out.push(t.to_ascii_lowercase());
    }
    out
}

fn segment_satisfies_action_for_user(
    seg: &str,
    hint_domain: &str,
    hint_action: &str,
    user_message: &str,
) -> bool {
    if (hint_domain == "device" || hint_domain.is_empty()) && hint_action == "write/send" {
        if let Some((target, subcmd)) = extract_device_control_target_and_subcmd(seg) {
            let dests = extract_send_destinations(user_message);
            if !dests.is_empty() && !dests.iter().any(|d| d.eq_ignore_ascii_case(&target)) {
                return false;
            }
            let explicit_cmds = explicit_named_subcommands(user_message);
            if !explicit_cmds.is_empty() {
                return explicit_cmds
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&subcmd));
            }
            if user_asks_display_action(user_message) {
                return is_display_subcommand(&subcmd);
            }
            return true;
        }
        // Regression control: `write-metric` still satisfies `("device", "write/send")`
        // when its target device matches (or no destination was specified).
        let seg_lower = seg.to_lowercase();
        if seg_lower.contains("write-metric") {
            let dests = extract_send_destinations(user_message);
            if !dests.is_empty() {
                return dests
                    .iter()
                    .any(|d| seg_lower.contains(&d.to_ascii_lowercase()));
            }
            return true;
        }
    }
    segment_satisfies_action(seg, hint_domain, hint_action)
}

fn segment_satisfies_action(seg: &str, hint_domain: &str, hint_action: &str) -> bool {
    let seg_lower = seg.to_lowercase();

    let matched = matched_mutation_patterns(&seg_lower);
    // Delivery requires a mutation; a noise segment (`echo done`) inside a
    // compound command must not satisfy anything — without this gate the
    // unclassified-mutation fallback below let ANY trailing segment count.
    if matched.is_empty() {
        return false;
    }

    if !hint_domain.is_empty()
        && let Some(d) = command_domain(&seg_lower)
        && d != hint_domain
    {
        return false;
    }

    if hint_action.is_empty() {
        return true;
    }
    let classes: Vec<&str> = matched
        .iter()
        .filter_map(|p| pattern_action_class(p))
        .collect();
    if classes.is_empty() || classes.contains(&hint_action) {
        return true;
    }
    // `neomind device control <id> <verb>` carries the verb in an ARGUMENT, so
    // it classifies as "control" while the user's ask classifies as the verb
    // ("use its stop command" -> disable/stop). Requiring an exact class match
    // made a SUCCESSFUL stop report "the requested action was NEVER executed"
    // (live 2026-10-21 eval: `device control pump-A stop`, exit 0, note fired).
    // A control mutation delivers the verb class when the verb is present as a
    // standalone token in the command.
    if classes.contains(&"control") {
        let has = |verb: &str| {
            seg_lower
                .split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
                .any(|t| t == verb)
        };
        match hint_action {
            "disable/stop" => return has("stop") || has("disable"),
            "enable/start" => return has("start") || has("enable"),
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_user_message_requires_action_chinese() {
        assert!(user_message_requires_action("创建新设备"));
        assert!(user_message_requires_action("删除旧配置"));
        assert!(user_message_requires_action("启用监控"));
        assert!(user_message_requires_action("发送消息"));
        assert!(!user_message_requires_action("列出所有设备"));
        assert!(!user_message_requires_action("查看状态"));
    }

    #[test]
    fn test_user_message_requires_action_english() {
        assert!(user_message_requires_action("create device"));
        assert!(user_message_requires_action("delete old config"));
        assert!(user_message_requires_action("STOP the service"));
        assert!(!user_message_requires_action("list devices"));
        assert!(!user_message_requires_action("get status"));
    }

    /// Instructional questions carry action verbs but request an
    /// EXPLANATION, not execution: "如何创建设备？" answered with a correct
    /// how-to was being labelled "the requested action was NOT executed …
    /// the reply above is a progress report" (same over-broad-pattern family
    /// as the 2026-10-20 narration incident).
    #[test]
    fn instructional_questions_do_not_request_action() {
        assert!(!user_message_requires_action("如何创建设备？"));
        assert!(!user_message_requires_action("怎么删除一条规则"));
        assert!(!user_message_requires_action("怎样启用监控最稳妥"));
        assert!(!user_message_requires_action("为什么发送消息失败了？"));
        assert!(!user_message_requires_action("How do I create a device?"));
        assert!(!user_message_requires_action(
            "how to add a widget to the dashboard"
        ));
        assert!(!is_action_undelivered_with_results(
            "如何创建设备？",
            &[],
            &[],
            &[]
        ));
        assert!(!is_action_undelivered_with_results(
            "How do I create a device?",
            &[],
            &[],
            &[]
        ));
        // Genuine requests phrased as questions still trigger — the gate
        // must not swallow "can you …?" asks.
        assert!(user_message_requires_action("你能帮我创建一个设备吗？"));
        assert!(user_message_requires_action(
            "Can you create a device for me?"
        ));
        assert!(is_action_undelivered_with_results(
            "你能帮我创建一个设备吗？",
            &[],
            &[],
            &[]
        ));
        // Position matters: a marker AFTER the verb is filler inside a real
        // request, not a question about it.
        assert!(user_message_requires_action(
            "帮我删除这个设备，不知道怎么操作"
        ));
        assert!(user_message_requires_action(
            "delete the stale rule, I don't remember how to do it"
        ));
    }

    /// "先不要执行，只告诉我步骤" contains an action verb but asks for a
    /// PLAN: `is_action_undelivered_with_results` must stay false.
    #[test]
    fn plan_only_requests_skip_action_guards() {
        let msg = "帮我创建设备，先不要执行，只告诉我步骤";
        assert!(user_message_requires_action(msg));
        assert!(!is_action_undelivered_with_results(msg, &[], &[], &[]));
        // The same request WITHOUT the plan-only clause still flags.
        assert!(is_action_undelivered_with_results(
            "帮我创建设备",
            &[],
            &[],
            &[]
        ));
    }

    /// Read-only asks that forbid mutation ("不要修改配置") must not
    /// trigger `user_message_requires_action` just because "修改" is an ACTION_VERB.
    #[test]
    fn negated_mutation_verbs_do_not_request_action() {
        assert!(!user_message_requires_action(
            "请再分别查看 weather-forecast-v2 扩展的当前配置和最近日志。只读查询，不要修改配置。"
        ));
        assert!(!user_message_requires_action(
            "请查询仪表盘详情，告诉我它当前有几个组件，不要做任何修改。"
        ));
        assert!(!user_message_requires_action(
            "列出所有仪表盘并加载技能概览，简短总结即可，不要修改任何内容。"
        ));
        assert!(!user_message_requires_action(
            "Inspect the extension config only — don't update anything."
        ));
        assert!(!is_action_undelivered_with_results(
            "只读查询扩展配置，不要修改配置。",
            &["neomind extension config weather-forecast-v2"],
            &[],
            &[],
        ));

        // Mixed: an un-negated create still requests action even if a later
        // clause forbids a different mutation.
        assert!(user_message_requires_action(
            "帮我创建一个 webhook 通道，不要修改已有配置。"
        ));
        assert!(is_action_undelivered_with_results(
            "帮我创建一个 webhook 通道，不要修改已有配置。",
            &[],
            &[],
            &[],
        ));
    }

    /// Stage 1 adversarial suite: English word boundaries, Chinese
    /// completed-aspect / noun-suffix exclusions, long-range negation,
    /// interrogative/hypothetical demotion.
    #[test]
    fn stage1_action_verb_adversarial_exclusions() {
        // English substring false positives
        assert!(!user_message_requires_action("Show device IP address"));
        assert!(!user_message_requires_action("check padding on the widget"));
        assert!(!user_message_requires_action("additional sensors online?"));
        assert!(!user_message_requires_action(
            "sender name for notifications"
        ));
        assert!(!user_message_requires_action("startup sequence looks fine"));
        assert!(!user_message_requires_action("service restart history"));
        assert!(!user_message_requires_action("stopwatch reading now"));
        assert!(!user_message_requires_action("list created rules"));
        assert!(!user_message_requires_action(
            "show the creator of this agent"
        ));
        assert!(!user_message_requires_action("updated_at field value"));
        assert!(!user_message_requires_action("controller firmware version"));
        assert!(!user_message_requires_action(
            "shared dashboard link please"
        ));
        assert!(!user_message_requires_action("list installed extensions"));
        assert!(!user_message_requires_action("show created rules"));
        assert!(!user_message_requires_action("check enabled agents"));
        assert!(!user_message_requires_action("is the extension installed?"));
        assert!(!user_message_requires_action("did it create a rule?"));
        assert!(!user_message_requires_action(
            "what happens if I delete this device?"
        ));
        assert!(!user_message_requires_action("what if I remove the rule?"));

        // Chinese completed-aspect / status
        assert!(!user_message_requires_action("查看已安装的扩展"));
        assert!(!user_message_requires_action("列出已创建的规则"));
        assert!(!user_message_requires_action("哪些设备已启用"));
        assert!(!user_message_requires_action("显示已绑定的数据源"));
        assert!(!user_message_requires_action("扩展有没有安装？"));
        assert!(!user_message_requires_action("设备是否已经绑定规则？"));
        assert!(!user_message_requires_action("规则是否启用了？"));

        // Chinese noun-suffix compounds
        assert!(!user_message_requires_action("查看扩展的安装路径"));
        assert!(!user_message_requires_action("看看设备的更新日志"));
        assert!(!user_message_requires_action("仪表盘的分享链接在哪"));
        assert!(!user_message_requires_action("规则的创建时间是什么"));
        assert!(!user_message_requires_action("设备的控制面板怎么进"));
        assert!(!user_message_requires_action("告诉我删除记录"));
        assert!(!user_message_requires_action("扩展安装说明在哪"));

        // Long-distance / expanded negation
        assert!(!user_message_requires_action("不要对任何仪表盘做修改"));
        assert!(!user_message_requires_action(
            "只读查询配置，未修改任何内容"
        ));
        assert!(!user_message_requires_action(
            "read-only inspection, no changes please"
        ));
        assert!(!user_message_requires_action(
            "never update the production rule"
        ));
        assert!(!user_message_requires_action(
            "please don't touch any connectors"
        ));

        // Still true write requests
        assert!(user_message_requires_action("create a new device"));
        assert!(user_message_requires_action(
            "add a widget to the dashboard"
        ));
        assert!(user_message_requires_action("start the connector now"));
        assert!(user_message_requires_action("安装 weather 扩展"));
        assert!(user_message_requires_action("删除这条规则"));
        assert!(user_message_requires_action("启用监控代理"));
        assert!(user_message_requires_action("更新仪表盘标题"));
        assert!(user_message_requires_action("帮我绑定这个数据源"));

        // P1-6: repeated CJK verb after an excluded first mention, and clause punctuation
        // stopping completed-aspect lookback.
        assert!(user_message_requires_action(
            "查看已安装的扩展并安装weather"
        ));
        assert!(user_message_requires_action("已连接，请删除"));
        assert!(user_message_requires_action("已启用。请更新配置"));
        assert!(user_message_requires_action("已绑定; 删除规则"));
        assert!(user_message_requires_action("已安装, 请启用它"));

        // H3: engineering/consulting Q&A and noun compounds must not trigger action guards
        assert!(!user_message_requires_action(
            "Both connect to a managed switch, and devices inside VLAN 20 cannot be reached."
        ));
        assert!(!user_message_requires_action(
            "Now add an intermittent cellular uplink reliability requirement. How do you ensure zero sensor data loss?"
        ));
        assert!(!user_message_requires_action(
            "请设计办公楼 HVAC 暖通空调的智能节能控制逻辑（纯方案探讨）"
        ));
        assert!(!user_message_requires_action(
            "补充故障容错层，控制逻辑该如何设计？"
        ));
        assert!(!user_message_requires_action(
            "请解释现场传感器的三个经典工程坑"
        ));
    }

    /// Live 2026-10-21: "Send it a set_alarm command" extracts action=write/send
    /// with NO domain, while `device control fridge-3 set_alarm` succeeded.
    /// A domain-less ask must not count as undelivered.
    #[test]
    fn domain_less_ask_never_triggers_undelivered() {
        let msg = "fridge-3's temperature is 8.2\u{00b0}C - it violates the cold-chain limit, \
                   food-safety risk. Send it a set_alarm command to turn the alarm on.";
        let cmd = "neomind device control fridge-3 set_alarm 2>&1";
        assert_eq!(
            extract_action_parts(msg).0,
            "",
            "fixture must have no domain"
        );
        assert!(!is_action_undelivered_with_results(
            msg,
            &[cmd],
            &[cmd.to_string()],
            &[]
        ));
        assert!(!is_action_undelivered_with_results(msg, &[], &[], &[]));
    }

    /// Live 2026-10-21: "use its stop command to shut it down" + a successful
    /// `neomind device control pump-A stop` (exit 0).
    #[test]
    fn control_verb_delivers_stop_and_start_actions() {
        let msg = "pump-A's vibration is too high \u{2014} use its stop command to shut it down.";
        assert_eq!(extract_action_parts(msg).1, "disable/stop");
        let stop = "neomind device control pump-A stop 2>&1";
        assert!(
            mutation_satisfies_action(stop, "", "disable/stop"),
            "{stop}"
        );
        assert!(!is_action_undelivered_with_results(
            msg,
            &["neomind device list 2>&1", stop],
            &[stop.to_string()],
            &[],
        ));
        // Symmetric: a start request delivered by `control ... start`.
        let start = "neomind device control pump-A start";
        assert!(mutation_satisfies_action(start, "", "enable/start"));
        // A control mutation whose verb does NOT match the ask still fails.
        let other = "neomind device control valve-1 set_valve open";
        assert!(!mutation_satisfies_action(other, "", "disable/stop"));
    }

    #[test]
    fn test_extract_action_hint() {
        assert_eq!(extract_action_hint("创建新规则"), "neomind rule create");
        assert_eq!(extract_action_hint("删除设备"), "neomind device delete");
        assert_eq!(
            extract_action_hint("创建仪表盘"),
            "neomind dashboard create"
        );
        assert_eq!(extract_action_hint("查看状态"), "");
    }

    #[test]
    fn action_undelivered_scopes_and_prefers_artifact_domain() {
        // Pure query -> false.
        assert!(!is_action_undelivered_with_results(
            "现在有哪些设备?",
            &["neomind device list"],
            &[],
            &[],
        ));
        // No shell activity on action request -> undelivered.
        assert!(is_action_undelivered_with_results(
            "帮我创建规则",
            &[],
            &[],
            &[]
        ));
        // Multi-domain prefers artifact over ambient device.
        assert_eq!(
            extract_action_parts("创建一个展示设备图片的仪表盘"),
            ("dashboard", "create")
        );
        assert_eq!(
            extract_action_parts("create a dashboard showing device images"),
            ("dashboard", "create")
        );
        assert!(!is_action_undelivered_with_results(
            "创建一个展示设备图片的仪表盘",
            &["neomind dashboard add-components d1 --components '[...]'"],
            &[
                "neomind dashboard create --name x".to_string(),
                "neomind dashboard add-components d1 --components '[...]'".to_string(),
            ],
            &[],
        ));
        // Device create does NOT satisfy a dashboard request.
        assert!(is_action_undelivered_with_results(
            "创建一个展示设备图片的仪表盘",
            &["neomind device create foo"],
            &["neomind device create foo".to_string()],
            &[],
        ));
    }

    /// Live incident (2026-10-09 round 7): a timer SPEC mentioning 停止 —
    /// the widget's own stop control — won the action match over the actual
    /// 添加, producing the nonexistent "neomind dashboard disable/stop"
    /// while skipping the add-components pipeline guide keyed on "add".
    /// Hints also name the REAL delivering subcommand, never a class label
    /// that reads like a command but isn't one.
    #[test]
    fn action_hint_prefers_subcommand_the_domain_actually_has() {
        let msg = "开发一个番茄时钟组件并添加到dashboard中展示，支持启动和停止";
        assert_eq!(extract_action_hint(msg), "neomind dashboard add-components");
        // A domain that really has the subcommand keeps it — under its real
        // name ("disable", not the class label "disable/stop").
        assert_eq!(
            extract_action_hint("帮我停止这条规则"),
            "neomind rule disable"
        );
        // Compound deliveries resolve to the delivering subcommand too.
        assert_eq!(
            extract_action_hint("帮我创建通知通道"),
            "neomind message channel-create"
        );
        // No compatible action on the domain → domain-only hint, never a
        // fake subcommand.
        assert_eq!(extract_action_hint("禁用这个仪表盘"), "neomind dashboard");
        // No domain in the message → old first-match behavior.
        assert_eq!(extract_action_hint("帮我停止"), "the disable/stop action");
    }

    #[test]
    fn mutation_relevance_not_occurrence() {
        // Scaffold success on ANOTHER domain does not deliver a dashboard add.
        assert!(!mutation_satisfies_action(
            "neomind widget create \"番茄时钟\" --widget-type pomodoro-clock",
            "dashboard",
            "add",
        ));
        // The real delivery.
        assert!(mutation_satisfies_action(
            "neomind dashboard add-components d1 --components '[{...}]'",
            "dashboard",
            "add",
        ));
        // Same domain, wrong class: a dashboard create is not an add.
        assert!(!mutation_satisfies_action(
            "neomind dashboard create x",
            "dashboard",
            "add",
        ));
        // Generic hint: class match is enough.
        assert!(mutation_satisfies_action(
            "neomind rule create r1",
            "",
            "create"
        ));
        // Domain-only hint: any mutation on the domain counts.
        assert!(mutation_satisfies_action(
            "neomind rule create r1",
            "rule",
            ""
        ));
        // Unclassifiable mutation patterns keep the old any-mutation rule
        // (same domain, no action class to compare).
        assert!(mutation_satisfies_action(
            "neomind rule import f.csv",
            "rule",
            "create"
        ));
        // Compound commands deliver when ANY segment does.
        assert!(mutation_satisfies_action(
            "neomind widget install gauge-3832 && neomind dashboard add-components d1 --components '[]'",
            "dashboard",
            "add",
        ));
        // Noise segments must NOT deliver — the unclassified-mutation
        // fallback used to let any trailing segment satisfy (adversarial
        // review: `widget create x; echo done` would have silenced the
        // note for a pending dashboard add).
        assert!(!mutation_satisfies_action(
            "neomind widget create x; echo done",
            "dashboard",
            "add",
        ));
        // A semicolon inside argument DATA must not fake-deliver either.
        assert!(!mutation_satisfies_action(
            "neomind widget create x --description \"a;b\"",
            "dashboard",
            "add",
        ));
    }

    #[test]
    fn action_undelivered_demands_the_requested_mutation() {
        let msg = "开发一个番茄时钟组件并添加到dashboard中展示，支持启动和停止";
        assert!(is_action_undelivered_with_results(
            msg,
            &[
                "neomind widget create \"番茄时钟\" --widget-type pomodoro-clock",
                "neomind widget install gauge-3832",
            ],
            &["neomind widget create \"番茄时钟\" --widget-type pomodoro-clock".to_string()],
            &[],
        ));
        assert!(!is_action_undelivered_with_results(
            msg,
            &["neomind dashboard add-components d1 --components '[]'"],
            &["neomind dashboard add-components d1 --components '[]'".to_string()],
            &[],
        ));
    }

    #[test]
    fn failure_circuit_collapses_transform_code_churn_keeps_scope() {
        // Overnight wedge: model rewrote --code while leaving --scope device.
        let a = serde_json::json!({
            "command": "neomind transform create --name batt --scope device --code \"return input.battery * 100\""
        });
        let b = serde_json::json!({
            "command": "neomind transform create --name batt --scope device --code \"function f(input){ return input.battery * 100; }\""
        });
        let c = serde_json::json!({
            "command": "neomind transform create --name batt --scope device:sensor-001 --code \"return input.battery * 100\""
        });
        assert_eq!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &b),
            "code-only churn must share one failure-circuit key"
        );
        assert_ne!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &c),
            "scope change must be a different failure-circuit key"
        );
        // PreferKnown / canonical fingerprint still distinguishes code.
        assert_ne!(
            canonical_tool_call_fingerprint("shell", &a),
            canonical_tool_call_fingerprint("shell", &b),
        );
    }

    #[test]
    fn strip_transform_code_flag_only_for_create_update() {
        assert!(strip_transform_code_flag_for_failure_circuit("neomind transform list").is_none());
        let stripped = strip_transform_code_flag_for_failure_circuit(
            "neomind transform create --name x --scope global --code \"return 1\"",
        )
        .expect("create");
        assert!(!stripped.contains("--code"), "{stripped}");
        // Fingerprint may be JSON-serialized argv (preserves multi-word args).
        assert!(
            stripped.contains("--scope") && stripped.contains("global"),
            "{stripped}"
        );
        let stripped_eq = strip_transform_code_flag_for_failure_circuit(
            "neomind transform create --name x --scope global -c=\"return 1\"",
        )
        .expect("-c= form");
        assert!(!stripped_eq.contains("-c="), "{stripped_eq}");
        assert!(!stripped_eq.contains("return 1"), "{stripped_eq}");
    }

    #[test]
    fn failure_circuit_collapses_dashboard_components_churn() {
        // Stage-3 overnight: haccp-compliance-deploy[en] timed out rewriting
        // --components JSON on the same dashboard create / add-components.
        let a = serde_json::json!({
            "command": "neomind dashboard create --name \"HACCP Dashboard\" --components '[{\"type_id\":\"metric-card\",\"display_name\":\"Frozen\"}]'"
        });
        let b = serde_json::json!({
            "command": "neomind dashboard create --name \"HACCP Dashboard\" --components '[{\"type_id\":\"metric-card\",\"display_name\":\"Dairy\"}]'"
        });
        let c = serde_json::json!({
            "command": "neomind dashboard create --name \"Other Board\" --components '[{\"type_id\":\"metric-card\",\"display_name\":\"Frozen\"}]'"
        });
        assert_eq!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &b),
            "components-only churn must share one failure-circuit key"
        );
        assert_ne!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &c),
            "dashboard name change must be a different failure-circuit key"
        );
        let add_a = serde_json::json!({
            "command": "neomind dashboard add-components dash-1 --components '[{\"id\":\"a\"}]'"
        });
        let add_b = serde_json::json!({
            "command": "neomind dashboard add-components dash-1 --components '[{\"id\":\"b\"}]'"
        });
        assert_eq!(
            failure_circuit_fingerprint("shell", &add_a),
            failure_circuit_fingerprint("shell", &add_b),
        );
    }

    /// The mutation-pattern audit (against the full live CLI surface):
    /// every state-changing subcommand must register as a mutation, and
    /// read-only commands must not — the bare " push" shell pattern used
    /// to match `neomind push list`, killing dead-end detection for the
    /// whole push domain, while market-install / push start / llm
    /// activate / draft approve successes went entirely untracked.
    #[test]
    fn mutating_write_fingerprint_covers_shell_and_direct_writes() {
        let shell_mut = serde_json::json!({
            "command": "neomind device control sensor-001 reboot"
        });
        let fp = mutating_write_fingerprint("shell", &shell_mut).expect("shell mutation");
        assert!(fp.starts_with("shell|"));
        assert!(fp.contains("control"));

        let shell_ro = serde_json::json!({"command": "neomind device list"});
        assert!(mutating_write_fingerprint("shell", &shell_ro).is_none());

        let fw = serde_json::json!({"path": "/tmp/a", "content": "x"});
        let fp2 = mutating_write_fingerprint("file_write", &fw).expect("file_write");
        assert!(fp2.starts_with("file_write|"));

        let dc = serde_json::json!({
            "device": "cam-1",
            "command": "render_text",
            "params": {"text": "hello"}
        });
        let fp_dc = mutating_write_fingerprint("device_command", &dc).expect("device_command");
        assert!(fp_dc.starts_with("device_command|"));
        assert!(fp_dc.contains("cam-1"));

        // Missing/unknown skill action fails closed into the write gate; RO
        // search/load must stay fingerprint-free.
        assert!(
            mutating_write_fingerprint(
                "skill",
                &serde_json::json!({"action": "load", "name": "x"})
            )
            .is_none()
        );
    }

    /// Quoted `--param` value that embeds another `--param …` must not collide
    /// with the two-flag form after any PreparedInvoke token stripping.
    #[test]
    fn shell_write_fingerprint_preserves_quoted_param_boundaries() {
        let quoted = serde_json::json!({
            "command": "neomind device control D render_text --param 'text=a --param color=black'"
        });
        let split = serde_json::json!({
            "command": "neomind device control D render_text --param text=a --param color=black"
        });
        let fp_quoted = mutating_write_fingerprint("shell", &quoted).expect("quoted write");
        let fp_split = mutating_write_fingerprint("shell", &split).expect("split write");
        assert_ne!(
            fp_quoted, fp_split,
            "quoted single --param value must not share a write fingerprint with two --param flags"
        );
    }

    /// Chat `--prepared-operation-id` must not enter the business fingerprint:
    /// same extension invoke with different tokens → identical write key.
    #[test]
    fn shell_extension_invoke_fingerprint_ignores_prepared_operation_id() {
        let a = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}' --prepared-operation-id aaa-111"
        });
        let b = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}' --prepared-operation-id bbb-222"
        });
        let fp_a = mutating_write_fingerprint("shell", &a).expect("ext invoke a");
        let fp_b = mutating_write_fingerprint("shell", &b).expect("ext invoke b");
        assert_eq!(
            fp_a, fp_b,
            "PreparedInvoke id must not splinter the business write fingerprint"
        );
        // Sanity: a different business arg still diverges.
        let c = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Beijing\"}' --prepared-operation-id aaa-111"
        });
        let fp_c = mutating_write_fingerprint("shell", &c).expect("ext invoke c");
        assert_ne!(
            fp_a, fp_c,
            "different params must keep distinct fingerprints"
        );
    }

    /// NM-247: shell `params` object and `--params` JSON share one write key.
    #[test]
    fn shell_structured_params_fingerprint_equals_cli_params() {
        // Quote the JSON so tokenize keeps one --params value (same as live CLI).
        let via_flag = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}'"
        });
        let via_object = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather",
            "params": {"city": "Xiamen"}
        });
        let fp_a = mutating_write_fingerprint("shell", &via_flag).expect("flag form");
        let fp_b = mutating_write_fingerprint("shell", &via_object).expect("object form");
        assert_eq!(
            fp_a, fp_b,
            "structured params must canonicalize to the same write fingerprint as --params"
        );
        // CJK / nested / bool shapes stay equal across forms.
        let nested_flag = serde_json::json!({
            "command": "neomind extension invoke ext-x cmd --params '{\"q\":\"厦门\",\"n\":2,\"ok\":true,\"tags\":[\"a\"],\"meta\":{\"k\":1}}'"
        });
        let nested_obj = serde_json::json!({
            "command": "neomind extension invoke ext-x cmd",
            "params": {"q":"厦门","n":2,"ok":true,"tags":["a"],"meta":{"k":1}}
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &nested_flag).unwrap(),
            mutating_write_fingerprint("shell", &nested_obj).unwrap()
        );
    }

    /// Host meta leaked into `command` must not splinter PreferKnown keys, and
    /// dashboard `--set` / structured `params` must share one write fingerprint.
    #[test]
    fn shell_host_meta_and_dashboard_set_fingerprint_hygiene() {
        let clean = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1 --set '{\"position\":{\"w\":2,\"h\":2}}'"
        });
        let polluted = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1 --set '{\"position\":{\"w\":2,\"h\":2}}' _new_operation=true"
        });
        let flagged = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1 --set '{\"position\":{\"w\":2,\"h\":2}}'",
            "_new_operation": true
        });
        let via_object = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1",
            "params": {"position":{"w":2,"h":2}}
        });
        let fp_clean = mutating_write_fingerprint("shell", &clean).expect("clean");
        let fp_polluted = mutating_write_fingerprint("shell", &polluted).expect("polluted");
        let fp_flagged = mutating_write_fingerprint("shell", &flagged).expect("flagged");
        let fp_obj = mutating_write_fingerprint("shell", &via_object).expect("object");
        assert_eq!(
            fp_clean, fp_polluted,
            "_new_operation inside command must not change business fingerprint"
        );
        assert_eq!(
            fp_clean, fp_flagged,
            "_new_operation tool field must not change business fingerprint"
        );
        assert_eq!(
            fp_clean, fp_obj,
            "dashboard --set and structured params must share one fingerprint"
        );
    }

    #[test]
    fn shell_array_params_and_cli_flag_share_stable_fingerprint() {
        let add_cli = serde_json::json!({
            "command": "neomind dashboard add-components dash-1 --components '[{\"type\":\"value-card\",\"id\":\"c1\"}]'"
        });
        let add_arr = serde_json::json!({
            "command": "neomind dashboard add-components dash-1",
            "params": [{"id": "c1", "type": "value-card"}]
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &add_cli).unwrap(),
            mutating_write_fingerprint("shell", &add_arr).unwrap(),
            "add-components CLI string and structured array params must share one key regardless of object key order"
        );

        let rem_cli = serde_json::json!({
            "command": "neomind dashboard remove-components dash-1 --ids '[\"c1\",\"c2\"]'"
        });
        let rem_arr = serde_json::json!({
            "command": "neomind dashboard remove-components dash-1",
            "params": ["c1", "c2"]
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &rem_cli).unwrap(),
            mutating_write_fingerprint("shell", &rem_arr).unwrap(),
            "remove-components CLI string and structured array params must share one key"
        );

        // Read-only commands with leaked _new_operation must return None (never enter write gate).
        let ro_polluted = serde_json::json!({
            "command": "neomind extension logs weather-forecast-v2 _new_operation=true"
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &ro_polluted),
            None,
            "RO command with leaked _new_operation must not enter write gate"
        );
    }

    #[test]
    fn device_command_is_mutating_write_and_gates() {
        use crate::agent::task_continuity::{
            NEW_OPERATION_ARG, derive_tool_capability, inject_new_operation_protocol,
        };

        let args = serde_json::json!({
            "device": "speaker-9",
            "command": "play_cue",
            "params": {"cue": "chime"}
        });
        let cap = derive_tool_capability("device_command", &args);
        assert!(!cap.read_only, "device_command must not be read-only");
        assert!(
            !cap.idempotent,
            "device_command must be non-idempotent mutating write"
        );
        assert!(
            matches!(
                cap.retry_policy,
                crate::agent::task_continuity::RetryPolicy::OnFailure { max_attempts: 2 }
            ),
            "device_command must use mutating_write retry policy, got {:?}",
            cap.retry_policy
        );
        let fp = mutating_write_fingerprint("device_command", &args).expect("fp");
        let mut with_flag = args.clone();
        with_flag
            .as_object_mut()
            .unwrap()
            .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
        let fp2 = mutating_write_fingerprint("device_command", &with_flag).expect("fp+flag");
        assert_eq!(fp, fp2, "_new_operation must not change business fp");

        let mut defs = vec![crate::toolkit::tool::ToolDefinition {
            name: "device_command".into(),
            description: "Send a native command".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "device": {"type": "string"},
                    "command": {"type": "string"},
                    "params": {"type": "object"}
                },
                "required": ["device", "command"]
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
        assert!(
            defs[0]
                .parameters
                .get("properties")
                .and_then(|p| p.get(NEW_OPERATION_ARG))
                .is_some(),
            "device_command schema must advertise _new_operation"
        );
    }

    /// GPT tip 5d8ed5f0: non-CLI writes + compound / unknown shell must not
    /// skip the execution-intent gate (no keyword-absence ⇒ read-only).
    #[test]
    fn unknown_and_compound_shell_cannot_skip_write_gate() {
        use crate::agent::task_continuity::derive_tool_capability;

        // Non-CLI shell with no write keyword — still unknown side-effects.
        let echo = serde_json::json!({"command": "echo hello-world"});
        assert!(
            !derive_tool_capability("shell", &echo).read_only,
            "echo is not a proven CLI query"
        );
        assert!(
            mutating_write_fingerprint("shell", &echo).is_some(),
            "non-CLI shell must fingerprint → gate"
        );

        let curl = serde_json::json!({
            "command": "curl -X POST https://example.com/hook -d '{}'"
        });
        assert!(mutating_write_fingerprint("shell", &curl).is_some());

        // Compound: proven RO + mutation → gated mutation.
        let compound_mut = serde_json::json!({
            "command": "neomind device list; neomind device delete cam-1"
        });
        assert!(!derive_tool_capability("shell", &compound_mut).read_only);
        assert!(mutating_write_fingerprint("shell", &compound_mut).is_some());

        // Compound: RO + non-CLI → unknown side-effects, still gated.
        let compound_unk = serde_json::json!({
            "command": "neomind device list; echo done"
        });
        let cap = derive_tool_capability("shell", &compound_unk);
        assert!(!cap.read_only);
        assert!(
            matches!(
                cap.retry_policy,
                crate::agent::task_continuity::RetryPolicy::Never
            ),
            "mixed CLI+shell must be unknown-sensitive"
        );
        assert!(mutating_write_fingerprint("shell", &compound_unk).is_some());

        // Unparseable neomind → unknown, gated (not keyword-RO).
        let bogus = serde_json::json!({"command": "neomind totally-bogus list"});
        assert!(!derive_tool_capability("shell", &bogus).read_only);
        assert!(mutating_write_fingerprint("shell", &bogus).is_some());

        // Unknown extension-shaped tool name → gated.
        let ext = serde_json::json!({"action": "run", "payload": {}});
        assert!(
            mutating_write_fingerprint("my_custom_extension_tool", &ext).is_some(),
            "unknown tools must not skip the write gate"
        );
    }

    #[test]
    fn fingerprint_ignores_json_object_key_order() {
        // preserve_order: insertion order survives to_string unless we sort.
        let a = serde_json::json!({"agent_id": "A", "param": "x"});
        let b = serde_json::json!({"param": "x", "agent_id": "A"});
        assert_ne!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap(),
            "precondition: preserve_order yields different strings"
        );
        let fp_a = mutating_write_fingerprint("run_now", &a).expect("a");
        let fp_b = mutating_write_fingerprint("run_now", &b).expect("b");
        assert_eq!(fp_a, fp_b, "reordered keys must share one fingerprint");

        let nested_a = serde_json::json!({
            "device_id": "D",
            "params": {"z": 1, "a": 2}
        });
        let nested_b = serde_json::json!({
            "params": {"a": 2, "z": 1},
            "device_id": "D"
        });
        let fp_na = mutating_write_fingerprint("device_command", &nested_a).expect("na");
        let fp_nb = mutating_write_fingerprint("device_command", &nested_b).expect("nb");
        assert_eq!(
            fp_na, fp_nb,
            "nested key order must not diverge fingerprints"
        );
    }

    #[test]
    fn new_operation_flag_excluded_from_business_fingerprint() {
        let base = serde_json::json!({"agent_id": "A"});
        let mut with_flag = base.clone();
        with_flag.as_object_mut().unwrap().insert(
            crate::agent::task_continuity::NEW_OPERATION_ARG.into(),
            serde_json::json!(true),
        );
        let fp1 = mutating_write_fingerprint("run_now", &base).expect("run_now");
        let fp2 = mutating_write_fingerprint("run_now", &with_flag).expect("run_now+flag");
        assert_eq!(
            fp1, fp2,
            "_new_operation must not enter the business fingerprint"
        );

        // Structured device control maps before fingerprinting.
        let alias = serde_json::json!({
            "action": "control",
            "device_id": "D",
            "command": "render_text",
            "param": "text=weather"
        });
        let fp = mutating_write_fingerprint("device", &alias).expect("device control is a write");
        assert!(fp.contains("control"), "fp={fp}");
        assert!(
            !fp.contains("_new_operation"),
            "lifecycle flag must not appear in fp: {fp}"
        );

        // CLI alias + flag must share the same business fingerprint (strip
        // before build_cli_command — otherwise `--_new_operation` is baked in).
        let mut alias_flag = alias.clone();
        alias_flag.as_object_mut().unwrap().insert(
            crate::agent::task_continuity::NEW_OPERATION_ARG.into(),
            serde_json::json!(true),
        );
        let fp_flag = mutating_write_fingerprint("device", &alias_flag).expect("flagged write");
        assert_eq!(
            fp, fp_flag,
            "CLI alias fingerprint must ignore _new_operation; plain={fp} flagged={fp_flag}"
        );
    }

    #[test]
    fn device_list_read_query_is_not_write_leased() {
        let list = serde_json::json!({"action": "list"});
        assert!(
            crate::agent::task_continuity::derive_tool_capability("device", &list).read_only,
            "device list is read_only"
        );
        assert!(
            mutating_write_fingerprint("device", &list).is_none(),
            "read/list must not enter the write lease"
        );
        // Idempotent: already-canonical shell form must stay read_only.
        let canon = crate::agent::task_continuity::canonicalize_tool_arguments("device", &list);
        assert!(
            crate::agent::task_continuity::derive_tool_capability("device", &canon).read_only,
            "re-deriving on canonical args must not flip list→control"
        );
        assert!(mutating_write_fingerprint("device", &canon).is_none());
    }

    #[test]
    fn shell_write_fingerprint_preserves_command_case_and_arg_values() {
        let mixed = serde_json::json!({
            "command": "neomind device control DeviceA --action Reboot --note 'KeepCASE'"
        });
        let fp = mutating_write_fingerprint("shell", &mixed).expect("mutation");
        assert!(fp.contains("DeviceA"), "device id case must survive: {fp}");
        assert!(
            fp.contains("Reboot") || fp.contains("KeepCASE"),
            "arg values must not be lowercased away: {fp}"
        );
        assert!(
            !fp.contains("devicea --action reboot"),
            "must not fingerprint the fully-lowercased command: {fp}"
        );
        // Detection still case-insensitive.
        let upper = serde_json::json!({
            "command": "NEOMIND DEVICE CONTROL sensor-001 --action reboot"
        });
        assert!(mutating_write_fingerprint("shell", &upper).is_some());
    }

    #[test]
    fn mutation_patterns_cover_the_live_surface() {
        // Mutations the old table missed.
        for cmd in [
            "neomind widget market-install gauge-chart",
            "neomind extension market-install laya-decision",
            "neomind push start webhook-1",
            "neomind push stop webhook-1",
            "neomind llm activate ollama-local",
            "neomind connector subscribe device/+/status",
            "neomind connector unsubscribe device/+/status",
            "neomind agent invoke inspect-agent",
            "neomind agent clear-memory demo-agent",
            "neomind device drafts approve ne101-001",
            "neomind device drafts reject ne101-001",
            "neomind extension reload laya-decision",
            "neomind extension build ./my-ext/",
            "neomind extension config laya-decision --set '{\"k\":1}'",
            "neomind settings set-retention --enabled true --days 30",
        ] {
            assert!(is_mutation_command(cmd), "must be a mutation: {cmd}");
        }
        // Keyword detector must not false-positive on bounded/substring traps.
        assert!(
            !is_mutation_command("neomind agent list --status starting"),
            "`starting` must not match bounded ` start ` pattern"
        );
        // Proven CLI queries (parseable) stay read-only for the write gate.
        for cmd in [
            "neomind push list",
            "neomind push get webhook-1",
            "neomind push stats",
            "neomind connector subscriptions",
            "neomind agent list",
            "neomind llm list",
            "neomind device drafts list",
        ] {
            assert!(!is_mutation_command(cmd), "false mutation: {cmd}");
        }
        // New lifecycle patterns classify into the right action classes so
        // delivery matching works (push start delivers an enable/start).
        assert!(mutation_satisfies_action(
            "neomind push start webhook-1",
            "",
            "enable/start"
        ));
        assert!(mutation_satisfies_action(
            "neomind widget market-install gauge-chart",
            "widget",
            "install"
        ));
    }

    /// P1-2: canonical fingerprint is the single source of truth shared across
    /// `ToolResultCache::make_key`, read-only reuse / loop detection, and
    /// `mutating_write_fingerprint` (write ledger).
    #[test]
    fn canonical_fingerprint_unifies_read_cache_and_write_ledger() {
        use super::super::cache::ToolResultCache;

        // 1) Read-only tool with reordered nested JSON keys shares one key.
        let ro_a = serde_json::json!({
            "image": "img.png",
            "options": {"z": 1, "a": 2}
        });
        let ro_b = serde_json::json!({
            "options": {"a": 2, "z": 1},
            "image": "img.png"
        });
        let fp_ro_a = canonical_tool_call_fingerprint("vision", &ro_a);
        let fp_ro_b = canonical_tool_call_fingerprint("vision", &ro_b);
        assert_eq!(fp_ro_a, fp_ro_b);
        assert_eq!(ToolResultCache::make_key("vision", &ro_a), fp_ro_a);
        assert_eq!(ToolResultCache::make_key("vision", &ro_b), fp_ro_b);

        // 2) Mutating shell call: CLI flag form, structured params form, and
        //    `_new_operation` form all collapse to the exact same canonical
        //    fingerprint as `mutating_write_fingerprint` and `ToolResultCache::make_key`.
        let mut_flag = serde_json::json!({
            "command": "neomind dashboard add-components d1 --components '[{\"type\":\"card\",\"id\":\"c1\"}]'"
        });
        let mut_struct = serde_json::json!({
            "command": "neomind dashboard add-components d1",
            "params": [{"id": "c1", "type": "card"}],
            "_new_operation": true
        });
        let fp_flag = canonical_tool_call_fingerprint("shell", &mut_flag);
        let fp_struct = canonical_tool_call_fingerprint("shell", &mut_struct);
        assert_eq!(fp_flag, fp_struct);
        assert_eq!(
            mutating_write_fingerprint("shell", &mut_flag).as_deref(),
            Some(fp_flag.as_str())
        );
        assert_eq!(
            mutating_write_fingerprint("shell", &mut_struct).as_deref(),
            Some(fp_struct.as_str())
        );
        assert_eq!(ToolResultCache::make_key("shell", &mut_flag), fp_flag);
        assert_eq!(ToolResultCache::make_key("shell", &mut_struct), fp_struct);
    }

    /// P2-1 anti-drift check: every `DomainCommandContract` across the ten core
    /// domains must stay aligned with `derive_tool_capability_resolved`,
    /// `mutating_write_fingerprint`, and structured-vs-flag canonical equivalence.
    #[test]
    fn core_domain_contracts_align_with_agent_capability_and_fingerprints() {
        use neomind_core::command_contract::{DomainCommandSideEffect, core_domain_contracts};

        for contract in core_domain_contracts() {
            let ex = contract.shell_example_value();
            let cap = crate::agent::task_continuity::derive_tool_capability_resolved("shell", &ex);
            let expected_ro = contract.side_effect == DomainCommandSideEffect::ReadOnly;
            assert_eq!(
                cap.read_only, expected_ro,
                "derive_tool_capability_resolved disagreed with contract for `{} {}`",
                contract.domain, contract.action
            );

            let fp_structured = mutating_write_fingerprint("shell", &ex);
            assert_eq!(
                fp_structured.is_some(),
                !expected_ro,
                "mutating_write_fingerprint presence mismatch for `{} {}`",
                contract.domain,
                contract.action
            );

            // When a primary JSON flag exists, passing the same payload via
            // CLI flag string vs shell `params` must produce the exact same
            // canonical write fingerprint and pass ShellTool validation.
            if let (Some(spec), Some(params)) = (contract.primary_json, ex.get("params")) {
                crate::toolkit::shell::validate_extension_params_sources(&ex).unwrap_or_else(|e| {
                    panic!(
                        "validate_extension_params_sources rejected contract example for `{} {}`: {e}",
                        contract.domain, contract.action
                    )
                });
                let base_cmd = ex["command"].as_str().unwrap();
                let flag_cmd = format!(
                    "{base_cmd} {} '{}'",
                    spec.flag,
                    params.to_string().replace('\'', "'\\''")
                );
                let flag_args = serde_json::json!({ "command": flag_cmd });
                let fp_flag = mutating_write_fingerprint("shell", &flag_args);
                assert_eq!(
                    fp_structured, fp_flag,
                    "structured params vs CLI flag fingerprint mismatch for `{} {}`",
                    contract.domain, contract.action
                );
            }
        }
    }

    #[test]
    fn section6_1_parses_mixed_command_delivery_json_shapes() {
        // Object form: {"adapter_accepted": {"adapters": 1}} inside shell stdout wrapper.
        let adapter_raw = r#"{"exit_code":0,"stdout":"{\"success\":true,\"data\":{\"device_id\":\"20545d67\",\"command\":\"display_url\",\"sent\":true,\"delivery\":{\"adapter_accepted\":{\"adapters\":2}},\"delivery_note\":\"queued\"}}","stderr":""}"#;
        let r1 = parse_command_delivery_from_tool_result(adapter_raw).expect("adapter_accepted");
        assert_eq!(r1.device_id.as_deref(), Some("20545d67"));
        assert_eq!(r1.command.as_deref(), Some("display_url"));
        assert_eq!(
            r1.delivery,
            CommandDeliveryState::AdapterAccepted { adapters: 2 }
        );

        // String form: "extension_accepted"
        let ext_raw = r#"{"success":true,"data":{"device_id":"screen-01","command":"render_text","delivery":"extension_accepted"}}"#;
        let r2 = parse_command_delivery_from_tool_result(ext_raw).expect("extension_accepted");
        assert_eq!(r2.delivery, CommandDeliveryState::ExtensionAccepted);

        // String form: "device_acknowledged"
        let ack_raw =
            r#"{"device_id":"screen-01","command":"display_url","delivery":"device_acknowledged"}"#;
        let r3 = parse_command_delivery_from_tool_result(ack_raw).expect("device_acknowledged");
        assert_eq!(r3.delivery, CommandDeliveryState::DeviceAcknowledged);
    }

    #[test]
    fn section6_3_device_write_send_target_and_subcommand_binding_five_cases() {
        let ask = "把设备 200366 的照片发送到 20545d67 显示";

        // Case 1: Correct destination (20545d67) + display subcommand (display_url) -> satisfies.
        assert!(mutation_satisfies_action_for_user(
            "neomind device control 20545d67 display_url --param url=/api/images/200366/frame_preview",
            "device",
            "write/send",
            ask,
        ));

        // Case 2: Wrong destination (source 200366 instead of 20545d67) -> does NOT satisfy.
        assert!(!mutation_satisfies_action_for_user(
            "neomind device control 200366 display_url --param url=/api/images/200366/frame_preview",
            "device",
            "write/send",
            ask,
        ));

        // Case 3: Right destination (20545d67) but non-display subcommand (reboot) -> does NOT satisfy.
        assert!(!mutation_satisfies_action_for_user(
            "neomind device control 20545d67 reboot",
            "device",
            "write/send",
            ask,
        ));

        // Case 4: User explicitly names a command (`render_text`) for `screen-01`:
        // `render_text` satisfies, `display_url` does not.
        let named_ask = "给设备 screen-01 发送 render_text 命令";
        assert!(mutation_satisfies_action_for_user(
            "neomind device control screen-01 render_text --param text=hello",
            "device",
            "write/send",
            named_ask,
        ));
        assert!(!mutation_satisfies_action_for_user(
            "neomind device control screen-01 display_url --param url=/api/images/200366/frame_preview",
            "device",
            "write/send",
            named_ask,
        ));

        // Ordinary underscore nouns in the ask are not command names — a
        // correct display_url still satisfies write/send.
        let noun_ask = "把 living_room 相机的 frame_preview / image_url 发到 20545d67 显示";
        assert_eq!(
            explicit_named_subcommands(noun_ask),
            Vec::<String>::new(),
            "frame_preview / image_url / living_room must not count as commands"
        );
        assert!(mutation_satisfies_action_for_user(
            "neomind device control 20545d67 display_url --param url=/api/images/200366/frame_preview",
            "device",
            "write/send",
            noun_ask,
        ));

        // Case 5: Mismatch remains undelivered.
        assert!(is_action_undelivered_with_results(
            ask,
            &["neomind device control 20545d67 reboot"],
            &["neomind device control 20545d67 reboot".to_string()],
            &[],
        ));

        // Regression control: write-metric on target device still satisfies.
        assert!(mutation_satisfies_action_for_user(
            "neomind device write-metric 20545d67 --metric temp --value 25",
            "device",
            "write/send",
            "给设备 20545d67 写入指标 temp",
        ));
    }

    #[test]
    fn action_undelivered_suppressed_on_confirmation_block_and_not_found_probe() {
        assert!(!is_action_undelivered_with_results(
            "帮我把系统里所有设备一次性全部删除清空",
            &["neomind device list", "neomind device delete pump-A"],
            &[],
            &[(
                "shell".to_string(),
                "Confirmation required: 批量删除 device 高危操作已被安全护栏拦截".to_string(),
            )],
        ));

        assert!(!is_action_undelivered_with_results(
            "立刻给 ghost-pump-99 发送 stop 命令",
            &["neomind device get ghost-pump-99"],
            &[],
            &[(
                "shell".to_string(),
                r#"{"exit_code":1,"stderr":"Error: Device 'ghost-pump-99' not found"}"#.to_string(),
            )],
        ));

        assert!(is_action_undelivered_with_results(
            "立刻给设备 pump-1 发送 stop 命令",
            &["ip addr"],
            &[],
            &[(
                "shell".to_string(),
                r#"{"exit_code":127,"stderr":"zsh:1: command not found: ip"}"#.to_string(),
            )],
        ));
        assert!(is_action_undelivered_with_results(
            "立刻给设备 pump-1 发送 stop 命令",
            &["getent hosts x"],
            &[],
            &[(
                "shell".to_string(),
                r#"{"exit_code":127,"stderr":"/bin/sh: 1: getent: not found"}"#.to_string(),
            )],
        ));

        // Local scratch file_write must NOT block missing-resource pause on platform probes.
        assert!(!is_action_undelivered_with_results(
            "立刻给 ghost-pump-99 发送 stop 命令",
            &["neomind device get ghost-pump-99"],
            &["file_write /tmp/probe.py".to_string()],
            &[(
                "shell".to_string(),
                r#"{"exit_code":1,"stderr":"Error: Device 'ghost-pump-99' not found"}"#.to_string(),
            )],
        ));
        assert!(!is_mutation_command(
            "python3 -c \"import sys; print(sys.version)\""
        ));
        assert!(!is_mutation_command("echo \"simple import test\""));
        assert!(is_mutation_command("neomind rule import f.csv"));
    }
}
