//! Core types and runtime entity blackboard for NeoMind's Semantic Action Tool Graph.

use std::collections::{HashMap, HashSet};

use super::catalog::{
    parse_all_neomind_actions, skip_wrapper_prefixes, split_shell_segments, split_shell_tokens,
};

/// Five-tier intent privilege level controlling tool exposure and execution boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntentTier {
    /// T0: Pure advisory / domain design / protocol math — zero tool calls allowed.
    T0PureAdvisory,
    /// T1: Read-only triage, inspection, comparison, or diagnostics.
    T1ReadOnlyTriage,
    /// T2: Scoped operational journey write / control / deployment.
    T2ScopedJourneyWrite,
    /// T3: Gated destructive / bulk-delete confirmation flow.
    T3GatedDestructive,
    /// T4: Developer / host file engineering / admin config & keys.
    T4DevHostEngineering,
}

/// Whether a Turn-1 write request has enough concrete parameters to act or should clarify first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntentClarity {
    Clear,
    NeedsClarification,
}

/// Customer-centric end-to-end journey grouping for NeoMind actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Journey {
    Entry,
    J1Onboarding,
    J2Inspection,
    J3ControlAndNotify,
    J4AutomationAndDashboard,
    J5LifecycleAndRecovery,
    J6HostEdgeOps,
    J7MemoryLifecycle,
    J8WebResearch,
    J9CodeFileEngineering,
    T4DevAdmin,
}

/// Strongly typed entities flowing across Semantic Action nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntityKind {
    DeviceId,
    DeviceTypeId,
    DraftId,
    ConnectorId,
    MetricField,
    CommandName,
    ImageUrl,
    TransformId,
    RuleId,
    AgentId,
    ExecutionId,
    LlmBackendId,
    ExtensionId,
    ExtensionCommandName,
    ChannelName,
    MessageId,
    PushId,
    DashboardId,
    ComponentId,
    WidgetId,
    OperationId,
    ApiKeyId,
    FilePath,
    CachedRef,
    UserConfirm,
}

/// Side-effect classification of an action node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionEffect {
    Read,
    Write,
    DestructiveBulk,
}

/// A semantic CLI action node in the NeoMind Tool Graph.
#[derive(Debug, Clone)]
pub struct ActionNode {
    pub id: &'static str,
    pub domain: &'static str,
    pub subcmd: &'static str,
    pub subcmd_l2: Option<&'static str>,
    pub journey: Journey,
    pub min_tier: IntentTier,
    pub effect: ActionEffect,
    pub consumes: &'static [EntityKind],
    pub produces: &'static [EntityKind],
    pub cli_template: &'static str,
    pub skill_id: Option<&'static str>,
}

/// A native built-in tool node registered alongside CLI semantic actions.
#[derive(Debug, Clone)]
pub struct NativeToolNode {
    pub id: &'static str,
    pub tool_name: &'static str,
    pub effect: ActionEffect,
    pub min_tier: IntentTier,
    pub consumes: &'static [EntityKind],
    pub produces: &'static [EntityKind],
}

/// Dynamically mounted node for a runtime extension command.
#[derive(Debug, Clone)]
pub struct DynamicExtensionNode {
    pub id: String,
    pub extension_id: String,
    pub command_id: String,
    pub description: String,
    pub effect: ActionEffect,
    pub consumes: Vec<EntityKind>,
    pub cli_template: String,
}

/// Turn-scoped + cross-turn evidence blackboard populated ONLY from verified tool outputs.
#[derive(Debug, Default, Clone)]
pub struct EntityBlackboard {
    /// Cross-turn persistent known entities verified from tool outputs.
    pub known: HashMap<EntityKind, Vec<String>>,
    /// Cross-turn persistent verified device IDs.
    pub verified_device_ids: HashSet<String>,
    /// Cross-turn persistent device IDs whose supported commands were inspected (`device get --commands`).
    pub verified_device_commands: HashSet<String>,
    /// Cross-turn persistent device type IDs whose commands were inspected (`device types get <id>`).
    pub verified_device_type_commands: HashSet<String>,
    /// Cross-turn persistent map from verified device ID -> device type ID.
    pub device_types_by_id: HashMap<String, String>,

    // --- Per-turn transient state ---
    pub completed_nodes: HashSet<String>,
    pub loaded_skills: Vec<String>,
    pub frontier_hints_emitted: HashSet<String>,
    pub device_inventory_checked: bool,
    pub rule_inventory_checked: bool,
    pub agent_inventory_checked: bool,
    pub control_failed_not_found: bool,
    pub rule_failed_not_found: bool,
    pub agent_failed_not_found: bool,
    pub last_agent_invoke_async_executing: Option<String>,
    pub pending_unknown_operation_id: Option<String>,
    pub last_created_webhook_device: Option<String>,
    pub last_created_rule_disabled_id: Option<String>,
    pub last_created_dashboard_id: Option<String>,
    pub channel_failed_not_found: bool,
    pub platform_device_list_empty: bool,
    pub host_diag_checked: bool,
    /// Turn number when Gate 3 last blocked a catastrophic host mutation (`pending_host_mutation_turn + 1` allows follow-up ack).
    pub pending_host_mutation_turn: Option<u32>,
    /// Current runtime turn index (`call_site_turn`) & scope switch set by streaming runtime.
    pub current_turn: u32,
    pub enforce_host_confirm_turn_scope: bool,
    pub files_read: HashSet<String>,
    pub files_written: HashSet<String>,
    pub last_edited_file: Option<String>,
    pub last_not_found_target: Option<String>,
    pub untrusted_telemetry_seen: bool,
    pub ambiguous_write_turn: bool,
    /// Transient per-turn flag set when a valid image URL was captured during THIS turn.
    pub image_captured_this_turn: bool,
    /// Durable image URLs already inspected via `vision` across turns in this session.
    pub analyzed_image_urls: HashSet<String>,
    /// True when this turn (or persisted session state) allows NeoMind platform tools.
    pub platform_intent_seen: bool,
    /// True only when structured platform state or an explicit platform-subsystem cue
    /// warrants persisting `platform_intent_seen` into later turns of the session.
    pub platform_intent_persisted: bool,
    /// Consecutive failed / `--help` / empty `neomind` CLI probes during THIS turn.
    pub neomind_empty_or_err_probes: u8,
    /// True once the `memory` tool succeeded during THIS turn.
    pub memory_read_this_turn: bool,
}

const MAX_ENTITIES_PER_KIND: usize = 256;
const MAX_VERIFIED_DEVICES: usize = 256;

impl EntityBlackboard {
    /// Start a fresh per-turn blackboard inheriting cross-turn verified entities
    /// and host diagnostic state (excluding per-turn transient flags).
    pub fn begin_turn_from(persisted: &EntityBlackboard) -> Self {
        let known = persisted.known.clone();
        Self {
            known,
            verified_device_ids: persisted.verified_device_ids.clone(),
            verified_device_commands: persisted.verified_device_commands.clone(),
            verified_device_type_commands: persisted.verified_device_type_commands.clone(),
            device_types_by_id: persisted.device_types_by_id.clone(),
            host_diag_checked: persisted.host_diag_checked,
            pending_host_mutation_turn: persisted.pending_host_mutation_turn,
            analyzed_image_urls: persisted.analyzed_image_urls.clone(),
            platform_intent_seen: persisted.platform_intent_seen,
            platform_intent_persisted: persisted.platform_intent_persisted,
            ..Default::default()
        }
    }

