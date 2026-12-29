//! Skill System API handlers
//!
//! Provides endpoints for managing and testing scenario-driven skills.
//! Builtin skills are read-only; user skills support full CRUD.
//! User skills are persisted to `data/skills/{id}.md`.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use neomind_agent::skills::parser::parse_skill;
use neomind_agent::skills::types::SkillOrigin;
use neomind_agent::skills::{
    Skill, SkillCandidate, SkillCategory, SkillLintIssue, SkillMatchExplanation, SkillRegistry,
    TokenBudgetConfig, match_skills_detailed, rerank_skills_if_needed, validate_user_skill,
};

use super::ServerState;

/// Query parameters for skill list endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct SkillListQuery {
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    /// Filter by origin: "builtin", "user", "extension", or empty/absent for all.
    pub origin: Option<String>,
    /// Filter by source extension ID (exact match against `source_extension_id`).
    pub extension_id: Option<String>,
}

fn default_page() -> u32 {
    1
}
fn default_page_size() -> u32 {
    20
}

/// Helper: persist a skill to disk ATOMICALLY (temp file + rename, shared
/// implementation with the skill tool — no half-written skill files).
fn persist_skill(data_dir: &std::path::Path, id: &str, content: &str) -> Result<(), String> {
    neomind_agent::skills::registry::persist_skill_file(data_dir, id, content)
}

/// Helper: delete a skill file from disk (shared implementation).
fn delete_skill_file(data_dir: &std::path::Path, id: &str) -> Result<(), String> {
    neomind_agent::skills::registry::remove_skill_file(data_dir, id)
}

// ============================================================================
// Response Types
// ============================================================================

/// Summary of a skill for list views.
#[derive(Debug, Serialize)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub summary: String,
    pub aliases: Vec<String>,
    pub category: String,
    pub origin: String,
    pub priority: u32,
    pub token_budget: usize,
    pub keywords: Vec<String>,
    pub body_length: usize,
    pub hit_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_extension_id: Option<String>,
}

impl From<&Skill> for SkillSummary {
    fn from(skill: &Skill) -> Self {
        Self {
            id: skill.metadata.id.clone(),
            name: skill.metadata.name.clone(),
            description: skill.metadata.description.clone(),
            summary: skill.metadata.summary.clone(),
            aliases: skill.metadata.aliases.clone(),
            category: match skill.metadata.category {
                SkillCategory::Device => "device",
                SkillCategory::Rule => "rule",
                SkillCategory::Agent => "agent",
                SkillCategory::Message => "message",
                SkillCategory::Extension => "extension",
                SkillCategory::General => "general",
            }
            .to_string(),
            origin: skill.metadata.origin.as_str().to_string(),
            priority: skill.metadata.priority,
            token_budget: skill.metadata.token_budget,
            keywords: skill.metadata.triggers.keywords.clone(),
            body_length: skill.body.len(),
            hit_count: 0,
            last_used_at: None,
            source_extension_id: skill.metadata.source_extension_id.clone(),
        }
    }
}

impl SkillSummary {
    fn with_usage(mut self, usage: neomind_agent::skills::SkillUsageStats) -> Self {
        self.hit_count = usage.hit_count;
        self.last_used_at = (usage.last_used_at > 0).then_some(usage.last_used_at);
        self
    }
}

/// Full skill detail including body.
#[derive(Debug, Serialize)]
pub struct SkillDetail {
    pub id: String,
    pub name: String,
    pub description: String,
    pub summary: String,
    pub category: String,
    pub origin: String,
    pub priority: u32,
    pub token_budget: usize,
    pub aliases: Vec<String>,
    pub not_for: Vec<String>,
    pub keywords: Vec<String>,
    pub tool_targets: Vec<ToolTargetInfo>,
    pub anti_trigger_keywords: Vec<String>,
    pub body_length: usize,
    pub hit_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_extension_id: Option<String>,
    pub body: String,
}

#[derive(Debug, Serialize)]
pub struct ToolTargetInfo {
    pub tool: String,
    pub actions: Vec<String>,
}

