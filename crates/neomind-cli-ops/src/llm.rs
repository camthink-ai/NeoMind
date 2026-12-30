use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use serde_json::json;

/// List configured LLM backends
pub async fn list_backends(client: &ApiClient) -> Result<CliResponse> {
    let mut data = client
        .get("/llm-backends?include_vlm=true&include_decision=true")
        .await?;

    // Add capability tags to each backend for easy scanning
    if let Some(backends) = data.get_mut("backends").and_then(|b| b.as_array_mut()) {
        for backend in backends.iter_mut() {
            let mut tags: Vec<String> = Vec::new();

            if backend
                .get("is_active")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                tags.push("active".to_string());
            }
            if let Some(caps) = backend.get("capabilities") {
                if caps
                    .get("supports_multimodal")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    tags.push("multimodal".to_string());
                }
                if caps
                    .get("supports_tools")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    tags.push("tool-use".to_string());
                }
                if caps
                    .get("supports_thinking")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    tags.push("thinking".to_string());
                }
                if caps
                    .get("supports_streaming")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    tags.push("streaming".to_string());
                }
                if let Some(dec) = caps.get("decision").filter(|v| !v.is_null()) {
                    if dec
                        .get("decision_only")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        tags.push("decision-only".to_string());
                    } else {
                        tags.push("decision".to_string());
                    }
                }
                if let Some(ctx) = caps.get("max_context").and_then(|v| v.as_u64())
                    && ctx > 0
                {
                    tags.push(format!("ctx:{:.0}k", ctx as f64 / 1024.0));
                    backend["max_context"] = json!(ctx);
                }
            }
            if let Some(healthy) = backend.get("healthy").and_then(|v| v.as_bool())
                && !healthy
            {
                tags.push("unhealthy".to_string());
            }

            backend["_tags"] = json!(tags);
        }
    }

    Ok(CliResponse::success(data, "LLM backends listed"))
}

/// Get LLM backend by ID
pub async fn get_backend(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client.get(&format!("/llm-backends/{}", id)).await?;
    Ok(CliResponse::success(data, "LLM backend retrieved"))
}

/// List available models from Ollama
///
/// `endpoint` overrides the Ollama server to query (the API defaults to
/// http://localhost:11434 when absent) — the skill teaches
/// `llm models --endpoint http://gpu-host:11434` for remote servers.
pub async fn list_ollama_models(client: &ApiClient, endpoint: Option<&str>) -> Result<CliResponse> {
    let path = match endpoint.map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) => format!("/llm-backends/ollama/models?endpoint={}", urlencode(e)),
        None => "/llm-backends/ollama/models".to_string(),
    };
    let data = client.get(&path).await?;
    Ok(CliResponse::success(data, "Ollama models listed"))
}

/// Percent-encode a query value (keep URL-safe characters as-is).
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Create a new LLM backend
pub async fn create_backend(
    client: &ApiClient,
    name: &str,
    backend_type: &str,
    endpoint: &str,
    model: &str,
    api_key: Option<&str>,
    temperature: Option<f64>,
) -> Result<CliResponse> {
    let mut body = json!({
        "name": name,
        "backend_type": backend_type,
        "endpoint": endpoint,
        "model": model,
    });
    if let Some(k) = api_key {
        body["api_key"] = json!(k);
    }
    if let Some(t) = temperature {
        body["temperature"] = json!(t);
    }

    let data = client.post("/llm-backends", &body).await?;

    Ok(CliResponse::success(data, "LLM backend created"))
}

/// Update an existing LLM backend
pub async fn update_backend(
    client: &ApiClient,
    id: &str,
    name: Option<&str>,
    model: Option<&str>,
    endpoint: Option<&str>,
    api_key: Option<&str>,
    temperature: Option<f64>,
) -> Result<CliResponse> {
    let mut body = json!({});
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    if let Some(m) = model {
        body["model"] = json!(m);
    }
    if let Some(e) = endpoint {
        body["endpoint"] = json!(e);
    }
    if let Some(k) = api_key {
        body["api_key"] = json!(k);
    }
    if let Some(t) = temperature {
        body["temperature"] = json!(t);
    }

    let data = client.put(&format!("/llm-backends/{}", id), &body).await?;
    Ok(CliResponse::success(data, "LLM backend updated"))
}