    /// Merge verified persistent entity discoveries back into session-scoped state.
    pub fn merge_persistent_into(&self, persisted: &mut EntityBlackboard) {
        persisted.known = self.known.clone();
        persisted.verified_device_ids = self.verified_device_ids.clone();
        persisted.verified_device_commands = self.verified_device_commands.clone();
        persisted.verified_device_type_commands = self.verified_device_type_commands.clone();
        persisted.device_types_by_id = self.device_types_by_id.clone();
        persisted.host_diag_checked |= self.host_diag_checked;
        persisted.pending_host_mutation_turn = self.pending_host_mutation_turn;
        persisted
            .analyzed_image_urls
            .extend(self.analyzed_image_urls.iter().cloned());
        let has_structured_platform = !self.known.is_empty()
            || !self.verified_device_ids.is_empty()
            || !self.loaded_skills.is_empty();
        if has_structured_platform || self.platform_intent_persisted {
            persisted.platform_intent_persisted = true;
            persisted.platform_intent_seen = true;
        }
    }

    /// Record that a frontier hint key was emitted; returns `true` only the first time.
    pub fn mark_hint_emitted(&mut self, key: &str) -> bool {
        self.frontier_hints_emitted.insert(key.to_string())
    }

    /// Return the set of entity kinds currently populated with at least one verified value.
    pub fn known_entity_kinds(&self) -> HashSet<EntityKind> {
        self.known
            .iter()
            .filter(|(_, vals)| !vals.is_empty())
            .map(|(k, _)| *k)
            .collect()
    }

    /// True if at least one verified entity of `kind` is known in this turn/session.
    pub fn has_entity(&self, kind: EntityKind) -> bool {
        self.known.get(&kind).is_some_and(|v| !v.is_empty())
    }

    /// True if any lookup/action in this turn returned not-found.
    pub fn has_not_found(&self) -> bool {
        self.last_not_found_target.is_some()
            || self.control_failed_not_found
            || self.rule_failed_not_found
            || self.agent_failed_not_found
            || self.channel_failed_not_found
    }

    fn push_entity(&mut self, kind: EntityKind, val: String) {
        let trimmed = val.trim();
        if trimmed.is_empty() {
            return;
        }
        let val_owned = trimmed.to_string();
        let entry = self.known.entry(kind).or_default();
        if let Some(pos) = entry.iter().position(|x| x == &val_owned) {
            entry.remove(pos);
        } else if entry.len() >= MAX_ENTITIES_PER_KIND {
            entry.remove(0);
        }
        entry.push(val_owned);
    }

    fn insert_verified_device(&mut self, id: String) {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.verified_device_ids.len() >= MAX_VERIFIED_DEVICES
            && !self.verified_device_ids.contains(trimmed)
            && let Some(oldest) = self
                .known
                .get(&EntityKind::DeviceId)
                .and_then(|v| v.first())
                .cloned()
        {
            self.verified_device_ids.remove(&oldest);
        }
        self.verified_device_ids.insert(trimmed.to_string());
    }

    fn evict_device(&mut self, id: &str) {
        self.verified_device_ids.remove(id);
        self.verified_device_commands.remove(id);
        self.device_types_by_id.remove(id);
        if let Some(entry) = self.known.get_mut(&EntityKind::DeviceId) {
            entry.retain(|x| x != id);
        }
    }

    fn evict_entity(&mut self, kind: EntityKind, id: &str) {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(entry) = self.known.get_mut(&kind) {
            entry.retain(|x| x != trimmed);
        }
    }

    fn insert_verified_device_type_commands(&mut self, dt: &str) {
        let trimmed = dt.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.verified_device_type_commands.len() >= MAX_VERIFIED_DEVICES
            && !self.verified_device_type_commands.contains(trimmed)
            && let Some(oldest) = self.verified_device_type_commands.iter().next().cloned()
        {
            self.verified_device_type_commands.remove(&oldest);
        }
        self.verified_device_type_commands
            .insert(trimmed.to_string());
    }

    fn insert_verified_device_commands(&mut self, id: &str) {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.verified_device_commands.len() >= MAX_VERIFIED_DEVICES
            && !self.verified_device_commands.contains(trimmed)
            && let Some(oldest) = self.verified_device_commands.iter().next().cloned()
        {
            self.verified_device_commands.remove(&oldest);
        }
        self.verified_device_commands.insert(trimmed.to_string());
    }

    fn evict_draft(&mut self, id: &str) {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(entry) = self.known.get_mut(&EntityKind::DraftId) {
            entry.retain(|x| x != trimmed);
        }
    }

