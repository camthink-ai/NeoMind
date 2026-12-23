//! `native` — split from the former main.rs monolith.

use super::*;
use std::collections::HashMap;

use std::ffi::CStr;

use std::os::raw::c_char;

use std::panic::AssertUnwindSafe;

use std::path::Path;

use std::sync::Arc;

use serde_json::json;

use tracing::{debug, error, warn};

use neomind_extension_sdk::{
    ABI_VERSION, DataChunk, ExtensionDescriptor, ExtensionMetricValue, ExtensionStats,
    SessionStats, StreamCapability, StreamDataChunk, StreamDataType, StreamResult,
};

use ipc_routing::{safe_ffi_call, safe_ffi_call_async, safe_ffi_call_with_timeout};

/// Read a returned C JSON string AND free it on the exact same OS thread so legacy
/// ABI-3 extensions using `thread_local! LAST_STRINGS` cannot double-free.
fn read_and_free_json_ptr(
    ptr: *mut c_char,
    free_string: FreeStringFn,
) -> Result<serde_json::Value, String> {
    if ptr.is_null() {
        return Err("Native extension returned a null JSON pointer".to_string());
    }
    let json_string = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
    unsafe { free_string(ptr) };
    serde_json::from_str(&json_string)
        .map_err(|e| format!("Failed to parse native extension JSON response: {}", e))
}

pub(crate) struct NativeExtensionBridge {
    _library: Arc<libloading::Library>,
    free_string: FreeStringFn,
    free_bytes: Option<FreeBytesFn>,
    descriptor_json: JsonFn0,
    set_capability_bridge: Option<SetCapabilityBridgeFn>,
    register_push_writer: Option<RegisterPushWriterFn>,
    register_push_writer_raw: Option<RegisterPushWriterRawFn>,
    execute_command_json: JsonFn1,
    configure_json: Option<JsonFn1>,
    produce_metrics_json: JsonFn0,
    health_check_json: Option<JsonFn0>,
    stats_json: Option<JsonFn0>,
    event_subscriptions_json: Option<JsonFn0>,
    stream_capability_json: Option<JsonFn0>,
    init_session_json: Option<JsonFn1>,
    process_session_chunk_json: Option<JsonFn1>,
    process_session_chunk_raw: Option<ProcessSessionChunkRawFn>,
    close_session_json: Option<JsonFn1>,
    process_chunk_json: Option<JsonFn1>,
    process_chunk_raw: Option<ProcessChunkRawFn>,
    start_push_json: Option<JsonFn1>,
    stop_push_json: Option<JsonFn1>,
    handle_event_json: Option<JsonFn1>,
}

