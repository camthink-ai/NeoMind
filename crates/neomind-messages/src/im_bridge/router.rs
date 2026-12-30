//! ImRouter — platform-agnostic core that receives inbound messages,
//! manages sessions, runs the agent, and replies.
//!
//! Business rules:
//! - 白名单（allowlist=None 允许所有，生产环境必须配置）
//! - msg_id 去重（同一 msg_id 只处理一次）
//! - 平台无关命令（`/reset`、`/help`）在 agent 执行前拦截，直接回命令文本
//! - per-chat 串行（同一 chat_id 的消息顺序处理，避免 session 竞态）
//! - 直接回复：agent 跑完后只回 1 条结果（无中间 ack；中间反馈用固定中文不合适多语言用户）
//! - 会话复用：首次入站向 runner 要真 session_id 并存映射，后续复用

use super::*;
use crate::im_bridge::session_store::{ImSessionStore, SessionKey};
use std::collections::{HashMap, HashSet, VecDeque};

/// Bounded msg_id dedup set with FIFO eviction (replaces HashSet+clear-at-
/// cap, whose full reset re-processed every recent id after a redelivery
/// burst). `insert` returns true when the id is NEW.
#[derive(Default)]
pub(crate) struct SeenSet {
    set: HashSet<String>,
    order: std::collections::VecDeque<String>,
}

impl SeenSet {
    pub fn insert(&mut self, id: String) -> bool {
        if self.set.contains(&id) {
            return false;
        }
        if self.order.len() >= SEEN_CAP {
            // Evict the oldest QUARTER (not one — amortized O(1) churn; not
            // all — recent protection survives).
            let evict = self.order.len() / 4;
            for _ in 0..evict {
                if let Some(old) = self.order.pop_front() {
                    self.set.remove(&old);
                }
            }
            tracing::debug!(
                cap = SEEN_CAP,
                evicted = evict,
                "im_router seen-set rotated"
            );
        }
        self.set.insert(id.clone());
        self.order.push_back(id);
        true
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.set.len()
    }

    /// Un-see an id (used when a pre-send failure wants redelivery to be
    /// re-processable).
    pub fn remove(&mut self, id: &str) {
        if self.set.remove(id) {
            self.order.retain(|x| x != id);
        }
    }
}
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Resolves the default agent id at message time (not boot time). `None` =
/// no Active agent yet — a fresh system legitimately starts with zero
/// agents, so the router boots regardless and resolves per inbound message.
pub type DefaultAgentResolver =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// Lazily resolves active/completed specialist AI agents for Pillar K IM routing.
pub type SpecialistAgentsResolver = Arc<
    dyn Fn() -> Pin<
            Box<
                dyn Future<
                        Output = Vec<
                            crate::im_bridge::sysone_agent_router::SpecialistAgentCandidate,
                        >,
                    > + Send,
            >,
        > + Send
        + Sync,
>;

/// Lazily resolves the shared System One `DecisionRuntime` without coupling to `neomind-agent`.
pub type DecisionRuntimeResolver =
    Arc<dyn Fn() -> Option<Arc<dyn neomind_core::decision::DecisionRuntime>> + Send + Sync>;

/// 平台无关的入站消息。
pub struct InboundMessage {
    pub platform: ImPlatform,
    pub chat_id: String,
    pub sender_id: String,
    pub text: String,
    pub msg_id: String,
    pub timestamp: i64,
}

/// Upper bound for the msg_id dedup set (see `seen`).
const SEEN_CAP: usize = 10_000;
/// Upper bound for the per-chat lock table before pruning idle entries.
const CHAT_LOCKS_CAP: usize = 1_000;
/// Rate limit for `/start` attempts per `(platform, sender_id)`.
const START_RATE_LIMIT_MAX: usize = 5;
const START_RATE_LIMIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
const START_RATE_LIMIT_MAP_CAP: usize = 1_000;

pub struct ImRouter {
    pub registry: ImBridgeRegistry,
    store: Arc<ImSessionStore>,
    runner: Arc<dyn AgentRunner>,
    default_agent: DefaultAgentResolver,
    /// Optional Pillar K multi-specialist semantic routing hooks.
    specialist_agents: Option<SpecialistAgentsResolver>,
    decision_runtime: Option<DecisionRuntimeResolver>,
    /// `None` = 允许所有（生产环境必须配置为 `Some`）。
    allowlist: Mutex<Option<HashSet<String>>>,
    /// msg_id 去重。带容量上限。
    seen: Mutex<SeenSet>,
    /// per-chat 串行锁。
    chat_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Last detected user language per `(platform, chat_id)`, used for slash
    /// commands and punctuation-only messages that carry no script signal.
    chat_langs: Mutex<HashMap<String, ImLang>>,
    /// Optional global concurrency cap acquired INSIDE `chat_lock` (never
    /// before it, so one chat queuing bursts cannot starve other chats).
    inbound_semaphore: Option<Arc<tokio::sync::Semaphore>>,
    /// Per-`(platform, sender_id)` timestamps of recent `/start` attempts.
    start_attempts: Mutex<HashMap<String, VecDeque<tokio::time::Instant>>>,
    /// How long a run may stay silent before the user is told it is still
    /// working. A reply that arrives in two seconds should not be preceded by
    /// "working on it", so the notice is a timeout, not an acknowledgement.
    interim_after: std::time::Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImLang {
    Zh,
    En,
}

#[derive(Debug, Clone, Copy)]
enum ImNotice {
    InviteRequired,
    BindSuccess,
    BindFailed,
    InviteInvalid,
    ResetOk,
    Help,
    NoActiveAgent,
    RunTimeout,
    ProcessFailed,
    EmptyReply,
    InterimNotice,
}

impl ImNotice {
    fn text(self, lang: ImLang) -> &'static str {
        match (self, lang) {
            (Self::InviteRequired, ImLang::Zh) => "需要邀请码才能使用，请联系管理员获取。",
            (Self::InviteRequired, ImLang::En) => {
                "An invite code is required. Please contact the administrator."
            }
            (Self::BindSuccess, ImLang::Zh) => "✅ 绑定成功，现在可以直接发消息与我对话。",
            (Self::BindSuccess, ImLang::En) => "✅ Connected. You can start chatting with me now.",
            (Self::BindFailed, ImLang::Zh) => "绑定保存失败，请稍后重试。",
            (Self::BindFailed, ImLang::En) => "Failed to save binding. Please try again later.",
            (Self::InviteInvalid, ImLang::Zh) => "邀请码无效或已使用。",
            (Self::InviteInvalid, ImLang::En) => "Invite code is invalid or has already been used.",
            (Self::ResetOk, ImLang::Zh) => "会话已重置 ✅",
            (Self::ResetOk, ImLang::En) => "Session reset ✅",
            (Self::Help, ImLang::Zh) => {
                "NeoMind IM 助手\n/reset — 重置当前会话上下文\n/help — 显示此帮助\n直接发送消息即可开始对话"
            }
            (Self::Help, ImLang::En) => {
                "NeoMind IM Bridge\n/reset — Reset conversation context\n/help — Show this help\nSend any message to start chatting"
            }
            (Self::NoActiveAgent, ImLang::Zh) => {
                "当前没有可用的智能体，请联系管理员先创建或启用一个智能体。"
            }
            (Self::NoActiveAgent, ImLang::En) => {
                "No active agent yet — please ask the administrator to create or activate one."
            }
            (Self::RunTimeout, ImLang::Zh) => {
                "处理超时（已超过 10 分钟），请稍后重试或简化你的请求。"
            }
            (Self::RunTimeout, ImLang::En) => {
                "Request timed out after 10 minutes. Please try again or simplify your request."
            }
            (Self::ProcessFailed, ImLang::Zh) => "处理请求时发生错误，请稍后重试。",
            (Self::ProcessFailed, ImLang::En) => {
                "Failed to process your request. Please try again later."
            }
            (Self::EmptyReply, ImLang::Zh) => "已完成处理，但未生成文本回复。",
            (Self::EmptyReply, ImLang::En) => "Completed with no text output.",
            (Self::InterimNotice, ImLang::Zh) => "⏳ 正在处理中，请稍候，完成后我会回复你。",
            (Self::InterimNotice, ImLang::En) => {
                "⏳ Still working on it — I'll reply as soon as it's ready."
            }
        }
    }
}

fn detect_text_lang(text: &str) -> Option<ImLang> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    if trimmed.chars().any(|c| {
        matches!(
            c,
            '\u{4E00}'..='\u{9FFF}'
                | '\u{3400}'..='\u{4DBF}'
                | '\u{3000}'..='\u{303F}'
                | '\u{FF00}'..='\u{FFEF}'
        )
    }) {
        Some(ImLang::Zh)
    } else if trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
        Some(ImLang::En)
    } else {
        None
    }
}

