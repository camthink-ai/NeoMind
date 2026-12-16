//! Static Semantic Action catalog aligned with `neomind-cli-ops` `Args::command()`,
//! 11 native tools, and runtime dynamic extension node mounting.

use std::collections::HashMap;
use std::sync::OnceLock;

use clap::CommandFactory;
use neomind_cli_ops::dispatch::commands::Args;

use super::types::{
    ActionEffect, ActionNode, DynamicExtensionNode, EntityKind, IntentTier, Journey, NativeToolNode,
};
use neomind_core::extension::registry::ExtensionRegistry;
use neomind_core::extension::system::CommandEffect;

macro_rules! action {
    (
        $id:expr, $domain:expr, $subcmd:expr, $journey:expr, $tier:expr, $effect:expr,
        [$($c:expr),* $(,)?], [$($p:expr),* $(,)?], $tpl:expr, $skill:expr
    ) => {
        ActionNode {
            id: $id,
            domain: $domain,
            subcmd: $subcmd,
            subcmd_l2: None,
            journey: $journey,
            min_tier: $tier,
            effect: $effect,
            consumes: &[$($c),*],
            produces: &[$($p),*],
            cli_template: $tpl,
            skill_id: $skill,
        }
    };
    (
        $id:expr, $domain:expr, $subcmd:expr, $l2:expr, $journey:expr, $tier:expr, $effect:expr,
        [$($c:expr),* $(,)?], [$($p:expr),* $(,)?], $tpl:expr, $skill:expr
    ) => {
        ActionNode {
            id: $id,
            domain: $domain,
            subcmd: $subcmd,
            subcmd_l2: Some($l2),
            journey: $journey,
            min_tier: $tier,
            effect: $effect,
            consumes: &[$($c),*],
            produces: &[$($p),*],
            cli_template: $tpl,
            skill_id: $skill,
        }
    };
}

