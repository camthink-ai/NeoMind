use std::path::PathBuf;

fn runner_name() -> &'static str {
    if cfg!(windows) {
        "neomind-llama-server.exe"
    } else {
        "neomind-llama-server"
    }
}

fn find_bin_by_name(name: &str) -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(name);
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ";" } else { ":" };
        for p in path_var.split(sep) {
            let candidate = std::path::Path::new(p).join(name);
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "{} not found in executable directory or PATH",
        name
    ))
}

pub fn find_llama_server() -> Result<PathBuf, String> {
    find_bin_by_name(runner_name())
}

pub fn find_rknn3_server() -> Result<PathBuf, String> {
    find_bin_by_name(super::runtime::rknn3_server_bin_name())
}

pub fn find_runtime_server_for_variant(
    variant: super::runtime::RuntimeVariant,
) -> Result<PathBuf, String> {
    if variant == super::runtime::RuntimeVariant::Rknn3 {
        find_rknn3_server()
    } else {
        find_llama_server()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    fn bin_name() -> &'static str {
        if cfg!(windows) {
            "neomind-llama-server.exe"
        } else {
            "neomind-llama-server"
        }
    }

    /// Serializes tests that rewrite the process PATH: running concurrently,
    /// one test's "/nonexistent..." PATH wipes another's just-set fake-bin
    /// dir (flaked under the full-test CI gate).
    static PATH_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[serial_test::serial]
    #[test]
    fn finds_in_path() {
        let _lock = PATH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        static TMP: OnceLock<std::path::PathBuf> = OnceLock::new();
        let dir = TMP.get_or_init(|| {
            let d = std::env::temp_dir().join(format!("builtin-find-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            d
        });
        let fake = dir.join(bin_name());
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let old = std::env::var("PATH").ok();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("PATH", dir) };
        let found = find_llama_server();
        if let Some(o) = old {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("PATH", o) };
        } else {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::remove_var("PATH") };
        }
        assert_eq!(
            found.unwrap().file_name().unwrap().to_string_lossy(),
            bin_name()
        );
    }
    #[serial_test::serial]
    #[test]
    fn missing_returns_error() {
        let _lock = PATH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var("PATH").ok();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("PATH", "/nonexistent-dir-for-builtin-find") };
        let found = find_llama_server();
        if let Some(o) = old {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("PATH", o) };
        } else {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::remove_var("PATH") };
        }
        assert!(found.is_err());
    }

    #[serial_test::serial]
    #[test]
    fn finds_rknn3_in_path() {
        let _lock = PATH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("builtin-find-rknn3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("neomind-rkllm-server");
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        let old = std::env::var("PATH").ok();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("PATH", &dir) };
        let found = find_rknn3_server();
        if let Some(o) = old {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("PATH", o) };
        } else {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::remove_var("PATH") };
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            found.unwrap().file_name().unwrap().to_string_lossy(),
            "neomind-rkllm-server"
        );
    }
}