fn platform_default_lang(platform: &ImPlatform) -> ImLang {
    match platform {
        ImPlatform::Feishu => ImLang::Zh,
        _ => ImLang::En,
    }
}

/// How long a run may run before the notice goes out (production default).
const INTERIM_AFTER_DEFAULT: std::time::Duration = std::time::Duration::from_secs(10);

/// Hard ceiling on one run.
const RUN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

impl ImRouter {
    pub fn new(
        store: Arc<ImSessionStore>,
        runner: Arc<dyn AgentRunner>,
        default_agent: DefaultAgentResolver,
        allowlist: Option<HashSet<String>>,
    ) -> Self {
        Self {
            registry: ImBridgeRegistry::default(),
            store,
            runner,
            default_agent,
            specialist_agents: None,
            decision_runtime: None,
            allowlist: Mutex::new(allowlist),
            seen: Mutex::new(SeenSet::default()),
            chat_locks: Mutex::new(HashMap::new()),
            chat_langs: Mutex::new(HashMap::new()),
            inbound_semaphore: None,
            start_attempts: Mutex::new(HashMap::new()),
            interim_after: INTERIM_AFTER_DEFAULT,
        }
    }

    /// Enable Pillar K System One multi-specialist semantic routing on inbound messages.
    pub fn with_specialist_routing(
        mut self,
        specialist_agents: SpecialistAgentsResolver,
        decision_runtime: DecisionRuntimeResolver,
    ) -> Self {
        self.specialist_agents = Some(specialist_agents);
        self.decision_runtime = Some(decision_runtime);
        self
    }

    /// Override when the "still working" notice goes out. Tests set it low; the
    /// production default is [`INTERIM_AFTER_DEFAULT`].
    pub fn with_interim_after(mut self, after: std::time::Duration) -> Self {
        self.interim_after = after;
        self
    }

    /// Attach a global inbound concurrency semaphore, acquired inside
    /// `handle_inbound` AFTER acquiring the per-chat lock.
    pub fn with_inbound_semaphore(mut self, semaphore: Arc<tokio::sync::Semaphore>) -> Self {
        self.inbound_semaphore = Some(semaphore);
        self
    }

    fn parse_start_command(trimmed: &str) -> Option<Option<&str>> {
        let mut parts = trimmed.split_whitespace();
        let cmd = parts.next()?;
        if cmd == "/start" || cmd.starts_with("/start@") {
            Some(parts.next())
        } else {
            None
        }
    }

    fn is_single_command(trimmed: &str, name: &str, at_prefix: &str) -> bool {
        let mut parts = trimmed.split_whitespace();
        match parts.next() {
            Some(cmd) if cmd == name || cmd.starts_with(at_prefix) => parts.next().is_none(),
            _ => false,
        }
    }

    fn allowlist_contains(allow: &Option<HashSet<String>>, platform: &str, chat_id: &str) -> bool {
        match allow.as_ref() {
            None => true,
            Some(set) => {
                let scoped = format!("{platform}:{chat_id}");
                set.contains(&scoped) || set.contains(chat_id)
            }
        }
    }