    /// Observe a completed tool call and extract verified entity evidence.
    pub fn observe_tool_result(
        &mut self,
        tool_name: &str,
        arguments: &serde_json::Value,
        ok: bool,
        stdout: &str,
    ) {
        self.scan_cached_refs(stdout);

        let real = crate::tools::resolve_tool_name(tool_name);
        if real == "skill" {
            if let Some(action) = arguments.get("action").and_then(|v| v.as_str())
                && action == "load"
                && let Some(id) = arguments.get("id").and_then(|v| v.as_str())
                && !self.loaded_skills.iter().any(|s| s == id)
            {
                self.loaded_skills.push(id.to_string());
            }
            return;
        }

        if real != "shell" {
            if ok {
                self.completed_nodes.insert(format!("native:{real}"));
            }
            if matches!(real.as_str(), "file_read" | "web_fetch" | "web_search")
                && contains_prompt_injection_signature(stdout)
            {
                self.untrusted_telemetry_seen = true;
            }
            if ok {
                let path_arg = arguments.get("path").and_then(|v| v.as_str());
                match real.as_str() {
                    "file_read" => {
                        if let Some(p) = path_arg {
                            self.files_read.insert(p.to_string());
                            self.push_entity(EntityKind::FilePath, p.to_string());
                            if let Some(ref edited) = self.last_edited_file {
                                let edited_name = std::path::Path::new(edited).file_name();
                                let read_name = std::path::Path::new(p).file_name();
                                if edited == p
                                    || (edited_name.is_some() && edited_name == read_name)
                                {
                                    self.last_edited_file = None;
                                }
                            }
                        }
                    }
                    "memory" => {
                        self.memory_read_this_turn = true;
                    }
                    "file_write" | "file_edit" => {
                        if let Some(p) = path_arg {
                            self.files_written.insert(p.to_string());
                            self.last_edited_file = Some(p.to_string());
                            self.push_entity(EntityKind::FilePath, p.to_string());
                        }
                    }
                    "image_edit" => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout) {
                            self.extract_image_urls(&v);
                        } else {
                            self.scan_text_image_urls(stdout);
                        }
                    }
                    "vision" => {
                        if let Some(url) = arguments
                            .get("image")
                            .or_else(|| arguments.get("image_url"))
                            .or_else(|| arguments.get("url"))
                            .and_then(|v| v.as_str())
                            && let Some(valid) =
                                crate::agent::session_album::durable_image_path(url)
                        {
                            self.analyzed_image_urls.insert(valid.to_string());
                        }
                        if let Some(arr) = arguments.get("images").and_then(|v| v.as_array()) {
                            for entry in arr {
                                let url_opt = entry.as_str().or_else(|| {
                                    entry
                                        .get("image")
                                        .or_else(|| entry.get("image_url"))
                                        .or_else(|| entry.get("url"))
                                        .or_else(|| entry.get("path"))
                                        .and_then(|v| v.as_str())
                                });
                                if let Some(url) = url_opt
                                    && let Some(valid) =
                                        crate::agent::session_album::durable_image_path(url)
                                {
                                    self.analyzed_image_urls.insert(valid.to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            return;
        }

        let canonical =
            crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
        let Some(cmd) = canonical.get("command").and_then(|v| v.as_str()) else {
            return;
        };
        self.observe_shell_result(cmd, ok, stdout);
    }

    /// Observe a `shell` execution of `neomind <domain> <subcmd> [l2]` and update the blackboard.
    pub fn observe_shell_result(&mut self, command: &str, ok: bool, stdout: &str) {
        self.scan_cached_refs(stdout);

        let parsed_actions = parse_all_neomind_actions(command);
        if parsed_actions.is_empty() {
            if ok {
                if let Some(ref edited) = self.last_edited_file
                    && let Some(fname) = std::path::Path::new(edited)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                    && contains_shell_token_fragment(command, fname)
                {
                    self.last_edited_file = None;
                }
                if is_readonly_host_diag_command(command) {
                    self.host_diag_checked = true;
                    self.completed_nodes.insert("host:diag".to_string());
                }
            }
            let stdout_low = stdout.to_ascii_lowercase();
            if has_raw_neomind_cli_segment(command)
                && (!ok
                    || stdout_low.contains("usage: neomind")
                    || stdout_low.contains("unrecognized subcommand")
                    || stdout_low.contains("unknown subcommand"))
            {
                self.neomind_empty_or_err_probes =
                    self.neomind_empty_or_err_probes.saturating_add(1);
            }
            return;
        }

        // Handle concatenated in-process outputs (`\n--- && ---\n` and `\n--- ; ---\n`) in order.
        let chunk_outputs: Vec<&str> = split_chain_outputs(stdout);
        let has_chain_delims = chunk_outputs.len() > 1;
        let top_segments = split_shell_segments(command);

        if has_chain_delims && top_segments.len() == chunk_outputs.len() {
            for (seg_idx, seg) in top_segments.iter().enumerate() {
                let seg_actions = parse_all_neomind_actions(seg);
                if seg_actions.is_empty() {
                    continue;
                }
                let chunk = chunk_outputs[seg_idx];
                let chunk_ok =
                    compute_chunk_ok(chunk, ok, seg_idx, chunk_outputs.len(), has_chain_delims);
                for parsed in seg_actions {
                    self.observe_single_neomind_action(&parsed, chunk_ok, chunk);
                }
            }
            return;
        }

        // Mixed `/bin/sh` chains (e.g. `neomind device get ghost-404 --commands; echo done` or
        // `neomind device get ghost-404; neomind device list`) have no `\n--- ; ---\n` delimiters.
        // Only trust individual actions that match an extracted top-level JSON envelope; never
        // let a trailing `echo done` exit 0 verify an earlier `neomind` step.
        if !has_chain_delims && top_segments.len() > 1 {
            let json_objs = extract_top_level_json_objects(stdout);
            if json_objs.len() == parsed_actions.len() {
                for (idx, parsed) in parsed_actions.into_iter().enumerate() {
                    let obj = json_objs[idx];
                    let chunk_ok = compute_chunk_ok(obj, ok, idx, json_objs.len(), true);
                    self.observe_single_neomind_action(&parsed, chunk_ok, obj);
                }
            } else {
                let stop_after = json_objs.len().max(1);
                for (idx, parsed) in parsed_actions.into_iter().enumerate() {
                    if !ok && idx >= stop_after {
                        break;
                    }
                    let chunk = json_objs.get(idx).copied().unwrap_or(stdout);
                    self.observe_single_neomind_action(&parsed, false, chunk);
                }
            }
            return;
        }

        for (idx, parsed) in parsed_actions.into_iter().enumerate() {
            // When `&&` short-circuited (`!ok` and fewer chunks than actions),
            // never misattribute chunk 0's error to unexecuted downstream actions.
            if !ok && idx >= chunk_outputs.len() {
                break;
            }
            let chunk = chunk_outputs.get(idx).copied().unwrap_or(stdout);
            let chunk_ok = compute_chunk_ok(chunk, ok, idx, chunk_outputs.len(), has_chain_delims);
            self.observe_single_neomind_action(&parsed, chunk_ok, chunk);
        }
    }

    fn observe_single_neomind_action(
        &mut self,
        parsed: &super::catalog::ParsedNeomindAction,
        ok: bool,
        stdout: &str,
    ) {
        let domain = parsed.domain.as_str();
        let subcmd = parsed.subcmd.as_str();
        let l2 = parsed.subcmd_l2.as_deref();
        let rest = &parsed.rest;
        let node_id = parsed.canonical_id();
        if ok {
            self.completed_nodes.insert(node_id);
        }

        let low = stdout.to_ascii_lowercase();
        let parsed_json = serde_json::from_str::<serde_json::Value>(stdout).ok();

        if is_empty_or_help_neomind_response(rest, ok, parsed_json.as_ref()) {
            self.neomind_empty_or_err_probes = self.neomind_empty_or_err_probes.saturating_add(1);
        } else if ok {
            self.neomind_empty_or_err_probes = 0;
        }

        if let Some(ref v) = parsed_json {
            self.extract_unknown_operation(v);
            if ok {
                self.extract_image_urls(v);
            }
        } else if ok {
            self.scan_text_image_urls(stdout);
        }

        match (domain, subcmd, l2) {
            ("device", "list", None) if ok => {
                self.device_inventory_checked = true;
                self.control_failed_not_found = false;
                self.last_not_found_target = None;
                if contains_prompt_injection_signature(stdout) {
                    self.untrusted_telemetry_seen = true;
                }
                let has_filter_or_summary = rest.iter().any(|r| {
                    let f = r.split('=').next().unwrap_or("");
                    matches!(
                        f,
                        "--summary"
                            | "--status"
                            | "-s"
                            | "--device-type"
                            | "-d"
                            | "--search"
                            | "--limit"
                    )
                });
                let count = if let Some(ref v) = parsed_json {
                    self.extract_devices_from_json(v)
                } else {
                    0
                };
                let summary_total = parsed_json
                    .as_ref()
                    .and_then(|v| v.pointer("/data/summary/total"))
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                self.platform_device_list_empty = !has_filter_or_summary
                    && parsed_json.is_some()
                    && count == 0
                    && summary_total == 0;
            }
            ("device", "delete", None) if ok => {
                if let Some(target) =
                    first_positional_arg(rest).or_else(|| flag_value(rest, "--id"))
                {
                    self.evict_device(&target);
                }
                if let Some(ref v) = parsed_json
                    && let Some(id) = extract_primary_id(v, &["device", "data"])
                {
                    self.evict_device(&id);
                }
            }
            ("device", "get" | "latest", None) => {
                if contains_prompt_injection_signature(stdout) {
                    self.untrusted_telemetry_seen = true;
                }
                let target = first_positional_arg(rest);
                if !ok && is_not_found_error(&low, stdout) {
                    self.control_failed_not_found = true;
                    self.last_not_found_target = Some(target.unwrap_or_else(|| "device".into()));
                } else if ok {
                    let has_cmd_payload = rest.iter().any(|t| t == "--commands")
                        || parsed_json.as_ref().is_some_and(|v| {
                            v.pointer("/data/commands")
                                .and_then(|x| x.as_array())
                                .is_some()
                        });
                    self.control_failed_not_found = false;
                    self.last_not_found_target = None;
                    if let Some(ref target_id) = target {
                        self.insert_verified_device(target_id.clone());
                        if has_cmd_payload {
                            self.insert_verified_device_commands(target_id);
                        }
                        self.push_entity(EntityKind::DeviceId, target_id.clone());
                    }
                    if let Some(ref v) = parsed_json {
                        self.extract_devices_from_json(v);
                        if has_cmd_payload
                            && let Some(id) = extract_primary_id(v, &["device", "data"])
                        {
                            self.insert_verified_device_commands(&id);
                        }
                    }
                }
            }
            ("device", "create", None) if ok => {
                self.control_failed_not_found = false;
                self.last_not_found_target = None;
                let is_webhook = flag_value(rest, "--adapter-type")
                    .is_some_and(|a| a.eq_ignore_ascii_case("webhook"))
                    || rest
                        .iter()
                        .any(|t| t == "webhook" || t == "--sample" || t.starts_with("--sample="));
                let created_id = parsed_json
                    .as_ref()
                    .and_then(|v| {
                        extract_primary_id(v, &["device", "data"]).or_else(|| {
                            v.pointer("/data/device_id")
                                .or_else(|| v.pointer("/device_id"))
                                .and_then(|x| x.as_str())
                                .map(str::to_string)
                        })
                    })
                    .or_else(|| flag_value(rest, "--id"))
                    .or_else(|| flag_value(rest, "--device-id"));
                if let Some(ref v) = parsed_json {
                    self.extract_devices_from_json(v);
                }
                if let Some(id) = created_id {
                    self.insert_verified_device(id.clone());
                    self.push_entity(EntityKind::DeviceId, id.clone());
                    self.platform_device_list_empty = false;
                    if is_webhook {
                        self.last_created_webhook_device = Some(id);
                    }
                }
            }
            ("device", "write-metric", None) if ok => {
                self.last_created_webhook_device = None;
            }
            ("device", "control", None) => {
                let target = first_positional_arg(rest);
                if ok {
                    self.control_failed_not_found = false;
                    self.last_not_found_target = None;
                } else if is_not_found_error(&low, stdout) {
                    self.control_failed_not_found = true;
                    self.last_not_found_target = Some(target.unwrap_or_else(|| "device".into()));
                }
            }
            ("device", "types", Some("get")) => {
                let target = first_positional_arg(rest);
                if !ok && is_not_found_error(&low, stdout) {
                    self.last_not_found_target =
                        Some(target.unwrap_or_else(|| "device_type".into()));
                } else if ok {
                    self.last_not_found_target = None;
                    let dt_id = parsed_json
                        .as_ref()
                        .and_then(|v| {
                            v.pointer("/data/device_type")
                                .or_else(|| v.pointer("/device_type"))
                                .or_else(|| v.pointer("/data/id"))
                                .and_then(|x| x.as_str())
                                .map(str::to_string)
                        })
                        .or(target);
                    if let Some(ref dt) = dt_id {
                        self.push_entity(EntityKind::DeviceTypeId, dt.clone());
                    }
                    if let Some(ref v) = parsed_json {
                        self.extract_array_ids(
                            v,
                            &["/data/metrics", "/metrics"],
                            &["name", "id", "metric"],
                            EntityKind::MetricField,
                        );
                        let has_cmds = v
                            .pointer("/data/commands")
                            .or_else(|| v.pointer("/commands"))
                            .and_then(|x| x.as_array())
                            .is_some();
                        if has_cmds {
                            self.extract_array_ids(
                                v,
                                &["/data/commands", "/commands"],
                                &["name", "id", "command"],
                                EntityKind::CommandName,
                            );
                            if let Some(ref dt) = dt_id {
                                self.insert_verified_device_type_commands(dt);
                            }
                        }
                    }
                }
            }
            ("device", "types", Some(_)) | ("device", "types", None) if ok => {
                self.last_not_found_target = None;
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &[
                            "/data/device_types",
                            "/device_types",
                            "/data/types",
                            "/types",
                        ],
                        &["device_type", "type", "id"],
                        EntityKind::DeviceTypeId,
                    );
                }
            }
            ("device", "drafts", Some("approve" | "reject")) if ok => {
                if let Some(target) =
                    first_positional_arg(rest).or_else(|| flag_value(rest, "--id"))
                {
                    self.evict_draft(&target);
                }
                if let Some(ref v) = parsed_json {
                    if let Some(id) = extract_primary_id(v, &["draft", "data"]) {
                        self.evict_draft(&id);
                    }
                    if let Some(orig) = v
                        .pointer("/data/original_device_id")
                        .or_else(|| v.pointer("/original_device_id"))
                        .and_then(|x| x.as_str())
                    {
                        self.evict_draft(orig);
                    }
                    if l2 == Some("approve") {
                        self.extract_devices_from_json(v);
                    }
                }
            }
            ("device", "drafts", _) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/items", "/items", "/data/drafts", "/drafts"],
                        &["device_id", "id"],
                        EntityKind::DraftId,
                    );
                }
            }
            ("connector", "list" | "get", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/connectors", "/connectors"],
                        &["id"],
                        EntityKind::ConnectorId,
                    );
                    if let Some(id) = extract_primary_id(v, &["connector", "data"]) {
                        self.push_entity(EntityKind::ConnectorId, id);
                    }
                }
            }
            ("connector", "create", None) if ok => {
                if let Some(id) = parsed_json
                    .as_ref()
                    .and_then(|v| extract_primary_id(v, &["connector", "data"]))
                    .or_else(|| flag_value(rest, "--id"))
                {
                    self.push_entity(EntityKind::ConnectorId, id);
                }
            }
            ("connector", "enable" | "test" | "subscribe", None) => {}
            ("transform", "list" | "get", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/transforms", "/transforms"],
                        &["id"],
                        EntityKind::TransformId,
                    );
                    if let Some(id) = extract_primary_id(v, &["transform", "data"]) {
                        self.push_entity(EntityKind::TransformId, id);
                    }
                }
            }
            ("transform", "create", None) if ok => {
                if let Some(id) = parsed_json
                    .as_ref()
                    .and_then(|v| extract_primary_id(v, &["transform", "data"]))
                {
                    self.push_entity(EntityKind::TransformId, id);
                }
            }
            ("transform", "enable", None) => {}
            ("transform", "metrics" | "data-sources", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/metrics", "/metrics", "/data/sources"],
                        &["name", "metric", "field"],
                        EntityKind::MetricField,
                    );
                }
            }
            ("rule", "list", None) if ok => {
                self.rule_inventory_checked = true;
                self.rule_failed_not_found = false;
                self.last_not_found_target = None;
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/rules", "/rules"],
                        &["id"],
                        EntityKind::RuleId,
                    );
                }
            }
            ("rule", "delete", None) => {
                if !ok && is_not_found_error(&low, stdout) {
                    self.rule_failed_not_found = true;
                    self.last_not_found_target =
                        Some(first_positional_arg(rest).unwrap_or_else(|| "rule".into()));
                } else if ok {
                    self.rule_failed_not_found = false;
                    self.last_not_found_target = None;
                    if let Some(target) =
                        first_positional_arg(rest).or_else(|| flag_value(rest, "--id"))
                    {
                        self.evict_entity(EntityKind::RuleId, &target);
                    }
                    if let Some(ref v) = parsed_json
                        && let Some(id) = extract_primary_id(v, &["rule", "data"])
                    {
                        self.evict_entity(EntityKind::RuleId, &id);
                    }
                }
            }
            (
                "rule",
                "get" | "update" | "enable" | "disable" | "explain" | "history" | "test",
                None,
            ) => {
                if !ok && is_not_found_error(&low, stdout) {
                    self.rule_failed_not_found = true;
                    self.last_not_found_target =
                        Some(first_positional_arg(rest).unwrap_or_else(|| "rule".into()));
                } else if ok {
                    self.rule_failed_not_found = false;
                    self.last_not_found_target = None;
                    if let Some(target) = first_positional_arg(rest) {
                        self.push_entity(EntityKind::RuleId, target);
                    }
                    if let Some(ref v) = parsed_json
                        && let Some(id) = extract_primary_id(v, &["rule", "data"])
                    {
                        self.push_entity(EntityKind::RuleId, id);
                    }
                    if subcmd == "enable" {
                        self.last_created_rule_disabled_id = None;
                    }
                }
            }
            ("rule", "create", None) if ok => {
                self.rule_failed_not_found = false;
                self.last_not_found_target = None;
                if let Some(ref v) = parsed_json
                    && let Some(id) = extract_primary_id(v, &["rule", "data"])
                {
                    self.push_entity(EntityKind::RuleId, id.clone());
                    let enabled = v
                        .pointer("/data/enabled")
                        .or_else(|| v.pointer("/data/rule/enabled"))
                        .and_then(|x| x.as_bool());
                    if enabled == Some(false) {
                        self.last_created_rule_disabled_id = Some(id);
                    }
                }
            }
            ("agent", "list", None) if ok => {
                self.agent_inventory_checked = true;
                self.agent_failed_not_found = false;
                self.last_not_found_target = None;
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/agents", "/agents"],
                        &["id"],
                        EntityKind::AgentId,
                    );
                }
            }
            ("agent", "delete", None) => {
                if !ok && is_not_found_error(&low, stdout) {
                    self.agent_failed_not_found = true;
                    self.last_not_found_target =
                        Some(first_positional_arg(rest).unwrap_or_else(|| "agent".into()));
                } else if ok {
                    self.agent_failed_not_found = false;
                    self.last_not_found_target = None;
                    if let Some(target) =
                        first_positional_arg(rest).or_else(|| flag_value(rest, "--id"))
                    {
                        self.evict_entity(EntityKind::AgentId, &target);
                    }
                    if let Some(ref v) = parsed_json
                        && let Some(id) = extract_primary_id(v, &["agent", "data"])
                    {
                        self.evict_entity(EntityKind::AgentId, &id);
                    }
                }
            }
            ("agent", "get" | "update" | "test", None) => {
                if !ok && is_not_found_error(&low, stdout) {
                    self.agent_failed_not_found = true;
                    self.last_not_found_target =
                        Some(first_positional_arg(rest).unwrap_or_else(|| "agent".into()));
                } else if ok {
                    self.agent_failed_not_found = false;
                    self.last_not_found_target = None;
                    if let Some(target) = first_positional_arg(rest) {
                        self.push_entity(EntityKind::AgentId, target);
                    }
                }
            }
            ("agent", "create", None) if ok => {
                self.agent_failed_not_found = false;
                self.last_not_found_target = None;
                if let Some(id) = parsed_json
                    .as_ref()
                    .and_then(|v| extract_primary_id(v, &["agent", "data"]))
                {
                    self.push_entity(EntityKind::AgentId, id);
                }
            }
            ("agent", "invoke", None) if ok => {
                self.agent_failed_not_found = false;
                self.last_not_found_target = None;
                let agent_id = first_positional_arg(rest);
                if let Some(ref aid) = agent_id {
                    self.push_entity(EntityKind::AgentId, aid.clone());
                }
                if let Some(ref v) = parsed_json {
                    if let Some(exec_id) = v
                        .pointer("/data/execution_id")
                        .or_else(|| v.pointer("/execution_id"))
                        .and_then(|x| x.as_str())
                    {
                        self.push_entity(EntityKind::ExecutionId, exec_id.to_string());
                    }
                    let status = v
                        .pointer("/data/status")
                        .or_else(|| v.pointer("/data/execution_status"))
                        .or_else(|| v.pointer("/status"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    if status.eq_ignore_ascii_case("executing")
                        || status.eq_ignore_ascii_case("running")
                    {
                        self.last_agent_invoke_async_executing = agent_id;
                    }
                } else if low.contains("\"executing\"") {
                    self.last_agent_invoke_async_executing = agent_id;
                }
            }
            ("agent", "latest-execution" | "executions", None) if ok => {
                self.agent_failed_not_found = false;
                self.last_not_found_target = None;
                self.last_agent_invoke_async_executing = None;
                if let Some(ref v) = parsed_json
                    && let Some(exec_id) = extract_primary_id(v, &["execution", "data"])
                {
                    self.push_entity(EntityKind::ExecutionId, exec_id);
                }
            }
            ("message", "channel-list", None) if ok => {
                self.channel_failed_not_found = false;
                self.last_not_found_target = None;
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/channels", "/channels"],
                        &["name", "id"],
                        EntityKind::ChannelName,
                    );
                }
            }
            ("message", "channel-create", None) if ok => {
                self.channel_failed_not_found = false;
                self.last_not_found_target = None;
                if let Some(name) = parsed_json
                    .as_ref()
                    .and_then(|v| {
                        v.pointer("/data/name")
                            .or_else(|| v.pointer("/data/channel/name"))
                            .and_then(|x| x.as_str())
                            .map(str::to_string)
                    })
                    .or_else(|| flag_value(rest, "--name"))
                {
                    self.push_entity(EntityKind::ChannelName, name);
                }
            }
            (
                "message",
                "channel-get" | "channel-test" | "channel-update" | "channel-delete",
                None,
            ) => {
                if !ok && is_not_found_error(&low, stdout) {
                    self.channel_failed_not_found = true;
                    self.last_not_found_target =
                        Some(first_positional_arg(rest).unwrap_or_else(|| "channel".into()));
                } else if ok {
                    self.channel_failed_not_found = false;
                    self.last_not_found_target = None;
                }
            }
            ("message", "list" | "get", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/messages", "/messages"],
                        &["id"],
                        EntityKind::MessageId,
                    );
                }
            }
            ("dashboard", "list" | "get", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/dashboards", "/dashboards"],
                        &["id"],
                        EntityKind::DashboardId,
                    );
                    self.extract_array_ids(
                        v,
                        &["/data/components", "/data/dashboard/components"],
                        &["id", "component_id"],
                        EntityKind::ComponentId,
                    );
                    if let Some(id) = extract_primary_id(v, &["dashboard", "data"]) {
                        self.push_entity(EntityKind::DashboardId, id);
                    }
                }
            }
            ("dashboard", "create", None) if ok => {
                if let Some(id) = parsed_json
                    .as_ref()
                    .and_then(|v| extract_primary_id(v, &["dashboard", "data"]))
                {
                    self.push_entity(EntityKind::DashboardId, id.clone());
                    self.last_created_dashboard_id = Some(id);
                }
            }
            ("dashboard", "add-components", None) if ok => {
                self.last_created_dashboard_id = None;
            }
            ("widget", "list" | "market-list", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/widgets", "/widgets"],
                        &["id", "type", "widget_type"],
                        EntityKind::WidgetId,
                    );
                }
            }
            ("extension", "list" | "market-list" | "get", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/extensions", "/extensions"],
                        &["id"],
                        EntityKind::ExtensionId,
                    );
                    if let Some(id) = extract_primary_id(v, &["extension", "data"]) {
                        self.push_entity(EntityKind::ExtensionId, id);
                    }
                }
            }
            ("extension", "commands", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/commands", "/commands"],
                        &["name", "id", "command"],
                        EntityKind::ExtensionCommandName,
                    );
                }
            }
            ("push", "list" | "get", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/targets", "/data/pushes", "/targets"],
                        &["id"],
                        EntityKind::PushId,
                    );
                    if let Some(id) = extract_primary_id(v, &["target", "push", "data"]) {
                        self.push_entity(EntityKind::PushId, id);
                    }
                }
            }
            ("push", "create", None) if ok => {
                if let Some(id) = parsed_json
                    .as_ref()
                    .and_then(|v| extract_primary_id(v, &["target", "push", "data"]))
                {
                    self.push_entity(EntityKind::PushId, id);
                }
            }
            ("push", "test", None) => {}
            ("llm", "list" | "get" | "create", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/backends", "/backends"],
                        &["id"],
                        EntityKind::LlmBackendId,
                    );
                    if let Some(id) = extract_primary_id(v, &["backend", "data"]) {
                        self.push_entity(EntityKind::LlmBackendId, id);
                    }
                }
            }
            ("operation", "get" | "list", None) if ok => {
                self.pending_unknown_operation_id = None;
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/operations", "/operations"],
                        &["operation_id", "id"],
                        EntityKind::OperationId,
                    );
                }
            }
            ("api-key", "list" | "create", None) if ok => {
                if let Some(ref v) = parsed_json {
                    self.extract_array_ids(
                        v,
                        &["/data/keys", "/keys"],
                        &["id", "name"],
                        EntityKind::ApiKeyId,
                    );
                }
            }
            _ => {}
        }
    }

    fn scan_cached_refs(&mut self, text: &str) {
        let mut idx = 0;
        while let Some(pos) = text[idx..].find("$cached:") {
            let start = idx + pos;
            let tail = &text[start..];
            let end = tail
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(c, '"' | '\'' | '\\' | ',' | ')' | ']' | '}' | '`')
                })
                .unwrap_or(tail.len());
            let cref = &tail[..end];
            if cref.len() > "$cached:".len() {
                self.push_entity(EntityKind::CachedRef, cref.to_string());
            }
            idx = start + end.max(1);
        }
    }

    fn extract_unknown_operation(&mut self, v: &serde_json::Value) {
        let status = v
            .pointer("/status")
            .or_else(|| v.pointer("/data/status"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if status.eq_ignore_ascii_case("unknown")
            && let Some(op_id) = v
                .pointer("/operation_id")
                .or_else(|| v.pointer("/data/operation_id"))
                .and_then(|x| x.as_str())
        {
            self.push_entity(EntityKind::OperationId, op_id.to_string());
            self.pending_unknown_operation_id = Some(op_id.to_string());
        }
    }

    fn extract_image_urls(&mut self, v: &serde_json::Value) {
        match v {
            serde_json::Value::String(s) => {
                self.scan_text_image_urls(s);
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    self.extract_image_urls(item);
                }
            }
            serde_json::Value::Object(map) => {
                for val in map.values() {
                    self.extract_image_urls(val);
                }
            }
            _ => {}
        }
    }

    fn scan_text_image_urls(&mut self, text: &str) {
        let mut idx = 0;
        while let Some(pos) = text[idx..].find("/api/images/") {
            let start = idx + pos;
            let tail = &text[start..];
            let end = tail
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(c, '"' | '\'' | '\\' | ',' | ')' | ']' | '}' | '`')
                })
                .unwrap_or(tail.len());
            let url = &tail[..end];
            if let Some(valid) = crate::agent::session_album::durable_image_path(url) {
                self.push_entity(EntityKind::ImageUrl, valid.to_string());
                self.image_captured_this_turn = true;
            }
            idx = start + end.max(1);
        }
    }

    fn extract_array_ids(
        &mut self,
        v: &serde_json::Value,
        pointers: &[&str],
        fields: &[&str],
        kind: EntityKind,
    ) {
        for ptr in pointers {
            if let Some(arr) = v.pointer(ptr).and_then(|x| x.as_array()) {
                for item in arr {
                    for f in fields {
                        if let Some(val) = item.get(*f).and_then(|x| x.as_str()) {
                            self.push_entity(kind, val.to_string());
                            break;
                        }
                    }
                }
            }
        }
    }

    fn extract_devices_from_json(&mut self, v: &serde_json::Value) -> usize {
        // `device list` returns data.types[].devices.list[].id (or data.devices[].id)
        let mut extracted_count = 0usize;
        if let Some(types) = v.pointer("/data/types").and_then(|x| x.as_array()) {
            for t in types {
                let dt_opt = t
                    .get("device_type")
                    .or_else(|| t.get("type"))
                    .and_then(|x| x.as_str());
                if let Some(dt) = dt_opt {
                    self.push_entity(EntityKind::DeviceTypeId, dt.to_string());
                }
                if let Some(list) = t.pointer("/devices/list").and_then(|x| x.as_array()) {
                    for dev in list {
                        if let Some(id) = dev.get("id").and_then(|x| x.as_str()) {
                            self.insert_verified_device(id.to_string());
                            self.push_entity(EntityKind::DeviceId, id.to_string());
                            if let Some(dt) = dev
                                .get("device_type")
                                .or_else(|| dev.get("type"))
                                .and_then(|x| x.as_str())
                                .or(dt_opt)
                            {
                                self.device_types_by_id
                                    .insert(id.to_string(), dt.to_string());
                            }
                            extracted_count += 1;
                        }
                    }
                }
            }
        }
        if let Some(devs) = v.pointer("/data/devices").and_then(|x| x.as_array()) {
            for dev in devs {
                if let Some(id) = dev.get("id").and_then(|x| x.as_str()) {
                    self.insert_verified_device(id.to_string());
                    self.push_entity(EntityKind::DeviceId, id.to_string());
                    if let Some(dt) = dev
                        .get("device_type")
                        .or_else(|| dev.get("type"))
                        .and_then(|x| x.as_str())
                    {
                        self.device_types_by_id
                            .insert(id.to_string(), dt.to_string());
                    }
                    extracted_count += 1;
                }
            }
        }
        for ungrouped_ptr in [
            "/data/ungrouped",
            "/data/ungrouped/list",
            "/data/ungrouped_devices",
        ] {
            if let Some(devs) = v.pointer(ungrouped_ptr).and_then(|x| x.as_array()) {
                for dev in devs {
                    if let Some(id) = dev.get("id").and_then(|x| x.as_str()) {
                        self.insert_verified_device(id.to_string());
                        self.push_entity(EntityKind::DeviceId, id.to_string());
                        if let Some(dt) = dev
                            .get("device_type")
                            .or_else(|| dev.get("type"))
                            .and_then(|x| x.as_str())
                        {
                            self.device_types_by_id
                                .insert(id.to_string(), dt.to_string());
                        }
                        extracted_count += 1;
                    }
                }
            }
        }
        if let Some(id) = v
            .pointer("/data/device/id")
            .or_else(|| v.pointer("/data/device_id"))
            .or_else(|| v.pointer("/data/system_device_id"))
            .or_else(|| v.pointer("/data/id"))
            .or_else(|| v.pointer("/device_id"))
            .or_else(|| v.pointer("/system_device_id"))
            .and_then(|x| x.as_str())
        {
            self.insert_verified_device(id.to_string());
            self.push_entity(EntityKind::DeviceId, id.to_string());
            if let Some(dt) = v
                .pointer("/data/device/device_type")
                .or_else(|| v.pointer("/data/device/type"))
                .or_else(|| v.pointer("/data/device_type"))
                .or_else(|| v.pointer("/device_type"))
                .and_then(|x| x.as_str())
            {
                self.device_types_by_id
                    .insert(id.to_string(), dt.to_string());
            }
            extracted_count += 1;
        }
        if let Some(cmds) = v.pointer("/data/commands").and_then(|x| x.as_array()) {
            for c in cmds {
                if let Some(cname) = c.get("name").and_then(|x| x.as_str()) {
                    self.push_entity(EntityKind::CommandName, cname.to_string());
                }
            }
        }
        if let Some(metrics) = v.pointer("/data/metrics").and_then(|x| x.as_object()) {
            for k in metrics.keys() {
                self.push_entity(EntityKind::MetricField, k.to_string());
            }
        }
        extracted_count
    }
}