/// All AI-facing semantic CLI actions across NeoMind's 20 CLI domains and 5 customer journeys.
pub const CORE_ACTION_NODES: &[ActionNode] = &[
    // =========================================================================
    // 1. Device domain (10 level-2 + 5 types + 7 drafts = 22)
    // =========================================================================
    action!(
        "device:list",
        "device",
        "list",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [
            EntityKind::DeviceId,
            EntityKind::DeviceTypeId,
            EntityKind::MetricField
        ],
        "neomind device list",
        None
    ),
    action!(
        "device:get",
        "device",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DeviceId],
        [
            EntityKind::MetricField,
            EntityKind::CommandName,
            EntityKind::ImageUrl
        ],
        "neomind device get <id> [--commands]",
        None
    ),
    action!(
        "device:latest",
        "device",
        "latest",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DeviceId],
        [EntityKind::MetricField, EntityKind::ImageUrl],
        "neomind device latest <id>",
        None
    ),
    action!(
        "device:history",
        "device",
        "history",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DeviceId, EntityKind::MetricField],
        [EntityKind::ImageUrl],
        "neomind device history <id> --metric <field> --time-range 24h",
        None
    ),
    action!(
        "device:create",
        "device",
        "create",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DeviceTypeId],
        [EntityKind::DeviceId],
        "neomind device create --name <name> --device-type <type> --adapter-type <mqtt|webhook>",
        Some("device-onboarding")
    ),
    action!(
        "device:update",
        "device",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DeviceId],
        [],
        "neomind device update <id> --name <name>",
        Some("device-onboarding")
    ),
    action!(
        "device:delete",
        "device",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::DeviceId, EntityKind::UserConfirm],
        [],
        "neomind device delete <id>",
        None
    ),
    action!(
        "device:control",
        "device",
        "control",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DeviceId, EntityKind::CommandName],
        [],
        "neomind device control <id> <command>",
        Some("device-onboarding")
    ),
    action!(
        "device:write-metric",
        "device",
        "write-metric",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DeviceId],
        [EntityKind::MetricField],
        "neomind device write-metric <id> --data '<json>'",
        Some("device-onboarding")
    ),
    action!(
        "device:webhook-url",
        "device",
        "webhook-url",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DeviceId],
        [],
        "neomind device webhook-url <id>",
        Some("device-onboarding")
    ),
    // Device types (nested under `device types`)
    action!(
        "device:types:list",
        "device",
        "types",
        "list",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::DeviceTypeId, EntityKind::MetricField],
        "neomind device types list",
        Some("device-onboarding")
    ),
    action!(
        "device:types:get",
        "device",
        "types",
        "get",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DeviceTypeId],
        [EntityKind::MetricField, EntityKind::CommandName],
        "neomind device types get <id>",
        Some("device-onboarding")
    ),
    action!(
        "device:types:create",
        "device",
        "types",
        "create",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [EntityKind::DeviceTypeId],
        "neomind device types create --id <id> --name <name> --metrics '<json>'",
        Some("device-onboarding")
    ),
    action!(
        "device:types:update",
        "device",
        "types",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DeviceTypeId],
        [],
        "neomind device types update <id> ...",
        Some("device-onboarding")
    ),
    action!(
        "device:types:delete",
        "device",
        "types",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::DeviceTypeId, EntityKind::UserConfirm],
        [],
        "neomind device types delete <id>",
        None
    ),
    // Device drafts (nested under `device drafts`)
    action!(
        "device:drafts:list",
        "device",
        "drafts",
        "list",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::DraftId],
        "neomind device drafts list",
        Some("device-onboarding")
    ),
    action!(
        "device:drafts:get",
        "device",
        "drafts",
        "get",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DraftId],
        [EntityKind::MetricField],
        "neomind device drafts get <id>",
        Some("device-onboarding")
    ),
    action!(
        "device:drafts:approve",
        "device",
        "drafts",
        "approve",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DraftId],
        [EntityKind::DeviceId],
        "neomind device drafts approve <id>",
        Some("device-onboarding")
    ),
    action!(
        "device:drafts:reject",
        "device",
        "drafts",
        "reject",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DraftId],
        [],
        "neomind device drafts reject <id>",
        Some("device-onboarding")
    ),
    action!(
        "device:drafts:analyze",
        "device",
        "drafts",
        "analyze",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DraftId],
        [EntityKind::DeviceTypeId],
        "neomind device drafts analyze <id>",
        Some("device-onboarding")
    ),
    action!(
        "device:drafts:suggest-types",
        "device",
        "drafts",
        "suggest-types",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DraftId],
        [EntityKind::DeviceTypeId],
        "neomind device drafts suggest-types <id>",
        Some("device-onboarding")
    ),
    action!(
        "device:drafts:config",
        "device",
        "drafts",
        "config",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [],
        "neomind device drafts config ...",
        Some("device-onboarding")
    ),
    // =========================================================================
    // 2. Connector domain (11)
    // =========================================================================
    action!(
        "connector:list",
        "connector",
        "list",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::ConnectorId],
        "neomind connector list",
        Some("connector-management")
    ),
    action!(
        "connector:get",
        "connector",
        "get",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ConnectorId],
        [],
        "neomind connector get <id>",
        Some("connector-management")
    ),
    action!(
        "connector:create",
        "connector",
        "create",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [EntityKind::ConnectorId],
        "neomind connector create --name <name> --host <host> --port <port>",
        Some("connector-management")
    ),
    action!(
        "connector:update",
        "connector",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ConnectorId],
        [],
        "neomind connector update <id> ...",
        Some("connector-management")
    ),
    action!(
        "connector:delete",
        "connector",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::ConnectorId, EntityKind::UserConfirm],
        [],
        "neomind connector delete <id>",
        Some("connector-management")
    ),
    action!(
        "connector:enable",
        "connector",
        "enable",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ConnectorId],
        [],
        "neomind connector enable <id>",
        Some("connector-management")
    ),
    action!(
        "connector:disable",
        "connector",
        "disable",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ConnectorId],
        [],
        "neomind connector disable <id>",
        Some("connector-management")
    ),
    action!(
        "connector:test",
        "connector",
        "test",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ConnectorId],
        [],
        "neomind connector test <id>",
        Some("connector-management")
    ),
    action!(
        "connector:subscriptions",
        "connector",
        "subscriptions",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ConnectorId],
        [],
        "neomind connector subscriptions <id>",
        Some("connector-management")
    ),
    action!(
        "connector:subscribe",
        "connector",
        "subscribe",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ConnectorId],
        [],
        "neomind connector subscribe <id> --topic <topic>",
        Some("connector-management")
    ),
    action!(
        "connector:unsubscribe",
        "connector",
        "unsubscribe",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ConnectorId],
        [],
        "neomind connector unsubscribe <id> --topic <topic>",
        Some("connector-management")
    ),
    // =========================================================================
    // 3. Transform domain (11)
    // =========================================================================
    action!(
        "transform:list",
        "transform",
        "list",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::TransformId],
        "neomind transform list",
        Some("transform-management")
    ),
    action!(
        "transform:get",
        "transform",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::TransformId],
        [],
        "neomind transform get <id>",
        Some("transform-management")
    ),
    action!(
        "transform:executions",
        "transform",
        "executions",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::TransformId],
        [],
        "neomind transform executions <id>",
        Some("transform-management")
    ),
    action!(
        "transform:create",
        "transform",
        "create",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::MetricField],
        [EntityKind::TransformId],
        "neomind transform create --name <name> --scope <scope> --code '<js>'",
        Some("transform-management")
    ),
    action!(
        "transform:update",
        "transform",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::TransformId],
        [],
        "neomind transform update <id> ...",
        Some("transform-management")
    ),
    action!(
        "transform:enable",
        "transform",
        "enable",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::TransformId],
        [],
        "neomind transform enable <id>",
        Some("transform-management")
    ),
    action!(
        "transform:disable",
        "transform",
        "disable",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::TransformId],
        [],
        "neomind transform disable <id>",
        Some("transform-management")
    ),
    action!(
        "transform:delete",
        "transform",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::TransformId, EntityKind::UserConfirm],
        [],
        "neomind transform delete <id>",
        Some("transform-management")
    ),
    action!(
        "transform:metrics",
        "transform",
        "metrics",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::MetricField],
        "neomind transform metrics",
        Some("transform-management")
    ),
    action!(
        "transform:test-code",
        "transform",
        "test-code",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::MetricField],
        [],
        "neomind transform test-code --code '<js>' --input '<json>'",
        Some("transform-management")
    ),
    action!(
        "transform:data-sources",
        "transform",
        "data-sources",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::DeviceId, EntityKind::MetricField],
        "neomind transform data-sources",
        Some("transform-management")
    ),
    // =========================================================================
    // 4. Rule domain (10)
    // =========================================================================
    action!(
        "rule:list",
        "rule",
        "list",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::RuleId],
        "neomind rule list",
        Some("rule-management")
    ),
    action!(
        "rule:get",
        "rule",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::RuleId],
        [],
        "neomind rule get <id>",
        Some("rule-management")
    ),
    action!(
        "rule:create",
        "rule",
        "create",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DeviceId, EntityKind::MetricField],
        [EntityKind::RuleId],
        "neomind rule create --name <name> --trigger-device <id> --metric <m> --operator <op> --threshold <v>",
        Some("rule-management")
    ),
    action!(
        "rule:update",
        "rule",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::RuleId],
        [],
        "neomind rule update <id> ...",
        Some("rule-management")
    ),
    action!(
        "rule:delete",
        "rule",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::RuleId, EntityKind::UserConfirm],
        [],
        "neomind rule delete <id>",
        Some("rule-management")
    ),
    action!(
        "rule:enable",
        "rule",
        "enable",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::RuleId],
        [],
        "neomind rule enable <id>",
        Some("rule-management")
    ),
    action!(
        "rule:disable",
        "rule",
        "disable",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::RuleId],
        [],
        "neomind rule disable <id>",
        Some("rule-management")
    ),
    action!(
        "rule:test",
        "rule",
        "test",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::RuleId],
        [],
        "neomind rule test <id>",
        Some("rule-management")
    ),
    action!(
        "rule:history",
        "rule",
        "history",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::RuleId],
        [],
        "neomind rule history <id>",
        Some("rule-management")
    ),
    action!(
        "rule:explain",
        "rule",
        "explain",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::RuleId],
        [],
        "neomind rule explain <id>",
        Some("rule-management")
    ),
    // =========================================================================
    // 5. Agent domain (15)
    // =========================================================================
    action!(
        "agent:list",
        "agent",
        "list",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::AgentId],
        "neomind agent list",
        Some("agent-management")
    ),
    action!(
        "agent:get",
        "agent",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::AgentId],
        [],
        "neomind agent get <id>",
        Some("agent-management")
    ),
    action!(
        "agent:create",
        "agent",
        "create",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::LlmBackendId],
        [EntityKind::AgentId],
        "neomind agent create --name <name> --prompt '<prompt>' ...",
        Some("agent-management")
    ),
    action!(
        "agent:update",
        "agent",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::AgentId],
        [],
        "neomind agent update <id> ...",
        Some("agent-management")
    ),
    action!(
        "agent:delete",
        "agent",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::AgentId, EntityKind::UserConfirm],
        [],
        "neomind agent delete <id>",
        Some("agent-management")
    ),
    action!(
        "agent:control",
        "agent",
        "control",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::AgentId],
        [],
        "neomind agent control <id> <pause|resume>",
        Some("agent-management")
    ),
    action!(
        "agent:invoke",
        "agent",
        "invoke",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::AgentId],
        [EntityKind::ExecutionId],
        "neomind agent invoke <id> [--input '...']",
        Some("agent-management")
    ),
    action!(
        "agent:plan-preview",
        "agent",
        "plan-preview",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind agent plan-preview --draft '<json>'",
        Some("agent-management")
    ),
    action!(
        "agent:test",
        "agent",
        "test",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::AgentId],
        [],
        "neomind agent test <id>",
        Some("agent-management")
    ),
    action!(
        "agent:memory",
        "agent",
        "memory",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::AgentId],
        [],
        "neomind agent memory <id>",
        Some("agent-management")
    ),
    action!(
        "agent:clear-memory",
        "agent",
        "clear-memory",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::AgentId],
        [],
        "neomind agent clear-memory <id>",
        Some("agent-management")
    ),
    action!(
        "agent:executions",
        "agent",
        "executions",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::AgentId],
        [EntityKind::ExecutionId],
        "neomind agent executions <id>",
        Some("agent-management")
    ),
    action!(
        "agent:latest-execution",
        "agent",
        "latest-execution",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::AgentId],
        [EntityKind::ExecutionId],
        "neomind agent latest-execution <id>",
        Some("agent-management")
    ),
    action!(
        "agent:conversation",
        "agent",
        "conversation",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::AgentId],
        [],
        "neomind agent conversation <id>",
        Some("agent-management")
    ),
    action!(
        "agent:send-message",
        "agent",
        "send-message",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::AgentId],
        [],
        "neomind agent send-message <id> '<msg>'",
        Some("agent-management")
    ),
    // =========================================================================
    // 6. Message domain (17)
    // =========================================================================
    action!(
        "message:list",
        "message",
        "list",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::MessageId],
        "neomind message list",
        Some("message-management")
    ),
    action!(
        "message:get",
        "message",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::MessageId],
        [],
        "neomind message get <id>",
        Some("message-management")
    ),
    action!(
        "message:send",
        "message",
        "send",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [EntityKind::MessageId],
        "neomind message send --title <t> --message <m>",
        Some("message-management")
    ),
    action!(
        "message:read",
        "message",
        "read",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::MessageId],
        [],
        "neomind message read <id>",
        Some("message-management")
    ),
    action!(
        "message:delete",
        "message",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::MessageId, EntityKind::UserConfirm],
        [],
        "neomind message delete <id>",
        Some("message-management")
    ),
    action!(
        "message:channel-list",
        "message",
        "channel-list",
        Journey::J3ControlAndNotify,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::ChannelName],
        "neomind message channel-list",
        Some("message-management")
    ),
    action!(
        "message:channel-get",
        "message",
        "channel-get",
        Journey::J3ControlAndNotify,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ChannelName],
        [],
        "neomind message channel-get <name>",
        Some("message-management")
    ),
    action!(
        "message:channel-types",
        "message",
        "channel-types",
        Journey::J3ControlAndNotify,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind message channel-types",
        Some("message-management")
    ),
    action!(
        "message:channel-type-schema",
        "message",
        "channel-type-schema",
        Journey::J3ControlAndNotify,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind message channel-type-schema <type>",
        Some("message-management")
    ),
    action!(
        "message:channel-create",
        "message",
        "channel-create",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [EntityKind::ChannelName],
        "neomind message channel-create --name <name> --channel-type <type>",
        Some("message-management")
    ),
    action!(
        "message:channel-update",
        "message",
        "channel-update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ChannelName],
        [],
        "neomind message channel-update <name> ...",
        Some("message-management")
    ),
    action!(
        "message:channel-enable",
        "message",
        "channel-enable",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ChannelName],
        [],
        "neomind message channel-enable <name>",
        Some("message-management")
    ),
    action!(
        "message:channel-disable",
        "message",
        "channel-disable",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ChannelName],
        [],
        "neomind message channel-disable <name>",
        Some("message-management")
    ),
    action!(
        "message:channel-filter",
        "message",
        "channel-filter",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ChannelName],
        [],
        "neomind message channel-filter <name> ...",
        Some("message-management")
    ),
    action!(
        "message:channel-recipients",
        "message",
        "channel-recipients",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ChannelName],
        [],
        "neomind message channel-recipients <name> ...",
        Some("message-management")
    ),
    action!(
        "message:channel-delete",
        "message",
        "channel-delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::ChannelName, EntityKind::UserConfirm],
        [],
        "neomind message channel-delete <name>",
        Some("message-management")
    ),
    action!(
        "message:channel-test",
        "message",
        "channel-test",
        Journey::J3ControlAndNotify,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ChannelName],
        [],
        "neomind message channel-test <name>",
        Some("message-management")
    ),
    // =========================================================================
    // 7. Dashboard domain (10)
    // =========================================================================
    action!(
        "dashboard:list",
        "dashboard",
        "list",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::DashboardId],
        "neomind dashboard list",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:get",
        "dashboard",
        "get",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DashboardId],
        [EntityKind::ComponentId],
        "neomind dashboard get <id>",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:create",
        "dashboard",
        "create",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [EntityKind::DashboardId],
        "neomind dashboard create --name <name>",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:update",
        "dashboard",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DashboardId],
        [],
        "neomind dashboard update <id> ...",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:update-component",
        "dashboard",
        "update-component",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DashboardId, EntityKind::ComponentId],
        [],
        "neomind dashboard update-component <id> --component-id <cid> --set '<json>'",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:add-components",
        "dashboard",
        "add-components",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DashboardId, EntityKind::WidgetId],
        [EntityKind::ComponentId],
        "neomind dashboard add-components <id>",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:remove-components",
        "dashboard",
        "remove-components",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DashboardId, EntityKind::ComponentId],
        [],
        "neomind dashboard remove-components <id> --ids <cid>",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:delete",
        "dashboard",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::DashboardId, EntityKind::UserConfirm],
        [],
        "neomind dashboard delete <id>",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:share",
        "dashboard",
        "share",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::DashboardId],
        [],
        "neomind dashboard share <id>",
        Some("dashboard-management")
    ),
    action!(
        "dashboard:snapshot",
        "dashboard",
        "snapshot",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::DashboardId],
        [EntityKind::ImageUrl],
        "neomind dashboard snapshot <id>",
        Some("dashboard-management")
    ),
    // =========================================================================
    // 8. Widget domain (9)
    // =========================================================================
    action!(
        "widget:list",
        "widget",
        "list",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::WidgetId],
        "neomind widget list",
        Some("widget-management")
    ),
    action!(
        "widget:get",
        "widget",
        "get",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::WidgetId],
        [],
        "neomind widget get <id>",
        Some("widget-management")
    ),
    action!(
        "widget:bundle",
        "widget",
        "bundle",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [EntityKind::FilePath],
        [],
        "neomind widget bundle <dir>",
        Some("widget-development")
    ),
    action!(
        "widget:create",
        "widget",
        "create",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [],
        [EntityKind::WidgetId, EntityKind::FilePath],
        "neomind widget create <name>",
        Some("widget-development")
    ),
    action!(
        "widget:install",
        "widget",
        "install",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [EntityKind::FilePath],
        [EntityKind::WidgetId],
        "neomind widget install <path>",
        Some("widget-management")
    ),
    action!(
        "widget:uninstall",
        "widget",
        "uninstall",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::WidgetId, EntityKind::UserConfirm],
        [],
        "neomind widget uninstall <id>",
        Some("widget-management")
    ),
    action!(
        "widget:validate",
        "widget",
        "validate",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Read,
        [EntityKind::FilePath],
        [],
        "neomind widget validate <path>",
        Some("widget-development")
    ),
    action!(
        "widget:market-list",
        "widget",
        "market-list",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::WidgetId],
        "neomind widget market-list <keyword>",
        Some("widget-management")
    ),
    action!(
        "widget:market-install",
        "widget",
        "market-install",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::WidgetId],
        [],
        "neomind widget market-install <id>",
        Some("widget-management")
    ),
    // =========================================================================
    // 9. Extension domain (15)
    // =========================================================================
    action!(
        "extension:validate",
        "extension",
        "validate",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Read,
        [EntityKind::FilePath],
        [],
        "neomind extension validate <path>",
        Some("extension-development")
    ),
    action!(
        "extension:list",
        "extension",
        "list",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::ExtensionId],
        "neomind extension list",
        Some("extension-management")
    ),
    action!(
        "extension:get",
        "extension",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ExtensionId],
        [],
        "neomind extension get <id>",
        Some("extension-management")
    ),
    action!(
        "extension:install",
        "extension",
        "install",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [EntityKind::FilePath],
        [EntityKind::ExtensionId],
        "neomind extension install <path>",
        Some("extension-management")
    ),
    action!(
        "extension:uninstall",
        "extension",
        "uninstall",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::ExtensionId, EntityKind::UserConfirm],
        [],
        "neomind extension uninstall <id> --yes",
        Some("extension-management")
    ),
    action!(
        "extension:create",
        "extension",
        "create",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [],
        [EntityKind::FilePath],
        "neomind extension create <name>",
        Some("extension-development")
    ),
    action!(
        "extension:status",
        "extension",
        "status",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ExtensionId],
        [],
        "neomind extension status <id>",
        Some("extension-management")
    ),
    action!(
        "extension:logs",
        "extension",
        "logs",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::ExtensionId],
        [],
        "neomind extension logs <id>",
        Some("extension-management")
    ),
    action!(
        "extension:build",
        "extension",
        "build",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [EntityKind::FilePath],
        [EntityKind::FilePath],
        "neomind extension build <path>",
        Some("extension-development")
    ),
    action!(
        "extension:market-install",
        "extension",
        "market-install",
        Journey::J1Onboarding,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ExtensionId],
        [],
        "neomind extension market-install <id>",
        Some("extension-management")
    ),
    action!(
        "extension:market-list",
        "extension",
        "market-list",
        Journey::J1Onboarding,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::ExtensionId],
        "neomind extension market-list <keyword>",
        Some("extension-management")
    ),
    action!(
        "extension:reload",
        "extension",
        "reload",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ExtensionId],
        [],
        "neomind extension reload <id>",
        Some("extension-management")
    ),
    action!(
        "extension:config",
        "extension",
        "config",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ExtensionId],
        [],
        "neomind extension config <id> [--set '<json>']",
        Some("extension-management")
    ),
    action!(
        "extension:commands",
        "extension",
        "commands",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::ExtensionId, EntityKind::ExtensionCommandName],
        "neomind extension commands --search <task> | <id>",
        Some("extension-management")
    ),
    action!(
        "extension:invoke",
        "extension",
        "invoke",
        Journey::J3ControlAndNotify,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::ExtensionId, EntityKind::ExtensionCommandName],
        [],
        "neomind extension invoke <id> <command> --params '<json>'",
        Some("extension-management")
    ),
    // =========================================================================
    // 10. Push domain (10 visible leaf commands; hidden start/stop omitted)
    // =========================================================================
    action!(
        "push:list",
        "push",
        "list",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::PushId],
        "neomind push list",
        Some("data-push-management")
    ),
    action!(
        "push:get",
        "push",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::PushId],
        [],
        "neomind push get <id>",
        Some("data-push-management")
    ),
    action!(
        "push:create",
        "push",
        "create",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::MetricField],
        [EntityKind::PushId],
        "neomind push create --name <name> --target-type <webhook|mqtt>",
        Some("data-push-management")
    ),
    action!(
        "push:update",
        "push",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::PushId],
        [],
        "neomind push update <id> ...",
        Some("data-push-management")
    ),
    action!(
        "push:delete",
        "push",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::PushId, EntityKind::UserConfirm],
        [],
        "neomind push delete <id>",
        Some("data-push-management")
    ),
    action!(
        "push:enable",
        "push",
        "enable",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::PushId],
        [],
        "neomind push enable <id>",
        Some("data-push-management")
    ),
    action!(
        "push:disable",
        "push",
        "disable",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::PushId],
        [],
        "neomind push disable <id>",
        Some("data-push-management")
    ),
    action!(
        "push:test",
        "push",
        "test",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::PushId],
        [],
        "neomind push test <id>",
        Some("data-push-management")
    ),
    action!(
        "push:logs",
        "push",
        "logs",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::PushId],
        [],
        "neomind push logs <id>",
        Some("data-push-management")
    ),
    action!(
        "push:stats",
        "push",
        "stats",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind push stats",
        Some("data-push-management")
    ),
    // =========================================================================
    // 11. LLM domain (8)
    // =========================================================================
    action!(
        "llm:list",
        "llm",
        "list",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::LlmBackendId],
        "neomind llm list",
        Some("llm-management")
    ),
    action!(
        "llm:get",
        "llm",
        "get",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::LlmBackendId],
        [],
        "neomind llm get <id>",
        Some("llm-management")
    ),
    action!(
        "llm:models",
        "llm",
        "models",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind llm models",
        Some("llm-management")
    ),
    action!(
        "llm:create",
        "llm",
        "create",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [EntityKind::LlmBackendId],
        "neomind llm create --name <name> --type <type> --endpoint <url> --model <model>",
        Some("llm-management")
    ),
    action!(
        "llm:update",
        "llm",
        "update",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::LlmBackendId],
        [],
        "neomind llm update <id> ...",
        Some("llm-management")
    ),
    action!(
        "llm:delete",
        "llm",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::LlmBackendId, EntityKind::UserConfirm],
        [],
        "neomind llm delete <id>",
        Some("llm-management")
    ),
    action!(
        "llm:activate",
        "llm",
        "activate",
        Journey::J4AutomationAndDashboard,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [EntityKind::LlmBackendId],
        [],
        "neomind llm activate <id>",
        Some("llm-management")
    ),
    action!(
        "llm:test",
        "llm",
        "test",
        Journey::J4AutomationAndDashboard,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::LlmBackendId],
        [],
        "neomind llm test <id>",
        Some("llm-management")
    ),
    // =========================================================================
    // 12-17. System, Data, Settings, Operation, Config, ApiKey, User
    // =========================================================================
    action!(
        "system:info",
        "system",
        "info",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind system info",
        Some("system-info")
    ),
    action!(
        "system:health",
        "system",
        "health",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind system health",
        Some("system-info")
    ),
    action!(
        "system:stats",
        "system",
        "stats",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind system stats",
        Some("system-info")
    ),
    action!(
        "data:list",
        "data",
        "list",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::DeviceId, EntityKind::MetricField],
        "neomind data list",
        None
    ),
    action!(
        "data:query",
        "data",
        "query",
        Journey::J2Inspection,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::MetricField],
        [],
        "neomind data query ...",
        None
    ),
    action!(
        "settings:list",
        "settings",
        "list",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind settings list",
        Some("settings-management")
    ),
    action!(
        "settings:timezone",
        "settings",
        "timezone",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind settings timezone",
        Some("settings-management")
    ),
    action!(
        "settings:set-timezone",
        "settings",
        "set-timezone",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [],
        "neomind settings set-timezone <tz>",
        Some("settings-management")
    ),
    action!(
        "settings:timezones",
        "settings",
        "timezones",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind settings timezones",
        Some("settings-management")
    ),
    action!(
        "settings:retention",
        "settings",
        "retention",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [],
        "neomind settings retention",
        Some("settings-management")
    ),
    action!(
        "settings:set-retention",
        "settings",
        "set-retention",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T2ScopedJourneyWrite,
        ActionEffect::Write,
        [],
        [],
        "neomind settings set-retention ...",
        Some("settings-management")
    ),
    action!(
        "settings:cleanup",
        "settings",
        "cleanup",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::UserConfirm],
        [],
        "neomind settings cleanup",
        Some("settings-management")
    ),
    action!(
        "operation:list",
        "operation",
        "list",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [],
        [EntityKind::OperationId],
        "neomind operation list",
        None
    ),
    action!(
        "operation:get",
        "operation",
        "get",
        Journey::J5LifecycleAndRecovery,
        IntentTier::T1ReadOnlyTriage,
        ActionEffect::Read,
        [EntityKind::OperationId],
        [],
        "neomind operation get <op_id>",
        None
    ),
    // T4 Dev / Admin domains
    action!(
        "config:export",
        "config",
        "export",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Read,
        [],
        [EntityKind::FilePath],
        "neomind config export",
        None
    ),
    action!(
        "config:import",
        "config",
        "import",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [EntityKind::FilePath],
        [],
        "neomind config import <file>",
        None
    ),
    action!(
        "config:validate",
        "config",
        "validate",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Read,
        [EntityKind::FilePath],
        [],
        "neomind config validate <file>",
        None
    ),
    action!(
        "api-key:create",
        "api-key",
        "create",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [],
        [EntityKind::ApiKeyId],
        "neomind api-key create --name <name>",
        None
    ),
    action!(
        "api-key:list",
        "api-key",
        "list",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Read,
        [],
        [EntityKind::ApiKeyId],
        "neomind api-key list",
        None
    ),
    action!(
        "api-key:delete",
        "api-key",
        "delete",
        Journey::T4DevAdmin,
        IntentTier::T3GatedDestructive,
        ActionEffect::DestructiveBulk,
        [EntityKind::ApiKeyId, EntityKind::UserConfirm],
        [],
        "neomind api-key delete <name>",
        None
    ),
    action!(
        "user:list",
        "user",
        "list",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Read,
        [],
        [],
        "neomind user list",
        None
    ),
    action!(
        "user:reset-password",
        "user",
        "reset-password",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [],
        [],
        "neomind user reset-password <username>",
        None
    ),
    action!(
        "user:set-role",
        "user",
        "set-role",
        Journey::T4DevAdmin,
        IntentTier::T4DevHostEngineering,
        ActionEffect::Write,
        [],
        [],
        "neomind user set-role <username> <role>",
        None
    ),
];