/// Delete an LLM backend
pub async fn delete_backend(client: &ApiClient, id: &str) -> Result<CliResponse> {
    // DELETE is idempotent in the API; a nonexistent ID must not look like a real deletion.
    client
        .get(&format!("/llm-backends/{}", id))
        .await
        .map_err(|error| {
            anyhow::anyhow!(
                "Cannot verify LLM backend ID; no deletion attempted. Run `neomind llm list` \
             and use the exact `id`, not the backend name. Verification error: {error:#}"
            )
        })?;
    client.delete(&format!("/llm-backends/{}", id)).await?;
    Ok(CliResponse::success(
        json!({ "id": id }),
        "LLM backend deleted",
    ))
}

/// Activate an LLM backend (set as default)
pub async fn activate_backend(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let body = json!({});
    let data = client
        .post(&format!("/llm-backends/{}/activate", id), &body)
        .await?;
    Ok(CliResponse::success(data, "LLM backend activated"))
}

/// Test connection to an LLM backend
pub async fn test_backend(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let body = json!({});
    let data = client
        .post(&format!("/llm-backends/{}/test", id), &body)
        .await?;
    Ok(CliResponse::success(data, "LLM backend test completed"))
}

/// Arguments for `neomind llm decide`.
#[derive(Debug, Clone, Default)]
pub struct DecideArgs {
    pub state: Option<String>,
    pub noul: Option<String>,
    pub choice: Option<String>,
    pub options: Option<String>,
    pub score: Option<String>,
    pub min: i32,
    pub max: i32,
    pub questions: Option<String>,
    pub batch: Option<String>,
    pub concurrency: Option<usize>,
    pub images: Vec<String>,
    pub backend: Option<String>,
}

/// Probe System One (`/v1/systemone`) availability cleanly (never errors when absent).
pub async fn decision_status(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/llm/decision/status").await?;
    let available = data
        .get("available")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let msg = if available {
        let model = data
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("systemone");
        format!("System One decision engine available ({model})")
    } else {
        let reason = data
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("no_decision_backend");
        format!("System One decision engine unavailable ({reason})")
    };
    Ok(CliResponse::success(data, msg))
}

const MAX_CLI_DECIDE_IMAGE_BYTES: u64 = 4 * 1024 * 1024;

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

const MAX_CLI_JSON_FILE_BYTES: u64 = 4 * 1024 * 1024;

fn parse_json_arg_or_file(raw: &str) -> std::result::Result<serde_json::Value, String> {
    let trimmed = raw.trim();
    if let Some(path_str) = trimmed.strip_prefix('@') {
        let path_str = path_str.trim();
        if path_str.is_empty() {
            return Err("Empty file path after '@'".to_string());
        }
        let path = std::path::Path::new(path_str);
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("Failed to inspect JSON file '{}': {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "JSON path '{}' is not a regular file",
                path.display()
            ));
        }
        if meta.len() > MAX_CLI_JSON_FILE_BYTES {
            return Err(format!(
                "JSON file '{}' size ({} bytes) exceeds maximum {} MiB",
                path.display(),
                meta.len(),
                MAX_CLI_JSON_FILE_BYTES / (1024 * 1024)
            ));
        }
        let content = std::fs::read_to_string(path)
            .map_err(|e| format!("Failed to read JSON file '{}': {e}", path.display()))?;
        return crate::json_arg::parse_json_arg(&content).map_err(|e| format!("{e:#}"));
    }
    crate::json_arg::parse_json_arg(trimmed).map_err(|e| format!("{e:#}"))
}

