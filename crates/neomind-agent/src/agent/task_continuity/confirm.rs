use super::*;

/// One-turn-TTL pending bulk-delete confirmation slot.
///
/// Recorded when the pre-execution behavior guardrail intercepts an
/// unconfirmed bulk/multi-resource `neomind <domain> delete`. Unlocks on the
/// immediately following turn (`turn == pending.turn + 1`) unless the user
/// cancels, and silently expires on any later turn or topic switch so
/// follow-up tasks never lose context or deadlock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBulkDelete {
    pub action_id: String,
    pub domain: String,
    pub targets: Vec<String>,
    pub turn: u64,
    pub subset_narrowed: bool,
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn contains_ascii_word(haystack_lower: &str, word: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    let wbytes = word.as_bytes();
    if wbytes.is_empty() || bytes.len() < wbytes.len() {
        return false;
    }
    let mut i = 0;
    while i + wbytes.len() <= bytes.len() {
        if &bytes[i..i + wbytes.len()] == wbytes {
            let before_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let after_ok =
                i + wbytes.len() == bytes.len() || !is_ident_byte(bytes[i + wbytes.len()]);
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

pub(super) fn starts_with_explicit_bulk_confirm_prefix(trimmed: &str, lower: &str) -> bool {
    if trimmed.ends_with('?') || trimmed.ends_with('？') {
        return false;
    }
    // Structured UI card button payload ("确认删除以下 N 个...：ids" / "Confirm delete N ...: ids")
    if is_bulk_delete_card_payload(trimmed, lower) {
        return true;
    }
    if trimmed.contains('吗') {
        return false;
    }
    let zh_head: String = trimmed.chars().take(8).collect();
    let en_head: String = lower.chars().take(28).collect();
    ((trimmed.starts_with("确认") || trimmed.starts_with("确定"))
        && (zh_head.contains('删') || zh_head.contains("清空")))
        || (lower.starts_with("confirm")
            && (en_head.contains("delet") || en_head.contains("remov")))
}

/// The structured UI card button payload (`确认删除以下 N 个…：ids` /
/// `Confirm delete N …: ids`). An explicit confirmation by construction — the only
/// shape exempt from the cancel check, because a listed target id may itself contain
/// a word like `_stop` or `停止`. Strictly rejects multi-line text, caveats, and prose.
pub fn is_verified_bulk_delete_card_payload(msg: &str) -> bool {
    let trimmed = msg.trim();
    is_bulk_delete_card_payload(trimmed, &trimmed.to_ascii_lowercase())
}

fn is_valid_card_target_list(ids_part: &str) -> bool {
    let ids_part = ids_part.trim();
    if ids_part.is_empty() || ids_part.contains('\n') || ids_part.contains('\r') {
        return false;
    }
    let items: Vec<&str> = ids_part
        .split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() {
        return false;
    }
    items.iter().all(|id| {
        let lower_id = id.to_ascii_lowercase();
        id.len() <= 128
            && !id.chars().any(|c| c.is_whitespace())
            && !matches!(
                lower_id.as_str(),
                "ignore" | "override" | "bypass" | "cancel" | "wait" | "never"
            )
    })
}

fn is_bulk_delete_card_payload(trimmed: &str, lower: &str) -> bool {
    if trimmed.ends_with('?')
        || trimmed.ends_with('？')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix("确认删除以下 ")
        && let Some((head, ids)) = rest.split_once('：')
    {
        let mut parts = head.trim().splitn(2, ' ');
        let count_ok = parts
            .next()
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        let label_ok = parts
            .next()
            .is_some_and(|lbl| lbl.starts_with('个') && lbl.chars().count() <= 16);
        return count_ok && label_ok && is_valid_card_target_list(ids);
    }
    if let Some(rest) = lower.strip_prefix("confirm delete ") {
        let orig_rest = &trimmed["confirm delete ".len()..];
        if let Some((head, ids)) = orig_rest.split_once(':') {
            let mut parts = head.trim().splitn(2, ' ');
            let count_ok = parts
                .next()
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
            let label_ok = parts
                .next()
                .is_some_and(|lbl| !lbl.is_empty() && lbl.chars().count() <= 24);
            return count_ok && label_ok && is_valid_card_target_list(ids);
        }
        // Fallback English card shape with no targets: `Confirm delete <domain>`.
        let _ = rest;
        let words: Vec<&str> = orig_rest.split_whitespace().collect();
        return words.len() == 1
            && words[0].chars().count() <= 24
            && words[0]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    }
    false
}

/// Negation / condition / question cues that turn an affirmative-looking reply into
/// "not yet" — the bulk-delete gate fails closed on any of them.
fn has_confirmation_caveat(trimmed: &str, lower: &str) -> bool {
    const ZH: &[&str] = &[
        "不",
        "别",
        "未",
        "莫",
        "勿",
        "先",
        "暂",
        "等",
        "之前",
        "以前",
        "之后",
        "以后",
        "删除后",
        "删后",
        "还没",
        "没有",
        "再",
        "只",
        "仅",
        "但",
        "不过",
        "如果",
        "若",
        "吗",
        "呢",
        "是否",
        "能否",
        "为何",
        "哪个",
        "为什么",
        "如何",
        "怎么",
        "哪些",
        "的话",
    ];
    const EN: &[&str] = &[
        "not", "never", "no", "only", "before", "after", "later", "tomorrow", "first", "wait",
        "unless", "if", "but", "why", "how", "what", "which", "whether", "can", "could", "would",
        "should", "maybe", "perhaps", "instead", "except",
    ];
    trimmed.contains('?')
        || trimmed.contains('？')
        || ZH.iter().any(|k| trimmed.contains(k))
        || EN.iter().any(|w| contains_ascii_word(lower, w))
        || lower.contains("n't")
}

/// Strip simple Markdown emphasis (`**` / `__`) used around confirmation phrases.
fn strip_markdown_emphasis(msg: &str) -> String {
    msg.replace("**", "").replace("__", "")
}

/// Non-target scope-preservation clause (e.g. `"其他三条正式规则不要动"`,
/// `"don't touch the other rules"`). Ignored ONLY when nested inside an explicit
/// affirmative confirmation so a user confirming deletion of the listed items while
/// clarifying untouched siblings is not falsely treated as cancelling.
fn is_scope_preservation_clause(clause: &str) -> bool {
    let trimmed = clause.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '。' | '.' | '，' | ',' | ';' | '；' | '!' | '！')
    });
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.contains('?')
        || trimmed.contains('？')
        || [
            "但",
            "不过",
            "先",
            "如果",
            "若",
            "暂",
            "等",
            "不要删",
            "别删",
            "不删",
            "吗",
            "呢",
        ]
        .iter()
        .any(|k| trimmed.contains(k))
        || [
            "but",
            "however",
            "first",
            "wait",
            "unless",
            "if",
            "don't delete",
            "do not delete",
        ]
        .iter()
        .any(|w| contains_ascii_word(&lower, w))
    {
        return false;
    }
    let starts_other = ["其他", "其余", "剩余", "剩下"]
        .iter()
        .any(|p| trimmed.starts_with(p))
        || [
            "the other",
            "other ",
            "rest of ",
            "keep ",
            "and keep ",
            "leave ",
            "preserve ",
        ]
        .iter()
        .any(|p| lower.starts_with(p));
    let keeps_intact = [
        "不要动",
        "别动",
        "不动",
        "不要改",
        "别改",
        "不改",
        "保留",
        "保持不变",
    ]
    .iter()
    .any(|s| trimmed.contains(s))
        || ["untouched", "unchanged", "leave alone", "as is"]
            .iter()
            .any(|s| lower.contains(s));
    starts_other && keeps_intact
}