/// All 11 native tools registered in NeoMind alongside CLI semantic actions.
pub const NATIVE_TOOL_NODES: &[NativeToolNode] = &[
    NativeToolNode {
        id: "native:shell",
        tool_name: "shell",
        effect: ActionEffect::Write,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[],
        produces: &[EntityKind::CachedRef],
    },
    NativeToolNode {
        id: "native:task",
        tool_name: "task",
        effect: ActionEffect::Write,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[],
        produces: &[],
    },
    NativeToolNode {
        id: "native:skill",
        tool_name: "skill",
        effect: ActionEffect::Read,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[],
        produces: &[],
    },
    NativeToolNode {
        id: "native:memory",
        tool_name: "memory",
        effect: ActionEffect::Read,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[],
        produces: &[],
    },
    NativeToolNode {
        id: "native:vision",
        tool_name: "vision",
        effect: ActionEffect::Read,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[EntityKind::ImageUrl],
        produces: &[],
    },
    NativeToolNode {
        id: "native:image_edit",
        tool_name: "image_edit",
        effect: ActionEffect::Write,
        min_tier: IntentTier::T2ScopedJourneyWrite,
        consumes: &[EntityKind::ImageUrl],
        produces: &[EntityKind::ImageUrl],
    },
    NativeToolNode {
        id: "native:file_read",
        tool_name: "file_read",
        effect: ActionEffect::Read,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[EntityKind::FilePath, EntityKind::CachedRef],
        produces: &[],
    },
    NativeToolNode {
        id: "native:file_write",
        tool_name: "file_write",
        effect: ActionEffect::Write,
        min_tier: IntentTier::T4DevHostEngineering,
        consumes: &[],
        produces: &[EntityKind::FilePath],
    },
    NativeToolNode {
        id: "native:file_edit",
        tool_name: "file_edit",
        effect: ActionEffect::Write,
        min_tier: IntentTier::T4DevHostEngineering,
        consumes: &[EntityKind::FilePath],
        produces: &[],
    },
    NativeToolNode {
        id: "native:web_search",
        tool_name: "web_search",
        effect: ActionEffect::Read,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[],
        produces: &[],
    },
    NativeToolNode {
        id: "native:web_fetch",
        tool_name: "web_fetch",
        effect: ActionEffect::Read,
        min_tier: IntentTier::T1ReadOnlyTriage,
        consumes: &[],
        produces: &[],
    },
];

