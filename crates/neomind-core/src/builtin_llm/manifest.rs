use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Default builtin model. `BUILTIN_MODELS` (below) is the full registry; the
/// user picks which one to install, this is the default/recommended entry.
/// LFM2.5-2.6B per the user's production testing (2026-10-10): LFM and
/// Qwen3.5-4B are the two best performers in real agent sessions, LFM takes
/// the default. Note this CONTRADICTS the 2026-09 harness eval (which
/// preferred MiniCPM at 81% tool accuracy) — the recorded call is
/// real-world usage over the harness.
pub const BUILTIN_MODEL_ID: &str = "sparkx2.6-1.7b";

/// Canonical instance ID for the main bundled local LLM backend.
pub const BUILTIN_INSTANCE_ID: &str = "builtin-llm";

/// Pre-1.5.2 instance ID retained strictly for idempotent storage migration.
pub const LEGACY_BUILTIN_INSTANCE_ID: &str = "builtin-lfm25-2.6b";

/// Normalize legacy pre-1.5.2 builtin instance ID (`"builtin-lfm25-2.6b"`) to
/// canonical `"builtin-llm"`, leaving all other IDs untouched.
pub fn normalize_builtin_instance_id(id: &str) -> &str {
    if id == LEGACY_BUILTIN_INSTANCE_ID {
        BUILTIN_INSTANCE_ID
    } else {
        id
    }
}

/// Normalize an optional backend ID, mapping `"builtin-lfm25-2.6b"` to `"builtin-llm"`.
pub fn normalize_builtin_instance_id_opt(id: Option<String>) -> Option<String> {
    id.map(|s| normalize_builtin_instance_id(&s).to_string())
}

/// On-disk record of an installed vision projector (mmproj). Lives inside
/// `ModelManifest` so presence checks (`mmproj_path().exists()`) double as
/// "vision is installed for this model".
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct MmprojFile {
    pub file_name: String,
    pub sha256: String,
}

/// Download source + size for a model's vision projector. Registry/catalog
/// entries only — the on-disk manifest stores the slimmer [`MmprojFile`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct MmprojSource {
    /// Canonical local file name (stored under `models/<id>/`).
    pub file_name: String,
    pub sha256: String,
    /// HuggingFace repo hosting `hf_file` (usually the model's own repo).
    pub hf_repo: String,
    /// Filename *in the HF repo* (may differ from `file_name`).
    pub hf_file: String,
    pub size_bytes: u64,
}

/// The model format this manifest was installed as. Open string, NOT an
/// enum: vendor model packages keep appearing (gguf today; rkllm for
/// Rockchip NPU, further vendor formats later) and each must not require a
/// platform-code change to be *described*. Consumers branch on it only
/// where behavior truly differs (import validation, spawn dialect); the
/// value is written at install time so historical manifests never need a
/// migration guess. Rules: lowercase ascii/digits/hyphen, 2-16 chars, and
/// a vendor that breaks package compatibility versions its string
/// ("rkllm" → "rkllm2") rather than redefining it.
pub const MODEL_FORMAT_GGUF: &str = "gguf";
pub const MODEL_FORMAT_RKNN3: &str = "rknn3";

/// One constituent file in a multi-file model package (e.g. Rockchip `rknn3`
/// packages split graph `.rknn`, weights `.weight`, `tokenizer.gguf`,
/// `embed.bin`, and optional `rope.safetensors`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ModelPackageFile {
    pub file_name: String,
    pub role: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hf_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hf_file: Option<String>,
    #[serde(default)]
    pub size_bytes: u64,
}

/// Resolved constituent paths for spawning `neomind-rkllm-server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rknn3ModelPaths {
    pub model: PathBuf,
    pub weight: PathBuf,
    pub tokenizer: PathBuf,
    pub embed: PathBuf,
    pub rope: Option<PathBuf>,
    pub vision: Option<PathBuf>,
    pub vision_weight: Option<PathBuf>,
    pub audio: Option<PathBuf>,
    pub device_id: Option<String>,
}