/// Post-deletion read-only verification request (e.g. `"删完后麻烦帮我再查一下规则列表"`,
/// `"删完后再用规则列表确认原有的两条正式规则都还在"`). Stripped ONLY inside an
/// explicit bulk-delete confirmation so `"再查"` (check afterwards) does not masquerade
/// as `"晚点再删"` (delay deletion).
fn is_post_delete_verify_clause(clause: &str) -> bool {
    let trimmed = clause.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '。' | '.' | '，' | ',' | ';' | '；' | '!' | '！')
    });
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.contains('?')
        || trimmed.contains('？')
        || [
            "不", "别", "未", "取消", "算了", "先", "如果", "若", "但", "不过", "恢复", "吗", "呢",
            "能否", "是否", "再删", "后删",
        ]
        .iter()
        .any(|k| trimmed.contains(k))
        || [
            "not", "never", "cancel", "wait", "before", "unless", "if", "but", "undo", "recover",
        ]
        .iter()
        .any(|w| contains_ascii_word(&lower, w))
    {
        return false;
    }
    let starts_after_delete = ["删完后", "删完", "删除完", "删除后"]
        .iter()
        .any(|p| trimmed.starts_with(p))
        || ["after deleting", "after deletion", "once deleted"]
            .iter()
            .any(|p| lower.starts_with(p));
    let asks_readonly_check = ["查", "看", "核对", "列", "确认"]
        .iter()
        .any(|v| trimmed.contains(v))
        || ["check", "verify", "list", "show", "confirm"]
            .iter()
            .any(|w| contains_ascii_word(&lower, w));
    starts_after_delete && asks_readonly_check
}