impl From<&Skill> for SkillDetail {
    fn from(skill: &Skill) -> Self {
        Self {
            id: skill.metadata.id.clone(),
            name: skill.metadata.name.clone(),
            description: skill.metadata.description.clone(),
            summary: skill.metadata.summary.clone(),
            category: match skill.metadata.category {
                SkillCategory::Device => "device",
                SkillCategory::Rule => "rule",
                SkillCategory::Agent => "agent",
                SkillCategory::Message => "message",
                SkillCategory::Extension => "extension",
                SkillCategory::General => "general",
            }
            .to_string(),
            origin: skill.metadata.origin.as_str().to_string(),
            priority: skill.metadata.priority,
            token_budget: skill.metadata.token_budget,
            aliases: skill.metadata.aliases.clone(),
            not_for: skill.metadata.not_for.clone(),
            keywords: skill.metadata.triggers.keywords.clone(),
            tool_targets: skill
                .metadata
                .triggers
                .tool_target
                .iter()
                .map(|t| ToolTargetInfo {
                    tool: t.tool.clone(),
                    actions: t.actions.clone(),
                })
                .collect(),
            anti_trigger_keywords: skill.metadata.anti_triggers.keywords.clone(),
            body_length: skill.body.len(),
            hit_count: 0,
            last_used_at: None,
            source_extension_id: skill.metadata.source_extension_id.clone(),
            body: skill.body.clone(),
        }
    }
}

impl SkillDetail {
    fn with_usage(mut self, usage: neomind_agent::skills::SkillUsageStats) -> Self {
        self.hit_count = usage.hit_count;
        self.last_used_at = (usage.last_used_at > 0).then_some(usage.last_used_at);
        self
    }
}

/// Response for skill list endpoint.
#[derive(Debug, Serialize)]
pub struct SkillListResponse {
    pub skills: Vec<SkillSummary>,
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
    pub total_pages: usize,
}

/// Request to create or update a skill.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct CreateSkillRequest {
    /// Full skill file content (YAML frontmatter + Markdown body).
    pub content: String,
}

/// Request to test skill matching.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct MatchTestRequest {
    pub query: String,
    pub context_size: Option<usize>,
}

/// Response for skill match test.
#[derive(Debug, Serialize)]
pub struct MatchTestResponse {
    pub query: String,
    pub matches: Vec<MatchResult>,
    pub excluded_by_anti_trigger: Vec<MatchResult>,
}

#[derive(Debug, Serialize)]
pub struct MatchResult {
    pub skill_id: String,
    pub skill_name: String,
    pub origin: String,
    pub score: f32,
    pub bm25_score: f32,
    pub matched_keywords: Vec<String>,
    pub matched_phrases: Vec<String>,
    pub anti_triggered_keywords: Vec<String>,
    pub included_in_budget: bool,
    pub body_preview: String,
    #[serde(default)]
    pub reranked_by_sysone: bool,
}

impl From<SkillMatchExplanation> for MatchResult {
    fn from(exp: SkillMatchExplanation) -> Self {
        Self {
            skill_id: exp.skill_id,
            skill_name: exp.skill_name,
            origin: exp.origin,
            score: exp.score,
            bm25_score: exp.bm25_score,
            matched_keywords: exp.matched_keywords,
            matched_phrases: exp.matched_phrases,
            anti_triggered_keywords: exp.anti_triggered_keywords,
            included_in_budget: exp.included_in_budget,
            body_preview: exp.body_preview,
            reranked_by_sysone: false,
        }
    }
}

/// Request to statically validate Skill Markdown content.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct ValidateSkillRequest {
    pub content: String,
}

/// Response for `POST /api/skills/validate`.
#[derive(Debug, Serialize)]
pub struct ValidateSkillResponse {
    pub valid: bool,
    pub parse_error: Option<String>,
    pub issues: Vec<SkillLintIssue>,
    pub warnings: Vec<String>,
    pub metadata: Option<SkillSummary>,
}

// ============================================================================
// Handlers
// ============================================================================

