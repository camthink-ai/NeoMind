use super::confirm::starts_with_explicit_bulk_confirm_prefix;
use super::*;

/// Clear temporary skill bodies at the start of a user turn.
///
/// Call from stream entry points only (not mid-turn guide-recovery clears).
/// Does **not** touch [`TaskState`] — Continue / Correct / Cancel / write-gate
/// fingerprints must survive so multi-turn tasks stay coherent without keeping
/// every skill guide forever.
pub async fn begin_user_turn_clear_transient_skills(llm: &crate::llm::LlmInterface) {
    llm.clear_skill_context().await;
    llm.pin_turn_timestamp().await;
}

/// Whether `text` is a plain-text Unknown re-run confirm phrase.
///
/// Phrases alone never grant — [`AgentInternalState::accept_user_message`]
/// consumes a unique valid pending [`ConfirmRequest`] first.
pub fn is_authorize_new_operation_phrase(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    matches!(
        lower.as_str(),
        "确认重跑"
            | "允许重跑"
            | "确认再执行"
            | "authorize re-run"
            | "confirm re-run"
            | "confirm rerun"
            | "authorize new operation"
            | "yes re-run"
            | "yes, re-run"
    )
}

/// True when the user's message is a short continuation prompt (e.g. `"继续"`,
/// `"continue"`, `"接着"`, `"resume"`).
pub(crate) fn is_continuation_phrase(text: &str) -> bool {
    matches!(
        parse_user_user_directive_continue(text),
        Some(TaskDirective::Continue)
    )
}

fn parse_user_user_directive_continue(text: &str) -> Option<TaskDirective> {
    parse_user_directive(text)
}

/// Parse a user utterance into an **explicit** control directive only.
///
/// Round 1: ordinary text is a Turn (no SetGoal / no re-execute whitelist).
/// Supplement / follow-up / correct / new need are left for the model from
/// context. Only short Continue / Cancel / Correct control phrases map here.
/// Confirm re-run phrases are handled separately via confirm-request
/// consumption — they are **not** directives that grant without a request.
pub fn parse_user_directive(text: &str) -> Option<TaskDirective> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_lowercase();
    if starts_with_explicit_bulk_confirm_prefix(t, &lower) {
        return None;
    }

    // Cancel (zh/en) — exact control phrases only so domain requests like
    // "取消告警规则" / "取消定时推送" / "cancel schedule for pump-1" remain ordinary Turns.
    let bare_cancel = lower.trim_end_matches(['。', '！', '!', '.', ' ']);
    if matches!(
        bare_cancel,
        "取消"
            | "取消任务"
            | "取消操作"
            | "取消执行"
            | "取消删除"
            | "算了"
            | "停止"
            | "别做了"
            | "cancel"
            | "cancel task"
            | "cancel deletion"
            | "cancel delete"
            | "stop"
            | "abort"
            | "never mind"
            | "nevermind"
    ) {
        return Some(TaskDirective::Cancel);
    }

    // Continue — resume same operation; write facts stay gated.
    let bare_continue = lower.trim_end_matches(['。', '！', '!', '.', '？', '?', '~', ' ']);
    if matches!(
        bare_continue,
        "继续"
            | "继续吧"
            | "继续做"
            | "请继续"
            | "接着"
            | "接着做"
            | "continue"
            | "go on"
            | "keep going"
            | "please continue"
            | "resume"
    ) {
        return Some(TaskDirective::Continue);
    }

    // Confirm re-run phrases are NOT directives here — they must go through
    // accept_user_message → consume_unique_pending_confirm (request lifecycle).
    // See [`is_authorize_new_operation_phrase`].

    // Correction control phrases update goal fields only (do not lift gates).
    if let Some(rest) = t.strip_prefix("改成") {
        let goal = rest.trim();
        if !goal.is_empty() {
            return Some(correct_directive_from_text(goal));
        }
    }
    if lower.starts_with("change to ") || lower.starts_with("instead ") {
        let goal = if let Some(r) = lower.strip_prefix("change to ") {
            r.trim()
        } else {
            lower.trim_start_matches("instead").trim()
        };
        if !goal.is_empty() {
            return Some(correct_directive_from_text(goal));
        }
    }
    // Structural Chinese contrast ("不是 A，是 B" / "不是 A 而是 B"): strip
    // interrogative "是不是" first and ignore questions so queries like
    // "帮我查一下状态是不是正常" never get misclassified as TaskDirective::Correct.
    if t.chars().count() < 80 && !t.ends_with('?') && !t.ends_with('？') {
        let without_q = t.replace("是不是", "");
        if let Some((_before, after)) = without_q.split_once("不是") {
            if after.contains("而是")
                || after.contains("，是")
                || after.contains(", 是")
                || after.contains(" 是")
            {
                return Some(correct_directive_from_text(t));
            }
        }
    }
    // General reject+prefer route correction (zh/en), e.g. "not webhook,
    // use device-native command". No product-keyword branches.
    if looks_like_route_correction(t) {
        return Some(correct_directive_from_text(t));
    }

    // Ordinary utterances (incl. 「再发送一次」 / long requests) are Turns —
    // not directives. Re-execute is `begin_new_operation`, not a phrase list.
    None
}

