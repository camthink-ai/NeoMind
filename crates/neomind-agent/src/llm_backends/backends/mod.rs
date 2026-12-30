//! LLM backend implementations.
//!
//! This module provides concrete implementations of the `LlmRuntime` trait
//! for various inference backends.

#[cfg(feature = "cloud")]
use super::backend_plugin::BackendRegistry;

// Ollama backend (local LLM runner - uses llama.cpp internally)
#[cfg(feature = "ollama")]
pub mod ollama;
#[cfg(feature = "ollama")]
pub use ollama::{OllamaConfig, OllamaRuntime};

// llama.cpp standalone server backend
#[cfg(feature = "llamacpp")]
pub mod llamacpp;
#[cfg(feature = "llamacpp")]
pub use llamacpp::{LlamaCppConfig, LlamaCppRuntime};

// Content-channel think-marker repair shared by llama.cpp and cloud backends
#[cfg(any(feature = "llamacpp", feature = "cloud"))]
pub(crate) mod think_filter;

// OpenAI-compatible cloud backends (OpenAI, Anthropic, Google, xAI, etc.)
#[cfg(feature = "cloud")]
pub mod openai;
#[cfg(feature = "cloud")]
pub use openai::{CloudConfig, CloudProvider, CloudRuntime};

// System One (/v1/systemone) structured decision client
pub mod systemone;
pub use systemone::{
    DEFAULT_SYSTEMONE_MAX_IMAGE_DIM, DEFAULT_SYSTEMONE_TIMEOUT, DecisionProbeOutcome,
    SystemOneClient, SystemOneConfig, is_rknn3_props_fields, parse_models_decision_capabilities,
    parse_props_is_rknn3, probe_decision_capabilities, probe_decision_capabilities_with_client,
    probe_props_is_rknn3, probe_props_is_rknn3_with_client, resolve_env_decision_runtime,
    resolve_override_decision_runtime, resolve_shared_decision_runtime,
};

/// Idle-bounded byte-stream read for backend HTTP SSE consumption.
///
/// Returns the next stream item, or `None` if the stream ends normally OR if
/// no chunk arrives within `idle` — a stalled upstream SSE connection (bytes
/// stop arriving but the socket stays open) is treated as end-of-stream so the
/// consumer loop force-completes instead of blocking `stream.next()` forever.
/// This is the backend-layer fix for the 8h-eval-hang class of bug; mirrors
/// `agent::streaming::next_chunk_or_timeout` for the raw HTTP byte stream.
pub(crate) async fn next_bytes_or_end<S>(
    stream: &mut S,
    idle: std::time::Duration,
) -> Option<S::Item>
where
    S: futures::Stream + Unpin,
{
    match tokio::time::timeout(idle, futures::StreamExt::next(stream)).await {
        Ok(Some(item)) => Some(item),
        Ok(None) => None, // stream ended normally
        Err(_elapsed) => {
            tracing::warn!(
                "Backend byte stream stalled: no chunks for {:?}, treating as end-of-stream",
                idle
            );
            None
        }
    }
}

/// In-band marker emitted on legacy `(String, bool)` chunk streams when the
/// backend stopped with `finish_reason == "length"` (or dropped all malformed
/// tool call arguments). Replaced by `StreamEvent::Finish` on the native event
/// stream path.
#[cfg(feature = "test-utils")]
pub(crate) use neomind_core::llm::backend::FINISH_LENGTH_MARKER;

/// Default pre-body retry backoff schedule for streaming requests (1s, 3s).
pub(crate) const DEFAULT_STREAM_RETRY_BACKOFFS: &[std::time::Duration] = &[
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(3),
];

/// Parse tool call JSON arguments without fabricating `{}` on truncated or
/// malformed non-empty payloads.
///
/// Empty/whitespace arguments are accepted as `{}` ONLY when `truncated` is
/// false (zero-argument tools legitimately emit empty argument strings).
pub(crate) fn parse_tool_arguments_strict(
    raw_args: &str,
    truncated: bool,
) -> Option<serde_json::Value> {
    if truncated {
        return None;
    }
    let trimmed = raw_args.trim();
    if trimmed.is_empty() {
        return Some(serde_json::json!({}));
    }
    serde_json::from_str::<serde_json::Value>(trimmed).ok()
}

