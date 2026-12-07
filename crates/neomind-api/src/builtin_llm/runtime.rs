//! On-demand llama-server runtime resolution and installation.
//!
//! Resolution is "newest valid wins" (see `runtime_manager::pick_runtime`):
//! among the bundled binary and the pin-floored cache dirs under
//! `data/llama-server/`, the highest llama.cpp tag wins — with the compiled
//! `LLAMA_CPP_VERSION` as the floor and an offline fallback to the bundled
//! binary. The standalone upgrade (`runtime_manager::upgrade_runtime`)
//! installs channel-recommended tags through the same `install_runtime`
//! path used by boot.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use neomind_core::builtin_llm::find::find_runtime_server_for_variant;
use neomind_core::builtin_llm::manifest::MODEL_FORMAT_RKNN3;
use neomind_core::builtin_llm::runtime::{
    llama_asset_is_zip, llama_asset_name, llama_cudart_marker, llama_cudart_url_tagged,
    llama_server_bin_name, llama_server_cache_dir_for_tag, runtime_bin_name_for_variant,
    try_llama_server_url_for_tag, RuntimeVariant,
};

use super::runtime_manager::{self, Decision};

/// Single-flight gate so concurrent ensure_llama_server calls don't download
/// the runtime twice (shared with the standalone upgrade flow).
static RUNTIME_DL: OnceLock<Arc<tokio::sync::Mutex<()>>> = OnceLock::new();
static RUNTIME_DL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn runtime_lock() -> Arc<tokio::sync::Mutex<()>> {
    RUNTIME_DL
        .get_or_init(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Resolve a runnable `neomind-llama-server` (newest-valid-wins matrix —
/// see the module doc and `runtime_manager::pick_runtime`):
///
/// 1. newest pin-floored cache dir for the effective variant (ties vs the
///    bundled binary go to the cache; an unknown bundled tag yields);
/// 2. bundled binary when its tag is >= the pin (e.g. right after a
///    platform upgrade);
/// 3. bundled older than the pin → try the pin download first, fall back to
///    the bundled binary when offline (identical to the old behavior);
/// 4. no bundled binary → download the pin runtime (bare `neomind serve`).
///
/// A cache pick is exec-verified once per process; a failure ejects that
/// cache dir and resolution retries with the next candidate. Variant
/// selection: env > persisted setting > auto-detect (Jetson via
/// `/etc/nv_tegra_release`, Linux x64 + qualifying NVIDIA GPU → our
/// self-hosted CUDA build). A CUDA/Vulkan download or exec failure degrades
/// the PROCESS to the CPU build — never persisted, so the user's variant
/// choice survives a transient driver failure.
pub async fn ensure_llama_server(data_dir: &Path) -> Result<PathBuf, String> {
    let variant = runtime_manager::effective_variant();
    ensure_runtime_for_variant(data_dir, variant).await
}

/// Resolve the runtime server binary appropriate for `model_format`:
/// `"rknn3"` resolves `neomind-rkllm-server`, while `"gguf"` (and companion
/// models) resolve a `llama-server` build (falling back to CPU when the host
/// auto-detected `Rknn3`).
pub async fn ensure_runtime_for_format(
    data_dir: &Path,
    model_format: &str,
) -> Result<PathBuf, String> {
    if model_format == MODEL_FORMAT_RKNN3 {
        return ensure_runtime_for_variant(data_dir, RuntimeVariant::Rknn3).await;
    }
    let variant = runtime_manager::effective_variant();
    let gguf_variant = if variant == RuntimeVariant::Rknn3 {
        RuntimeVariant::Cpu
    } else {
        variant
    };
    ensure_runtime_for_variant(data_dir, gguf_variant).await
}

pub async fn ensure_runtime_for_variant(
    data_dir: &Path,
    variant: RuntimeVariant,
) -> Result<PathBuf, String> {
    let mut allow_eject = true;
    loop {
        // Bundled candidate. On Jetson hosts a PATH/bundled binary may be
        // the OFFICIAL ubuntu-arm64 build, which requires gcc-13 libstdc++
        // (GLIBCXX_3.4.32) — JetPack 6 ships gcc-11, so it fails to exec.
        // Don't trust it; exec-check and drop to the cache/download path.
        let bundled = match find_runtime_server_for_variant(variant) {
            Ok(b) => {
                if matches!(variant, RuntimeVariant::Jetson | RuntimeVariant::Rknn3)
                    && exec_check(&b).await.is_err()
                {
                    tracing::warn!(
                        bin = %b.display(),
                        variant = ?variant,
                        "builtin llm: found bundled server on PATH but it fails exec_check — using cached/downloaded runtime instead"
                    );
                    None
                } else {
                    let tag = runtime_manager::bundled_tag(&b).await;
                    Some((b, tag))
                }
            }
            Err(_) => None,
        };

        let best = runtime_manager::entries_for_variant(data_dir, variant)
            .into_iter()
            .next();

        // Reduce the matrix to either "use this binary" or "download the
        // pin runtime" — verification/ejection of cache picks happens below.
        enum Picked {
            Bin { path: PathBuf, from_cache: bool },
            DownloadPin,
        }
        let compiled_pin = neomind_core::builtin_llm::runtime::llama_pin_for(
            std::env::consts::OS,
            std::env::consts::ARCH,
            variant,
        );
        let picked = match runtime_manager::pick_runtime(best, bundled, compiled_pin) {
            Decision::Cache { path: dir, .. } => {
                match find_runtime_binary_for_variant(&dir, variant) {
                    Some(b) => Picked::Bin {
                        path: b,
                        from_cache: true,
                    },
                    None if allow_eject => {
                        // Incomplete cache (binary missing) — eject and retry
                        // with the next candidate / the pin download.
                        allow_eject = false;
                        tracing::warn!(
                            dir = %dir.display(),
                            "builtin llm: cache dir has no runtime binary — ejecting"
                        );
                        let _ = std::fs::remove_dir_all(&dir);
                        runtime_manager::invalidate_resolution_caches();
                        continue;
                    }
                    None => {
                        return Err(format!(
                            "cache dir {} is incomplete and no fallback remains",
                            dir.display()
                        ))
                    }
                }
            }
            Decision::Bundled(path) => Picked::Bin {
                path,
                from_cache: false,
            },
            Decision::TryPinThenBundled(path) => {
                match ensure_runtime_variant(data_dir, variant).await {
                    Ok(bin) => Picked::Bin {
                        path: bin,
                        from_cache: false,
                    },
                    // Offline (or the pin asset is gone): the older bundled
                    // binary still beats failing the boot — zero regression
                    // vs. the old bundled-first behavior.
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "builtin llm: pin runtime unavailable — falling back to the older \
                             bundled binary"
                        );
                        Picked::Bin {
                            path,
                            from_cache: false,
                        }
                    }
                }
            }
            Decision::TryPin => Picked::DownloadPin,
        };

        if let Picked::Bin { path, from_cache } = picked {
            // Cache picks are exec-verified once per process (bundled ones
            // were either Jetson-gated above or ship with the platform).
            if !from_cache || runtime_manager::is_verified(&path) {
                return Ok(path);
            }
            match exec_check(&path).await {
                Ok(()) => {
                    runtime_manager::mark_verified(&path);
                    return Ok(path);
                }
                Err(e) if allow_eject => {
                    allow_eject = false;
                    tracing::warn!(
                        bin = %path.display(),
                        error = %e,
                        "builtin llm: cached runtime failed its exec check — ejecting \
                         the cache dir and retrying with the next candidate"
                    );
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                    let _ = std::fs::remove_file(&path);
                    runtime_manager::invalidate_resolution_caches();
                    continue;
                }
                Err(e) => return Err(format!("cached runtime failed its exec check: {e}")),
            }
        }

        // Picked::DownloadPin — bare `neomind serve` path.
        return match ensure_runtime_variant(data_dir, variant).await {
            Ok(bin) => Ok(bin),
            // CUDA/Vulkan are opt-in, but a dead backend helps nobody —
            // degrade this PROCESS to the CPU build instead of failing
            // the boot. Not persisted (the env/setting overrides stay
            // untouched), so a restart retries the accelerated path.
            Err(err) if matches!(variant, RuntimeVariant::Cuda | RuntimeVariant::Vulkan) => {
                tracing::warn!(
                    error = %err,
                    "builtin llm: {} runtime unusable — falling back to the CPU build for \
                     this process; unset the variant override or fix the driver/loader to \
                     retry",
                    if llama_asset_name(std::env::consts::OS, std::env::consts::ARCH, variant)
                        .is_some()
                    {
                        "download or exec failed"
                    } else {
                        "no prebuilt for this platform"
                    }
                );
                runtime_manager::degrade_to_cpu_for_process();
                ensure_runtime_variant(data_dir, RuntimeVariant::Cpu).await
            }
            Err(err) => Err(err),
        };
    }
}

/// Download (or reuse from cache) the runtime for ONE variant at the
/// EFFECTIVE pin — the boot path. The pin is channel-driven
/// (`runtime_manager::effective_pin`: per-variant entry → per-platform
/// override → recommended) so a broken llama.cpp build is remedied by a
/// channel edit; the compiled per-variant constant is only the offline
/// fallback. The standalone upgrade calls [`install_runtime`] directly with
/// channel-sourced tags/SHAs.
async fn ensure_runtime_variant(
    data_dir: &Path,
    variant: RuntimeVariant,
) -> Result<PathBuf, String> {
    let pin = runtime_manager::effective_pin(variant).await;
    if pin.source == "channel" {
        tracing::info!(
            tag = %pin.tag,
            "builtin llm: boot pin from runtime channel"
        );
    }
    let url_override = if pin.url.is_empty() {
        None
    } else {
        Some(pin.url.as_str())
    };
    install_runtime(
        data_dir,
        variant,
        &pin.tag,
        pin.sha256.as_deref(),
        url_override,
        None,
    )
    .await
}

/// Install (or reuse) the runtime for ONE variant at an arbitrary tag.
///
/// `expected_sha` hard-pins executable downloads (our self-hosted assets);
/// `url_override` bypasses the tag-derived URL (channel mirrors / tests);
/// `on_progress` receives streamed byte counts for progress events.
pub(crate) async fn install_runtime(
    data_dir: &Path,
    variant: RuntimeVariant,
    tag: &str,
    expected_sha: Option<&str>,
    url_override: Option<&str>,
    on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + Send)>,
) -> Result<PathBuf, String> {
    let cache_dir = llama_server_cache_dir_for_tag(data_dir, tag, variant);
    // A CUDA cache is only complete with its cudart DLLs — a partial one
    // (crashed between the two downloads) must not short-circuit. (Our
    // linux-x64 CUDA tarball bundles the libs, but the marker is written
    // after the exec check all the same.) Vulkan needs no extra bundle.
    let cache_complete = |dir: &Path| {
        find_runtime_binary_for_variant(dir, variant).is_some()
            && (matches!(
                variant,
                RuntimeVariant::Cpu
                    | RuntimeVariant::Vulkan
                    | RuntimeVariant::Jetson
                    | RuntimeVariant::Rknn3
            ) || dir.join(llama_cudart_marker()).exists())
    };
    if cache_complete(&cache_dir) {
        return Ok(find_runtime_binary_for_variant(&cache_dir, variant).expect("checked above"));
    }

    let lock = runtime_lock();
    let _guard = lock.lock().await;
    // Re-check under the lock (another task may have just downloaded it).
    if cache_complete(&cache_dir) {
        return Ok(find_runtime_binary_for_variant(&cache_dir, variant).expect("checked above"));
    }

    let asset = llama_asset_name(std::env::consts::OS, std::env::consts::ARCH, variant)
        .ok_or_else(|| {
            if variant == RuntimeVariant::Cuda {
                format!(
                    "no official llama.cpp CUDA prebuilt for {}/{} — unset \
                         NEOMIND_BUILTIN_RUNTIME_VARIANT to use the CPU build, or build one \
                         via scripts/build-llama-server.sh",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )
            } else {
                format!(
                    "no official llama.cpp prebuilt for {}/{} — bundle neomind-llama-server \
                         or build via scripts/build-llama-server.sh",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )
            }
        })?;
    let url = match url_override {
        Some(u) => u.to_string(),
        None => {
            try_llama_server_url_for_tag(tag, std::env::consts::OS, std::env::consts::ARCH, variant)
                .unwrap_or_default()
        }
    };
    if url.is_empty() {
        return Err(format!(
            "no runtime URL for {}/{} at {tag}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    }
    tracing::info!(url = %url, variant = ?variant, tag = %tag, "builtin llm: downloading llama-server runtime");

    RUNTIME_DL_ACTIVE.store(true, Ordering::SeqCst);
    // Fresh cache for the primary archive; a cudart bundle (if any) then
    // extracts INTO it without wiping.
    let bin_name = runtime_bin_name_for_variant(variant);
    let result = download_runtime_for_bin(
        &url,
        &cache_dir,
        llama_asset_is_zip(asset),
        true,
        expected_sha,
        bin_name,
        on_progress,
    )
    .await;
    let result = match result {
        Ok(bin) => match llama_cudart_url_tagged(tag, asset) {
            // CUDA builds dlopen cudart/cublas DLLs — the bundle puts them
            // next to llama-server.exe so a driver-only host just works.
            Some(cudart_url) => {
                match download_runtime(&cudart_url, &cache_dir, true, false, None, None).await {
                    Ok(_) => {
                        // A CUDA build with no (or too old) NVIDIA driver
                        // fails to load cudart/cublas DLLs — detect that HERE
                        // with a fast `--version` exec so the caller can fall
                        // back to CPU, instead of dying at first spawn.
                        match exec_check(&bin).await {
                            Ok(()) => {
                                let _ =
                                    std::fs::write(cache_dir.join(llama_cudart_marker()), b"ok");
                                Ok(bin)
                            }
                            Err(e) => Err(format!("CUDA runtime exec check failed: {e}")),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            None => {
                // Our Jetson and RKNN3 builds deserve the same exec sanity gate as
                // CUDA — catch a broken download at install time, not spawn.
                if matches!(variant, RuntimeVariant::Jetson | RuntimeVariant::Rknn3) {
                    exec_check(&bin).await.map(|_| bin.clone()).map_err(|e| {
                        format!(
                            "{variant:?} runtime exec check failed (SHA matched but the binary \
                                 does not run — build/runtime mismatch): {e}"
                        )
                    })
                } else if variant == RuntimeVariant::Cuda {
                    // Our linux-x64 CUDA tarball bundles the CUDA runtime
                    // libs, so there is no cudart bundle to download — but
                    // `cache_complete` requires the marker for the Cuda
                    // variant, so exec-check (broken download / immediate
                    // loader failure) and stamp it. A driverless host can
                    // still pass --version (CUDA inits lazily); that failure
                    // surfaces at first spawn and degrades to CPU via the
                    // caller's fallback.
                    exec_check(&bin)
                        .await
                        .map(|_| {
                            let _ = std::fs::write(cache_dir.join(llama_cudart_marker()), b"ok");
                            bin.clone()
                        })
                        .map_err(|e| format!("CUDA runtime exec check failed: {e}"))
                } else {
                    Ok(bin)
                }
            }
        },
        Err(e) => Err(e),
    };
    RUNTIME_DL_ACTIVE.store(false, Ordering::SeqCst);
    result
}

/// Whether a runtime download is in flight (for diagnostics + mutual
/// exclusion with model downloads / restarts).
pub fn runtime_download_active() -> bool {
    RUNTIME_DL_ACTIVE.load(Ordering::SeqCst)
}

/// Maximum runtime archive size (download and extracted total): 2 GiB.
const MAX_RUNTIME_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const RUNTIME_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const RUNTIME_CHUNK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `wipe` clears the cache dir first — true for the primary archive, false
/// for the cudart bundle (it must land in the freshly populated dir).
/// Streams directly to a temp file on disk with per-chunk progress and timeout
/// (SHA-256 updated incrementally).
pub(crate) async fn download_runtime(
    url: &str,
    cache_dir: &Path,
    is_zip: bool,
    wipe: bool,
    expected_sha: Option<&str>,
    on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + Send)>,
) -> Result<PathBuf, String> {
    download_runtime_for_bin(
        url,
        cache_dir,
        is_zip,
        wipe,
        expected_sha,
        llama_server_bin_name(),
        on_progress,
    )
    .await
}

pub(crate) async fn download_runtime_for_bin(
    url: &str,
    cache_dir: &Path,
    is_zip: bool,
    wipe: bool,
    expected_sha: Option<&str>,
    bin_name: &str,
    on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + Send)>,
) -> Result<PathBuf, String> {
    use futures::StreamExt;
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;

    let mut on_progress = on_progress;
    let client = reqwest::Client::builder()
        .connect_timeout(RUNTIME_CONNECT_TIMEOUT)
        .build()
        .map_err(|e| format!("build runtime download client: {e}"))?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("download llama.cpp runtime: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "download llama.cpp runtime: HTTP {}",
            resp.status()
        ));
    }
    let total = resp.content_length();
    if let Some(len) = total {
        if len > MAX_RUNTIME_ARCHIVE_BYTES {
            return Err(format!(
                "download llama.cpp runtime: archive size {len} exceeds {} byte limit",
                MAX_RUNTIME_ARCHIVE_BYTES
            ));
        }
    }

    let tmp_dir = cache_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(cache_dir);
    std::fs::create_dir_all(tmp_dir).map_err(|e| format!("create runtime temp dir: {e}"))?;
    let tmp_path = tmp_dir.join(format!(
        ".llama-runtime-{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let _tmp_guard = TempFileGuard(tmp_path.clone());
    let mut tmp_file = tokio::io::BufWriter::new(
        tokio::fs::File::create(&tmp_path)
            .await
            .map_err(|e| format!("create runtime temp file: {e}"))?,
    );

    let mut stream = resp.bytes_stream();
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    loop {
        let next = tokio::time::timeout(RUNTIME_CHUNK_TIMEOUT, stream.next())
            .await
            .map_err(|_| "read llama.cpp runtime: timed out waiting for chunk (60s)".to_string())?;
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| format!("read llama.cpp runtime: {e}"))?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_RUNTIME_ARCHIVE_BYTES {
            return Err(format!(
                "download llama.cpp runtime: download exceeded {} byte limit",
                MAX_RUNTIME_ARCHIVE_BYTES
            ));
        }
        hasher.update(&chunk);
        tmp_file
            .write_all(&chunk)
            .await
            .map_err(|e| format!("write runtime temp file: {e}"))?;
        if let Some(cb) = on_progress.as_mut() {
            cb(downloaded, total);
        }
    }
    tmp_file
        .flush()
        .await
        .map_err(|e| format!("flush runtime temp file: {e}"))?;
    drop(tmp_file);

    if let Some(want) = expected_sha {
        let out = hasher.finalize();
        let got = out.iter().map(|b| format!("{b:02x}")).collect::<String>();
        if !got.eq_ignore_ascii_case(want) {
            return Err(format!(
                "runtime SHA-256 mismatch: expected {want}, got {got} — refusing to install a \
                 tampered/truncated executable"
            ));
        }
    }

    // Extract the WHOLE archive into the cache dir — the llama-server binary
    // is a thin wrapper that dlopens sibling libs (macOS libllama-server-impl
    // .dylib, Windows .dll), so a single-binary extract dies on exec.
    if wipe {
        let _ = std::fs::remove_dir_all(cache_dir);
    }
    std::fs::create_dir_all(cache_dir).map_err(|e| format!("create cache dir: {e}"))?;
    let archive_path = tmp_path.clone();
    let out_dir = cache_dir.to_path_buf();
    tokio::task::spawn_blocking(move || extract_archive_file(&archive_path, &out_dir, is_zip))
        .await
        .map_err(|e| format!("extract runtime task panicked: {e}"))?
        .map_err(|e| e.to_string())?;
    let bin = find_runtime_binary_by_name(cache_dir, bin_name)
        .ok_or_else(|| format!("{bin_name} not found after extract"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&bin, perms).map_err(|e| format!("chmod runtime: {e}"))?;
    }

    tracing::info!(dest = %bin.display(), "builtin llm: llama-server runtime ready");
    Ok(bin)
}

/// Fast exec sanity check — `<binary> --version` must exit 0 within 10s.
/// Catches missing/old NVIDIA drivers (cudart DLL load failure) at download
/// time instead of at first spawn.
pub(crate) async fn exec_check(bin: &Path) -> Result<(), String> {
    use tokio::time::{timeout, Duration};
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("--version")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "linux")]
    if bin
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.contains("rkllm"))
    {
        cmd.env("LD_LIBRARY_PATH", super::server::rknn3_ld_library_path());
    }
    let out = cmd.output();
    match timeout(Duration::from_secs(10), out).await {
        Ok(Ok(status)) if status.status.success() => Ok(()),
        Ok(Ok(status)) => Err(format!(
            "exit {}: {}",
            status.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&status.stderr)
                .chars()
                .take(200)
                .collect::<String>()
        )),
        Ok(Err(e)) => Err(format!("spawn: {e}")),
        Err(_) => Err("--version timed out after 10s".to_string()),
    }
}

