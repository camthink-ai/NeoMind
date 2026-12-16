//! Deployment-environment detection for the self-upgrade feature.
//!
//! Web-triggered upgrades support:
//! - Linux `systemd` hosts installed via `scripts/install.sh` (two-phase
//!   hand-off to `neomind-upgrade-apply.service`), and
//! - Linux `standalone` hosts without systemd (e.g. Buildroot, BusyBox init,
//!   SysVinit, OpenRC) where the running `neomind` binary has write access to
//!   its install directory.
//!
//! Docker containers upgrade by replacing the image; macOS/Windows bare-metal
//! re-run the installer. The check endpoint reports which case applies so the
//! frontend can show the right hint instead of a broken button.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Where this server is running, as far as upgrade support is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentEnv {
    /// Docker/container deployment — upgrade = replace the image.
    Docker,
    /// Linux + systemd `neomind` unit — web upgrade path applies.
    Systemd,
    /// Non-systemd Linux standalone deployment (e.g. Buildroot / BusyBox init)
    /// — web upgrade stages and spawns a detached apply worker.
    Standalone,
    /// Anything else (dev workstations, launchd, non-Linux, or disabled).
    Unsupported,
}

fn is_standalone_binary(exe: Option<&Path>) -> bool {
    exe.and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("neomind")
}

fn detect_with(
    is_linux: bool,
    in_docker: bool,
    has_systemd_dir: bool,
    has_systemd_unit: bool,
    exe_path: Option<&Path>,
    mode_override: Option<&str>,
) -> DeploymentEnv {
    if in_docker {
        return DeploymentEnv::Docker;
    }
    if !is_linux {
        return DeploymentEnv::Unsupported;
    }
    if mode_override == Some("disabled") {
        return DeploymentEnv::Unsupported;
    }
    if has_systemd_dir && has_systemd_unit {
        return DeploymentEnv::Systemd;
    }
    let force_standalone = matches!(mode_override, Some("standalone" | "direct"));
    if (!has_systemd_dir || force_standalone) && is_standalone_binary(exe_path) {
        return DeploymentEnv::Standalone;
    }
    DeploymentEnv::Unsupported
}

/// Detect the deployment environment.
///
/// Docker: `/.dockerenv` exists in every docker container, or the Dockerfile
/// sets `NEOMIND_IN_DOCKER=1` as a belt-and-suspenders marker (also covers
/// rare container runtimes that don't mount the marker file).
/// Systemd: Linux + `/run/systemd/system` (booted under systemd) + either an
/// active `neomind` unit or the unit file on disk (inactive-but-installed
/// still allows upgrade — the apply step runs the binary directly).
/// Standalone: non-systemd Linux (or `NEOMIND_UPGRADE_MODE=standalone|direct`)
/// running from a `neomind` binary.
pub fn detect() -> DeploymentEnv {
    let in_docker = Path::new("/.dockerenv").exists()
        || std::env::var("NEOMIND_IN_DOCKER")
            .map(|v| v == "1")
            .unwrap_or(false);
    let has_systemd_dir = cfg!(target_os = "linux") && Path::new("/run/systemd/system").is_dir();
    let has_systemd_unit = if has_systemd_dir {
        let unit_on_disk = Path::new("/etc/systemd/system/neomind.service").exists();
        let unit_active = std::process::Command::new("systemctl")
            .args(["is-active", "--quiet", "neomind"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        unit_on_disk || unit_active
    } else {
        false
    };
    let exe_path = std::env::current_exe().ok();
    let mode_override = std::env::var("NEOMIND_UPGRADE_MODE")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase());

    detect_with(
        cfg!(target_os = "linux"),
        in_docker,
        has_systemd_dir,
        has_systemd_unit,
        exe_path.as_deref(),
        mode_override.as_deref(),
    )
}

impl DeploymentEnv {
    pub fn as_str(self) -> &'static str {
        match self {
            DeploymentEnv::Docker => "docker",
            DeploymentEnv::Systemd => "systemd",
            DeploymentEnv::Standalone => "standalone",
            DeploymentEnv::Unsupported => "unsupported",
        }
    }

    /// Human/operator-facing hint shown when web upgrade cannot run in this
    /// environment (single-language English fallback; the frontend localizes
    /// by `deployment` + `helper_available`).
    pub fn upgrade_hint(self) -> Option<&'static str> {
        match self {
            DeploymentEnv::Docker => Some(
                "For Docker deployments, upgrade by pulling a new image: docker compose pull && docker compose up -d",
            ),
            DeploymentEnv::Unsupported => Some(
                "Web upgrade supports Linux deployments (systemd or writable standalone installs); other environments should re-run scripts/install.sh",
            ),
            DeploymentEnv::Systemd | DeploymentEnv::Standalone => None,
        }
    }
}

