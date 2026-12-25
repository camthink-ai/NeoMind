// Tauri build script
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn should_refresh_runner(source: &Path, dest: &Path) -> bool {
    if !dest.exists() {
        return true;
    }
    let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(source), fs::metadata(dest)) else {
        return true;
    };
    if dst_meta.len() < 1024 {
        return true;
    }
    let (Ok(src_mtime), Ok(dst_mtime)) = (src_meta.modified(), dst_meta.modified()) else {
        return true;
    };
    src_mtime > dst_mtime || (src_mtime >= dst_mtime && src_meta.len() != dst_meta.len())
}

fn copy_runner_atomic(source: &Path, dest: &Path) {
    let tmp = dest.with_file_name(format!(
        "{}.tmp.{}",
        dest.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    fs::copy(source, &tmp).expect("Failed to copy extension runner to temp file");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&tmp).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&tmp, perms).expect("Failed to set permissions");
    }

    fs::rename(&tmp, dest).expect("Failed to atomically replace extension runner");
}

fn main() {
    // Setup extension runner for Tauri bundling.
    //
    // ORDER MATTERS: tauri_build::build() validates tauri.conf.json's
    // externalBin entries and FAILS the build when the sidecar file does
    // not exist — so the runner must be staged BEFORE that call. The
    // original script ran staging after it, which only ever worked
    // because local dev machines had binaries/ populated by earlier
    // workspace builds; a clean CI checkout (the desktop compile-check
    // job) died with "resource path ... doesn't exist".
    let binaries_dir = PathBuf::from("binaries");
    fs::create_dir_all(&binaries_dir).expect("Failed to create binaries directory");

    // Detect target platform
    let host = env::var("HOST").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_else(|_| String::from("unknown"));
    let profile = env::var("PROFILE").unwrap_or_else(|_| String::from("release"));

    // Get project root (web/src-tauri)
    let project_root = env::var("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));

    // Navigate to workspace root (NeoMind/)
    // web/src-tauri -> web -> NeoMind
    let workspace_root = project_root
        .parent() // web/
        .and_then(|p| p.parent()) // NeoMind/
        .unwrap_or(&project_root);

    // Windows binaries carry the .exe suffix
    let exe_suffix = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };

    // Tauri expects the sidecar at: binaries/neomind-extension-runner-{target_triple}[.exe]
    let runner_name = format!("neomind-extension-runner{}", exe_suffix);
    let platform_runner =
        binaries_dir.join(format!("neomind-extension-runner-{}{}", target, exe_suffix));
    let plain_runner = binaries_dir.join(&runner_name);
    let target_runner = workspace_root
        .join("target")
        .join(&target)
        .join(&profile)
        .join(&runner_name);
    let host_runner = workspace_root
        .join("target")
        .join(&profile)
        .join(&runner_name);

    println!("cargo:rerun-if-changed={}", target_runner.display());
    if target == host {
        println!("cargo:rerun-if-changed={}", host_runner.display());
    }
    println!("cargo:rerun-if-changed={}", platform_runner.display());

    // 1. Prefer target-specific workspace build output; fall back to host output
    //    only when TARGET == HOST so cross-compiles never copy the wrong arch.
    let source_runner = if target_runner.exists() {
        Some(&target_runner)
    } else if target == host && host_runner.exists() {
        Some(&host_runner)
    } else {
        None
    };

    if let Some(source_runner) = source_runner {
        if should_refresh_runner(source_runner, &platform_runner) {
            copy_runner_atomic(source_runner, &platform_runner);
            println!(
                "cargo:warning=✅ Extension runner refreshed from workspace build: {}",
                target
            );
        } else {
            println!(
                "cargo:warning=✅ Extension runner sidecar up to date: {}",
                target
            );
        }
        if plain_runner.exists() && should_refresh_runner(&platform_runner, &plain_runner) {
            copy_runner_atomic(&platform_runner, &plain_runner);
            println!("cargo:warning=✅ Legacy extension runner sidecar refreshed");
        }
    } else if platform_runner.exists() {
        // 2. Otherwise, if CI (or a local dev) already staged the sidecar in binaries/, use it as-is.
        println!(
            "cargo:warning=✅ Extension runner sidecar ready: {}",
            target
        );
    } else {
        // 3. Neither staged nor pre-built. A real bundle (tauri build)
        //    MUST NOT ship a placeholder — CI's release jobs stage the
        //    real binary first, and a local dev gets told how to build
        //    it. But a plain compile check (`cargo check` on a fresh
        //    checkout, e.g. the CI desktop job) only needs
        //    tauri_build's existence validation to pass. Write a
        //    placeholder so the check compiles, and scream in the
        //    warnings so nobody bundles it by accident. The release
        //    workflow's smoke tests would catch a placeholder instantly.
        println!("cargo:warning=⚠️  Extension runner not found. Looked for one of:");
        println!(
            "cargo:warning=   staged sidecar : {}",
            platform_runner.display()
        );
        println!(
            "cargo:warning=   target build   : {}",
            target_runner.display()
        );
        if target == host {
            println!(
                "cargo:warning=   workspace build: {}",
                host_runner.display()
            );
        }
        println!(
            "cargo:warning=   Build it first: cargo build --{} -p neomind-extension-runner",
            profile
        );
        println!(
            "cargo:warning=Writing a PLACEHOLDER at {} — compile-check only, NEVER bundle this.",
            platform_runner.display()
        );
        fs::write(
            &platform_runner,
            b"placeholder: compile-check only; run cargo build -p neomind-extension-runner\n",
        )
        .expect("Failed to write placeholder sidecar");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&platform_runner).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&platform_runner, perms).expect("Failed to set permissions");
        }
    }

    tauri_build::build();

    // NOTE: neomind-cli is no longer bundled as a Tauri sidecar. The agent's
    // shell tool dispatches data commands in-process via neomind-cli-ops
    // (compiled into this binary), eliminating the need for a separate CLI
    // binary in PATH or bundled as a sidecar. The standalone neomind-cli is
    // still built for server/Docker distributions via CI.
}