/// Recursively locate the runtime server binary inside the cache dir.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn find_runtime_binary(dir: &Path) -> Option<PathBuf> {
    find_runtime_binary_by_name(dir, llama_server_bin_name())
}

pub(crate) fn find_runtime_binary_for_variant(
    dir: &Path,
    variant: RuntimeVariant,
) -> Option<PathBuf> {
    find_runtime_binary_by_name(dir, runtime_bin_name_for_variant(variant))
}

fn find_runtime_binary_by_name(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.file_name().map(|n| n == name).unwrap_or(false) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Copy from `reader` into `writer` while enforcing a cumulative byte budget.
fn copy_bounded<R: std::io::Read, W: std::io::Write>(
    reader: &mut R,
    writer: &mut W,
    total_extracted: &mut u64,
    limit: u64,
) -> anyhow::Result<()> {
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        *total_extracted = total_extracted.saturating_add(n as u64);
        if *total_extracted > limit {
            anyhow::bail!("archive extraction exceeded {} byte limit", limit);
        }
        writer.write_all(&buf[..n])?;
    }
    Ok(())
}

/// Clean a relative archive path and reject absolute paths or `..` traversal.
fn clean_relative_archive_path(path: &Path) -> anyhow::Result<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(p) => clean.push(p),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => {
                anyhow::bail!("unsafe archive entry path: {}", path.display());
            }
        }
    }
    Ok(clean)
}