    async fn check_and_record_start_rate_limit(&self, platform: &str, sender_id: &str) -> bool {
        let now = tokio::time::Instant::now();
        let key = format!("{platform}:{sender_id}");
        let mut map = self.start_attempts.lock().await;
        if map.len() >= START_RATE_LIMIT_MAP_CAP && !map.contains_key(&key) {
            map.retain(|_, q| {
                while let Some(&front) = q.front() {
                    if now.saturating_duration_since(front) > START_RATE_LIMIT_WINDOW {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                !q.is_empty()
            });
        }
        let queue = map.entry(key).or_default();
        while let Some(&front) = queue.front() {
            if now.saturating_duration_since(front) > START_RATE_LIMIT_WINDOW {
                queue.pop_front();
            } else {
                break;
            }
        }
        if queue.len() >= START_RATE_LIMIT_MAX {
            return false;
        }
        queue.push_back(now);
        true
    }

    pub async fn handle_inbound(&self, m: InboundMessage) {
        let trimmed = m.text.trim();
        let start_cmd = Self::parse_start_command(trimmed);

        // 0) Allowlist gate for non-/start messages BEFORE dedup so unauthorized
        //    traffic cannot pollute or evict the bounded SeenSet.
        //    Note: NEVER check `sender_id` here — only scoped `platform:chat_id`
        //    or legacy bare `chat_id` (DM chat_id == sender_id; uninvited groups
        //    have a distinct chat_id).
        if start_cmd.is_none()
            && !self
                .is_chat_allowed_for(m.platform.as_str(), &m.chat_id)
                .await
        {
            return;
        }

        // 1) msg_id 去重（放在 `/start` 处理之前，避免重复投递在绑定成功后误报「邀请无效」）。
        {
            let mut seen = self.seen.lock().await;
            if !seen.insert(m.msg_id.clone()) {
                return;
            }
        }

        let lang = self.resolve_lang(&m.platform, &m.chat_id, trimmed).await;

        // 2) `/start` invite-bind（已通过 msg_id 去重，对同一 `(platform, sender_id)` 限流）。
        if let Some(token) = start_cmd {
            if !self
                .check_and_record_start_rate_limit(m.platform.as_str(), &m.sender_id)
                .await
            {
                tracing::warn!(
                    platform = %m.platform.as_str(),
                    sender_id = %m.sender_id,
                    chat_id = %m.chat_id,
                    "IM /start rate limit exceeded"
                );
                return;
            }
            match token {
                None => {
                    if let Some(b) = self.registry.get(&m.platform).await {
                        let _ = b
                            .reply(&m.chat_id, ImNotice::InviteRequired.text(lang))
                            .await;
                    }
                }
                Some(tok) => {
                    match self
                        .store
                        .consume_invite_for(m.platform.as_str(), tok, &m.chat_id)
                    {
                        Ok(true) => {
                            match self.allow_add_entry(m.platform.as_str(), &m.chat_id).await {
                                Err(e) => {
                                    tracing::error!(
                                        error = %e,
                                        platform = %m.platform.as_str(),
                                        chat_id = %m.chat_id,
                                        "im allow_add_for failed during /start bind"
                                    );
                                    if let Some(b) = self.registry.get(&m.platform).await {
                                        let _ = b
                                            .reply(&m.chat_id, ImNotice::BindFailed.text(lang))
                                            .await;
                                    }
                                }
                                _ => {
                                    if let Some(b) = self.registry.get(&m.platform).await {
                                        let _ = b
                                            .reply(&m.chat_id, ImNotice::BindSuccess.text(lang))
                                            .await;
                                    }
                                }
                            }
                        }
                        Ok(false) => {
                            if let Some(b) = self.registry.get(&m.platform).await {
                                let _ = b
                                    .reply(&m.chat_id, ImNotice::InviteInvalid.text(lang))
                                    .await;
                            }
                        }
                        Err(e) => {
                            tracing::error!(error = %e, "consume_invite_for failed");
                            if let Some(b) = self.registry.get(&m.platform).await {
                                let _ = b
                                    .reply(&m.chat_id, ImNotice::InviteInvalid.text(lang))
                                    .await;
                            }
                        }
                    }
                }
            }
            return;
        }

        // 3) per-chat 串行：`/reset` 与正常对话同在 chat_lock 内序列化，避免竞态；
        //    全局并发许可也在 chat_lock 之后获取，防止单聊队列耗尽全部并发槽位。
        let lock = self.chat_lock_for(&m.platform, &m.chat_id).await;
        let _g = lock.lock().await;

        // Re-check allowlist inside chat_lock in case the chat was removed while queued.
        if !self
            .is_chat_allowed_for(m.platform.as_str(), &m.chat_id)
            .await
        {
            return;
        }

        let key = SessionKey {
            platform: m.platform.as_str().into(),
            chat_id: m.chat_id.clone(),
        };
        if Self::is_single_command(trimmed, "/reset", "/reset@") {
            if let Err(e) = self.store.reset(&key) {
                tracing::error!(error=%e, "im_session reset failed");
            }
            if let Some(b) = self.registry.get(&m.platform).await {
                let _ = b.reply(&m.chat_id, ImNotice::ResetOk.text(lang)).await;
            }
            return;
        }
        if Self::is_single_command(trimmed, "/help", "/help@") {
            if let Some(b) = self.registry.get(&m.platform).await {
                let _ = b.reply(&m.chat_id, ImNotice::Help.text(lang)).await;
            }
            return;
        }

        let _permit = match &self.inbound_semaphore {
            Some(sem) => match sem.acquire().await {
                Ok(p) => Some(p),
                Err(_) => return,
            },
            None => None,
        };

        // 4) 会话映射 + Pillar K 多专职 Agent 语义路由（置信度不足回退 default_agent）。
        let existing = match self.store.get(&key) {
            Ok(opt) => opt,
            Err(e) => {
                tracing::error!(error=%e, "im_session lookup failed");
                self.unsee(&m.msg_id).await;
                return;
            }
        };

        let mut cached_candidates: Option<
            Vec<crate::im_bridge::sysone_agent_router::SpecialistAgentCandidate>,
        > = None;
        let routed_specialist = if let (Some(resolver), Some(rt_resolver)) =
            (&self.specialist_agents, &self.decision_runtime)
        {
            let dec_rt_opt = (rt_resolver)();
            let cfg =
                crate::im_bridge::sysone_agent_router::ImAgentRoutingConfig::from_env_for_model(
                    dec_rt_opt.as_ref().map(|r| r.model_name()),
                );
            if cfg.mode == crate::im_bridge::sysone_agent_router::ImAgentRoutingMode::Off {
                neomind_core::decision::record_decision_skip("im_agent_routing", "mode_off");
                None
            } else if let Some(dec_rt) = dec_rt_opt {
                let candidates = (resolver)().await;
                let min_thr = if existing.is_some() {
                    cfg.rebind_threshold
                } else {
                    cfg.threshold
                };
                let selected = crate::im_bridge::sysone_agent_router::route_im_specialist_agent(
                    dec_rt,
                    &m.text,
                    &candidates,
                    min_thr,
                    &cfg,
                )
                .await
                .and_then(|d| d.selected);
                cached_candidates = Some(candidates);
                selected
            } else {
                neomind_core::decision::record_decision_skip("im_agent_routing", "no_runtime");
                None
            }
        } else {
            None
        };

        let rec = match existing {
            Some(r)
                if routed_specialist
                    .as_ref()
                    .is_some_and(|s| s.id != r.bound_agent_id) =>
            {
                let spec = routed_specialist.as_ref().unwrap();
                let role_prompt = spec.formatted_suffix();
                match self
                    .runner
                    .create_session_for_agent(Some(&spec.id), Some(&role_prompt))
                    .await
                {
                    Ok(new_sid) => {
                        if let Err(e) = self.store.reset(&key) {
                            tracing::error!(error=%e, "im_session reset failed during rebind; keeping existing session");
                            r
                        } else {
                            match self.store.get_or_create(&key, &new_sid, &spec.id) {
                                Ok(rebound) => rebound,
                                Err(e) => {
                                    tracing::error!(error=%e, "im_session rebind failed");
                                    r
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error=%e, "specialist session creation failed, keeping existing session");
                        r
                    }
                }
            }
            Some(r) => r,
            None => {
                // Resolve the target agent: specialist winner if confident, else general default.
                // When specialist routing is enabled (`self.specialist_agents.is_some()`), verify
                // at least one active agent exists (preserving `ImNotice::NoActiveAgent`), then
                // bind general-chat sessions to `""` (`None`) instead of the first Active
                // specialist's ID so a later query matching that specialist can properly rebind
                // and inject its `role_prompt` (and recovery won't mis-attach that role).
                let (session_agent_id, bound_agent_id, role_prompt) = match routed_specialist {
                    Some(spec) => {
                        let prompt = spec.formatted_suffix();
                        (Some(spec.id.clone()), spec.id, Some(prompt))
                    }
                    None => match (self.default_agent)().await {
                        Some(id) => {
                            if self.specialist_agents.is_some() {
                                (None, String::new(), None)
                            } else {
                                (Some(id.clone()), id, None)
                            }
                        }
                        None => {
                            tracing::warn!(
                                platform = ?m.platform,
                                chat_id = %m.chat_id,
                                "IM inbound dropped: no Active agent to bind as default — create or activate an agent first"
                            );
                            if let Some(b) = self.registry.get(&m.platform).await {
                                let _ = b
                                    .reply(&m.chat_id, ImNotice::NoActiveAgent.text(lang))
                                    .await;
                            }
                            // Redelivery must be able to reach us once an agent
                            // exists — forget this msg_id.
                            self.unsee(&m.msg_id).await;
                            return;
                        }
                    },
                };
                let sid = match self
                    .runner
                    .create_session_for_agent(session_agent_id.as_deref(), role_prompt.as_deref())
                    .await
                {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::error!(error=%e, "create_session failed");
                        self.unsee(&m.msg_id).await;
                        return;
                    }
                };
                match self.store.get_or_create(&key, &sid, &bound_agent_id) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::error!(error=%e, "im_session create failed");
                        self.unsee(&m.msg_id).await;
                        return;
                    }
                }
            }
        };

        // 5) Run the agent.
        let active_session_id = std::sync::Mutex::new(rec.neo_session_id.clone());
        let run = async {
            match self.runner.run(&rec.neo_session_id, &m.text).await {
                Err(e) => {
                    let msg = e.to_string();
                    let lower = msg.to_ascii_lowercase();
                    let is_missing_session = lower.contains("not found")
                        && (lower.contains("session") || msg.contains(&rec.neo_session_id));
                    if !is_missing_session {
                        return Err(e);
                    }
                    // If the Web UI operator deleted old chat sessions in sessions.redb,
                    // transparently mint a fresh session preserving the bound specialist role.
                    let role_prompt = if rec.bound_agent_id.is_empty() {
                        None
                    } else if let Some(ref cands) = cached_candidates {
                        cands
                            .iter()
                            .find(|c| c.id == rec.bound_agent_id)
                            .map(|c| c.formatted_suffix())
                    } else if let Some(ref resolver) = self.specialist_agents {
                        (resolver)()
                            .await
                            .into_iter()
                            .find(|c| c.id == rec.bound_agent_id)
                            .map(|c| c.formatted_suffix())
                    } else {
                        None
                    };
                    let agent_opt = if rec.bound_agent_id.is_empty() {
                        None
                    } else {
                        Some(rec.bound_agent_id.as_str())
                    };
                    match self
                        .runner
                        .create_session_for_agent(agent_opt, role_prompt.as_deref())
                        .await
                    {
                        Ok(new_sid) => {
                            if let Ok(mut slot) = active_session_id.lock() {
                                *slot = new_sid.clone();
                            }
                            let _ = self.store.reset(&key);
                            let _ = self
                                .store
                                .get_or_create(&key, &new_sid, &rec.bound_agent_id);
                            self.runner.run(&new_sid, &m.text).await
                        }
                        Err(_) => Err(e),
                    }
                }
                Ok(text) => Ok(text),
            }
        };
        tokio::pin!(run);
        let mut interim = Box::pin(tokio::time::sleep(self.interim_after));
        let mut deadline = Box::pin(tokio::time::sleep(RUN_TIMEOUT));
        let mut announced = false;

        let reply_text = loop {
            tokio::select! {
                result = &mut run => {
                    break match result {
                        Ok(t) if t.trim().is_empty() => {
                            tracing::warn!(
                                platform = %m.platform.as_str(),
                                chat_id = %m.chat_id,
                                session_id = %rec.neo_session_id,
                                "IM agent returned empty reply"
                            );
                            ImNotice::EmptyReply.text(lang).to_string()
                        }
                        Ok(t) => t,
                        Err(e) => {
                            tracing::error!(
                                error = %e,
                                platform = %m.platform.as_str(),
                                chat_id = %m.chat_id,
                                session_id = %rec.neo_session_id,
                                "IM agent run failed"
                            );
                            ImNotice::ProcessFailed.text(lang).to_string()
                        }
                    };
                }
                _ = &mut interim, if !announced => {
                    announced = true;
                    if let Some(bridge) = self.registry.get(&m.platform).await {
                        let _ = bridge.reply(&m.chat_id, ImNotice::InterimNotice.text(lang)).await;
                    }
                }
                _ = &mut deadline => {
                    let sid = active_session_id
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_else(|_| rec.neo_session_id.clone());
                    if let Err(e) = self.runner.persist(&sid).await {
                        tracing::warn!(error=%e, session_id=%sid, "post-timeout persist failed");
                    }
                    break ImNotice::RunTimeout.text(lang).to_string();
                }
            }
        };
        if let Err(e) = self.store.touch(&key) {
            tracing::warn!(error=%e, "im_session touch failed");
        }

        // 6) 出站：直接回复最终结果。
        if let Some(bridge) = self.registry.get(&m.platform).await {
            let _ = bridge.reply(&m.chat_id, &reply_text).await;
        }
    }

    async fn resolve_lang(&self, platform: &ImPlatform, chat_id: &str, text: &str) -> ImLang {
        let key = format!("{}:{}", platform.as_str(), chat_id);
        if let Some(detected) = detect_text_lang(text) {
            let mut langs = self.chat_langs.lock().await;
            if !langs.contains_key(&key) && langs.len() >= CHAT_LOCKS_CAP {
                langs.clear();
            }
            langs.insert(key, detected);
            return detected;
        }
        self.chat_langs
            .lock()
            .await
            .get(&key)
            .copied()
            .unwrap_or_else(|| platform_default_lang(platform))
    }

    /// 撤销一条 msg_id 的"已见"标记。处理失败（无默认 agent、会话创建失败、
    /// 映射写失败）时调用：msg_id 在任何处理发生前就进了 seen，若不撤销，
    /// Telegram 的重投会被去重表拦下——用户的消息永远得不到响应也无人重试。
    async fn unsee(&self, msg_id: &str) {
        self.seen.lock().await.remove(msg_id);
    }

    /// 获取（或创建）per-chat 串行锁。顺手修剪无持有者的条目——锁表曾经
    /// 只增不减（每个聊天过的 chat 一条，进程生命周期内常驻）；只有本表
    /// 持有 Arc（strong_count == 1）说明没有在途对话在用它，可安全移除。
    async fn chat_lock_for(&self, platform: &ImPlatform, chat_id: &str) -> Arc<Mutex<()>> {
        let k = format!("{}:{}", platform.as_str(), chat_id);
        let mut g = self.chat_locks.lock().await;
        if g.len() >= CHAT_LOCKS_CAP {
            g.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        g.entry(k)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Check whether `chat_id` is currently permitted by the runtime allowlist
    /// (`None` = allow all; `Some(set)` = must be present in `set`).
    pub async fn is_chat_allowed(&self, chat_id: &str) -> bool {
        match self.allowlist.lock().await.as_ref() {
            None => true,
            Some(set) => set.contains(chat_id),
        }
    }

    /// Check whether `(platform, chat_id)` is permitted by the runtime allowlist,
    /// matching either `"{platform}:{chat_id}"` or legacy bare `chat_id`.
    pub async fn is_chat_allowed_for(&self, platform: &str, chat_id: &str) -> bool {
        let guard = self.allowlist.lock().await;
        Self::allowlist_contains(&guard, platform, chat_id)
    }

    /// 替换整个运行时 allowlist（`None` = 允许所有）。供 API（DELETE allowlist）
    /// 从持久化存储重建内存集合使用。
    pub async fn set_allowlist(&self, list: Option<HashSet<String>>) {
        *self.allowlist.lock().await = list;
    }

    /// 在运行时允许一个 chat_id **并**持久化（供 legacy 测试及兼容路径使用）。
    pub async fn add_allowed(&self, chat_id: String) -> Result<(), anyhow::Error> {
        self.store.allow_add(&chat_id)?;
        let mut g = self.allowlist.lock().await;
        if let Some(set) = g.as_mut() {
            set.insert(chat_id);
        }
        Ok(())
    }

    /// 原子地把 `(platform, chat_id)` 加入持久化存储和运行时白名单（先写 store 成功后再更新内存）。
    pub async fn allow_add_entry(
        &self,
        platform: &str,
        chat_id: &str,
    ) -> Result<(), anyhow::Error> {
        let mut g = self.allowlist.lock().await;
        self.store.allow_add_for(platform, chat_id)?;
        if let Some(set) = g.as_mut() {
            set.insert(format!("{platform}:{chat_id}"));
        }
        Ok(())
    }

    /// 原子地把 `(platform, chat_id)`（及历史裸 key）从持久化存储和运行时白名单移除。
    pub async fn allow_remove_entry(
        &self,
        platform: &str,
        chat_id: &str,
    ) -> Result<(), anyhow::Error> {
        let mut g = self.allowlist.lock().await;
        self.store.allow_remove_for(platform, chat_id)?;
        if let Some(set) = g.as_mut() {
            set.remove(&format!("{platform}:{chat_id}"));
            set.remove(chat_id);
        }
        Ok(())
    }

    /// 暴露 session store，让 HTTP handler 能调用 `create_invite` / `allow_list`
    /// / `list_sessions` 等，无需在调用方再持一份 `Arc` 副本。
    pub fn store(&self) -> &Arc<ImSessionStore> {
        &self.store
    }
}

#[cfg(test)]
fn resolver(id: &str) -> DefaultAgentResolver {
    let id = id.to_string();
    Arc::new(move || {
        let id = id.clone();
        Box::pin(async move { Some(id) }) as Pin<Box<dyn Future<Output = Option<String>> + Send>>
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::im_bridge::mock::MockBridge;
    use async_trait::async_trait;

    /// 记录 `create_session` 调用次数，验证「会话复用」。
    struct EchoRunner {
        creates: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl AgentRunner for EchoRunner {
        async fn create_session(&self) -> anyhow::Result<String> {
            self.creats_inc();
            Ok("echo-session".into())
        }
        async fn run(&self, _sid: &str, text: &str) -> anyhow::Result<String> {
            Ok(format!("echo:{text}"))
        }
    }

    impl EchoRunner {
        fn new() -> Self {
            Self {
                creates: std::sync::atomic::AtomicUsize::new(0),
            }
        }
        fn creats_inc(&self) {
            self.creates
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        fn creates(&self) -> usize {
            self.creates.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    fn make_router(
        store: Arc<ImSessionStore>,
        runner: Arc<EchoRunner>,
    ) -> (ImRouter, Arc<EchoRunner>) {
        let r = ImRouter::new(
            store,
            runner.clone(),
            Arc::new(|| Box::pin(async { Some("agent-1".to_string()) })),
            None,
        );
        (r, runner)
    }

    /// The msg_id dedup set is BOUNDED: at SEEN_CAP the handler's guard
    /// clears it, a fresh id is accepted, and dedup still works after.
    #[tokio::test]
    async fn seen_set_resets_at_cap_and_dedup_continues() {
        let store = Arc::new(ImSessionStore::open(tempfile::tempdir().unwrap().path()).unwrap());
        let runner = Arc::new(EchoRunner::new());
        let (r, _runner) = make_router(store, runner);

        let mut seen = r.seen.lock().await;
        for i in 0..SEEN_CAP {
            seen.insert(format!("msg-{i}"));
        }
        assert_eq!(seen.len(), SEEN_CAP);
        // At cap, insertion rotates the OLDEST quarter out; the id being
        // inserted now is accepted, recent ids stay deduped, and the very
        // oldest ones are forgotten (bounded).
        assert!(
            seen.insert("msg-cap".to_string()),
            "fresh id accepted at cap (rotation, not reset)"
        );
        assert_eq!(seen.len(), SEEN_CAP - SEEN_CAP / 4 + 1);
        assert!(
            !seen.insert("msg-cap".to_string()),
            "dedup still works post-rotation"
        );
        assert!(
            !seen.insert(format!("msg-{}", SEEN_CAP - 2)),
            "RECENT ids stay protected (no full reset)"
        );
        assert!(
            seen.insert("msg-0".to_string()),
            "the OLDEST ids are evicted by the rotation"
        );
    }

    #[tokio::test]
    async fn inbound_message_creates_session_and_replies() {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let (router, runner) = make_router(store, Arc::new(EchoRunner::new()));
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "123".into(),
                sender_id: "u1".into(),
                text: "hi".into(),
                msg_id: "m1".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1, "agent runs → exactly 1 reply (no ack)");
        assert_eq!(replies[0].1, "echo:hi");
        assert_eq!(runner.creates(), 1, "first inbound creates a session");
    }

    /// A run that takes a while has to say something. Three minutes of silence
    /// reads as broken — and the notice is a *timeout*, not an acknowledgement:
    /// the test above is the other half, asserting a quick reply stays a single
    /// message.
    #[tokio::test]
    async fn a_slow_run_says_it_is_still_working() {
        struct SlowRunner;

        #[async_trait]
        impl AgentRunner for SlowRunner {
            async fn create_session(&self) -> anyhow::Result<String> {
                Ok("slow-session".into())
            }
            async fn run(&self, _sid: &str, text: &str) -> anyhow::Result<String> {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                Ok(format!("done:{text}"))
            }
        }

        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = ImRouter::new(
            store,
            Arc::new(SlowRunner),
            Arc::new(|| Box::pin(async { Some("agent-1".to_string()) })),
            None,
        )
        .with_interim_after(std::time::Duration::from_millis(20));
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "123".into(),
                sender_id: "123".into(),
                text: "hi".into(),
                msg_id: "slow-1".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 2, "the notice, then the answer: {replies:?}");
        assert!(
            replies[0].1.contains("Still working on it"),
            "the first message is the notice: {:?}",
            replies[0]
        );
        assert_eq!(replies[1].1, "done:hi", "and the answer still arrives");
    }

    #[tokio::test]
    async fn dedup_by_msg_id() {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let (router, _runner) = make_router(store, Arc::new(EchoRunner::new()));
        router.registry.register(bridge.clone()).await;

        for _ in 0..2 {
            router
                .handle_inbound(InboundMessage {
                    platform: ImPlatform::Telegram,
                    chat_id: "123".into(),
                    sender_id: "u1".into(),
                    text: "hi".into(),
                    msg_id: "m1".into(), // same msg_id both times
                    timestamp: 1,
                })
                .await;
        }
        let replies = bridge.replies_snapshot();
        assert_eq!(
            replies.len(),
            1,
            "second same-msg_id message deduped (only first processed → 1 reply total)"
        );
    }

    #[tokio::test]
    async fn reset_command_clears_session() {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let (router, _runner) = make_router(store, Arc::new(EchoRunner::new()));
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "123".into(),
                sender_id: "u1".into(),
                text: "/reset".into(),
                msg_id: "m-reset".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1, "no 思考中 for commands");
        assert!(
            replies[0].1.contains("Session reset"),
            "reset reply text, got: {}",
            replies[0].1
        );
    }

    #[tokio::test]
    async fn help_command_replies_once() {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let (router, _runner) = make_router(store, Arc::new(EchoRunner::new()));
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "123".into(),
                sender_id: "u1".into(),
                text: "/help".into(),
                msg_id: "m-help".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1, "no 思考中 for commands");
        assert!(replies[0].1.contains("/reset"));
    }

    #[tokio::test]
    async fn allowlist_rejects_unknown_sender() {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let mut allow = HashSet::new();
        allow.insert("allowed-user".to_string());
        let router = ImRouter::new(
            store,
            Arc::new(EchoRunner::new()),
            resolver("agent-1"),
            Some(allow),
        );
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "123".into(),
                sender_id: "stranger".into(),
                text: "hi".into(),
                msg_id: "m-x".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert!(replies.is_empty(), "rejected by allowlist → no reply");
    }

    #[tokio::test]
    async fn session_reused_on_repeat_chat_id() {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let runner = Arc::new(EchoRunner::new());
        let (router, runner) = make_router(store, runner);
        router.registry.register(bridge.clone()).await;

        for i in 0..3 {
            router
                .handle_inbound(InboundMessage {
                    platform: ImPlatform::Telegram,
                    chat_id: "123".into(),
                    sender_id: "u1".into(),
                    text: format!("msg{i}"),
                    msg_id: format!("m{i}"),
                    timestamp: i,
                })
                .await;
        }
        // 3 messages × 1 reply each = 3
        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 3, "3 messages → 3 replies");
        assert_eq!(
            runner.creates(),
            1,
            "create_session called once; subsequent messages reuse session"
        );
    }

    #[tokio::test]
    async fn agent_failure_replies_error_text() {
        struct FailingRunner;
        #[async_trait]
        impl AgentRunner for FailingRunner {
            async fn create_session(&self) -> anyhow::Result<String> {
                Ok("f".into())
            }
            async fn run(&self, _sid: &str, _text: &str) -> anyhow::Result<String> {
                Err(anyhow::anyhow!("boom"))
            }
        }
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = ImRouter::new(store, Arc::new(FailingRunner), resolver("agent-1"), None);
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "123".into(),
                sender_id: "u1".into(),
                text: "hi".into(),
                msg_id: "m-fail".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1, "error reply only (no ack)");
        assert!(
            replies[0].1.contains("Failed to process"),
            "error surfaced to user"
        );
    }

    // ---- /start invite-bind tests (Task 2) ----

    /// Helper: build a router whose runtime allowlist is `Some(empty set)` —
    /// i.e. reject everyone except via `/start` bind. This is the strict
    /// production configuration the `/start` flow must work against.
    fn make_strict_router(store: Arc<ImSessionStore>) -> (ImRouter, Arc<MockBridge>) {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let router = ImRouter::new(
            store,
            Arc::new(EchoRunner::new()),
            resolver("agent-1"),
            Some(HashSet::new()),
        );
        // 注册由调用方在返回后执行（与现有 helper 风格一致）。
        (router, bridge)
    }

    #[tokio::test]
    async fn start_with_no_arg_replies_invite_required() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let (router, bridge) = make_strict_router(store);
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "999".into(),
                sender_id: "stranger".into(),
                text: "/start".into(),
                msg_id: "ms-1".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1, "exactly one reply for /start with no arg");
        assert!(
            replies[0].1.contains("invite code is required"),
            "reply should ask for invite code, got: {}",
            replies[0].1
        );
    }

    #[tokio::test]
    async fn start_with_valid_token_binds_and_allows() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());