/// Parsed `neomind <domain> <subcmd> [subcmd_l2] [rest...]` command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNeomindAction {
    pub domain: String,
    pub subcmd: String,
    pub subcmd_l2: Option<String>,
    pub rest: Vec<String>,
}

impl ParsedNeomindAction {
    /// Canonical semantic node ID (`<domain>:<subcmd>` or `<domain>:<subcmd>:<l2>`).
    pub fn canonical_id(&self) -> String {
        match &self.subcmd_l2 {
            Some(l2) => format!("{}:{}:{}", self.domain, self.subcmd, l2),
            None => format!("{}:{}", self.domain, self.subcmd),
        }
    }
}

struct CliAliasTables {
    domains: HashMap<String, String>,
    subcmds: HashMap<(String, String), String>,
    l2s: HashMap<(String, String, String), String>,
}

fn cli_alias_tables() -> &'static CliAliasTables {
    static TABLES: OnceLock<CliAliasTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let root = Args::command();
        let mut domains = HashMap::new();
        let mut subcmds = HashMap::new();
        let mut l2s = HashMap::new();

        for dom in root.get_subcommands() {
            let d_canon = dom.get_name().to_string();
            if d_canon == "help" {
                continue;
            }
            domains.insert(d_canon.clone(), d_canon.clone());
            for da in dom.get_all_aliases() {
                domains.insert(da.to_string(), d_canon.clone());
            }

            for sub in dom.get_subcommands() {
                let s_canon = sub.get_name().to_string();
                if s_canon == "help" {
                    continue;
                }
                subcmds.insert((d_canon.clone(), s_canon.clone()), s_canon.clone());
                for sa in sub.get_all_aliases() {
                    subcmds.insert((d_canon.clone(), sa.to_string()), s_canon.clone());
                }

                for gc in sub.get_subcommands() {
                    let g_canon = gc.get_name().to_string();
                    if g_canon == "help" {
                        continue;
                    }
                    l2s.insert(
                        (d_canon.clone(), s_canon.clone(), g_canon.clone()),
                        g_canon.clone(),
                    );
                    for ga in gc.get_all_aliases() {
                        l2s.insert(
                            (d_canon.clone(), s_canon.clone(), ga.to_string()),
                            g_canon.clone(),
                        );
                    }
                }
            }
        }

        CliAliasTables {
            domains,
            subcmds,
            l2s,
        }
    })
}