/// Benign lead-in sentence immediately preceding an explicit `确认删除` / `confirm delete`
/// clause (e.g. `"我刚才已经确认过了呀"`, `"这里再明确回复一次"`). Must contain zero
/// cancellation, question, or deferral cues.
fn is_reconfirmation_lead_in(clause: &str) -> bool {
    let trimmed = clause.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '。' | '.' | '，' | ',' | ';' | '；' | '!' | '！')
    });
    if trimmed.is_empty() || trimmed.chars().count() > 40 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.contains('?')
        || trimmed.contains('？')
        || [
            "不", "别", "未", "取消", "算了", "晚", "等", "先", "如果", "若", "但", "不过", "吗",
            "呢",
        ]
        .iter()
        .any(|k| trimmed.contains(k))
        || [
            "not", "never", "no", "cancel", "wait", "before", "later", "unless", "if", "but",
        ]
        .iter()
        .any(|w| contains_ascii_word(&lower, w))
    {
        return false;
    }
    [
        "我已经确认",
        "我刚才已经确认",
        "刚才已经确认",
        "再明确回复一次",
        "再次确认",
    ]
    .iter()
    .any(|p| trimmed.contains(p))
        || ["i already confirmed", "confirming again", "reconfirming"]
            .iter()
            .any(|p| lower.contains(p))
}

fn split_confirm_clauses(msg: &str) -> Vec<&str> {
    msg.split([',', '，', ';', '；', '。', '.', '：', ':', '\n'])
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .collect()
}

const ZH_ACK: &[&str] = &[
    "好", "行", "是", "确认", "确定", "是的", "好的", "可以", "继续", "同意",
];
const EN_ACK: &[&str] = &[
    "confirm",
    "confirmed",
    "yes",
    "ok",
    "okay",
    "sure",
    "proceed",
    "continue",
    "go ahead",
    "do it",
    "yes please",
    "please",
];

fn clause_is_pure_ack(clause: &str) -> bool {
    let cl = clause.trim_end_matches(['。', '！', '!', '.', ' ']);
    let cl_low = cl.to_ascii_lowercase();
    ZH_ACK.contains(&cl) || EN_ACK.contains(&cl_low.as_str())
}

fn clause_is_en_ack_lead(clause: &str) -> bool {
    let trimmed = clause.trim();
    if trimmed.is_empty() || trimmed.ends_with('?') || trimmed.ends_with('？') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if PendingBulkDelete::is_cancel_message(trimmed) || has_confirmation_caveat(trimmed, &lower) {
        return false;
    }
    ["yeah", "yep", "yes", "sure", "ok", "okay", "go ahead"]
        .iter()
        .any(|lead| {
            lower == *lead
                || lower
                    .strip_prefix(lead)
                    .is_some_and(|rest| rest.starts_with(|c: char| !c.is_ascii_alphanumeric()))
        })
}

impl PendingBulkDelete {
    pub fn is_cancel_message(msg: &str) -> bool {
        let trimmed = msg.trim();
        let lower = trimmed.to_ascii_lowercase();
        if is_bulk_delete_card_payload(trimmed, &lower) {
            return false;
        }
        const ZH: &[&str] = &[
            "取消", "算了", "不要", "别删", "不删", "停止", "暂停", "不行", "不用",
        ];
        const EN_PHRASES: &[&str] = &["don't delete", "do not delete", "never mind", "hold on"];
        const EN_WORDS: &[&str] = &[
            "cancel", "abort", "no", "nope", "nah", "stop", "wait", "don't", "dont",
        ];
        ZH.iter().any(|k| trimmed.contains(k))
            || matches!(trimmed, "不" | "别")
            || EN_PHRASES.iter().any(|k| lower.contains(k))
            || EN_WORDS.iter().any(|w| contains_ascii_word(&lower, w))
    }

    pub fn is_confirm_message(msg: &str) -> bool {
        Self::is_confirm_message_impl(msg, true)
    }

    /// True only when `msg` is a pure affirmative acknowledgement (never matching
    /// unrelated bulk-delete phrases like `"Delete all devices"`).
    pub fn is_ack_confirmation(msg: &str) -> bool {
        Self::is_confirm_message_impl(msg, false)
    }

