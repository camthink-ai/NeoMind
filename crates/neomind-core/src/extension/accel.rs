//! Extension hardware variant detection + fallback chain.
//!
//! Single source of truth for selecting the right extension build variant
//! (cpu / cuda / jetson / rknn / rknn3 / custom) on the **download side**
//! (marketplace metadata `builds` keys). The `.nep` internal structure is
//! variant-agnostic — variant discrimination lives only in marketplace
//! `builds` keys and release filenames.

use std::path::Path;

/// Hardware variant of the current device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Variant {
    Cpu,
    Cuda,
    Jetson,
    /// Rockchip RKNPU2 (e.g. RK3588, RK3576, RK3568, RK3566).
    Rknn,
    /// Rockchip RKNPU3 (e.g. RK3572, PCIe RK1828).
    Rknn3,
    /// Arbitrary validated slug from `NEOMIND_EXTENSION_VARIANT`
    /// (e.g. `ascend`, `hailo`, `openvino`, `vulkan`).
    Custom(String),
}

impl Variant {
    /// Suffix appended to a hyphen-format platform key (matches metadata `builds` keys).
    /// `Cpu` has no suffix (the base platform key itself).
    pub fn suffix_hyphen(&self) -> Option<&str> {
        match self {
            Variant::Cpu => None,
            Variant::Cuda => Some("cuda"),
            Variant::Jetson => Some("jetson"),
            Variant::Rknn => Some("rknn"),
            Variant::Rknn3 => Some("rknn3"),
            Variant::Custom(s) => Some(s.as_str()),
        }
    }
}

/// Fallback candidate keys, most specific → most general (no `wasm`; caller appends it).
/// Examples:
///   ("linux-aarch64", &Jetson) → ["linux-aarch64-jetson", "linux-aarch64"]
///   ("linux-aarch64", &Rknn3)  → ["linux-aarch64-rknn3", "linux-aarch64"]
///   ("linux-aarch64", &Cpu)    → ["linux-aarch64"]
///
/// Note: `Rknn3` intentionally falls back directly to the CPU base key (not
/// `rknn`) because RKNPU3 and RKNPU2 runtimes are ABI-incompatible.
pub fn fallback_keys(base_hyphen: &str, variant: &Variant) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(suffix) = variant.suffix_hyphen() {
        keys.push(format!("{}-{}", base_hyphen, suffix));
    }
    keys.push(base_hyphen.to_string());
    keys
}

/// Validate a lowercased, hyphen-normalized custom variant slug (1..=32 ASCII chars, safe in URLs/keys).
fn is_valid_custom_variant(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Parse the `NEOMIND_EXTENSION_VARIANT` override value (case-insensitive, `_` normalized to `-`). Returns:
/// - `Some(Variant)` for `cpu`/`cuda`/`jetson`/`rknn`/`rknn3` or any valid custom slug
/// - `None` for `auto` / empty / missing / invalid (caller logs invalid)
fn parse_override(raw: Option<&str>) -> Option<Variant> {
    let normalized = raw.map(|s| s.trim().to_ascii_lowercase().replace('_', "-"))?;
    match normalized.as_str() {
        "" | "auto" => None,
        "cpu" => Some(Variant::Cpu),
        "cuda" => Some(Variant::Cuda),
        "jetson" => Some(Variant::Jetson),
        "rknn" => Some(Variant::Rknn),
        "rknn3" => Some(Variant::Rknn3),
        other if is_valid_custom_variant(other) => Some(Variant::Custom(other.to_string())),
        _ => None,
    }
}

/// Pure, testable classifier. Inputs are passed in so tests don't touch
/// env vars or the filesystem. Detection precedence:
///   1. valid override env (`cpu`/`cuda`/`jetson`/`rknn`/`rknn3`/valid custom slug)
///   2. non-linux → Cpu (auto-detection only meaningful on linux)
///   3. aarch64-linux + jetson marker → Jetson
///   4. rknn3 detected + (aarch64 or no NVIDIA GPU) → Rknn3
///   5. aarch64-linux + rknn2 detected → Rknn
///   6. nvidia-smi available (any linux arch) → Cuda
///   7. else → Cpu
pub fn classify_variant(
    os: &str,
    arch: &str,
    jetson_marker_exists: bool,
    rknn3_detected: bool,
    rknn_detected: bool,
    nvidia_smi_ok: bool,
    override_env: Option<&str>,
) -> Variant {
    // Log + ignore invalid override values (treat as auto).
    if let Some(raw) = override_env {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !matches!(lower.as_str(), "" | "auto") && parse_override(Some(trimmed)).is_none() {
            tracing::warn!(
                "Invalid NEOMIND_EXTENSION_VARIANT={:?}, ignoring (expected cpu|cuda|jetson|rknn|rknn3|<slug>|auto)",
                trimmed
            );
        }
    }
    if let Some(v) = parse_override(override_env) {
        return v;
    }
    if os != "linux" {
        return Variant::Cpu;
    }
    if arch == "aarch64" && jetson_marker_exists {
        return Variant::Jetson;
    }
    if rknn3_detected && (arch == "aarch64" || !nvidia_smi_ok) {
        return Variant::Rknn3;
    }
    if arch == "aarch64" && rknn_detected {
        return Variant::Rknn;
    }
    if nvidia_smi_ok {
        return Variant::Cuda;
    }
    Variant::Cpu
}

/// Path checked for Jetson detection. Overridable for tests via env.
fn jetson_marker_path() -> String {
    std::env::var("NEOMIND_JETSON_MARKER_PATH")
        .unwrap_or_else(|_| "/etc/nv_tegra_release".to_string())
}

/// Best-effort Rockchip RKNPU2 probe (RK3588/RK3576/RK3568/RK3566).
/// Requires a kernel device node or platform driver entry — intentionally does
/// NOT check bare user-space `librknnrt.so` files so containers/build hosts
/// without NPU hardware are never misclassified as `Variant::Rknn`.
fn detect_rknn2_hardware() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    Path::new("/dev/rknpu").exists() || Path::new("/sys/bus/platform/drivers/rknpu").exists()
}