impl NativeExtensionBridge {
    pub(crate) fn load(path: &Path) -> Result<(Self, ExtensionDescriptor), String> {
        let library = Arc::new(
            unsafe { libloading::Library::new(path) }
                .map_err(|e| format!("Failed to load native extension library: {}", e))?,
        );

        let abi_version = Self::load_symbol::<unsafe extern "C" fn() -> u32>(
            &library,
            b"neomind_extension_abi_version\0",
        )?;
        let version = unsafe { abi_version() };
        if version != ABI_VERSION {
            return Err(format!(
                "Incompatible ABI version: expected {}, got {}",
                ABI_VERSION, version
            ));
        }

        let bridge = Self {
            free_string: Self::load_symbol(&library, b"neomind_extension_free_string\0")?,
            free_bytes: Self::load_optional_symbol(&library, b"neomind_extension_free_bytes\0"),
            descriptor_json: Self::load_symbol(&library, b"neomind_extension_descriptor_json\0")?,
            set_capability_bridge: Self::load_optional_symbol(
                &library,
                b"neomind_extension_set_capability_bridge\0",
            ),
            register_push_writer: Self::load_optional_symbol(
                &library,
                b"neomind_extension_register_push_writer\0",
            ),
            register_push_writer_raw: Self::load_optional_symbol(
                &library,
                b"neomind_extension_register_push_writer_raw\0",
            ),
            execute_command_json: Self::load_symbol(
                &library,
                b"neomind_extension_execute_command_json\0",
            )?,
            configure_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_configure_json\0",
            ),
            produce_metrics_json: Self::load_symbol(
                &library,
                b"neomind_extension_produce_metrics_json\0",
            )?,
            health_check_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_health_check_json\0",
            ),
            stats_json: Self::load_optional_symbol(&library, b"neomind_extension_stats_json\0"),
            event_subscriptions_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_event_subscriptions_json\0",
            ),
            stream_capability_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_stream_capability_json\0",
            ),
            init_session_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_init_session_json\0",
            ),
            process_session_chunk_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_process_session_chunk_json\0",
            ),
            process_session_chunk_raw: Self::load_optional_symbol(
                &library,
                b"neomind_extension_process_session_chunk_raw\0",
            ),
            close_session_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_close_session_json\0",
            ),
            process_chunk_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_process_chunk_json\0",
            ),
            process_chunk_raw: Self::load_optional_symbol(
                &library,
                b"neomind_extension_process_chunk_raw\0",
            ),
            start_push_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_start_push_json\0",
            ),
            stop_push_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_stop_push_json\0",
            ),
            handle_event_json: Self::load_optional_symbol(
                &library,
                b"neomind_extension_handle_event_json\0",
            ),
            _library: library,
        };

        let descriptor_response = bridge.call_json0(bridge.descriptor_json)?;
        let descriptor_json = if descriptor_response
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            descriptor_response
                .get("descriptor")
                .cloned()
                .ok_or("Missing descriptor in native response".to_string())?
        } else {
            return Err(Self::extract_error(&descriptor_response));
        };

        let descriptor = parse_descriptor_json(&descriptor_json)?;
        Ok((bridge, descriptor))
    }

    pub(crate) fn install_capability_bridge(&self, ipc_client: Arc<SyncIpcClient>) {
        let _ = GLOBAL_NATIVE_IPC_CLIENT.set(ipc_client);
        if let Some(set_bridge) = self.set_capability_bridge
            && let Err(e) = safe_ffi_call(
                "install_capability_bridge",
                AssertUnwindSafe(|| unsafe {
                    set_bridge(
                        runner_native_capability_invoke,
                        runner_native_capability_free,
                    );
                }),
            )
        {
            error!(error = %e, "Failed to install capability bridge");
        }

        // Register push-output writer so extension can push data to host
        if let Some(register) = self.register_push_writer {
            if let Err(e) = safe_ffi_call(
                "register_push_writer",
                AssertUnwindSafe(|| unsafe { register(push_output_writer) }),
            ) {
                error!(error = %e, "Failed to register push output writer");
            } else {
                debug!("Push output writer registered successfully");
            }
        }
        // Zero-serialization push path: only present when the extension
        // was built against an SDK that exports the v2 registration
        // (optional symbol — legacy extensions simply skip this).
        if let Some(register) = self.register_push_writer_raw {
            if let Err(e) = safe_ffi_call(
                "register_push_writer_raw",
                AssertUnwindSafe(|| unsafe { register(push_output_raw_writer) }),
            ) {
                warn!(error = %e, "Failed to register RAW push writer; JSON path stays active");
            } else {
                debug!("RAW push output writer registered (zero-serialization path)");
            }
        }
    }

    pub(crate) async fn execute_command(
        &self,
        command: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let response = self
            .call_json1_async(
                self.execute_command_json,
                &json!({ "command": command, "args": args }),
            )
            .await?;
        Self::extract_success_value(&response, "result")
    }

    pub(crate) async fn produce_metrics(&self) -> Result<Vec<ExtensionMetricValue>, String> {
        let response = self.call_json0_async(self.produce_metrics_json).await?;
        let metrics = Self::extract_success_value(&response, "metrics")?;
        serde_json::from_value(metrics).map_err(|e| format!("Failed to parse metrics JSON: {}", e))
    }

    /// Re-fetch a fresh descriptor from the extension by re-invoking the
    /// `descriptor_json` FFI symbol. The macro-generated implementation
    /// rebuilds the descriptor on every call, so any runtime changes to
    /// `metrics()` / `commands()` are reflected.
    pub(crate) async fn get_descriptor_fresh(&self) -> Result<ExtensionDescriptor, String> {
        let descriptor_response = self.call_json0_async(self.descriptor_json).await?;
        let descriptor_json = if descriptor_response
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            descriptor_response
                .get("descriptor")
                .cloned()
                .ok_or("Missing descriptor in native response".to_string())?
        } else {
            return Err(Self::extract_error(&descriptor_response));
        };
        parse_descriptor_json(&descriptor_json)
    }

    pub(crate) async fn configure(&self, config: &serde_json::Value) -> Result<(), String> {
        self.call_unit_json_async(self.configure_json, config).await
    }

    pub(crate) async fn health_check(&self) -> bool {
        let Some(func) = self.health_check_json else {
            return true;
        };
        match self.call_json0_async(func).await {
            Ok(response) => {
                response
                    .get("success")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    && response
                        .get("healthy")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
            }
            Err(_) => false,
        }
    }

    pub(crate) async fn get_stats(&self) -> ExtensionStats {
        let Some(func) = self.stats_json else {
            return ExtensionStats::default();
        };
        let Ok(response) = self.call_json0_async(func).await else {
            return ExtensionStats::default();
        };
        if !response
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return ExtensionStats::default();
        }
        response
            .get("stats")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    pub(crate) async fn event_subscriptions(&self) -> Vec<String> {
        let Some(func) = self.event_subscriptions_json else {
            return Vec::new();
        };
        let Ok(response) = self.call_json0_async(func).await else {
            return Vec::new();
        };
        if !response
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Vec::new();
        }
        response
            .get("event_types")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    pub(crate) async fn get_stream_capability(&self) -> Result<Option<StreamCapability>, String> {
        let Some(func) = self.stream_capability_json else {
            return Ok(None);
        };
        let response = self.call_json0_async(func).await?;
        if !response
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Err(Self::extract_error(&response));
        }
        match response.get("capability") {
            Some(value) if !value.is_null() => serde_json::from_value(value.clone())
                .map(Some)
                .map_err(|e| format!("Failed to parse native stream capability JSON: {}", e)),
            _ => Ok(None),
        }
    }

    pub(crate) async fn init_session(
        &self,
        session_id: &str,
        config: serde_json::Value,
    ) -> Result<(), String> {
        self.call_unit_json_async(
            self.init_session_json,
            &json!({ "session_id": session_id, "config": config }),
        )
        .await
    }

    pub(crate) async fn process_session_chunk(
        &self,
        session_id: &str,
        chunk: StreamDataChunk,
    ) -> Result<StreamResult, String> {
        // Fast path: raw binary FFI (zero JSON number-array overhead).
        if let (Some(raw_fn), Some(free_bytes)) = (self.process_session_chunk_raw, self.free_bytes)
        {
            let free_string = self.free_string;
            let lib = Arc::clone(&self._library);
            let sid = session_id.to_string();
            let dt = chunk.data_type;
            let data = chunk.data;
            let seq = chunk.sequence;
            let ts = chunk.timestamp;
            let is_last = if chunk.is_last { 1u8 } else { 0u8 };
            return safe_ffi_call_async("process_session_chunk_raw", move || {
                let _keep_alive = lib;
                let mut out_meta: *mut c_char = std::ptr::null_mut();
                let mut out_data: *mut u8 = std::ptr::null_mut();
                let mut out_len: usize = 0;
                let rc = unsafe {
                    raw_fn(
                        sid.as_ptr(),
                        sid.len(),
                        seq,
                        dt.as_ptr(),
                        dt.len(),
                        ts,
                        is_last,
                        std::ptr::null(),
                        0,
                        data.as_ptr(),
                        data.len(),
                        &mut out_meta,
                        &mut out_data,
                        &mut out_len,
                    )
                };
                let meta_res = read_and_free_json_ptr(out_meta, free_string);
                let max_out = crate::ipc_routing::max_ipc_message_size();
                let out_bytes = if !out_data.is_null() && out_len > 0 {
                    if out_len > max_out {
                        unsafe { free_bytes(out_data, out_len) };
                        return Err(format!(
                            "Raw stream chunk output too large ({out_len} bytes > max {max_out} bytes)"
                        ));
                    }
                    let copied = unsafe { std::slice::from_raw_parts(out_data, out_len) }.to_vec();
                    unsafe { free_bytes(out_data, out_len) };
                    copied
                } else {
                    if !out_data.is_null() {
                        unsafe { free_bytes(out_data, out_len) };
                    }
                    Vec::new()
                };
                let meta = meta_res?;
                if rc != 0
                    || !meta
                        .get("success")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                {
                    return Err(Self::extract_error(&meta));
                }
                let mime = meta
                    .get("data_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("application/octet-stream");
                let mut res = StreamResult::success(
                    meta.get("input_sequence").and_then(|v| v.as_u64()),
                    meta.get("output_sequence")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    out_bytes,
                    StreamDataType::from_mime_type(mime).unwrap_or(StreamDataType::Binary),
                    meta.get("processing_ms")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32,
                );
                if let Some(m) = meta.get("metadata").filter(|m| !m.is_null()) {
                    res = res.with_metadata(m.clone());
                }
                if let Some(err) = meta.get("error").filter(|e| !e.is_null()) {
                    res.error = serde_json::from_value(err.clone()).ok().or_else(|| {
                        err.as_str()
                            .map(|s| neomind_extension_sdk::StreamError::new("EXTENSION_ERROR", s, false))
                    });
                }
                Ok(res)
            })
            .await?;
        }

        // Legacy ABI-3 JSON fallback for older extensions.
        let chunk = DataChunk {
            sequence: chunk.sequence,
            data_type: StreamDataType::from_mime_type(&chunk.data_type)
                .unwrap_or(StreamDataType::Binary),
            data: chunk.data,
            timestamp: chunk.timestamp,
            metadata: None,
            is_last: chunk.is_last,
        };
        let response = self
            .call_required_json1_async(
                self.process_session_chunk_json,
                "native process_session_chunk",
                &json!({ "session_id": session_id, "chunk": chunk }),
            )
            .await?;
        let result = Self::extract_success_value(&response, "result")?;
        serde_json::from_value(result)
            .map_err(|e| format!("Failed to parse native stream result JSON: {}", e))
    }

    pub(crate) async fn close_session(&self, session_id: &str) -> Result<SessionStats, String> {
        let response = self
            .call_required_json1_async(
                self.close_session_json,
                "native close_session",
                &json!({ "session_id": session_id }),
            )
            .await?;
        let stats = Self::extract_success_value(&response, "stats")?;
        serde_json::from_value(stats)
            .map_err(|e| format!("Failed to parse native session stats JSON: {}", e))
    }

    pub(crate) async fn process_chunk(
        &self,
        chunk: StreamDataChunk,
    ) -> Result<StreamResult, String> {
        // Fast path: raw binary FFI (zero JSON number-array overhead).
        if let (Some(raw_fn), Some(free_bytes)) = (self.process_chunk_raw, self.free_bytes) {
            let free_string = self.free_string;
            let lib = Arc::clone(&self._library);
            let dt = chunk.data_type;
            let data = chunk.data;
            let seq = chunk.sequence;
            let ts = chunk.timestamp;
            let is_last = if chunk.is_last { 1u8 } else { 0u8 };
            return safe_ffi_call_async("process_chunk_raw", move || {
                let _keep_alive = lib;
                let mut out_meta: *mut c_char = std::ptr::null_mut();
                let mut out_data: *mut u8 = std::ptr::null_mut();
                let mut out_len: usize = 0;
                let rc = unsafe {
                    raw_fn(
                        seq,
                        dt.as_ptr(),
                        dt.len(),
                        ts,
                        is_last,
                        std::ptr::null(),
                        0,
                        data.as_ptr(),
                        data.len(),
                        &mut out_meta,
                        &mut out_data,
                        &mut out_len,
                    )
                };
                let meta_res = read_and_free_json_ptr(out_meta, free_string);
                let max_out = crate::ipc_routing::max_ipc_message_size();
                let out_bytes = if !out_data.is_null() && out_len > 0 {
                    if out_len > max_out {
                        unsafe { free_bytes(out_data, out_len) };
                        return Err(format!(
                            "Raw chunk output too large ({out_len} bytes > max {max_out} bytes)"
                        ));
                    }
                    let copied = unsafe { std::slice::from_raw_parts(out_data, out_len) }.to_vec();
                    unsafe { free_bytes(out_data, out_len) };
                    copied
                } else {
                    if !out_data.is_null() {
                        unsafe { free_bytes(out_data, out_len) };
                    }
                    Vec::new()
                };
                let meta = meta_res?;
                if rc != 0
                    || !meta
                        .get("success")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                {
                    return Err(Self::extract_error(&meta));
                }
                let mime = meta
                    .get("data_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("application/octet-stream");
                let mut res = StreamResult::success(
                    meta.get("input_sequence").and_then(|v| v.as_u64()),
                    meta.get("output_sequence")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    out_bytes,
                    StreamDataType::from_mime_type(mime).unwrap_or(StreamDataType::Binary),
                    meta.get("processing_ms")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32,
                );
                if let Some(m) = meta.get("metadata").filter(|m| !m.is_null()) {
                    res = res.with_metadata(m.clone());
                }
                if let Some(err) = meta.get("error").filter(|e| !e.is_null()) {
                    res.error = serde_json::from_value(err.clone()).ok().or_else(|| {
                        err.as_str().map(|s| {
                            neomind_extension_sdk::StreamError::new("EXTENSION_ERROR", s, false)
                        })
                    });
                }
                Ok(res)
            })
            .await?;
        }

        // Legacy ABI-3 JSON fallback.
        let chunk = DataChunk {
            sequence: chunk.sequence,
            data_type: StreamDataType::from_mime_type(&chunk.data_type)
                .unwrap_or(StreamDataType::Binary),
            data: chunk.data,
            timestamp: chunk.timestamp,
            metadata: None,
            is_last: chunk.is_last,
        };
        let response = self
            .call_required_json1_async(
                self.process_chunk_json,
                "native process_chunk",
                &json!({ "chunk": chunk }),
            )
            .await?;
        let result = Self::extract_success_value(&response, "result")?;
        serde_json::from_value(result)
            .map_err(|e| format!("Failed to parse native chunk result JSON: {}", e))
    }

    pub(crate) async fn start_push(&self, session_id: &str) -> Result<(), String> {
        self.call_unit_json_async(self.start_push_json, &json!({ "session_id": session_id }))
            .await
    }

    pub(crate) async fn stop_push(&self, session_id: &str) -> Result<(), String> {
        self.call_unit_json_async(self.stop_push_json, &json!({ "session_id": session_id }))
            .await
    }

    pub(crate) async fn handle_event(
        &self,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<(), String> {
        self.call_unit_json_async(
            self.handle_event_json,
            &json!({ "event_type": event_type, "payload": payload }),
        )
        .await
    }

    pub(crate) async fn call_unit_json_async(
        &self,
        func: Option<JsonFn1>,
        input: &serde_json::Value,
    ) -> Result<(), String> {
        let response = self
            .call_required_json1_async(func, "native bridge function", input)
            .await?;
        if response
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            Ok(())
        } else {
            Err(Self::extract_error(&response))
        }
    }

    pub(crate) async fn call_required_json1_async(
        &self,
        func: Option<JsonFn1>,
        name: &str,
        input: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let func = func.ok_or_else(|| format!("{} is not supported by this extension", name))?;
        self.call_json1_async(func, input).await
    }

    pub(crate) fn call_json0(&self, func: JsonFn0) -> Result<serde_json::Value, String> {
        let lib = Arc::clone(&self._library);
        let free_string = self.free_string;
        safe_ffi_call_with_timeout(
            "call_json0",
            AssertUnwindSafe(move || {
                let _keep_alive = lib;
                let ptr = unsafe { func() };
                read_and_free_json_ptr(ptr, free_string)
            }),
        )?
    }

    pub(crate) async fn call_json0_async(
        &self,
        func: JsonFn0,
    ) -> Result<serde_json::Value, String> {
        let lib = Arc::clone(&self._library);
        let free_string = self.free_string;
        safe_ffi_call_async("call_json0", move || {
            let _keep_alive = lib;
            let ptr = unsafe { func() };
            read_and_free_json_ptr(ptr, free_string)
        })
        .await?
    }

    pub(crate) async fn call_json1_async(
        &self,
        func: JsonFn1,
        input: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let bytes = serde_json::to_vec(input)
            .map_err(|e| format!("Failed to serialize native bridge input: {}", e))?;
        let lib = Arc::clone(&self._library);
        let free_string = self.free_string;
        safe_ffi_call_async("call_json1", move || {
            let _keep_alive = lib;
            let ptr = unsafe { func(bytes.as_ptr(), bytes.len()) };
            read_and_free_json_ptr(ptr, free_string)
        })
        .await?
    }

    pub(crate) fn extract_success_value(
        response: &serde_json::Value,
        key: &str,
    ) -> Result<serde_json::Value, String> {
        if response
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            response
                .get(key)
                .cloned()
                .ok_or_else(|| format!("Missing '{}' in native extension response", key))
        } else {
            Err(Self::extract_error(response))
        }
    }

    pub(crate) fn extract_error(response: &serde_json::Value) -> String {
        response
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Native extension returned an unknown error")
            .to_string()
    }

    pub(crate) fn load_symbol<T: Copy>(
        library: &libloading::Library,
        name: &[u8],
    ) -> Result<T, String> {
        let symbol: libloading::Symbol<T> = unsafe { library.get(name) }.map_err(|e| {
            format!(
                "Failed to load symbol {:?}: {}",
                String::from_utf8_lossy(name),
                e
            )
        })?;
        Ok(*symbol)
    }

    pub(crate) fn load_optional_symbol<T: Copy>(
        library: &libloading::Library,
        name: &[u8],
    ) -> Option<T> {
        let symbol: libloading::Symbol<T> = unsafe { library.get(name).ok()? };
        Some(*symbol)
    }
}