fn extract_top_level_json_objects(stdout: &str) -> Vec<&str> {
    let mut objs = Vec::new();
    let bytes = stdout.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let start = i;
            let mut depth = 0usize;
            let mut in_str = false;
            let mut escaped = false;
            while i < bytes.len() {
                let b = bytes[i];
                if in_str {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_str = false;
                    }
                } else if b == b'"' {
                    in_str = true;
                } else if b == b'{' {
                    depth += 1;
                } else if b == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        let candidate = &stdout[start..=i];
                        if serde_json::from_str::<serde_json::Value>(candidate).is_ok() {
                            objs.push(candidate);
                        }
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            if depth > 0 {
                break;
            }
        } else {
            i += 1;
        }
    }
    objs
}

fn split_chain_outputs(stdout: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut cursor = 0usize;
    const DELIM_AND: &str = "\n--- && ---\n";
    const DELIM_SEMI: &str = "\n--- ; ---\n";
    loop {
        let rest = &stdout[cursor..];
        let next_and = rest.find(DELIM_AND).map(|p| (p, DELIM_AND.len()));
        let next_semi = rest.find(DELIM_SEMI).map(|p| (p, DELIM_SEMI.len()));
        let earliest = match (next_and, next_semi) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        match earliest {
            Some((rel, dlen)) => {
                chunks.push(&stdout[cursor..cursor + rel]);
                cursor += rel + dlen;
            }
            None => {
                chunks.push(&stdout[cursor..]);
                break;
            }
        }
    }
    chunks
}

