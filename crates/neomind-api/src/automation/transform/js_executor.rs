#![allow(clippy::too_many_arguments)]

//! `js_executor` — split from the former transform.rs monolith.

use super::*;
use crate::automation::error::{AutomationError, Result};

use serde_json::Value;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use neomind_core::event::MetricValue;

use neomind_core::extension::registry::ExtensionRegistry;

pub struct JsTransformExecutor;

/// Bounded concurrency semaphore for synchronous Boa JS execution on blocking threads.
fn boa_semaphore() -> &'static Arc<tokio::sync::Semaphore> {
    static BOA_SEMAPHORE: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    BOA_SEMAPHORE.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(8)))
}

/// Hard loop-iteration ceiling per Boa transform invocation.
const BOA_LOOP_ITERATION_LIMIT: u64 = 200_000;
/// Hard recursion depth ceiling per Boa transform invocation.
const BOA_RECURSION_LIMIT: usize = 128;
/// Default per-call timeout for live `extensions.invoke(...)` calls.
const DEFAULT_EXTENSION_INVOKE_TIMEOUT_SECS: u64 = 60;
/// Default total time budget across all `extensions.invoke(...)` calls in one transform run.
const DEFAULT_EXTENSION_TOTAL_BUDGET_SECS: u64 = 120;
/// Default maximum number of `extensions.invoke(...)` calls allowed in one transform run.
const DEFAULT_MAX_EXTENSION_INVOKES: usize = 8;

/// Safety limits for synchronous `extensions.invoke(...)` calls inside Boa JS.
#[derive(Debug, Clone, Copy)]
pub(crate) struct InvokeGuardrails {
    pub per_call_timeout: Duration,
    pub total_budget: Duration,
    pub max_calls: usize,
}