/// List all skills with pagination and optional origin filter.
#[utoipa::path(
    get,
    path = "/api/skills",
    tag = "skills",
    params(
        ("page" = Option<u32>, Query, description = "1-indexed page"),
        ("page_size" = Option<u32>, Query, description = "Items per page"),
        ("origin" = Option<String>, Query, description = "Filter by origin (builtin | user | extension)"),
        ("extension_id" = Option<String>, Query, description = "Filter by source extension ID"),
    ),
    responses(
        (status = 200, description = "Installed skills"),
    )
)]
pub async fn list_skills_handler(
    State(state): State<ServerState>,
    Query(params): Query<SkillListQuery>,
) -> Response {
    let page = params.page.max(1) as usize;
    let page_size = params.page_size.clamp(1, 100) as usize;

    let registry = state.agents.session_manager.skill_registry();
    let guard = registry.read().await;

    let mut all: Vec<SkillSummary> = guard
        .list()
        .iter()
        .map(|s| SkillSummary::from(*s).with_usage(guard.usage_stats(&s.metadata.id)))
        .collect();

    // Filter by origin if specified
    if let Some(ref origin) = params.origin
        && !origin.is_empty()
    {
        all.retain(|s| s.origin == *origin);
    }

    // Filter by source extension ID if specified
    if let Some(ref ext_id) = params.extension_id
        && !ext_id.is_empty()
    {
        all.retain(|s| s.source_extension_id.as_deref() == Some(ext_id.as_str()));
    }

    let total = all.len();
    let total_pages = total.div_ceil(page_size);

    let offset = (page - 1) * page_size;
    let skills: Vec<SkillSummary> = all.into_iter().skip(offset).take(page_size).collect();

    (
        StatusCode::OK,
        Json(SkillListResponse {
            skills,
            total,
            page,
            page_size,
            total_pages,
        }),
    )
        .into_response()
}

/// Get a single skill by ID.
#[utoipa::path(
    get,
    path = "/api/skills/{id}",
    tag = "skills",
    params(
        ("id" = String, Path, description = "Skill id"),
    ),
    responses(
        (status = 200, description = "One skill with its prompt"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_skill_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> Response {
    let registry = state.agents.session_manager.skill_registry();
    let guard = registry.read().await;

    match guard.get(&id) {
        Some(skill) => {
            let detail = SkillDetail::from(skill).with_usage(guard.usage_stats(&skill.metadata.id));
            (StatusCode::OK, Json(detail)).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("Skill '{}' not found", id) })),
        )
            .into_response(),
    }
}

/// Create a new user skill.
#[utoipa::path(
    post,
    path = "/api/skills",
    tag = "skills",
    request_body = CreateSkillRequest,
    responses(
        (status = 200, description = "Skill created"),
    )
)]
pub async fn create_skill_handler(
    State(state): State<ServerState>,
    Json(req): Json<CreateSkillRequest>,
) -> Response {
    if req.content.len() > neomind_agent::skills::registry::MAX_SKILL_CONTENT_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!(
                    "Skill content exceeds maximum allowed size of {} bytes",
                    neomind_agent::skills::registry::MAX_SKILL_CONTENT_BYTES
                )
            })),
        )
            .into_response();
    }
    if neomind_agent::skills::validate::has_raw_secret_leak(&req.content) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Refused to save skill: plaintext credential or secret detected. Replace literal secrets with <placeholders>."
            })),
        )
            .into_response();
    }

    let registry = state.agents.session_manager.skill_registry();
    let mut guard = registry.write().await;

    match guard.add_user_skill(&req.content) {
        Ok(id) => {
            // Memory-then-disk with rollback: a skill that cannot reach disk is
            // removed from the registry again and the caller gets a 500 —
            // never a CREATED response for an unpersisted skill.
            if let Err(e) = persist_skill(&state.data_dir, &id, &req.content) {
                tracing::error!(error = %e, "Skill create rolled back: not persisted to disk");
                let _ = guard.delete_skill(&id);
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": format!("Skill '{}' was not saved: {}", id, e) })),
                )
                    .into_response();
            }
            match guard.get(&id) {
                Some(skill) => {
                    (StatusCode::CREATED, Json(SkillDetail::from(skill))).into_response()
                }
                None => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": "Failed to retrieve created skill" })),
                )
                    .into_response(),
            }
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