fn canonicalize_cli_triple<'a>(
    domain: &'a str,
    subcmd: &'a str,
    subcmd_l2: Option<&'a str>,
) -> (&'a str, &'a str, Option<&'a str>) {
    let tables = cli_alias_tables();
    let dom_low = domain.to_ascii_lowercase();
    let sub_low = subcmd.to_ascii_lowercase();
    let canon_dom = tables
        .domains
        .get(&dom_low)
        .map(String::as_str)
        .unwrap_or(domain);
    let canon_dom_low = canon_dom.to_ascii_lowercase();
    let canon_sub = tables
        .subcmds
        .get(&(canon_dom_low.clone(), sub_low.clone()))
        .map(String::as_str)
        .unwrap_or_else(|| {
            if canon_dom_low == "device" && sub_low == "command" {
                "control"
            } else {
                subcmd
            }
        });
    let canon_sub_low = canon_sub.to_ascii_lowercase();
    let canon_l2 = subcmd_l2.map(|l2| {
        tables
            .l2s
            .get(&(canon_dom_low, canon_sub_low, l2.to_ascii_lowercase()))
            .map(String::as_str)
            .unwrap_or(l2)
    });
    (canon_dom, canon_sub, canon_l2)
}

/// Look up the static [`ActionNode`] for a parsed domain + subcommand (resolving Clap aliases).
pub fn lookup_action_node(
    domain: &str,
    subcmd: &str,
    subcmd_l2: Option<&str>,
) -> Option<&'static ActionNode> {
    let (canon_dom, canon_sub, canon_l2) = canonicalize_cli_triple(domain, subcmd, subcmd_l2);
    CORE_ACTION_NODES
        .iter()
        .find(|n| n.domain == canon_dom && n.subcmd == canon_sub && n.subcmd_l2 == canon_l2)
}

