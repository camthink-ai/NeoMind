//! Tests for basic handlers.

use axum::extract::State;
use neomind_api::handlers::ServerState;
use neomind_api::handlers::basic::*;

async fn create_test_server_state() -> ServerState {
    crate::common::create_test_server_state().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_health_handler() {
        let result = health_handler().await;
        let value = result.0;
        assert_eq!(value.get("status").unwrap().as_str().unwrap(), "ok");
        assert!(value.get("service").is_some());
        assert!(value.get("version").is_some());
    }

    #[tokio::test]
    async fn test_health_status_handler() {
        let state = create_test_server_state().await;
        let result = health_status_handler(State(state)).await;
        assert_eq!(result.0.status, "healthy");
        assert_eq!(result.0.service, "edge-ai-agent");
        assert!(!result.0.version.is_empty());
        let _ = result.0.uptime; // u64 is always >= 0
    }

    #[tokio::test]
    async fn test_liveness_handler() {
        let result = liveness_handler().await;
        let value = result.0;
        assert_eq!(value.get("status").unwrap().as_str().unwrap(), "alive");
    }

    #[tokio::test]
    async fn test_readiness_handler() {
        let state = create_test_server_state().await;
        let result = readiness_handler(State(state)).await;
        // Readiness is REAL: it gates on verifiable dependencies (database
        // reachable && active LLM). LLM status comes from the process-global
        // instance manager, so assert the gating contract rather than host state,
        // and confirm the bare test state's missing embedded broker is noted.
        let status = result.0;
        assert!(
            status.dependencies.database,
            "test state storage should be reachable"
        );
        assert_eq!(
            status.ready,
            status.dependencies.database && status.dependencies.llm
        );
        if !status.dependencies.llm {
            assert!(
                status
                    .notes
                    .iter()
                    .any(|n| n.contains("no active LLM backend"))
            );
        }
        assert!(!status.dependencies.mqtt);
        assert!(
            status
                .notes
                .iter()
                .any(|n| n.contains("embedded broker not present"))
        );
    }

    #[tokio::test]
    async fn test_dependency_status_all_ready() {
        let deps = DependencyStatus {
            llm: true,
            mqtt: true,
            database: true,
        };
        assert!(deps.all_ready());
    }

    #[tokio::test]
    async fn test_dependency_status_partial_ready() {
        // Readiness requires ALL gateable dependencies (was `||`, which
        // reported ready when only one was up).
        let deps = DependencyStatus {
            llm: false,
            mqtt: false,
            database: true,
        };
        assert!(!deps.all_ready());
    }

    #[tokio::test]
    async fn test_dependency_status_none_ready() {
        let deps = DependencyStatus {
            llm: false,
            mqtt: false,
            database: false,
        };
        assert!(!deps.all_ready());
    }

    #[tokio::test]
    async fn test_create_dashboard_rejects_duplicate_normalized_name() {
        use axum::Json;
        use neomind_api::handlers::dashboards::{CreateDashboardRequest, create_dashboard_handler};
        use neomind_api::models::dashboard::DashboardLayout;

        let state = create_test_server_state().await;
        let first = create_dashboard_handler(
            State(state.clone()),
            Json(CreateDashboardRequest {
                name: "Greenhouse Canopy Board".to_string(),
                description: None,
                layout: DashboardLayout::default(),
                components: vec![],
                settings: None,
                template: None,
                allow_duplicate: false,
            }),
        )
        .await
        .expect("initial dashboard creation must succeed");
        let existing_id = first.0.data.unwrap().id;

        let err = create_dashboard_handler(
            State(state.clone()),
            Json(CreateDashboardRequest {
                name: "Greenhouse-Canopy-Board".to_string(),
                description: None,
                layout: DashboardLayout::default(),
                components: vec![],
                settings: None,
                template: None,
                allow_duplicate: false,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status.as_u16(), 409);
        assert!(err.message.contains(&existing_id), "{err:?}");

        let ok_dup = create_dashboard_handler(
            State(state),
            Json(CreateDashboardRequest {
                name: "Greenhouse-Canopy-Board".to_string(),
                description: None,
                layout: DashboardLayout::default(),
                components: vec![],
                settings: None,
                template: None,
                allow_duplicate: true,
            }),
        )
        .await
        .expect("allow_duplicate=true must succeed");
        assert_ne!(ok_dup.0.data.unwrap().id, existing_id);
    }
}