/// Detect the current device's hardware variant. OnceLock-cached at process
/// scope (and uses `NvidiaGpuProbe::probe()`'s 5s watchdog, short-circuiting
/// earlier signals so Jetson/ARM64-RKNN/non-Linux never fork `nvidia-smi`).
/// Best-effort: any detection failure degrades silently to Cpu and never blocks
/// install/download.
pub fn detect_variant() -> Variant {
    static CACHE: std::sync::OnceLock<Variant> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let override_env = std::env::var("NEOMIND_EXTENSION_VARIANT").ok();
            if let Some(raw) = override_env.as_deref() {
                let trimmed = raw.trim();
                let lower = trimmed.to_ascii_lowercase();
                if !matches!(lower.as_str(), "" | "auto") && parse_override(Some(trimmed)).is_none()
                {
                    tracing::warn!(
                        "Invalid NEOMIND_EXTENSION_VARIANT={:?}, ignoring (expected cpu|cuda|jetson|rknn|rknn3|<slug>|auto)",
                        trimmed
                    );
                }
            }
            if let Some(v) = parse_override(override_env.as_deref()) {
                return v;
            }
            let os = std::env::consts::OS;
            let arch = std::env::consts::ARCH;
            if os != "linux" {
                return Variant::Cpu;
            }
            if arch == "aarch64" && Path::new(&jetson_marker_path()).exists() {
                return Variant::Jetson;
            }
            let rknn3_detected = crate::builtin_llm::runtime::detect_rknn3_hardware();
            if arch == "aarch64" && rknn3_detected {
                return Variant::Rknn3;
            }
            let rknn_detected = arch == "aarch64" && detect_rknn2_hardware();
            if rknn_detected {
                return Variant::Rknn;
            }
            let nvidia_smi_ok = crate::builtin_llm::runtime::NvidiaGpuProbe::probe().is_some();
            classify_variant(
                os,
                arch,
                false,
                rknn3_detected,
                false,
                nvidia_smi_ok,
                None,
            )
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_hyphen_values() {
        assert_eq!(Variant::Cpu.suffix_hyphen(), None);
        assert_eq!(Variant::Cuda.suffix_hyphen(), Some("cuda"));
        assert_eq!(Variant::Jetson.suffix_hyphen(), Some("jetson"));
        assert_eq!(Variant::Rknn.suffix_hyphen(), Some("rknn"));
        assert_eq!(Variant::Rknn3.suffix_hyphen(), Some("rknn3"));
        assert_eq!(
            Variant::Custom("ascend".to_string()).suffix_hyphen(),
            Some("ascend")
        );
    }

    #[test]
    fn fallback_keys_jetson() {
        let keys = fallback_keys("linux-aarch64", &Variant::Jetson);
        assert_eq!(keys, vec!["linux-aarch64-jetson", "linux-aarch64"]);
    }

    #[test]
    fn fallback_keys_cuda() {
        let keys = fallback_keys("linux-x86_64", &Variant::Cuda);
        assert_eq!(keys, vec!["linux-x86_64-cuda", "linux-x86_64"]);
    }

    #[test]
    fn fallback_keys_rknn_and_rknn3() {
        assert_eq!(
            fallback_keys("linux-aarch64", &Variant::Rknn),
            vec!["linux-aarch64-rknn", "linux-aarch64"]
        );
        // RKNPU3 must fall back directly to CPU, never to ABI-incompatible RKNPU2.
        assert_eq!(
            fallback_keys("linux-aarch64", &Variant::Rknn3),
            vec!["linux-aarch64-rknn3", "linux-aarch64"]
        );
    }

    #[test]
    fn fallback_keys_custom() {
        assert_eq!(
            fallback_keys("linux-aarch64", &Variant::Custom("ascend".to_string())),
            vec!["linux-aarch64-ascend", "linux-aarch64"]
        );
    }

    #[test]
    fn fallback_keys_cpu_has_no_variant_suffix() {
        let keys = fallback_keys("linux-aarch64", &Variant::Cpu);
        assert_eq!(keys, vec!["linux-aarch64"]);
    }

    #[test]
    fn fallback_keys_cpu_darwin() {
        let keys = fallback_keys("darwin-aarch64", &Variant::Cpu);
        assert_eq!(keys, vec!["darwin-aarch64"]);
    }

    fn classify(
        os: &str,
        arch: &str,
        jetson_marker: bool,
        rknn3: bool,
        rknn: bool,
        nvidia_smi: bool,
        ov: Option<&str>,
    ) -> Variant {
        super::classify_variant(os, arch, jetson_marker, rknn3, rknn, nvidia_smi, ov)
    }

    #[test]
    fn override_takes_precedence() {
        // env override beats every physical signal
        assert_eq!(
            classify("linux", "aarch64", true, true, true, true, Some("cpu")),
            Variant::Cpu
        );
        assert_eq!(
            classify(
                "linux",
                "x86_64",
                false,
                false,
                false,
                false,
                Some("jetson")
            ),
            Variant::Jetson
        );
        assert_eq!(
            classify(
                "macos",
                "aarch64",
                false,
                false,
                false,
                false,
                Some("RKNN3")
            ),
            Variant::Rknn3
        );
        assert_eq!(
            classify(
                "linux",
                "aarch64",
                false,
                false,
                false,
                false,
                Some("Ascend")
            ),
            Variant::Custom("ascend".to_string())
        );
        assert_eq!(
            classify(
                "linux",
                "aarch64",
                false,
                false,
                false,
                false,
                Some("hailo_8")
            ),
            Variant::Custom("hailo-8".to_string())
        );
        assert_eq!(
            classify(
                "linux",
                "aarch64",
                false,
                false,
                false,
                false,
                Some("Ascend_310B")
            ),
            Variant::Custom("ascend-310b".to_string())
        );
    }

    #[test]
    fn override_invalid_falls_back_to_auto() {
        for bad in [
            "../evil",
            "bad/path",
            "has space",
            "-lead",
            "_lead",
            "trail-",
            "trail_",
            "a--b",
            "a__b",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", // 33 chars
        ] {
            assert_eq!(
                classify("linux", "aarch64", true, false, false, false, Some(bad)),
                Variant::Jetson,
                "invalid override {bad:?} should fall back to auto"
            );
        }
    }

    #[test]
    fn jetson_marker_on_aarch64_linux_detected() {
        assert_eq!(
            classify("linux", "aarch64", true, false, false, false, None),
            Variant::Jetson
        );
    }

    #[test]
    fn jetson_checked_before_cuda_and_rknn() {
        assert_eq!(
            classify("linux", "aarch64", true, true, true, true, None),
            Variant::Jetson
        );
    }

    #[test]
    fn rknn3_priority_on_aarch64_and_x86_pcie() {
        // On aarch64, RKNPU3 wins over RKNPU2 when both signals exist.
        assert_eq!(
            classify("linux", "aarch64", false, true, true, false, None),
            Variant::Rknn3
        );
        // On x86_64 PCIe RK1828 host without NVIDIA GPU, selects Rknn3.
        assert_eq!(
            classify("linux", "x86_64", false, true, false, false, None),
            Variant::Rknn3
        );
        // On x86_64 with NVIDIA GPU, CUDA takes precedence over PCIe RK1828.
        assert_eq!(
            classify("linux", "x86_64", false, true, false, true, None),
            Variant::Cuda
        );
    }

    #[test]
    fn rknn2_detected_on_aarch64_linux_only() {
        assert_eq!(
            classify("linux", "aarch64", false, false, true, false, None),
            Variant::Rknn
        );
        assert_eq!(
            classify("linux", "x86_64", false, false, true, false, None),
            Variant::Cpu
        );
    }

    #[test]
    fn cuda_via_nvidia_smi_on_x86_64() {
        assert_eq!(
            classify("linux", "x86_64", false, false, false, true, None),
            Variant::Cuda
        );
    }

    #[test]
    fn plain_cpu_linux() {
        assert_eq!(
            classify("linux", "x86_64", false, false, false, false, None),
            Variant::Cpu
        );
    }

    #[test]
    fn non_linux_always_cpu_even_with_gpu_or_npu_signals() {
        // macOS/Windows have no auto-detected gpu/npu variants
        assert_eq!(
            classify("macos", "aarch64", false, true, true, true, None),
            Variant::Cpu
        );
        assert_eq!(
            classify("windows", "x86_64", false, true, true, true, None),
            Variant::Cpu
        );
    }
}