/// Dynamically mount runtime extension commands from [`ExtensionRegistry`].
pub async fn build_runtime_extension_nodes(
    registry: &ExtensionRegistry,
) -> Vec<DynamicExtensionNode> {
    let extensions = registry.list().await;
    let mut nodes = Vec::new();
    for info in extensions {
        let ext_id = &info.metadata.id;
        for cmd in &info.commands {
            let effect = match info.effective_capabilities.get(&cmd.name).map(|c| c.effect) {
                Some(CommandEffect::ReadOnly) => ActionEffect::Read,
                _ => ActionEffect::Write,
            };
            let mut consumes = vec![EntityKind::ExtensionId];
            let needs_image = cmd.name.to_ascii_lowercase().contains("vision")
                || cmd.name.to_ascii_lowercase().contains("detect")
                || cmd.description.to_ascii_lowercase().contains("image")
                || cmd.parameters.iter().any(|p| {
                    matches!(
                        p.name.as_str(),
                        "image"
                            | "image_url"
                            | "image_base64"
                            | "base64_data"
                            | "image_data"
                            | "img"
                            | "frame"
                            | "photo"
                    )
                });
            if needs_image {
                consumes.push(EntityKind::ImageUrl);
            }
            nodes.push(DynamicExtensionNode {
                id: format!("ext:{ext_id}:{}", cmd.name),
                extension_id: ext_id.clone(),
                command_id: cmd.name.clone(),
                description: cmd.description.clone(),
                effect,
                consumes,
                cli_template: format!(
                    "neomind extension invoke {ext_id} {} --params '{{...}}'",
                    cmd.name
                ),
            });
        }
    }
    nodes
}

/// Split shell command text into stripped non-heredoc text plus extracted `(header_line, body)` pairs.
///
/// Prevents heredoc prose (e.g. `cat <<'EOF'\nreboot\nEOF`) from turning into bogus command segments
/// while preserving heredoc bodies piped/redirected into stdin shells (`sh <<EOF ... EOF`).
pub(crate) fn strip_heredoc_bodies(cmd: &str) -> (String, Vec<(String, String)>) {
    let mut stripped_lines = Vec::new();
    let mut heredocs: Vec<(String, String)> = Vec::new();
    let mut active: Option<(String, bool, String, String)> = None;

    for line in cmd.split('\n') {
        let raw_line = line.strip_suffix('\r').unwrap_or(line);
        if let Some((delim, strip_tabs, header, mut body)) = active.take() {
            let candidate = if strip_tabs {
                raw_line.trim_start_matches('\t')
            } else {
                raw_line
            };
            if candidate == delim {
                heredocs.push((header, body));
            } else {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(raw_line);
                active = Some((delim, strip_tabs, header, body));
            }
            continue;
        }

        stripped_lines.push(raw_line.to_string());
        if let Some((delim, strip_tabs)) = parse_heredoc_opener(raw_line) {
            active = Some((delim, strip_tabs, raw_line.to_string(), String::new()));
        }
    }

    if let Some((_, _, header, body)) = active {
        heredocs.push((header, body));
    }

    (stripped_lines.join("\n"), heredocs)
}