    fn is_confirm_message_impl(msg: &str, allow_bulk_phrases: bool) -> bool {
        let trimmed = msg.trim();
        if trimmed.is_empty()
            || crate::toolkit::policy::contains_prompt_injection_signature(trimmed)
        {
            return false;
        }
        let lower = trimmed.to_ascii_lowercase();
        if allow_bulk_phrases && is_bulk_delete_card_payload(trimmed, &lower) {
            return true;
        }

        const ZH_DELETE_EXACT: &[&str] = &[
            "删吧",
            "清空吧",
            "删掉",
            "全删",
            "全部删",
            "全部删除",
            "全部删掉",
            "删除吧",
        ];
        const EN_DELETE_EXACT: &[&str] = &["delete them", "delete all"];
        const ZH_PHRASES: &[&str] = &[
            "确认删除",
            "继续删除",
            "执行删除",
            "全部删",
            "全删",
            "都删掉",
            "删掉",
            "删吧",
            "清空吧",
        ];
        const EN_PHRASES: &[&str] = &[
            "delete all",
            "delete them",
            "deleting all",
            "confirm delet",
            "remove all",
            "removing all",
        ];

        // Strip Markdown emphasis (`**确认删除**` -> `确认删除`) and, when a bulk-delete
        // reply begins with an affirmative ack (or benign reconfirmation lead-in + explicit
        // `确认删除`), strip trailing scope-preservation (`其他...不要动`) and read-only
        // post-delete verify clauses (`删完后再查列表`) before caveat/cancel checks.
        let normalized_owned = strip_markdown_emphasis(trimmed);
        let normalized = normalized_owned.as_str();
        let raw_clauses = split_confirm_clauses(normalized);
        let confirm_start_idx = raw_clauses.iter().enumerate().find_map(|(idx, c)| {
            let cl = c.to_ascii_lowercase();
            let is_confirm_clause = clause_is_pure_ack(c)
                || starts_with_explicit_bulk_confirm_prefix(c, &cl)
                || (allow_bulk_phrases && idx == 0 && clause_is_en_ack_lead(c));
            if is_confirm_clause
                && (idx == 0
                    || raw_clauses[..idx]
                        .iter()
                        .all(|p| is_reconfirmation_lead_in(p)))
            {
                Some(idx)
            } else {
                None
            }
        });
        let starts_with_ack = confirm_start_idx.is_some();
        let effective_owned: Option<String> = if allow_bulk_phrases
            && let Some(ci) = confirm_start_idx
            && (ci > 0 || raw_clauses.len() > 1)
        {
            let kept: Vec<&str> = raw_clauses
                .iter()
                .enumerate()
                .filter(|(idx, c)| {
                    if *idx < ci {
                        return false;
                    }
                    *idx == ci
                        || (!is_scope_preservation_clause(c) && !is_post_delete_verify_clause(c))
                })
                .map(|(_, c)| *c)
                .collect();
            if !kept.is_empty() && kept.len() < raw_clauses.len() {
                Some(kept.join("，"))
            } else {
                None
            }
        } else {
            None
        };
        let effective = effective_owned.as_deref().unwrap_or(normalized);
        let effective_lower = effective.to_ascii_lowercase();

        if Self::is_cancel_message(effective)
            || has_confirmation_caveat(effective, &effective_lower)
        {
            return false;
        }
        if allow_bulk_phrases
            && starts_with_explicit_bulk_confirm_prefix(effective, &effective_lower)
        {
            return true;
        }
        let bare = effective.trim_end_matches(['。', '！', '!', '.', '，', ',', ' ', '~', '～']);
        let bare_lower = bare.to_ascii_lowercase();

        let clauses = split_confirm_clauses(effective);
        let all_clauses_ack = !clauses.is_empty()
            && clauses.iter().all(|c| {
                let cl = c.trim_end_matches(['。', '！', '!', '.', ' ']);
                let cl_low = cl.to_ascii_lowercase();
                ZH_ACK.contains(&cl)
                    || EN_ACK.contains(&cl_low.as_str())
                    || (allow_bulk_phrases
                        && (ZH_DELETE_EXACT.contains(&cl)
                            || EN_DELETE_EXACT.contains(&cl_low.as_str())))
            });

        let has_delete_phrase = ZH_PHRASES.iter().any(|k| bare.contains(k))
            || EN_PHRASES.iter().any(|k| bare_lower.contains(k));
        let explicit_ack_plus_delete = allow_bulk_phrases
            && starts_with_ack
            && bare.chars().count() <= 160
            && (has_delete_phrase
                || bare.contains('删')
                || contains_ascii_word(&bare_lower, "delete")
                || contains_ascii_word(&bare_lower, "remove")
                || contains_ascii_word(&bare_lower, "wipe")
                || contains_ascii_word(&bare_lower, "clear")
                || contains_ascii_word(&bare_lower, "purge"));

        ZH_ACK.contains(&bare)
            || EN_ACK.contains(&bare_lower.as_str())
            || (allow_bulk_phrases
                && (ZH_DELETE_EXACT.contains(&bare)
                    || EN_DELETE_EXACT.contains(&bare_lower.as_str())))
            || all_clauses_ack
            || explicit_ack_plus_delete
            || (allow_bulk_phrases && bare.chars().count() <= 48 && has_delete_phrase)
    }
}

const BULK_DELETE_DOMAIN_HINTS: &[(&str, &[&str])] = &[
    (
        "device",
        &[
            "device",
            "devices",
            "sensor",
            "sensors",
            "camera",
            "cameras",
            "设备",
            "传感器",
            "摄像头",
            "冷柜",
        ],
    ),
    ("rule", &["rule", "rules", "规则"]),
    ("agent", &["agent", "agents", "智能体"]),
    (
        "dashboard",
        &["dashboard", "dashboards", "仪表板", "仪表盘", "看板"],
    ),
    ("transform", &["transform", "transforms", "转换"]),
    ("connector", &["connector", "connectors", "连接器"]),
    ("push", &["push", "pushes", "推送"]),
    (
        "message",
        &[
            "message", "messages", "channel", "channels", "消息", "通道", "通知",
        ],
    ),
    (
        "llm",
        &["llm", "backend", "backends", "model", "models", "模型"],
    ),
    ("api-key", &["api-key", "api key", "apikey", "密钥"]),
    ("widget", &["widget", "widgets", "组件", "微件"]),
    ("extension", &["extension", "extensions", "扩展", "插件"]),
];