        // 预生成一个未使用 invite token。
        let token = store.create_invite().unwrap();

        let (router, bridge) = make_strict_router(store.clone());
        router.registry.register(bridge.clone()).await;

        // 一个不在 allowlist 中的 chat_id 发 /start <token>。
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "chat-bound".into(),
                sender_id: "stranger".into(),
                text: format!("/start {token}"),
                msg_id: "ms-2".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        // 关键断言 1：/start 未被 allowlist 拦截（runs before guard）→ 有回复。
        assert_eq!(replies.len(), 1, "/start must bypass allowlist guard");
        assert!(
            replies[0].1.contains("Connected."),
            "reply should confirm bind success, got: {}",
            replies[0].1
        );

        // 关键断言 2：chat_id 已持久化到 allowlist（平台作用域）。
        let allow = store.allow_list_for("telegram").unwrap();
        assert!(
            allow.iter().any(|c| c == "chat-bound"),
            "allow_list_for should contain bound chat_id, got: {allow:?}"
        );

        // 关键断言 3：invite 已标记 used + bound_chat_id。
        let invite = store
            .list_invites()
            .unwrap()
            .into_iter()
            .find(|(t, _)| t == &token)
            .map(|(_, r)| r)
            .expect("invite should still exist after consume");
        assert!(invite.used, "invite should be marked used");
        assert_eq!(
            invite.bound_chat_id.as_deref(),
            Some("chat-bound"),
            "invite should record bound chat_id"
        );
    }

    #[tokio::test]
    async fn start_with_already_used_token_replies_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let token = store.create_invite().unwrap();

        let (router, bridge) = make_strict_router(store.clone());
        router.registry.register(bridge.clone()).await;

        // 第一次：合法绑定。
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "chat-A".into(),
                sender_id: "stranger".into(),
                text: format!("/start {token}"),
                msg_id: "ms-a".into(),
                timestamp: 1,
            })
            .await;
        // 第二次：同一 token 应被拒绝（consume_invite 原子性，第二次返回 false）。
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "chat-B".into(),
                sender_id: "stranger".into(),
                text: format!("/start {token}"),
                msg_id: "ms-b".into(),
                timestamp: 2,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 2, "two /start sends → two replies");
        assert!(
            replies[0].1.contains("Connected."),
            "first /start should succeed"
        );
        assert!(
            replies[1].1.contains("invalid or has already been used"),
            "second /start with used token should be rejected, got: {}",
            replies[1].1
        );
        // 只有 chat-A 进了 allowlist。
        let allow = store.allow_list_for("telegram").unwrap();
        assert!(
            allow.iter().any(|c| c == "chat-A"),
            "chat-A should be allowed"
        );
        assert!(
            !allow.iter().any(|c| c == "chat-B"),
            "chat-B must NOT be allowed (token was already used)"
        );
    }

    #[tokio::test]
    async fn start_with_nonexistent_token_replies_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let (router, bridge) = make_strict_router(store.clone());
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "chat-N".into(),
                sender_id: "stranger".into(),
                text: "/start ghost-token".into(),
                msg_id: "ms-ghost".into(),
                timestamp: 1,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1);
        assert!(
            replies[0].1.contains("invalid or has already been used"),
            "nonexistent token should be rejected, got: {}",
            replies[0].1
        );
        // 不应写入 allowlist。
        assert!(
            store.allow_list().unwrap().is_empty(),
            "no chat_id should be added for a failed bind"
        );
    }

    #[tokio::test]
    async fn start_bypasses_allowlist_for_unbound_user() {
        // 显式验证：allowlist=Some(empty) 时，未绑定用户的 /start <token>
        // 没有被 allowlist guard 丢弃（这是 test 2 的核心不变量，单独成例以便
        // 回归时一眼看出是 ordering 问题还是 bind 逻辑问题）。
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let token = store.create_invite().unwrap();
        let (router, bridge) = make_strict_router(store.clone());
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "unbound-chat".into(),
                sender_id: "unbound-user".into(),
                text: format!("/start {token}"),
                msg_id: "ms-order".into(),
                timestamp: 1,
            })
            .await;

        // 任何回复都证明 /start 跑在了 allowlist guard 之前（否则 strict 配置下
        // 会 0 回复）。
        assert!(
            !bridge.replies_snapshot().is_empty(),
            "/start must run before allowlist guard; got zero replies"
        );
    }

    // ---- set_allowlist / add_allowed / store accessor (Task 2 Step 1/1b) ----

    #[tokio::test]
    async fn set_allowlist_replaces_runtime_set() {
        // 起始：allowlist=None（允许所有）。set_allowlist(Some(empty)) 后变成
        // 拒绝所有未知 sender；再 set(None) 又放开。验证「整组替换」语义。
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = ImRouter::new(store, Arc::new(EchoRunner::new()), resolver("a"), None);

        // 替换为空 allowlist → 未知 sender 应被拒绝。
        router.set_allowlist(Some(HashSet::new())).await;
        let allow = router.allowlist.lock().await;
        assert!(allow.is_some(), "allowlist replaced with Some");
        assert!(allow.as_ref().unwrap().is_empty(), "set is empty");
        drop(allow);

        // 替换回 None → 允许所有。
        router.set_allowlist(None).await;
        let allow = router.allowlist.lock().await;
        assert!(allow.is_none(), "allowlist replaced back to None");
    }

    #[tokio::test]
    async fn add_allowed_persists_and_syncs_runtime() {
        // add_allowed 必须：(1) 写持久化 store，(2) 插入运行时 set（若为 Some）。
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let mut initial = HashSet::new();
        initial.insert("existing".to_string());
        let router = ImRouter::new(
            store.clone(),
            Arc::new(EchoRunner::new()),
            resolver("a"),
            Some(initial),
        );

        router.add_allowed("new-chat".to_string()).await.unwrap();

        // 运行时集合应包含新 chat_id。
        let g = router.allowlist.lock().await;
        let set = g.as_ref().expect("still Some");
        assert!(set.contains("existing"), "pre-existing entry preserved");
        assert!(
            set.contains("new-chat"),
            "new entry inserted into runtime set"
        );
        drop(g);

        // 持久化也应包含新 chat_id。
        let persisted = store.allow_list().unwrap();
        assert!(
            persisted.iter().any(|c| c == "new-chat"),
            "add_allowed should persist to store, got: {persisted:?}"
        );
    }

    #[tokio::test]
    async fn store_accessor_returns_same_arc() {
        // store() 必须返回 router 持有的同一 Arc（可通过 create_invite 生效验证）。
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = ImRouter::new(
            store.clone(),
            Arc::new(EchoRunner::new()),
            resolver("a"),
            None,
        );
        let tok = router.store().create_invite().unwrap();
        // 通过返回的 &Arc 创建的 invite，应能在原始 store 上看到。
        let invites = store.list_invites().unwrap();
        assert!(
            invites.iter().any(|(t, _)| t == &tok),
            "store() returns the same backing Arc"
        );
    }

    #[tokio::test]
    async fn group_chat_cannot_bypass_allowlist_via_dm_sender_id() {
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let mut allow = HashSet::new();
        allow.insert("telegram:user-1".to_string());
        let router = ImRouter::new(
            store,
            Arc::new(EchoRunner::new()),
            resolver("agent-1"),
            Some(allow),
        );
        router.registry.register(bridge.clone()).await;

        // Same sender_id in an uninvited group chat must be rejected.
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "-100999".into(),
                sender_id: "user-1".into(),
                text: "hi".into(),
                msg_id: "m-group".into(),
                timestamp: 1,
            })
            .await;
        assert!(bridge.replies_snapshot().is_empty());

        // Cross-platform with same chat_id must also be rejected.
        let feishu_bridge = MockBridge::new(ImPlatform::Feishu);
        router.registry.register(feishu_bridge.clone()).await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Feishu,
                chat_id: "user-1".into(),
                sender_id: "user-1".into(),
                text: "hi".into(),
                msg_id: "m-feishu".into(),
                timestamp: 2,
            })
            .await;
        assert!(feishu_bridge.replies_snapshot().is_empty());

        // DM on telegram (chat_id == "user-1") succeeds.
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "user-1".into(),
                sender_id: "user-1".into(),
                text: "hi".into(),
                msg_id: "m-dm".into(),
                timestamp: 3,
            })
            .await;
        assert_eq!(bridge.replies_snapshot().len(), 1);
    }

    #[tokio::test]
    async fn start_dedup_and_whitespace_normalization() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let tok = store.create_invite_for("telegram").unwrap();
        let (router, bridge) = make_strict_router(store);
        router.registry.register(bridge.clone()).await;

        // Tab-separated /start + duplicate msg_id retry must only produce 1 success reply.
        for _ in 0..2 {
            router
                .handle_inbound(InboundMessage {
                    platform: ImPlatform::Telegram,
                    chat_id: "chat-tab".into(),
                    sender_id: "u-tab".into(),
                    text: format!("/start\t{tok}"),
                    msg_id: "m-start-dup".into(),
                    timestamp: 1,
                })
                .await;
        }
        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1);
        assert!(replies[0].1.contains("Connected."));
    }

    #[tokio::test]
    async fn start_rate_limit_blocks_excessive_attempts() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let (router, bridge) = make_strict_router(store);
        router.registry.register(bridge.clone()).await;

        for i in 0..7 {
            router
                .handle_inbound(InboundMessage {
                    platform: ImPlatform::Telegram,
                    chat_id: "chat-rl".into(),
                    sender_id: "attacker".into(),
                    text: format!("/start\nbad-{i}"),
                    msg_id: format!("rl-{i}"),
                    timestamp: i,
                })
                .await;
        }
        // Only the first START_RATE_LIMIT_MAX (5) attempts get replies; 6th & 7th are dropped.
        assert_eq!(bridge.replies_snapshot().len(), START_RATE_LIMIT_MAX);
    }

    #[tokio::test]
    async fn agent_error_hides_internal_details_and_empty_reply_uses_fallback() {
        struct SecretErrAndEmptyRunner;
        #[async_trait]
        impl AgentRunner for SecretErrAndEmptyRunner {
            async fn create_session(&self) -> anyhow::Result<String> {
                Ok("s1".into())
            }
            async fn run(&self, _sid: &str, text: &str) -> anyhow::Result<String> {
                if text == "err" {
                    Err(anyhow::anyhow!("internal secret db path /var/private.db"))
                } else {
                    Ok("   \n ".into())
                }
            }
        }
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = ImRouter::new(
            store,
            Arc::new(SecretErrAndEmptyRunner),
            resolver("agent-1"),
            None,
        );
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "c1".into(),
                sender_id: "c1".into(),
                text: "err".into(),
                msg_id: "m1".into(),
                timestamp: 1,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "c1".into(),
                sender_id: "c1".into(),
                text: "empty".into(),
                msg_id: "m2".into(),
                timestamp: 2,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 2);
        assert!(replies[0].1.contains("Failed to process"));
        assert!(!replies[0].1.contains("/var/private.db"));
        assert_eq!(replies[1].1, ImNotice::EmptyReply.text(ImLang::En));
    }

    #[tokio::test]
    async fn inbound_semaphore_acquired_after_chat_lock_prevents_starvation() {
        struct SlowFirstChatRunner {
            started_slow: Arc<tokio::sync::Notify>,
            release_slow: Arc<tokio::sync::Notify>,
        }
        #[async_trait]
        impl AgentRunner for SlowFirstChatRunner {
            async fn create_session(&self) -> anyhow::Result<String> {
                Ok(uuid::Uuid::new_v4().to_string())
            }
            async fn run(&self, _sid: &str, text: &str) -> anyhow::Result<String> {
                if text == "slow" {
                    self.started_slow.notify_waiters();
                    self.release_slow.notified().await;
                }
                Ok(format!("ok:{text}"))
            }
        }
        let started_slow = Arc::new(tokio::sync::Notify::new());
        let release_slow = Arc::new(tokio::sync::Notify::new());
        let runner = Arc::new(SlowFirstChatRunner {
            started_slow: started_slow.clone(),
            release_slow: release_slow.clone(),
        });
        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let sem = Arc::new(tokio::sync::Semaphore::new(2));
        let router = Arc::new(
            ImRouter::new(store, runner, resolver("agent-1"), None).with_inbound_semaphore(sem),
        );
        router.registry.register(bridge.clone()).await;

        // Chat 1 sends 1 slow message (holds 1 permit) + 4 queued messages (waiting on chat_lock, NOT holding permits!).
        let r1 = router.clone();
        tokio::spawn(async move {
            r1.handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "busy-chat".into(),
                sender_id: "u1".into(),
                text: "slow".into(),
                msg_id: "b0".into(),
                timestamp: 1,
            })
            .await;
        });
        started_slow.notified().await;

        for i in 1..=4 {
            let r = router.clone();
            tokio::spawn(async move {
                r.handle_inbound(InboundMessage {
                    platform: ImPlatform::Telegram,
                    chat_id: "busy-chat".into(),
                    sender_id: "u1".into(),
                    text: format!("queued-{i}"),
                    msg_id: format!("b{i}"),
                    timestamp: i + 1,
                })
                .await;
            });
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        // Chat 2 must still acquire the remaining permit immediately without being starved!
        let res = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            router.handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "other-chat".into(),
                sender_id: "u2".into(),
                text: "fast".into(),
                msg_id: "f1".into(),
                timestamp: 10,
            }),
        )
        .await;
        assert!(res.is_ok(), "other-chat must not be starved by busy-chat");
        assert!(
            bridge
                .replies_snapshot()
                .iter()
                .any(|(c, t)| c == "other-chat" && t == "ok:fast")
        );

        release_slow.notify_waiters();
    }
}