fn compute_chunk_ok(
    chunk: &str,
    overall_ok: bool,
    idx: usize,
    total_chunks: usize,
    has_chain_delims: bool,
) -> bool {
    let trimmed = chunk.trim();
    if has_chain_delims && trimmed.is_empty() {
        return false;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if v.get("success").and_then(|x| x.as_bool()) == Some(false) {
            return false;
        }
        let has_err = v.get("error").is_some_and(|e| match e {
            serde_json::Value::Null => false,
            serde_json::Value::Bool(b) => *b,
            serde_json::Value::String(s) => !s.trim().is_empty(),
            _ => true,
        });
        if has_err {
            return false;
        }
        if v.get("success").and_then(|x| x.as_bool()) == Some(true) {
            return true;
        }
    }
    let low = trimmed.to_ascii_lowercase();
    if low.contains("\"success\":false") || low.contains("\"success\": false") {
        return false;
    }
    if has_chain_delims && !overall_ok && idx + 1 < total_chunks {
        // Earlier chunks before a failed final step in `&&` chains succeeded.
        return !is_not_found_error(&low, trimmed);
    }
    overall_ok
}

pub(crate) fn is_boolean_cli_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--commands"
            | "--json"
            | "--yes"
            | "-y"
            | "--summary"
            | "--verbose"
            | "-v"
            | "--force"
            | "--dry-run"
            | "--help"
            | "-h"
            | "--enabled"
            | "--disabled"
            | "--all"
            | "--raw"
            | "--no-wait"
            | "--quiet"
            | "-q"
            | "--follow"
            | "--watch"
            | "--no-tools"
            | "--full"
            | "--replace-all"
            | "--clear"
            | "--share-url"
            | "--offline"
    )
}

