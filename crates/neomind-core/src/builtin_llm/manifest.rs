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
}

/// The builtin model registry. LFM2.5-2.6B is the default (2026-10-10,
/// user's production testing — LFM/Qwen3.5-4B were the two best real-world
/// performers; the 2026-09 harness eval preferred MiniCPM and that data
/// stays on record in the notes); Qwen3.5-4B is the strongest alternative;
/// MiniCPM5-2B remains the harness-eval pick; Gemma4-E2B adds a QAT +
/// vision-friendly option.
pub static BUILTIN_MODELS: LazyLock<Vec<BuiltinModelDef>> = LazyLock::new(|| {
    vec![
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "minicpm5-2b".to_string(),
                version: "1.0".to_string(),
                file_name: "minicpm5-2b-q4_k_m.gguf".to_string(),
                // Official openbmb LFS oid (captured 2026-09-14 via the
                // repo's LFS pointer). NOTE: the previous pin pointed at a
                // THIRD-PARTY mirror (Abiray) whose bytes differ (2080-byte
                // size delta — a repack); switching sources means switching
                // hashes. Already-downloaded installs keep their file: the
                // sha only gates NEW downloads.
                sha256: "ec2d5801640099e97d8d7e8003ad4d81f336e757811f03a26173dddf386602fd"
                    .to_string(),
                quant: "q4_k_m".to_string(),
            format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "MiniCPM5-2B",
            // Official openbmb card (2026-10 official-first policy):
            // temperature=1.0, top_p=0.95, min_p=0.0, repetition_penalty
            // 1.05. The card + OpenBMB issue #374 warn llama.cpp's default
            // min_p=0.05 causes repetition loops on this model — min_p=0
            // and rep 1.05 are REQUIRED parts of the official point, not
            // optional extras. No top_k on the card; 40 = llama.cpp
            // default. The prior focused sampler (0.6/0.85/40, no
            // min_p/rep overrides) is what the 2026-09 eval's 81% tool
            // accuracy was measured at.
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(40),
            min_p: Some(0.0),
            repeat_penalty: Some(1.05),
            // Official model-author repo — the previous third-party mirror
            // (Abiray) served a byte-different repack and personal repos
            // vanish; openbmb is the durable, authoritative source.
            hf_repo: "openbmb/MiniCPM5-2B-GGUF",
            hf_file: "MiniCPM5-2B-Q4_K_M.gguf",
            size_bytes: 1_561_320_448,
            // 32K default (2026-11 v1.4.0 4-point sweep): pass rate plateaus at
            // 32K (50% @32K == 50% @128K, 0 FalseSuccess across 40 runs) while
            // 128K doubles RSS from 2.29 GiB → 4.41 GiB due to dense 42L KV
            // (43,008 B/token f16). Users on 16GB+ hosts can still raise up to
            // max_ctx = 128K in UI/env.
            default_ctx: 32_768,
            max_ctx: 131072,
            kv_bytes_per_token: Some(43_008),
            kv_const_bytes: Some(0),
            // Default-flipped out 2026-10-10 in favor of LFM (user's
            // production testing); the harness-eval pick on record.
            notes: "2026-09 评测首选 — 工具命中 81%、全窗口最稳、Apache-2.0 可分发",
            recommended: false,
            default_thinking: true,
            thinking_is_integral: false,
            min_ram_mb: 3_072,
            mmproj: None,
            role: None,
        },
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
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "lfm25-2.6b".to_string(),
                version: "1.0".to_string(),
                file_name: "lfm25-2.6b-qad_q4_0.gguf".to_string(),
                sha256: "a247afd6414918eac8e520a9e6137dc271235461ecbe1180462221d5b8d40b03"
                    .to_string(),
                quant: "qad_q4_0".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "LFM2.5-2.6B",
            // Official card (2026-10 official-first policy):
            // generation_config temperature=0.1, top_k=50,
            // repetition_penalty=1.1 (top_p unset → 1.0 = off). The
            // superseded measured-best 0.6/0.85/20 scored 58% vs official
            // 55% on the 154-case A/B — inside the ~7pp noise floor.
            temperature: Some(0.1),
            top_p: Some(1.0),
            top_k: Some(50),
            min_p: None,
            repeat_penalty: Some(1.1),
            hf_repo: "LiquidAI/LFM2.5-2.6B-GGUF",
            hf_file: "LFM2.5-2.6B-QAD-Q4_0.gguf",
            size_bytes: 1_500_000_000,
            default_ctx: 131072,
            max_ctx: 131072,
            // Hybrid: 10 full-attn L × 8kv × 64hd × 2 × 2B (head_dim not in
            // the config; 64 is the LFM2 family value) → 20,480 B/token;
            // 20 conv layers hold fixed recurrence state (~1 MB, ignored).
            kv_bytes_per_token: Some(20_480),
            kv_const_bytes: Some(0),
            notes: "默认模型(2026-10 实测首选) — 原生 128K 上下文(hybrid KV 很省),thinking 常开;2026-09 评测 67% 工具命中",
            recommended: false,
            default_thinking: true,
            thinking_is_integral: true,
            min_ram_mb: 3_072,
            mmproj: None,
            role: None,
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
            notes:
                "端侧最强 agent 之一(2026-09 评测 70 分@16K)— 8K 下会大幅退化;自带视觉(mmproj 随模型下载)",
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
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "gemma4-e2b".to_string(),
                version: "1.0".to_string(),
                file_name: "gemma-4-E2B_q4_0-it.qat.gguf".to_string(),
                sha256: "fa401b55b07ee70a54c6dae3903c783a6e65064312529ea57175cb5f8dec6634"
                    .to_string(),
                quant: "qat_q4_0".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "Gemma4-E2B",
            // Official Gemma 4 model card (uniform across the family).
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(64),
            min_p: None,
            repeat_penalty: None,
            hf_repo: "google/gemma-4-E2B-it-qat-q4_0-gguf",
            hf_file: "gemma-4-E2B_q4_0-it.gguf",
            size_bytes: 3_100_000_000,
            // 128K default (2026-10-10): 5:1 sliding-window arch — 28
            // local layers pin at window 512 (28L × 512 × 1kv × 256hd × 2
            // × 2B ≈ 14 MB const), 7 global L × 1kv × 512 global_hd × 2 ×
            // 2B = 14,336 B/token → only ~1.9 GB KV at 128K. Cheapest big
            // window in the registry.
            default_ctx: 131072,
            max_ctx: 131072,
            kv_bytes_per_token: Some(14_336),
            kv_const_bytes: Some(14_680_064),
            notes: "Google 官方 QAT 量化 — 自带视觉(mmproj 随模型下载)",
            recommended: false,
            default_thinking: true,
            thinking_is_integral: false,
            // 4608 (model alone) + ~987 MB projector.
            min_ram_mb: 5_632,
            mmproj: Some(MmprojSource {
                file_name: "gemma-4-E2B-it-mmproj.gguf".to_string(),
                sha256: "021059cce659fe7f9170d5599761d7bbaf644b798dab9503aca30dc43e6beb14"
                    .to_string(),
                hf_repo: "google/gemma-4-E2B-it-qat-q4_0-gguf".to_string(),
                hf_file: "gemma-4-E2B-it-mmproj.gguf".to_string(),
                size_bytes: 986_833_664,
            }),
            role: None,
        },
        BuiltinModelDef {
            manifest: ModelManifest {
                id: "ling30-tiny".to_string(),
                version: "1.0".to_string(),
                file_name: "ling-3.0-tiny-q4_k_m.gguf".to_string(),
                sha256: "9842cce7c1a07ad4adefd2b79a1035710ff196576d89128eade29351b79c8e68"
                    .to_string(),
                quant: "q4_k_m".to_string(),
            format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
            display_name: "Ling-3.0-tiny",
            // Official inclusionAI card (thinking enabled by default).
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(20),
            min_p: None,
            repeat_penalty: None,
            hf_repo: "inclusionAI/Ling-3.0-tiny-GGUF",
            hf_file: "Ling-3.0-tiny-Q4_K_M.gguf",
            size_bytes: 4_823_894_880,
            // 128K default (2026-10-10 product decision, overriding the
            // 2026-09 eval: scores cliff past 8K, 62→48 @16K — long
            // sessions WILL degrade; the user accepted this after the
            // other models went 128K). Arch: bailing_hybrid, 3:1 KDA/MLA
            // blocks (config 24L → ~18 linear + 6 MLA), MoE 7.9B/1.3B
            // active. KV guard cost = WORST-CASE uncompressed MLA (6L ×
            // 16kv × 128hd × 2 × 2B = 49,152 B/token → 6.4 GB @128K);
            // llama.cpp may store the compressed latent (≈0.9 GB) — the
            // guard then over-derates small hosts, which is the safe
            // direction. KDA recurrence state ~1 MB/layer → 16 MiB const.
            // Official ceiling: 128K native, 256K via YaRN (needs
            // --rope-scaling, which we don't pass → max_ctx stays native).
            default_ctx: 131072,
            max_ctx: 131072,
            kv_bytes_per_token: Some(49_152),
            kv_const_bytes: Some(16_777_216),
            notes: "高速 MoE(1.3B 激活) — 默认 128K;注意 2026-09 评测 16K+ 有质量滑坡,长会话需观察;需 llama.cpp ≥ b10545",
            recommended: false,
            default_thinking: true,
            thinking_is_integral: true,
            min_ram_mb: 6_144,
            mmproj: None,
            role: None,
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
        let minicpm = by_id("minicpm5-2b");
        assert_eq!(
            (minicpm.temperature, minicpm.top_p, minicpm.top_k),
            (Some(1.0), Some(0.95), Some(40))
        );
        // The anti-repetition pair is a REQUIRED part of MiniCPM5's
        // official point (OpenBMB issue #374) — lock it separately so a
        // refactor can't drop the fields silently.
        assert_eq!(
            (minicpm.min_p, minicpm.repeat_penalty),
            (Some(0.0), Some(1.05))
        );
        let lfm = by_id("lfm25-2.6b");
        assert_eq!(
            (lfm.temperature, lfm.top_p, lfm.top_k),
            (Some(0.1), Some(1.0), Some(50))
        );
        assert_eq!(lfm.repeat_penalty, Some(1.1));
        assert_eq!(lfm.min_p, None);
        let qwen = by_id("qwen3.5-4b");
        assert_eq!(
            (qwen.temperature, qwen.top_p, qwen.top_k),
            (Some(0.7), Some(0.8), Some(20))
        );
        let gemma = by_id("gemma4-e2b");
        assert_eq!(
            (gemma.temperature, gemma.top_p, gemma.top_k),
            (Some(1.0), Some(0.95), Some(64))
        );
        let ling = by_id("ling30-tiny");
        assert_eq!(
            (ling.temperature, ling.top_p, ling.top_k),
            (Some(1.0), Some(0.95), Some(20))
        );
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
        let gemma = by_id("gemma4-e2b").mmproj.as_ref().expect("gemma mmproj");
        assert_eq!(gemma.file_name, "gemma-4-E2B-it-mmproj.gguf");
        assert_eq!(gemma.hf_file, "gemma-4-E2B-it-mmproj.gguf");
        assert_eq!(gemma.hf_repo, "google/gemma-4-E2B-it-qat-q4_0-gguf");
        assert_eq!(gemma.size_bytes, 986_833_664);
        assert_eq!(
            gemma.sha256,
            "021059cce659fe7f9170d5599761d7bbaf644b798dab9503aca30dc43e6beb14"
        );
        let qwen = by_id("qwen3.5-4b").mmproj.as_ref().expect("qwen mmproj");
        assert_eq!(qwen.file_name, "qwen3.5-4b-mmproj-f16.gguf");
        assert_eq!(qwen.hf_file, "mmproj-F16.gguf");
        assert_eq!(qwen.hf_repo, "unsloth/Qwen3.5-4B-GGUF");
        assert_eq!(qwen.size_bytes, 672_423_616);
        assert_eq!(
            qwen.sha256,
            "cd88edcf8d031894960bb0c9c5b9b7e1fea6abee02b9f7ce925a00d12891f864"
        );
        // The vision companion: main + projector pins (openbmb official,
        // recaptured 2026-10-30 via the HF API tree after the 2026-10-26
        // upstream re-upload).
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
        // Text-only entries stay text-only.
        for id in ["minicpm5-2b", "lfm25-2.6b", "ling30-tiny"] {
            assert!(by_id(id).mmproj.is_none(), "{id} must stay text-only");
        }
        // Role discipline: exactly one vlm, everything else is a main model.
        assert_eq!(
            BUILTIN_MODELS
                .iter()
                .filter(|d| d.role == Some("vlm"))
                .count(),
            1
        );
        // Vision entries' RAM floor must include the projector — a floor that
        // ignores ~1 GB of resident weights green-lights OOM installs.
        assert!(by_id("gemma4-e2b").min_ram_mb >= 4_608 + 900);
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
