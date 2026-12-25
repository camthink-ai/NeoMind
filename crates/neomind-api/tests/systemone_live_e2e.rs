//! Live end-to-end test against a real `/v1/systemone` decision server
//! (e.g. `neomind-rkllm-server --mode decision` on RK1828/RK3572 or `llama-server`).
//!
//! Run with:
//! ```bash
//! NEOMIND_DECISION_E2E_URL=http://127.0.0.1:29395 \
//! NEOMIND_DECISION_E2E_IMAGE=/path/to/bus.jpg \
//!   cargo test -p neomind-api --test systemone_live_e2e -- --ignored --nocapture
//! ```

use std::sync::Arc;

use base64::Engine as _;
use neomind_agent::llm_backends::backends::systemone::{
    SystemOneClient, SystemOneConfig, probe_decision_capabilities,
};
use neomind_core::decision::{
    DecisionAnswer, DecisionImage, DecisionQuestion, DecisionRequest, DecisionRuntime, IndexMap,
};

#[tokio::test]
#[ignore = "requires live /v1/systemone server via NEOMIND_DECISION_E2E_URL"]
async fn live_systemone_full_pipeline_e2e() {
    let base_url = std::env::var("NEOMIND_DECISION_E2E_URL")
        .expect("set NEOMIND_DECISION_E2E_URL=http://127.0.0.1:29395");

    // 1. Capability probe via GET /v1/models
    let caps = probe_decision_capabilities(&base_url, None)
        .await
        .expect("model must advertise decisions output_modalities");
    println!("[E2E] probe caps = {:?}", caps);
    assert!(caps.decision_only, "decision server must be decision_only");

    // 2. Direct SystemOneClient text multi-question request
    let mut cfg = SystemOneConfig::new(base_url.clone(), "Intern-Decision-0.8B");
    cfg.timeout = std::time::Duration::from_secs(30);
    cfg.capabilities = caps.clone();
    let client = Arc::new(SystemOneClient::new(cfg).expect("SystemOneClient::new"));
    let mut qs = IndexMap::new();
    qs.insert(
        "is_alert".into(),
        DecisionQuestion::Noul {
            instructions: "Does this event require alerting the operator?".into(),
            criteria: None,
        },
    );
    qs.insert(
        "severity".into(),
        DecisionQuestion::Score {
            instructions: "Rate the severity.".into(),
            criteria: vec![
                "Normal".into(),
                "Low".into(),
                "High".into(),
                "Critical".into(),
            ],
        },
    );
    qs.insert(
        "domain".into(),
        DecisionQuestion::Choice {
            instructions: "Which NeoMind domain handles this?".into(),
            criteria: IndexMap::from([
                (
                    "device".into(),
                    "Device status, sensors, and hardware metrics".into(),
                ),
                ("dashboard".into(), "Charts and UI dashboards".into()),
                ("rule".into(), "Automation rule management".into()),
            ]),
            multiple: false,
        },
    );
    let text_resp = client
        .decide(DecisionRequest {
            model: None,
            state: serde_json::json!("CRITICAL ALERT: Server room sensor env-01 temperature is 78.5°C (normal range 20-26°C, alert threshold 40°C) for 5 minutes."),
            questions: qs,
            images: vec![],
            temperature: None,
            score_readout: None,
            abstain_below: None,
            set_size: None,
            timeout_ms: None,
        })
        .await
        .expect("text SystemOneClient::decide");
    println!("[E2E] text resp = {:?}", text_resp);
    assert_eq!(text_resp.answers.len(), 3);
    assert!(matches!(
        text_resp.answers.get("is_alert"),
        Some(DecisionAnswer::Noul { noul }) if *noul > 0.5
    ));
    assert!(matches!(
        text_resp.answers.get("severity"),
        Some(DecisionAnswer::Score { .. })
    ));
    assert!(matches!(
        text_resp.answers.get("domain"),
        Some(DecisionAnswer::Choice { .. })
    ));

    // 3. Multimodal request via top-level `files` (when NEOMIND_DECISION_E2E_IMAGE is provided)
    if let Ok(img_path) = std::env::var("NEOMIND_DECISION_E2E_IMAGE") {
        assert!(caps.supports_vision, "expected supports_vision=true");
        let bytes = std::fs::read(&img_path).expect("read E2E image");
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut vqs = IndexMap::new();
        vqs.insert(
            "vehicle".into(),
            DecisionQuestion::Choice {
                instructions: "What is the main vehicle visible in the street scene?".into(),
                criteria: IndexMap::from([
                    ("car".into(), "sedan or hatchback car".into()),
                    ("bus".into(), "large passenger bus".into()),
                    ("bicycle".into(), "bicycle or scooter".into()),
                ]),
                multiple: false,
            },
        );
        vqs.insert(
            "people".into(),
            DecisionQuestion::Noul {
                instructions: "Are there pedestrians visible in the image?".into(),
                criteria: None,
            },
        );
        vqs.insert(
            "crowd_level".into(),
            DecisionQuestion::Score {
                instructions: "Rate pedestrian presence.".into(),
                criteria: vec![
                    "empty".into(),
                    "sparse".into(),
                    "moderate".into(),
                    "crowded".into(),
                ],
            },
        );
        let vis_resp = client
            .decide(DecisionRequest {
                model: None,
                state: serde_json::json!("Analyze this street camera snapshot."),
                questions: vqs,
                images: vec![DecisionImage {
                    data: b64,
                    mime_type: "image/jpeg".into(),
                }],
                temperature: None,
                score_readout: None,
                abstain_below: None,
                set_size: None,
                timeout_ms: None,
            })
            .await
            .expect("multimodal SystemOneClient::decide");
        println!("[E2E] vision resp = {:?}", vis_resp);
        assert!(matches!(
            vis_resp.answers.get("vehicle"),
            Some(DecisionAnswer::Choice { choice, .. }) if choice == "bus"
        ));
        assert!(matches!(
            vis_resp.answers.get("people"),
            Some(DecisionAnswer::Noul { noul }) if *noul > 0.5
        ));
    }
}