fn default_model_format() -> String {
    MODEL_FORMAT_GGUF.to_string()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelManifest {
    pub id: String,
    pub version: String,
    pub file_name: String,
    pub sha256: String,
    pub quant: String,
    /// Format of the installed package (see [`MODEL_FORMAT_GGUF`]). Absent
    /// on pre-format manifests → "gguf" (everything older is gguf).
    #[serde(default = "default_model_format")]
    pub format: String,
    /// Vision projector, when the model was installed with one. Absent on
    /// text-only models AND on pre-mmproj manifests (serde default keeps
    /// those parsing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmproj: Option<MmprojFile>,
    /// Multi-file package entries (used by non-GGUF formats such as `rknn3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ModelPackageFile>>,
    /// Optional target NPU device override for `rknn3` packages
    /// (e.g. `"native"` for on-chip `/dev/rknpu3`, or `"0001:11:00.0"` for PCIe RK1828).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

impl ModelManifest {
    pub fn model_path(&self, models_dir: &Path) -> PathBuf {
        models_dir.join(&self.id).join(&self.file_name)
    }

    pub fn is_rknn3(&self) -> bool {
        self.format == MODEL_FORMAT_RKNN3
    }

    /// Resolve constituent file paths for an `rknn3` package under
    /// `models_dir/<id>/`. Returns `None` for non-rknn3 manifests.
    pub fn rknn3_package_paths(&self, models_dir: &Path) -> Option<Rknn3ModelPaths> {
        if !self.is_rknn3() {
            return None;
        }
        let dir = models_dir.join(&self.id);
        let find_role = |role: &str| -> Option<PathBuf> {
            self.files
                .as_ref()?
                .iter()
                .find(|f| f.role == role)
                .map(|f| dir.join(&f.file_name))
        };
        let model = find_role("model").unwrap_or_else(|| {
            if self.file_name.is_empty() {
                dir.join("model.rknn")
            } else {
                dir.join(&self.file_name)
            }
        });
        let weight = find_role("weight").unwrap_or_else(|| dir.join("model.weight"));
        let tokenizer = find_role("tokenizer").unwrap_or_else(|| dir.join("tokenizer.gguf"));
        let embed = find_role("embed").unwrap_or_else(|| dir.join("embed.bin"));
        let rope = find_role("rope").or_else(|| {
            let fallback = dir.join("rope.safetensors");
            fallback.exists().then_some(fallback)
        });
        let vision = find_role("vision");
        let vision_weight = find_role("vision_weight");
        let audio = find_role("audio");
        Some(Rknn3ModelPaths {
            model,
            weight,
            tokenizer,
            embed,
            rope,
            vision,
            vision_weight,
            audio,
            device_id: self.device_id.clone(),
        })
    }

    /// True when the manifest carries an existing vision projector (GGUF mmproj)
    /// or RKNN3 vision encoder (`vision.rknn`).
    pub fn has_vision_encoder(&self, models_dir: &Path) -> bool {
        if self.mmproj_path(models_dir).is_some_and(|p| p.exists()) {
            return true;
        }
        self.rknn3_package_paths(models_dir)
            .and_then(|rk| rk.vision)
            .is_some_and(|p| p.exists())
    }

    /// True when every required weight/config file for this package exists on disk.
    pub fn all_required_files_exist(&self, models_dir: &Path) -> bool {
        if let Some(rk) = self.rknn3_package_paths(models_dir) {
            rk.model.exists()
                && rk.weight.exists()
                && rk.tokenizer.exists()
                && rk.embed.exists()
                && rk.rope.as_ref().is_none_or(|p| p.exists())
                && rk.vision.as_ref().is_none_or(|p| p.exists())
                && rk.vision_weight.as_ref().is_none_or(|p| p.exists())
                && rk.audio.as_ref().is_none_or(|p| p.exists())
        } else {
            self.model_path(models_dir).exists()
        }
    }

    /// Total on-disk bytes (follows symlinks via `std::fs::metadata`).
    pub fn total_disk_bytes(&self, models_dir: &Path) -> u64 {
        if let Some(files) = self.files.as_ref().filter(|f| !f.is_empty()) {
            let dir = models_dir.join(&self.id);
            return files
                .iter()
                .filter_map(|f| std::fs::metadata(dir.join(&f.file_name)).ok())
                .map(|m| m.len())
                .sum();
        }
        let main_len = std::fs::metadata(self.model_path(models_dir))
            .map(|m| m.len())
            .unwrap_or(0);
        let mm_len = self
            .mmproj_path(models_dir)
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        main_len.saturating_add(mm_len)
    }

    /// Path of the recorded mmproj file, if any. Existence is the spawn-time
    /// gate for `--mmproj` (a missing file degrades to text-only, never a
    /// failed spawn).
    pub fn mmproj_path(&self, models_dir: &Path) -> Option<PathBuf> {
        self.mmproj
            .as_ref()
            .map(|m| models_dir.join(&self.id).join(&m.file_name))
    }
}

/// One installable builtin model (registry entry).
#[derive(Clone)]
pub struct BuiltinModelDef {
    /// Canonical local file name + sha (stored under `models/<id>/`).
    pub manifest: ModelManifest,
    /// Human name shown in the picker (e.g. "Qwen3.5-4B").
    pub display_name: &'static str,
    /// HuggingFace repo hosting `hf_file`.
    pub hf_repo: &'static str,
    /// Filename *in the HF repo* (may differ from the canonical `file_name`).
    pub hf_file: &'static str,
    /// Download size in bytes (for the picker).
    pub size_bytes: u64,
    /// Default context window for this model. Defaults are generous (128K
    /// where the arch allows) — the spawn path caps the window to what the
    /// device RAM can fund (see `kv_bytes_per_token` + cap_ctx_by_ram).
    pub default_ctx: u32,
    /// Native context ceiling (display); default_ctx is the run default.
    pub max_ctx: u32,
    /// KV-cache cost model backing the spawn-time RAM guard, exact from the
    /// HF config (fp16 K+V): bytes/token over the FULL-attention layers,
    /// plus context-independent state (sliding-window layers keep a fixed
    /// window; linear-attention layers keep a fixed recurrence). None = no
    /// guard data → the RAM cap is skipped for this model.
    pub kv_bytes_per_token: Option<u32>,
    pub kv_const_bytes: Option<u64>,
    /// Per-model sampling defaults (None = platform-wide legacy default).
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    /// min_p override (llama.cpp default 0.05). MiniCPM5's official card
    /// requires 0.0 — see the model entry.
    pub min_p: Option<f32>,
    /// repeat_penalty override (llama.cpp default 1.0 = off). Part of the
    /// official cards that specify it (MiniCPM 1.05, LFM 1.1).
    pub repeat_penalty: Option<f32>,
    /// One-line capability note for the picker.
    pub notes: &'static str,
    /// This entry is a fallback if the model cannot run (reserved).
    pub recommended: bool,
    /// Whether thinking/reasoning is enabled by default for this model.
    /// LFM's thinking is integral (cannot be off); Qwen3.5 runs faster
    /// non-thinking for agent tool calls (eval 76% cmd_ok was non-thinking);
    /// Gemma defaults to thinking.
    pub default_thinking: bool,

    /// Thinking cannot be turned off for this model (LFM's template ignores
    /// the toggle). A MODEL property — must never be derived from "is this
    /// the default" (that comparison silently flipped when the default
    /// moved to MiniCPM and mis-flagged LFM installs on the restart path).
    pub thinking_is_integral: bool,
    /// Recommended MINIMUM available RAM (MB): weights + KV cache + runtime
    /// + OS headroom. The UI discourages (not blocks) installs below this.
    ///
    /// Entries with an mmproj must include its weights here.
    pub min_ram_mb: u64,
    /// Vision projector shipped alongside the model. `None` = text-only.
    /// Downloaded with the model (never separately switchable); spawn passes
    /// `--mmproj` when the file is present.
    pub mmproj: Option<MmprojSource>,
    /// Instance role: `None` = main chat model (the switchable builtin);
    /// `Some("vlm")` = vision companion — spawns on its own port alongside
    /// the main model, is NEVER set as the active chat backend, and is
    /// picked up by the vision tool / image delegation through
    /// `supports_multimodal`.
    pub role: Option<&'static str>,
    /// Minimum llama.cpp runtime tag required to run this model (e.g. `Some("b13377")`).
    pub min_runtime: Option<&'static str>,
}

/// The builtin model registry. LFM2.5-2.6B is the default (2026-10-10,
/// user's production testing — LFM/Qwen3.5-4B were the two best real-world
/// performers; the 2026-09 harness eval preferred MiniCPM and that data
/// stays on record in the notes); Qwen3.5-4B is the strongest alternative;
/// MiniCPM5-2B remains the harness-eval pick; Gemma4-E2B adds a QAT +
/// vision-friendly option; LiquidAI d1-2B is the recommended decision companion.
pub static BUILTIN_MODELS: LazyLock<Vec<BuiltinModelDef>> = LazyLock::new(|| {
    vec![
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "sparkx2.6-1.7b".to_string(),
                version: "1.0".to_string(),
                file_name: "sparkx2.6-1.7b-q4_k_m.gguf".to_string(),
                sha256: "7abd9859c10924be3c583945456fa9b25d0569484876105a7b7376f7938fffb7"
                    .to_string(),
                quant: "q4_k_m".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "Spark-X2.6-1.7B",
            temperature: Some(1.0),
            top_p: Some(0.95),
            // Official point: top_k off.
            top_k: Some(0),
            min_p: None,
            repeat_penalty: Some(1.0),
            hf_repo: "XHToken/Spark-X2.6-1.7B-GGUF",
            hf_file: "Spark-X2.6-1.7B-Q4_K_M.gguf",
            size_bytes: 1_768_720_512,
            // 64K default (2026-11 v1.4.0 Pareto sweet spot): jumps +10-30pp over
            // 16K/32K to 70% on high-context workloads with 0 FalseSuccess and
            // only 2.24 GiB RSS (vs 128K adding 0pp for +491 MiB).
            default_ctx: 65_536,
            max_ctx: 1_048_576,
            // Measured 2026-11 via model_onboard.py Gate 0 (16K→64K linear fit):
            // 8,341 B/token under q8_0 KV → 16,682 B/token in f16 registry units
            // (vram.rs / handlers.rs halve for q8_0, matching measured RSS <2%).
            kv_bytes_per_token: Some(16_682),
            kv_const_bytes: Some(0),
            notes: "Apache-2.0 zh+en; hybrid attention, 64K Pareto default (1M max); 73.9% v1.4.0 gate",
            recommended: true,
            default_thinking: true,
            thinking_is_integral: false,
            min_ram_mb: 3_072,
            mmproj: None,
            role: None,
            min_runtime: None,
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "sparkx2.6-4b".to_string(),
                version: "1.0".to_string(),
                file_name: "sparkx2.6-4b-q4_k_m.gguf".to_string(),
                sha256: "91cb2811aebb47ac916aa619d27d4cdd7f4143106b7917accb8ead4cd7f5cbd9"
                    .to_string(),
                quant: "q4_k_m".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "Spark-X2.6-4B",
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(0),
            min_p: None,
            repeat_penalty: Some(1.0),
            hf_repo: "XHToken/Spark-X2.6-4B-GGUF",
            hf_file: "Spark-X2.6-4B-Q4_K_M.gguf",
            size_bytes: 3_543_441_312,
            default_ctx: 131_072,
            max_ctx: 1_048_576,
            kv_bytes_per_token: None,
            kv_const_bytes: None,
            notes: "Apache-2.0 · Bilingual · Hybrid-attention 1M ctx · Thinking budget",
            recommended: false,
            default_thinking: true,
            thinking_is_integral: false,
            min_ram_mb: 6_144,
            mmproj: None,
            role: None,
            min_runtime: None,
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "lfm3-1.7b".to_string(),
                version: "1.0".to_string(),
                file_name: "lfm3-1.7b-q4_k_m.gguf".to_string(),
                sha256: "3793e1e6e2266919d6e015287221b41100175a98eddaba92e111aed3b05c93c4"
                    .to_string(),
                quant: "q4_k_m".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "LFM3-1.7B",
            temperature: Some(0.1),
            top_p: Some(1.0),
            top_k: Some(50),
            min_p: Some(0.0),
            repeat_penalty: Some(1.1),
            hf_repo: "LiquidAI/LFM3-1.7B-GGUF",
            hf_file: "LFM3-1.7B-Q4_K_M.gguf",
            size_bytes: 1_099_627_808,
            default_ctx: 131_072,
            max_ctx: 131_072,
            kv_bytes_per_token: None,
            kv_const_bytes: None,
            notes: "LiquidAI next-gen · Thinking-first + tool calling · Runtime >= b11960",
            recommended: false,
            default_thinking: true,
            thinking_is_integral: true,
            min_ram_mb: 3_072,
            mmproj: None,
            role: None,
            min_runtime: None,
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "qwen3.5-4b".to_string(),
                version: "1.0".to_string(),
                file_name: "qwen3.5-4b-q4_k_m.gguf".to_string(),
                sha256: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4"
                    .to_string(),
                quant: "q4_k_m".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "Qwen3.5-4B",
            // Official non-thinking recommendation (qwen.readthedocs.io).
            temperature: Some(0.7),
            top_p: Some(0.8),
            top_k: Some(20),
            min_p: None,
            repeat_penalty: None,
            hf_repo: "unsloth/Qwen3.5-4B-GGUF",
            hf_file: "Qwen3.5-4B-Q4_K_M.gguf",
            size_bytes: 2_740_000_000,
            // 128K default (2026-10-10): hybrid arch — 24 of 32 layers are
            // linear attention (fixed recurrence, f32 state 24L × 32v ×
            // 128×128 × 4B ≈ 201 MB const), 8 full-attn L × 4kv × 256hd ×
            // 2 × 2B = 32,768 B/token → 4.2 GB at 128K. RAM-rich hosts run
            // the full window; the spawn guard caps small devices.
            default_ctx: 131072,
            max_ctx: 262144,
            kv_bytes_per_token: Some(32_768),
            kv_const_bytes: Some(201_326_592),
            notes: "端侧最强 agent 之一(2026-09 评测 70 分@16K)— 8K 下会大幅退化;自带视觉(mmproj 随模型下载)",
            recommended: false,
            default_thinking: false,
            thinking_is_integral: false,
            // 4096 (model alone) + ~672 MB F16 projector.
            min_ram_mb: 4_800,
            mmproj: Some(MmprojSource {
                file_name: "qwen3.5-4b-mmproj-f16.gguf".to_string(),
                sha256: "cd88edcf8d031894960bb0c9c5b9b7e1fea6abee02b9f7ce925a00d12891f864"
                    .to_string(),
                hf_repo: "unsloth/Qwen3.5-4B-GGUF".to_string(),
                hf_file: "mmproj-F16.gguf".to_string(),
                // F16: the llama.cpp-universal projector variant; F32 doubles
                // the footprint for marginal quality, BF16 adds compat risk.
                size_bytes: 672_423_616,
            }),
            role: None,
            min_runtime: None,
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "minicpm-v-4.7-1b".to_string(),
                version: "1.0".to_string(),
                file_name: "minicpm-v-4.7-1b-q4_k_m.gguf".to_string(),
                // Official openbmb LFS oid (recaptured 2026-10-30 via the HF
                // API tree). The repo re-uploaded this file on 2026-10-26
                // ("add thinking-enabled variants" + chat-template update);
                // the 2026-10-19 pin went stale and made every download fail
                // hash verification.
                sha256: "f18f594747e5317ab490cff9c06339c9cfb89acbe2f02ebc48a4e167bc23576d"
                    .to_string(),
                quant: "q4_k_m".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "MiniCPM-V-4.7-1B",
            // Low-temp VQA point (the field's manual Jetson deployment of
            // this exact model runs --temp 0; 0.1 keeps a sliver of sampling
            // to avoid degenerate loops). top_p/top_k: MiniCPM family
            // defaults — no official card values for this release.
            temperature: Some(0.1),
            top_p: Some(0.95),
            top_k: Some(40),
            min_p: None,
            repeat_penalty: None,
            hf_repo: "openbmb/MiniCPM-V-4.7-1B-GGUF",
            hf_file: "MiniCPM-V-4_7-1B-Q4_K_M.gguf",
            size_bytes: 672_003_680,
            // The companion answers short describe-the-image prompts — it
            // never carries an agent history. 32K default keeps the KV tiny;
            // no kv cost model on record, so the main guard passes through
            // and the companion's own availability gate (weights + projector
            // + headroom) is the RAM authority.
            default_ctx: 32768,
            max_ctx: 32768,
            kv_bytes_per_token: None,
            kv_const_bytes: None,
            notes: "视觉伴侣(VLM)— 与主模型并行负责看图(vision 工具与聊天传图委托);官方 openbmb Q4_K_M + F16-4x 投影器,常驻约 1.6 GB",
            recommended: false,
            default_thinking: false,
            thinking_is_integral: false,
            // Weights 672 MB + F16-4x projector 901 MB + runtime headroom.
            min_ram_mb: 2_400,
            mmproj: Some(MmprojSource {
                file_name: "minicpm-v-4.7-1b-mmproj-f16-4x.gguf".to_string(),
                sha256: "1e0ab439877e6896ded59ff24cdd242fdffb236394f6fc4a5b019cbd60bb5f4a"
                    .to_string(),
                hf_repo: "openbmb/MiniCPM-V-4.7-1B-GGUF".to_string(),
                hf_file: "mmproj-model-f16-4x.gguf".to_string(),
                size_bytes: 901_033_888,
            }),
            role: Some("vlm"),
            min_runtime: None,
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "lfm3-vl-2b".to_string(),
                version: "1.0".to_string(),
                file_name: "lfm3-vl-2b-q4_k_m.gguf".to_string(),
                sha256: "56dac2e192ff0d9ab8507f4f1aeb4aed0463449bbbefaac79497f041c95f21eb"
                    .to_string(),
                quant: "q4_k_m".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "LFM3-VL-2B",
            temperature: Some(0.1),
            top_p: Some(1.0),
            top_k: Some(50),
            min_p: Some(0.0),
            repeat_penalty: Some(1.1),
            hf_repo: "LiquidAI/LFM3-VL-2B-GGUF",
            hf_file: "LFM3-VL-2B-Q4_K_M.gguf",
            size_bytes: 1_099_627_808,
            default_ctx: 32_768,
            max_ctx: 32_768,
            kv_bytes_per_token: None,
            kv_const_bytes: None,
            notes: "Vision companion (VLM) · Thinking-first · Q8 mmproj 203MB · >= b11960",
            recommended: false,
            default_thinking: true,
            thinking_is_integral: false,
            min_ram_mb: 3_072,
            mmproj: Some(MmprojSource {
                file_name: "mmproj-lfm3-vl-2b-q8_0.gguf".to_string(),
                sha256: "c5c5b58d544a18da919172d2d0368090ea1a4a351b6feb7f8a326a264a5918ab"
                    .to_string(),
                hf_repo: "LiquidAI/LFM3-VL-2B-GGUF".to_string(),
                hf_file: "mmproj-LFM3-VL-2B-Q8_0.gguf".to_string(),
                size_bytes: 203_031_872,
            }),
            role: Some("vlm"),
            min_runtime: None,
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "d1-2b".to_string(),
                version: "1.0".to_string(),
                file_name: "d1-2b-q8_0.gguf".to_string(),
                sha256: "21ae6d9eb6cbb9f5817786b95f3b08f9ea307abef91acc7726ce852c4d7fa687"
                    .to_string(),
                quant: "q8_0".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "LiquidAI d1-2B (2B Decision)",
            temperature: Some(0.0),
            top_p: Some(1.0),
            top_k: Some(1),
            min_p: None,
            repeat_penalty: Some(1.0),
            hf_repo: "LiquidAI/d1-2B-GGUF",
            hf_file: "d1-2B-Q8_0.gguf",
            size_bytes: 1_846_242_048,
            default_ctx: 8_192,
            max_ctx: 65_536,
            kv_bytes_per_token: None,
            kv_const_bytes: None,
            notes: "LFM Open License v1.0 · Multimodal System One decision companion (noul/choice/score/number/box/boxes) · ~2.05GB · >= b13377",
            recommended: true,
            default_thinking: false,
            thinking_is_integral: false,
            min_ram_mb: 4_096,
            mmproj: Some(MmprojSource {
                file_name: "mmproj-d1-2b-q8_0.gguf".to_string(),
                sha256: "577bf3ff355e0d68c3c6e06897e4aa3554b371114e063aabc8c8839fc2f3eecc"
                    .to_string(),
                hf_repo: "LiquidAI/d1-2B-GGUF".to_string(),
                hf_file: "mmproj-d1-2B-Q8_0.gguf".to_string(),
                size_bytes: 203_031_872,
            }),
            role: Some("decision"),
            min_runtime: Some("b13377"),
        },
    ]
});

/// Registry lookup by id.
pub fn model_def(id: &str) -> Option<&'static BuiltinModelDef> {
    BUILTIN_MODELS.iter().find(|d| d.manifest.id == id)
}