/// Update a user skill.
#[utoipa::path(
    put,
    path = "/api/skills/{id}",
    tag = "skills",
    params(
        ("id" = String, Path, description = "Skill id"),
    ),
    request_body = CreateSkillRequest,
    responses(
        (status = 200, description = "Skill updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_skill_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<CreateSkillRequest>,
) -> Response {
    if req.content.len() > neomind_agent::skills::registry::MAX_SKILL_CONTENT_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!(
                    "Skill content exceeds maximum allowed size of {} bytes",
                    neomind_agent::skills::registry::MAX_SKILL_CONTENT_BYTES
                )
            })),
        )
            .into_response();
    }
    if neomind_agent::skills::validate::has_raw_secret_leak(&req.content) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Refused to save skill: plaintext credential or secret detected. Replace literal secrets with <placeholders>."
            })),
        )
            .into_response();
    }

    let registry = state.agents.session_manager.skill_registry();
    let mut guard = registry.write().await;

    // Builtin skills are read-only — a shadow overwrite here would persist
    // forever and mask future builtin content shipped with NeoMind upgrades.
    // (Also enforced at the shared registry layer; kept here for the 403.)
    let previous = guard.get(&id).cloned();
    if let Some(skill) = guard.get(&id)
        && skill.metadata.origin == SkillOrigin::Builtin
    {
        return (
            StatusCode::FORBIDDEN,
            Json(
                serde_json::json!({ "error": format!("Skill '{}' is builtin and read-only", id) }),
            ),
        )
            .into_response();
    }

    match guard.update_user_skill(&id, &req.content) {
        Ok(()) => {
            // Rollback to the previous registry entry when persistence fails —
            // the caller sees 500 and the old version stays intact everywhere.
            if let Err(e) = persist_skill(&state.data_dir, &id, &req.content) {
                tracing::error!(error = %e, "Skill update rolled back: not persisted to disk");
                if let Some(old) = previous {
                    guard.reinsert(old);
                }
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": format!("Skill '{}' was not updated: {} (previous version unchanged)", id, e) })),
                )
                    .into_response();
            }
            match guard.get(&id) {
                Some(skill) => (StatusCode::OK, Json(SkillDetail::from(skill))).into_response(),
                None => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": "Failed to retrieve updated skill" })),
                )
                    .into_response(),
            }
        }
        Err(e) => {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            (status, Json(serde_json::json!({ "error": e }))).into_response()
        }
    }
}

/// Delete a user skill.
#[utoipa::path(
    delete,
    path = "/api/skills/{id}",
    tag = "skills",
    params(
        ("id" = String, Path, description = "Skill id"),
    ),
    responses(
        (status = 200, description = "Skill deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_skill_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> Response {
    let registry = state.agents.session_manager.skill_registry();
    let mut guard = registry.write().await;

    // Builtin skills are read-only (see update handler).
    if let Some(skill) = guard.get(&id)
        && skill.metadata.origin == SkillOrigin::Builtin
    {
        return (
            StatusCode::FORBIDDEN,
            Json(
                serde_json::json!({ "error": format!("Skill '{}' is builtin and read-only", id) }),
            ),
        )
            .into_response();
    }

    match guard.delete_skill(&id) {
        Ok(deleted) => {
            // File removal failure restores the registry entry and reports 500
            // — "deleted" must never be claimed while the file still exists.
            if let Err(e) = delete_skill_file(&state.data_dir, &id) {
                tracing::error!(error = %e, "Skill delete rolled back: file not removed");
                guard.reinsert(deleted);
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": format!("Skill '{}' was not deleted: {}", id, e) })),
                )
                    .into_response();
            }
            drop(guard);
            // If this User skill was a fork/override of an active extension skill,
            // immediately restore the underlying extension skill instead of split-brain.
            state.sync_all_extension_skills().await;
            (
                StatusCode::OK,
                Json(serde_json::json!({ "message": format!("Skill '{}' deleted", id) })),
            )
                .into_response()
        }
        Err(e) => {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::FORBIDDEN
            };
            (status, Json(serde_json::json!({ "error": e }))).into_response()
        }
    }
}

/// Reload all skills from disk.
#[utoipa::path(
    post,
    path = "/api/skills/reload",
    tag = "skills",
    responses(
        (status = 200, description = "Skills re-scanned from disk"),
    )
)]
pub async fn reload_skills_handler(State(state): State<ServerState>) -> Response {
    let new_registry = SkillRegistry::load_all(Some(&state.data_dir));

    let registry = state.agents.session_manager.skill_registry();
    {
        let mut guard = registry.write().await;
        *guard = new_registry;
    }
    // Re-sync live extension skills so reload never wipes `SkillOrigin::Extension`.
    state.sync_all_extension_skills().await;
    let total = registry.read().await.len();

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "message": "Skills reloaded",
            "total": total,
        })),
    )
        .into_response()
}