fn parse_heredoc_opener(line: &str) -> Option<(String, bool)> {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && !in_single {
            if let Some(after) = line.get(i + 1..) {
                let ch_len = after.chars().next().map(char::len_utf8).unwrap_or(0);
                i = i.saturating_add(1 + ch_len);
            } else {
                i = bytes.len();
            }
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double && b == b'<' && bytes.get(i + 1) == Some(&b'<') {
            // Skip `<<<` here-string.
            if bytes.get(i + 2) == Some(&b'<') {
                i += 3;
                continue;
            }
            i += 2;
            let strip_tabs = if bytes.get(i) == Some(&b'-') {
                i += 1;
                true
            } else {
                false
            };
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut delim = String::new();
            let mut d_quote: Option<u8> = None;
            while i < bytes.len() {
                let db = bytes[i];
                if let Some(q) = d_quote {
                    if db == q {
                        d_quote = None;
                        i += 1;
                        continue;
                    }
                    if db == b'\\' && q != b'\'' && i + 1 < bytes.len() {
                        if let Some(after) = line.get(i + 1..) {
                            let ch_len = after.chars().next().map(char::len_utf8).unwrap_or(1);
                            delim.push_str(&after[..ch_len]);
                            i += 1 + ch_len;
                        } else {
                            i += 1;
                        }
                        continue;
                    }
                    let ch_len = line[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                    delim.push_str(&line[i..i + ch_len]);
                    i += ch_len;
                    continue;
                }
                if db == b'\'' || db == b'"' {
                    d_quote = Some(db);
                    i += 1;
                    continue;
                }
                if db == b'\\' && i + 1 < bytes.len() {
                    if let Some(after) = line.get(i + 1..) {
                        let ch_len = after.chars().next().map(char::len_utf8).unwrap_or(1);
                        delim.push_str(&after[..ch_len]);
                        i += 1 + ch_len;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if db.is_ascii_whitespace()
                    || matches!(db, b';' | b'&' | b'|' | b'>' | b'<' | b')' | b'(')
                {
                    break;
                }
                let ch_len = line[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                delim.push_str(&line[i..i + ch_len]);
                i += ch_len;
            }
            if !delim.is_empty() {
                return Some((delim, strip_tabs));
            }
        }
        i += 1;
    }
    None
}

/// Split a shell command into segments along `;`, `&&`, `||`, `|`, `\n`,
/// background `&` (preserving fd redirects like `2>&1`), backticks, `$(...)`, `(`, `)`.
/// Extracts command substitutions (`$(...)` and `` `...` ``) even inside double quotes.
pub(crate) fn split_shell_segments(cmd: &str) -> Vec<String> {
    let (stripped, _) = strip_heredoc_bodies(cmd);
    split_shell_segments_depth(&stripped, 0)
}

fn split_shell_segments_depth(cmd: &str, depth: usize) -> Vec<String> {
    if depth > 6 {
        return if cmd.trim().is_empty() {
            Vec::new()
        } else {
            vec![cmd.trim().to_string()]
        };
    }

    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;

    let flush_seg = |cur: &mut String, segments: &mut Vec<String>| {
        if !cur.trim().is_empty() {
            segments.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(c);
            }
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(c);
            }
            '\\' if !in_single => {
                cur.push(c);
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            '`' if !in_single => {
                // Collect backtick-delimited command substitution (even inside double quotes).
                let mut inner = String::new();
                while let Some(nc) = chars.next() {
                    if nc == '\\' {
                        if let Some(esc) = chars.next() {
                            if esc != '`' && esc != '\\' {
                                inner.push('\\');
                            }
                            inner.push(esc);
                        }
                    } else if nc == '`' {
                        break;
                    } else {
                        inner.push(nc);
                    }
                }
                if in_double {
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                } else {
                    flush_seg(&mut cur, &mut segments);
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                }
            }
            '$' if !in_single && chars.peek() == Some(&'(') => {
                chars.next(); // consume '('
                let mut inner = String::new();
                let mut paren_depth = 1usize;
                let mut sub_single = false;
                let mut sub_double = false;
                while let Some(nc) = chars.next() {
                    if nc == '\\' && !sub_single {
                        inner.push(nc);
                        if let Some(esc) = chars.next() {
                            inner.push(esc);
                        }
                        continue;
                    }
                    if nc == '\'' && !sub_double {
                        sub_single = !sub_single;
                    } else if nc == '"' && !sub_single {
                        sub_double = !sub_double;
                    } else if !sub_single && !sub_double {
                        if nc == '(' {
                            paren_depth += 1;
                        } else if nc == ')' {
                            paren_depth -= 1;
                            if paren_depth == 0 {
                                break;
                            }
                        }
                    }
                    inner.push(nc);
                }
                if in_double {
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                } else {
                    flush_seg(&mut cur, &mut segments);
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                }
            }
            '(' | ')' if !in_single && !in_double => {
                flush_seg(&mut cur, &mut segments);
            }
            ';' | '|' | '\n' if !in_single && !in_double => {
                if c == '|' && cur.ends_with('>') {
                    // Keep noclobber redirection `>|` inside the same segment.
                    cur.push(c);
                } else {
                    if c == '|' && chars.peek() == Some(&'|') {
                        chars.next();
                    }
                    flush_seg(&mut cur, &mut segments);
                }
            }
            '&' if !in_single && !in_double => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    flush_seg(&mut cur, &mut segments);
                } else if cur.ends_with('>') {
                    // Keep fd redirections like `2>&1` or `>&2` inside the same segment.
                    cur.push(c);
                } else {
                    flush_seg(&mut cur, &mut segments);
                }
            }
            _ => cur.push(c),
        }
    }
    flush_seg(&mut cur, &mut segments);
    segments
}

/// Split a shell command segment into tokens respecting single and double quotes.
pub(crate) fn split_shell_tokens(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in cmd.chars() {
        if escaped {
            if quote == Some('"') && !matches!(ch, '"' | '\\' | '$' | '`' | '\n') {
                cur.push('\\');
            }
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

const GLOBAL_VALUE_FLAGS: &[&str] = &["--format", "--model", "-m"];

fn is_leading_redirection_token(tok: &str) -> Option<bool> {
    let trimmed = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    let op = ["<<<", "<>", ">|", ">>", "&>", "<<", ">", "<"]
        .iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))?;
    // If target filename/fd is inline (e.g. `2>/dev/null` or `2>&1`), consume 1 token;
    // if bare operator (`>`, `<>`, `<<<`, `>|`), consume the operator + following target token (2 tokens).
    Some(op.is_empty())
}

pub(crate) fn extract_shell_c_script(rest: &[String]) -> Option<&str> {
    let mut i = 0usize;
    let mut found_c = false;
    while i < rest.len() {
        let tok = rest[i].as_str();
        if tok == "--" {
            i += 1;
            break;
        }
        if tok == "-o" || tok == "+o" {
            i += 2;
            continue;
        }
        if tok == "-c" || (tok.starts_with('-') && !tok.starts_with("--") && tok.contains('c')) {
            found_c = true;
            i += 1;
            continue;
        }
        if tok.starts_with('-') || tok.starts_with('+') {
            i += 1;
            continue;
        }
        break;
    }
    if found_c {
        rest.get(i).map(String::as_str)
    } else {
        None
    }
}

pub(crate) fn extract_env_s_script(tokens: &[String], start: usize) -> Option<&str> {
    let head = tokens.get(start)?;
    let bin = head.rsplit('/').next().unwrap_or(head.as_str());
    if !bin.eq_ignore_ascii_case("env") {
        return None;
    }
    let mut i = start + 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok == "--" {
            break;
        }
        if let Some(script) = tok.strip_prefix("--split-string=") {
            return Some(script);
        }
        if tok.len() > 2 && (tok.starts_with("-S") || tok.starts_with("-s")) {
            return Some(&tok[2..]);
        }
        if tok == "-S" || tok == "-s" || tok == "--split-string" {
            return tokens.get(i + 1).map(String::as_str);
        }
        if matches!(tok, "-u" | "-C" | "-c" | "--chdir" | "--unset") {
            i += 2;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    None
}

pub(crate) fn skip_wrapper_prefixes(tokens: &[String]) -> usize {
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if let Some(needs_target) = is_leading_redirection_token(tok) {
            i += if needs_target && i + 1 < tokens.len() {
                2
            } else {
                1
            };
            continue;
        }
        if tok.contains('=') && !tok.starts_with('-') {
            i += 1;
            continue;
        }
        let bin = tok.rsplit('/').next().unwrap_or(tok.as_str());
        match bin {
            "env" if extract_env_s_script(tokens, i).is_some() => break,
            "sudo" | "env" | "nohup" | "command" | "exec" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let flag = tokens[i].as_str();
                    if flag == "--" {
                        i += 1;
                        break;
                    }
                    let take_arg = match bin {
                        "sudo" => matches!(
                            flag,
                            "-u" | "--user"
                                | "-g"
                                | "--group"
                                | "-U"
                                | "--other-user"
                                | "-D"
                                | "--chdir"
                                | "-p"
                                | "--prompt"
                                | "-C"
                                | "--close-from"
                                | "-c"
                                | "--login-class"
                                | "-h"
                                | "--host"
                                | "-r"
                                | "--role"
                                | "-t"
                                | "--type"
                                | "-R"
                                | "--chroot"
                        ),
                        "env" => matches!(flag, "-u" | "-C" | "-c" | "--chdir" | "--unset"),
                        "exec" => flag == "-a",
                        _ => false,
                    };
                    i += if take_arg && !flag.contains('=') && i + 1 < tokens.len() {
                        2
                    } else {
                        1
                    };
                }
            }
            "timeout" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let flag = tokens[i].as_str();
                    if flag == "--" {
                        i += 1;
                        break;
                    }
                    let take_arg = matches!(flag, "-s" | "-k" | "--signal" | "--kill-after");
                    i += if take_arg && !flag.contains('=') && i + 1 < tokens.len() {
                        2
                    } else {
                        1
                    };
                }
                // `timeout [OPTION] DURATION COMMAND [ARG]...`
                if i < tokens.len() && !tokens[i].starts_with('-') {
                    i += 1;
                }
            }
            "nice" | "stdbuf" | "time" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let flag = tokens[i].as_str();
                    if flag == "--" {
                        i += 1;
                        break;
                    }
                    let take_arg = match bin {
                        "nice" => flag == "-n" || flag == "--adjustment",
                        "stdbuf" => matches!(
                            flag,
                            "-i" | "-o" | "-e" | "--input" | "--output" | "--error"
                        ),
                        "time" => matches!(flag, "-f" | "-o" | "--format" | "--output"),
                        _ => false,
                    };
                    i += if take_arg && !flag.contains('=') && i + 1 < tokens.len() {
                        2
                    } else {
                        1
                    };
                }
            }
            _ => break,
        }
    }
    i
}