/// The default (recommended) registry entry.
pub fn default_model_def() -> &'static BuiltinModelDef {
    BUILTIN_MODELS
        .iter()
        .find(|d| d.manifest.id == BUILTIN_MODEL_ID)
        .expect("default model present")
}

fn manifest_path(models_dir: &Path, id: &str) -> PathBuf {
    models_dir.join(id).join("manifest.json")
}

pub fn save_manifest(models_dir: &Path, m: &ModelManifest) -> anyhow::Result<()> {
    let dir = models_dir.join(&m.id);
    std::fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(m)?;
    std::fs::write(manifest_path(models_dir, &m.id), json)?;
    Ok(())
}

pub fn load_manifest(models_dir: &Path, id: &str) -> anyhow::Result<Option<ModelManifest>> {
    let p = manifest_path(models_dir, id);
    if !p.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(p)?;
    Ok(Some(serde_json::from_str(&raw)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "neomind-builtin-manifest-{}-{}",
            tag,
            std::process::id()
        ))
    }

    /// Every registry entry must carry an explicit sampling point — the
    /// spawn path writes these into llama-server defaults and the backend
    /// instance, and an accidental None would silently fall back to the
    /// legacy global (0.6/0.85/20) for a model whose official point differs.
    #[test]
    fn builtin_models_carry_sampling_points() {
        for def in BUILTIN_MODELS.iter() {
            assert!(
                def.temperature.is_some(),
                "{} missing temperature",
                def.manifest.id
            );
            assert!(def.top_p.is_some(), "{} missing top_p", def.manifest.id);
            assert!(def.top_k.is_some(), "{} missing top_k", def.manifest.id);
        }
    }

    /// The registry is hand-maintained — lock the official/measured
    /// points so a typo can't silently shift a model's behavior.
    #[test]
    fn builtin_models_sampling_values_locked() {
        let by_id = |id: &str| {
            BUILTIN_MODELS
                .iter()
                .find(|d| d.manifest.id == id)
                .unwrap_or_else(|| panic!("{id} missing from registry"))
        };
        assert_eq!(BUILTIN_MODELS.len(), 7);
        let spark1 = by_id("sparkx2.6-1.7b");
        assert_eq!(
            (spark1.temperature, spark1.top_p, spark1.top_k),
            (Some(1.0), Some(0.95), Some(0))
        );
        assert_eq!(spark1.repeat_penalty, Some(1.0));
        assert!(spark1.recommended);
        let spark4 = by_id("sparkx2.6-4b");
        assert_eq!(
            (spark4.temperature, spark4.top_p, spark4.top_k),
            (Some(1.0), Some(0.95), Some(0))
        );
        let lfm3 = by_id("lfm3-1.7b");
        assert_eq!(
            (lfm3.temperature, lfm3.top_p, lfm3.top_k),
            (Some(0.1), Some(1.0), Some(50))
        );
        assert_eq!(lfm3.min_p, Some(0.0));
        assert_eq!(lfm3.repeat_penalty, Some(1.1));
        let qwen = by_id("qwen3.5-4b");
        assert_eq!(
            (qwen.temperature, qwen.top_p, qwen.top_k),
            (Some(0.7), Some(0.8), Some(20))
        );
        let lfm3_vl = by_id("lfm3-vl-2b");
        assert_eq!(
            (lfm3_vl.temperature, lfm3_vl.top_p, lfm3_vl.top_k),
            (Some(0.1), Some(1.0), Some(50))
        );
        let d1 = by_id("d1-2b");
        assert_eq!(
            (d1.temperature, d1.top_p, d1.top_k),
            (Some(0.0), Some(1.0), Some(1))
        );
        assert_eq!(d1.repeat_penalty, Some(1.0));
        assert_eq!(d1.role, Some("decision"));
        assert_eq!(d1.min_runtime, Some("b13377"));
        assert!(d1.recommended);
    }

    #[test]
    fn manifest_roundtrip() {
        let dir = temp_dir("roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        let m = ModelManifest {
            id: BUILTIN_MODEL_ID.to_string(),
            version: "1.0".to_string(),
            file_name: "roundtrip-probe.gguf".to_string(),
            sha256: "abc123".to_string(),
            quant: "q4_k_m".to_string(),
            format: MODEL_FORMAT_GGUF.to_string(),
            mmproj: None,
            files: None,
            device_id: None,
        };
        save_manifest(&dir, &m).expect("save");
        let loaded = load_manifest(&dir, BUILTIN_MODEL_ID)
            .expect("load")
            .expect("some");
        assert_eq!(loaded.file_name, m.file_name);
        assert_eq!(loaded.sha256, "abc123");
        assert_eq!(
            m.model_path(&dir),
            dir.join(BUILTIN_MODEL_ID).join("roundtrip-probe.gguf")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pre-mmproj manifests (written before the field existed) must keep
    /// parsing — serde default, not deny — or every existing install breaks
    /// on upgrade.
    #[test]
    fn legacy_manifest_without_mmproj_parses() {
        let dir = temp_dir("legacy");
        let _ = std::fs::remove_dir_all(&dir);
        let legacy = r#"{
            "id": "lfm25-2.6b",
            "version": "1.0",
            "file_name": "lfm25-2.6b-qad_q4_0.gguf",
            "sha256": "a247afd6",
            "quant": "qad_q4_0"
        }"#;
        std::fs::create_dir_all(dir.join("lfm25-2.6b")).unwrap();
        std::fs::write(dir.join("lfm25-2.6b/manifest.json"), legacy).unwrap();
        let m = load_manifest(&dir, "lfm25-2.6b")
            .expect("load")
            .expect("some");
        assert_eq!(m.mmproj, None);
        assert_eq!(m.mmproj_path(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A manifest WITH an mmproj roundtrips the projector record and resolves
    /// its path beside the model file.
    #[test]
    fn manifest_with_mmproj_roundtrip() {
        let dir = temp_dir("mmproj");
        let _ = std::fs::remove_dir_all(&dir);
        let m = ModelManifest {
            id: "gemma4-e2b".to_string(),
            version: "1.0".to_string(),
            file_name: "gemma-4-E2B_q4_0-it.qat.gguf".to_string(),
            sha256: "fa401b55".to_string(),
            quant: "qat_q4_0".to_string(),
            format: MODEL_FORMAT_GGUF.to_string(),
            mmproj: Some(MmprojFile {
                file_name: "gemma-4-E2B-it-mmproj.gguf".to_string(),
                sha256: "021059cc".to_string(),
            }),
            files: None,
            device_id: None,
        };
        save_manifest(&dir, &m).expect("save");
        let loaded = load_manifest(&dir, "gemma4-e2b")
            .expect("load")
            .expect("some");
        assert_eq!(loaded.mmproj, m.mmproj);
        assert_eq!(
            m.mmproj_path(&dir),
            Some(dir.join("gemma4-e2b/gemma-4-E2B-it-mmproj.gguf"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Lock the projector pins like the sampling points — a typo'd sha/size
    /// silently breaks every NEW vision install while old ones keep working.
    #[test]
    fn builtin_models_mmproj_pins_locked() {
        let by_id = |id: &str| {
            BUILTIN_MODELS
                .iter()
                .find(|d| d.manifest.id == id)
                .unwrap_or_else(|| panic!("{id} missing from registry"))
        };
        let qwen = by_id("qwen3.5-4b").mmproj.as_ref().expect("qwen mmproj");
        assert_eq!(qwen.file_name, "qwen3.5-4b-mmproj-f16.gguf");
        assert_eq!(qwen.hf_file, "mmproj-F16.gguf");
        assert_eq!(qwen.hf_repo, "unsloth/Qwen3.5-4B-GGUF");
        assert_eq!(qwen.size_bytes, 672_423_616);
        assert_eq!(
            qwen.sha256,
            "cd88edcf8d031894960bb0c9c5b9b7e1fea6abee02b9f7ce925a00d12891f864"
        );
        // The vision companions: main + projector pins.
        let vlm = by_id("minicpm-v-4.7-1b");
        assert_eq!(
            vlm.role,
            Some("vlm"),
            "companion entry must carry the vlm role"
        );
        assert_eq!(
            vlm.manifest.sha256,
            "f18f594747e5317ab490cff9c06339c9cfb89acbe2f02ebc48a4e167bc23576d"
        );
        assert_eq!(vlm.size_bytes, 672_003_680);
        let vmm = vlm.mmproj.as_ref().expect("vlm mmproj");
        assert_eq!(vmm.hf_file, "mmproj-model-f16-4x.gguf");
        assert_eq!(vmm.size_bytes, 901_033_888);
        assert_eq!(
            vmm.sha256,
            "1e0ab439877e6896ded59ff24cdd242fdffb236394f6fc4a5b019cbd60bb5f4a"
        );
        assert!(
            vlm.min_ram_mb >= 1_782,
            "floor must cover weights + projector"
        );
        let lfm_vlm = by_id("lfm3-vl-2b");
        assert_eq!(
            lfm_vlm.role,
            Some("vlm"),
            "lfm3-vl-2b entry must carry the vlm role"
        );
        let lvmm = lfm_vlm.mmproj.as_ref().expect("lfm3-vl-2b mmproj");
        assert_eq!(lvmm.file_name, "mmproj-lfm3-vl-2b-q8_0.gguf");
        assert_eq!(lvmm.size_bytes, 203_031_872);
        let d1 = by_id("d1-2b");
        assert_eq!(
            d1.role,
            Some("decision"),
            "d1-2b entry must carry the decision role"
        );
        assert_eq!(
            d1.manifest.sha256,
            "21ae6d9eb6cbb9f5817786b95f3b08f9ea307abef91acc7726ce852c4d7fa687"
        );
        let dmm = d1.mmproj.as_ref().expect("d1-2b mmproj");
        assert_eq!(dmm.file_name, "mmproj-d1-2b-q8_0.gguf");
        assert_eq!(
            dmm.sha256,
            "577bf3ff355e0d68c3c6e06897e4aa3554b371114e063aabc8c8839fc2f3eecc"
        );
        assert_eq!(dmm.size_bytes, 203_031_872);
        // Text-only entries stay text-only.
        for id in ["sparkx2.6-1.7b", "sparkx2.6-4b", "lfm3-1.7b"] {
            assert!(by_id(id).mmproj.is_none(), "{id} must stay text-only");
        }
        // Role discipline: two vlm companions (minicpm-v-4.7-1b, lfm3-vl-2b),
        // one decision companion (d1-2b), everything else is a main model.
        assert_eq!(
            BUILTIN_MODELS
                .iter()
                .filter(|d| d.role == Some("vlm"))
                .count(),
            2
        );
        assert_eq!(
            BUILTIN_MODELS
                .iter()
                .filter(|d| d.role == Some("decision"))
                .count(),
            1
        );
        // Vision entries' RAM floor must include the projector — a floor that
        // ignores ~1 GB of resident weights green-lights OOM installs.
        assert!(by_id("qwen3.5-4b").min_ram_mb >= 4_096 + 600);
    }

    #[test]
    fn manifest_missing_is_none() {
        let dir = temp_dir("missing");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_manifest(&dir, BUILTIN_MODEL_ID).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pre_format_manifest_loads_as_gguf() {
        // The format field postdates deployed installs — a manifest written
        // before it existed must parse with format == "gguf" (everything
        // older IS gguf), never fail, never need a migration.
        let dir = temp_dir("legacy-no-format");
        let _ = std::fs::remove_dir_all(&dir);
        let legacy = r#"{
        "id": "legacy-model",
        "version": "1.0",
        "file_name": "legacy-q4_0.gguf",
        "sha256": "deadbeef",
        "quant": "q4_0"
    }"#;
        let mdir = dir.join("legacy-model");
        std::fs::create_dir_all(&mdir).unwrap();
        std::fs::write(mdir.join("manifest.json"), legacy).unwrap();
        let m = load_manifest(&dir, "legacy-model")
            .expect("load")
            .expect("some");
        assert_eq!(m.format, MODEL_FORMAT_GGUF);
        // And a fresh save now persists the field for the future.
        save_manifest(&dir, &m).expect("save");
        let raw = std::fs::read_to_string(mdir.join("manifest.json")).unwrap();
        assert!(
            raw.contains("\"format\": \"gguf\""),
            "format persisted: {raw}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rknn3_manifest_roundtrip_and_paths() {
        let dir = temp_dir("rknn3");
        let _ = std::fs::remove_dir_all(&dir);
        let mdir = dir.join("spark-rk");
        std::fs::create_dir_all(&mdir).unwrap();
        for name in [
            "m.rknn",
            "m.weight",
            "tok.gguf",
            "emb.bin",
            "rope.safetensors",
        ] {
            std::fs::write(mdir.join(name), b"1234").unwrap();
        }
        let m = ModelManifest {
            id: "spark-rk".to_string(),
            version: "1.0".to_string(),
            file_name: "m.rknn".to_string(),
            sha256: String::new(),
            quant: "w4a16".to_string(),
            format: MODEL_FORMAT_RKNN3.to_string(),
            mmproj: None,
            files: Some(vec![
                ModelPackageFile {
                    file_name: "m.rknn".into(),
                    role: "model".into(),
                    sha256: String::new(),
                    url: None,
                    hf_repo: None,
                    hf_file: None,
                    size_bytes: 4,
                },
                ModelPackageFile {
                    file_name: "m.weight".into(),
                    role: "weight".into(),
                    sha256: String::new(),
                    url: None,
                    hf_repo: None,
                    hf_file: None,
                    size_bytes: 4,
                },
                ModelPackageFile {
                    file_name: "tok.gguf".into(),
                    role: "tokenizer".into(),
                    sha256: String::new(),
                    url: None,
                    hf_repo: None,
                    hf_file: None,
                    size_bytes: 4,
                },
                ModelPackageFile {
                    file_name: "emb.bin".into(),
                    role: "embed".into(),
                    sha256: String::new(),
                    url: None,
                    hf_repo: None,
                    hf_file: None,
                    size_bytes: 4,
                },
                ModelPackageFile {
                    file_name: "rope.safetensors".into(),
                    role: "rope".into(),
                    sha256: String::new(),
                    url: None,
                    hf_repo: None,
                    hf_file: None,
                    size_bytes: 4,
                },
            ]),
            device_id: None,
        };
        save_manifest(&dir, &m).unwrap();
        let loaded = load_manifest(&dir, "spark-rk").unwrap().unwrap();
        assert!(loaded.is_rknn3());
        assert!(!loaded.has_vision_encoder(&dir));
        assert!(loaded.all_required_files_exist(&dir));
        assert_eq!(loaded.total_disk_bytes(&dir), 20);
        let paths = loaded.rknn3_package_paths(&dir).unwrap();
        assert_eq!(paths.model, mdir.join("m.rknn"));
        assert_eq!(paths.weight, mdir.join("m.weight"));
        assert_eq!(paths.tokenizer, mdir.join("tok.gguf"));
        assert_eq!(paths.embed, mdir.join("emb.bin"));
        assert_eq!(paths.rope, Some(mdir.join("rope.safetensors")));
        std::fs::remove_file(mdir.join("emb.bin")).unwrap();
        assert!(!loaded.all_required_files_exist(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rknn3_multimodal_manifest_roundtrip_and_has_vision() {
        let dir = temp_dir("rknn3-vlm");
        let _ = std::fs::remove_dir_all(&dir);
        let mdir = dir.join("minicpm-v-rk3572");
        std::fs::create_dir_all(&mdir).unwrap();
        for name in [
            "llm.rknn",
            "llm.weight",
            "tok.gguf",
            "emb.bin",
            "vision.rknn",
            "vision.weight",
            "audio.rknn",
        ] {
            std::fs::write(mdir.join(name), b"abcd").unwrap();
        }
        let pkg = |f: &str, r: &str| ModelPackageFile {
            file_name: f.into(),
            role: r.into(),
            sha256: String::new(),
            url: None,
            hf_repo: None,
            hf_file: None,
            size_bytes: 4,
        };
        let m = ModelManifest {
            id: "minicpm-v-rk3572".to_string(),
            version: "1.0".to_string(),
            file_name: "llm.rknn".to_string(),
            sha256: String::new(),
            quant: "w4a16".to_string(),
            format: MODEL_FORMAT_RKNN3.to_string(),
            mmproj: None,
            files: Some(vec![
                pkg("llm.rknn", "model"),
                pkg("llm.weight", "weight"),
                pkg("tok.gguf", "tokenizer"),
                pkg("emb.bin", "embed"),
                pkg("vision.rknn", "vision"),
                pkg("vision.weight", "vision_weight"),
                pkg("audio.rknn", "audio"),
            ]),
            device_id: Some("native".to_string()),
        };
        save_manifest(&dir, &m).unwrap();
        let loaded = load_manifest(&dir, "minicpm-v-rk3572").unwrap().unwrap();
        assert!(loaded.has_vision_encoder(&dir));
        assert!(loaded.all_required_files_exist(&dir));
        let paths = loaded.rknn3_package_paths(&dir).unwrap();
        assert_eq!(paths.vision, Some(mdir.join("vision.rknn")));
        assert_eq!(paths.vision_weight, Some(mdir.join("vision.weight")));
        assert_eq!(paths.audio, Some(mdir.join("audio.rknn")));
        assert_eq!(paths.device_id.as_deref(), Some("native"));

        std::fs::remove_file(mdir.join("vision.rknn")).unwrap();
        assert!(!loaded.has_vision_encoder(&dir));
        assert!(!loaded.all_required_files_exist(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