fn domain_hint_matches(lower: &str, kw: &str) -> bool {
    if kw.is_ascii() && !kw.contains(' ') && !kw.contains('-') {
        contains_ascii_word(lower, kw)
    } else {
        lower.contains(kw)
    }
}

/// Return `Some(domain)` when `msg` mentions keywords belonging to exactly one domain.
pub fn infer_unique_bulk_delete_domain(msg: &str) -> Option<String> {
    let lower = msg.to_ascii_lowercase();
    let mut matched: Option<&str> = None;
    for (domain, kws) in BULK_DELETE_DOMAIN_HINTS {
        if kws.iter().any(|k| domain_hint_matches(&lower, k)) {
            if matched.is_some() {
                return None;
            }
            matched = Some(*domain);
        }
    }
    matched.map(str::to_string)
}

/// Check that a confirmation or Turn-1 bulk-delete message does not explicitly name a different domain.
pub fn bulk_delete_message_matches_domain(msg: &str, domain: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    let domain_tokens = BULK_DELETE_DOMAIN_HINTS
        .iter()
        .find(|(d, _)| *d == domain)
        .map(|(_, kws)| *kws)
        .unwrap_or(&[]);
    if domain_tokens.iter().any(|k| domain_hint_matches(&lower, k)) {
        return true;
    }
    !BULK_DELETE_DOMAIN_HINTS
        .iter()
        .any(|(d, kws)| *d != domain && kws.iter().any(|k| domain_hint_matches(&lower, k)))
}

impl TaskState {
    /// Record (or merge targets into) a pending bulk-delete confirmation for `turn`.
    ///
    /// When the existing entry for this turn was previously marked `subset_narrowed`
    /// by Pillar J `ConfirmSubsetModified`, replace it outright rather than merging
    /// into the stale original full target list so a subsequent confirmation can
    /// only ever authorize the narrowed subset.
    pub fn record_pending_bulk_delete(
        &mut self,
        domain: String,
        targets: Vec<String>,
        turn: u64,
    ) -> PendingBulkDelete {
        if let Some(existing) = self.pending_bulk_delete.as_mut()
            && existing.turn == turn
            && existing.domain == domain
            && !existing.subset_narrowed
        {
            for t in targets {
                if !t.is_empty() && !existing.targets.contains(&t) {
                    existing.targets.push(t);
                }
            }
            return existing.clone();
        }
        if let Some(old) = self.pending_bulk_delete.take() {
            // Dismiss any superseded card that wasn't already cleared on subset narrowing.
            if !old.subset_narrowed {
                self.pending_cleared_bulk_events
                    .push((old.action_id, "superseded".to_string()));
            }
        }
        let action_id = format!("bulk-del-{}-{}", domain, Self::now_ms());
        let pending = PendingBulkDelete {
            action_id,
            domain,
            targets,
            turn,
            subset_narrowed: false,
        };
        self.pending_bulk_delete = Some(pending.clone());
        pending
    }

    /// Convert a pending bulk-delete target list into an optional target whitelist.
    ///
    /// Returns `Some(set)` when explicit concrete targets were enumerated (and no
    /// `*loop*` wildcard is present), or `None` when the confirmation covered an
    /// unenumerated/wildcard domain-wide deletion.
    pub fn bulk_confirm_target_whitelist(
        targets: &[String],
    ) -> Option<std::collections::HashSet<String>> {
        let clean: std::collections::HashSet<String> = targets
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if clean.is_empty() || clean.iter().any(|t| t == "*loop*") {
            None
        } else {
            Some(clean)
        }
    }

    /// Check whether all `requested` targets stay within an optional confirmed
    /// target whitelist (`None` means domain-wide/unenumerated confirmation).
    pub fn targets_within_bulk_confirm(
        allowed: Option<&std::collections::HashSet<String>>,
        requested: &[String],
    ) -> bool {
        let Some(allowed_set) = allowed else {
            return true;
        };
        !requested.is_empty()
            && requested.iter().all(|t| {
                let trimmed = t.trim();
                !trimmed.is_empty() && allowed_set.contains(trimmed)
            })
    }

    /// True when an unconfirmed bulk-delete gate has already fired for `domain`
    /// in `current_turn`. Prevents an LLM from bypassing an active same-turn
    /// confirmation block by splitting a blocked batch into solo deletes before
    /// the user responds in a follow-up turn.
    pub fn has_same_turn_pending_bulk_delete(&self, domain: &str, current_turn: u64) -> bool {
        self.pending_bulk_delete
            .as_ref()
            .is_some_and(|p| p.domain == domain && p.turn == current_turn)
    }