fn parse_segment_neomind_actions(segment: &str, depth: usize) -> Vec<ParsedNeomindAction> {
    if depth > 4 {
        return Vec::new();
    }
    let tokens = split_shell_tokens(segment);
    let start = skip_wrapper_prefixes(&tokens);
    let Some(head) = tokens.get(start) else {
        return Vec::new();
    };
    let bin = head
        .rsplit('/')
        .next()
        .unwrap_or(head.as_str())
        .to_ascii_lowercase();
    let rest = &tokens[start + 1..];

    if bin == "env"
        && let Some(script) = extract_env_s_script(&tokens, start)
    {
        return parse_all_neomind_actions_depth(script, depth + 1);
    }

    if bin == "eval" {
        let inner_tokens = if rest.first().is_some_and(|t| t == "--") {
            &rest[1..]
        } else {
            rest
        };
        let joined = inner_tokens.join(" ");
        if !joined.trim().is_empty() {
            return parse_all_neomind_actions_depth(&joined, depth + 1);
        }
        return Vec::new();
    }

    if matches!(bin.as_str(), "su" | "runuser") {
        if let Some(inner) = super::router::extract_su_c_script(rest) {
            return parse_all_neomind_actions_depth(inner, depth + 1);
        }
        return Vec::new();
    }

    if matches!(bin.as_str(), "sh" | "bash" | "zsh" | "dash" | "ash") {
        if let Some(inner) = extract_shell_c_script(rest) {
            return parse_all_neomind_actions_depth(inner, depth + 1);
        }
        if let Some(hs) = super::router::extract_herestring_script(rest) {
            return parse_all_neomind_actions_depth(hs, depth + 1);
        }
        return Vec::new();
    }

    if bin != "neomind" {
        return Vec::new();
    }

    // Collect domain and subcommand while skipping global flags anywhere before/between them.
    let mut i = start + 1;
    let mut positionals_pre: Vec<String> = Vec::new();
    let mut saw_pre_help = false;

    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.starts_with('-') && positionals_pre.len() < 2 {
            let flag = tok.split('=').next().unwrap_or(tok.as_str());
            let has_eq = tok.contains('=');
            if matches!(flag, "--help" | "-h") {
                saw_pre_help = true;
            }
            i += 1;
            if !has_eq && GLOBAL_VALUE_FLAGS.contains(&flag) && i < tokens.len() {
                i += 1;
            }
            continue;
        }
        if positionals_pre.len() < 2 {
            positionals_pre.push(tok.clone());
            i += 1;
        } else {
            break;
        }
    }
    if positionals_pre.len() < 2 {
        return Vec::new();
    }
    let raw_domain = positionals_pre.remove(0);
    let raw_subcmd = positionals_pre.remove(0);
    let (canon_dom, canon_sub, _) = canonicalize_cli_triple(&raw_domain, &raw_subcmd, None);
    let domain = canon_dom.to_string();
    let subcmd = canon_sub.to_string();
    let mut rest = tokens[i..].to_vec();
    if saw_pre_help {
        rest.push("--help".to_string());
    }

    let mut subcmd_l2 = None;
    if domain == "device" && (subcmd == "types" || subcmd == "drafts") {
        // Find the first non-flag positional after skipping any flag values.
        let mut r_idx = 0usize;
        while r_idx < rest.len() {
            let tok = &rest[r_idx];
            if tok.starts_with('-') {
                let flag = tok.split('=').next().unwrap_or(tok.as_str());
                let has_eq = tok.contains('=');
                r_idx += 1;
                if !has_eq && GLOBAL_VALUE_FLAGS.contains(&flag) && r_idx < rest.len() {
                    r_idx += 1;
                }
                continue;
            }
            let canon_l2_owned = {
                let (_, _, canon_l2) =
                    canonicalize_cli_triple(&domain, &subcmd, Some(tok.as_str()));
                canon_l2.map(str::to_string)
            };
            let tables = cli_alias_tables();
            let valid = tables
                .l2s
                .contains_key(&(domain.clone(), subcmd.clone(), tok.clone()));
            if valid {
                rest.remove(r_idx);
                subcmd_l2 = canon_l2_owned;
            }
            break;
        }
    }

    vec![ParsedNeomindAction {
        domain,
        subcmd,
        subcmd_l2,
        rest,
    }]
}

fn parse_all_neomind_actions_depth(cmd: &str, depth: usize) -> Vec<ParsedNeomindAction> {
    if depth > 4 {
        return Vec::new();
    }
    let (stripped, heredocs) = strip_heredoc_bodies(cmd);
    let mut actions: Vec<ParsedNeomindAction> = split_shell_segments(&stripped)
        .into_iter()
        .flat_map(|seg| parse_segment_neomind_actions(&seg, depth))
        .collect();
    for (header, body) in heredocs {
        if super::router::heredoc_header_feeds_stdin_shell(&header) {
            actions.extend(parse_all_neomind_actions_depth(&body, depth + 1));
        }
    }
    for payload in super::router::extract_pipe_to_shell_payloads(&stripped) {
        actions.extend(parse_all_neomind_actions_depth(&payload, depth + 1));
    }
    actions
}

/// Parse every `neomind [global flags] <domain> <subcmd> [l2] [rest...]` invocation
/// across all shell segments in `cmd` (handling `&&`, `;`, subshells, wrappers, `sh -c`, and paths).
pub fn parse_all_neomind_actions(cmd: &str) -> Vec<ParsedNeomindAction> {
    parse_all_neomind_actions_depth(cmd, 0)
}

/// Parse the first `neomind [global flags] <domain> <subcmd> [l2] [rest...]` invocation in `cmd`.
pub fn parse_neomind_action(cmd: &str) -> Option<ParsedNeomindAction> {
    parse_all_neomind_actions(cmd).into_iter().next()
}

/// Auto-derive dataflow dependency edges `(producer, consumer, entity)` from `produces ∩ consumes`.
pub fn dataflow_edges() -> Vec<(&'static str, &'static str, EntityKind)> {
    let mut edges = Vec::new();
    for a in CORE_ACTION_NODES {
        for b in CORE_ACTION_NODES {
            if a.id == b.id {
                continue;
            }
            for ent in a.produces {
                if b.consumes.contains(ent) {
                    edges.push((a.id, b.id, *ent));
                }
            }
        }
    }
    edges
}

/// Read-only action nodes whose `produces` supplies `kind`.
pub fn producers_for(kind: EntityKind) -> Vec<&'static ActionNode> {
    CORE_ACTION_NODES
        .iter()
        .filter(|n| n.effect == ActionEffect::Read && n.produces.contains(&kind))
        .collect()
}

/// Immediate downstream action nodes reachable via [`dataflow_edges`] from `completed_id`
/// whose required `consumes` entities are already present in `known`.
pub fn next_actions_from(
    completed_id: &str,
    known: &std::collections::HashSet<EntityKind>,
) -> Vec<&'static ActionNode> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (src, dst, _ent) in dataflow_edges() {
        if src != completed_id || !seen.insert(dst) {
            continue;
        }
        if let Some(node) = CORE_ACTION_NODES.iter().find(|n| n.id == dst)
            && node.consumes.iter().all(|req| known.contains(req))
        {
            out.push(node);
        }
    }
    out
}

/// Native tools whose `consumes` requires `kind` (e.g. `ImageUrl -> vision`).
pub fn native_consumers_of(kind: EntityKind) -> Vec<&'static NativeToolNode> {
    NATIVE_TOOL_NODES
        .iter()
        .filter(|n| n.consumes.contains(&kind))
        .collect()
}

/// Canonical read-back (`get`) action for a domain/subcommand after a `Write` action.
pub fn lookup_readback_node(domain: &str, subcmd_l2: Option<&str>) -> Option<&'static ActionNode> {
    CORE_ACTION_NODES.iter().find(|n| {
        n.domain == domain
            && n.effect == ActionEffect::Read
            && n.subcmd_l2 == subcmd_l2
            && (n.subcmd == "get" || n.subcmd == "channel-get")
    })
}