/// Test skill matching against a query.
#[utoipa::path(
    post,
    path = "/api/skills/match",
    tag = "skills",
    request_body = MatchTestRequest,
    responses(
        (status = 200, description = "Dry-run match of a prompt against skills"),
    )
)]
pub async fn match_skills_handler(
    State(state): State<ServerState>,
    Json(req): Json<MatchTestRequest>,
) -> Response {
    let registry = state.agents.session_manager.skill_registry();
    let context_size = req.context_size.unwrap_or(8000);
    let budget = TokenBudgetConfig::for_context(context_size);

    let (mut report, candidates, all_meta, token_costs, top1_exact, top1_score, top2_score) = {
        let guard = registry.read().await;
        let report = match_skills_detailed(&guard, &req.query, budget);
        let excluded_ids: std::collections::HashSet<&str> = report
            .excluded_by_anti_trigger
            .iter()
            .map(|e| e.skill_id.as_str())
            .collect();
        let score_by_id: std::collections::HashMap<&str, f32> = report
            .matches
            .iter()
            .map(|m| (m.skill_id.as_str(), m.score))
            .collect();
        let q_lower = req.query.trim().to_ascii_lowercase();
        let top1_exact = report.matches.first().is_some_and(|m| {
            m.skill_id.eq_ignore_ascii_case(&q_lower)
                || guard.get(&m.skill_id).is_some_and(|s| {
                    s.metadata
                        .aliases
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(&q_lower))
                })
        });
        let top1_score = report.matches.first().map(|m| m.score).unwrap_or(0.0);
        let top2_score = report.matches.get(1).map(|m| m.score);

        let mut candidates = Vec::new();
        let mut all_meta: std::collections::HashMap<String, SkillMatchExplanation> =
            std::collections::HashMap::new();
        let mut token_costs: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for skill in guard.list() {
            if excluded_ids.contains(skill.metadata.id.as_str()) {
                continue;
            }
            let s1 = score_by_id
                .get(skill.metadata.id.as_str())
                .copied()
                .unwrap_or(0.0);
            candidates.push(SkillCandidate::from_skill(skill, s1));
            token_costs.insert(
                skill.metadata.id.clone(),
                (skill.body_within_budget().len() / 4).max(1),
            );
            all_meta.insert(
                skill.metadata.id.clone(),
                SkillMatchExplanation {
                    skill_id: skill.metadata.id.clone(),
                    skill_name: skill.metadata.name.clone(),
                    origin: skill.metadata.origin.as_str().to_string(),
                    score: s1,
                    bm25_score: 0.0,
                    matched_keywords: Vec::new(),
                    matched_phrases: Vec::new(),
                    matched_tools: Vec::new(),
                    anti_triggered_keywords: Vec::new(),
                    included_in_budget: false,
                    body_preview: skill.body.chars().take(200).collect(),
                },
            );
        }
        (
            report,
            candidates,
            all_meta,
            token_costs,
            top1_exact,
            top1_score,
            top2_score,
        )
    };

    let stage1_hits = report.matches.len();
    let rerank = rerank_skills_if_needed(
        &req.query,
        &candidates,
        top1_exact,
        top1_score,
        top2_score,
        stage1_hits,
    )
    .await;

    let sysone_applied = rerank.applied;
    if sysone_applied {
        let existing: std::collections::HashMap<String, SkillMatchExplanation> = report
            .matches
            .into_iter()
            .map(|m| (m.skill_id.clone(), m))
            .collect();
        let mut merged = Vec::with_capacity(rerank.hits.len());
        let mut used_tokens: usize = 0;
        for hit in rerank.hits {
            let exp = existing
                .get(&hit.id)
                .cloned()
                .or_else(|| all_meta.get(&hit.id).cloned());
            if let Some(mut e) = exp {
                let cost = token_costs.get(&hit.id).copied().unwrap_or(1);
                let fits = used_tokens + cost <= budget.max_tokens;
                if fits {
                    used_tokens += cost;
                }
                e.score = (hit.probability * 1000.0).round() / 1000.0;
                e.included_in_budget = fits;
                merged.push(e);
            }
        }
        report.matches = merged;
    }

    let matches: Vec<MatchResult> = report
        .matches
        .into_iter()
        .map(|exp| {
            let mut m = MatchResult::from(exp);
            m.reranked_by_sysone = sysone_applied;
            m
        })
        .collect();
    let excluded_by_anti_trigger: Vec<MatchResult> = report
        .excluded_by_anti_trigger
        .into_iter()
        .map(MatchResult::from)
        .collect();

    (
        StatusCode::OK,
        Json(MatchTestResponse {
            query: req.query,
            matches,
            excluded_by_anti_trigger,
        }),
    )
        .into_response()
}