fn load_image_as_data_url(spec: &str) -> std::result::Result<String, String> {
    let trimmed = spec.trim();
    if trimmed.starts_with("data:") {
        let img = neomind_core::decision::DecisionImage::from_data_url(trimmed).ok_or_else(|| {
            format!(
                "Invalid image data URL: expected valid base64 data:image/<jpeg|png|webp|gif>;base64,... (<= {} MiB decoded)",
                MAX_CLI_DECIDE_IMAGE_BYTES / (1024 * 1024)
            )
        })?;
        return Ok(img.to_data_url());
    }
    let path = std::path::Path::new(trimmed);
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Failed to inspect image file '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "Image path '{}' is not a regular file",
            path.display()
        ));
    }
    if meta.len() == 0 || meta.len() > MAX_CLI_DECIDE_IMAGE_BYTES {
        return Err(format!(
            "Image file '{}' size ({} bytes) must be between 1 byte and {} MiB",
            path.display(),
            meta.len(),
            MAX_CLI_DECIDE_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| format!("Failed to read image file '{}': {e}", path.display()))?;
    let mime = sniff_image_mime(&bytes).ok_or_else(|| {
        format!(
            "File '{}' is not a supported image (expected JPEG, PNG, WebP, or GIF)",
            path.display()
        )
    })?;
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(format!("data:{mime};base64,{b64}"))
}

fn parse_state_value(raw: &str) -> serde_json::Value {
    let trimmed = raw.trim();
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        return v;
    }
    serde_json::Value::String(trimmed.to_string())
}

fn map_decision_api_error(err: anyhow::Error) -> CliResponse {
    let msg = format!("{err:#}");
    if msg.contains("SYSTEMONE_NOT_CONFIGURED")
        || msg.contains("No /v1/systemone decision backend")
        || msg.contains("globally disabled")
        || msg.contains("temporarily detached")
    {
        CliResponse::error_with_suggestion(
            msg,
            "SYSTEMONE_NOT_CONFIGURED",
            "No System One decision model is installed or enabled. Run `neomind llm decision-status` to inspect availability, or handle this judgment directly with the main LLM.",
        )
    } else {
        CliResponse::error(msg, "DECISION_FAILED")
    }
}