impl InvokeGuardrails {
    fn from_env() -> Self {
        let per_call_secs = std::env::var("NEOMIND_TRANSFORM_INVOKE_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_EXTENSION_INVOKE_TIMEOUT_SECS)
            .clamp(1, 300);
        let budget_secs = std::env::var("NEOMIND_TRANSFORM_INVOKE_BUDGET_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_EXTENSION_TOTAL_BUDGET_SECS.max(per_call_secs))
            .clamp(1, 600);
        let max_calls = std::env::var("NEOMIND_TRANSFORM_MAX_INVOKES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_EXTENSION_INVOKES)
            .clamp(1, 32);
        Self {
            per_call_timeout: Duration::from_secs(per_call_secs),
            total_budget: Duration::from_secs(budget_secs),
            max_calls,
        }
    }
}

/// Escape a string for safe embedding as a JavaScript property-access key.
///
/// Single-key auto-unwrap used to interpolate the key raw into
/// `__obj['{key}']`, so a metric name containing `'` / `\` / newlines
/// broke the generated script (or escaped the quote). JSON-string form
/// is a valid JS expression for bracket access (`__obj["a'b"]`).
pub(crate) fn js_string_literal(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn json_to_js_value(
    value: &Value,
    context: &mut boa_engine::context::Context,
) -> boa_engine::JsResult<boa_engine::JsValue> {
    boa_engine::JsValue::from_json(value, context)
}

/// Outcome of a JavaScript transform run.
///
/// `extension_invoke_blocked` is a host-side signal: the dry-run stub sets
/// it when `extensions.invoke` is called, whether or not user JS catches
/// the throw. Callers must treat a true flag as `unverified` even when
/// metrics were produced.
#[derive(Debug, Clone)]
pub struct JsTransformOutput {
    pub metrics: Vec<TransformedMetric>,
    pub extension_invoke_blocked: bool,
    pub dropped_null_keys: Vec<String>,
}

impl JsTransformExecutor {
    /// Create a new JS executor
    pub fn new() -> Self {
        JsTransformExecutor
    }

    /// Parse-only syntax check for transform JS code.
    ///
    /// `new Function('input','input_raw', code)` COMPILES the body without
    /// executing it, so a syntax error throws at construction and valid code
    /// has zero side effects. Create/update use this to reject broken code
    /// up front (2026-11-17 audit: `function transform(` was accepted with a
    /// ✅ and only failed later at execution time).
    pub fn check_syntax(code: &str) -> std::result::Result<(), String> {
        use boa_engine::{Context, Source};
        let mut context = Context::default();
        let wrapped = format!(
            "new Function('input', 'input_raw', {})",
            super::js_string_literal(code)
        );
        match context.eval(Source::from_bytes(wrapped.as_bytes())) {
            Ok(_) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}
impl JsTransformExecutor {
    /// Execute JavaScript transformation code with optional extension support
    ///
    /// # Arguments
    /// * `code` - JavaScript code to execute
    /// * `input` - Raw device data (passed as `input` variable)
    /// * `output_prefix` - Prefix for output metric names
    /// * `device_id` - Device ID for metrics
    /// * `timestamp` - Timestamp for metrics
    /// * `extension_registry` - Optional extension registry for invoking extensions
    ///
    /// # Returns
    /// Vector of transformed metrics
    ///
    /// # JavaScript API
    ///
    /// The code has access to:
    /// - `input`: The raw device data (object)
    /// - `extensions.invoke(extension_id, command, params)`: Call extension commands (if registry provided)
    /// - Code can use `return` or simply evaluate to a value (last expression is returned)
    ///
    /// # Example
    /// ```javascript
    /// // Count detections by class
    /// const counts = {};
    /// for (const item of input.detections || []) {
    ///   const cls = item.cls || 'unknown';
    ///   counts[cls] = (counts[cls] || 0) + 1;
    /// }
    /// counts;  // Last expression is the return value
    /// ```
    ///
    /// Or with explicit return:
    /// ```javascript
    /// return (input.items || input.detections || []).length;
    /// ```
    ///
    /// Or with extension invocation:
    /// ```javascript
    /// const weather = extensions.invoke('weather.ext', 'get_current', { location: 'Beijing' })
    /// return weather.temp_f || 0
    /// ```
    pub fn execute(
        &self,
        code: &str,
        input: &Value,
        output_prefix: &str,
        device_id: &str,
        timestamp: i64,
        extension_registry: Option<&Arc<ExtensionRegistry>>,
        mode: crate::automation::transform::TransformExecutionMode,
    ) -> Result<JsTransformOutput> {
        // Offload synchronous Boa JS evaluation onto Tokio's blocking pool
        // gated by `BOA_SEMAPHORE` when running on a multi-threaded Tokio
        // runtime, so CPU-bound/hostile JS cannot starve async worker threads.
        if let Ok(handle) = tokio::runtime::Handle::try_current()
            && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        {
            let code = code.to_string();
            let input = input.clone();
            let output_prefix = output_prefix.to_string();
            let device_id = device_id.to_string();
            let ext = extension_registry.cloned();
            return tokio::task::block_in_place(|| {
                handle.block_on(Self::execute_async(
                    code,
                    input,
                    output_prefix,
                    device_id,
                    timestamp,
                    ext,
                    mode,
                ))
            });
        }

        Self::execute_sync(
            code,
            input,
            output_prefix,
            device_id,
            timestamp,
            extension_registry,
            mode,
            false,
            tokio::runtime::Handle::try_current().ok(),
            InvokeGuardrails::from_env(),
        )
    }

    /// Async entry point that acquires a bounded `BOA_SEMAPHORE` permit and
    /// runs Boa JS evaluation inside `tokio::task::spawn_blocking`.
    pub async fn execute_async(
        code: String,
        input: Value,
        output_prefix: String,
        device_id: String,
        timestamp: i64,
        extension_registry: Option<Arc<ExtensionRegistry>>,
        mode: crate::automation::transform::TransformExecutionMode,
    ) -> Result<JsTransformOutput> {
        Self::execute_async_with_guardrails(
            code,
            input,
            output_prefix,
            device_id,
            timestamp,
            extension_registry,
            mode,
            InvokeGuardrails::from_env(),
        )
        .await
    }

    pub(crate) async fn execute_async_with_guardrails(
        code: String,
        input: Value,
        output_prefix: String,
        device_id: String,
        timestamp: i64,
        extension_registry: Option<Arc<ExtensionRegistry>>,
        mode: crate::automation::transform::TransformExecutionMode,
        guardrails: InvokeGuardrails,
    ) -> Result<JsTransformOutput> {
        let _permit = boa_semaphore().clone().acquire_owned().await.map_err(|_| {
            AutomationError::TransformError {
                operation: "JsTransform".to_string(),
                message: "JS executor semaphore closed".to_string(),
            }
        })?;
        // Capture Tokio handle BEFORE entering spawn_blocking (blocking pool threads
        // do not have an entered runtime context, so Handle::try_current() returns Err there).
        let runtime_handle = tokio::runtime::Handle::try_current().ok();

        tokio::task::spawn_blocking(move || {
            Self::execute_sync(
                &code,
                &input,
                &output_prefix,
                &device_id,
                timestamp,
                extension_registry.as_ref(),
                mode,
                true,
                runtime_handle,
                guardrails,
            )
        })
        .await
        .map_err(|e| AutomationError::TransformError {
            operation: "JsTransform".to_string(),
            message: format!("JavaScript execution task failed: {}", e),
        })?
    }

    fn execute_sync(
        code: &str,
        input: &Value,
        output_prefix: &str,
        device_id: &str,
        timestamp: i64,
        extension_registry: Option<&Arc<ExtensionRegistry>>,
        mode: crate::automation::transform::TransformExecutionMode,
        on_blocking_thread: bool,
        runtime_handle: Option<tokio::runtime::Handle>,
        guardrails: InvokeGuardrails,
    ) -> Result<JsTransformOutput> {
        use boa_engine::{
            JsNativeError, JsValue, Source, context::Context, js_string,
            object::FunctionObjectBuilder,
        };

        // Create Boa context
        let mut context = Context::default();
        // [watchdog] Bound both loop iterations and recursion depth so
        // hostile/nonterminating scripts abort promptly without starving
        // the blocking pool or blowing the thread stack.
        context
            .runtime_limits_mut()
            .set_loop_iteration_limit(BOA_LOOP_ITERATION_LIMIT);
        context
            .runtime_limits_mut()
            .set_recursion_limit(BOA_RECURSION_LIMIT);

        // Inject input data as JSON
        let input_json =
            serde_json::to_string(input).map_err(|e| AutomationError::TransformError {
                operation: "JsTransform".to_string(),
                message: format!("Failed to serialize input: {}", e),
            })?;

        // Define the input variable with auto-unwrap:
        // If input is a single-key object like {"value": 42} or {"temperature": 23.5},
        // auto-unwrap to the scalar so `return input * 2` works naturally.
        // The full object remains accessible as `input_raw`.
        let unwrap_code = if let Some(obj) = input.as_object() {
            if obj.len() == 1 {
                if let Some(key) = obj.keys().next() {
                    // Single-key object: unwrap it
                    // e.g. {"value": 42} → input = 42 (auto-unwrapped)
                    // Multi-key objects like {"temperature": 25, "humidity": 60} stay as-is
                    // Key must be a JS string literal — raw embed broke on quotes/CJK escapes.
                    format!(
                        "var __obj = {}; var input = __obj[{}];",
                        input_json,
                        js_string_literal(key)
                    )
                } else {
                    format!("var input = {};", input_json)
                }
            } else {
                format!("var input = {};", input_json)
            }
        } else {
            // Input is already a scalar (number, string, etc.)
            format!("var input = {};", input_json)
        };
        context
            .eval(Source::from_bytes(unwrap_code.as_bytes()))
            .map_err(|e| AutomationError::TransformError {
                operation: "JsTransform".to_string(),
                message: format!("Failed to set input: {}", e),
            })?;

        // Define input_raw as the full input object (never auto-unwrapped)
        let raw_code = format!("var input_raw = {};", input_json);
        context
            .eval(Source::from_bytes(raw_code.as_bytes()))
            .map_err(|e| AutomationError::TransformError {
                operation: "JsTransform".to_string(),
                message: format!("Failed to set input_raw: {}", e),
            })?;

        // Expose triggering device_id so device_type/global transforms can tag records per physical device.
        let device_id_code = format!("var __deviceId = {};", js_string_literal(device_id));
        context
            .eval(Source::from_bytes(device_id_code.as_bytes()))
            .map_err(|e| AutomationError::TransformError {
                operation: "JsTransform".to_string(),
                message: format!("Failed to set __deviceId: {}", e),
            })?;

        // Extract image data: search for the first large string value that looks like image data.
        // Device metrics may arrive under any key name (values.image, image, photo, picture, etc.)
        // so we scan all string values and pick the first one that looks like base64 image data.
        // Updated to handle URL-based image storage (/api/images/...) - reads files and converts to base64.
        let image_b64_string = resolve_image_data(input);
        let mut image_b64 = image_b64_string.as_str();
        // Strip data URI prefix (e.g., "data:image/jpeg;base64,") if present
        if let Some(comma_pos) = image_b64.find(',')
            && image_b64.starts_with("data:")
            && comma_pos < 50
        {
            image_b64 = &image_b64[comma_pos + 1..];
        }

        let image_json = serde_json::to_string(image_b64).unwrap_or_else(|_| "\"\"".to_string());
        tracing::info!(
            device_id = %device_id,
            image_b64_len = image_b64.len(),
            input_keys = ?input.as_object().map(|o| o.keys().take(10).collect::<Vec<_>>()),
            "Transform image data extraction"
        );
        let img_inject = format!("var __imageData = {};", image_json);
        context
            .eval(Source::from_bytes(img_inject.as_bytes()))
            .map_err(|e| AutomationError::TransformError {
                operation: "JsTransform".to_string(),
                message: format!("Failed to set __imageData: {}", e),
            })?;

        if let Some((w, h)) = extract_image_dimensions(image_b64) {
            let meta_code = format!("var imageMeta = {{ width: {}, height: {} }};", w, h);
            context
                .eval(Source::from_bytes(meta_code.as_bytes()))
                .map_err(|e| AutomationError::TransformError {
                    operation: "JsTransform".to_string(),
                    message: format!("Failed to set imageMeta: {}", e),
                })?;
        } else {
            context
                .eval(Source::from_bytes(b"var imageMeta = null;"))
                .map_err(|e| AutomationError::TransformError {
                    operation: "JsTransform".to_string(),
                    message: format!("Failed to set imageMeta: {}", e),
                })?;
        }

        // DRY-RUN: extensions must NOT execute — an extension may perform
        // HTTP calls, device writes, message sends or file writes, which
        // would make a "test" side-effecting. Install a host-backed stub
        // that (1) sets a Rust AtomicBool when invoke is called and
        // (2) throws a catchable marker. The flag is read after the
        // script finishes so a user `catch` that returns a value cannot
        // hide the blocked invoke as a clean verified success.
        let extension_invoke_blocked = Arc::new(AtomicBool::new(false));
        if matches!(
            mode,
            crate::automation::transform::TransformExecutionMode::DryRun
        ) {
            let flag = extension_invoke_blocked.clone();
            // SAFETY: captures are Arc<AtomicBool> only — not GC-traceable.
            let invoke_fn = unsafe {
                boa_engine::NativeFunction::from_closure(move |_this, _args, _ctx| {
                    flag.store(true, Ordering::SeqCst);
                    Err(JsNativeError::error()
                        .with_message(
                            "NEOMIND_DRYRUN_EXTENSION_BLOCKED: extension invocation is blocked in dry-run",
                        )
                        .into())
                })
            };
            let invoke_fn_obj = FunctionObjectBuilder::new(context.realm(), invoke_fn)
                .name("invoke")
                .length(3)
                .build();
            context
                .register_global_property(
                    js_string!("__neomind_dryrun_invoke__"),
                    invoke_fn_obj,
                    boa_engine::property::Attribute::default(),
                )
                .map_err(|e| AutomationError::TransformError {
                    operation: "JsTransform".to_string(),
                    message: format!("Failed to register dry-run extension stub: {}", e),
                })?;
            context
                .eval(Source::from_bytes(
                    b"const extensions = { invoke: __neomind_dryrun_invoke__ };",
                ))
                .map_err(|e| AutomationError::TransformError {
                    operation: "JsTransform".to_string(),
                    message: format!("Failed to install dry-run extension stub: {}", e),
                })?;
        }

        // Live synchronous bridge for `extensions.invoke(ext_id, command, params)`.
        // Executes on-demand only when JS actually evaluates the call, enabling
        // conditional multi-model chaining (`if`/`for`), dynamic params/ROIs, and
        // repeated calls to the same `(ext_id, command)` without key collisions.
        if let Some(registry) = extension_registry.filter(|_| {
            !matches!(
                mode,
                crate::automation::transform::TransformExecutionMode::DryRun
            )
        }) {
            let registry = registry.clone();
            let call_count = Arc::new(AtomicUsize::new(0));
            let started_at = Instant::now();

            // SAFETY: captures contain only Arc/Handle/Copy Rust values — nothing GC-traceable.
            let invoke_fn = unsafe {
                boa_engine::NativeFunction::from_closure(
                    move |_this, args: &[JsValue], ctx: &mut Context| {
                        let ext_id = args
                            .first()
                            .and_then(|v| v.as_string())
                            .map(|s| s.to_std_string_escaped())
                            .unwrap_or_default();
                        let command = args
                            .get(1)
                            .and_then(|v| v.as_string())
                            .map(|s| s.to_std_string_escaped())
                            .unwrap_or_default();
                        if ext_id.trim().is_empty() || command.trim().is_empty() {
                            return json_to_js_value(
                                &serde_json::json!({
                                    "error": "extensions.invoke requires non-empty (extension_id, command, [params])"
                                }),
                                ctx,
                            );
                        }

                        let params_val = match args.get(2) {
                            None => serde_json::json!({}),
                            Some(v) if v.is_undefined() || v.is_null() => serde_json::json!({}),
                            Some(v) => {
                                if let Some(s) = v.as_string() {
                                    let raw = s.to_std_string_escaped();
                                    serde_json::from_str::<Value>(&raw)
                                        .unwrap_or_else(|_| serde_json::json!({}))
                                } else {
                                    match v.to_json(ctx) {
                                        Ok(Some(json_val)) => json_val,
                                        Ok(None) => serde_json::json!({}),
                                        Err(e) => {
                                            return json_to_js_value(
                                                &serde_json::json!({
                                                    "error": format!("Invalid extension invoke params: {e}")
                                                }),
                                                ctx,
                                            );
                                        }
                                    }
                                }
                            }
                        };

                        let prev = call_count.fetch_add(1, Ordering::SeqCst);
                        if prev >= guardrails.max_calls {
                            tracing::warn!(
                                extension_id = %ext_id,
                                command = %command,
                                max_calls = guardrails.max_calls,
                                "Transform extension invoke blocked: call limit exceeded"
                            );
                            return json_to_js_value(
                                &serde_json::json!({
                                    "error": format!(
                                        "Extension call limit exceeded (max {} calls per transform)",
                                        guardrails.max_calls
                                    )
                                }),
                                ctx,
                            );
                        }

                        let remaining =
                            guardrails.total_budget.saturating_sub(started_at.elapsed());
                        if remaining.is_zero() {
                            tracing::warn!(
                                extension_id = %ext_id,
                                command = %command,
                                budget_secs = guardrails.total_budget.as_secs(),
                                "Transform extension invoke blocked: total budget exceeded"
                            );
                            return json_to_js_value(
                                &serde_json::json!({
                                    "error": format!(
                                        "Extension total invoke budget exceeded ({}s)",
                                        guardrails.total_budget.as_secs()
                                    )
                                }),
                                ctx,
                            );
                        }

                        let effective_timeout = guardrails.per_call_timeout.min(remaining);
                        let result_val = if let Some(handle) = runtime_handle.as_ref() {
                            tracing::info!(
                                call_index = prev + 1,
                                extension_id = %ext_id,
                                command = %command,
                                timeout_ms = effective_timeout.as_millis() as u64,
                                params_keys = ?params_val
                                    .as_object()
                                    .map(|o| o.keys().collect::<Vec<_>>())
                                    .unwrap_or_default(),
                                "Executing live extension invoke from Transform JS"
                            );
                            let fut = tokio::time::timeout(
                                effective_timeout,
                                registry.execute_command(&ext_id, &command, &params_val),
                            );
                            let outcome = if on_blocking_thread {
                                Some(handle.block_on(fut))
                            } else if handle.runtime_flavor()
                                == tokio::runtime::RuntimeFlavor::MultiThread
                            {
                                Some(tokio::task::block_in_place(|| handle.block_on(fut)))
                            } else {
                                None
                            };

                            match outcome {
                                Some(Ok(Ok(val))) => val,
                                Some(Ok(Err(e))) => {
                                    tracing::warn!(
                                        extension_id = %ext_id,
                                        command = %command,
                                        error = %e,
                                        "Transform live extension invoke failed"
                                    );
                                    serde_json::json!({ "error": e.to_string() })
                                }
                                Some(Err(_)) => {
                                    let secs = effective_timeout.as_secs().max(1);
                                    tracing::warn!(
                                        extension_id = %ext_id,
                                        command = %command,
                                        timeout_secs = secs,
                                        "Transform live extension invoke timed out"
                                    );
                                    serde_json::json!({
                                        "error": format!("Extension call timed out after {secs}s")
                                    })
                                }
                                None => serde_json::json!({
                                    "error": "extensions.invoke requires async or multi-threaded transform execution"
                                }),
                            }
                        } else {
                            serde_json::json!({
                                "error": "extensions.invoke requires an active Tokio runtime"
                            })
                        };

                        json_to_js_value(&result_val, ctx)
                    },
                )
            };

            let invoke_fn_obj = FunctionObjectBuilder::new(context.realm(), invoke_fn)
                .name("invoke")
                .length(3)
                .build();

            context
                .register_global_property(
                    js_string!("__extensions_invoke__"),
                    invoke_fn_obj,
                    boa_engine::property::Attribute::default(),
                )
                .map_err(|e| AutomationError::TransformError {
                    operation: "JsTransform".to_string(),
                    message: format!("Failed to register __extensions_invoke__ function: {}", e),
                })?;

            context
                .eval(Source::from_bytes(
                    b"const extensions = { invoke: __extensions_invoke__ };",
                ))
                .map_err(|e| AutomationError::TransformError {
                    operation: "JsTransform".to_string(),
                    message: format!("Failed to create extensions object: {}", e),
                })?;
        }

        // Wrap user code in a function to allow `return` statements
        let wrapped_code = format!("(function() {{\n{}\n}})()", code);

        // Execute the transformation code
        let result = match context.eval(Source::from_bytes(wrapped_code.as_bytes())) {
            Ok(v) => v,
            Err(e) => {
                // Host AtomicBool is authoritative — not the JS error string.
                // An uncaught stub throw and a user rethrow after invoke both
                // set the flag; a forged marker string without invoke does not.
                if extension_invoke_blocked.load(Ordering::SeqCst) {
                    return Err(AutomationError::DryRunExtensionBlocked);
                }
                return Err(AutomationError::TransformError {
                    operation: "JsTransform".to_string(),
                    message: format!("JavaScript execution error: {}", e),
                });
            }
        };

        // Convert result to Value
        let executor = JsTransformExecutor::new();
        let result_value = executor.js_value_to_json(result, &mut context)?;

        tracing::info!(
            device_id = %device_id,
            output_prefix = %output_prefix,
            result_type = %result_value.to_string().chars().take(50).collect::<String>(),
            "Transform JS execution result"
        );

        // Convert result to metrics
        let dropped_null_keys = collect_dropped_null_keys(&result_value);
        let metrics =
            executor.json_to_metrics(&result_value, output_prefix, device_id, timestamp)?;
        tracing::info!(
            device_id = %device_id,
            metric_count = metrics.len(),
            "Transform produced metrics"
        );
        Ok(JsTransformOutput {
            metrics,
            extension_invoke_blocked: extension_invoke_blocked.load(Ordering::SeqCst),
            dropped_null_keys,
        })
    }
}
impl JsTransformExecutor {
    /// Convert Boa value to JSON Value
    pub(crate) fn js_value_to_json(
        &self,
        value: boa_engine::JsValue,
        context: &mut boa_engine::context::Context,
    ) -> Result<Value> {
        // Try to convert to JSON representation using Boa's to_json method
        // Note: to_json requires a context reference and returns serde_json::Value directly
        let json_value = value
            .to_json(context)
            .map_err(|e| AutomationError::TransformError {
                operation: "JsTransform".to_string(),
                message: format!("Failed to convert JS value to JSON: {}", e),
            })?;

        Ok(json_value.unwrap_or(serde_json::Value::Null))
    }
}
impl JsTransformExecutor {
    /// Convert JSON result to vector of metrics
    ///
    /// Uses dot notation for namespacing: user returns {count: 5, fish: 3}
    /// becomes metrics: "transform.count", "transform.fish"
    pub(crate) fn json_to_metrics(
        &self,
        value: &Value,
        output_prefix: &str,
        device_id: &str,
        timestamp: i64,
    ) -> Result<Vec<TransformedMetric>> {
        let mut metrics = Vec::new();

        match value {
            // Object: create one metric per key with dot notation namespace
            Value::Object(obj) => {
                for (key, val) in obj.iter() {
                    let metric_name = format!("{}.{}", output_prefix, key);

                    // Convert value to MetricValue, preserving JSON types for arrays/objects.
                    // Null fields emit NO metric: a fake 0 here would read as a
                    // real reading downstream (the rule value cache keeps raw
                    // f64s and ignores quality).
                    let metric_value = match val {
                        Value::Number(n) => {
                            if let Some(f) = n.as_f64() {
                                MetricValue::Float(f)
                            } else if let Some(i) = n.as_i64() {
                                MetricValue::Integer(i)
                            } else {
                                MetricValue::Float(0.0)
                            }
                        }
                        Value::String(s) => MetricValue::String(s.clone()),
                        Value::Bool(b) => MetricValue::Boolean(*b),
                        Value::Array(_) | Value::Object(_) => {
                            // Preserve arrays and objects as JSON
                            MetricValue::Json(val.clone())
                        }
                        Value::Null => continue,
                    };

                    tracing::debug!(
                        "Transform generated metric: {} = {} (device: {})",
                        metric_name,
                        // Truncate for logging
                        match &metric_value {
                            MetricValue::Json(j) => {
                                serde_json::to_string(j)
                                    .unwrap_or_default()
                                    .chars()
                                    .take(100)
                                    .collect::<String>()
                            }
                            _ => format!("{:?}", metric_value),
                        },
                        device_id
                    );

                    metrics.push(TransformedMetric {
                        device_id: device_id.to_string(),
                        transform_id: None,
                        metric: metric_name,
                        value: metric_value,
                        timestamp,
                        quality: Some(1.0),
                    });
                }
            }

            // Array: create indexed metrics
            Value::Array(arr) => {
                for (index, val) in arr.iter().enumerate() {
                    let metric_name = format!("{}.{}", output_prefix, index);

                    let metric_value = match val {
                        Value::Number(n) => {
                            if let Some(f) = n.as_f64() {
                                MetricValue::Float(f)
                            } else if let Some(i) = n.as_i64() {
                                MetricValue::Integer(i)
                            } else {
                                MetricValue::Float(0.0)
                            }
                        }
                        Value::String(s) => MetricValue::String(s.clone()),
                        Value::Bool(b) => MetricValue::Boolean(*b),
                        Value::Array(_) | Value::Object(_) => MetricValue::Json(val.clone()),
                        Value::Null => continue,
                    };

                    metrics.push(TransformedMetric {
                        device_id: device_id.to_string(),
                        transform_id: None,
                        metric: metric_name,
                        value: metric_value,
                        timestamp,
                        quality: Some(1.0),
                    });
                }
            }

            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    metrics.push(TransformedMetric {
                        device_id: device_id.to_string(),
                        transform_id: None,
                        metric: output_prefix.to_string(),
                        value: MetricValue::Float(f),
                        timestamp,
                        quality: Some(1.0),
                    });
                } else if let Some(i) = n.as_i64() {
                    metrics.push(TransformedMetric {
                        device_id: device_id.to_string(),
                        transform_id: None,
                        metric: output_prefix.to_string(),
                        value: MetricValue::Integer(i),
                        timestamp,
                        quality: Some(1.0),
                    });
                }
            }

            Value::String(s) => {
                metrics.push(TransformedMetric {
                    device_id: device_id.to_string(),
                    transform_id: None,
                    metric: output_prefix.to_string(),
                    value: MetricValue::String(s.clone()),
                    timestamp,
                    quality: Some(1.0),
                });
            }

            Value::Bool(b) => {
                metrics.push(TransformedMetric {
                    device_id: device_id.to_string(),
                    transform_id: None,
                    metric: output_prefix.to_string(),
                    value: MetricValue::Boolean(*b),
                    timestamp,
                    quality: Some(1.0),
                });
            }

            // Top-level null/undefined (js_value_to_json maps JS undefined to
            // Null): the transform produced NO output. A placeholder 0/quality-0
            // metric here wrote a false zero into telemetry and the rule value
            // cache; the caller records an explicit "no output" warning instead.
            Value::Null => {}
        }

        Ok(metrics)
    }
}

/// Keys (or root return sentinel) whose JSON value was `null` (including JS
/// `NaN`/`undefined`), which `json_to_metrics` omits from emitted metrics.
fn collect_dropped_null_keys(value: &Value) -> Vec<String> {
    match value {
        Value::Object(obj) => obj
            .iter()
            .filter(|(_, v)| v.is_null())
            .map(|(k, _)| k.clone())
            .collect(),
        Value::Null => vec!["<return value>".to_string()],
        _ => Vec::new(),
    }
}

impl Default for JsTransformExecutor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod unicode_safety_tests {
    use super::js_string_literal;

    #[test]
    fn js_string_literal_escapes_quotes_and_backslash() {
        assert_eq!(js_string_literal("plain"), "\"plain\"");
        assert_eq!(js_string_literal("a'b"), "\"a'b\"");
        assert_eq!(js_string_literal("a\"b"), "\"a\\\"b\"");
        assert_eq!(js_string_literal("a\\b"), "\"a\\\\b\"");
        // Generated unwrap must be valid JS property access.
        let key = "temp'ure";
        let code = format!(
            "var __obj = {}; var input = __obj[{}];",
            r#"{"temp'ure": 1}"#,
            js_string_literal(key)
        );
        assert!(code.contains(r#"__obj["temp'ure"]"#), "code={code}");
        assert!(!code.contains("__obj['temp'ure']"));
    }
}

#[cfg(test)]
mod live_invoke_tests {
    use super::{InvokeGuardrails, JsTransformExecutor};
    use crate::automation::transform::TransformExecutionMode;
    use neomind_core::event::MetricValue;
    use neomind_core::extension::registry::ExtensionRegistry;
    use neomind_core::extension::system::{
        DynExtension, Extension, ExtensionCommand, ExtensionMetadata, MetricDefinition,
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct RecordingVisionExt {
        meta: ExtensionMetadata,
        calls: Arc<Mutex<Vec<(String, Value)>>>,
        fail_msg: Option<String>,
    }

    #[async_trait::async_trait]
    impl Extension for RecordingVisionExt {
        fn metadata(&self) -> &ExtensionMetadata {
            &self.meta
        }

        fn metrics(&self) -> Vec<MetricDefinition> {
            vec![]
        }

        fn commands(&self) -> Vec<ExtensionCommand> {
            vec![ExtensionCommand {
                name: "infer".to_string(),
                display_name: "Infer".to_string(),
                description: "Mock vision inference command".to_string(),
                payload_template: String::new(),
                parameters: Vec::new(),
                fixed_values: std::collections::HashMap::new(),
                samples: Vec::new(),
                parameter_groups: Vec::new(),
                ai_exposed: true,
                effect: Some(neomind_core::extension::system::CommandEffect::ReadOnly),
                replay_safety: Some(neomind_core::extension::system::CommandReplaySafety::Safe),
                execution: Some(neomind_core::extension::system::CommandExecutionKind::Immediate),
            }]
        }

        async fn execute_command(
            &self,
            command: &str,
            args: &Value,
        ) -> neomind_core::extension::system::Result<Value> {
            self.calls
                .lock()
                .unwrap()
                .push((command.to_string(), args.clone()));
            if let Some(ref msg) = self.fail_msg {
                return Err(
                    neomind_core::extension::system::ExtensionError::ExecutionFailed(msg.clone()),
                );
            }
            let task = args.get("task").and_then(Value::as_str).unwrap_or("");
            match task {
                "open_detect" => {
                    let has_hit = args
                        .get("prompts")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .contains("meter");
                    if has_hit {
                        Ok(json!({
                            "skipped": false,
                            "count": 1,
                            "image_size": [100, 200],
                            "detections": [{ "label": "meter", "confidence": 0.9, "bbox": [10, 20, 40, 60] }]
                        }))
                    } else {
                        Ok(json!({ "skipped": false, "count": 0, "detections": [] }))
                    }
                }
                "ocr" => Ok(json!({ "skipped": false, "text": "TEMP 42.5C" })),
                "decision" => Ok(json!({
                    "skipped": false,
                    "triggered": true,
                    "certainty": 0.88,
                    "primary_value": true
                })),
                _ => Ok(json!({ "echo_task": task, "n": self.calls.lock().unwrap().len() })),
            }
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    async fn make_registry(
        ext_id: &str,
        fail_msg: Option<&str>,
    ) -> (Arc<ExtensionRegistry>, Arc<Mutex<Vec<(String, Value)>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let registry = Arc::new(ExtensionRegistry::new());
        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(RecordingVisionExt {
            meta: ExtensionMetadata::new(ext_id, ext_id, "1.0.0"),
            calls: calls.clone(),
            fail_msg: fail_msg.map(str::to_string),
        })));
        registry.register(ext_id.to_string(), ext).await.unwrap();
        (registry, calls)
    }

    #[tokio::test]
    async fn live_invoke_conditional_multi_model_chaining_and_dynamic_args() {
        let (registry, calls) = make_registry("vision-hub-chain", None).await;
        let code = r#"
            const det = extensions.invoke('vision-hub-chain', 'infer', {
                image: __imageData,
                task: 'open_detect',
                prompts: input_raw.prompts,
                save: false
            });
            if (!det || det.count === 0) return { stage: 'empty', calls_seen: 1 };
            const d = det.detections[0];
            const W = det.image_size[0], H = det.image_size[1];
            const b = d.bbox;
            const roi = [[b[0]/W, b[1]/H], [(b[0]+b[2])/W, b[1]/H], [(b[0]+b[2])/W, (b[1]+b[3])/H], [b[0]/W, (b[1]+b[3])/H]];
            const ocr = extensions.invoke('vision-hub-chain', 'infer', {
                image: __imageData,
                task: 'ocr',
                roi: JSON.stringify(roi),
                roi_mode: 'crop'
            });
            const dec = extensions.invoke('vision-hub-chain', 'infer', {
                image: __imageData,
                task: 'decision',
                instructions: '检查(区域){1}'
            });
            return {
                stage: 'chained',
                ocr_text: ocr.text,
                hazard: (dec.triggered && dec.certainty >= 0.7) ? 1 : 0
            };
        "#;

        // 1) Empty frame: conditional branch skips stage 2 & 3 (only 1 call executed)
        let out_empty = JsTransformExecutor::execute_async(
            code.to_string(),
            json!({ "prompts": "cat", "image": "data:image/jpeg;base64,AAAA" }),
            "vh".to_string(),
            "cam-01".to_string(),
            100,
            Some(registry.clone()),
            TransformExecutionMode::Production,
        )
        .await
        .expect("empty frame transform");
        assert_eq!(calls.lock().unwrap().len(), 1);
        let stage_empty = out_empty
            .metrics
            .iter()
            .find(|m| m.metric == "vh.stage")
            .unwrap();
        assert_eq!(stage_empty.value, MetricValue::String("empty".to_string()));

        // 2) Hit frame: all 3 calls execute sequentially with dynamic ROI and special chars
        calls.lock().unwrap().clear();
        let out_hit = JsTransformExecutor::execute_async(
            code.to_string(),
            json!({ "prompts": "person, meter", "image": "data:image/jpeg;base64,BBBB" }),
            "vh".to_string(),
            "cam-02".to_string(),
            200,
            Some(registry),
            TransformExecutionMode::Production,
        )
        .await
        .expect("hit frame transform");

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 3, "expected 3 chained calls: {recorded:?}");
        assert_eq!(recorded[0].1["task"], "open_detect");
        assert_eq!(recorded[1].1["task"], "ocr");
        let roi_parsed: Value =
            serde_json::from_str(recorded[1].1["roi"].as_str().expect("roi string")).unwrap();
        assert_eq!(
            roi_parsed,
            json!([[0.1, 0.1], [0.5, 0.1], [0.5, 0.4], [0.1, 0.4]])
        );
        assert_eq!(recorded[2].1["task"], "decision");
        assert_eq!(recorded[2].1["instructions"], "检查(区域){1}");

        assert_eq!(
            out_hit
                .metrics
                .iter()
                .find(|m| m.metric == "vh.ocr_text")
                .unwrap()
                .value,
            MetricValue::String("TEMP 42.5C".to_string())
        );
        assert_eq!(
            out_hit
                .metrics
                .iter()
                .find(|m| m.metric == "vh.hazard")
                .unwrap()
                .value,
            MetricValue::Float(1.0)
        );
    }

    #[tokio::test]
    async fn live_invoke_enforces_max_call_limit() {
        let (registry, calls) = make_registry("vision-hub-limit", None).await;
        let code = r#"
            let ok = 0;
            let blocked = 0;
            for (let i = 0; i < 10; i++) {
                const r = extensions.invoke('vision-hub-limit', 'infer', { task: 'ping' });
                if (r && r.error && r.error.includes('limit exceeded')) blocked++;
                else ok++;
            }
            return { ok, blocked };
        "#;
        let out = JsTransformExecutor::execute_async_with_guardrails(
            code.to_string(),
            json!({ "k": 1 }),
            "vh".to_string(),
            "cam-03".to_string(),
            300,
            Some(registry),
            TransformExecutionMode::Production,
            InvokeGuardrails {
                per_call_timeout: Duration::from_secs(5),
                total_budget: Duration::from_secs(10),
                max_calls: 8,
            },
        )
        .await
        .expect("call limit transform");
        assert_eq!(calls.lock().unwrap().len(), 8);
        assert_eq!(
            out.metrics
                .iter()
                .find(|m| m.metric == "vh.ok")
                .unwrap()
                .value,
            MetricValue::Float(8.0)
        );
        assert_eq!(
            out.metrics
                .iter()
                .find(|m| m.metric == "vh.blocked")
                .unwrap()
                .value,
            MetricValue::Float(2.0)
        );
    }

    #[tokio::test]
    async fn live_invoke_handles_cjk_extension_id_and_error_result() {
        let (registry, calls) = make_registry("视觉扩展", Some("model offline")).await;
        let code = r#"
            const r = extensions.invoke('视觉扩展', 'infer', { note: '测试{1}(ok)' });
            return { err: (r && r.error) ? r.error : '' };
        "#;
        let out = JsTransformExecutor::execute_async(
            code.to_string(),
            json!({ "x": 1 }),
            "vh".to_string(),
            "cam-04".to_string(),
            400,
            Some(registry),
            TransformExecutionMode::Production,
        )
        .await
        .expect("cjk error transform");
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(calls.lock().unwrap()[0].1["note"], "测试{1}(ok)");
        let err_val = &out
            .metrics
            .iter()
            .find(|m| m.metric == "vh.err")
            .unwrap()
            .value;
        match err_val {
            MetricValue::String(s) => assert!(s.contains("model offline"), "got: {s}"),
            other => panic!("expected string error metric, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod syntax_check_tests {
    use super::JsTransformExecutor;

    /// 2026-11-17 CLI feedback audit: `function transform(` was accepted at
    /// create with a success response. check_syntax must reject broken
    /// shapes while accepting real transforms — compile-only.
    #[test]
    fn broken_js_is_rejected_and_valid_js_passes() {
        for bad in ["function transform(", "const x = ;", "return {{{", "if ( {"] {
            assert!(
                JsTransformExecutor::check_syntax(bad).is_err(),
                "broken code must be rejected: {bad:?}"
            );
        }
        for good in [
            "return input * 2;",
            "const c = input_raw.temperature; return c * 1.8 + 32;",
            "",
        ] {
            assert!(
                JsTransformExecutor::check_syntax(good).is_ok(),
                "valid code must pass: {good:?}"
            );
        }
    }

    /// Compile-only: a runtime error is NOT a syntax error — the body never
    /// executes during the check (execution honesty is the engine's job).
    #[test]
    fn check_syntax_does_not_execute_the_body() {
        let runtime_error_only = "undefined_function_call(input); return 1;";
        assert!(JsTransformExecutor::check_syntax(runtime_error_only).is_ok());
    }

    #[test]
    fn execute_injects_device_id_global() {
        let executor = JsTransformExecutor::new();
        let out = executor
            .execute(
                "return { direct: __deviceId, via_global: globalThis.__deviceId };",
                &serde_json::json!({ "ok": true }),
                "vision",
                "cam-'wh'-01",
                123456,
                None,
                crate::automation::transform::TransformExecutionMode::Production,
            )
            .expect("js execute with __deviceId");
        let direct = out
            .metrics
            .iter()
            .find(|m| m.metric == "vision.direct")
            .expect("vision.direct metric");
        let via_global = out
            .metrics
            .iter()
            .find(|m| m.metric == "vision.via_global")
            .expect("vision.via_global metric");
        assert_eq!(
            direct.value,
            super::MetricValue::String("cam-'wh'-01".to_string())
        );
        assert_eq!(
            via_global.value,
            super::MetricValue::String("cam-'wh'-01".to_string())
        );
    }
}
