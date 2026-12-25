//! Spawn + health-poll the bundled llama-server process.

use std::path::PathBuf;
use std::time::Duration;

/// Multi-file launch specification when spawning clean-room `neomind-rkllm-server`.
#[derive(Debug, Clone)]
pub struct Rknn3LaunchFiles {
    pub model: PathBuf,
    pub weight: PathBuf,
    pub tokenizer: PathBuf,
    pub embed: PathBuf,
    pub rope: Option<PathBuf>,
    pub vision: Option<PathBuf>,
    pub vision_weight: Option<PathBuf>,
    pub audio: Option<PathBuf>,
    pub device_id: Option<String>,
    pub model_alias: String,
    pub thinking: bool,
    /// Optional server mode (e.g. `Some("decision")` for `/v1/systemone` RKNN3 servers).
    pub mode: Option<String>,
    /// Keep the vision encoder resident across requests in decision mode
    /// (recommended on RK1828 coprocessors with spare DDR; keep `false` on 4GB native hosts).
    pub keep_vision: bool,
    /// Optional calibration temperature for `--mode decision` (`--decision-temp`).
    /// When `None`, `neomind-rkllm-server` uses its checkpoint-calibrated default.
    pub decision_temp: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct LlamaServerConfig {
    pub binary: PathBuf,
    pub model: PathBuf,
    pub port: u16,
    pub ctx: usize,
    pub ngl: Option<u16>,
    pub threads: Option<usize>,
    /// Per-model sampling defaults (official/model-card tuned). Passed as
    /// server-side defaults (--temp/--top-p/--top-k): any request that omits
    /// sampling gets the model's best-known point instead of the llama.cpp
    /// generic default.
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    /// min_p: MiniCPM5's official card REQUIRES 0.0 — llama.cpp's 0.05
    /// default truncates the tail the model was trained with and causes
    /// repetition loops (OpenBMB issue #374).
    pub min_p: Option<f32>,
    /// repeat_penalty: part of some official cards (LFM 1.1, MiniCPM 1.05
    /// for anti-repetition); llama.cpp's default is 1.0 (off).
    pub repeat_penalty: Option<f32>,
    /// KV cache q8_0 + flash attention. On by default (upstream practice —
    /// q8 KV is near-lossless and roughly halves KV memory; verified on an
    /// NG4520: 32K window with q8 KV uses LESS device memory than 16K with
    /// f16). Disable with NEOMIND_BUILTIN_LLM_KV=f16 for old runtimes or
    /// architectures where FA/q8 KV misbehaves.
    pub kv_quant: bool,
    /// llama-server slot count. `Some(1)` (the default) keeps the
    /// platform's prompt budget exact — a multi-slot server reports
    /// `total_slots>1` and the platform budgets n_ctx ÷ slots, silently
    /// shrinking the usable window. `None` omits the flag entirely
    /// (upstream default: 4 slots, unified KV).
    pub parallel: Option<usize>,
    /// Vision projector GGUF (`--mmproj`). `None` = text-only spawn — the
    /// caller resolves presence from the on-disk manifest and degrades to
    /// text-only (never a failed spawn) when the file is missing.
    pub mmproj: Option<PathBuf>,
    /// Per-call thinking token cap (`--reasoning-budget N`). Prevents
    /// thinking-first models (e.g. LFM3-1.7B) from burning 30K+ thinking
    /// tokens across a multi-round tool loop and timing out. `None` omits the
    /// flag (server default / unrestricted).
    pub reasoning_budget: Option<i32>,
    /// Minimum chunk size for llama-server KV-shift cache reuse (`--cache-reuse N`).
    /// `None` or `Some(0)` omits the flag.
    pub cache_reuse: Option<usize>,
    /// Optional `--batch-size N` override. When `ubatch_size` is set, the
    /// effective `--batch-size` is raised to at least `ubatch_size` so
    /// `llama-server` never silently clamps `n_ubatch` down to its default 2048.
    pub batch_size: Option<usize>,
    /// Optional `--ubatch-size N` override (required by non-autoregressive
    /// decision models such as `vllm-d3`/`d1-2b`/`laya` when prompts exceed 512 tokens).
    pub ubatch_size: Option<usize>,
    /// Non-empty when spawning `neomind-rkllm-server` (`format == "rknn3"`).
    /// `None` uses the standard llama-server argv dialect.
    pub rknn3: Option<Rknn3LaunchFiles>,
}

/// Default `--reasoning-budget-message` paired with positive `--reasoning-budget`.
/// Gives reasoning-first models an explicit transition signal when the thinking
/// budget runs out so they emit the final answer directly instead of continuing
/// to draft (and repeat) inside the content channel.
pub const DEFAULT_REASONING_BUDGET_MESSAGE: &str = "Thinking budget reached. Stop drafting and output only the final answer directly in the user's language without repeating draft text.";

/// Default `--reasoning-budget` for builtin llama-server spawns.
///
/// Honors `NEOMIND_BUILTIN_LLM_REASONING_BUDGET`:
/// - `"unlimited"` / `"-1"` / `"off"` → `None` (omit flag)
/// - non-negative integer `N` → `Some(N)`
/// - unset / invalid → `Some(1536)` (ample reasoning per tool round while
///   curbing thinking bloat on edge models).
pub fn default_reasoning_budget_from_env() -> Option<i32> {
    const DEFAULT_REASONING_BUDGET: i32 = 1536;
    match std::env::var("NEOMIND_BUILTIN_LLM_REASONING_BUDGET") {
        Ok(raw) => {
            let trimmed = raw.trim().to_ascii_lowercase();
            if trimmed.is_empty() || trimmed == "unlimited" || trimmed == "off" || trimmed == "-1" {
                None
            } else {
                trimmed
                    .parse::<i32>()
                    .ok()
                    .filter(|&v| v >= 0)
                    .or(Some(DEFAULT_REASONING_BUDGET))
            }
        }
        Err(_) => Some(DEFAULT_REASONING_BUDGET),
    }
}

/// Default `--cache-reuse` for builtin llama-server spawns.
///
/// Honors `NEOMIND_BUILTIN_LLM_CACHE_REUSE`:
/// - `"0"` / `"off"` / `"none"` / `"false"` → `None` (omit flag)
/// - positive integer `N` → `Some(N)`
/// - unset / invalid → `Some(256)`
pub fn default_cache_reuse_from_env() -> Option<usize> {
    const DEFAULT_CACHE_REUSE: usize = 256;
    match std::env::var("NEOMIND_BUILTIN_LLM_CACHE_REUSE") {
        Ok(raw) => {
            let trimmed = raw.trim().to_ascii_lowercase();
            if trimmed.is_empty()
                || trimmed == "0"
                || trimmed == "off"
                || trimmed == "none"
                || trimmed == "false"
            {
                None
            } else {
                trimmed
                    .parse::<usize>()
                    .ok()
                    .filter(|&v| v > 0)
                    .or(Some(DEFAULT_CACHE_REUSE))
            }
        }
        Err(_) => Some(DEFAULT_CACHE_REUSE),
    }
}

/// Largest context window the device RAM can fund for a given model.
/// The budget takes the MIN of two views: 70% of total RAM (provisioning —
/// don't let llama eat the whole box) and available-at-spawn minus a margin
/// (reality — this process plus extensions may already consume most of RAM;
/// a total-only budget funded 3.4 GB of KV into a 3.0 GB-free NG4520 on
/// 2026-10-14 and the server OOM-died). A further 512 MB covers llama.cpp
/// compute/activation buffers. Returns min(requested, cap), floored at 8192
/// — the guard shrinks the window, it never disables the model.
///
/// Callers supply the per-model KV cost (bytes/token over full-attention
/// layers + context-independent state) from the registry; models without a
/// cost model skip the guard entirely.
pub fn cap_ctx_by_ram(
    requested: usize,
    total_ram_bytes: u64,
    available_ram_bytes: u64,
    size_bytes: u64,
    kv_bytes_per_token: u32,
    kv_const_bytes: u64,
) -> usize {
    const RUNTIME_HEADROOM: u64 = 512 * 1024 * 1024;
    // MemAvailable includes evictable file cache, so its margin is smaller
    // than RUNTIME_HEADROOM (which is subtracted from the budget below).
    const AVAILABLE_MARGIN: u64 = 256 * 1024 * 1024;
    let budget =
        (total_ram_bytes * 70 / 100).min(available_ram_bytes.saturating_sub(AVAILABLE_MARGIN));
    let avail = budget.saturating_sub(size_bytes + kv_const_bytes + RUNTIME_HEADROOM);
    let raw_cap = (avail / u64::from(kv_bytes_per_token)) as usize;
    // Floor to a power-of-two bucket (8K/16K/32K/64K/128K): a raw 81244 is
    // unexplainable in the UI/CLI, and every picker presents these buckets
    // anyway. Never rounds up — the guard shrinks, it never over-promises.
    let cap = floor_pow2_ctx(raw_cap.max(8192));
    requested.min(cap).max(8192)
}

/// Largest power of two ≤ n (n ≥ 1).
fn floor_pow2_ctx(n: usize) -> usize {
    if n.is_power_of_two() {
        n
    } else {
        n.next_power_of_two() >> 1
    }
}

#[derive(Clone)]
pub struct LlamaServerProcess {
    pub port: u16,
    child: std::sync::Arc<tokio::sync::Mutex<tokio::process::Child>>,
    /// Child pid, captured at spawn (tokio Child::id() after wait() returns
    /// None) — lets the RSS reader below work for the process lifetime.
    pid: Option<u32>,
}

/// Live llama-server handles spawned by this process (for graceful stop).
static LLAMA_SERVERS: std::sync::Mutex<Vec<LlamaServerProcess>> = std::sync::Mutex::new(Vec::new());

/// Serializes unit tests that mutate or assert on the process-global
/// [`LLAMA_SERVERS`] registry concurrently (e.g. `stop_all_llama_servers` vs
/// port-scoped liveness assertions).
#[cfg(test)]
pub(crate) static LLAMA_SERVERS_TEST_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// Prune already-exited child entries from the global registry so dead handles
/// never accumulate or keep `Arc<Mutex<Child>>` alive indefinitely.
fn prune_dead_locked(servers: &mut Vec<LlamaServerProcess>) {
    servers.retain_mut(|s| s.is_alive());
}

#[cfg(unix)]
fn kill_pid_force(pid: u32) {
    if let Ok(pid_t) = libc::pid_t::try_from(pid)
        && pid_t > 0
    {
        // SAFETY: `pid_t` is a validated strictly-positive PID from our spawned Child.
        unsafe {
            libc::kill(pid_t, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn kill_pid_force(_pid: u32) {}

fn kill_server_handle(s: LlamaServerProcess) {
    match s.child.try_lock() {
        Ok(mut child) => {
            let _ = child.start_kill();
        }
        _ => {
            if let Some(pid) = s.pid {
                // Fallback when another task currently holds the Child mutex (e.g.
                // wait_healthy): kill by stored pid so no server is left orphaned.
                kill_pid_force(pid);
            }
        }
    }
}

/// Stop every llama-server this process spawned. Called on graceful
/// shutdown; `kill_on_drop` covers the abnormal paths (crash, SIGKILL).
/// Idempotent.
pub fn stop_all_llama_servers() {
    let servers: Vec<LlamaServerProcess> = {
        let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    for s in servers {
        kill_server_handle(s);
    }
}

async fn stop_llama_server_entries_and_wait(servers: Vec<LlamaServerProcess>, timeout: Duration) {
    let futs = servers.into_iter().map(|s| async move {
        let _ = tokio::time::timeout(timeout, async {
            let mut child = s.child.lock().await;
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        })
        .await;
    });
    futures::future::join_all(futs).await;
}

/// Stop every llama-server this process spawned and wait up to `timeout` per
/// child handle for the OS process to exit and release its listening socket /
/// NPU device handles before a replacement spawns.
pub async fn stop_all_llama_servers_and_wait(timeout: Duration) {
    let servers: Vec<LlamaServerProcess> = {
        let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    stop_llama_server_entries_and_wait(servers, timeout).await;
}

/// Stop every llama-server this process spawned on `port` and wait up to `timeout`
/// per child handle for the OS process to exit and release its listening socket /
/// VRAM before a replacement spawns.
pub async fn stop_llama_server_on_port_and_wait(port: u16, timeout: Duration) {
    let matching: Vec<LlamaServerProcess> = {
        let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
        let mut to_stop = Vec::new();
        let mut kept = Vec::new();
        for s in std::mem::take(&mut *guard) {
            if s.port == port {
                to_stop.push(s);
            } else {
                kept.push(s);
            }
        }
        *guard = kept;
        to_stop
    };
    stop_llama_server_entries_and_wait(matching, timeout).await;
}

/// Stop every llama-server this process spawned on `port`, leaving servers on
/// other ports (e.g. the vision companion vs. main server) untouched.
pub fn stop_llama_server_on_port(port: u16) {
    let matching: Vec<LlamaServerProcess> = {
        let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
        let mut to_stop = Vec::new();
        let mut kept = Vec::new();
        for s in std::mem::take(&mut *guard) {
            if s.port == port {
                to_stop.push(s);
            } else {
                kept.push(s);
            }
        }
        *guard = kept;
        to_stop
    };
    for s in matching {
        kill_server_handle(s);
    }
}

/// Whether any spawned llama-server process is still alive. The watchdog
/// uses this to separate "the process is GONE (OOM-killed — respawn is
/// correct)" from "the process is alive but the health probe timed out
/// (busy loading / box under load — respawning would double-spawn two ~47 GB
/// address-space mappings and OOM the box, the 2026-10-15 near-miss). A
/// live-but-unresponsive server gets a kill-then-respawn escalation instead.
pub fn any_llama_server_alive() -> bool {
    let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    prune_dead_locked(&mut guard);
    !guard.is_empty()
}

/// Whether a spawned llama-server process for `port` is still alive.
pub fn is_llama_server_alive_on_port(port: u16) -> bool {
    let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    prune_dead_locked(&mut guard);
    guard.iter().any(|s| s.port == port)
}

/// Pids of live llama-servers this process spawned that listen on `port`.
/// The VRAM replacement-reclaim query (vram.rs) needs exactly the process
/// being replaced — servers on OTHER ports (the vision companion during a
/// main-model respawn) keep running, and their VRAM must not be counted as
/// about-to-free.
pub fn live_llama_pids_on_port(port: u16) -> Vec<u32> {
    let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    prune_dead_locked(&mut guard);
    guard
        .iter()
        .filter_map(|s| (s.port == port).then_some(s.pid).flatten())
        .collect()
}

/// Resident memory of the LIVE llama-server(s) this process spawned on
/// `port`. The RAM-guard replacement add-back must scope to the server
/// being REPLACED: a main-model respawn frees only the main port's RSS,
/// and the still-running vision companion's memory is NOT about-to-free.
/// (The pre-companion version summed every server — an overestimate that
/// grew the ctx budget on every respawn of a companion-box, the same class
/// of mistake the VRAM planner avoids via `live_llama_pids_on_port`.)
pub fn live_llama_rss_bytes_on_port(port: u16) -> u64 {
    let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    prune_dead_locked(&mut guard);
    guard
        .iter()
        .filter(|s| s.port == port)
        .map(|s| s.rss_bytes())
        .sum()
}

fn page_size_bytes() -> u64 {
    static PAGE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *PAGE.get_or_init(|| {
        // AT_PAGESZ (auxv entry type 6) — page size without a libc dep;
        // entries are native-endian (u64 key, u64 value) pairs. Off-Linux
        // or unparseable, assume 4K (macOS/Windows are not llama-spawn
        // targets in practice, and the value only scales RSS estimates).
        std::fs::read("/proc/self/auxv")
            .ok()
            .and_then(|raw| {
                // auxv entries are native-endian (u64 key, u64 value)
                // pairs; step manually so a trailing partial entry can never
                // misparse as a full one.
                (0..raw.len().saturating_sub(15)).step_by(16).find_map(|i| {
                    let key = u64::from_ne_bytes(raw[i..i + 8].try_into().ok()?);
                    let val = u64::from_ne_bytes(raw[i + 8..i + 16].try_into().ok()?);
                    (key == 6 && val > 0).then_some(val)
                })
            })
            .unwrap_or(4096)
    })
}

pub async fn health_check(port: u16) -> bool {
    static HEALTH_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = HEALTH_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    });
    let url = format!("http://127.0.0.1:{}/health", port);
    match client.get(&url).send().await {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    }
}

/// 循环探测直到健康或超时。供 wait_healthy 与测试共用。
pub async fn wait_healthy_loop(port: u16, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if health_check(port).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    false
}

/// Like [`wait_healthy_loop`], but ALSO returns early (false) when OUR child
/// exits before the port answers — the classic bind-failure case: a foreign
/// server already holds the port, the health probe succeeds against IT while
/// our llama-server died silently. Without the child check, `wait_healthy`
/// reported success against a server that was never ours (the port
/// misattribution the callers then guard with is_alive — a guard with a
/// startup race: a slow-starting child hasn't attempted the bind yet, so
/// try_wait() still says "running" and the misattribution slips through).
async fn wait_healthy_loop_checking_child(
    port: u16,
    timeout: Duration,
    child: &std::sync::Arc<tokio::sync::Mutex<tokio::process::Child>>,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        // Acquire lock strictly for instantaneous `try_wait()` so concurrent stops
        // can lock `s.child` cleanly without contended raw-PID kill races.
        if matches!(child.lock().await.try_wait(), Ok(Some(_))) {
            return false;
        }
        if health_check(port).await {
            let settle = tokio::time::Instant::now() + Duration::from_millis(500);
            let mut died = false;
            while tokio::time::Instant::now() < settle {
                if matches!(child.lock().await.try_wait(), Ok(Some(_))) {
                    died = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if died {
                return false;
            }
            return true;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    false
}

/// Compute the per-port stderr log file path (`server-<port>.log` beside the
/// binary) so concurrent main and vision companion spawns never overwrite each
/// other's startup crash output.
pub(crate) fn server_log_path(binary: &std::path::Path, port: u16) -> std::path::PathBuf {
    binary
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join(format!("server-{port}.log"))
}

/// stderr sink for the spawned llama-server: a truncate-on-each-spawn
/// `server-<port>.log` beside the binary, falling back to null only if the
/// file can't be opened (read-only FS).
fn server_stderr_stdio(binary: &std::path::Path, port: u16) -> std::process::Stdio {
    let log_path = server_log_path(binary, port);
    match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
    {
        Ok(f) => f.into(),
        Err(e) => {
            tracing::warn!(
                log = %log_path.display(),
                error = %e,
                "llama-server stderr log unavailable — falling back to /dev/null"
            );
            std::process::Stdio::null()
        }
    }
}

/// Full llama-server argument vector for a config (everything except the
/// argv[0] binary). Extracted from `spawn` so the flag surface — including
/// the vision `--mmproj` — is unit-testable without constructing a child
/// process (the `LlamaServerProcess` fields are private by design).
///
/// Order matters only for the tests and human eyes; llama-server parses
/// flags positionally-independently.
fn build_llama_args(cfg: &LlamaServerConfig) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-m".into(),
        cfg.model.display().to_string(),
        "-c".into(),
        cfg.ctx.to_string(),
    ];
    if let Some(p) = &cfg.mmproj {
        // Vision projector: mounts the mtmd multimodal adapter. llama-server
        // then reports modalities.vision=true on /props, which the platform's
        // capability probe turns into supports_multimodal.
        args.push("--mmproj".into());
        args.push(p.display().to_string());
        if cfg.ngl == Some(0) {
            // Keep the projector on CPU too when GPU offload is 0 (e.g. VRAM
            // pressure); otherwise CUDA llama-server still allocates ~1.2 GB VRAM.
            args.push("--no-mmproj-offload".into());
        }
    }
    // Slot count, default 1. Why not leave it unspecified: upstream's
    // own default is 4 slots (verified on b11609: n_slots=4,
    // kv_unified=true) — and /props then reports total_slots>1, which
    // the platform budgets as n_ctx ÷ slots, silently shrinking the
    // usable window (the 8K-wedge class, observed 2026-10-14 on
    // NG4520). With one slot the full window is the per-request truth;
    // background LLM work already defers to foreground streams, so
    // concurrency here is rare — requests queue, which is the correct
    // behavior for a shared decode budget. NEOMIND_BUILTIN_LLM_PARALLEL:
    // N for explicit slots, 0 to omit the flag (upstream default).
    if let Some(p) = cfg.parallel {
        args.push("--parallel".into());
        args.push(p.to_string());
    }
    args.push("--port".into());
    args.push(cfg.port.to_string());
    args.push("--host".into());
    args.push("127.0.0.1".into());
    // `--no-webui`(非旧名 `--nobrowser`,当前 llama.cpp 已改名,旧参数报 invalid argument)
    args.push("--no-webui".into());
    if cfg.kv_quant {
        // -fa on is REQUIRED for V-cache quantization; q8_0 K+V roughly
        // halves the KV pool (see the config field's doc).
        args.extend(
            ["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
                .into_iter()
                .map(String::from),
        );
    }
    if let Some(n) = cfg.ngl {
        args.push("-ngl".into());
        args.push(n.to_string());
    }
    if let Some(t) = cfg.threads {
        args.push("-t".into());
        args.push(t.to_string());
    }
    if let Some(t) = cfg.temperature {
        args.push("--temp".into());
        args.push(format!("{t:.2}"));
    }
    if let Some(p) = cfg.top_p {
        args.push("--top-p".into());
        args.push(format!("{p:.2}"));
    }
    if let Some(k) = cfg.top_k {
        args.push("--top-k".into());
        args.push(k.to_string());
    }
    if let Some(m) = cfg.min_p {
        args.push("--min-p".into());
        args.push(format!("{m:.2}"));
    }
    if let Some(r) = cfg.repeat_penalty {
        args.push("--repeat-penalty".into());
        args.push(format!("{r:.2}"));
    }
    if let Some(b) = cfg.reasoning_budget {
        args.push("--reasoning-budget".into());
        args.push(b.to_string());
        if b > 0 {
            args.push("--reasoning-budget-message".into());
            args.push(DEFAULT_REASONING_BUDGET_MESSAGE.into());
        }
    }
    if let Some(cr) = cfg.cache_reuse.filter(|&n| n > 0) {
        args.push("--cache-reuse".into());
        args.push(cr.to_string());
    }
    let effective_batch = match (
        cfg.batch_size.filter(|&n| n > 0),
        cfg.ubatch_size.filter(|&n| n > 0),
    ) {
        (Some(b), Some(ub)) => Some(b.max(ub)),
        (Some(b), None) => Some(b),
        (None, Some(ub)) => Some(ub),
        (None, None) => None,
    };
    if let Some(b) = effective_batch {
        args.push("--batch-size".into());
        args.push(b.to_string());
    }
    if let Some(ub) = cfg.ubatch_size.filter(|&n| n > 0) {
        args.push("--ubatch-size".into());
        args.push(ub.to_string());
    }
    args
}

/// Argument vector for clean-room `neomind-rkllm-server` (`rknn3` format).
pub(crate) fn build_rknn3_args(cfg: &LlamaServerConfig, rk: &Rknn3LaunchFiles) -> Vec<String> {
    let mut args = vec![
        "--model".into(),
        rk.model.display().to_string(),
        "--weight".into(),
        rk.weight.display().to_string(),
        "--tokenizer".into(),
        rk.tokenizer.display().to_string(),
        "--embed".into(),
        rk.embed.display().to_string(),
    ];
    if let Some(rope) = &rk.rope {
        args.push("--rope".into());
        args.push(rope.display().to_string());
    }
    if let Some(vision) = &rk.vision {
        args.push("--vision".into());
        args.push(vision.display().to_string());
    }
    if let Some(vision_weight) = &rk.vision_weight {
        args.push("--vision-weight".into());
        args.push(vision_weight.display().to_string());
    }
    if let Some(audio) = &rk.audio {
        args.push("--audio".into());
        args.push(audio.display().to_string());
    }
    if let Some(device_id) = &rk.device_id {
        args.push("--device-id".into());
        args.push(device_id.clone());
    }
    if let Some(mode) = &rk.mode {
        args.push("--mode".into());
        args.push(mode.clone());
    }
    let is_decision = rk.mode.as_deref() == Some("decision");
    if is_decision {
        if rk.keep_vision {
            args.push("--keep-vision".into());
            args.push("on".into());
        }
        if let Some(dt) = rk.decision_temp.filter(|t| t.is_finite() && *t > 0.0) {
            args.push("--decision-temp".into());
            args.push(format!("{dt:.4}"));
        }
    }
    args.extend([
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        cfg.port.to_string(),
        "--ctx".into(),
        cfg.ctx.to_string(),
        "--model-alias".into(),
        rk.model_alias.clone(),
        "--thinking".into(),
        if rk.thinking { "on" } else { "off" }.into(),
    ]);
    if !is_decision {
        if let Some(t) = cfg.temperature {
            args.push("--temp".into());
            args.push(format!("{t:.2}"));
        }
        if let Some(p) = cfg.top_p {
            args.push("--top-p".into());
            args.push(format!("{p:.2}"));
        }
        if let Some(k) = cfg.top_k {
            args.push("--top-k".into());
            args.push(k.to_string());
        }
        if let Some(r) = cfg.repeat_penalty {
            args.push("--repeat-penalty".into());
            args.push(format!("{r:.2}"));
        }
        if let Some(b) = cfg.reasoning_budget.filter(|&v| v > 0) {
            args.push("--reasoning-budget".into());
            args.push(b.to_string());
        }
        // Do not force `--ckpt-interval`: on <= 4 GB hosts (e.g. RK3572),
        // librknn3_api_rkcp's SAVE_CHECKPOINT leaks host RAM per checkpoint, and
        // neomind-rkllm-server v0.5.1+ automatically disables checkpoints there
        // only when `--ckpt-interval` is omitted.
        args.extend(["--default-max-tokens".into(), "4096".into()]);
    }
    args
}

/// Merge device vendor RKNPU3 library directories into `LD_LIBRARY_PATH`
/// without overwriting any user-supplied entries.
#[cfg(target_os = "linux")]
pub(crate) fn rknn3_ld_library_path() -> String {
    let mut parts: Vec<String> = std::env::var("LD_LIBRARY_PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for dir in ["/userdata/v120/api", "/usr/lib"] {
        if !parts.iter().any(|p| p == dir) {
            parts.push(dir.to_string());
        }
    }
    parts.join(":")
}

impl LlamaServerProcess {
    pub fn spawn(cfg: &LlamaServerConfig) -> anyhow::Result<Self> {
        let mut cmd = tokio::process::Command::new(&cfg.binary);
        if let Some(rk) = &cfg.rknn3 {
            cmd.args(build_rknn3_args(cfg, rk));
            #[cfg(target_os = "linux")]
            {
                cmd.env("LD_LIBRARY_PATH", rknn3_ld_library_path());
                let is_native = rk
                    .device_id
                    .as_deref()
                    .is_some_and(|d| d.trim().eq_ignore_ascii_case("native"));
                if !is_native && std::env::var_os("RKNN_PINGPONG_TOKEN_SIZE").is_none() {
                    cmd.env("RKNN_PINGPONG_TOKEN_SIZE", "1024");
                }
            }
        } else {
            cmd.args(build_llama_args(cfg));
        }
        cmd
            // stderr → truncate-on-spawn log next to the binary. /dev/null
            // made every startup death indistinguishable — the b11609 SIGILL
            // on NG4520 (2026-10-14) was only diagnosable by running the
            // binary by hand; the log makes the next one visible in place.
            .stderr(server_stderr_stdio(&cfg.binary, cfg.port))
            .stdout(std::process::Stdio::null());
        // [deterministic cleanup] The process must die with the server even
        // on abnormal termination (crash, kill -9, force-quit): without
        // kill_on_drop, a dropped handle leaked a model-loaded llama-server
        // (~2 GB) until reboot on EVERY restart path that didn't go through
        // an explicit stop(). Combined with the global registry below, the
        // handle is kept alive as long as the server runs, and kill_on_drop
        // makes process exit alone sufficient — SIGKILL included.
        cmd.kill_on_drop(true);
        let child = spawn_llama_child_with_pdeathsig(cmd)?;
        let pid = child.id();
        let proc = LlamaServerProcess {
            port: cfg.port,
            child: std::sync::Arc::new(tokio::sync::Mutex::new(child)),
            pid,
        };
        // Register globally so a graceful shutdown can stop it explicitly
        // (faster and cleaner than waiting for process-exit reap) — see
        // `stop_all_llama_servers`. Prune any dead handles first.
        {
            let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
            prune_dead_locked(&mut guard);
            guard.push(proc.clone_handle());
        }
        Ok(proc)
    }

    pub async fn wait_healthy(&mut self, timeout: Duration) -> anyhow::Result<()> {
        let healthy = wait_healthy_loop_checking_child(self.port, timeout, &self.child).await;
        if healthy {
            return Ok(());
        }
        let mut why = format!("did not become healthy in {:?}", timeout);
        if let Ok(mut child) = self.child.try_lock()
            && let Ok(Some(status)) = child.try_wait()
        {
            why = format!(
                "exited during startup: {} (see server-{}.log beside the binary)",
                status, self.port
            );
        }
        anyhow::bail!("llama-server on :{} {}", self.port, why)
    }

    /// Whether the spawned child process is still alive.
    ///
    /// `wait_healthy` only probes the port — if another server already holds it,
    /// our child dies on bind while the probe succeeds against the foreign
    /// server. Callers must verify `is_alive()` after `wait_healthy` before
    /// trusting the child / registering an instance for it.
    pub fn is_alive(&mut self) -> bool {
        match self.child.try_lock() {
            Ok(mut child) => matches!(child.try_wait(), Ok(None)),
            Err(_) => true, // someone is stopping/waiting it — treat as alive
        }
    }

    /// Handle for the global registry (shares the same child).
    fn clone_handle(&self) -> LlamaServerProcess {
        LlamaServerProcess {
            port: self.port,
            child: self.child.clone(),
            pid: self.pid,
        }
    }

    /// Resident memory of this llama-server, from /proc (0 if gone or
    /// unreadable — callers treat that as "releases nothing").
    fn rss_bytes(&self) -> u64 {
        let Some(pid) = self.pid else { return 0 };
        let Ok(statm) = std::fs::read_to_string(format!("/proc/{pid}/statm")) else {
            return 0;
        };
        // statm: size resident shared text lib data dt — resident is field 2,
        // in pages.
        let resident_pages: u64 = statm
            .split_whitespace()
            .nth(1)
            .and_then(|f| f.parse().ok())
            .unwrap_or(0);
        resident_pages.saturating_mul(page_size_bytes())
    }

    pub async fn stop(self) -> anyhow::Result<()> {
        // Remove our entry from the global registry first so dropping `self`
        // never leaks an Arc<Mutex<Child>> (which would defeat kill_on_drop).
        {
            let mut guard = LLAMA_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|entry| !std::sync::Arc::ptr_eq(&entry.child, &self.child));
        }
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
        let _ = child.wait().await;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn spawn_llama_child_with_pdeathsig(
    mut cmd: tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    let parent_pid = unsafe { libc::getpid() };
    // SAFETY: `pre_exec` runs async-signal-safe `prctl`/`getppid`/`_exit` syscalls
    // after `fork()` on our persistent spawner thread, binding child lifetime to
    // the server process while preserving Tokio's `kill_on_drop(true)`.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGTERM as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent_pid {
                libc::_exit(1);
            }
            Ok(())
        });
    }

    let rt_handle =
        tokio::runtime::Handle::try_current().map_err(|e| std::io::Error::other(e.to_string()))?;
    type SpawnReq = (
        tokio::process::Command,
        tokio::runtime::Handle,
        std::sync::mpsc::SyncSender<std::io::Result<tokio::process::Child>>,
    );
    static LLAMA_SPAWNER_TX: std::sync::OnceLock<std::sync::mpsc::Sender<SpawnReq>> =
        std::sync::OnceLock::new();
    let tx = LLAMA_SPAWNER_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<SpawnReq>();
        std::thread::Builder::new()
            .name("neomind-llama-spawner".to_string())
            .spawn(move || {
                while let Ok((mut c, handle, reply_tx)) = rx.recv() {
                    let _enter = handle.enter();
                    let _ = reply_tx.send(c.spawn());
                }
            })
            .expect("failed to start persistent llama spawner thread");
        tx
    });
    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
    tx.send((cmd, rt_handle, reply_tx)).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "llama spawner thread exited unexpectedly",
        )
    })?;
    reply_rx.recv().map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "llama spawner failed to deliver child handle",
        )
    })?
}