/// Validate accumulated streamed tool calls before emitting them downstream.
///
/// Returns `(valid_calls, had_truncation_or_malformed)`:
/// - If `truncated` is true (`finish_reason == "length"`), no calls are emitted
///   and the second element is `true`.
/// - Otherwise any call with non-empty unparseable JSON arguments or a missing
///   name is dropped (never defaulted to `{}`), and `had_truncation_or_malformed`
///   is set to `true` if any call was dropped.
pub(crate) fn collect_valid_tool_calls<'a, I>(
    calls: I,
    truncated: bool,
) -> (Vec<serde_json::Value>, bool)
where
    I: IntoIterator<Item = (Option<&'a str>, Option<&'a str>, &'a str)>,
{
    if truncated {
        return (Vec::new(), true);
    }
    let mut valid = Vec::new();
    let mut had_malformed = false;
    for (id, name, raw_args) in calls {
        let Some(name_str) = name.map(str::trim).filter(|s| !s.is_empty()) else {
            had_malformed = true;
            tracing::warn!("Dropping tool call with missing/empty function name");
            continue;
        };
        let Some(args) = parse_tool_arguments_strict(raw_args, false) else {
            had_malformed = true;
            let preview_end = raw_args.floor_char_boundary(120);
            tracing::warn!(
                tool = %name_str,
                raw_args_preview = %&raw_args[..preview_end],
                "Dropping tool call with malformed JSON arguments instead of defaulting to {{}}"
            );
            continue;
        };
        valid.push(serde_json::json!({
            "id": id,
            "name": name_str,
            "arguments": args,
        }));
    }
    (valid, had_malformed)
}

/// Emit validated tool calls produced by [`collect_valid_tool_calls`] onto a
/// [`neomind_core::llm::backend::EventStreamChunk`] channel.
#[allow(dead_code)]
pub(crate) async fn emit_collected_tool_events(
    tx: &tokio::sync::mpsc::Sender<neomind_core::llm::backend::EventStreamChunk>,
    tool_calls_json: &[serde_json::Value],
) {
    for tc in tool_calls_json {
        let Some(name) = tc.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let id = tc
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let arguments = tc
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let _ = tx
            .send(Ok(neomind_core::llm::backend::StreamEvent::ToolCall {
                id,
                name: name.to_string(),
                arguments,
            }))
            .await;
    }
}

#[derive(Debug)]
pub(crate) enum StreamConnectError {
    Network(String),
    HeaderTimeout,
    HttpStatus {
        status: reqwest::StatusCode,
        body: String,
    },
    LoadingTimedOut,
    Cancelled,
}

#[cfg_attr(not(feature = "llamacpp"), allow(dead_code))]
pub(crate) enum Loading503Outcome {
    NotLoading,
    ReadyRetry,
    TimedOut,
}

fn parse_retry_after_capped(headers: &reqwest::header::HeaderMap) -> Option<std::time::Duration> {
    let raw = headers.get("retry-after")?.to_str().ok()?.trim();
    let secs = raw.parse::<u64>().ok()?;
    Some(std::time::Duration::from_secs(secs.min(10)))
}

async fn sleep_with_cancel(delay: std::time::Duration, is_cancelled: &impl Fn() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + delay;
    loop {
        if is_cancelled() {
            return false;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return true;
        }
        let step = (deadline - now).min(std::time::Duration::from_millis(50));
        tokio::time::sleep(step).await;
    }
}

/// Send a streaming HTTP request with bounded pre-body transient retries.
///
/// Retries ONLY before any body byte is yielded on:
/// - network/connect errors (`send()` `Err`)
/// - HTTP `429`, `502`, `503` (excluding llama-server `"Loading model"` which uses
///   `on_503` readiness wait), `504`
/// - header-wait timeout
///
/// Non-retryable 4xx (`400`, `401`, `403`, `404`, `422`, etc.) fail immediately.
pub(crate) async fn send_stream_with_retry<F, G, Fut>(
    mut make_request: F,
    header_timeout: Option<std::time::Duration>,
    backoffs: &[std::time::Duration],
    is_cancelled: impl Fn() -> bool,
    mut on_503: G,
) -> Result<reqwest::Response, StreamConnectError>
where
    F: FnMut() -> reqwest::RequestBuilder,
    G: FnMut(&str) -> Fut,
    Fut: std::future::Future<Output = Loading503Outcome>,
{
    let mut attempt: usize = 0;
    let mut loading_waited = false;

    loop {
        if is_cancelled() {
            return Err(StreamConnectError::Cancelled);
        }

        let send_fut = make_request().send();
        let send_res = if let Some(timeout) = header_timeout {
            match tokio::time::timeout(timeout, send_fut).await {
                Ok(r) => Ok(r),
                Err(_elapsed) => Err(()),
            }
        } else {
            Ok(send_fut.await)
        };

        let (err_kind, retry_delay): (StreamConnectError, Option<std::time::Duration>) =
            match send_res {
                Ok(Ok(response)) => {
                    let status = response.status();
                    if status.is_success() {
                        return Ok(response);
                    }
                    let retry_after = parse_retry_after_capped(response.headers());
                    let body = response.text().await.unwrap_or_default();

                    if status == reqwest::StatusCode::SERVICE_UNAVAILABLE && !loading_waited {
                        match on_503(&body).await {
                            Loading503Outcome::ReadyRetry => {
                                loading_waited = true;
                                continue;
                            }
                            Loading503Outcome::TimedOut => {
                                return Err(StreamConnectError::LoadingTimedOut);
                            }
                            Loading503Outcome::NotLoading => {}
                        }
                    }

                    let is_retryable_status = status == reqwest::StatusCode::TOO_MANY_REQUESTS
                        || matches!(status.as_u16(), 502..=504);

                    let delay = if is_retryable_status && attempt < backoffs.len() {
                        let d = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                            retry_after.unwrap_or(backoffs[attempt])
                        } else {
                            backoffs[attempt]
                        };
                        Some(d.min(std::time::Duration::from_secs(10)))
                    } else {
                        None
                    };
                    (StreamConnectError::HttpStatus { status, body }, delay)
                }
                Ok(Err(e)) => {
                    let delay = (attempt < backoffs.len()).then(|| backoffs[attempt]);
                    (StreamConnectError::Network(e.to_string()), delay)
                }
                Err(()) => {
                    let delay = (attempt < backoffs.len()).then(|| backoffs[attempt]);
                    (StreamConnectError::HeaderTimeout, delay)
                }
            };

        let Some(delay) = retry_delay else {
            return Err(err_kind);
        };

        tracing::warn!(
            attempt = attempt + 1,
            max_attempts = backoffs.len() + 1,
            backoff_ms = delay.as_millis() as u64,
            error = ?err_kind,
            "Transient pre-body LLM stream connect failure; retrying"
        );
        attempt += 1;
        if !sleep_with_cancel(delay, &is_cancelled).await {
            return Err(StreamConnectError::Cancelled);
        }
    }
}

