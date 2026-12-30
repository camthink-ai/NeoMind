//! Builtin LLM bootstrap configuration (env-driven).

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct BuiltinConfig {
    pub enabled: bool,
    /// Deliberate runtime stop (`POST /api/builtin-llm/stop`). Unlike
    /// `enabled = false` (deploy-time env), this is set through the API and
    /// PERSISTS in the engine overrides: bootstrap and the watchdog must
    /// not respawn until the next `restart` clears it.
    pub stopped: bool,
    pub port: u16,
    /// Context-size OVERRIDE. `None` = per-model default (LFM 128K native,
    /// Qwen/Gemma 32K). Set via NEOMIND_BUILTIN_LLM_CTX or the restart API's
    /// `ctx` param — the spawn sites honor this; previously the field existed
    /// but was silently ignored at spawn.
    pub ctx: Option<usize>,
    /// GPU layer override (`NEOMIND_BUILTIN_MODEL_NGL`). `None` (default):
    /// the spawn path auto-sizes the offload to the free VRAM on discrete
    /// NVIDIA GPUs (see `vram.rs` — CUDA-OOM-safe on shared GPUs, full
    /// offload on empty ones, CPU-only `-ngl 0` on saturated ones); on
    /// CPU/Jetson hosts `None` keeps llama-server's own default. An
    /// explicit value always wins and is never second-guessed.
    pub ngl: Option<u16>,
    pub model_path: Option<PathBuf>,
    pub quant_override: Option<String>,
    /// KV cache quantization at spawn: `true` (default) passes
    /// `-fa on -ctk q8_0 -ctv q8_0` — near-lossless, roughly halves KV
    /// memory (verified: 32K + q8 KV uses less device memory than 16K +
    /// f16 on the same model). `NEOMIND_BUILTIN_LLM_KV=f16|off|0` disables
    /// for runtimes/arches where FA or q8 KV misbehaves.
    pub kv_quant: bool,
    /// llama-server slot count. Default `Some(1)`; `NEOMIND_BUILTIN_LLM_PARALLEL=0`
    /// omits the flag (upstream default: 4 slots — the platform then budgets
    /// n_ctx ÷ slots per request). Values 1-16 set the slot count explicitly.
    pub parallel: Option<usize>,
    /// Vision-companion (VLM) feature switch: `NEOMIND_BUILTIN_VLM=off`
    /// disables the companion entirely (no spawn, no status block content,
    /// download of vlm entries still works on request).
    pub vlm_enabled: bool,
    /// Vision-companion llama-server port. Default 29385 — deliberately clear
    /// of 29375 (main builtin) and 29376 (a hot manual-VLM port seen in the
    /// field on Jetson boxes). `NEOMIND_BUILTIN_VLM_PORT` overrides.
    pub vlm_port: u16,
    /// Companion ctx OVERRIDE (`NEOMIND_BUILTIN_VLM_CTX`). `None` = follow
    /// the companion model's `default_ctx` independently of main `ctx`.
    pub vlm_ctx: Option<usize>,
    /// Companion KV-quant override (`NEOMIND_BUILTIN_VLM_KV`); None = follow
    /// the shared `kv_quant`.
    pub vlm_kv_quant: Option<bool>,
    /// Companion GPU-layer override (`NEOMIND_BUILTIN_VLM_NGL`); `None` =
    /// auto-size independently.
    pub vlm_ngl: Option<u16>,
    /// Explicit companion auto must not inherit a main-model NGL pin.
    pub vlm_ngl_auto: bool,
    /// Decision-companion (`/v1/systemone`, `role="decision"`) feature switch.
    /// Disable with `NEOMIND_BUILTIN_DECISION=off`.
    pub decision_enabled: bool,
    /// Decision-companion server port. Default 29395 (clear of main 29375 and
    /// VLM 29385). Override with `NEOMIND_BUILTIN_DECISION_PORT`.
    pub decision_port: u16,
    /// Decision-companion ctx (and `--ubatch-size` for GGUF) override.
    pub decision_ctx: Option<usize>,
    /// Decision-companion GPU-layer override (`NEOMIND_BUILTIN_DECISION_NGL`).
    pub decision_ngl: Option<u16>,
    /// Decision-companion concurrent slot count (`NEOMIND_BUILTIN_DECISION_PARALLEL`).
    /// Defaults to 1 because `/v1/systemone` is prefill-only (on Tesla T4 `-np 1` already
    /// saturates compute at ~25.4 req/s with `p99=348ms`, whereas `-np 4` triggers upstream
    /// `lfm3-d1` LRU slot starvation with `p99=6.24s`). `DecisionGateway` handles P0/P1
    /// priority admission ahead of the server; `1..=16` remains opt-in via env.
    pub decision_parallel: usize,
}

