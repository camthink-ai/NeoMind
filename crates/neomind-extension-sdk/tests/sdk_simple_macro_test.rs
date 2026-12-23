//! Verifies `neomind_simple_extension!` expands cleanly without direct `tokio`,
//! `serde_json`, `async-trait`, or `tracing` imports in the downstream crate.

use neomind_extension_sdk::{neomind_simple_extension, Extension};

pub struct SimpleMacroExt;

impl Default for SimpleMacroExt {
    fn default() -> Self {
        Self
    }
}

impl SimpleMacroExt {
    pub fn new() -> Self {
        Self
    }
}

neomind_simple_extension!(SimpleMacroExt {
    id: "simple-macro-ext",
    name: "Simple Macro Ext",
    version: "0.1.0",
    description: "Tests simple macro hygiene",

    dispatch: {
        "hello" => |_ext, _args| {
            Ok(neomind_extension_sdk::json!({ "message": "hi" }))
        }
    }
});

#[tokio::test]
async fn test_neomind_simple_extension_macro_hygiene() {
    let ext = SimpleMacroExt;
    assert_eq!(ext.metadata().id, "simple-macro-ext");
    let res = ext
        .execute_command("hello", &neomind_extension_sdk::json!({}))
        .await
        .unwrap();
    assert_eq!(res["message"], "hi");
}