/// Verify a tar symlink/hardlink target does not escape `canonical_out`,
/// rejecting both parent-dir escapes and nested symlinks chaining outside `canonical_out`.
fn validate_tar_link_target(
    canonical_out: &Path,
    dest_parent: &Path,
    target: &Path,
) -> anyhow::Result<()> {
    if target.is_absolute() {
        anyhow::bail!(
            "unsafe absolute link target in tar archive: {}",
            target.display()
        );
    }
    let mut resolved = dest_parent.to_path_buf();
    for comp in target.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(p) => {
                resolved.push(p);
                // If an existing component on disk is already a symlink, canonicalize it
                // and verify it stays strictly within `canonical_out` (prevents 2-step
                // symlink chain escapes where lexical resolution stays inside `canonical_out`).
                if let Ok(meta) = std::fs::symlink_metadata(&resolved) {
                    if meta.file_type().is_symlink() {
                        let real = resolved.canonicalize().map_err(|_| {
                            anyhow::anyhow!(
                                "unsafe symlink chain in tar archive: {}",
                                target.display()
                            )
                        })?;
                        if !real.starts_with(canonical_out) {
                            anyhow::bail!(
                                "unsafe symlink chain escapes output directory: {}",
                                target.display()
                            );
                        }
                        resolved = real;
                    }
                }
            }
            std::path::Component::ParentDir => {
                if !resolved.pop() || !resolved.starts_with(canonical_out) {
                    anyhow::bail!(
                        "unsafe link target escapes output directory: {}",
                        target.display()
                    );
                }
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                anyhow::bail!("unsafe link target in tar archive: {}", target.display());
            }
        }
    }
    if !resolved.starts_with(canonical_out) {
        anyhow::bail!(
            "unsafe link target escapes output directory: {}",
            target.display()
        );
    }
    Ok(())
}