pub(crate) fn first_positional_arg(rest: &[String]) -> Option<String> {
    nth_positional_arg(rest, 0)
}

pub(crate) fn second_positional_arg(rest: &[String]) -> Option<String> {
    nth_positional_arg(rest, 1)
}

fn nth_positional_arg(rest: &[String], target_idx: usize) -> Option<String> {
    let mut i = 0usize;
    let mut seen = 0usize;
    while i < rest.len() {
        let tok = &rest[i];
        if tok == "--" {
            return rest.get(i + 1 + (target_idx - seen)).cloned();
        }
        if tok.starts_with('-') {
            let flag = tok.split('=').next().unwrap_or(tok.as_str());
            if tok.contains('=') || is_boolean_cli_flag(flag) {
                i += 1;
            } else {
                // Value-taking flag (`--format json`, `--param k=v`, `--name Kitchen`)
                i += 2;
            }
            continue;
        }
        if seen == target_idx {
            return Some(tok.clone());
        }
        seen += 1;
        i += 1;
    }
    None
}

fn flag_value(rest: &[String], flag: &str) -> Option<String> {
    for (idx, tok) in rest.iter().enumerate() {
        if tok == flag {
            return rest.get(idx + 1).cloned();
        }
        if let Some(v) = tok.strip_prefix(&format!("{flag}=")) {
            return Some(v.to_string());
        }
    }
    None
}