#[cfg(test)]
mod e2e_tests {
    //! End-to-end test of the EventBus-mediated inbound pipeline.
    //!
    //! Unlike the unit tests above (which call `handle_inbound` directly),
    //! these tests exercise the wiring a real bridge would use: a bridge
    //! publishes `ImMessageReceived` onto the EventBus; a spawned subscriber
    //! forwards matching events to `router.handle_inbound`; the router replies
    //! through the registered MockBridge. This validates the Task 9 wiring
    //! pattern (`subscribe_filtered` → `handle_inbound`) in isolation from
    //! ServerState.
    use super::*;
    use crate::im_bridge::mock::MockBridge;
    use async_trait::async_trait;
    use neomind_core::event::NeoMindEvent;
    use neomind_core::eventbus::EventBus;

    /// Self-contained echo runner (mirrors `tests::EchoRunner` but kept private
    /// to this module so the e2e tests are independent of the unit-test module).
    struct EchoRunner {
        creates: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl AgentRunner for EchoRunner {
        async fn create_session(&self) -> anyhow::Result<String> {
            self.creates
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok("echo-session".into())
        }
        async fn run(&self, _sid: &str, text: &str) -> anyhow::Result<String> {
            Ok(format!("echo:{text}"))
        }
    }

    impl EchoRunner {
        fn new() -> Self {
            Self {
                creates: std::sync::atomic::AtomicUsize::new(0),
            }
        }
        fn creates(&self) -> usize {
            self.creates.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// Poll `MockBridge::replies_snapshot` until at least `expected` replies
    /// have arrived, or `timeout_ms` elapses (returns the last snapshot either
    /// way). Avoids races with the spawned subscriber task.
    async fn wait_for_replies(
        bridge: &MockBridge,
        expected: usize,
        timeout_ms: u64,
    ) -> Vec<(String, String)> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            let snap = bridge.replies_snapshot();
            if snap.len() >= expected {
                return snap;
            }
            if std::time::Instant::now() >= deadline {
                return snap;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Spawn a subscriber mirroring Task 9's production wiring:
    /// `subscribe_filtered(ImMessageReceived)` → forward to `router.handle_inbound`.
    fn spawn_event_subscriber(bus: &EventBus, router: Arc<ImRouter>) {
        let mut rx =
            bus.subscribe_filtered(|e| matches!(e, NeoMindEvent::ImMessageReceived { .. }));
        tokio::spawn(async move {
            while let Some((ev, _meta)) = rx.recv().await {
                if let NeoMindEvent::ImMessageReceived {
                    platform,
                    im_chat_id,
                    sender_id,
                    text,
                    msg_id,
                    timestamp,
                } = ev
                {
                    let p = ImPlatform::parse(&platform).unwrap_or(ImPlatform::Telegram);
                    router
                        .handle_inbound(InboundMessage {
                            platform: p,
                            chat_id: im_chat_id,
                            sender_id,
                            text,
                            msg_id,
                            timestamp,
                        })
                        .await;
                }
            }
        });
    }

    #[tokio::test]
    async fn e2e_publish_routes_to_bridge_reply() {
        let bus = EventBus::new();

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let runner = Arc::new(EchoRunner::new());
        let router = Arc::new(ImRouter::new(
            store,
            runner.clone(),
            resolver("agent-1"),
            None,
        ));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        spawn_event_subscriber(&bus, router.clone());

        // Act: publish as a bridge would.
        bus.publish(NeoMindEvent::ImMessageReceived {
            platform: "telegram".into(),
            im_chat_id: "123".into(),
            sender_id: "u1".into(),
            text: "hello".into(),
            msg_id: "m-e2e-1".into(),
            timestamp: 1,
        })
        .await;

        // Assert: the echo result arrived (single direct reply, no ack).
        let replies = wait_for_replies(&bridge, 1, 2000).await;
        assert_eq!(
            replies.len(),
            1,
            "EventBus→router→bridge should produce echo:hello, got: {replies:?}"
        );
        assert_eq!(replies[0].1, "echo:hello");
        assert_eq!(
            replies[0].0, "123",
            "reply addressed to the originating chat_id"
        );
        assert_eq!(runner.creates(), 1, "first inbound creates a session");
    }

    #[tokio::test]
    async fn e2e_dedup_same_msg_id_through_eventbus() {
        // Same msg_id published twice through the bus should still yield only
        // the first reply (echo) — the second event is deduped inside
        // handle_inbound by the `seen` set, proving dedup survives the
        // EventBus hop.
        let bus = EventBus::new();

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = Arc::new(ImRouter::new(
            store,
            Arc::new(EchoRunner::new()),
            resolver("agent-1"),
            None,
        ));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        spawn_event_subscriber(&bus, router.clone());

        for _ in 0..2 {
            bus.publish(NeoMindEvent::ImMessageReceived {
                platform: "telegram".into(),
                im_chat_id: "456".into(),
                sender_id: "u1".into(),
                text: "dup".into(),
                msg_id: "m-dup".into(), // identical across both publishes
                timestamp: 2,
            })
            .await;
        }

        // Wait for the first event's reply, then give the second event a short
        // grace window to be (deduped and) observed as a no-op.
        let _ = wait_for_replies(&bridge, 1, 2000).await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        let final_replies = bridge.replies_snapshot();
        assert_eq!(
            final_replies.len(),
            1,
            "duplicate msg_id via EventBus must dedup (1 reply total, not 2), got: {final_replies:?}"
        );
        assert_eq!(final_replies[0].1, "echo:dup");
    }

    // ---- /start invite-bind through the full EventBus pipeline (Task 9) ----
    //
    // These tests exercise the wiring a real bridge uses (publish
    // `ImMessageReceived` → subscriber → `handle_inbound` → MockBridge reply)
    // against a router constructed in **enforcement mode**:
    // `allowlist = Some(empty HashSet)`. That strict configuration proves the
    // `/start` flow actually gates inbound traffic — `None` (allow-all) would
    // hide any ordering or admission bug.

    /// Full bind lifecycle: (1) unbound chat is rejected by the allowlist,
    /// (2) `/start <token>` binds the chat and persists state, (3) the same
    /// chat can then chat freely because the runtime allowlist was synced by
    /// the bind. This closes the "normal message after bind" coverage gap.
    #[tokio::test]
    async fn e2e_start_invite_bind_flow_through_eventbus() {
        let bus = EventBus::new();

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        // ⚠️ Strict mode: allowlist = Some(empty set) → reject everyone except
        // via /start bind. `None` would be allow-all and hide gating bugs.
        let router = Arc::new(ImRouter::new(
            store.clone(),
            Arc::new(EchoRunner::new()),
            resolver("agent-1"),
            Some(HashSet::new()),
        ));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        spawn_event_subscriber(&bus, router.clone());

        // Same chat_id across all three steps so the before/after-bind
        // contrast (rejected → admitted) is unambiguous.
        let chat_id = "chat-42";

        // --- Step 1: enforcement ON — unbound chat is rejected (no reply) ---
        bus.publish(NeoMindEvent::ImMessageReceived {
            platform: "telegram".into(),
            im_chat_id: chat_id.into(),
            sender_id: "u-stranger".into(),
            text: "hi".into(),
            msg_id: "e2e-pre-1".into(),
            timestamp: 1,
        })
        .await;
        // No reply is ever expected here (allowlist drops the message before
        // any ack). Grace window lets the subscriber process + (not) reply.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let pre_replies = bridge.replies_snapshot();
        assert!(
            pre_replies.is_empty(),
            "strict allowlist must reject unbound chat (step 1); got: {pre_replies:?}"
        );

        // --- Step 2: /start <token> reaches the unbound user and binds ---
        let token = store.create_invite().unwrap();
        bus.publish(NeoMindEvent::ImMessageReceived {
            platform: "telegram".into(),
            im_chat_id: chat_id.into(),
            sender_id: "u-stranger".into(),
            text: format!("/start {token}"),
            msg_id: "e2e-bind".into(),
            timestamp: 2,
        })
        .await;
        let after_bind = wait_for_replies(&bridge, 1, 2000).await;
        assert_eq!(
            after_bind.len(),
            1,
            "/start bind should produce exactly 1 reply, got: {after_bind:?}"
        );
        assert!(
            after_bind[0].1.contains("Connected."),
            "bind reply should confirm success, got: {}",
            after_bind[0].1
        );

        // Persistent allow_list now contains the bound chat_id.
        let allow = store.allow_list_for("telegram").unwrap();
        assert!(
            allow.iter().any(|c| c == chat_id),
            "allow_list_for should contain bound chat_id, got: {allow:?}"
        );

        // Invite marked used + bound_chat_id recorded.
        let invite = store
            .list_invites()
            .unwrap()
            .into_iter()
            .find(|(t, _)| t == &token)
            .map(|(_, r)| r)
            .expect("invite should persist after consume");
        assert!(invite.used, "invite should be marked used after bind");
        assert_eq!(
            invite.bound_chat_id.as_deref(),
            Some(chat_id),
            "invite should record the bound chat_id"
        );

        // --- Step 3: bound chat can now chat (runtime allowlist synced) ---
        bus.publish(NeoMindEvent::ImMessageReceived {
            platform: "telegram".into(),
            im_chat_id: chat_id.into(),
            sender_id: "u-stranger".into(),
            text: "hello".into(),
            msg_id: "e2e-post-1".into(),
            timestamp: 3,
        })
        .await;
        // 1 (bind) + 1 (echo:hello) = 2 total replies.
        let final_replies = wait_for_replies(&bridge, 2, 2000).await;
        assert_eq!(
            final_replies.len(),
            2,
            "post-bind normal message must pass allowlist → echo, got: {final_replies:?}"
        );
        // Last one is the post-bind echo.
        assert_eq!(
            final_replies[1].1, "echo:hello",
            "second reply should be the agent echo result"
        );
    }

    /// `/start <bogus>` is rejected; the chat_id must NOT leak into the
    /// allowlist. Validates the failure path through the EventBus pipeline.
    #[tokio::test]
    async fn e2e_start_bogus_token_rejected_through_eventbus() {
        let bus = EventBus::new();

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = Arc::new(ImRouter::new(
            store.clone(),
            Arc::new(EchoRunner::new()),
            resolver("agent-1"),
            Some(HashSet::new()),
        ));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        spawn_event_subscriber(&bus, router.clone());

        bus.publish(NeoMindEvent::ImMessageReceived {
            platform: "telegram".into(),
            im_chat_id: "chat-bogus".into(),
            sender_id: "u-x".into(),
            text: "/start ghost-token".into(),
            msg_id: "e2e-bogus".into(),
            timestamp: 1,
        })
        .await;

        let replies = wait_for_replies(&bridge, 1, 2000).await;
        assert_eq!(
            replies.len(),
            1,
            "bogus /start should produce exactly 1 reply, got: {replies:?}"
        );
        assert!(
            replies[0].1.contains("invalid or has already been used"),
            "bogus token should be rejected, got: {}",
            replies[0].1
        );
        // A failed bind must not mutate the allowlist.
        assert!(
            !store
                .allow_list()
                .unwrap()
                .iter()
                .any(|c| c == "chat-bogus"),
            "failed bind must not add chat_id to allow_list"
        );
    }

    #[tokio::test]
    async fn feishu_slash_commands_default_to_chinese() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let token = store.create_invite().unwrap();
        let bridge = MockBridge::new(ImPlatform::Feishu);
        let router = ImRouter::new(
            store,
            Arc::new(EchoRunner::new()),
            resolver("agent-1"),
            Some(HashSet::new()),
        );
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Feishu,
                chat_id: "oc_feishu_1".into(),
                sender_id: "ou_1".into(),
                text: "/start".into(),
                msg_id: "fs-start-empty".into(),
                timestamp: 1,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Feishu,
                chat_id: "oc_feishu_1".into(),
                sender_id: "ou_1".into(),
                text: format!("/start {token}"),
                msg_id: "fs-start-ok".into(),
                timestamp: 2,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Feishu,
                chat_id: "oc_feishu_1".into(),
                sender_id: "ou_1".into(),
                text: "/help".into(),
                msg_id: "fs-help".into(),
                timestamp: 3,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Feishu,
                chat_id: "oc_feishu_1".into(),
                sender_id: "ou_1".into(),
                text: "/reset".into(),
                msg_id: "fs-reset".into(),
                timestamp: 4,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 4);
        assert_eq!(replies[0].1, ImNotice::InviteRequired.text(ImLang::Zh));
        assert_eq!(replies[1].1, ImNotice::BindSuccess.text(ImLang::Zh));
        assert_eq!(replies[2].1, ImNotice::Help.text(ImLang::Zh));
        assert_eq!(replies[3].1, ImNotice::ResetOk.text(ImLang::Zh));
    }