impl Default for BuiltinConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            stopped: false,
            // [port choice] llama-server's OWN default is 8080 and 8081 is a
            // hot dev port — spawning there collides with any llama.cpp /
            // web-dev tooling the user already runs, and our port-conflict
            // guard then kill_process_on_port()s an innocent process.
            // 29375: deliberately obscure ("2" + the platform's 9375),
            // clears every AI-tool default (llama.cpp 8080, Ollama 11434,
            // LM Studio 1234, gradio 7860) and no known registered service.
            port: 29375,
            ctx: None,
            ngl: None,
            model_path: None,
            quant_override: None,
            kv_quant: true,
            parallel: Some(1),
            vlm_enabled: true,
            vlm_port: 29385,
            vlm_ctx: None,
            vlm_kv_quant: None,
            vlm_ngl: None,
            vlm_ngl_auto: false,
            decision_enabled: true,
            decision_port: 29395,
            decision_ctx: None,
            decision_ngl: None,
            decision_parallel: 1,
        }
    }
}

impl BuiltinConfig {
    pub fn from_env() -> Self {
        let mut c = Self::default();
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_LLM")
            && v.trim().eq_ignore_ascii_case("off")
        {
            c.enabled = false;
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_LLM_PORT")
            && let Ok(p) = v.trim().parse()
        {
            c.port = p;
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_LLM_CTX") {
            // 0 / garbage is ignored rather than bricking the spawn.
            if let Ok(n) = v.trim().parse::<usize>()
                && n >= 1024
            {
                c.ctx = Some(n);
            }
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_MODEL_PATH")
            && !v.trim().is_empty()
        {
            c.model_path = Some(PathBuf::from(v.trim()));
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_MODEL_NGL")
            && let Ok(n) = v.trim().parse()
        {
            c.ngl = Some(n);
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_LLM_PARALLEL") {
            match v.trim().parse::<usize>() {
                Ok(0) => c.parallel = None,
                Ok(n) if (1..=16).contains(&n) => c.parallel = Some(n),
                _ => {} // garbage ignored — keep the default
            }
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_LLM_KV") {
            let v = v.trim().to_ascii_lowercase();
            if matches!(v.as_str(), "f16" | "off" | "0" | "false") {
                c.kv_quant = false;
            }
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_VLM") {
            let v = v.trim().to_ascii_lowercase();
            if matches!(v.as_str(), "off" | "0" | "false" | "disable" | "disabled") {
                c.vlm_enabled = false;
            }
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_VLM_PORT")
            && let Ok(p) = v.trim().parse()
        {
            c.vlm_port = p;
        }
        // Companion-specific engine overrides — the DECOUPLING matters more
        // than the knobs themselves: without these, the main-model
        // NEOMIND_BUILTIN_LLM_CTX/KV/NGL silently moved the companion too.
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_VLM_CTX")
            && let Ok(n) = v.trim().parse::<usize>()
            && n >= 1024
        {
            c.vlm_ctx = Some(n);
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_VLM_KV") {
            let v = v.trim().to_ascii_lowercase();
            if matches!(v.as_str(), "f16" | "off" | "0" | "false") {
                c.vlm_kv_quant = Some(false);
            } else if matches!(v.as_str(), "q8_0" | "on" | "1" | "true") {
                c.vlm_kv_quant = Some(true);
            }
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_VLM_NGL")
            && let Ok(n) = v.trim().parse()
        {
            c.vlm_ngl = Some(n);
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_DECISION") {
            let v = v.trim().to_ascii_lowercase();
            if matches!(v.as_str(), "off" | "0" | "false" | "disable" | "disabled") {
                c.decision_enabled = false;
            }
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_DECISION_PORT")
            && let Ok(p) = v.trim().parse()
        {
            c.decision_port = p;
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_DECISION_CTX")
            && let Ok(n) = v.trim().parse::<usize>()
            && n >= 512
        {
            c.decision_ctx = Some(n);
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_DECISION_NGL")
            && let Ok(n) = v.trim().parse()
        {
            c.decision_ngl = Some(n);
        }
        if let Ok(v) = std::env::var("NEOMIND_BUILTIN_DECISION_PARALLEL")
            && let Ok(n) = v.trim().parse::<usize>()
        {
            c.decision_parallel = n.clamp(1, 16);
        }
        apply_persisted_overrides(&mut c);
        c
    }

    /// Effective context for a model whose own default is `default_ctx`:
    /// an explicit override wins, else the model default.
    pub fn effective_ctx(&self, default_ctx: u32) -> usize {
        self.ctx.unwrap_or(default_ctx as usize)
    }
}

/// Engine knobs set through the restart API, persisted beside the model data.
///
/// Why: the API used to write only the PROCESS env; a service restart
/// re-applied the systemd drop-in and silently reverted the change
/// (2026-10-30: ctx 32768 -> 8192, below the agent's prompt overhead, every
/// chat turn failed). Precedence: default < env < these overrides. The UI
/// owns these values; explicit auto/default flags override inherited env pins.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct EngineOverrides {
    /// Deliberate stop flag — `true` keeps bootstrap/watchdog from spawning
    /// until a `restart` clears it. `apply_to` only ever SETS it; the stop
    /// and restart handlers own clearing it (they rewrite the file).
    #[serde(default)]
    pub stopped: bool,
    /// Explicit model default / automatic offload override inherited env pins.
    #[serde(default)]
    pub ctx_default: bool,
    #[serde(default)]
    pub ngl_auto: bool,
    #[serde(default)]
    pub vlm_ngl_auto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctx: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ngl: Option<u16>,
    /// Some(0) = omit `--parallel` (upstream default); Some(1..=16) = slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kv_quant: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_ctx: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_kv_quant: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_ngl: Option<u16>,
}

static OVERRIDES_PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static OVERRIDES_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Point [`BuiltinConfig::from_env`] at the persisted overrides file. Called
/// once at server startup; callers without a data dir (tests, subcommands)
/// keep the env-only behavior.
pub fn set_engine_overrides_path(path: std::path::PathBuf) {
    let _ = OVERRIDES_PATH.set(path);
}

pub fn engine_overrides_path() -> Option<std::path::PathBuf> {
    OVERRIDES_PATH.get().cloned()
}

impl EngineOverrides {
    pub fn try_load(path: &std::path::Path) -> std::io::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    pub fn load(path: &std::path::Path) -> Self {
        Self::try_load(path).unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read engine overrides");
            Self::default()
        })
    }
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        use std::io::Write;
        let tmp = path.with_extension(format!(
            "tmp-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            file.write_all(&serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
            file.sync_all()?;
            std::fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    pub(crate) fn apply_to(&self, c: &mut BuiltinConfig) {
        if self.stopped {
            c.stopped = true;
        }
        if self.ctx_default {
            c.ctx = None;
        } else if let Some(v) = self.ctx
            && v >= 1024
        {
            c.ctx = Some(v);
        }
        if self.ngl_auto {
            c.ngl = None;
        } else if let Some(v) = self.ngl {
            c.ngl = Some(v);
        }
        if let Some(v) = self.parallel {
            c.parallel = match v {
                0 => None,
                1..=16 => Some(v),
                _ => c.parallel,
            };
        }
        if let Some(v) = self.kv_quant {
            c.kv_quant = v;
        }
        if let Some(v) = self.vlm_ctx
            && v >= 1024
        {
            c.vlm_ctx = Some(v);
        }
        if let Some(v) = self.vlm_kv_quant {
            c.vlm_kv_quant = Some(v);
        }
        c.vlm_ngl_auto = self.vlm_ngl_auto;
        if self.vlm_ngl_auto {
            c.vlm_ngl = None;
        } else if let Some(v) = self.vlm_ngl {
            c.vlm_ngl = Some(v);
        }
    }
}

fn apply_persisted_overrides(c: &mut BuiltinConfig) {
    let Some(path) = OVERRIDES_PATH.get() else {
        return;
    };
    let overrides = EngineOverrides::load(path);
    if overrides == EngineOverrides::default() {
        return;
    }
    overrides.apply_to(c);
    if !OVERRIDES_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::info!(
            ctx = ?c.ctx,
            ngl = ?c.ngl,
            parallel = ?c.parallel,
            kv_quant = c.kv_quant,
            "builtin llm: persisted engine overrides applied (win over systemd/process env)"
        );
    }
}

/// Serializes the complete read/validate/save/restart transaction.
pub(crate) static ENGINE_CHANGE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Temporary offload degradation must not freeze unrelated persisted knobs.
pub(crate) struct WatchdogRecovery {
    pins: (Option<u16>, Option<u16>),
    main_degraded: bool,
    vlm_degraded: bool,
}
impl WatchdogRecovery {
    pub(crate) fn new(cfg: &BuiltinConfig) -> Self {
        Self {
            pins: (cfg.ngl, cfg.vlm_ngl),
            main_degraded: false,
            vlm_degraded: false,
        }
    }
    pub(crate) fn degrade(&mut self) {
        self.main_degraded = true;
    }
    pub(crate) fn degrade_vlm(&mut self) {
        self.vlm_degraded = true;
    }
    pub(crate) fn refresh(&mut self, mut cfg: BuiltinConfig) -> (BuiltinConfig, bool, bool) {
        let pins = (cfg.ngl, cfg.vlm_ngl);
        let main_changed = pins.0 != self.pins.0;
        let vlm_changed = pins.1 != self.pins.1;
        if main_changed {
            self.main_degraded = false;
        }
        if vlm_changed {
            self.vlm_degraded = false;
        }
        if main_changed || vlm_changed {
            self.pins = pins;
        }
        if self.main_degraded {
            cfg.ngl = None;
        }
        if self.vlm_degraded {
            cfg.vlm_ngl = None;
        }
        (cfg, main_changed, vlm_changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 环境变量是进程全局的，与 handlers / runtime_manager 共用同一把锁避免并行互踩。
    fn env_lock() -> &'static Mutex<()> {
        super::super::handlers::builtin_llm_test_serial()
    }

    #[test]
    fn stopped_flag_round_trips_and_applies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("builtin_engine.json");
        let o = EngineOverrides {
            stopped: true,
            ..Default::default()
        };
        o.save(&path).unwrap();
        let loaded = EngineOverrides::load(&path);
        assert!(loaded.stopped);
        let mut cfg = BuiltinConfig::default();
        loaded.apply_to(&mut cfg);
        assert!(cfg.stopped);

        // Pre-stop-era files (no stopped key) keep working: absent = false.
        std::fs::write(&path, br#"{"ctx":4096}"#).unwrap();
        assert!(!EngineOverrides::load(&path).stopped);
        // apply_to only ever SETS the flag — clearing is the handlers' job.
        let mut cleared_overrides = loaded;
        cleared_overrides.stopped = false;
        cleared_overrides.apply_to(&mut cfg);
        assert!(
            cfg.stopped,
            "apply_to must not resurrect the flag by itself"
        );
    }
    #[serial_test::serial]
    #[test]
    fn default_config_has_expected_values() {
        let _g = env_lock().lock().unwrap();
        for var in [
            "NEOMIND_BUILTIN_LLM",
            "NEOMIND_BUILTIN_LLM_PORT",
            "NEOMIND_BUILTIN_LLM_CTX",
            "NEOMIND_BUILTIN_MODEL_PATH",
            "NEOMIND_BUILTIN_MODEL_NGL",
            "NEOMIND_BUILTIN_LLM_KV",
            "NEOMIND_BUILTIN_LLM_PARALLEL",
            "NEOMIND_BUILTIN_VLM",
            "NEOMIND_BUILTIN_VLM_PORT",
            "NEOMIND_BUILTIN_VLM_CTX",
            "NEOMIND_BUILTIN_VLM_KV",
            "NEOMIND_BUILTIN_VLM_NGL",
        ] {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::remove_var(var) };
        }
        let c = BuiltinConfig::from_env();
        assert!(c.enabled);
        assert_eq!(c.port, 29375);
        assert_eq!(c.ctx, None);
        assert!(c.ngl.is_none());
        assert!(c.model_path.is_none());
        assert!(c.quant_override.is_none());
        // KV q8_0 + FA is the spawn default (upstream practice).
        assert!(c.kv_quant);
        // Single slot is the shipped default (see the config field's doc).
        assert_eq!(c.parallel, Some(1));
        // Companion defaults: on, on its own port clear of 29375/29376, and
        // with NO dedicated engine overrides (follow the shared knobs).
        assert!(c.vlm_enabled);
        assert_eq!(c.vlm_port, 29385);
        assert_eq!(c.vlm_ctx, None);
        assert_eq!(c.vlm_kv_quant, None);
        assert_eq!(c.vlm_ngl, None);
        // Effective ctx falls back to the model default.
        assert_eq!(c.effective_ctx(32_768), 32_768);
    }

    #[serial_test::serial]
    #[test]
    fn vlm_env_knobs() {
        let _g = env_lock().lock().unwrap();
        for v in ["off", "0", "false", "OFF"] {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM", v) };
            assert!(!BuiltinConfig::from_env().vlm_enabled, "{v:?} must disable");
        }
        for v in ["on", "1", ""] {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM", v) };
            assert!(BuiltinConfig::from_env().vlm_enabled, "{v:?} keeps default");
        }
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_PORT", "30000") };
        assert_eq!(BuiltinConfig::from_env().vlm_port, 30000);
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_PORT", "garbage") };
        assert_eq!(
            BuiltinConfig::from_env().vlm_port,
            29385,
            "garbage ignored — default stands"
        );
        // Dedicated companion overrides parse; None (unset) means "follow the
        // shared knob".
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_CTX", "8192") };
        assert_eq!(BuiltinConfig::from_env().vlm_ctx, Some(8192));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_CTX", "512") };
        assert_eq!(
            BuiltinConfig::from_env().vlm_ctx,
            None,
            "sub-1024 ctx is ignored, same floor as the main knob"
        );
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_KV", "f16") };
        assert_eq!(BuiltinConfig::from_env().vlm_kv_quant, Some(false));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_KV", "q8_0") };
        assert_eq!(BuiltinConfig::from_env().vlm_kv_quant, Some(true));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_NGL", "99") };
        assert_eq!(BuiltinConfig::from_env().vlm_ngl, Some(99));
        for var in [
            "NEOMIND_BUILTIN_VLM",
            "NEOMIND_BUILTIN_VLM_PORT",
            "NEOMIND_BUILTIN_VLM_CTX",
            "NEOMIND_BUILTIN_VLM_KV",
            "NEOMIND_BUILTIN_VLM_NGL",
        ] {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::remove_var(var) };
        }
    }

    #[serial_test::serial]
    #[test]
    fn kv_quant_env_kill_switch() {
        let _g = env_lock().lock().unwrap();
        for v in ["f16", "off", "0", "false", "F16"] {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_KV", v) };
            assert!(
                !BuiltinConfig::from_env().kv_quant,
                "value {v:?} must disable"
            );
        }
        for v in ["q8_0", "on", "1", ""] {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_KV", v) };
            assert!(
                BuiltinConfig::from_env().kv_quant,
                "value {v:?} must keep the default"
            );
        }
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_BUILTIN_LLM_KV") };
    }

    #[serial_test::serial]
    #[test]
    fn parallel_env_knob() {
        let _g = env_lock().lock().unwrap();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_BUILTIN_LLM_PARALLEL") };
        assert_eq!(BuiltinConfig::from_env().parallel, Some(1));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_PARALLEL", "4") };
        assert_eq!(BuiltinConfig::from_env().parallel, Some(4));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_PARALLEL", "0") };
        assert_eq!(
            BuiltinConfig::from_env().parallel,
            None,
            "0 = omit flag (upstream default)"
        );
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_PARALLEL", "99") };
        assert_eq!(
            BuiltinConfig::from_env().parallel,
            Some(1),
            "out of range ignored"
        );
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_BUILTIN_LLM_PARALLEL") };
    }
    #[serial_test::serial]
    #[test]
    fn env_overrides_apply() {
        let _g = env_lock().lock().unwrap();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM", "off") };
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_PORT", "9001") };
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_CTX", "65536") };
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_MODEL_PATH", "/tmp/custom.gguf") };
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_MODEL_NGL", "99") };
        let c = BuiltinConfig::from_env();
        assert!(!c.enabled);
        assert_eq!(c.port, 9001);
        assert_eq!(c.ctx, Some(65_536));
        assert_eq!(c.effective_ctx(32_768), 65_536);
        assert_eq!(
            c.model_path.as_deref(),
            Some(std::path::Path::new("/tmp/custom.gguf"))
        );
        assert_eq!(c.ngl, Some(99));
        for var in [
            "NEOMIND_BUILTIN_LLM",
            "NEOMIND_BUILTIN_LLM_PORT",
            "NEOMIND_BUILTIN_LLM_CTX",
            "NEOMIND_BUILTIN_MODEL_PATH",
            "NEOMIND_BUILTIN_MODEL_NGL",
        ] {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::remove_var(var) };
        }
    }
    #[serial_test::serial]
    #[test]
    fn invalid_ctx_env_is_ignored() {
        let _g = env_lock().lock().unwrap();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_CTX", "0") };
        assert_eq!(BuiltinConfig::from_env().ctx, None);
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_CTX", "not-a-number") };
        assert_eq!(BuiltinConfig::from_env().ctx, None);
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_BUILTIN_LLM_CTX") };
    }

    /// Persisted engine overrides round-trip and apply on top of the env
    /// defaults (the API-set values must survive a service restart).
    #[test]
    fn engine_overrides_roundtrip_and_apply() {
        let dir =
            std::env::temp_dir().join(format!("neomind-engine-overrides-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("builtin_engine.json");
        let overrides = EngineOverrides {
            ctx: Some(32_768),
            ngl: Some(8),
            parallel: Some(0),
            kv_quant: Some(false),
            ..Default::default()
        };
        overrides.save(&path).expect("save overrides");
        assert_eq!(EngineOverrides::load(&path), overrides);

        let mut cfg = BuiltinConfig::default();
        EngineOverrides::load(&path).apply_to(&mut cfg);
        assert_eq!(cfg.ctx, Some(32_768));
        assert_eq!(cfg.ngl, Some(8));
        assert_eq!(cfg.parallel, None, "0 = omit --parallel");
        assert!(!cfg.kv_quant);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod persistence_regressions {
    use super::*;
    #[test]
    fn explicit_defaults_survive_restart_with_old_env_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.json");
        let overrides = EngineOverrides {
            ctx_default: true,
            ngl_auto: true,
            vlm_ngl_auto: true,
            ..Default::default()
        };
        overrides.save(&path).unwrap();
        let mut cfg = BuiltinConfig {
            ctx: Some(8192),
            ngl: Some(8),
            vlm_ngl: Some(4),
            ..Default::default()
        };
        EngineOverrides::try_load(&path).unwrap().apply_to(&mut cfg);
        assert_eq!(cfg.ctx, None);
        assert_eq!(cfg.ngl, None);
        assert_eq!(cfg.vlm_ngl, None);
    }
    #[test]
    fn numeric_legacy_overrides_still_load() {
        let overrides: EngineOverrides = serde_json::from_str(r#"{"ctx":32768,"ngl":8}"#).unwrap();
        let mut cfg = BuiltinConfig::default();
        overrides.apply_to(&mut cfg);
        assert_eq!(cfg.ctx, Some(32768));
        assert_eq!(cfg.ngl, Some(8));
    }
    #[test]
    fn failed_save_keeps_previous_file_and_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.json");
        std::fs::create_dir(&path).unwrap();
        assert!(EngineOverrides::default().save(&path).is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[cfg(test)]
mod watchdog_regressions {
    use super::*;
    #[test]
    fn watchdog_uses_latest_settings_without_forgetting_temporary_degradation() {
        let initial = BuiltinConfig {
            ctx: Some(8192),
            ngl: Some(8),
            ..Default::default()
        };
        let mut recovery = WatchdogRecovery::new(&initial);
        recovery.degrade();
        let updated = BuiltinConfig {
            ctx: Some(32768),
            kv_quant: false,
            ngl: Some(8),
            ..Default::default()
        };
        let (cfg, main_changed, vlm_changed) = recovery.refresh(updated.clone());
        assert!(!main_changed && !vlm_changed);
        assert_eq!(cfg.ctx, Some(32768));
        assert!(!cfg.kv_quant);
        assert_eq!(cfg.ngl, None);
        let (cfg, main_changed, vlm_changed) = recovery.refresh(BuiltinConfig {
            ngl: Some(16),
            ..updated
        });
        assert!(main_changed);
        assert!(!vlm_changed);
        assert_eq!(cfg.ngl, Some(16));
    }
}