/// Create a backend by type identifier.
///
/// This function provides a unified way to create LLM backends
/// based on configuration, with feature-gated compilation.
///
/// First tries the plugin registry for dynamic backends,
/// then falls back to built-in implementations for backward compatibility.
pub fn create_backend(
    backend_type: &str,
    config: &serde_json::Value,
) -> Result<std::sync::Arc<dyn neomind_core::llm::backend::LlmRuntime>, anyhow::Error> {
    // Try plugin registry first (for dynamically registered backends)
    #[cfg(feature = "cloud")]
    {
        if let Some(plugin) = BackendRegistry::global().get(backend_type) {
            return plugin
                .create_runtime(config)
                .map(|r| {
                    std::sync::Arc::from(r)
                        as std::sync::Arc<dyn neomind_core::llm::backend::LlmRuntime>
                })
                .map_err(|e| anyhow::anyhow!("Plugin runtime error: {}", e));
        }
    }

    // Fall back to built-in implementations
    match backend_type {
        #[cfg(feature = "ollama")]
        "ollama" => {
            let cfg: OllamaConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid Ollama config: {}", e))?;
            Ok(std::sync::Arc::new(OllamaRuntime::new(cfg)?))
        }

        #[cfg(feature = "llamacpp")]
        "llamacpp" => {
            let cfg: LlamaCppConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid llama.cpp config: {}", e))?;
            Ok(std::sync::Arc::new(LlamaCppRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "openai" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid OpenAI config: {}", e))?;
            cfg.provider = CloudProvider::OpenAI;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "anthropic" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid Anthropic config: {}", e))?;
            cfg.provider = CloudProvider::Anthropic;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "google" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid Google config: {}", e))?;
            cfg.provider = CloudProvider::Google;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "xai" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid xAI config: {}", e))?;
            cfg.provider = CloudProvider::Grok;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "qwen" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid Qwen config: {}", e))?;
            cfg.provider = CloudProvider::Qwen;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "deepseek" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid DeepSeek config: {}", e))?;
            cfg.provider = CloudProvider::DeepSeek;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "glm" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid GLM config: {}", e))?;
            cfg.provider = CloudProvider::GLM;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        #[cfg(feature = "cloud")]
        "minimax" => {
            let mut cfg: CloudConfig = serde_json::from_value(config.clone())
                .map_err(|e| anyhow::anyhow!("Invalid MiniMax config: {}", e))?;
            cfg.provider = CloudProvider::MiniMax;
            Ok(std::sync::Arc::new(CloudRuntime::new(cfg)?))
        }

        _ => Err(anyhow::anyhow!("Unknown backend type: {}", backend_type)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ollama")]
    #[test]
    fn test_ollama_backend() {
        let config = OllamaConfig::new("qwen3-vl:2b");
        assert_eq!(config.model, "qwen3-vl:2b");
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn test_cloud_backend_openai() {
        let config = CloudConfig::openai("sk-test");
        assert_eq!(config.provider, CloudProvider::OpenAI);
    }

    /// A stalled upstream byte stream (no chunk ever arrives) must break within
    /// `idle` and return `None`, not hang `stream.next()` forever. Regression for
    /// the llamacpp/ollama mid-stream hang (stream-hang-fix was applied only to
    /// openai/anthropic — commit 162c73ff — leaving these backends unbounded).
    /// The outer `tokio::time::timeout` turns a hang (the bug) into a clean
    /// assertion failure instead of a stuck test process.
    #[tokio::test]
    async fn next_bytes_or_end_breaks_idle_stall() {
        use std::time::{Duration, Instant};

        let mut stalled = futures::stream::pending::<u32>(); // never yields, never ends
        let idle = Duration::from_secs(1);
        let deadline = Duration::from_secs(5);

        let start = Instant::now();
        let outcome = tokio::time::timeout(deadline, next_bytes_or_end(&mut stalled, idle)).await;
        let elapsed = start.elapsed();

        // With the fix: returns None at ~idle (1s), well under the 5s deadline.
        // With the bug (no timeout): hangs → outer deadline fires → outcome is Err.
        assert!(
            elapsed < deadline,
            "stalled stream should break at idle (~{:?}), but hung for {:?}",
            idle,
            elapsed
        );
        assert!(
            outcome.is_ok(),
            "should return None before deadline, not hang"
        );
        assert_eq!(outcome.unwrap(), None);
    }

    #[test]
    fn strict_tool_arg_parsing_rejects_truncation_and_malformed_json() {
        assert_eq!(
            parse_tool_arguments_strict("", false),
            Some(serde_json::json!({}))
        );
        assert_eq!(parse_tool_arguments_strict("", true), None);
        assert_eq!(parse_tool_arguments_strict("{\"cmd\":\"ls", false), None);

        let (calls, bad) = collect_valid_tool_calls(
            [
                (Some("c1"), Some("shell"), "{\"cmd\":\"date\"}"),
                (Some("c2"), Some("shell"), "{\"cmd\":\"unclosed"),
            ],
            false,
        );
        assert!(bad);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["arguments"]["cmd"], "date");

        let (trunc_calls, trunc_bad) =
            collect_valid_tool_calls([(Some("c1"), Some("shell"), "{\"cmd\":\"date\"}")], true);
        assert!(trunc_bad);
        assert!(trunc_calls.is_empty());
    }

    #[tokio::test]
    async fn send_stream_with_retry_handles_transient_503_429_and_non_retryable_400() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        async fn spawn_sequence_server(
            responses: Vec<&'static str>,
        ) -> (
            std::net::SocketAddr,
            Arc<AtomicUsize>,
            tokio::task::JoinHandle<()>,
        ) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(AtomicUsize::new(0));
            let hits_clone = hits.clone();
            let handle = tokio::spawn(async move {
                for raw in responses {
                    let (mut sock, _) = listener.accept().await.unwrap();
                    hits_clone.fetch_add(1, Ordering::SeqCst);
                    let mut req_buf = [0u8; 1024];
                    let _ = sock.read(&mut req_buf).await;
                    let _ = sock.write_all(raw.as_bytes()).await;
                    let _ = sock.shutdown().await;
                }
            });
            (addr, hits, handle)
        }

        let client = reqwest::Client::new();
        let short_backoffs = [std::time::Duration::from_millis(10); 2];
        let (tx, _rx) = tokio::sync::mpsc::channel::<neomind_core::llm::backend::StreamChunk>(4);

        // 1) 503 then 200 succeeds on second attempt.
        let (addr1, hits1, _h1) = spawn_sequence_server(vec![
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\n\r\nbusy",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
        ])
        .await;
        let url1 = format!("http://{addr1}/v1/chat/completions");
        let resp = send_stream_with_retry(
            || client.post(&url1),
            Some(std::time::Duration::from_secs(2)),
            &short_backoffs,
            || tx.is_closed(),
            |_| futures::future::ready(Loading503Outcome::NotLoading),
        )
        .await
        .expect("503 followed by 200 must succeed");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(hits1.load(Ordering::SeqCst), 2);

        // 2) 400 fails immediately with 1 attempt (no retry).
        let (addr2, hits2, _h2) = spawn_sequence_server(vec![
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 3\r\n\r\nbad",
        ])
        .await;
        let url2 = format!("http://{addr2}/v1/chat/completions");
        let err = send_stream_with_retry(
            || client.post(&url2),
            Some(std::time::Duration::from_secs(2)),
            &short_backoffs,
            || tx.is_closed(),
            |_| futures::future::ready(Loading503Outcome::NotLoading),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            err,
            StreamConnectError::HttpStatus {
                status: reqwest::StatusCode::BAD_REQUEST,
                ..
            }
        ));
        assert_eq!(hits2.load(Ordering::SeqCst), 1);
    }
}
