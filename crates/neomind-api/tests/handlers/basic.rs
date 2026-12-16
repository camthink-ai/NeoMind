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
        use serde_json::json;

        let state = create_test_server_state().await;
        let first_req: CreateDashboardRequest =
            serde_json::from_value(json!({ "name": "Greenhouse Canopy Board" })).unwrap();
        let first = create_dashboard_handler(State(state.clone()), Json(first_req))
            .await
            .expect("initial dashboard creation must succeed");
        let existing_id = first.0.data.unwrap().id;

        let dup_req: CreateDashboardRequest =
            serde_json::from_value(json!({ "name": "Greenhouse-Canopy-Board" })).unwrap();
        let err = create_dashboard_handler(State(state.clone()), Json(dup_req))
            .await
            .unwrap_err();
        assert_eq!(err.status.as_u16(), 409);
        assert!(err.message.contains(&existing_id), "{err:?}");

        let allow_req: CreateDashboardRequest = serde_json::from_value(json!({
            "name": "Greenhouse-Canopy-Board",
            "allow_duplicate": true
        }))
        .unwrap();
        let ok_dup = create_dashboard_handler(State(state.clone()), Json(allow_req))
            .await
            .expect("allow_duplicate=true must succeed");
        assert_ne!(ok_dup.0.data.unwrap().id, existing_id);

        // Top-level `source` on a component must fail loud and teach `data_source`.
        let bad_comp_req: CreateDashboardRequest = serde_json::from_value(json!({
            "name": "Bad Component Board",
            "components": [{
                "id": "w1",
                "type": "value-card",
                "title": "Temp",
                "source": "device:d1:temp"
            }]
        }))
        .unwrap();
        let bad_err = create_dashboard_handler(State(state.clone()), Json(bad_comp_req))
            .await
            .unwrap_err();
        assert_eq!(bad_err.status.as_u16(), 400);
        assert!(bad_err.message.contains("`source`"), "{bad_err:?}");
        assert!(bad_err.message.contains("data_source"), "{bad_err:?}");

        // Canonical `data_source` succeeds.
        let good_comp_req: CreateDashboardRequest = serde_json::from_value(json!({
            "name": "Good Component Board",
            "components": [{
                "id": "w1",
                "type": "value-card",
                "title": "Temp",
                "data_source": { "type": "telemetry", "deviceId": "d1", "metricId": "temp" }
            }]
        }))
        .unwrap();
        let ok_comp = create_dashboard_handler(State(state), Json(good_comp_req))
            .await
            .expect("canonical data_source must succeed");
        assert_eq!(ok_comp.0.data.unwrap().components.len(), 1);
    }
}
