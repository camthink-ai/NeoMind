//! Verifies `neomind_extension!` expands cleanly without direct `tokio`,
//! `serde_json`, `async-trait`, or `tracing` imports in the downstream crate.

use neomind_extension_sdk::{ext_info, neomind_extension, Extension, ExtensionError, Result};

pub struct FullMacroExt;

impl Default for FullMacroExt {
    fn default() -> Self {
        Self
    }
}

impl FullMacroExt {
    pub fn new() -> Self {
        Self
    }

    async fn inc(&self, by: i64) -> Result<i64> {
        ext_info!("incrementing by {}", by);
        if by < 0 {
            return Err(ExtensionError::InvalidArguments("negative".to_string()));
        }
        Ok(by)
    }
}

neomind_extension!(FullMacroExt {
    id: "full-macro-ext",
    name: "Full Macro Ext",
    version: "1.2.3",
    description: "Tests full macro hygiene",
    author: "NeoMind",

    metrics: [
        "temp": "Temperature" => Float ("C", -40.0, 100.0),
        "online": "Online" => Boolean
    ],

    commands: [
        "inc": "Increment" => ["amount": "Amount": Integer]
    ],

    dispatch: {
        "inc" => |ext, args| {
            let amount = args.get("amount").and_then(|v| v.as_i64()).unwrap_or(1);
            let res = ext.inc(amount).await?;
            Ok(neomind_extension_sdk::json!({ "value": res }))
        }
    }
});

#[tokio::test]
async fn test_neomind_extension_macro_hygiene_and_metrics() {
    let ext = FullMacroExt;
    assert_eq!(ext.metadata().id, "full-macro-ext");
    assert_eq!(ext.metadata().version, "1.2.3");
    assert_eq!(ext.metadata().author.as_deref(), Some("NeoMind"));

    let metrics = ext.metrics();
    assert_eq!(metrics.len(), 2);
    assert_eq!(metrics[0].unit, "C");
    assert_eq!(metrics[0].min, Some(-40.0));
    assert_eq!(metrics[0].max, Some(100.0));
    assert_eq!(metrics[1].unit, "");
    assert_eq!(metrics[1].min, None);

    let cmds = ext.commands();
    assert_eq!(cmds.len(), 1);
    assert!(cmds[0].ai_exposed);

    let res = ext
        .execute_command("inc", &neomind_extension_sdk::json!({ "amount": 5 }))
        .await
        .unwrap();
    assert_eq!(res["value"], 5);
}