/// Run a single or batch System One decision via `/api/llm/decision` or `/api/llm/decision/batch`.
pub async fn decide(client: &ApiClient, args: DecideArgs) -> Result<CliResponse> {
    if let Some(batch_raw) = args
        .batch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let has_single_flags = args.state.as_deref().is_some_and(|s| !s.trim().is_empty())
            || args.noul.as_deref().is_some_and(|s| !s.trim().is_empty())
            || args.choice.as_deref().is_some_and(|s| !s.trim().is_empty())
            || args.score.as_deref().is_some_and(|s| !s.trim().is_empty())
            || args
                .questions
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || !args.images.is_empty();
        if has_single_flags {
            return Ok(CliResponse::error_with_suggestion(
                "--batch cannot be combined with single-decision flags (--state, --noul, --choice, --score, --questions, --image)".to_string(),
                "INVALID_ARGUMENTS",
                "Use either --batch '[...]' alone (with optional --concurrency/--backend) or single-decision flags.",
            ));
        }
        let items: serde_json::Value = match parse_json_arg_or_file(batch_raw) {
            Ok(v) => v,
            Err(e) => {
                return Ok(CliResponse::error_with_suggestion(
                    format!("Invalid JSON for --batch: {e}"),
                    "INVALID_JSON",
                    "Pass a JSON array of 1..=32 decision items: '[{\"id\":\"1\",\"state\":\"...\",\"questions\":{...}}]'",
                ));
            }
        };
        let Some(arr) = items.as_array() else {
            return Ok(CliResponse::error_with_suggestion(
                "--batch must be a JSON array of 1..=32 decision items".to_string(),
                "INVALID_ARGUMENTS",
                "Example: --batch '[{\"id\":\"1\",\"state\":\"temp=90C\",\"questions\":{\"hot\":{\"type\":\"noul\",\"instructions\":\"Overheating?\"}}}]'",
            ));
        };
        if arr.is_empty() || arr.len() > 32 {
            return Ok(CliResponse::error_with_suggestion(
                format!(
                    "--batch requires between 1 and 32 items (got {})",
                    arr.len()
                ),
                "INVALID_ARGUMENTS",
                "Split larger workloads into batches of at most 32 items.",
            ));
        }
        if let Some(c) = args.concurrency
            && !(1..=4).contains(&c)
        {
            return Ok(CliResponse::error_with_suggestion(
                format!("--concurrency must be between 1 and 4 (got {c})"),
                "INVALID_ARGUMENTS",
                "Pass --concurrency with a value in 1..=4.",
            ));
        }
        let mut body = json!({ "items": items });
        if let Some(b) = args
            .backend
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            body["backend_id"] = json!(b);
        }
        if let Some(c) = args.concurrency {
            body["concurrency"] = json!(c);
        }
        // Scale client timeout to batch size since the server executes up to 32
        // items (default P2 concurrency = 1 on built-in `-np 1` runtimes).
        let item_count = items.as_array().map_or(1, Vec::len) as u64;
        let batch_timeout_secs = item_count.saturating_mul(12).clamp(30, 360);
        return match client
            .post_timeout("/llm/decision/batch", &body, batch_timeout_secs)
            .await
        {
            Ok(data) => Ok(CliResponse::success(data, "Batch decision completed")),
            Err(e) => Ok(map_decision_api_error(e)),
        };
    }

    let mut questions = if let Some(q_raw) = args
        .questions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let parsed: serde_json::Value = match parse_json_arg_or_file(q_raw) {
            Ok(v) => v,
            Err(e) => {
                return Ok(CliResponse::error_with_suggestion(
                    format!("Invalid JSON for --questions: {e}"),
                    "INVALID_JSON",
                    "Pass a JSON object mapping question keys to typed question specs.",
                ));
            }
        };
        match parsed.as_object().cloned() {
            Some(obj) => obj,
            None => {
                return Ok(CliResponse::error_with_suggestion(
                    "--questions must be a JSON object mapping keys to questions".to_string(),
                    "INVALID_ARGUMENTS",
                    "Example: --questions '{\"hot\":{\"type\":\"noul\",\"instructions\":\"Overheating?\"}}'",
                ));
            }
        }
    } else {
        serde_json::Map::new()
    };

    if let Some(instr) = args
        .noul
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if questions.contains_key("answer") {
            return Ok(CliResponse::error_with_suggestion(
                "--noul conflicts with existing key 'answer' in --questions".to_string(),
                "INVALID_ARGUMENTS",
                "Rename 'answer' inside --questions or omit --noul.",
            ));
        }
        questions.insert(
            "answer".to_string(),
            json!({ "type": "noul", "instructions": instr }),
        );
    }
    if let Some(instr) = args
        .choice
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let raw_opts: Vec<String> = args
            .options
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let mut unique_opts = Vec::with_capacity(raw_opts.len());
        let mut seen = std::collections::HashSet::new();
        for opt in &raw_opts {
            if !seen.insert(opt.clone()) {
                return Ok(CliResponse::error_with_suggestion(
                    format!("--options contains duplicate choice value '{opt}'"),
                    "INVALID_ARGUMENTS",
                    "Provide at least 2 distinct comma-separated values, e.g. --options low,medium,high",
                ));
            }
            unique_opts.push(opt.clone());
        }
        if unique_opts.len() < 2 {
            return Ok(CliResponse::error_with_suggestion(
                "--choice requires --options with at least 2 distinct comma-separated values"
                    .to_string(),
                "INVALID_ARGUMENTS",
                "Example: neomind llm decide --state \"temp=-4C\" --choice \"Risk level\" --options low,medium,high",
            ));
        }
        let mut criteria = serde_json::Map::new();
        for opt in unique_opts {
            criteria.insert(
                opt.clone(),
                json!(format!("Select '{opt}' when it best matches.")),
            );
        }
        if questions.contains_key("choice") {
            return Ok(CliResponse::error_with_suggestion(
                "--choice conflicts with existing key 'choice' in --questions".to_string(),
                "INVALID_ARGUMENTS",
                "Rename 'choice' inside --questions or omit --choice.",
            ));
        }
        questions.insert(
            "choice".to_string(),
            json!({
                "type": "choice",
                "instructions": instr,
                "criteria": criteria,
                "multiple": false
            }),
        );
    }
    if let Some(instr) = args
        .score
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let span = args.max as i64 - args.min as i64 + 1;
        if args.min >= args.max || !(2..=11).contains(&span) {
            return Ok(CliResponse::error_with_suggestion(
                format!(
                    "--score requires --min < --max with 2..=11 integer levels (got min={}, max={})",
                    args.min, args.max
                ),
                "INVALID_ARGUMENTS",
                "Example: neomind llm decide --state \"temp=-4C\" --score \"Rate severity\" --min 1 --max 5",
            ));
        }
        let criteria: Vec<String> = (args.min..=args.max).map(|n| n.to_string()).collect();
        if questions.contains_key("score") {
            return Ok(CliResponse::error_with_suggestion(
                "--score conflicts with existing key 'score' in --questions".to_string(),
                "INVALID_ARGUMENTS",
                "Rename 'score' inside --questions or omit --score.",
            ));
        }
        questions.insert(
            "score".to_string(),
            json!({
                "type": "score",
                "instructions": instr,
                "criteria": criteria,
            }),
        );
    }

    if questions.is_empty() {
        return Ok(CliResponse::error_with_suggestion(
            "Provide at least one question via --noul, --choice + --options, --score, --questions, or --batch".to_string(),
            "MISSING_QUESTIONS",
            "Example: neomind llm decide --state \"temp=-4C\" --noul \"Is temp above -12C?\"",
        ));
    }

    let mut image_urls = Vec::with_capacity(args.images.len());
    for img in &args.images {
        match load_image_as_data_url(img) {
            Ok(url) => image_urls.push(url),
            Err(e) => {
                return Ok(CliResponse::error_with_suggestion(
                    e,
                    "INVALID_ARGUMENTS",
                    "Provide a valid JPEG/PNG/WebP/GIF file path (<= 4 MiB) or RFC 2397 data:image/...;base64,... URL.",
                ));
            }
        }
    }
    let state_val = match args
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => parse_state_value(s),
        None if !image_urls.is_empty() => serde_json::Value::Null,
        None => {
            return Ok(CliResponse::error_with_suggestion(
                "Provide --state (or at least one --image)".to_string(),
                "MISSING_STATE",
                "Example: neomind llm decide --state \"temp=-4C\" --noul \"Is temp above -12C?\"",
            ));
        }
    };

    let mut body = json!({
        "state": state_val,
        "questions": serde_json::Value::Object(questions),
    });
    if !image_urls.is_empty() {
        body["images"] = json!(image_urls);
    }
    if let Some(b) = args
        .backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["backend_id"] = json!(b);
    }

    match client.post("/llm/decision", &body).await {
        Ok(data) => Ok(CliResponse::success(data, "Decision completed")),
        Err(e) => Ok(map_decision_api_error(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{self, Sender};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    fn mock_api(codes: Vec<u16>) -> (ApiClient, Sender<()>, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut codes = VecDeque::from(codes);
            let mut requests = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if stopped.try_recv().is_ok() {
                    break;
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let request = {
                            let mut reader = BufReader::new(&stream);
                            let mut first = String::new();
                            reader.read_line(&mut first).unwrap();
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                                    break;
                                }
                            }
                            first.trim().to_string()
                        };
                        requests.push(request);
                        let status = codes.pop_front().unwrap_or(200);
                        let body = if status == 200 {
                            r#"{"success":true,"data":{"backend":{"id":"existing-id"}}}"#
                        } else {
                            r#"{"error":"verification or mutation rejected"}"#
                        };
                        write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("test listener: {e}"),
                }
            }
            requests
        });
        (
            ApiClient::with_base_url(&format!("http://{address}/api")),
            stop,
            thread,
        )
    }

    fn finish(stop: Sender<()>, thread: JoinHandle<Vec<String>>) -> Vec<String> {
        let _ = stop.send(());
        thread.join().unwrap()
    }

    #[tokio::test]
    async fn delete_rejects_unknown_id_without_sending_delete() {
        let (client, stop, thread) = mock_api(vec![404]);
        let result = delete_backend(&client, "friendly-name").await;
        let requests = finish(stop, thread);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("neomind llm list"));
        assert!(!message.contains("neomind device list"));
        assert!(message.contains("404"));
        assert_eq!(
            requests,
            vec!["GET /api/llm-backends/friendly-name HTTP/1.1"]
        );
    }

    #[tokio::test]
    async fn delete_verifies_existing_id_before_mutation() {
        let (client, stop, thread) = mock_api(vec![200, 200]);
        let result = delete_backend(&client, "existing-id").await;
        let requests = finish(stop, thread);
        assert!(result.is_ok());
        assert_eq!(
            requests,
            vec![
                "GET /api/llm-backends/existing-id HTTP/1.1",
                "DELETE /api/llm-backends/existing-id HTTP/1.1"
            ]
        );
    }

    #[tokio::test]
    async fn delete_does_not_mutate_when_verification_is_unavailable() {
        let (client, stop, thread) = mock_api(vec![503]);
        let result = delete_backend(&client, "existing-id").await;
        let requests = finish(stop, thread);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("503"));
        assert_eq!(requests, vec!["GET /api/llm-backends/existing-id HTTP/1.1"]);
    }

    #[tokio::test]
    async fn delete_propagates_rejected_mutation_after_valid_lookup() {
        let (client, stop, thread) = mock_api(vec![200, 409]);
        let result = delete_backend(&client, "existing-id").await;
        let requests = finish(stop, thread);
        assert!(result.is_err());
        assert_eq!(requests.len(), 2);
        assert!(requests[1].starts_with("DELETE "));
    }

    fn mock_api_with_responses(
        responses: Vec<(u16, &'static str)>,
    ) -> (ApiClient, Sender<()>, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut responses = VecDeque::from(responses);
            let mut requests = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if stopped.try_recv().is_ok() {
                    break;
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let request = {
                            let mut reader = BufReader::new(&stream);
                            let mut first = String::new();
                            reader.read_line(&mut first).unwrap();
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                                    break;
                                }
                            }
                            first.trim().to_string()
                        };
                        requests.push(request);
                        let (status, body) = responses.pop_front().unwrap_or((
                            200,
                            r#"{"success":true,"data":{"backend":{"id":"existing-id"}}}"#,
                        ));
                        write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("test listener: {e}"),
                }
            }
            requests
        });
        (
            ApiClient::with_base_url(&format!("http://{address}/api")),
            stop,
            thread,
        )
    }

    #[tokio::test]
    async fn decide_returns_clean_not_configured_response_on_503() {
        let (client, stop, thread) = mock_api_with_responses(vec![(
            503,
            r#"{"success":false,"error":{"code":"SYSTEMONE_NOT_CONFIGURED","message":"No /v1/systemone decision backend configured"}}"#,
        )]);
        let resp = decide(
            &client,
            DecideArgs {
                state: Some("temp=-4C".into()),
                noul: Some("Over threshold?".into()),
                ..Default::default()
            },
        )
        .await
        .expect("503 should become structured CliResponse error, not anyhow crash");
        let requests = finish(stop, thread);
        assert!(!resp.success);
        assert_eq!(resp.code.as_deref(), Some("SYSTEMONE_NOT_CONFIGURED"));
        assert_eq!(requests, vec!["POST /api/llm/decision HTTP/1.1"]);

        // Transient 503 (e.g. circuit breaker open) must NOT be misclassified as not configured.
        let (client2, stop2, thread2) = mock_api_with_responses(vec![(
            503,
            r#"{"success":false,"error":{"code":"SERVICE_UNAVAILABLE","message":"circuit_breaker_open"}}"#,
        )]);
        let resp2 = decide(
            &client2,
            DecideArgs {
                state: Some("temp=-4C".into()),
                noul: Some("Over threshold?".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let _ = finish(stop2, thread2);
        assert!(!resp2.success);
        assert_eq!(resp2.code.as_deref(), Some("DECISION_FAILED"));
    }

    #[tokio::test]
    async fn decide_validates_choice_options_before_http_call() {
        let (client, stop, thread) = mock_api(vec![]);
        let resp = decide(
            &client,
            DecideArgs {
                state: Some("temp=-4C".into()),
                choice: Some("Risk".into()),
                options: Some("only_one".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let requests = finish(stop, thread);
        assert!(!resp.success);
        assert_eq!(resp.code.as_deref(), Some("INVALID_ARGUMENTS"));
        assert!(requests.is_empty());
    }

    #[tokio::test]
    async fn decision_status_calls_status_endpoint() {
        let (client, stop, thread) = mock_api(vec![200]);
        let resp = decision_status(&client).await.unwrap();
        let requests = finish(stop, thread);
        assert!(resp.success);
        assert_eq!(requests, vec!["GET /api/llm/decision/status HTTP/1.1"]);
    }

    #[tokio::test]
    async fn decide_supports_at_file_and_rejects_shorthand_key_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let q_path = dir.path().join("questions.json");
        std::fs::write(
            &q_path,
            r#"{"answer":{"type":"noul","instructions":"Original?"}}"#,
        )
        .unwrap();
        let q_arg = format!("@{}", q_path.display());

        // Shorthand --noul colliding with "answer" from @questions.json must fail.
        let (client, stop, thread) = mock_api(vec![]);
        let err_resp = decide(
            &client,
            DecideArgs {
                state: Some("temp=10".into()),
                questions: Some(q_arg.clone()),
                noul: Some("Overwrite?".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let requests = finish(stop, thread);
        assert!(!err_resp.success);
        assert_eq!(err_resp.code.as_deref(), Some("INVALID_ARGUMENTS"));
        assert!(requests.is_empty());

        // Valid @file works without collision.
        let (client2, stop2, thread2) = mock_api(vec![200]);
        let ok_resp = decide(
            &client2,
            DecideArgs {
                state: Some("temp=10".into()),
                questions: Some(q_arg),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let requests2 = finish(stop2, thread2);
        assert!(ok_resp.success);
        assert_eq!(requests2, vec!["POST /api/llm/decision HTTP/1.1"]);

        // Invalid base64 data URL rejected client-side.
        assert!(load_image_as_data_url("data:image/png;base64,!!!invalid!!!").is_err());

        // Missing @file rejected cleanly.
        assert!(parse_json_arg_or_file("@/nonexistent/neomind_q.json").is_err());

        // Concurrency > 4 rejected client-side.
        let (client3, stop3, thread3) = mock_api(vec![]);
        let c_resp = decide(
            &client3,
            DecideArgs {
                batch: Some(r#"[{"id":"1","state":"s","questions":{"q":{"type":"noul","instructions":"i"}}}]"#.into()),
                concurrency: Some(5),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let _ = finish(stop3, thread3);
        assert!(!c_resp.success);
        assert_eq!(c_resp.code.as_deref(), Some("INVALID_ARGUMENTS"));
    }
}