// Descriptor JSON parsing (moved from the removed wasm module — the native
// bridge shares the wire format).
pub(crate) fn parse_descriptor_json(
    json: &serde_json::Value,
) -> Result<ExtensionDescriptor, String> {
    use neomind_extension_sdk::{
        CommandEffect, CommandExecutionKind, CommandReplaySafety, ExtensionCommand,
        ExtensionMetadata, MetricDataType, MetricDescriptor, ParameterDefinition,
    };

    /// Parse an optional capability enum. Missing/null → `None` (undeclared;
    /// host stays conservative). Present but illegal → contract error (never
    /// silently coerce into a valid privilege).
    fn parse_optional_cap<T: serde::de::DeserializeOwned>(
        cmd: &serde_json::Value,
        key: &str,
        command_name: &str,
    ) -> Result<Option<T>, String> {
        match cmd.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(v) => serde_json::from_value(v.clone()).map(Some).map_err(|e| {
                format!(
                    "command '{command_name}': invalid '{key}' value {v}: {e} \
                     (expected a declared capability enum; refusing silent coercion)"
                )
            }),
        }
    }

    let metadata_json = json
        .get("metadata")
        .ok_or("Missing 'metadata' in descriptor")?;

    // Parse full metadata via serde (preserves homepage, license, file_path, config_parameters).
    let mut metadata: ExtensionMetadata =
        serde_json::from_value(metadata_json.clone()).or_else(|_| {
            // Resilient fallback for minimal legacy descriptors
            let id = metadata_json
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or("Missing 'id' in metadata")?
                .to_string();
            let name = metadata_json
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing 'name' in metadata")?
                .to_string();
            let version_str = metadata_json
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("1.0.0");
            let version =
                semver::Version::parse(version_str).unwrap_or(semver::Version::new(1, 0, 0));
            let mut m = ExtensionMetadata::new(id, name, version.to_string());
            m.description = metadata_json
                .get("description")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            m.author = metadata_json
                .get("author")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            m.homepage = metadata_json
                .get("homepage")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            m.license = metadata_json
                .get("license")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if let Some(config_params_json) = metadata_json.get("config_parameters")
                && let Some(arr) = config_params_json.as_array()
            {
                let parsed: Vec<ParameterDefinition> =
                    arr.iter().filter_map(parse_parameter_compat).collect();
                if !parsed.is_empty() || arr.is_empty() {
                    m.config_parameters = Some(parsed);
                }
            }
            Ok::<_, String>(m)
        })?;
    if let Some(config_params_json) = metadata_json.get("config_parameters")
        && let Some(arr) = config_params_json.as_array()
    {
        let parsed: Vec<ParameterDefinition> =
            arr.iter().filter_map(parse_parameter_compat).collect();
        if !parsed.is_empty() || arr.is_empty() {
            metadata.config_parameters = Some(parsed);
        }
    }
    if metadata.version.is_empty() {
        metadata.version = "1.0.0".to_string();
    }

    // Parse metrics via serde (preserves MetricDataType::Enum { options }, etc.).
    let metrics: Vec<MetricDescriptor> = json
        .get("metrics")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    let mut desc = serde_json::from_value::<MetricDescriptor>(m.clone())
                        .ok()
                        .or_else(|| {
                            let name = m.get("name")?.as_str()?.to_string();
                            let display_name = m
                                .get("display_name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(&name)
                                .to_string();
                            let data_type = m
                                .get("data_type")
                                .cloned()
                                .and_then(|dt| serde_json::from_value::<MetricDataType>(dt).ok())
                                .unwrap_or(MetricDataType::String);
                            Some(MetricDescriptor {
                                name,
                                display_name,
                                data_type,
                                unit: m
                                    .get("unit")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                min: m.get("min").and_then(|v| v.as_f64()),
                                max: m.get("max").and_then(|v| v.as_f64()),
                                required: m
                                    .get("required")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false),
                            })
                        })?;
                    if desc.display_name.is_empty() && m.get("display_name").is_none() {
                        desc.display_name = desc.name.clone();
                    }
                    Some(desc)
                })
                .collect()
        })
        .unwrap_or_default();

    // Parse commands — capability fields stay fail-closed via `parse_optional_cap`,
    // while parameter constraints (default_value, min, max, options, Enum),
    // payload_template, fixed_values, and parameter_groups are preserved via serde.
    let commands: Vec<ExtensionCommand> = match json.get("commands").and_then(|v| v.as_array()) {
        None => Vec::new(),
        Some(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for c in arr {
                let Some(name) = c.get("name").and_then(|v| v.as_str()).map(str::to_string) else {
                    continue;
                };
                let effect: Option<CommandEffect> = parse_optional_cap(c, "effect", &name)?;
                let replay_safety: Option<CommandReplaySafety> =
                    parse_optional_cap(c, "replay_safety", &name)?;
                let execution: Option<CommandExecutionKind> =
                    parse_optional_cap(c, "execution", &name)?;

                let ai_exposed = match c.get("ai_exposed") {
                    None | Some(serde_json::Value::Null) => true,
                    Some(serde_json::Value::Bool(b)) => *b,
                    Some(other) => {
                        return Err(format!(
                            "command '{name}' has invalid 'ai_exposed' value {other} — expected boolean, refusing silent coercion"
                        ));
                    }
                };

                let parameters: Vec<ParameterDefinition> = c
                    .get("parameters")
                    .and_then(|v| v.as_array())
                    .map(|params| params.iter().filter_map(parse_parameter_compat).collect())
                    .unwrap_or_default();

                let fixed_values: HashMap<String, serde_json::Value> = c
                    .get("fixed_values")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let parameter_groups = c
                    .get("parameter_groups")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let samples: Vec<serde_json::Value> = c
                    .get("samples")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();

                out.push(ExtensionCommand {
                    name: name.clone(),
                    display_name: c
                        .get("display_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&name)
                        .to_string(),
                    description: c
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    payload_template: c
                        .get("payload_template")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    parameters,
                    ai_exposed,
                    fixed_values,
                    samples,
                    parameter_groups,
                    effect,
                    replay_safety,
                    execution,
                });
            }
            out
        }
    };

    Ok(ExtensionDescriptor::with_capabilities(
        metadata, commands, metrics,
    ))
}

