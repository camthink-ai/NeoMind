//! `capabilities` — split from the former main.rs monolith.

use super::*;

use std::os::raw::c_char;

use serde_json::json;

use tracing::error;

/// Single source of truth derived from `neomind-extension-sdk`.
/// Custom/unknown capability names are rejected before reaching the host process.
pub(crate) fn is_known_standard_capability(capability: &str) -> bool {
    matches!(
        neomind_extension_sdk::ExtensionCapability::from_name(capability),
        Some(cap) if !cap.is_custom()
    )
}

pub(crate) unsafe extern "C" fn runner_native_capability_invoke(
    input_ptr: *const u8,
    input_len: usize,
) -> *mut c_char {
    let error_json = |message: String| {
        std::ffi::CString::new(
            json!({
                "success": false,
                "error": message,
            })
            .to_string(),
        )
        .unwrap_or_else(|_| {
            std::ffi::CString::new("{\"success\":false,\"error\":\"runner bridge failed\"}")
                .expect("fallback error JSON is valid ASCII")
        })
        .into_raw()
    };

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if input_ptr.is_null() || input_len == 0 {
            return error_json("empty native capability bridge input".to_string());
        }

        // Cap input size to prevent OOM from malicious extensions (8 MB — fits base64 camera frames)
        const MAX_CAPABILITY_INPUT: usize = 8 * 1024 * 1024;
        if input_len > MAX_CAPABILITY_INPUT {
            return error_json(format!(
                "capability input too large: {} bytes (max {})",
                input_len, MAX_CAPABILITY_INPUT
            ));
        }

        // SAFETY: Caller guarantees `input_ptr` is valid for `input_len` bytes during this FFI call.
        let input_bytes = unsafe { std::slice::from_raw_parts(input_ptr, input_len) };
        let input = match serde_json::from_slice::<serde_json::Value>(input_bytes) {
            Ok(value) => value,
            Err(error) => {
                return error_json(format!("invalid native capability bridge json: {}", error));
            }
        };

        let capability = input
            .get("capability")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let params = input.get("params").cloned().unwrap_or_else(|| json!({}));

        // Validate capability name against SDK-defined standard capabilities
        if !is_known_standard_capability(capability) {
            error!(
                capability = %capability,
                "Rejected capability invocation: name not in allowlist"
            );
            return error_json(format!("capability not allowed: {}", capability));
        }

        let Some(ipc_client) = GLOBAL_NATIVE_IPC_CLIENT.get() else {
            return error_json("native capability IPC client is not initialized".to_string());
        };

        let response = ipc_client.invoke(capability, &params);
        std::ffi::CString::new(response.to_string())
            .unwrap_or_else(|_| {
                std::ffi::CString::new(
                    "{\"success\":false,\"error\":\"failed to serialize native capability response\"}",
                )
                .expect("fallback error JSON is valid ASCII")
            })
            .into_raw()
    }));

    match result {
        Ok(ptr) => ptr,
        Err(_) => {
            error!("runner_native_capability_invoke panicked across FFI boundary");
            error_json("runner capability bridge panicked".to_string())
        }
    }
}

pub(crate) unsafe extern "C" fn runner_native_capability_free(ptr: *mut c_char) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !ptr.is_null() {
            // SAFETY: Caller passes a pointer previously returned by `CString::into_raw` on this side.
            unsafe {
                let _ = std::ffi::CString::from_raw(ptr);
            }
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_sdk_standard_capabilities_are_allowed() {
        for cap in neomind_extension_sdk::ExtensionCapability::all_capabilities() {
            assert!(
                is_known_standard_capability(&cap.name()),
                "SDK standard capability '{}' should be allowed",
                cap.name()
            );
        }
        assert!(is_known_standard_capability("llm_complete"));
        assert!(is_known_standard_capability("llm_decision"));
        assert!(is_known_standard_capability("llm_backend_list"));
    }

    #[test]
    fn unknown_and_empty_capabilities_are_rejected() {
        assert!(!is_known_standard_capability(""));
        assert!(!is_known_standard_capability(
            "unknown_nonexistent_capability"
        ));
    }
}