fn correct_directive_from_text(text: &str) -> TaskDirective {
    let parsed = parse_correction_constraints(text);
    TaskDirective::Correct {
        goal: text.trim().to_string(),
        object: parsed.object,
        content: parsed.content,
        method: parsed.method,
        exclude_routes: parsed.exclude_routes,
    }
}

/// Lexical classes for delivery routes — general vocabulary only.
pub(super) const NOTIFY_WEBHOOK_TERMS: &[&str] = &[
    "webhook",
    "web hook",
    "推送",
    "push",
    "notification",
    "notify",
    "通知",
    "消息通道",
];
const DEVICE_NATIVE_TERMS: &[&str] = &[
    "device-native",
    "device native",
    "device_command",
    "device command",
    "native command",
    "device control",
    "device",
    "设备原生",
    "设备命令",
    "原生命令",
    "设备",
];
const REJECT_CUES: &[&str] = &[
    "不是",
    "不要",
    "别用",
    "别走",
    "别再",
    "别搞",
    "不用",
    "not ",
    "don't",
    "do not",
    "instead of",
    "rather than",
    "no more",
    "stop using",
    "without ",
];
/// Prefer / switch-to cues. Bare Chinese 「用」 is handled via
/// [`STRONG_REJECT_PREFIXES`] so 「不要用设备」 stays a reject.
const PREFER_CUES: &[&str] = &[
    "改用", "改成", "用", "走", "via ", "use ", "prefer ", "with ", "through ",
];
/// Immediate reject compounds that swallow a trailing prefer verb
/// (「不要用…」 / "don't use …").
const STRONG_REJECT_PREFIXES: &[&str] = &[
    "不要用",
    "别用",
    "不用",
    "不要走",
    "别走",
    "don't use ",
    "do not use ",
    "stop using ",
    "instead of ",
    "rather than ",
    "without ",
    "not ",
];