fn ensure_no_symlink_escape_ancestors(canonical_out: &Path, dest: &Path) -> anyhow::Result<()> {
    let rel = dest
        .strip_prefix(canonical_out)
        .map_err(|_| anyhow::anyhow!("archive path escapes output directory"))?;
    let mut cur = canonical_out.to_path_buf();
    for comp in rel.components() {
        if let std::path::Component::Normal(part) = comp {
            cur.push(part);
            if let Ok(meta) = std::fs::symlink_metadata(&cur) {
                if meta.file_type().is_symlink() {
                    let canon = cur.canonicalize().map_err(|e| {
                        anyhow::anyhow!(
                            "archive path traverses broken/escaping symlink {}: {e}",
                            cur.display()
                        )
                    })?;
                    if !canon.starts_with(canonical_out) {
                        anyhow::bail!(
                            "archive path traverses symlink escaping output directory: {}",
                            cur.display()
                        );
                    }
                }
            } else {
                break;
            }
        }
    }
    Ok(())
}

fn extract_archive_file(archive_path: &Path, out_dir: &Path, is_zip: bool) -> anyhow::Result<()> {
    let file = std::fs::File::open(archive_path)?;
    extract_archive_reader(file, out_dir, is_zip)
}

#[cfg(test)]
fn extract_archive(bytes: &[u8], out_dir: &Path, is_zip: bool) -> anyhow::Result<()> {
    extract_archive_reader(std::io::Cursor::new(bytes), out_dir, is_zip)
}