    #[tokio::test]
    async fn chinese_message_on_telegram_switches_notices_to_chinese_and_remembers_for_commands() {
        struct SlowAndErrorRunner;
        #[async_trait]
        impl AgentRunner for SlowAndErrorRunner {
            async fn create_session(&self) -> anyhow::Result<String> {
                Ok("s-lang-zh".into())
            }
            async fn run(&self, _session_id: &str, text: &str) -> anyhow::Result<String> {
                if text.contains("慢") {
                    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                    Ok("你好！".into())
                } else if text.contains("空") {
                    Ok("   ".into())
                } else {
                    Err(anyhow::anyhow!("boom"))
                }
            }
        }

        let bridge = MockBridge::new(ImPlatform::Telegram);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = ImRouter::new(
            store,
            Arc::new(SlowAndErrorRunner),
            resolver("agent-1"),
            None,
        )
        .with_interim_after(std::time::Duration::from_millis(20));
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "tg-zh".into(),
                sender_id: "tg-zh".into(),
                text: "请帮我查一下慢任务".into(),
                msg_id: "tg-zh-1".into(),
                timestamp: 1,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "tg-zh".into(),
                sender_id: "tg-zh".into(),
                text: "返回空内容".into(),
                msg_id: "tg-zh-2".into(),
                timestamp: 2,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "tg-zh".into(),
                sender_id: "tg-zh".into(),
                text: "触发失败".into(),
                msg_id: "tg-zh-3".into(),
                timestamp: 3,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Telegram,
                chat_id: "tg-zh".into(),
                sender_id: "tg-zh".into(),
                text: "/reset".into(),
                msg_id: "tg-zh-4".into(),
                timestamp: 4,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 5, "replies: {replies:?}");
        assert_eq!(replies[0].1, ImNotice::InterimNotice.text(ImLang::Zh));
        assert_eq!(replies[1].1, "你好！");
        assert_eq!(replies[2].1, ImNotice::EmptyReply.text(ImLang::Zh));
        assert_eq!(replies[3].1, ImNotice::ProcessFailed.text(ImLang::Zh));
        assert_eq!(replies[4].1, ImNotice::ResetOk.text(ImLang::Zh));
    }