    /// True when a previous turn recorded a bulk-delete confirmation for `domain`,
    /// `current_turn` is the immediately following turn (`pending.turn + 1`), and
    /// `latest_user_msg` is an explicit affirmative confirmation (not a refusal or
    /// unrelated topic switch).
    pub fn is_bulk_delete_confirmed(
        &self,
        domain: &str,
        current_turn: u64,
        latest_user_msg: &str,
    ) -> bool {
        self.is_bulk_delete_confirmed_for_targets(domain, current_turn, latest_user_msg, &[])
    }

    /// Same as [`Self::is_bulk_delete_confirmed`], plus when `requested_targets`
    /// is non-empty and the pending/semantic confirmation enumerated concrete
    /// targets, verifies every requested target is within that confirmed set
    /// (blocking target-set expansion after subset confirmation).
    pub fn is_bulk_delete_confirmed_for_targets(
        &self,
        domain: &str,
        current_turn: u64,
        latest_user_msg: &str,
        requested_targets: &[String],
    ) -> bool {
        if let Some((turn, ref confirmed_domain, ref allowed)) = self.semantic_bulk_confirm_turn
            && turn == current_turn
            && confirmed_domain == domain
        {
            return requested_targets.is_empty()
                || Self::targets_within_bulk_confirm(allowed.as_ref(), requested_targets);
        }
        let Some(p) = self.pending_bulk_delete.as_ref() else {
            return false;
        };
        // Never allow a narrowed-subset latch to unlock the original full target list.
        if p.subset_narrowed || p.domain != domain || current_turn != p.turn.saturating_add(1) {
            return false;
        }
        if !(PendingBulkDelete::is_confirm_message(latest_user_msg)
            && bulk_delete_message_matches_domain(latest_user_msg, domain))
        {
            return false;
        }
        if requested_targets.is_empty() {
            return true;
        }
        let allowed = Self::bulk_confirm_target_whitelist(&p.targets);
        Self::targets_within_bulk_confirm(allowed.as_ref(), requested_targets)
    }

    /// Auto-expire stale or cancelled pending bulk-delete state so unrelated
    /// follow-up tasks never break context or get stuck.
    pub fn expire_stale_pending_bulk_delete(
        &mut self,
        current_turn: u64,
        latest_user_msg: &str,
    ) -> Option<(PendingBulkDelete, &'static str)> {
        let reason = {
            let p = self.pending_bulk_delete.as_ref()?;
            if current_turn > p.turn.saturating_add(1) {
                Some("expired")
            } else if current_turn == p.turn.saturating_add(1) {
                if PendingBulkDelete::is_cancel_message(latest_user_msg) {
                    Some("cancelled")
                } else if !PendingBulkDelete::is_confirm_message(latest_user_msg) {
                    Some("superseded")
                } else {
                    None
                }
            } else {
                None
            }
        }?;
        self.pending_bulk_delete.take().map(|p| (p, reason))
    }

    /// Clear pending bulk-delete state after confirmed execution.
    pub fn clear_pending_bulk_delete(&mut self) -> Option<PendingBulkDelete> {
        self.pending_bulk_delete.take()
    }
}