/// Statically validate Skill Markdown content (frontmatter + CLI drift + secret leaks + IP parameterization).
#[utoipa::path(
    post,
    path = "/api/skills/validate",
    tag = "skills",
    request_body = ValidateSkillRequest,
    responses(
        (status = 200, description = "Static skill validation result"),
    )
)]
pub async fn validate_skill_handler(Json(req): Json<ValidateSkillRequest>) -> Response {
    let resp = evaluate_skill_content(&req.content);
    (StatusCode::OK, Json(resp)).into_response()
}

fn evaluate_skill_content(content: &str) -> ValidateSkillResponse {
    if content.len() > neomind_agent::skills::registry::MAX_SKILL_CONTENT_BYTES {
        let msg = format!(
            "Skill content exceeds maximum allowed size of {} bytes",
            neomind_agent::skills::registry::MAX_SKILL_CONTENT_BYTES
        );
        return ValidateSkillResponse {
            valid: false,
            parse_error: Some(msg.clone()),
            issues: vec![SkillLintIssue {
                code: "SIZE_EXCEEDED".to_string(),
                severity: "error".to_string(),
                message: msg,
            }],
            warnings: Vec::new(),
            metadata: None,
        };
    }

    match parse_skill(content) {
        Ok(skill) => {
            let issues = validate_user_skill(&skill);
            let has_error = issues.iter().any(|i| i.severity == "error");
            let warnings: Vec<String> = issues.iter().map(|i| i.message.clone()).collect();
            ValidateSkillResponse {
                valid: !has_error,
                parse_error: None,
                issues,
                warnings,
                metadata: Some(SkillSummary::from(&skill)),
            }
        }
        Err(err) => {
            let msg = err.to_string();
            ValidateSkillResponse {
                valid: false,
                parse_error: Some(msg.clone()),
                issues: vec![SkillLintIssue {
                    code: "PARSE_ERROR".to_string(),
                    severity: "error".to_string(),
                    message: msg,
                }],
                warnings: Vec::new(),
                metadata: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_skill_content_classifies_parse_secret_and_clean_inputs() {
        let missing_fm = evaluate_skill_content("no yaml delimiters");
        assert!(!missing_fm.valid);
        assert!(missing_fm.parse_error.is_some());
        assert_eq!(missing_fm.issues[0].code, "PARSE_ERROR");

        let secret = evaluate_skill_content(
            "---\nid: sec\nname: Sec\ndescription: Leak check guide\n---\nRun `neomind device list --token real_secret_token_999`",
        );
        assert!(!secret.valid);
        assert!(secret.parse_error.is_none());
        assert!(
            secret
                .issues
                .iter()
                .any(|i| i.code == "SECRET_LEAK" && i.severity == "error")
        );

        let empty = evaluate_skill_content(
            "---\nid: empty-api\nname: Empty API\ndescription: Missing body\n---\n",
        );
        assert!(!empty.valid);
        assert!(empty.parse_error.is_none());
        assert!(
            empty
                .issues
                .iter()
                .any(|i| i.code == "BODY_EMPTY" && i.severity == "error")
        );

        let clean = evaluate_skill_content(
            "---\nid: ok-skill\nname: Ok Skill\ndescription: Healthy skill guide\ntriggers:\n  keywords: [device]\n---\nRun `neomind device list` to inspect registered devices.",
        );
        assert!(clean.valid);
        assert!(clean.issues.is_empty());
        assert_eq!(
            clean.metadata.as_ref().map(|m| m.id.as_str()),
            Some("ok-skill")
        );
    }
}