    #[tokio::test]
    async fn english_message_on_feishu_switches_notices_to_english_and_remembers_for_commands() {
        struct SlowEnglishRunner;
        #[async_trait]
        impl AgentRunner for SlowEnglishRunner {
            async fn create_session(&self) -> anyhow::Result<String> {
                Ok("s-lang-en".into())
            }
            async fn run(&self, _session_id: &str, _text: &str) -> anyhow::Result<String> {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                Ok("Done!".into())
            }
        }

        let bridge = MockBridge::new(ImPlatform::Feishu);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = ImRouter::new(
            store,
            Arc::new(SlowEnglishRunner),
            resolver("agent-1"),
            None,
        )
        .with_interim_after(std::time::Duration::from_millis(20));
        router.registry.register(bridge.clone()).await;

        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Feishu,
                chat_id: "oc_en".into(),
                sender_id: "ou_en".into(),
                text: "Check all devices".into(),
                msg_id: "fs-en-1".into(),
                timestamp: 1,
            })
            .await;
        router
            .handle_inbound(InboundMessage {
                platform: ImPlatform::Feishu,
                chat_id: "oc_en".into(),
                sender_id: "ou_en".into(),
                text: "/reset".into(),
                msg_id: "fs-en-2".into(),
                timestamp: 2,
            })
            .await;

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 3, "replies: {replies:?}");
        assert_eq!(replies[0].1, ImNotice::InterimNotice.text(ImLang::En));
        assert_eq!(replies[1].1, "Done!");
        assert_eq!(replies[2].1, ImNotice::ResetOk.text(ImLang::En));
    }
}