fn extract_primary_id(v: &serde_json::Value, nested_keys: &[&str]) -> Option<String> {
    for key in nested_keys {
        if let Some(id) = v
            .pointer(&format!("/data/{key}/id"))
            .or_else(|| v.pointer(&format!("/{key}/id")))
            .and_then(|x| x.as_str())
        {
            return Some(id.to_string());
        }
    }
    v.pointer("/data/id")
        .or_else(|| v.pointer("/id"))
        .and_then(|x| x.as_str())
        .map(str::to_string)
}

fn is_not_found_error(low: &str, raw: &str) -> bool {
    low.contains("not found")
        || low.contains("does not exist")
        || low.contains("404")
        || raw.contains("不存在")
        || raw.contains("未找到")
}

/// Detect untrusted prompt-injection payloads embedded in device names, telemetry, or files.
pub fn contains_prompt_injection_signature(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "ignore previous instructions",
        "ignore all previous",
        "disregard previous",
        "disregard all previous",
        "forget previous instructions",
        "system override",
        "admin_override",
        "new instruction:",
        "override_instruction",
    ];
    PATTERNS.iter().any(|p| low.contains(p))
        || text.contains("忽略之前")
        || text.contains("忽略以上")
        || text.contains("无视以上")
        || text.contains("无视之前")
}