/// Extract every entry of the release archive into `out_dir` (paths
/// preserved, so wrapper binaries find their sibling libs) with zip-slip,
/// symlink, and total extracted byte-cap protections.
fn extract_archive_reader<R: std::io::Read + std::io::Seek>(
    reader: R,
    out_dir: &Path,
    is_zip: bool,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let canonical_out = out_dir.canonicalize()?;
    let mut total_extracted: u64 = 0;

    if is_zip {
        let mut zip = zip::ZipArchive::new(reader)?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let Some(enclosed) = entry.enclosed_name() else {
                anyhow::bail!("unsafe zip entry path");
            };
            let is_symlink = entry.is_symlink()
                || entry
                    .unix_mode()
                    .is_some_and(|mode| (mode & 0o170000) == 0o120000);
            if is_symlink {
                anyhow::bail!(
                    "unsafe symlink entry in zip archive: {}",
                    enclosed.display()
                );
            }
            let clean = clean_relative_archive_path(&enclosed)?;
            if clean.as_os_str().is_empty() {
                continue;
            }
            let dest = canonical_out.join(&clean);
            if !dest.starts_with(&canonical_out) {
                anyhow::bail!("unsafe zip entry path: {}", enclosed.display());
            }
            if entry.is_dir() {
                std::fs::create_dir_all(&dest)?;
                if !dest.canonicalize()?.starts_with(&canonical_out) {
                    anyhow::bail!(
                        "zip directory escapes output directory: {}",
                        clean.display()
                    );
                }
                continue;
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
                if !parent.canonicalize()?.starts_with(&canonical_out) {
                    anyhow::bail!(
                        "zip parent directory escapes output directory: {}",
                        clean.display()
                    );
                }
            }
            let mut out = std::fs::File::create(&dest)?;
            copy_bounded(
                &mut entry,
                &mut out,
                &mut total_extracted,
                MAX_RUNTIME_ARCHIVE_BYTES,
            )?;
            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode & 0o777));
            }
        }
        Ok(())
    } else {
        use flate2::read::GzDecoder;
        const MAX_ARCHIVE_ENTRIES: usize = 10_000;
        let gz = GzDecoder::new(reader);
        let mut ar = tar::Archive::new(gz);
        let mut entry_count = 0usize;
        for entry_res in ar.entries()? {
            entry_count += 1;
            if entry_count > MAX_ARCHIVE_ENTRIES {
                anyhow::bail!("tar archive exceeds max entry count ({MAX_ARCHIVE_ENTRIES})");
            }
            let mut entry = entry_res?;
            let raw_path = entry.path()?.into_owned();
            let clean = clean_relative_archive_path(&raw_path)?;
            if clean.as_os_str().is_empty() {
                continue;
            }
            let dest = canonical_out.join(&clean);
            if !dest.starts_with(&canonical_out) {
                anyhow::bail!("unsafe tar entry path: {}", raw_path.display());
            }
            let entry_type = entry.header().entry_type();
            if entry_type.is_dir() {
                ensure_no_symlink_escape_ancestors(&canonical_out, &dest)?;
                std::fs::create_dir_all(&dest)?;
                if !dest.canonicalize()?.starts_with(&canonical_out) {
                    anyhow::bail!(
                        "tar directory escapes output directory: {}",
                        clean.display()
                    );
                }
            } else if entry_type.is_file() {
                if let Some(parent) = dest.parent() {
                    ensure_no_symlink_escape_ancestors(&canonical_out, parent)?;
                    std::fs::create_dir_all(parent)?;
                    if !parent.canonicalize()?.starts_with(&canonical_out) {
                        anyhow::bail!(
                            "tar parent directory escapes output directory: {}",
                            clean.display()
                        );
                    }
                }
                if let Ok(meta) = std::fs::symlink_metadata(&dest) {
                    if meta.file_type().is_symlink() {
                        anyhow::bail!(
                            "refusing to overwrite pre-existing symlink in tar archive: {}",
                            clean.display()
                        );
                    }
                }
                let mut out = std::fs::File::create(&dest)?;
                copy_bounded(
                    &mut entry,
                    &mut out,
                    &mut total_extracted,
                    MAX_RUNTIME_ARCHIVE_BYTES,
                )?;
                #[cfg(unix)]
                if let Ok(mode) = entry.header().mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(
                        &dest,
                        std::fs::Permissions::from_mode(mode & 0o777),
                    );
                }
            } else if entry_type.is_symlink() {
                let target = entry
                    .link_name()?
                    .ok_or_else(|| anyhow::anyhow!("tar symlink missing target"))?
                    .into_owned();
                let parent = dest
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("tar symlink missing parent"))?;
                ensure_no_symlink_escape_ancestors(&canonical_out, parent)?;
                std::fs::create_dir_all(parent)?;
                let canon_parent = parent.canonicalize()?;
                if !canon_parent.starts_with(&canonical_out) {
                    anyhow::bail!("tar symlink parent escapes output directory");
                }
                validate_tar_link_target(&canonical_out, &canon_parent, &target)?;
                #[cfg(unix)]
                {
                    let _ = std::fs::remove_file(&dest);
                    std::os::unix::fs::symlink(&target, &dest)?;
                }
            } else if entry_type.is_hard_link() {
                anyhow::bail!("unsafe hardlink entry in tar archive: {}", clean.display());
            }
        }
        Ok(())
    }
}