#[cfg(not(target_os = "linux"))]
fn spawn_llama_child_with_pdeathsig(
    mut cmd: tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    cmd.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use std::time::Duration;

    const GB: u64 = 1024 * 1024 * 1024;
    const MB: u64 = 1024 * 1024;

    fn test_server_config(mmproj: Option<PathBuf>) -> LlamaServerConfig {
        LlamaServerConfig {
            binary: PathBuf::from("/usr/bin/llama-server"),
            model: PathBuf::from("/data/models/gemma4-e2b/model.gguf"),
            port: 29375,
            ctx: 32768,
            ngl: None,
            threads: None,
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(64),
            min_p: None,
            repeat_penalty: None,
            kv_quant: true,
            parallel: Some(1),
            mmproj,
            reasoning_budget: Some(1536),
            cache_reuse: Some(256),
            batch_size: None,
            ubatch_size: None,
            rknn3: None,
        }
    }

    #[test]
    fn build_rknn3_args_emits_expected_flags() {
        let mut cfg = test_server_config(None);
        cfg.binary = PathBuf::from("/opt/neomind/bin/neomind-rkllm-server");
        cfg.ctx = 65536;
        cfg.temperature = Some(0.6);
        cfg.top_p = Some(0.85);
        cfg.top_k = Some(20);
        let rk = Rknn3LaunchFiles {
            model: PathBuf::from("/data/models/spark/model.rknn"),
            weight: PathBuf::from("/data/models/spark/model.weight"),
            tokenizer: PathBuf::from("/data/models/spark/tokenizer.gguf"),
            embed: PathBuf::from("/data/models/spark/embed.bin"),
            rope: Some(PathBuf::from("/data/models/spark/rope.safetensors")),
            vision: None,
            vision_weight: None,
            audio: None,
            device_id: None,
            model_alias: "Spark-X2.6-1.7B".into(),
            thinking: true,
            mode: None,
            keep_vision: false,
            decision_temp: None,
        };
        let joined = build_rknn3_args(&cfg, &rk).join(" ");
        assert!(joined.contains("--model /data/models/spark/model.rknn"));
        assert!(joined.contains("--weight /data/models/spark/model.weight"));
        assert!(joined.contains("--tokenizer /data/models/spark/tokenizer.gguf"));
        assert!(joined.contains("--embed /data/models/spark/embed.bin"));
        assert!(joined.contains("--rope /data/models/spark/rope.safetensors"));
        assert!(joined.contains("--host 127.0.0.1 --port 29375 --ctx 65536"));
        assert!(joined.contains("--model-alias Spark-X2.6-1.7B --thinking on"));
        assert!(joined.contains("--temp 0.60 --top-p 0.85 --top-k 20"));
        assert!(!joined.contains("--repeat-penalty"));
        assert!(joined.contains("--reasoning-budget 1536"));
        assert!(joined.contains("--default-max-tokens 4096"));
        assert!(!joined.contains("--ckpt-interval"));

        cfg.repeat_penalty = Some(1.05);
        assert!(
            build_rknn3_args(&cfg, &rk)
                .join(" ")
                .contains("--repeat-penalty 1.05")
        );
    }

    #[test]
    fn build_rknn3_args_emits_multimodal_and_native_device_flags() {
        let mut cfg = test_server_config(None);
        cfg.port = 29385;
        cfg.ctx = 4096;
        let rk = Rknn3LaunchFiles {
            model: PathBuf::from("/data/models/vlm/llm.rknn"),
            weight: PathBuf::from("/data/models/vlm/llm.weight"),
            tokenizer: PathBuf::from("/data/models/vlm/tokenizer.gguf"),
            embed: PathBuf::from("/data/models/vlm/embed.bin"),
            rope: None,
            vision: Some(PathBuf::from("/data/models/vlm/vision.rknn")),
            vision_weight: Some(PathBuf::from("/data/models/vlm/vision.weight")),
            audio: Some(PathBuf::from("/data/models/vlm/audio.rknn")),
            device_id: Some("native".into()),
            model_alias: "MiniCPM-V-4.7-1B".into(),
            thinking: false,
            mode: None,
            keep_vision: false,
            decision_temp: None,
        };
        let joined = build_rknn3_args(&cfg, &rk).join(" ");
        assert!(joined.contains("--vision /data/models/vlm/vision.rknn"));
        assert!(joined.contains("--vision-weight /data/models/vlm/vision.weight"));
        assert!(joined.contains("--audio /data/models/vlm/audio.rknn"));
        assert!(joined.contains("--device-id native"));
        assert!(joined.contains("--thinking off"));
        assert!(!joined.contains("--repeat-penalty"));
        assert!(!joined.contains("--keep-vision"));
    }

    #[test]
    fn build_rknn3_args_emits_keep_vision_on_for_rk1828_decision_only() {
        let mut cfg = test_server_config(None);
        cfg.port = 29395;
        cfg.ctx = 4096;
        cfg.temperature = Some(0.6);
        cfg.top_p = Some(0.85);
        cfg.top_k = Some(20);
        cfg.repeat_penalty = Some(1.05);
        let rk_rk1828 = Rknn3LaunchFiles {
            model: PathBuf::from("/data/models/dec/llm.rknn"),
            weight: PathBuf::from("/data/models/dec/llm.weight"),
            tokenizer: PathBuf::from("/data/models/dec/tokenizer.gguf"),
            embed: PathBuf::from("/data/models/dec/embed.bin"),
            rope: None,
            vision: Some(PathBuf::from("/data/models/dec/vision.rknn")),
            vision_weight: Some(PathBuf::from("/data/models/dec/vision.weight")),
            audio: None,
            device_id: Some("0001:11:00.0".into()),
            model_alias: "Intern-Decision-0.8B".into(),
            thinking: false,
            mode: Some("decision".into()),
            keep_vision: true,
            decision_temp: Some(2.7478),
        };
        let joined = build_rknn3_args(&cfg, &rk_rk1828).join(" ");
        assert!(joined.contains("--mode decision"));
        assert!(joined.contains("--keep-vision on"));
        assert!(joined.contains("--decision-temp 2.7478"));
        assert!(!joined.contains("--temp "));
        assert!(!joined.contains("--top-p "));
        assert!(!joined.contains("--top-k "));
        assert!(!joined.contains("--repeat-penalty "));
        assert!(!joined.contains("--reasoning-budget "));

        let mut rk_native = rk_rk1828;
        rk_native.device_id = Some("native".into());
        rk_native.keep_vision = false;
        rk_native.decision_temp = None;
        let native_joined = build_rknn3_args(&cfg, &rk_native).join(" ");
        assert!(!native_joined.contains("--keep-vision"));
        assert!(!native_joined.contains("--decision-temp"));
    }

    #[test]
    fn build_args_emits_reasoning_budget_and_cache_reuse_when_set() {
        let mut cfg = test_server_config(None);
        let joined = build_llama_args(&cfg).join(" ");
        assert!(joined.contains("--reasoning-budget 1536"));
        assert!(joined.contains(&format!(
            "--reasoning-budget-message {DEFAULT_REASONING_BUDGET_MESSAGE}"
        )));
        assert!(joined.contains("--cache-reuse 256"));

        cfg.reasoning_budget = Some(0);
        let joined_zero = build_llama_args(&cfg).join(" ");
        assert!(joined_zero.contains("--reasoning-budget 0"));
        assert!(!joined_zero.contains("--reasoning-budget-message"));

        cfg.reasoning_budget = None;
        cfg.cache_reuse = None;
        let joined_none = build_llama_args(&cfg).join(" ");
        assert!(!joined_none.contains("--reasoning-budget"));
        assert!(!joined_none.contains("--reasoning-budget-message"));
        assert!(!joined_none.contains("--cache-reuse"));
    }

    #[test]
    fn build_args_pairs_batch_size_with_ubatch_size() {
        let mut cfg = test_server_config(None);
        let default_joined = build_llama_args(&cfg).join(" ");
        assert!(!default_joined.contains("--batch-size"));
        assert!(!default_joined.contains("--ubatch-size"));

        cfg.batch_size = Some(8192);
        cfg.ubatch_size = Some(8192);
        let both_joined = build_llama_args(&cfg).join(" ");
        assert!(both_joined.contains("--batch-size 8192 --ubatch-size 8192"));

        // Must never leave n_batch unset (defaults to 2048) when ubatch_size > 2048.
        cfg.batch_size = None;
        cfg.ubatch_size = Some(4096);
        let ub_only = build_llama_args(&cfg).join(" ");
        assert!(ub_only.contains("--batch-size 4096 --ubatch-size 4096"));

        // Explicit batch_size smaller than ubatch_size is raised to ubatch_size.
        cfg.batch_size = Some(2048);
        cfg.ubatch_size = Some(8192);
        let raised = build_llama_args(&cfg).join(" ");
        assert!(raised.contains("--batch-size 8192 --ubatch-size 8192"));
    }

    /// The argv surface a spawn actually produces — locked so a refactor
    /// can't silently drop a flag (each one changes runtime behavior in
    /// ways the spawn sites' behavior tests would only catch downstream).
    #[test]
    fn build_args_without_mmproj_is_text_only() {
        let args = build_llama_args(&test_server_config(None));
        let joined = args.join(" ");
        assert!(joined.starts_with("-m /data/models/gemma4-e2b/model.gguf -c 32768"));
        assert!(joined.contains("--port 29375 --host 127.0.0.1 --no-webui"));
        assert!(joined.contains("--parallel 1"));
        assert!(joined.contains("-fa on -ctk q8_0 -ctv q8_0"));
        assert!(joined.contains("--temp 1.00 --top-p 0.95 --top-k 64"));
        assert!(
            !joined.contains("--mmproj"),
            "text-only spawn must not pass --mmproj"
        );
    }

    #[test]
    fn build_args_with_mmproj_places_flag_with_model() {
        let args = build_llama_args(&test_server_config(Some(PathBuf::from(
            "/data/models/gemma4-e2b/mmproj.gguf",
        ))));
        // Paired with -m/-c at the head — vision mounts with the model, and
        // a fixed position keeps the e2e fixture's marker parsing simple.
        assert_eq!(
            args[..6],
            [
                "-m",
                "/data/models/gemma4-e2b/model.gguf",
                "-c",
                "32768",
                "--mmproj",
                "/data/models/gemma4-e2b/mmproj.gguf"
            ]
            .map(String::from)
        );
        assert!(!args.iter().any(|a| a == "--no-mmproj-offload"));
    }

    #[test]
    fn build_args_disables_mmproj_offload_when_ngl_zero() {
        let mut cfg = test_server_config(Some(PathBuf::from("/data/models/vlm/mmproj.gguf")));
        cfg.ngl = Some(0);
        let args_cpu = build_llama_args(&cfg);
        assert!(args_cpu.iter().any(|a| a == "--no-mmproj-offload"));

        cfg.ngl = Some(24);
        let args_gpu = build_llama_args(&cfg);
        assert!(!args_gpu.iter().any(|a| a == "--no-mmproj-offload"));

        let mut cfg_text = test_server_config(None);
        cfg_text.ngl = Some(0);
        let args_text = build_llama_args(&cfg_text);
        assert!(!args_text.iter().any(|a| a == "--no-mmproj-offload"));
    }

    #[test]
    fn eight_gb_jetson_caps_minicpm_below_default() {
        // MiniCPM5-2B on an Orin Nano 8GB: 5.5 GB of KV at 128K cannot fit.
        // Available ~= total on a freshly-booted box.
        let ctx = cap_ctx_by_ram(131_072, 8 * GB, 7 * GB, 1_561_318_368, 43_008, 0);
        assert!(ctx < 131_072, "must cap on 8GB, got {ctx}");
        assert!(ctx > 32_768, "cap should still buy headroom, got {ctx}");
    }

    #[test]
    fn replacement_adds_old_server_rss_back() {
        // The 2026-10-15 incident shape: 7.4GB box, 2.6GB free with the old
        // llama-server holding 1.2GB RSS. A REPLACEMENT spawn frees that RSS
        // (guarded_ctx adds the replaced port's live RSS back), so the
        // effective
        // available is 3.8GB — the window must not floor. Callers that
        // spawn WITHOUT replacing (none today — the builtin is
        // single-instance) would use the raw available figure.
        let without = cap_ctx_by_ram(32_768, 8 * GB, 2_600 * MB, 1_561_318_368, 43_008, 0);
        let with = cap_ctx_by_ram(
            32_768,
            8 * GB,
            2_600 * MB + 1_200 * MB,
            1_561_318_368,
            43_008,
            0,
        );
        assert!(
            with > without,
            "replacement must restore the window: {with} vs {without}"
        );
        assert_eq!(
            with, 32_768,
            "3.8GB effective available funds the full 32K window"
        );
    }

    #[test]
    fn page_size_is_sane() {
        let ps = page_size_bytes();
        assert!(
            ps.is_power_of_two(),
            "page size must be a power of two, got {ps}"
        );
        assert!(ps >= 4096);
    }

    #[test]
    fn live_rss_is_zero_with_no_servers() {
        // No llama-server registered in THIS test process — the reader must
        // degrade to 0, never panic.
        assert_eq!(live_llama_rss_bytes_on_port(29375), 0);
    }

    #[test]
    fn busy_box_caps_by_available_not_total() {
        // The NG4520 case (2026-10-14): 7.4 GB total but only ~3 GB free at
        // spawn — a total-only budget funded 3.4 GB of KV and OOM-killed the
        // server. The available view must clamp below the total view.
        let total_only = cap_ctx_by_ram(131_072, 8 * GB, 8 * GB, 1_561_318_368, 43_008, 0);
        let busy = cap_ctx_by_ram(131_072, 8 * GB, 3 * GB, 1_561_318_368, 43_008, 0);
        assert!(
            busy < total_only,
            "available must clamp: {busy} vs {total_only}"
        );
    }

    #[test]
    fn ram_rich_host_keeps_full_default() {
        // 32 GB host: budget 22.4 GB − weights − headroom ≫ 128K needs.
        let ctx = cap_ctx_by_ram(131_072, 32 * GB, 30 * GB, 1_561_318_368, 43_008, 0);
        assert_eq!(ctx, 131_072);
    }

    #[test]
    fn floor_is_8192_even_on_ridiculously_small_ram() {
        let ctx = cap_ctx_by_ram(131_072, 2 * GB, GB, 1_561_318_368, 43_008, 0);
        assert_eq!(ctx, 8192);
    }

    #[test]
    fn small_request_below_cap_untouched() {
        let ctx = cap_ctx_by_ram(8_192, 8 * GB, 7 * GB, 1_561_318_368, 43_008, 0);
        assert_eq!(ctx, 8_192);
    }

    #[test]
    fn qwen_linear_state_const_counts_against_budget() {
        // The context-independent state must reduce the cap. Pow2 bucketing
        // collapses sub-bucket differences (Qwen's real ~201 MB const lands
        // both caps in the 64K bucket), so use an exaggerated const to keep
        // the reduction crossing a bucket boundary and observable.
        let with_const = cap_ctx_by_ram(
            131_072,
            8 * GB,
            7 * GB,
            2_740_000_000,
            32_768,
            1_500_000_000,
        );
        let without = cap_ctx_by_ram(131_072, 8 * GB, 7 * GB, 2_740_000_000, 32_768, 0);
        assert!(with_const < without, "{with_const} vs {without}");
    }

    #[test]
    fn capped_results_are_power_of_two_buckets() {
        // 8GB/fresh: raw cap ~82-84K — must surface as 65536, not 81244.
        let ctx = cap_ctx_by_ram(131_072, 8 * GB, 7 * GB, 1_561_318_368, 43_008, 0);
        assert!(ctx.is_power_of_two(), "bucketed cap expected, got {ctx}");
        assert_eq!(ctx, 65_536);
    }

    #[test]
    fn floor_pow2_rounds_down_only() {
        assert_eq!(floor_pow2_ctx(8_192), 8_192);
        assert_eq!(floor_pow2_ctx(8_193), 8_192);
        assert_eq!(floor_pow2_ctx(81_244), 65_536);
        assert_eq!(floor_pow2_ctx(131_072), 131_072);
    }

    #[tokio::test]
    async fn health_check_true_when_server_up() {
        let router = Router::new().route("/health", get(|| async { "ok" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        // 稍等 server 就绪
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(health_check(addr.port()).await);
        h.abort();
    }

    #[tokio::test]
    async fn health_check_false_when_nothing_listening() {
        // 挑一个几乎肯定没人监听的端口:绑定后立刻释放再测,极小概率冲突
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        assert!(!health_check(port).await);
    }

    #[tokio::test]
    async fn wait_healthy_polls_until_ready() {
        let router = Router::new().route("/health", get(|| async { "ok" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        // 不构造 LlamaServerProcess(其 child 字段私有、无法手工构造),
        // 直接测公开的 wait_healthy_loop(port, timeout):wait_healthy 只依赖 port。
        assert!(wait_healthy_loop(addr.port(), Duration::from_secs(3)).await);
        h.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn port_scoped_liveness_stop_and_pruning_work_independently() {
        let _llama_test_guard = LLAMA_SERVERS_TEST_LOCK.lock().await;
        // Spawn two lightweight sleep children registered on distinct synthetic ports.
        let spawn_dummy = |port: u16| -> LlamaServerProcess {
            let mut cmd = tokio::process::Command::new("/bin/sleep");
            cmd.arg("30").kill_on_drop(true);
            let child = cmd.spawn().expect("spawn sleep");
            let pid = child.id();
            let proc = LlamaServerProcess {
                port,
                child: std::sync::Arc::new(tokio::sync::Mutex::new(child)),
                pid,
            };
            LLAMA_SERVERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(proc.clone_handle());
            proc
        };

        let p1 = 59121;
        let p2 = 59122;
        let _h1 = spawn_dummy(p1);
        let h2 = spawn_dummy(p2);

        assert!(is_llama_server_alive_on_port(p1));
        assert!(is_llama_server_alive_on_port(p2));

        // Stopping port p1 must leave port p2 alive.
        stop_llama_server_on_port(p1);
        // Reap p1 handle before checking alive on p1 (kill is async at OS level).
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!is_llama_server_alive_on_port(p1));
        assert!(is_llama_server_alive_on_port(p2));

        // Explicit async stop removes h2 from LLAMA_SERVERS and kills it.
        h2.stop().await.unwrap();
        assert!(!is_llama_server_alive_on_port(p2));
    }

    #[test]
    fn server_log_path_isolates_ports() {
        let bin = std::path::Path::new("/opt/neomind/bin/neomind-rkllm-server");
        let main_log = server_log_path(bin, 29375);
        let companion_log = server_log_path(bin, 29385);
        assert_eq!(
            main_log,
            std::path::PathBuf::from("/opt/neomind/bin/server-29375.log")
        );
        assert_eq!(
            companion_log,
            std::path::PathBuf::from("/opt/neomind/bin/server-29385.log")
        );
        assert_ne!(main_log, companion_log);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_all_llama_servers_and_wait_reaps_registered_child() {
        let _llama_test_guard = LLAMA_SERVERS_TEST_LOCK.lock().await;
        let mut cmd = tokio::process::Command::new("/bin/sleep");
        cmd.arg("30").kill_on_drop(true);
        let child = cmd.spawn().expect("spawn sleep");
        let pid = child.id();
        let proc = LlamaServerProcess {
            port: 59123,
            child: std::sync::Arc::new(tokio::sync::Mutex::new(child)),
            pid,
        };
        LLAMA_SERVERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(proc);

        assert!(is_llama_server_alive_on_port(59123));
        stop_all_llama_servers_and_wait(Duration::from_secs(3)).await;
        assert!(!is_llama_server_alive_on_port(59123));
    }
}