/// Whether the privileged apply step is wired up on this host: both the
/// helper service unit and its path unit (the trigger watcher) must exist —
/// both are written by `scripts/install.sh`. Deployments that predate the
/// installer writing them need one re-run of install.sh to enable
/// web-triggered upgrades.
pub fn helper_available() -> bool {
    Path::new("/etc/systemd/system/neomind-upgrade-apply.service").exists()
        && Path::new("/etc/systemd/system/neomind-upgrade-apply.path").exists()
}

/// Check whether `dir` is actually writable by the current process (catches
/// UID/GID permissions, ACLs, and read-only filesystem mounts).
pub fn is_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe = dir.join(format!(
        ".neomind-write-probe-{}-{}",
        std::process::id(),
        nanos
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Whether the standalone install directory (parent of `current_exe`) is
/// writable by the current process.
pub fn standalone_writable() -> bool {
    is_dir_writable(&super::common::install_dir_from_exe())
}

/// Whether the apply mechanism is ready for `deployment`.
pub fn apply_available(deployment: DeploymentEnv) -> bool {
    match deployment {
        DeploymentEnv::Systemd => helper_available(),
        DeploymentEnv::Standalone => standalone_writable(),
        DeploymentEnv::Docker | DeploymentEnv::Unsupported => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_strings_are_stable() {
        // These leak into the HTTP API + frontend logic; don't rename casually.
        assert_eq!(DeploymentEnv::Docker.as_str(), "docker");
        assert_eq!(DeploymentEnv::Systemd.as_str(), "systemd");
        assert_eq!(DeploymentEnv::Standalone.as_str(), "standalone");
        assert_eq!(DeploymentEnv::Unsupported.as_str(), "unsupported");
    }

    #[test]
    fn only_supported_envs_have_no_hint() {
        assert!(DeploymentEnv::Docker.upgrade_hint().is_some());
        assert!(DeploymentEnv::Unsupported.upgrade_hint().is_some());
        assert!(DeploymentEnv::Systemd.upgrade_hint().is_none());
        assert!(DeploymentEnv::Standalone.upgrade_hint().is_none());
    }

    #[test]
    fn detect_with_handles_buildroot_systemd_docker_and_overrides() {
        let real_bin = Path::new("/opt/neomind/bin/neomind");
        let test_bin = Path::new("/tmp/target/debug/deps/neomind_api-123");

        // Non-systemd Linux (e.g. Buildroot) with neomind binary -> Standalone
        assert_eq!(
            detect_with(true, false, false, false, Some(real_bin), None),
            DeploymentEnv::Standalone
        );

        // Non-systemd Linux with cargo test binary -> Unsupported
        assert_eq!(
            detect_with(true, false, false, false, Some(test_bin), None),
            DeploymentEnv::Unsupported
        );

        // Systemd Linux with neomind unit -> Systemd
        assert_eq!(
            detect_with(true, false, true, true, Some(real_bin), None),
            DeploymentEnv::Systemd
        );

        // Systemd Linux without neomind unit -> Unsupported by default
        assert_eq!(
            detect_with(true, false, true, false, Some(real_bin), None),
            DeploymentEnv::Unsupported
        );

        // Systemd Linux without unit + standalone/direct override -> Standalone
        assert_eq!(
            detect_with(true, false, true, false, Some(real_bin), Some("standalone")),
            DeploymentEnv::Standalone
        );
        assert_eq!(
            detect_with(true, false, true, false, Some(real_bin), Some("direct")),
            DeploymentEnv::Standalone
        );

        // Non-systemd Linux + disabled override -> Unsupported
        assert_eq!(
            detect_with(true, false, false, false, Some(real_bin), Some("disabled")),
            DeploymentEnv::Unsupported
        );

        // Docker beats everything
        assert_eq!(
            detect_with(true, true, false, false, Some(real_bin), Some("standalone")),
            DeploymentEnv::Docker
        );

        // Non-Linux -> Unsupported
        assert_eq!(
            detect_with(
                false,
                false,
                false,
                false,
                Some(real_bin),
                Some("standalone")
            ),
            DeploymentEnv::Unsupported
        );
    }

    #[test]
    fn is_dir_writable_checks_actual_permissions() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(is_dir_writable(tmp.path()));
        assert!(!is_dir_writable(&tmp.path().join("missing")));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let is_root = super::super::common::is_current_uid_zero();
            if !is_root {
                let ro_dir = tmp.path().join("readonly");
                std::fs::create_dir_all(&ro_dir).unwrap();
                std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
                let writable = is_dir_writable(&ro_dir);
                std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
                assert!(!writable);
            }
        }
    }
}