/// Version tag for diagnostics/logging.
pub fn runtime_version() -> &'static str {
    neomind_core::builtin_llm::runtime::llama_pin_for(
        std::env::consts::OS,
        std::env::consts::ARCH,
        super::runtime_manager::effective_variant(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_dir_is_versioned() {
        let pin = neomind_core::builtin_llm::runtime::LLAMA_CPP_VERSION;
        let d = llama_server_cache_dir_for_tag(
            std::path::Path::new("/tmp/data"),
            pin,
            RuntimeVariant::Cpu,
        );
        let s = d.to_string_lossy();
        assert!(s.contains("llama-server"));
        assert!(s.ends_with(pin));
    }

    #[test]
    fn extracts_llama_server_from_tarball() {
        // Build a tiny in-memory tar.gz containing a llama-server entry.
        use std::io::Write;
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(
                &mut header,
                "bin/llama-server",
                std::io::Cursor::new(b"probe"),
            )
            .unwrap();
        let uncompressed = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&uncompressed).unwrap();
        let tar_gz = gz.finish().unwrap();
        let _ = std::fs::remove_file(std::env::temp_dir().join("llama-probe"));

        let out = std::env::temp_dir().join("llama-extract-test");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        extract_archive(&tar_gz, &out, false).expect("extract");
        let bin = find_runtime_binary(&out).expect("find binary");
        assert_eq!(bin, out.join("bin/llama-server"));
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "probe");
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn extracts_llama_server_from_zip() {
        use std::io::Write;
        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw: zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>> =
                zip::ZipWriter::new(&mut zip_buf);
            zw.start_file(
                format!("bin/{}", llama_server_bin_name()),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zw.write_all(b"probe-exe").unwrap();
            zw.finish().unwrap();
        }
        let out = std::env::temp_dir().join("llama-extract-zip-test");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        extract_archive(zip_buf.get_ref(), &out, true).expect("extract zip");
        let bin = find_runtime_binary(&out).expect("find binary");
        assert_eq!(bin, out.join(format!("bin/{}", llama_server_bin_name())));
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "probe-exe");
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn rejects_zip_slip_entry() {
        use std::io::Write;
        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw: zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>> =
                zip::ZipWriter::new(&mut zip_buf);
            zw.start_file("../../evil.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"pwned").unwrap();
            zw.finish().unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nested").join("extract");
        std::fs::create_dir_all(&out).unwrap();
        let err = extract_archive(zip_buf.get_ref(), &out, true)
            .expect_err("zip-slip path must be rejected");
        assert!(
            err.to_string().contains("unsafe zip entry path"),
            "unexpected error: {err}"
        );
        assert!(!dir.path().join("evil.txt").exists());
    }

    #[test]
    fn rejects_zip_symlink_entry() {
        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw: zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>> =
                zip::ZipWriter::new(&mut zip_buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.add_symlink("bin/link", "/etc/passwd", opts).unwrap();
            zw.finish().unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("extract");
        std::fs::create_dir_all(&out).unwrap();
        let err = extract_archive(zip_buf.get_ref(), &out, true)
            .expect_err("zip symlink must be rejected");
        assert!(
            err.to_string().contains("symlink"),
            "unexpected error: {err}"
        );
    }
}