#[derive(Debug, Default)]
struct ParsedCorrectionConstraints {
    method: Option<ExecutionMethod>,
    exclude_routes: Vec<ExcludedRoute>,
    object: Option<String>,
    content: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoutePolarity {
    Rejected,
    Preferred,
    Neutral,
}

fn text_has_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

/// Find `term` in `hay` with ASCII word boundaries (Chinese terms unrestricted).
fn find_term(hay: &str, term: &str) -> Option<usize> {
    if term.is_empty() {
        return None;
    }
    let non_ascii = !term.is_ascii();
    let mut start = 0;
    while let Some(rel) = hay[start..].find(term) {
        let idx = start + rel;
        if non_ascii {
            return Some(idx);
        }
        let before_ok = idx == 0
            || hay
                .as_bytes()
                .get(idx - 1)
                .map(|b| !b.is_ascii_alphanumeric())
                .unwrap_or(true);
        let after = idx + term.len();
        let after_ok = after >= hay.len()
            || hay
                .as_bytes()
                .get(after)
                .map(|b| !b.is_ascii_alphanumeric())
                .unwrap_or(true);
        if before_ok && after_ok {
            return Some(idx);
        }
        start = idx + term.len().max(1);
    }
    None
}

/// Polarity of a route-class mention: cue window immediately before the
/// matched term. Strong reject compounds (「不要用」/ "don't use") beat a
/// bare prefer verb in the same window so opposite corrections stay scoped.
pub(super) fn route_polarity(hay_lower: &str, terms: &[&str]) -> RoutePolarity {
    // Longest term first so "device-native" wins over "device".
    let mut terms_sorted: Vec<&str> = terms.to_vec();
    terms_sorted.sort_by_key(|t| std::cmp::Reverse(t.len()));
    let Some(idx) = terms_sorted.iter().find_map(|t| find_term(hay_lower, t)) else {
        return RoutePolarity::Neutral;
    };
    // Byte-window lookback must land on a UTF-8 boundary — CJK before
    // ASCII terms like "webhook" used to panic mid-char (`saturating_sub(28)`).
    let start = hay_lower.floor_char_boundary(idx.saturating_sub(28));
    let window = &hay_lower[start..idx];
    if STRONG_REJECT_PREFIXES
        .iter()
        .any(|p| window.ends_with(p) || window.contains(p))
    {
        // Prefer the last strong-reject vs last prefer: 「用 webhook」 after
        // comma is a new window; 「不要用设备」 ends with strong reject.
        let reject_at = STRONG_REJECT_PREFIXES
            .iter()
            .filter_map(|c| window.rfind(c).map(|i| i + c.len()))
            .max()
            .unwrap_or(0);
        let prefer_at = PREFER_CUES
            .iter()
            .filter_map(|c| window.rfind(c).map(|i| i + c.len()))
            .max()
            .unwrap_or(0);
        if reject_at >= prefer_at {
            return RoutePolarity::Rejected;
        }
    }
    let preferred = text_has_any(window, PREFER_CUES);
    let rejected = text_has_any(window, REJECT_CUES);
    match (rejected, preferred) {
        (true, false) => RoutePolarity::Rejected,
        (false, true) => RoutePolarity::Preferred,
        (true, true) => {
            let reject_at = REJECT_CUES
                .iter()
                .filter_map(|c| window.rfind(c))
                .max()
                .unwrap_or(0);
            let prefer_at = PREFER_CUES
                .iter()
                .filter_map(|c| window.rfind(c))
                .max()
                .unwrap_or(0);
            if prefer_at >= reject_at {
                RoutePolarity::Preferred
            } else {
                RoutePolarity::Rejected
            }
        }
        (false, false) => RoutePolarity::Neutral,
    }
}

/// True when the utterance rejects/prefers delivery route classes (not a
/// free-form long request). Caps length so ordinary task statements stay Turns.
fn looks_like_route_correction(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 120 || t.ends_with('?') || t.ends_with('？') {
        return false;
    }
    let without_q = t.replace("是不是", "");
    let lower = without_q.to_lowercase();
    let has_notify = text_has_any(&lower, NOTIFY_WEBHOOK_TERMS);
    let has_device = text_has_any(&lower, DEVICE_NATIVE_TERMS);
    let has_reject = text_has_any(&lower, REJECT_CUES);
    if !has_reject {
        return false;
    }
    // Require contrastive route switching (both route classes mentioned, e.g.
    // "not webhook, use device-native command" / "don't use device, use webhook"),
    // or an explicit technical route term paired with a prefer cue — so ordinary
    // task statements like "创建规则，温度正常时不要发通知" stay ordinary Turns.
    if has_notify && has_device {
        return true;
    }
    const EXPLICIT_ROUTE_TERMS: &[&str] = &[
        "webhook",
        "web hook",
        "device-native",
        "device native",
        "device_command",
        "device command",
        "native command",
        "设备原生",
        "设备命令",
        "原生命令",
        "消息通道",
    ];
    text_has_any(&lower, EXPLICIT_ROUTE_TERMS) && text_has_any(&lower, PREFER_CUES)
}

fn parse_correction_constraints(text: &str) -> ParsedCorrectionConstraints {
    let lower = text.to_lowercase();
    let mut out = ParsedCorrectionConstraints {
        object: extract_object(text),
        content: extract_content_fragment(text),
        ..Default::default()
    };
    let notify = route_polarity(&lower, NOTIFY_WEBHOOK_TERMS);
    let device = route_polarity(&lower, DEVICE_NATIVE_TERMS);

    // Only exclude the route that is explicitly rejected — never the preferred one.
    if notify == RoutePolarity::Rejected {
        out.exclude_routes
            .push(ExcludedRoute::NotificationOrWebhook);
    }
    if device == RoutePolarity::Rejected {
        out.exclude_routes.push(ExcludedRoute::DeviceNativeCommand);
    }
    // Prefer device-native only when device is preferred (or mentioned without
    // being rejected while notify is rejected — classic "not webhook, use device").
    if device == RoutePolarity::Preferred
        || (device == RoutePolarity::Neutral
            && notify == RoutePolarity::Rejected
            && text_has_any(&lower, DEVICE_NATIVE_TERMS))
    {
        out.method = Some(ExecutionMethod::DeviceNativeCommand);
    }
    out
}

/// Canonical goal-object form: `device:<id>`. Display names are not stored;
/// bare ids / `device:id` / `@`-style tokens normalize to the same key.
pub fn canonicalize_goal_object(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    let lower = t.to_lowercase();
    // 【device `id`】 / device:`id` / device:id
    if let Some(rest) = lower
        .strip_prefix("device:")
        .or_else(|| lower.strip_prefix("device/"))
        .or_else(|| lower.strip_prefix("@device:"))
        .or_else(|| lower.strip_prefix("@device/"))
        .or_else(|| lower.strip_prefix("@device "))
    {
        let id = rest
            .trim()
            .trim_matches('`')
            .trim_matches('"')
            .trim_matches('\'')
            .trim();
        if !id.is_empty() {
            return format!("device:{id}");
        }
    }
    // Bare device-like id (cam-1, EK410, green_01).
    if t.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && t.len() >= 2
    {
        return format!("device:{}", t.to_lowercase());
    }
    // Fallback: keep trimmed original (display-only residue).
    t.to_string()
}

/// True when two object strings name the same device (type+id), ignoring
/// display-name wrappers.
pub fn goal_objects_equivalent(a: &str, b: &str) -> bool {
    let ca = canonicalize_goal_object(a);
    let cb = canonicalize_goal_object(b);
    if ca.is_empty() || cb.is_empty() {
        return false;
    }
    if ca == cb {
        return true;
    }
    let bare = |s: &str| s.strip_prefix("device:").unwrap_or(s).trim().to_lowercase();
    bare(&ca) == bare(&cb)
}

/// Byte index of an ASCII `needle` in `haystack`, compared with
/// `eq_ignore_ascii_case` on the **original** bytes. Do not search a
/// lowercased copy and slice the original — chars like `İ` / `K` (U+212A)
/// change byte length under `to_lowercase()`, and the offset panics.
fn find_ascii_prefix_ci(haystack: &str, needle: &str) -> Option<usize> {
    debug_assert!(needle.is_ascii());
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    for i in 0..=(h.len() - n.len()) {
        if !haystack.is_char_boundary(i) {
            continue;
        }
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
    }
    None
}

pub(super) fn extract_object(text: &str) -> Option<String> {
    // Prefer device-like tokens (EK410, green-01, …). Store bare id;
    // [`goal_objects_equivalent`] treats name / id / `device:id` / `@` alike.
    for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
        if token.len() >= 3
            && token.chars().any(|c| c.is_ascii_digit())
            && token.chars().any(|c| c.is_ascii_alphabetic())
        {
            return Some(token.to_string());
        }
    }
    // `device:id` / @device id already in text → bare id.
    for prefix in ["device:", "@device:", "@device/", "device/"] {
        if let Some(idx) = find_ascii_prefix_ci(text, prefix) {
            let rest = &text[idx + prefix.len()..];
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !id.is_empty() {
                return Some(id);
            }
        }
    }
    None
}

