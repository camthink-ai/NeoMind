//! Skill System API handlers
//!
//! Provides endpoints for managing and testing scenario-driven skills.
//! Builtin skills are read-only; user skills support full CRUD.
//! User skills are persisted to `data/skills/{id}.md`.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};

use neomind_agent::skills::types::SkillOrigin;
use neomind_agent::skills::{match_skills, Skill, SkillCategory, SkillRegistry, TokenBudgetConfig};

use super::ServerState;

/// Query parameters for skill list endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct SkillListQuery {
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    /// Filter by origin: "builtin", "user", or empty/absent for all.
    pub origin: Option<String>,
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
        }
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
            body: skill.body.clone(),
        }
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
}

#[derive(Debug, Serialize)]
pub struct MatchResult {
    pub skill_id: String,
    pub skill_name: String,
    pub score: f32,
    pub body_preview: String,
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
        ("origin" = Option<String>, Query, description = "Filter by origin (builtin | custom)"),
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
        .map(|s| SkillSummary::from(*s))
        .collect();

    // Filter by origin if specified
    if let Some(ref origin) = params.origin {
        if !origin.is_empty() {
            all.retain(|s| s.origin == *origin);
        }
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
        Some(skill) => (StatusCode::OK, Json(SkillDetail::from(skill))).into_response(),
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
    if let Some(skill) = guard.get(&id) {
        if skill.metadata.origin == SkillOrigin::Builtin {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": format!("Skill '{}' is builtin and read-only", id) })),
            )
                .into_response();
        }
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
    if let Some(skill) = guard.get(&id) {
        if skill.metadata.origin == SkillOrigin::Builtin {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": format!("Skill '{}' is builtin and read-only", id) })),
            )
                .into_response();
        }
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
    let mut guard = registry.write().await;
    *guard = new_registry;

    let total = guard.len();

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
    let guard = registry.read().await;

    let context_size = req.context_size.unwrap_or(8000);
    let budget = TokenBudgetConfig::for_context(context_size);
    let matches = match_skills(&guard, &req.query, budget);

    let results: Vec<MatchResult> = matches
        .iter()
        .map(|m| MatchResult {
            skill_id: m.skill_id.clone(),
            skill_name: m.skill_name.clone(),
            score: m.score,
            body_preview: m.body.chars().take(200).collect(),
        })
        .collect();

    (
        StatusCode::OK,
        Json(MatchTestResponse {
            query: req.query,
            matches: results,
        }),
    )
        .into_response()
}