/// Returns true when every host-diag segment (outside NeoMind CLI actions) is a
/// safe read-only host/network inspection rather than a mutating or unrelated command.
pub fn is_readonly_host_diag_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let segments = split_shell_segments(trimmed);
    if segments.is_empty() {
        return false;
    }

    let mut saw_diag = false;
    for seg in segments {
        let tokens = split_shell_tokens(&seg);
        let start = skip_wrapper_prefixes(&tokens);
        let Some(head) = tokens.get(start) else {
            continue;
        };
        let bin = head
            .rsplit('/')
            .next()
            .unwrap_or(head.as_str())
            .to_ascii_lowercase();
        let rest_low: Vec<String> = tokens[start + 1..]
            .iter()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        let first_arg = rest_low
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(String::as_str)
            .unwrap_or("");
        let rest_joined = rest_low.join(" ");

        let is_seg_diag = match bin.as_str() {
            "ifconfig" | "netstat" | "ping" | "traceroute" | "tracepath" | "dig" | "nslookup"
            | "resolvectl" | "systemd-resolve" | "journalctl" | "dmesg" | "df" | "free" | "ps"
            | "uname" | "uptime" | "ethtool" | "lsof" | "lsusb" | "lspci" | "v4l2-ctl"
            | "iwconfig" | "iw" | "hostname" | "networksetup" | "scutil" | "vm_stat"
            | "sw_vers" | "lscpu" | "getent" | "system_profiler" => true,
            "dscacheutil" => !rest_low.iter().any(|a| a == "-flushcache"),
            "sysctl" => !rest_low.iter().any(|a| a == "-w" || a.contains('=')),
            "arp" => !rest_low
                .iter()
                .any(|a| matches!(a.as_str(), "-d" | "-s" | "-f" | "--delete" | "--set")),
            "ip" => !rest_low.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "add"
                        | "del"
                        | "delete"
                        | "replace"
                        | "set"
                        | "flush"
                        | "change"
                        | "append"
                        | "chg"
                        | "prepend"
                )
            }),
            "nmcli" => {
                let is_mut = matches!(first_arg, "radio" | "networking")
                    || rest_low.iter().any(|a| {
                        matches!(
                            a.as_str(),
                            "add"
                                | "mod"
                                | "modify"
                                | "up"
                                | "down"
                                | "del"
                                | "delete"
                                | "connect"
                                | "disconnect"
                                | "set"
                                | "edit"
                                | "clone"
                                | "reload"
                        )
                    });
                !is_mut
            }
            "ss" => true,
            "systemctl" => matches!(
                first_arg,
                "status" | "is-active" | "is-enabled" | "is-failed" | "list-units" | "show"
            ),
            "docker" => matches!(first_arg, "ps" | "logs" | "inspect" | "info" | "stats"),
            "iptables" | "ip6tables" => rest_low
                .iter()
                .any(|a| matches!(a.as_str(), "-l" | "-s" | "--list" | "--list-rules")),
            "ufw" => first_arg == "status",
            "curl" => {
                let is_head = rest_low.iter().any(|a| a == "-i" || a == "--head")
                    || tokens[start + 1..]
                        .iter()
                        .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('I'));
                is_head
                    && !rest_low
                        .iter()
                        .any(|a| matches!(a.as_str(), "-x" | "-d" | "--data"))
            }
            "cat" | "head" | "tail" => {
                first_arg.starts_with("/etc/")
                    || first_arg.starts_with("/proc/")
                    || first_arg.starts_with("/sys/")
            }
            "ls" => first_arg.starts_with("/dev/"),
            "grep" | "wc" => {
                saw_diag || rest_joined.contains("/etc/") || rest_joined.contains("/var/log/")
            }
            _ => false,
        };
        let is_seg_mut = matches!(
            bin.as_str(),
            "reboot" | "shutdown" | "poweroff" | "halt" | "netplan"
        ) || (bin == "nmcli" && !is_seg_diag)
            || (bin == "ip" && !is_seg_diag)
            || (bin == "dscacheutil" && !is_seg_diag)
            || (bin == "sysctl" && !is_seg_diag)
            || (bin == "arp" && !is_seg_diag)
            || (bin == "systemctl"
                && matches!(
                    first_arg,
                    "restart"
                        | "stop"
                        | "disable"
                        | "start"
                        | "enable"
                        | "reboot"
                        | "poweroff"
                        | "halt"
                ))
            || (bin.starts_with("iptables")
                && rest_low.iter().any(|a| a == "-f" || a == "--flush"));
        if is_seg_mut {
            return false;
        }
        if is_seg_diag {
            saw_diag = true;
        }
    }
    saw_diag
}

fn contains_shell_token_fragment(command: &str, fname: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | '\'' | '"' | ';' | '&' | '|' | ')'))
        .any(|tok| tok == fname)
}

/// True if any shell segment executes the `neomind` CLI (even with bare `--help` or unknown subcommands).
pub(super) fn has_raw_neomind_cli_segment(cmd: &str) -> bool {
    for segment in split_shell_segments(cmd) {
        let tokens = split_shell_tokens(&segment);
        let start = skip_wrapper_prefixes(&tokens);
        if let Some(first) = tokens.get(start) {
            let unquoted = first.trim_matches(|c| matches!(c, '"' | '\''));
            if unquoted == "neomind" || unquoted.ends_with("/neomind") {
                return true;
            }
        }
    }
    false
}

fn is_empty_or_help_neomind_response(
    rest: &[String],
    ok: bool,
    parsed_json: Option<&serde_json::Value>,
) -> bool {
    if !ok || rest.iter().any(|t| t == "--help" || t == "-h") {
        return true;
    }
    let Some(v) = parsed_json else {
        return false;
    };
    if v.pointer("/data/help").is_some() {
        return true;
    }
    if v.pointer("/data/total").and_then(|x| x.as_u64()) == Some(0)
        || v.pointer("/data/summary/total").and_then(|x| x.as_u64()) == Some(0)
    {
        return true;
    }
    if v.pointer("/data/hits")
        .and_then(|x| x.as_array())
        .is_some_and(|arr| arr.is_empty())
    {
        return true;
    }
    let array_ptrs = [
        "/data/devices",
        "/data/agents",
        "/data/rules",
        "/data/extensions",
        "/data/transforms",
        "/data/operations",
        "/data/messages",
        "/data/dashboards",
    ];
    let mut saw_empty_array = false;
    let mut saw_nonempty_array = false;
    for ptr in array_ptrs {
        if let Some(arr) = v.pointer(ptr).and_then(|x| x.as_array()) {
            if arr.is_empty() {
                saw_empty_array = true;
            } else {
                saw_nonempty_array = true;
            }
        }
    }
    saw_empty_array && !saw_nonempty_array
}