/// Optional content fragment from quotes; None keeps prior TaskState.content.
fn extract_content_fragment(text: &str) -> Option<String> {
    for (open, close) in [('「', '」'), ('"', '"'), ('“', '”'), ('\'', '\'')] {
        if let Some(start) = text.find(open) {
            let rest = &text[start + open.len_utf8()..];
            if let Some(end) = rest.find(close) {
                let inner = rest[..end].trim();
                if !inner.is_empty() && inner.chars().count() <= 80 {
                    return Some(inner.to_string());
                }
            }
        }
    }
    None
}

/// Whether a mutating tool call matches a user-excluded delivery route.
pub fn mutating_call_excluded_route(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> Option<ExcludedRoute> {
    let real = crate::tools::resolve_tool_name(tool_name);
    // Structured device command maps to the device-native exclusion class.
    if real == "device_command" {
        return Some(ExcludedRoute::DeviceNativeCommand);
    }
    let canonical = canonicalize_tool_arguments(tool_name, arguments);
    let cmd = canonical
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    if !cmd.is_empty() && cmd.contains("neomind device control") {
        return Some(ExcludedRoute::DeviceNativeCommand);
    }
    if cmd.is_empty() {
        // Non-shell structured tools: treat message/push-shaped names as notify.
        if real == "message" || real.contains("push") || real.contains("webhook") {
            return Some(ExcludedRoute::NotificationOrWebhook);
        }
        return None;
    }
    if is_notification_or_webhook_mutation(&cmd) {
        Some(ExcludedRoute::NotificationOrWebhook)
    } else {
        None
    }
}

pub(super) fn is_notification_or_webhook_mutation(cmd_lower: &str) -> bool {
    let c = cmd_lower.trim();
    if c.contains("neomind push") {
        // Read-only push queries are not gated here (caller only passes
        // mutating fingerprints); still exclude any push mutation verb.
        return !(c.contains(" push list")
            || c.contains(" push get")
            || c.contains(" push stats")
            || c.ends_with(" push"));
    }
    if c.contains("neomind message") {
        return !(c.contains(" message list")
            || c.contains(" message get")
            || c.contains(" message history")
            || c.contains(" message read"));
    }
    // Generic webhook configuration / enablement (not device control).
    if c.contains("webhook")
        && (c.contains("create")
            || c.contains("update")
            || c.contains("add")
            || c.contains("enable")
            || c.contains("start")
            || c.contains("set ")
            || c.contains("config"))
    {
        return true;
    }
    false
}