fn parse_metric_value_compat(v: &serde_json::Value) -> Option<neomind_extension_sdk::MetricValue> {
    if let Ok(mv) = serde_json::from_value::<neomind_extension_sdk::MetricValue>(v.clone()) {
        return Some(mv);
    }
    match v {
        serde_json::Value::Bool(b) => Some(neomind_extension_sdk::MetricValue::Boolean(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(neomind_extension_sdk::MetricValue::Integer(i))
            } else {
                n.as_f64().map(neomind_extension_sdk::MetricValue::Float)
            }
        }
        serde_json::Value::String(s) => Some(neomind_extension_sdk::MetricValue::String(s.clone())),
        serde_json::Value::Null => Some(neomind_extension_sdk::MetricValue::Null),
        _ => None,
    }
}

fn parse_parameter_compat(
    p: &serde_json::Value,
) -> Option<neomind_extension_sdk::ParameterDefinition> {
    let mut param = serde_json::from_value::<neomind_extension_sdk::ParameterDefinition>(p.clone())
        .ok()
        .or_else(|| {
            let param_name = p.get("name")?.as_str()?.to_string();
            let param_type = p
                .get("param_type")
                .cloned()
                .and_then(|dt| {
                    serde_json::from_value::<neomind_extension_sdk::MetricDataType>(dt).ok()
                })
                .unwrap_or(neomind_extension_sdk::MetricDataType::String);
            Some(neomind_extension_sdk::ParameterDefinition {
                name: param_name.clone(),
                display_name: p
                    .get("display_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&param_name)
                    .to_string(),
                description: p
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                param_type,
                required: p.get("required").and_then(|v| v.as_bool()).unwrap_or(true),
                default_value: p
                    .get("default_value")
                    .filter(|v| !v.is_null())
                    .and_then(parse_metric_value_compat),
                min: p.get("min").and_then(|v| v.as_f64()),
                max: p.get("max").and_then(|v| v.as_f64()),
                options: p
                    .get("options")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default(),
                secret: p.get("secret").and_then(|v| v.as_bool()).unwrap_or(false),
            })
        })?;
    // Preserve pre-v1.5.4 defaults when minimal/legacy descriptors omit keys.
    if p.get("required").is_none() {
        param.required = true;
    }
    if param.display_name.is_empty() && p.get("display_name").is_none() {
        param.display_name = param.name.clone();
    }
    if param.default_value.is_none()
        && let Some(dv) = p.get("default_value")
        && !dv.is_null()
    {
        param.default_value = parse_metric_value_compat(dv);
    }
    Some(param)
}

#[cfg(test)]
mod capability_field_parse_tests {
    use super::parse_descriptor_json;
    use neomind_extension_sdk::{CommandEffect, CommandReplaySafety};
    use serde_json::json;

    fn base_meta() -> serde_json::Value {
        json!({"id": "cap-ext", "name": "Cap", "version": "1.0.0"})
    }

    #[test]
    fn declared_read_only_safe_passes_through() {
        let d = parse_descriptor_json(&json!({
            "metadata": base_meta(),
            "commands": [{
                "name": "get",
                "effect": "read_only",
                "replay_safety": "safe",
                "execution": "immediate"
            }],
            "metrics": []
        }))
        .unwrap();
        let cmd = &d.commands[0];
        assert_eq!(cmd.effect, Some(CommandEffect::ReadOnly));
        assert_eq!(cmd.replay_safety, Some(CommandReplaySafety::Safe));
    }

    #[test]
    fn explicit_mutating_unsafe_not_relaxed() {
        let d = parse_descriptor_json(&json!({
            "metadata": base_meta(),
            "commands": [{
                "name": "set",
                "effect": "mutating",
                "replay_safety": "unsafe",
                "execution": "immediate"
            }],
            "metrics": []
        }))
        .unwrap();
        assert_eq!(d.commands[0].effect, Some(CommandEffect::Mutating));
        assert_eq!(
            d.commands[0].replay_safety,
            Some(CommandReplaySafety::Unsafe)
        );
    }

    #[test]
    fn missing_capability_fields_are_undeclared_none() {
        let d = parse_descriptor_json(&json!({
            "metadata": base_meta(),
            "commands": [{"name": "legacy"}],
            "metrics": []
        }))
        .unwrap();
        assert!(d.commands[0].effect.is_none());
        assert!(d.commands[0].replay_safety.is_none());
        assert!(d.commands[0].execution.is_none());
    }

    #[test]
    fn illegal_effect_is_contract_error() {
        let err = parse_descriptor_json(&json!({
            "metadata": base_meta(),
            "commands": [{"name": "bad", "effect": "superuser"}],
            "metrics": []
        }))
        .unwrap_err();
        assert!(err.contains("invalid 'effect'"), "{err}");
        assert!(err.contains("refusing silent coercion"), "{err}");
    }

    #[test]
    fn parse_descriptor_preserves_parameter_constraints_enum_and_metadata() {
        let d = parse_descriptor_json(&json!({
            "metadata": {
                "id": "rich-ext",
                "name": "Rich Ext",
                "version": "2.1.0",
                "homepage": "https://example.com",
                "license": "MIT"
            },
            "metrics": [{
                "name": "mode",
                "display_name": "Mode",
                "data_type": { "enum": { "options": ["fast", "accurate"] } },
                "unit": "",
                "required": true
            }],
            "commands": [{
                "name": "configure_fps",
                "display_name": "Configure FPS",
                "payload_template": "{\"fps\":{{fps}}}",
                "fixed_values": { "unit": "hz" },
                "parameter_groups": [{ "name": "g1", "display_name": "Stream", "description": "Stream settings", "parameters": ["fps"] }],
                "parameters": [{
                    "name": "fps",
                    "display_name": "FPS",
                    "param_type": "integer",
                    "required": false,
                    "default_value": { "integer": 15 },
                    "min": 1.0,
                    "max": 60.0,
                    "options": ["15", "30", "60"]
                }]
            }]
        }))
        .unwrap();

        assert_eq!(d.metadata.homepage.as_deref(), Some("https://example.com"));
        assert_eq!(d.metadata.license.as_deref(), Some("MIT"));
        assert_eq!(
            d.metrics[0].data_type,
            neomind_extension_sdk::MetricDataType::Enum {
                options: vec!["fast".into(), "accurate".into()]
            }
        );
        let cmd = &d.commands[0];
        assert_eq!(cmd.payload_template, "{\"fps\":{{fps}}}");
        assert!(cmd.fixed_values.contains_key("unit"));
        assert_eq!(cmd.parameter_groups.len(), 1);
        let p = &cmd.parameters[0];
        assert_eq!(p.min, Some(1.0));
        assert_eq!(p.max, Some(60.0));
        assert_eq!(p.options, vec!["15", "30", "60"]);
        assert!(matches!(
            p.default_value,
            Some(neomind_extension_sdk::MetricValue::Integer(15))
        ));
    }
}