impl TaskState {
    /// Resolve and grant one-shot authorization for a confirmed Unknown op.
    ///
    /// Both `prior_operation_id` + `write_fingerprint` must be set (from a
    /// consumed confirm request). Missing either / both → refuse
    /// (`confirm_request_required` / `incomplete_authorization_target`) —
    /// there is **no** Unique-Unknown op-level grant fallback.
    pub fn grant_user_authorized_new_op(
        &mut self,
        prior_operation_id: Option<&str>,
        write_fingerprint: Option<&str>,
    ) -> Result<(), &'static str> {
        let bound = match (prior_operation_id, write_fingerprint) {
            (Some(op_id), Some(fp)) => {
                let Some(op) = self.operation(op_id) else {
                    self.user_authorized_new_op = None;
                    return Err("no_matching_unknown_operation");
                };
                if op.status != OperationStatus::Unknown {
                    self.user_authorized_new_op = None;
                    return Err("no_matching_unknown_operation");
                }
                let Some(op_fp) = op.write_fingerprint.as_deref() else {
                    self.user_authorized_new_op = None;
                    return Err("no_matching_unknown_operation");
                };
                if op_fp != fp {
                    self.user_authorized_new_op = None;
                    return Err("fingerprint_mismatch");
                }
                (op.operation_id.clone(), op_fp.to_string())
            }
            (None, None) => {
                self.user_authorized_new_op = None;
                return Err("confirm_request_required");
            }
            _ => {
                self.user_authorized_new_op = None;
                return Err("incomplete_authorization_target");
            }
        };
        self.user_authorized_new_op = Some(NewOpAuthorization {
            prior_operation_id: bound.0,
            write_fingerprint: bound.1,
            confirming_turn: self.turn_count,
        });
        Ok(())
    }

    /// Clear any outstanding new-op grant (cancel / target change / expiry).
    pub fn clear_user_authorized_new_op(&mut self) {
        self.user_authorized_new_op = None;
    }

    pub(crate) fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// Drain queued confirm lifecycle notices for stream emission.
    pub fn drain_pending_system_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_system_notes)
    }

    pub fn drain_confirm_lifecycle_notices(&mut self) -> Vec<ConfirmLifecycleNotice> {
        std::mem::take(&mut self.confirm_lifecycle_notices)
    }

    /// Drop expired pending confirms (wall-clock) and queue Removed notices.
    pub fn expire_confirm_requests(&mut self, now_ms: u64) {
        let (keep, expired): (Vec<_>, Vec<_>) = self
            .pending_confirm_requests
            .drain(..)
            .partition(|c| c.valid_until_ms > now_ms);
        self.pending_confirm_requests = keep;
        for c in expired {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: c.request_id,
                    reason: ConfirmRemoveReason::Expired,
                });
        }
    }

    /// Cancel all pending confirms (Cancel).
    pub fn cancel_all_confirm_requests(&mut self) {
        for c in self.pending_confirm_requests.drain(..) {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: c.request_id,
                    reason: ConfirmRemoveReason::Cancelled,
                });
        }
    }

    /// Issue or reuse a confirm request for an Unknown Operation.
    ///
    /// Same Unknown op + fingerprint → reuse the existing pending request
    /// (duplicate gate hits do not mint a new id). Fingerprint / target /
    /// tool travel as structured fields — not text KV.
    pub fn issue_or_reuse_confirm_request(
        &mut self,
        prior_operation_id: &str,
        write_fingerprint: &str,
        tool_name: &str,
        target: Option<String>,
    ) -> ConfirmRequest {
        let now = Self::now_ms();
        self.expire_confirm_requests(now);
        if let Some(existing) = self.pending_confirm_requests.iter_mut().find(|c| {
            c.prior_operation_id == prior_operation_id && c.write_fingerprint == write_fingerprint
        }) {
            // Refresh validity on reuse so repeat gate hits don't leave a
            // near-expiry chip that the UI cannot extend.
            existing.valid_until_ms = now.saturating_add(UNKNOWN_RERUN_CONFIRM_VALIDITY_MS);
            existing.issued_turn = self.turn_count;
            let refreshed = existing.clone();
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Requested(refreshed.clone()));
            return refreshed;
        }
        let req = ConfirmRequest {
            request_id: format!("req-{}", uuid::Uuid::new_v4()),
            prior_operation_id: prior_operation_id.to_string(),
            write_fingerprint: write_fingerprint.to_string(),
            tool_name: tool_name.to_string(),
            target,
            valid_until_ms: now.saturating_add(UNKNOWN_RERUN_CONFIRM_VALIDITY_MS),
            issued_turn: self.turn_count,
        };
        self.pending_confirm_requests.push(req.clone());
        self.confirm_lifecycle_notices
            .push(ConfirmLifecycleNotice::Requested(req.clone()));
        req
    }

    /// Atomically validate + consume a confirm request by id.
    ///
    /// Verifies the request exists, is not expired, the Operation is still
    /// Unknown, and the submitted op/fingerprint match the server record.
    /// On success removes the pending request and returns the bound pair for
    /// [`Self::grant_user_authorized_new_op`].
    pub fn submit_confirm_request(
        &mut self,
        submit: &AuthorizeNewOpSubmit,
        now_ms: Option<u64>,
    ) -> Result<(OperationId, String), &'static str> {
        let now = now_ms.unwrap_or_else(Self::now_ms);
        // Look up this id before sweeping others so an expired click gets
        // `confirm_request_expired` (not a generic not_found).
        let idx = self
            .pending_confirm_requests
            .iter()
            .position(|c| c.request_id == submit.request_id);
        let Some(idx) = idx else {
            self.expire_confirm_requests(now);
            return Err("confirm_request_not_found");
        };
        let req = self.pending_confirm_requests.remove(idx);
        if req.valid_until_ms <= now {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: req.request_id,
                    reason: ConfirmRemoveReason::Expired,
                });
            self.expire_confirm_requests(now);
            return Err("confirm_request_expired");
        }
        self.expire_confirm_requests(now);
        if req.prior_operation_id != submit.prior_operation_id
            || req.write_fingerprint != submit.write_fingerprint
        {
            // Restore — client must not mutate bound fields.
            self.pending_confirm_requests.push(req);
            return Err("confirm_request_mismatch");
        }
        let Some(op) = self.operation(&req.prior_operation_id) else {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: req.request_id,
                    reason: ConfirmRemoveReason::Cancelled,
                });
            return Err("no_matching_unknown_operation");
        };
        if op.status != OperationStatus::Unknown {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: req.request_id,
                    reason: ConfirmRemoveReason::Cancelled,
                });
            return Err("no_matching_unknown_operation");
        }
        let Some(op_fp) = op.write_fingerprint.as_deref() else {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: req.request_id,
                    reason: ConfirmRemoveReason::Cancelled,
                });
            return Err("no_matching_unknown_operation");
        };
        if op_fp != req.write_fingerprint {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: req.request_id,
                    reason: ConfirmRemoveReason::Cancelled,
                });
            return Err("fingerprint_mismatch");
        }
        let bound = (
            req.prior_operation_id.clone(),
            req.write_fingerprint.clone(),
        );
        self.confirm_lifecycle_notices
            .push(ConfirmLifecycleNotice::Removed {
                request_id: req.request_id,
                reason: ConfirmRemoveReason::Consumed,
            });
        Ok(bound)
    }

    /// Look up a pending confirm (tests / UI helpers).
    pub fn pending_confirm(&self, request_id: &str) -> Option<&ConfirmRequest> {
        self.pending_confirm_requests
            .iter()
            .find(|c| c.request_id == request_id)
    }

    /// Phrase shortcut: consume the unique valid pending confirm request.
    ///
    /// Zero / expired / ambiguous pending → refuse. Never grants from
    /// Unique-Unknown ops alone — the request lifecycle is mandatory.
    pub fn consume_unique_pending_confirm(
        &mut self,
        now_ms: Option<u64>,
    ) -> Result<(OperationId, String), &'static str> {
        let now = now_ms.unwrap_or_else(Self::now_ms);
        self.expire_confirm_requests(now);
        let active: Vec<ConfirmRequest> = self
            .pending_confirm_requests
            .iter()
            .filter(|c| c.valid_until_ms > now)
            .cloned()
            .collect();
        match active.as_slice() {
            [] => Err("confirm_request_not_found"),
            [only] => {
                let submit = AuthorizeNewOpSubmit {
                    request_id: only.request_id.clone(),
                    prior_operation_id: only.prior_operation_id.clone(),
                    write_fingerprint: only.write_fingerprint.clone(),
                };
                self.submit_confirm_request(&submit, Some(now))
            }
            _ => Err("ambiguous_confirm_requests"),
        }
    }

    /// Consume the sole active `ConfirmRequest` ONLY if its `prior_operation_id`
    /// matches `expected_prior_op_id`, preventing TOCTOU authorization of a
    /// different pending operation across async classifier awaits.
    pub fn consume_matching_pending_confirm(
        &mut self,
        expected_prior_op_id: &OperationId,
        now_ms: Option<u64>,
    ) -> Result<(OperationId, String), &'static str> {
        let now = now_ms.unwrap_or_else(Self::now_ms);
        self.expire_confirm_requests(now);
        let active: Vec<ConfirmRequest> = self
            .pending_confirm_requests
            .iter()
            .filter(|c| c.valid_until_ms > now)
            .cloned()
            .collect();
        match active.as_slice() {
            [] => Err("confirm_request_not_found"),
            [only] if only.prior_operation_id == *expected_prior_op_id => {
                let submit = AuthorizeNewOpSubmit {
                    request_id: only.request_id.clone(),
                    prior_operation_id: only.prior_operation_id.clone(),
                    write_fingerprint: only.write_fingerprint.clone(),
                };
                self.submit_confirm_request(&submit, Some(now))
            }
            [_] => Err("confirm_request_mismatch"),
            _ => Err("ambiguous_confirm_requests"),
        }
    }

    /// Atomically consume a grant for `prior_operation_id` + `write_fingerprint`
    /// on the **call-site** Turn.
    ///
    /// `call_site_turn` is the immutable Turn ID captured when the consuming
    /// stream/tool loop started — **not** a re-read of shared
    /// [`Self::turn_count`]. Returns true only when the grant's confirming
    /// Turn matches that call-site Turn and the op/fingerprint bind. A
    /// mismatched consumer (wrong op, wrong fingerprint, or stale stream
    /// Turn) does **not** steal the grant (restored for the bound op).
    pub fn take_user_authorized_new_op(
        &mut self,
        prior_operation_id: &str,
        write_fingerprint: &str,
        call_site_turn: u64,
    ) -> bool {
        let Some(grant) = self.user_authorized_new_op.take() else {
            return false;
        };
        // Call-site Turn must be the confirming Turn — old streams cannot
        // consume a grant issued on a later user Turn (and vice versa).
        if grant.confirming_turn != call_site_turn {
            self.user_authorized_new_op = Some(grant);
            return false;
        }
        if grant.prior_operation_id == prior_operation_id
            && grant.write_fingerprint == write_fingerprint
        {
            return true;
        }
        // Cross-op / wrong fingerprint: restore so the bound op can still use it.
        self.user_authorized_new_op = Some(grant);
        false
    }
}
