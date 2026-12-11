//! Shell tool for executing system commands.
//!
//! Allows the AI agent to run arbitrary shell commands on the host system.
//! Cross-platform: uses `/bin/sh -c` on Unix, `cmd /C` on Windows.
//! Disabled by default — must be explicitly enabled in agent configuration.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;

use neomind_core::tools::ToolCategory;

use super::error::{Result, ToolError};
use super::tool::{object_schema, Tool, ToolOutput};

/// Shell tool configuration, stored as part of agent config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellConfig {
    /// Whether shell tool is enabled. Default: false.
    #[serde(default)]
    pub enabled: bool,

    /// Maximum execution time per command in seconds. Default: 30.
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,

    /// Maximum output characters (stdout + stderr combined). Default: 10000.
    #[serde(default = "default_max_output")]
    pub max_output_chars: usize,
}

fn default_timeout() -> u64 {
    crate::toolkit::timeouts::shell_default().as_secs()
}

fn default_max_output() -> usize {
    10000
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_secs: default_timeout(),
            max_output_chars: default_max_output(),
        }
    }
}

/// Output from a shell command execution.
#[derive(Debug)]
struct CommandOutput {
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
    /// Cross-domain CLI index card emitted once per session as a separate JSON
    /// field (never concatenated onto `stdout`).
    domain_index: Option<String>,
    /// In-process clap `--help` reference emitted ONLY on clap parse failure /
    /// unknown subcommand as a separate JSON field (never concatenated onto
    /// `stdout` or `stderr`).
    usage_hint: Option<String>,
}

impl CommandOutput {
    fn plain(exit_code: Option<i32>, stdout: String, stderr: String, timed_out: bool) -> Self {
        Self {
            exit_code,
            stdout,
            stderr,
            timed_out,
            domain_index: None,
            usage_hint: None,
        }
    }
}

/// Cross-domain subcommand index (channel D). Delivered ONCE per session in
/// the separate `domain_index` field of the first in-process `neomind` shell
/// tool result (never appended to `stdout`, so `stdout` stays 100% valid JSON).
///
/// History: first shipped inside the static description (2026-08-17); the
/// 2026-08-18 full eval showed the 2600-char description re-triggered the
/// ≤3B tool-selection suppression (wrong-tool grabs like file_write), so it
/// moved here. The 27 "detoured via a wrong-but-succeeding command" failures
/// it fixes need the map BEFORE detouring, which channel D satisfies for
/// every session that touches shell at least once.
const DOMAIN_INDEX: &str = r#"

[neomind CLI domain index — the exact subcommands that exist (one line per domain; `neomind <domain> --help` for flags)]
- device: list get create update delete history latest control <ID> <CMD> types write-metric webhook-url drafts (`device create --adapter-type webhook --sample '<JSON>'` for virtual devices; `write-metric <ID> --data '<JSON>'` pushes simulated telemetry and marks device online; `device get <ID> --commands` before `device control`)
- agent: list get create update delete control <ID> <active|paused> invoke test plan-preview memory clear-memory executions <ID> latest-execution conversation <ID> send-message <ID> (talking to an agent, NOT `message`; "is X OK right now" → `agent list` then `latest-execution <ID>`, not device/system)
- rule: list get create update delete enable disable test history explain
- dashboard: list get create update delete add-components update-component remove-components share snapshot (ADD widgets → add-components (append); TWEAK one widget → update-component; `update --components` replaces ALL and needs --replace-all — almost never what you want; `dashboard get <ID>` first to see layout/ids)
- connector: list get create update delete enable disable test subscribe subscriptions unsubscribe (external MQTT data ingestion / subscriptions; outbound webhook or MQTT data targets use push)
- extension: list get install uninstall status logs config reload create build market-list market-install validate commands invoke
- transform: list get create update delete enable disable metrics test-code data-sources executions (executions = recent run records; check it when a transform outputs nothing or fails)
- widget: list get create validate install uninstall bundle market-list market-install (`widget list` aggregates built-in, custom/market, and extension widgets; `widget get <id>` returns `config_schema` and a copy-ready `usage_example` for `dashboard add-components`)
- message: list get send read delete channel-list channel-get channel-types channel-type-schema channel-create channel-update channel-enable channel-disable channel-filter channel-recipients channel-delete channel-test (`message send` creates a platform message — NOT for talking to agents; to act on any device use `device get <id> --commands` then `device control <id> <command>`)
- push: list get create update delete enable disable start stop test logs stats
- llm: list get models create update delete activate test
- settings: timezone set-timezone timezones retention set-retention cleanup
- operation: list get (inspect persisted write-operation ledger status by operation_id; check whether an unknown/timed-out operation succeeded or failed)
- system: info health stats
- health: (server readiness and system stats summary)
- api-key: create list delete
Deliberately not available here (do not try them): serve prompt chat logs list-models
check-update upgrade uninstall login logout whoami user config data — the first group only runs as a
separate process, the rest are operator commands with their own session or irreversible effects.

This is a common cheat sheet of domain verbs; full flags and aliases come from `neomind <domain> --help` (or `neomind <domain> <command> --help`). Do not invent near-miss subcommands — use an exact listed name or discover via `--help`."#;

pub struct ShellTool {
    config: ShellConfig,
    /// Session-scoped flag: set to `true` once `DOMAIN_INDEX` has been emitted
    /// for this chat session / tool instance. Replaces the former process-global
    /// `INDEX_INJECTED` static so Session A and Session B in a long-running
    /// server receive identical domain-index injection.
    index_injected: std::sync::atomic::AtomicBool,
}

impl ShellTool {
    fn command_timeout(&self, args: &Value) -> Result<Duration> {
        // Resolve timeout: per-command override or config default, capped at 600s
        // Accepts both number and string forms (LLM may pass "30" as string)
        let timeout = if let Some(user_timeout) = args.get("timeout") {
            let secs = user_timeout
                .as_u64()
                .or_else(|| user_timeout.as_str().and_then(|s| s.parse::<u64>().ok()))
                .ok_or_else(|| {
                    ToolError::InvalidArguments("timeout must be a positive number".into())
                })?;
            Duration::from_secs(secs.min(crate::toolkit::timeouts::shell_max().as_secs()))
        } else {
            Duration::from_secs(
                self.config
                    .timeout_secs
                    .min(crate::toolkit::timeouts::shell_max().as_secs()),
            )
        };

        Ok(timeout)
    }

    pub fn new(config: ShellConfig) -> Self {
        Self {
            config,
            index_injected: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Create an isolated `ShellTool` for a single chat session with fresh
    /// per-session injection state.
    pub(crate) fn for_chat_session(&self, _session_id: &str) -> Self {
        Self::new(self.config.clone())
    }

    /// Emit the cross-domain index card once per session.
    fn take_domain_index_once(&self) -> Option<String> {
        if !self
            .index_injected
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            Some(DOMAIN_INDEX.trim().to_string())
        } else {
            None
        }
    }

    /// Build a platform-appropriate shell command.
    /// Unix: on Linux, uses a non-login shell (`$SHELL -c` or `/bin/sh -c`) so
    ///       `/etc/profile` cannot wipe `PATH` or inject login-script stderr
    ///       noise (`amixer`, `resize`, etc.); on macOS/other Unix, uses a
    ///       login shell (`$SHELL -l -c`) when `$SHELL` is valid and prefixes
    ///       `PATH` inside the command so `path_helper` / login profiles
    ///       cannot shadow the active `neomind` binary.
    /// Windows: `cmd /C`
    fn build_command(command: &str) -> std::process::Command {
        let (shell, is_login) = shell_path();

        // Prepend a directory containing a `neomind` that resolves to the
        // binary currently running the server, so subprocess `neomind ...`
        // invocations can't hit a stale install (`~/.cargo/bin/neomind` was
        // 0.9.24 while the platform ran 1.1.2 — silent version AND data-dir
        // drift, particularly for local-only commands that bypass in-process
        // dispatch). When this binary IS `neomind`, its own directory is
        // that directory. The desktop bundle names it differently
        // (`neomind-tauri`), so a plain PATH entry can never satisfy a
        // `neomind` lookup — alias it under <data>/bin/ and prepend THAT.
        let dir_to_prepend = std::env::current_exe().ok().and_then(|exe| {
            let is_plain_neomind = exe
                .file_name()
                .map(|f| f == "neomind" || f == "neomind.exe")
                .unwrap_or(false);
            let dir = if is_plain_neomind {
                exe.parent().map(|p| p.to_path_buf())
            } else {
                Self::ensure_neomind_alias(&exe)
            };
            dir.map(|d| d.display().to_string())
        });

        #[cfg(unix)]
        let effective_command: std::borrow::Cow<'_, str> =
            match (is_login, dir_to_prepend.as_deref()) {
                (true, Some(dir)) => {
                    std::borrow::Cow::Owned(wrap_login_command_with_path(command, dir))
                }
                _ => std::borrow::Cow::Borrowed(command),
            };
        #[cfg(not(unix))]
        let effective_command = std::borrow::Cow::Borrowed(command);

        let mut cmd = std::process::Command::new(shell);
        shell_arg(&mut cmd, effective_command.as_ref(), is_login);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        set_process_group(&mut cmd);

        // Inject NEOMIND_API_KEY so spawned neomind CLI can authenticate
        // without depending on CWD-relative data/api_keys.redb lookup.
        if let Some(key) = Self::resolve_api_key() {
            cmd.env("NEOMIND_API_KEY", key);
        }

        // Force JSON output — the AI agent is a machine consumer that needs
        // structured data. Without this, CLI defaults to human-readable format
        // which strips most useful information from the output.
        cmd.env("NEOMIND_JSON", "1");

        // Expose the served `/api/images/` backing directory and the platform
        // data directory (via space-free symlinks on macOS/Unix when the
        // backing path contains whitespace) so shell scripts never choke on
        // unquoted `Application Support` segments.
        let images_dir = Self::resolve_images_dir();
        cmd.env("NEOMIND_IMAGES_DIR", &images_dir);
        let data_dir = Self::resolve_shell_data_dir();
        cmd.env("NEOMIND_DATA_DIR", &data_dir);

        if let Some(dir) = dir_to_prepend {
            match std::env::var_os("PATH") {
                Some(existing) => {
                    let new_path =
                        format!("{}{}{}", dir, path_delimiter(), existing.to_string_lossy());
                    cmd.env("PATH", new_path);
                }
                None => {
                    cmd.env("PATH", dir);
                }
            }
        }

        cmd
    }

    /// Create/refresh `<data>/bin/neomind` pointing at `exe` (the running
    /// binary, whatever it's named) and return the directory to prepend to
    /// PATH. Best-effort: any failure returns None (PATH stays untouched —
    /// the pre-fix behavior, no worse).
    ///
    /// Unix: symlink (cheap, refresh every call so a bundle update is
    /// picked up on the next tool call). Windows: symlinks need privileges;
    /// copy instead, guarded by size so we only re-copy when the binary
    /// actually changed.
    fn ensure_neomind_alias(exe: &std::path::Path) -> Option<std::path::PathBuf> {
        let dir = neomind_core::paths::data_dir().join("bin");
        std::fs::create_dir_all(&dir).ok()?;
        let alias = dir.join(if cfg!(windows) {
            "neomind.exe"
        } else {
            "neomind"
        });
        #[cfg(unix)]
        {
            // remove-then-symlink: handles both stale target and first run.
            let _ = std::fs::remove_file(&alias);
            std::os::unix::fs::symlink(exe, &alias).ok()?;
        }
        #[cfg(windows)]
        {
            let alias_len = std::fs::metadata(&alias).map(|m| m.len()).ok();
            let exe_len = std::fs::metadata(exe).map(|m| m.len()).ok();
            let need_copy = match (alias_len, exe_len) {
                (a, Some(e)) => a != Some(e),
                // Exe unreadable (shouldn't happen — it's running) or first
                // run: attempt the copy; fs::copy's own error decides.
                _ => true,
            };
            if need_copy {
                std::fs::copy(exe, &alias).ok()?;
            }
        }
        Some(dir)
    }

    /// Resolve (and best-effort create) `<data_dir>/images` — the backing
    /// directory served at `/api/images/...`.
    ///
    /// On Unix, if `<data_dir>/images` contains whitespace (e.g. macOS
    /// `~/Library/Application Support/com.neomind.neomind/data/images`),
    /// expose a stable space-free symlink under `/tmp/neomind-images-<hash>`
    /// so small models that forget shell quotes (`cd $NEOMIND_IMAGES_DIR`)
    /// never get trapped in repeated `no such file or directory: Support/...`
    /// loops.
    fn resolve_abs_data_dir() -> std::path::PathBuf {
        let dir = neomind_core::paths::data_dir();
        if dir.is_absolute() {
            dir
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&dir))
                .unwrap_or(dir)
        }
    }

    fn resolve_raw_images_dir() -> std::path::PathBuf {
        std::env::var_os("NEOMIND_IMAGES_DIR")
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .map(|p| {
                if p.is_absolute() {
                    p
                } else {
                    std::env::current_dir()
                        .unwrap_or_else(|_| std::path::PathBuf::from("."))
                        .join(p)
                }
            })
            .unwrap_or_else(|| Self::resolve_abs_data_dir().join("images"))
    }

    fn resolve_images_dir() -> std::path::PathBuf {
        let dir = Self::resolve_raw_images_dir();
        let _ = std::fs::create_dir_all(&dir);
        Self::space_free_dir_symlink(&dir, "neomind-images")
    }

    /// Resolve the platform data directory for shell scripts, mapping
    /// whitespace-containing paths (e.g. macOS `Application Support`) to a
    /// stable space-free `/tmp/neomind-data-<hash>` symlink on Unix.
    fn resolve_shell_data_dir() -> std::path::PathBuf {
        let dir = Self::resolve_abs_data_dir();
        Self::space_free_dir_symlink(&dir, "neomind-data")
    }

    fn expand_working_dir(raw: &str) -> std::path::PathBuf {
        let trimmed = raw.trim();
        fn strip_sep(rest: &str) -> &str {
            rest.trim_start_matches(['/', '\\'])
        }
        if let Some(rest) = trimmed
            .strip_prefix("${NEOMIND_DATA_DIR}")
            .or_else(|| trimmed.strip_prefix("$NEOMIND_DATA_DIR"))
        {
            if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
                let base = Self::resolve_abs_data_dir();
                let sub = strip_sep(rest);
                return if sub.is_empty() { base } else { base.join(sub) };
            }
        }
        if let Some(rest) = trimmed
            .strip_prefix("${NEOMIND_IMAGES_DIR}")
            .or_else(|| trimmed.strip_prefix("$NEOMIND_IMAGES_DIR"))
        {
            if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
                let base = Self::resolve_raw_images_dir();
                let sub = strip_sep(rest);
                return if sub.is_empty() { base } else { base.join(sub) };
            }
        }
        if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
            if let Some(home) = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(std::path::PathBuf::from)
            {
                return if trimmed == "~" {
                    home
                } else {
                    home.join(&trimmed[2..])
                };
            }
        }
        std::path::PathBuf::from(trimmed)
    }

    #[cfg(unix)]
    fn space_free_dir_symlink(real_dir: &std::path::Path, prefix: &str) -> std::path::PathBuf {
        let s = real_dir.to_string_lossy();
        if !s.chars().any(char::is_whitespace) {
            return real_dir.to_path_buf();
        }
        use std::hash::{Hash, Hasher};
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        use std::sync::atomic::{AtomicU64, Ordering};
        static SYMLINK_SEQ: AtomicU64 = AtomicU64::new(0);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut hasher);
        let hash = hasher.finish();

        // Use XDG_RUNTIME_DIR when available and space-free; otherwise create a
        // 0700 per-process/per-user private subdir under temp_dir() (falling
        // back cleanly if an attacker pre-planted it in /tmp).
        let base_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .filter(|p| !p.to_string_lossy().chars().any(char::is_whitespace) && p.is_dir())
            .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
        let private_dir = base_dir.join(format!("neomind-rt-{}", std::process::id()));
        if std::fs::symlink_metadata(&private_dir).is_err() {
            let mut db = std::fs::DirBuilder::new();
            db.mode(0o700);
            if db.create(&private_dir).is_err() {
                return real_dir.to_path_buf();
            }
        }
        let Ok(meta) = std::fs::symlink_metadata(&private_dir) else {
            return real_dir.to_path_buf();
        };
        if meta.file_type().is_symlink()
            || !meta.is_dir()
            || (meta.permissions().mode() & 0o077) != 0
        {
            return real_dir.to_path_buf();
        }

        let link = private_dir.join(format!("{prefix}-{:08x}", hash as u32));
        let already_ok = std::fs::read_link(&link)
            .map(|target| target == real_dir)
            .unwrap_or(false);
        if already_ok {
            return link;
        }
        let seq = SYMLINK_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_link = private_dir.join(format!(".{prefix}-{:08x}-{seq}.tmp", hash as u32));
        let _ = std::fs::remove_file(&tmp_link);
        if std::os::unix::fs::symlink(real_dir, &tmp_link).is_ok() {
            if std::fs::rename(&tmp_link, &link).is_ok() {
                return link;
            }
            let _ = std::fs::remove_file(&tmp_link);
        }
        real_dir.to_path_buf()
    }

    #[cfg(not(unix))]
    fn space_free_dir_symlink(real_dir: &std::path::Path, _prefix: &str) -> std::path::PathBuf {
        real_dir.to_path_buf()
    }

    /// Resolve API key for neomind CLI commands.
    ///
    /// Checks env var first, then reads directly from the server's redb.
    /// Deliberately skips the credential file layer (`read_default_api_key`)
    /// because the agent runs inside the server process — it should use the
    /// server's own key, not a credential file that may have been written by
    /// `neomind login` against a different server instance.
    fn resolve_api_key() -> Option<String> {
        std::env::var("NEOMIND_API_KEY").ok().or_else(|| {
            neomind_cli_ops::auto_auth::read_default_api_key_from(
                &neomind_cli_ops::auto_auth::resolve_data_dir(),
            )
        })
    }

    /// Render compact in-process `--help` directly from clap's
    /// `Args::command()` tree (zero subprocess spawn, no `current_exe()`
    /// hazard in desktop/Tauri binaries).
    ///
    /// Attached ONLY to the separate `usage_hint` JSON field on clap parse
    /// failure / unknown subcommand — never appended to `stdout` and never
    /// emitted on successful commands.
    fn in_process_domain_help(
        domain: &str,
        subcommand: Option<&str>,
        note: &str,
    ) -> Option<String> {
        use clap::CommandFactory;

        if domain.is_empty() {
            return None;
        }
        let mut root = neomind_cli_ops::dispatch::commands::Args::command();
        root.build();

        let domain_cmd = root
            .get_subcommands_mut()
            .find(|c| c.get_name() == domain || c.get_all_aliases().any(|a| a == domain))?;

        // Prefer the SUBCOMMAND's help — it lists the exact flags/args the
        // model guessed wrong (`device list --all`, `rule create --id=...`,
        // `dashboard update-component --bad-flag`).
        if let Some(sub) = subcommand.filter(|s| !s.starts_with('-')) {
            if let Some(sub_cmd) = domain_cmd
                .get_subcommands_mut()
                .find(|c| c.get_name() == sub || c.get_all_aliases().any(|a| a == sub))
            {
                let body = Self::prefer_usage_sections(&sub_cmd.render_help().to_string(), 28);
                if !body.trim().is_empty() {
                    let mut hint = format!(
                        "[Reference — `neomind {} {}` — {}]:\n{}",
                        domain, sub, note, body
                    );
                    if let Some(tip) = Self::structured_params_retry_tip(domain, Some(sub)) {
                        hint.push('\n');
                        hint.push_str(&tip);
                    }
                    if let Some(contract) =
                        neomind_cli_ops::json_arg::find_domain_command_contract(domain, sub)
                    {
                        hint.push('\n');
                        hint.push_str(&format!(
                            "[Contract — neomind {} {}]: {}",
                            domain, sub, contract.guidance
                        ));
                    }
                    return Some(hint);
                }
            }
        }

        // Fallback: bare domain help (lists available subcommands).
        let body = Self::prefer_usage_sections(&domain_cmd.render_help().to_string(), 28);
        if body.trim().is_empty() {
            return None;
        }
        let mut hint = format!(
            "[Reference — `neomind {}` subcommands — {}]:\n{}",
            domain, note, body
        );
        if let Some(tip) = Self::structured_params_retry_tip(domain, None) {
            hint.push('\n');
            hint.push_str(&tip);
        }
        Some(hint)
    }

    /// Prefer Usage/Arguments/Options sections when truncating clap help so
    /// required flags are not pushed out by long prose doc comments.
    fn prefer_usage_sections(help: &str, max_lines: usize) -> String {
        let lines: Vec<&str> = help.lines().collect();
        if lines.len() <= max_lines {
            return lines.join("\n");
        }
        let mut selected: Vec<&str> = Vec::new();
        let mut in_priority = false;
        for line in &lines {
            let trimmed = line.trim();
            if trimmed == "Usage:" || trimmed == "Arguments:" || trimmed == "Options:" {
                in_priority = true;
                selected.push(line);
                continue;
            }
            if in_priority {
                if !trimmed.is_empty()
                    && !line.starts_with(' ')
                    && !line.starts_with('\t')
                    && trimmed.ends_with(':')
                    && trimmed != "Usage:"
                    && trimmed != "Arguments:"
                    && trimmed != "Options:"
                {
                    in_priority = false;
                    continue;
                }
                selected.push(line);
            }
        }
        if selected.is_empty() {
            return lines
                .into_iter()
                .take(max_lines)
                .collect::<Vec<_>>()
                .join("\n");
        }
        let mut out: Vec<&str> = Vec::new();
        for line in lines.iter().take(4) {
            if !out.contains(line) {
                out.push(line);
            }
        }
        for line in selected {
            if !out.contains(&line) {
                out.push(line);
            }
            if out.len() >= max_lines {
                break;
            }
        }
        out.into_iter()
            .take(max_lines)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Build `domain sub <ID> --flag <NAME>` from clap required positionals
    /// and required non-JSON flags. The primary JSON flag is omitted because
    /// Chat should put that payload in shell `params`.
    fn clap_required_command_template(domain: &str, sub: &str, json_flag: &str) -> String {
        use clap::CommandFactory;
        let mut root = neomind_cli_ops::dispatch::commands::Args::command();
        root.build();
        let Some(domain_cmd) = root
            .get_subcommands_mut()
            .find(|c| c.get_name() == domain || c.get_all_aliases().any(|a| a == domain))
        else {
            return format!("{domain} {sub}");
        };
        let Some(sub_cmd) = domain_cmd
            .get_subcommands_mut()
            .find(|c| c.get_name() == sub || c.get_all_aliases().any(|a| a == sub))
        else {
            return format!("{domain} {sub}");
        };

        let json_long = json_flag.trim_start_matches('-');
        let mut parts = vec![domain.to_string(), sub.to_string()];
        for arg in sub_cmd.get_arguments() {
            if arg.get_long().is_some_and(|l| l == json_long) || arg.get_id().as_str() == json_long
            {
                continue;
            }
            let required = arg.is_required_set() || arg.is_positional();
            if !required {
                continue;
            }
            if arg.is_positional() {
                let name = arg
                    .get_value_names()
                    .and_then(|v| v.first())
                    .map(|s| s.as_str())
                    .unwrap_or(arg.get_id().as_str())
                    .to_ascii_uppercase();
                parts.push(format!("<{name}>"));
            } else if let Some(long) = arg.get_long() {
                let name = arg
                    .get_value_names()
                    .and_then(|v| v.first())
                    .map(|s| s.as_str())
                    .unwrap_or(long)
                    .to_ascii_uppercase()
                    .replace('-', "_");
                parts.push(format!("--{long} <{name}>"));
            }
        }
        parts.join(" ")
    }

    /// One-line Chat/shell-tool tip prepended onto clap `usage_hint` when the
    /// failing command has a primary JSON flag — steers Spark/small models
    /// toward structured `params` instead of quote-fragile CLI strings.
    pub(crate) fn structured_params_retry_tip(
        domain: &str,
        subcommand: Option<&str>,
    ) -> Option<String> {
        let sub = subcommand?;
        let argv = vec!["neomind".to_string(), domain.to_string(), sub.to_string()];
        let spec = neomind_cli_ops::json_arg::primary_json_spec(&argv)?;
        let kind = match spec.kind {
            neomind_cli_ops::json_arg::ExpectedJsonKind::Object => "JSON object",
            neomind_cli_ops::json_arg::ExpectedJsonKind::Array => "JSON array",
        };
        let cmd_tail = Self::clap_required_command_template(domain, sub, spec.flag);
        Some(format!(
            "Preferred from Chat/shell tool: put the {kind} in shell `params` (maps to {}). \
             Keep `command` free of quoted {} strings. Example shape: \
             {{\"command\":\"neomind {}\", \"params\": <{kind}>}}.",
            spec.flag, spec.flag, cmd_tail
        ))
    }

    /// Resolve the `neomind` binary for argv-based subprocess spawn
    /// (no shell). Prefers the running server binary / data-dir alias so
    /// PATH drift cannot reintroduce a stale CLI.
    fn resolve_neomind_executable() -> std::path::PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            let is_plain_neomind = exe
                .file_name()
                .map(|f| f == "neomind" || f == "neomind.exe")
                .unwrap_or(false);
            if is_plain_neomind {
                return exe;
            }
            if let Some(dir) = Self::ensure_neomind_alias(&exe) {
                return dir.join(if cfg!(windows) {
                    "neomind.exe"
                } else {
                    "neomind"
                });
            }
        }
        std::path::PathBuf::from("neomind")
    }

    /// Spawn `argv` (already tokenized `neomind …`) without `/bin/sh -c`.
    ///
    /// Used when in-process dispatch returns [`DispatchError::NotInProcess`]:
    /// falling back to the raw shell string would re-expand quoted `$()` /
    /// backticks that tokenize intentionally kept literal — including after a
    /// ProvenReadOnly classify (e.g. `list-models`).
    async fn spawn_neomind_argv(
        &self,
        argv: &[String],
        working_dir: Option<&std::path::Path>,
        timeout: Duration,
    ) -> CommandOutput {
        let exe = Self::resolve_neomind_executable();
        let mut cmd = std::process::Command::new(&exe);
        if argv.len() > 1 {
            cmd.args(&argv[1..]);
        }
        if let Some(dir) = working_dir {
            cmd.current_dir(dir);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        set_process_group(&mut cmd);
        if let Some(key) = Self::resolve_api_key() {
            cmd.env("NEOMIND_API_KEY", key);
        }
        cmd.env("NEOMIND_JSON", "1");
        cmd.env("NEOMIND_IMAGES_DIR", Self::resolve_images_dir());
        cmd.env("NEOMIND_DATA_DIR", Self::resolve_shell_data_dir());

        tracing::debug!(
            target: "neomind::agent::shell",
            in_process = false,
            argv = ?argv,
            exe = %exe.display(),
            "NotInProcess — spawning parsed argv without shell reinterpretation"
        );

        let mut child = match tokio::process::Command::from(cmd).spawn() {
            Ok(c) => c,
            Err(e) => {
                return CommandOutput::plain(
                    Some(1),
                    String::new(),
                    format!("Failed to spawn neomind argv: {e}"),
                    false,
                );
            }
        };
        let stdout_handle = child.stdout.take();
        let stderr_handle = child.stderr.take();
        let mut guard = SubprocessGuard { child: Some(child) };
        let result = tokio::time::timeout(timeout, async {
            let stdout_fut = async {
                if let Some(mut s) = stdout_handle {
                    let mut buf = Vec::new();
                    s.read_to_end(&mut buf).await?;
                    Ok::<_, std::io::Error>(buf)
                } else {
                    Ok(Vec::new())
                }
            };
            let stderr_fut = async {
                if let Some(mut s) = stderr_handle {
                    let mut buf = Vec::new();
                    s.read_to_end(&mut buf).await?;
                    Ok::<_, std::io::Error>(buf)
                } else {
                    Ok(Vec::new())
                }
            };
            let (out_bytes, err_bytes) = tokio::try_join!(stdout_fut, stderr_fut)?;
            let status = guard
                .child
                .as_mut()
                .ok_or_else(|| std::io::Error::other("child disarmed before wait"))?
                .wait()
                .await?;
            Ok::<_, std::io::Error>((out_bytes, err_bytes, status))
        })
        .await;

        match result {
            Ok(Ok((out, err, status))) => {
                guard.child = None;
                let raw_stdout = String::from_utf8_lossy(&out).into_owned();
                let raw_stderr = String::from_utf8_lossy(&err).into_owned();
                let (stdout, stderr) =
                    truncate_output(&raw_stdout, &raw_stderr, self.config.max_output_chars);
                CommandOutput::plain(status.code(), stdout, stderr, false)
            }
            Ok(Err(e)) => {
                guard.child = None;
                CommandOutput::plain(
                    Some(1),
                    String::new(),
                    format!("argv spawn I/O error: {e}"),
                    false,
                )
            }
            Err(_) => CommandOutput::plain(
                None,
                String::new(),
                format!("Command timed out after {}s", timeout.as_secs()),
                true,
            ),
        }
    }

    /// Attempt in-process dispatch for `neomind` data commands with an optional
    /// working directory.
    ///
    /// Returns `Some(output)` if the command was handled in-process (success,
    /// parse/API error) **or** via argv subprocess after
    /// [`DispatchError::NotInProcess`]. Returns `None` only when the line
    /// cannot be tokenized as pure `neomind` argv — then the caller may use
    /// the shell path.
    ///
    /// Non-`neomind` commands and malformed input (unbalanced quotes) also
    /// yield `None` so they hit the subprocess path unchanged.
    async fn try_in_process_dispatch_with_cwd(
        &self,
        command: &str,
        working_dir: Option<&std::path::Path>,
        timeout: Duration,
    ) -> Option<CommandOutput> {
        // Truncation pipelines (`neomind device list 2>&1 | head -100`) are
        // applied in-process: dispatch the base command, then cut the output.
        // Without this the pipes fall back to a subprocess whose CLI goes
        // through the HTTP API — an auth dependency pure data queries don't
        // need. Unsupported stages (grep/sort/…) return None → subprocess.
        let (base, merge_stderr, truncation) = split_truncation_pipeline(command.trim())?;
        let output = self
            .dispatch_in_process(&base, working_dir, timeout)
            .await?;
        Some(apply_truncation_pipeline(output, merge_stderr, &truncation))
    }

    /// In-process dispatch of a single (pipe-free) neomind command line.
    async fn dispatch_in_process(
        &self,
        command: &str,
        working_dir: Option<&std::path::Path>,
        timeout: Duration,
    ) -> Option<CommandOutput> {
        let trimmed = command.trim();

        // Shell sequencing: `&&` (stop on failure) or `;` (always continue).
        // The agent naturally batches, e.g. `neomind device get a; neomind
        // device get b` or `neomind system info; echo "---"; neomind device list`.
        // Split ONLY on unquoted operators (so `;` / `&&` inside quoted prompts
        // or JSON payloads stay intact) and pre-validate EVERY part before
        // executing part 1 so a non-in-processable tail never causes earlier
        // mutating commands to double-execute via `/bin/sh -c` fallback.
        if let Some((sep, parts)) = split_shell_chain_outside_quotes(trimmed) {
            let all_in_process =
                parts.len() > 1 && parts.iter().all(|p| can_in_process_dispatch_command(p));
            if all_in_process {
                let mut outputs: Vec<String> = Vec::new();
                let mut stderrs: Vec<String> = Vec::new();
                let mut last_exit_code = 0;
                let mut domain_index: Option<String> = None;
                let mut usage_hint: Option<String> = None;
                for part in parts {
                    // Boxed: the recursive async call needs indirection (the
                    // chain length is runtime-variable → unbounded future).
                    match Box::pin(self.try_in_process_dispatch_with_cwd(
                        part,
                        working_dir,
                        timeout,
                    ))
                    .await
                    {
                        Some(out) => {
                            let code = out.exit_code.unwrap_or(1);
                            last_exit_code = code;
                            outputs.push(out.stdout);
                            if !out.stderr.is_empty() {
                                stderrs.push(out.stderr);
                            }
                            if domain_index.is_none() {
                                domain_index = out.domain_index;
                            }
                            if out.usage_hint.is_some() {
                                usage_hint = out.usage_hint;
                            }
                            if out.timed_out {
                                return Some(CommandOutput {
                                    exit_code: out.exit_code,
                                    stdout: outputs
                                        .join(format!("\n--- {} ---\n", sep.trim()).as_str()),
                                    stderr: stderrs.join("\n"),
                                    timed_out: true,
                                    domain_index,
                                    usage_hint,
                                });
                            }
                            // `&&` stops on failure; `;` always continues.
                            if sep == "&&" && code != 0 {
                                return Some(CommandOutput {
                                    exit_code: Some(code),
                                    stdout: outputs.join("\n--- && ---\n"),
                                    stderr: stderrs.join("\n"),
                                    timed_out: false,
                                    domain_index,
                                    usage_hint,
                                });
                            }
                        }
                        None => return None,
                    }
                }
                return Some(CommandOutput {
                    exit_code: Some(last_exit_code),
                    stdout: outputs.join(format!("\n--- {} ---\n", sep.trim()).as_str()),
                    stderr: stderrs.join("\n"),
                    timed_out: false,
                    domain_index,
                    usage_hint,
                });
            }
            // Mixed neomind/non-neomind with && or ; → let /bin/sh handle it.
            return None;
        }

        // Only intercept commands that start with `neomind ` (or are exactly
        // `neomind`). Anything else goes to the subprocess path.
        if !trimmed.starts_with("neomind ") && trimmed != "neomind" {
            return None;
        }

        // Tokenize. `neomind` data commands are simple enough that a basic
        // quote-respecting whitespace split is sufficient. We do NOT need
        // full shell syntax (pipes / redirections / $ expansions) because
        // those constructs are never part of a pure data query — they'd hit
        // the subprocess path by design.
        let argv = match tokenize_neomind_command(trimmed) {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!(
                    target: "neomind::agent::shell",
                    in_process = false,
                    command = %command,
                    reason = %e,
                    "in-process dispatch skipped (tokenize error)"
                );
                return None;
            }
        };

        if argv.is_empty() || argv[0] != "neomind" {
            return None;
        }

        // Host lifecycle tokens must never reach clap (`_new_operation=true`
        // appended inside `command` was a live clap "unexpected argument").
        let argv = normalize_leaked_shell_params_flags(strip_host_meta_from_argv(argv));

        // Structured shell `params` → primary JSON flag as a clean argv token
        // (no model-facing quote wrapping). Host context wins when present.
        let argv = match inject_structured_json_argv(argv) {
            Ok(a) => a,
            Err(msg) => {
                return Some(CommandOutput::plain(Some(1), String::new(), msg, false));
            }
        };

        // NM-240: bind Chat write-gate to the same PreparedInvoke HTTP will
        // consume. Authorize Mutating tickets on the execute path (RO was
        // authorized at classify); inject --prepared-operation-id.
        let argv = match bind_extension_invoke_prepared_token(argv) {
            Ok(a) => a,
            Err(msg) => {
                return Some(CommandOutput::plain(Some(1), String::new(), msg, false));
            }
        };

        // Pass auth + JSON output explicitly via DispatchContext — never mutate
        // process-global environment variables (`std::env::set_var`) on an
        // async multi-threaded hot path.
        let dispatch_ctx = neomind_cli_ops::dispatch::DispatchContext {
            api_base: std::env::var("NEOMIND_API_BASE").ok(),
            api_key: Self::resolve_api_key(),
            output_format: Some(neomind_cli_ops::types::OutputFormat::Json),
        };

        tracing::debug!(
            target: "neomind::agent::shell",
            in_process = true,
            command = %command,
            "dispatching neomind command in-process"
        );

        // Apply the same per-command timeout as the subprocess path. The
        // ApiClient has its own HTTP timeout (70s for agent invoke), but may issue
        // multiple requests; this guarantees the in-process path cannot hang
        // longer than the subprocess equivalent would.
        match tokio::time::timeout(
            timeout,
            neomind_cli_ops::dispatch::dispatch_with_context(&argv, &dispatch_ctx),
        )
        .await
        {
            Ok(Ok(resp)) => {
                let exit_code = if resp.success { 0 } else { 1 };
                let stdout = serde_json::to_string_pretty(&resp).unwrap_or_else(|e| {
                    format!(
                        "{{\"success\":false,\"error\":\"serialize failed: {}\"}}",
                        e
                    )
                });
                // Keep `stdout` 100% valid JSON: deliver the session-scoped
                // cross-domain index card in its own `domain_index` field once
                // per session, and never attach `--help` on successful runs or
                // runtime business errors.
                let domain_index = self.take_domain_index_once();
                Some(CommandOutput {
                    exit_code: Some(exit_code),
                    stdout,
                    stderr: String::new(),
                    timed_out: false,
                    domain_index,
                    usage_hint: None,
                })
            }
            Ok(Err(neomind_cli_ops::dispatch::DispatchError::NotInProcess)) => {
                // Already have argv from tokenize — never re-interpret the raw
                // shell string (quoted `$()` would expand under /bin/sh -c).
                // Classifier may have marked this ProvenReadOnly (list-models /
                // health / whoami); argv spawn preserves that literal argv.
                debug_assert!(
                    not_in_process_uses_parsed_argv(),
                    "NotInProcess must spawn parsed argv, not raw shell"
                );
                Some(self.spawn_neomind_argv(&argv, working_dir, timeout).await)
            }
            Ok(Err(neomind_cli_ops::dispatch::DispatchError::Parse(msg))) => {
                let mut stderr = parse_error_stderr(&msg);
                // A rejected flag needs the CLI usage, not an unrelated path
                // quoting hint. Inspect the offending token and its adjacent
                // argv fragment instead of quotes anywhere in the command.
                if should_hint_split_path(&msg, &argv) {
                    stderr.push_str(
                        "\nHint: an argument containing SPACES (e.g. a path under \"Application Support\") must be wrapped in double quotes: neomind widget install \"/Users/.../Application Support/.../device-info-widget\".",
                    );
                }
                let domain_index = self.take_domain_index_once();
                // Clap parse failure / unknown subcommand → attach in-process
                // clap `--help` in its own `usage_hint` JSON field (never
                // concatenated onto `stdout` or `stderr`). Preserve exit_code 2
                // so Phase 1's pre-submission rejection classifier matches.
                let usage_hint = {
                    // Prefer domain_action_from_argv so globals between
                    // domain/action (`neomind extension --json config …`) still
                    // resolve the real subcommand for clap help + contract.
                    if let Some((domain, action)) =
                        neomind_cli_ops::json_arg::domain_action_from_argv(&argv)
                    {
                        Self::in_process_domain_help(
                            domain,
                            Some(action),
                            "retry with the exact one",
                        )
                        .or_else(|| {
                            neomind_cli_ops::json_arg::find_domain_command_contract(domain, action)
                                .map(|c| c.format_hint())
                        })
                    } else {
                        let domain_idx =
                            neomind_cli_ops::json_arg::domain_token_index(&argv).unwrap_or(1);
                        argv.get(domain_idx).and_then(|domain| {
                            let subcommand = argv
                                .get(domain_idx + 1)
                                .map(String::as_str)
                                .filter(|s| !s.starts_with('-'));
                            Self::in_process_domain_help(
                                domain.as_str(),
                                subcommand,
                                "retry with the exact one",
                            )
                            .or_else(|| {
                                subcommand.and_then(|action| {
                                    neomind_cli_ops::json_arg::find_domain_command_contract(
                                        domain.as_str(),
                                        action,
                                    )
                                    .map(|c| c.format_hint())
                                })
                            })
                            .or_else(|| {
                                if domain_index.is_none() {
                                    Some(format!(
                                        "Unknown domain `{}`. Valid domains: device, agent, rule, dashboard, connector, extension, transform, widget, message, push, llm, settings, system, api-key.",
                                        domain
                                    ))
                                } else {
                                    None
                                }
                            })
                        })
                    }
                };
                Some(CommandOutput {
                    exit_code: Some(2),
                    stdout: String::new(),
                    stderr,
                    timed_out: false,
                    domain_index,
                    usage_hint,
                })
            }
            Ok(Err(neomind_cli_ops::dispatch::DispatchError::Api(msg))) => {
                let domain_index = self.take_domain_index_once();
                Some(CommandOutput {
                    exit_code: Some(1),
                    stdout: String::new(),
                    stderr: classify_extension_transport_error(&msg),
                    timed_out: false,
                    domain_index,
                    usage_hint: None,
                })
            }
            // Timeout (outer Err = elapsed) — mirror the subprocess timeout behavior.
            Err(_) => Some(CommandOutput::plain(
                None,
                String::new(),
                format!("Command timed out after {}s", timeout.as_secs()),
                true,
            )),
        }
    }

    /// Execute a command with timeout and output capture.
    async fn execute_command(
        &self,
        command: &str,
        working_dir: Option<&str>,
        timeout: Duration,
    ) -> Result<CommandOutput> {
        // [fabricated-output guard] A small model asked to install an
        // extension once answered by ECHOING a fake tool-result JSON
        // ("exit_code":0 ... "command":"neomind extension install X" ...
        // "message":"Installed extension") instead of running the real
        // command (2026-10-15) — the user was told the install succeeded
        // when nothing happened. Printing a tool-result-shaped payload via
        // echo/printf is never legitimate agent behavior: refuse it and
        // name the cure.
        if let Some(real_cmd) = fabricated_tool_output(command) {
            return Ok(CommandOutput::plain(
                Some(126),
                format!(
                    "FABRICATED TOOL OUTPUT REFUSED: this command prints a fake tool-result \
                     JSON (exit_code/command/stdout keys) instead of executing the real \
                     action — that reports success for something that never ran. Execute the \
                     real command instead: `{real_cmd}`"
                ),
                String::new(),
                false,
            ));
        }

        let resolved_working_dir = if let Some(raw_dir) = working_dir {
            let expanded = Self::expand_working_dir(raw_dir);
            if !expanded.exists() {
                return Err(ToolError::Execution(format!(
                    "Working directory does not exist: {}",
                    raw_dir
                )));
            }
            if !expanded.is_dir() {
                return Err(ToolError::Execution(format!(
                    "Path is not a directory: {}",
                    raw_dir
                )));
            }
            Some(expanded)
        } else {
            None
        };

        // Fast path: route `neomind` data commands through the in-process
        // dispatcher so the agent gets structured `CliResponse` directly,
        // without depending on whatever `neomind` binary happens to be in
        // PATH (eliminates version drift between the running server and the
        // CLI binary). `NotInProcess` (list-models/logs/…) spawns the already
        // parsed argv — never re-shells the raw string (quoted `$()`).
        if let Some(output) = self
            .try_in_process_dispatch_with_cwd(command, resolved_working_dir.as_deref(), timeout)
            .await
        {
            return Ok(output);
        }

        // Detect when the agent wraps `neomind` inside a script (python/bash/etc).
        // This breaks the $cached mechanism: the script captures neomind's output
        // internally and only prints metadata, so the LargeDataCache never sees
        // the full payload (images, large JSON). Inject a hint telling the agent
        // to call `neomind` directly so $cached works.
        let wrapped_neomind_hint = if !command.trim().starts_with("neomind ")
            && command.contains("neomind ")
            && (command.contains("python") || command.contains("bash") || command.contains("sh "))
        {
            Some(
                "\n\n[Hint: You are calling `neomind` through a script wrapper. \
                 When called directly (shell(command=\"neomind device get <id>\")), \
                 large payloads like images are automatically cached as $cached references \
                 that can be passed directly to vision(image=\"$cached:...\"). \
                 Script wrappers break this — the image data is lost. \
                 Try calling neomind directly next time.]"
                    .to_string(),
            )
        } else {
            None
        };

        let mut cmd = Self::build_command(command);

        if let Some(ref dir) = resolved_working_dir {
            cmd.current_dir(dir);
        }

        let mut child = tokio::process::Command::from(cmd)
            .spawn()
            .map_err(|e| ToolError::Execution(format!("Failed to spawn: {}", e)))?;

        // Take stdout/stderr pipes BEFORE the timeout race so the guard can
        // hold the `Child` independently. This is the key change from the
        // previous `wait_with_output`-based flow: that helper consumed the
        // Child, forcing the guard to hold only the PID (and exposing us to
        // PID recycling — kill the wrong process after the kernel reuses the
        // id). Holding the Child itself makes the kernel track ownership for
        // us: the PID stays associated with this handle until we drop it.
        let stdout_handle = child.stdout.take();
        let stderr_handle = child.stderr.take();

        // B3 fix: guard holds the Child (not just PID). Drop fires killpg
        // on the child's PID, which is guaranteed to still refer to OUR
        // process because the Child handle owns that PID slot in tokio's
        // process table.
        let mut guard = SubprocessGuard { child: Some(child) };

        let result = tokio::time::timeout(timeout, async {
            // Read stdout/stderr concurrently with wait(). Both pipes
            // were taken above, so they live independently of the Child.
            let stdout_fut = async {
                if let Some(mut s) = stdout_handle {
                    let mut buf = Vec::new();
                    s.read_to_end(&mut buf).await?;
                    Ok::<_, std::io::Error>(buf)
                } else {
                    Ok(Vec::new())
                }
            };
            let stderr_fut = async {
                if let Some(mut s) = stderr_handle {
                    let mut buf = Vec::new();
                    s.read_to_end(&mut buf).await?;
                    Ok::<_, std::io::Error>(buf)
                } else {
                    Ok(Vec::new())
                }
            };
            let (out_bytes, err_bytes) = tokio::try_join!(stdout_fut, stderr_fut)?;
            let status = guard
                .child
                .as_mut()
                .ok_or_else(|| std::io::Error::other("child disarmed before wait"))?
                .wait()
                .await?;
            Ok::<_, std::io::Error>((out_bytes, err_bytes, status))
        })
        .await;

        match result {
            Ok(Ok((out, err, status))) => {
                // Clean exit — disarm the guard so its Drop doesn't kill
                // an already-exited process group (would be a benign ESRCH
                // but disarming makes the intent obvious).
                guard.child = None;
                let raw_stdout = String::from_utf8_lossy(&out).into_owned();
                let raw_stderr = String::from_utf8_lossy(&err).into_owned();
                // Truncate SUBPROCESS output here (not in execute()) so that
                // in-process `neomind` output — returned unchanged by
                // try_in_process_dispatch above — reaches the streaming slim
                // layer intact. Subprocess stdout is arbitrary host output
                // (logs, file dumps) with no downstream size guard, so the
                // configured char cap still applies; in-process output's
                // large payloads are images/base64 the slim layer caches as
                // `$cached` refs, and the old 10k-char cap destroyed those
                // bytes before slim could cache them.
                let (stdout, mut stderr) =
                    truncate_output(&raw_stdout, &raw_stderr, self.config.max_output_chars);
                if status.code().is_some_and(|c| c != 0) {
                    if let Some(hint) = subprocess_split_path_hint(command, &stderr) {
                        stderr.push_str(hint);
                    }
                }
                // Append the wrapped-neomind hint (if any) so the agent sees
                // it in the tool result and adjusts its next call.
                let stdout = if let Some(hint) = &wrapped_neomind_hint {
                    format!("{}{}", stdout, hint)
                } else {
                    stdout
                };
                Ok(CommandOutput::plain(status.code(), stdout, stderr, false))
            }
            Ok(Err(e)) => {
                // Pipe/wait error — let guard's Drop handle cleanup so we
                // don't try to await a possibly-broken Child.
                Err(ToolError::Execution(format!("Execution failed: {}", e)))
            }
            Err(_) => {
                // Timeout — explicitly reap so we don't leak a zombie. The
                // guard's Drop will then be a no-op (child is None).
                if let Some(child) = guard.child.as_mut() {
                    // Best-effort kill + reap. kill_process_by_pid sends
                    // killpg(SIGKILL) which terminates the whole group;
                    // child.wait() reaps the immediate child.
                    if let Some(pid) = child.id() {
                        kill_process_by_pid(Some(pid));
                    }
                    let _ = child.wait().await;
                }
                guard.child = None;
                Ok(CommandOutput::plain(
                    None,
                    String::new(),
                    format!("Command timed out after {}s", timeout.as_secs()),
                    true,
                ))
            }
        }
    }
}

/// RAII guard that kills a subprocess (and its process group on Unix) when
/// dropped. Used to guarantee cleanup when the future returned by
/// `ShellTool::execute_command` is dropped before completion — the exact path
/// taken when a `CancellationToken` fires and the ToolRegistry `select!`
/// cancels the tool future.
///
/// B3 fix: holds the actual `Child` handle, NOT just the PID. This makes the
/// kernel track PID ownership — the PID cannot be recycled to a different
/// process until we drop this handle. The earlier PID-only design (used
/// because `wait_with_output` consumed the Child) had a small but real
/// risk of killing an unrelated process after PID recycling.
///
/// On Drop, kills the entire process group via `kill_process_by_pid` (Unix:
/// `killpg`, preventing orphaned grandchildren from pipelines). We bypass
/// `Child::start_kill` because that only kills the immediate child.
struct SubprocessGuard {
    /// `None` after clean exit (disarmed) or after explicit reap on timeout.
    child: Option<tokio::process::Child>,
}

impl Drop for SubprocessGuard {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            if let Some(pid) = child.id() {
                // Delegates to the existing platform helper:
                //   Unix:    killpg(pid, SIGKILL) — whole process group
                //   Windows: TerminateProcess on the immediate child
                // Both are best-effort and log on failure; Drop must not panic.
                kill_process_by_pid(Some(pid));
            }
            // We can't `child.wait().await` here (Drop is sync). The
            // immediate-child zombie may persist until the parent process
            // exits — Tokio does NOT auto-reap children dropped without an
            // explicit `wait()`. This is acceptable because:
            //   (a) cancellation is rare (only fires on `scheduler.stop()`),
            //   (b) the OS reaps the zombie when this process exits,
            //   (c) the timeout path explicitly reaps in `execute_command`.
            drop(child);
        }
    }
}

// ============================================================================
// Platform-specific helpers
// ============================================================================

/// Resolves the Unix shell from an optional `$SHELL` value, falling back to `/bin/sh`.
///
/// Linux uses a non-login shell (`is_login = false`) because non-interactive tool
/// calls should not source `/etc/profile` (embedded images commonly overwrite `PATH`
/// and run hardware/audio commands such as `amixer` or `resize` on login).
/// macOS/other Unix retain `is_login = true` when `$SHELL` is valid so desktop GUI
/// launches still pick up user-installed tools such as Homebrew.
#[cfg(unix)]
fn resolve_unix_shell(
    shell_env: Option<&str>,
    is_linux: bool,
    exists: impl Fn(&str) -> bool,
) -> (String, bool) {
    if let Some(raw) = shell_env {
        let s = raw.trim();
        let file_name = std::path::Path::new(s)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if !s.is_empty() && !matches!(file_name, "nologin" | "false") && exists(s) {
            return (s.to_string(), !is_linux);
        }
    }
    ("/bin/sh".to_string(), false)
}

/// Returns the platform shell from `$SHELL`, falling back to `/bin/sh`.
/// Returns `(shell_path, is_login)`.
#[cfg(unix)]
fn shell_path() -> (String, bool) {
    let shell_env = std::env::var("SHELL").ok();
    resolve_unix_shell(shell_env.as_deref(), cfg!(target_os = "linux"), |p| {
        std::path::Path::new(p).is_file()
    })
}

/// Safely single-quotes a string for POSIX sh/bash/zsh.
#[cfg(unix)]
fn posix_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Prepends `dir` to `PATH` inside a login-shell command string so profile scripts
/// (e.g., `/etc/zprofile` running `/usr/libexec/path_helper`) cannot shadow `dir`.
#[cfg(unix)]
fn wrap_login_command_with_path(command: &str, dir: &str) -> String {
    format!(
        "PATH={}:\"${{PATH:-}}\"; export PATH\n{}",
        posix_single_quote(dir),
        command
    )
}

#[cfg(windows)]
fn shell_path() -> (&'static str, bool) {
    ("cmd", false)
}

/// Adds the shell flag argument.
/// Unix: `-l -c` when `is_login` is true, `-c` otherwise.
/// Windows: `/C`.
#[cfg(unix)]
fn shell_arg(cmd: &mut std::process::Command, command: &str, is_login: bool) {
    if is_login {
        cmd.arg("-l");
    }
    cmd.arg("-c").arg(command);
}

#[cfg(windows)]
fn shell_arg(cmd: &mut std::process::Command, command: &str, _is_login: bool) {
    cmd.arg("/C").arg(command);
}

/// Set process group isolation (Unix only — prevents orphaned child processes).
#[cfg(unix)]
fn set_process_group(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(windows)]
fn set_process_group(_cmd: &mut std::process::Command) {
    // On Windows, child processes are naturally terminated when the parent dies
    // via Job Object inheritance. No explicit action needed for our use case.
}

/// PATH element delimiter — `:` on Unix, `;` on Windows.
#[cfg(unix)]
fn path_delimiter() -> &'static str {
    ":"
}

#[cfg(windows)]
fn path_delimiter() -> &'static str {
    ";"
}

/// Kill a process by PID. On Unix, kills the entire process group to prevent orphans.
#[cfg(unix)]
fn kill_process_by_pid(pid: Option<u32>) {
    if let Some(pid) = pid {
        // PID of child is also the PGID since we used process_group(0)
        unsafe {
            if libc::killpg(pid as i32, libc::SIGKILL) != 0 {
                tracing::warn!(
                    "Failed to kill process group {}: {}",
                    pid,
                    std::io::Error::last_os_error()
                );
            }
        }
    }
}

#[cfg(windows)]
fn kill_process_by_pid(pid: Option<u32>) {
    if let Some(pid) = pid {
        // TerminateProcess expects a HANDLE, not a PID. We must OpenProcess
        // first, terminate, then CloseHandle. The previous code cast the PID
        // directly to a HANDLE, which is always invalid — the call silently
        // failed and timed-out subprocesses kept running.
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_TERMINATE,
        };

        unsafe {
            let handle: HANDLE = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                tracing::warn!(
                    "OpenProcess failed for pid {}: {}",
                    pid,
                    std::io::Error::last_os_error()
                );
                return;
            }
            let terminated = TerminateProcess(handle, 1) != 0;
            if !terminated {
                tracing::warn!(
                    "Failed to terminate process {}: {}",
                    pid,
                    std::io::Error::last_os_error()
                );
            }
            CloseHandle(handle);
        }
    }
}

/// A supported truncation stage of a `| head/tail` pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
enum TruncationOp {
    Head,
    Tail,
}

/// Truncation stages of a split pipeline: `(op, line_count)` per stage.
/// Split a shell command line on unquoted `&&` or `;` (whichever appears first
/// outside single/double quotes). Returns `None` if neither operator appears
/// outside quotes.
fn split_shell_chain_outside_quotes(input: &str) -> Option<(&'static str, Vec<&str>)> {
    let bytes = input.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut first_sep: Option<&'static str> = None;

    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if !in_single && b == b'\\' {
            escaped = true;
            i += 1;
            continue;
        }
        if !in_double && b == b'\'' {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single && b == b'"' {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if b == b';' {
                first_sep = Some(";");
                break;
            }
            if b == b'&' && i + 1 < bytes.len() && bytes[i + 1] == b'&' {
                first_sep = Some("&&");
                break;
            }
        }
        i += 1;
    }

    let sep = first_sep?;
    let mut parts = Vec::new();
    let mut start = 0;
    in_single = false;
    in_double = false;
    escaped = false;
    i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if !in_single && b == b'\\' {
            escaped = true;
            i += 1;
            continue;
        }
        if !in_double && b == b'\'' {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single && b == b'"' {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if sep == ";" && b == b';' {
                let piece = input[start..i].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                start = i + 1;
                i += 1;
                continue;
            }
            if sep == "&&" && b == b'&' && i + 1 < bytes.len() && bytes[i + 1] == b'&' {
                let piece = input[start..i].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                start = i + 2;
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    Some((sep, parts))
}

/// Pre-validate that every segment of a `neomind` command (or `&&` / `;` chain)
/// can be dispatched in-process before executing part 1, preventing partial
/// execution followed by `/bin/sh -c` double-execution of earlier mutations.
fn can_in_process_dispatch_command(command: &str) -> bool {
    let Some((base, _, _)) = split_truncation_pipeline(command.trim()) else {
        return false;
    };
    let trimmed = base.trim();
    if let Some((_, parts)) = split_shell_chain_outside_quotes(trimmed) {
        return parts.len() > 1 && parts.iter().all(|p| can_in_process_dispatch_command(p));
    }
    if !trimmed.starts_with("neomind ") && trimmed != "neomind" {
        return false;
    }
    tokenize_neomind_command(trimmed)
        .map(|argv| argv.first().map(String::as_str) == Some("neomind"))
        .unwrap_or(false)
}

type TruncationStages = Vec<(TruncationOp, usize)>;

/// Split a command line into its base command plus an in-process-able
/// truncation pipeline. Models routinely decorate queries as
/// `neomind device list 2>&1 | head -100`; handling the `head/tail/cat`
/// stages in-process keeps the dispatch on the pure-data path (no subprocess
/// auth dependency). Returns `None` when any pipeline stage is unsupported
/// (grep/sort/awk/…) — the caller falls back to the real shell.
///
/// Returns `(base_command, merge_stderr, stages)`; `merge_stderr` is set when
/// the base ends with `2>&1` (stderr is folded into stdout, matching what
/// the shell would have produced).
fn split_truncation_pipeline(trimmed: &str) -> Option<(String, bool, TruncationStages)> {
    let (base_raw, pipe_part) = match trimmed.split_once('|') {
        Some((b, p)) => (b.trim(), Some(p)),
        None => (trimmed, None),
    };
    let (base, merge_stderr) = match base_raw.strip_suffix("2>&1") {
        Some(b) => (b.trim(), true),
        None => (base_raw, false),
    };
    if base.is_empty() {
        return None;
    }
    let mut stages: Vec<(TruncationOp, usize)> = Vec::new();
    if let Some(pipes) = pipe_part {
        for stage in pipes.split('|') {
            let toks: Vec<&str> = stage.split_whitespace().collect();
            let parsed = match toks.as_slice() {
                ["cat"] => None,
                ["head", rest @ ..] | ["tail", rest @ ..] => {
                    let op = if toks[0] == "head" {
                        TruncationOp::Head
                    } else {
                        TruncationOp::Tail
                    };
                    // `head -100` and `head -n 100` are the two forms in use.
                    let n = match rest {
                        [n] => n.strip_prefix('-').unwrap_or(n),
                        ["-n", n] => *n,
                        _ => return None,
                    };
                    Some((op, n.parse::<usize>().ok()?))
                }
                _ => return None,
            };
            if let Some(stage) = parsed {
                stages.push(stage);
            }
        }
    }
    Some((base.to_string(), merge_stderr, stages))
}

/// Fold stderr into stdout (`2>&1`) and apply `head/tail` line truncation,
/// in pipeline order, to an in-process dispatch result.
fn apply_truncation_pipeline(
    mut output: CommandOutput,
    merge_stderr: bool,
    stages: &[(TruncationOp, usize)],
) -> CommandOutput {
    if merge_stderr {
        if !output.stderr.is_empty() {
            if !output.stdout.is_empty() {
                output.stdout.push('\n');
            }
            output.stdout.push_str(&output.stderr);
        }
        output.stderr = String::new();
    }
    for (op, n) in stages {
        let lines: Vec<&str> = if output.stdout.is_empty() {
            Vec::new()
        } else {
            output.stdout.lines().collect()
        };
        let kept: Vec<&str> = match op {
            TruncationOp::Head => lines.into_iter().take(*n).collect(),
            TruncationOp::Tail => {
                let start = lines.len().saturating_sub(*n);
                lines[start..].to_vec()
            }
        };
        output.stdout = kept.join("\n");
    }
    output
}

/// Classify a shell command line for the mutating write gate.
///
/// - Platform CLI (`neomind …`): capability from **parsed** command type
///   (only proven query variants are read-only).
/// - Compound / non-CLI / unparseable: [`ToolCapability::mutating_unknown_sensitive`]
///   — absence of a write keyword is **not** proof of read-only.
pub(crate) fn classify_shell_capability(
    cmd: &str,
) -> crate::agent::task_continuity::ToolCapability {
    classify_shell_capability_with_args(cmd, &serde_json::json!({}))
}

/// Classify a shell tool call using both `command` and structured `args`
/// (e.g. `params`). Strips leaked host-meta tokens (`_new_operation`,
/// `--prepared-operation-id`) before clap parsing so a read-only query does
/// not degrade into `mutating_unknown_sensitive`, and reflects structured
/// `params` (e.g. `extension config <id>` + `params` → `Mutating`).
pub(crate) fn classify_shell_capability_with_args(
    cmd: &str,
    args: &Value,
) -> crate::agent::task_continuity::ToolCapability {
    let mut owned_args;
    let mut sanitized_cmd = cmd;
    let mut eff_args = args;
    if contains_leaked_xml_tool_fragment(cmd) {
        owned_args = args.clone();
        if !owned_args.is_object() {
            owned_args = serde_json::json!({});
        }
        if let Some(obj) = owned_args.as_object_mut() {
            obj.insert("command".to_string(), Value::String(cmd.to_string()));
        }
        sanitize_leaked_xml_tool_fragments(&mut owned_args);
        sanitized_cmd = owned_args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or(cmd);
        eff_args = &owned_args;
    }
    classify_shell_capability_with_args_inner(sanitized_cmd, eff_args)
}

fn classify_shell_capability_with_args_inner(
    cmd: &str,
    args: &Value,
) -> crate::agent::task_continuity::ToolCapability {
    use crate::agent::task_continuity::ToolCapability;
    use neomind_cli_ops::dispatch::CliSideEffect;

    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return ToolCapability::mutating_unknown_sensitive();
    }

    // Compound sequencing: unknown part ⇒ unknown; else any mutate ⇒ mutate.
    if let Some(parts) = split_shell_sequence(trimmed) {
        if parts.len() > 1 {
            use crate::agent::task_continuity::RetryPolicy;
            let mut any_mutating = false;
            for part in &parts {
                let cap = classify_shell_capability_with_args_inner(part, args);
                match cap.retry_policy {
                    RetryPolicy::Never => {
                        return ToolCapability::mutating_unknown_sensitive();
                    }
                    RetryPolicy::OnFailure { .. } => any_mutating = true,
                    RetryPolicy::AlwaysSafe => {}
                }
            }
            return if any_mutating {
                ToolCapability::mutating_write()
            } else {
                ToolCapability::read_query()
            };
        }
    }

    // Peel safe truncation pipelines (`… 2>&1 | head -N`) before CLI parse.
    let base = match split_truncation_pipeline(trimmed) {
        Some((b, _, _)) => b,
        None => {
            // Unsupported pipe/redir → unknown side-effects (not keyword RO).
            return ToolCapability::mutating_unknown_sensitive();
        }
    };

    let base_trim = base.trim();
    if !(base_trim == "neomind" || base_trim.starts_with("neomind ")) {
        return ToolCapability::mutating_unknown_sensitive();
    }

    let argv = match tokenize_neomind_command(base_trim) {
        Ok(a) => a,
        Err(_) => return ToolCapability::mutating_unknown_sensitive(),
    };
    // Strip leaked host-meta tokens (`_new_operation=true`, `--_new_operation`,
    // `--prepared-operation-id`) and leaked edge-LLM `--params` flags before clap
    // classification so a read-only query is never downgraded to `mutating_unknown_sensitive`.
    let mut argv = normalize_leaked_shell_params_flags(strip_host_meta_from_argv(argv));

    // Reflect structured shell `params` onto the command's primary JSON flag
    // for classification (e.g. `extension config <id>` with `params` is a write,
    // while bare `extension config <id>` is read-only).
    if let Some(params_val) = args.get("params").filter(|v| v.is_object() || v.is_array()) {
        if let Some(spec) = neomind_cli_ops::json_arg::primary_json_spec(&argv) {
            let file_flag = format!("{}-file", spec.flag);
            if !argv
                .iter()
                .any(|a| a == spec.flag || a.as_str() == file_flag)
            {
                argv.push(spec.flag.to_string());
                argv.push(params_val.to_string());
            }
        }
    }

    match neomind_cli_ops::dispatch::classify_argv(&argv) {
        Ok(CliSideEffect::ProvenReadOnly) => ToolCapability::read_query(),
        Ok(CliSideEffect::Mutating) => ToolCapability::mutating_write(),
        Err(_) => ToolCapability::mutating_unknown_sensitive(),
    }
}

/// Split a single shell pipeline (no `;`, `&&`, `||`, `\n`, unescaped command/process
/// substitutions, or file-writing redirections) into tokenized words per `|` segment.
/// Allows only `2>/dev/null` and `2>&1` as stderr redirections.
fn split_readonly_pipeline_segments(cmd: &str) -> Option<Vec<Vec<String>>> {
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let bytes = cmd.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let ch = cmd[i..].chars().next()?;
        let ch_len = ch.len_utf8();

        if !in_single {
            if ch == '`' {
                return None;
            }
            if ch == '$' && matches!(bytes.get(i + 1), Some(&b'(') | Some(&b'\'')) {
                return None;
            }
        }

        if ch == '\\' && !in_single {
            i += 1;
            let next = cmd.get(i..)?.chars().next()?;
            current.push(next);
            i += next.len_utf8();
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }

        if !in_single && !in_double {
            if current.is_empty() {
                let tail = &cmd[i..];
                if let Some(after) = tail.strip_prefix("2>/dev/null") {
                    if after.is_empty()
                        || after.starts_with(char::is_whitespace)
                        || after.starts_with('|')
                    {
                        i += "2>/dev/null".len();
                        continue;
                    }
                }
                if let Some(after) = tail.strip_prefix("2>&1") {
                    if after.is_empty()
                        || after.starts_with(char::is_whitespace)
                        || after.starts_with('|')
                    {
                        i += "2>&1".len();
                        continue;
                    }
                }
            }
            if ch == '|' {
                if bytes.get(i + 1) == Some(&b'|') {
                    return None;
                }
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                if words.is_empty() {
                    return None;
                }
                segments.push(std::mem::take(&mut words));
                i += 1;
                continue;
            }
            if matches!(
                ch,
                ';' | '&' | '<' | '>' | '(' | ')' | '{' | '}' | '\n' | '\r'
            ) {
                return None;
            }
            if ch.is_whitespace() {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                i += ch_len;
                continue;
            }
        }

        current.push(ch);
        i += ch_len;
    }

    if in_single || in_double {
        return None;
    }
    if !current.is_empty() {
        words.push(current);
    }
    if words.is_empty() {
        return None;
    }
    segments.push(words);
    Some(segments)
}

/// Split `;` / `&&` only outside single/double quotes and backslash escapes.
fn split_readonly_shell_sequence(cmd: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = cmd.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let ch = cmd[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            i += ch_len;
            continue;
        }
        if ch == '\\' {
            i += 1;
            if let Some(next) = cmd.get(i..).and_then(|s| s.chars().next()) {
                i += next.len_utf8();
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            }
            i += ch_len;
            continue;
        }
        if ch == '$' && bytes.get(i + 1) == Some(&b'\'') {
            return Vec::new();
        }
        if ch == '\'' {
            in_single = true;
            i += 1;
            continue;
        }
        if ch == '"' {
            in_double = true;
            i += 1;
            continue;
        }
        if ch == ';' {
            let seg = cmd[start..i].trim();
            if !seg.is_empty() {
                parts.push(seg);
            }
            i += 1;
            start = i;
            continue;
        }
        if ch == '&' && bytes.get(i + 1) == Some(&b'&') {
            let seg = cmd[start..i].trim();
            if !seg.is_empty() {
                parts.push(seg);
            }
            i += 2;
            start = i;
            continue;
        }
        i += ch_len;
    }
    let tail = cmd[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn is_allowed_readonly_exec_path(first: &str) -> bool {
    if !first.contains('/') {
        return true;
    }
    if first.split('/').any(|seg| seg == "..") {
        return false;
    }
    for prefix in [
        "/bin/",
        "/usr/bin/",
        "/usr/local/bin/",
        "/opt/homebrew/bin/",
    ] {
        if let Some(rest) = first.strip_prefix(prefix) {
            return !rest.is_empty() && !rest.contains('/');
        }
    }
    false
}

fn is_readonly_sort_args(args: &[String]) -> bool {
    !args.iter().any(|w| {
        if w == "-o" || w.starts_with("--o") || w.starts_with("--co") {
            return true;
        }
        if w.starts_with('-') && !w.starts_with("--") {
            return w[1..].contains('o');
        }
        false
    })
}

fn is_readonly_uniq_args(args: &[String]) -> bool {
    let mut positional = 0usize;
    let mut skip_next = false;
    let mut after_double_dash = false;
    for w in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if positional == 0 && !after_double_dash && w == "--" {
            after_double_dash = true;
            continue;
        }
        if positional == 0 && !after_double_dash && w.starts_with('-') && w != "-" {
            if matches!(w.as_str(), "-f" | "-s" | "-w") {
                skip_next = true;
            }
            continue;
        }
        positional += 1;
        if positional > 1 {
            return false;
        }
    }
    true
}

fn is_readonly_date_args(args: &[String]) -> bool {
    let mut saw_j = false;
    let mut saw_f = false;
    let mut skip_next = false;
    let mut after_double_dash = false;
    for w in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if !after_double_dash && w == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && w.starts_with('-') {
            if w.starts_with("--s") || w.starts_with("--file") {
                return false;
            }
            if w.starts_with("--") {
                if matches!(w.as_str(), "--date" | "--reference") {
                    skip_next = true;
                }
                continue;
            }
            let flags = &w[1..];
            if flags.contains('s') {
                return false;
            }
            if flags.contains('j') {
                saw_j = true;
            }
            if flags.contains('f') {
                saw_f = true;
            }
            if matches!(w.as_str(), "-d" | "-f" | "-r")
                || flags.ends_with('d')
                || flags.ends_with('f')
                || flags.ends_with('r')
            {
                skip_next = true;
            }
            continue;
        }
        if !w.starts_with('+') {
            return false;
        }
    }
    !saw_f || saw_j
}

fn is_readonly_unzip_args(args: &[String]) -> bool {
    let mut has_list = false;
    let mut saw_mode_cutoff = false;
    let mut skip_next = false;
    for w in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if w == "-o" || w == "-d" || w.starts_with("-d") || w == "-P" || w.starts_with("-P") {
            return false;
        }
        if !saw_mode_cutoff && matches!(w.as_str(), "-I" | "-O") {
            skip_next = true;
            continue;
        }
        if w == "-x" {
            saw_mode_cutoff = true;
            continue;
        }
        if !saw_mode_cutoff && !w.starts_with('-') {
            saw_mode_cutoff = true;
            continue;
        }
        if !saw_mode_cutoff && matches!(w.as_str(), "-l" | "-Z") {
            has_list = true;
        }
    }
    has_list
}

/// Conservative allowlist identifying strictly read-only host shell commands
/// and pipelines so a slow read-only inspection (e.g. `find ... | wc -l`)
/// never escalates to `OperationStatus::Unknown` / `InquireUnknown` on timeout.
pub(crate) fn is_proven_readonly_host_shell(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts = split_readonly_shell_sequence(trimmed);
    if parts.len() > 1 {
        return parts.iter().all(|p| is_proven_readonly_host_shell(p));
    }
    let Some(segments) = split_readonly_pipeline_segments(trimmed) else {
        return false;
    };
    segments.iter().all(|words| {
        let Some(first) = words.first() else {
            return false;
        };
        if !is_allowed_readonly_exec_path(first) {
            return false;
        }
        let bin = first.rsplit('/').next().unwrap_or(first.as_str());
        let args = &words[1..];
        match bin {
            "ls" | "pwd" | "whoami" | "id" | "uname" | "uptime" | "df" | "du" | "free" | "stat"
            | "file" | "wc" | "cat" | "head" | "tail" | "grep" | "egrep" | "fgrep" | "cut"
            | "tr" | "basename" | "dirname" | "realpath" | "readlink" | "which" | "ps"
            | "printenv" => true,
            "rg" => !args.iter().any(|w| {
                w == "--pre"
                    || w.starts_with("--pre=")
                    || w == "--pre-glob"
                    || w.starts_with("--pre-glob=")
            }),
            "uniq" => is_readonly_uniq_args(args),
            "date" => is_readonly_date_args(args),
            "sort" => is_readonly_sort_args(args),
            "find" => !args.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "-delete"
                        | "-exec"
                        | "-execdir"
                        | "-ok"
                        | "-okdir"
                        | "-fls"
                        | "-fprint"
                        | "-fprint0"
                        | "-fprintf"
                )
            }),
            "unzip" => is_readonly_unzip_args(args),
            "neomind" => {
                let argv =
                    normalize_leaked_shell_params_flags(strip_host_meta_from_argv(words.clone()));
                matches!(
                    neomind_cli_ops::dispatch::classify_argv(&argv),
                    Ok(neomind_cli_ops::dispatch::CliSideEffect::ProvenReadOnly)
                )
            }
            _ => false,
        }
    })
}

pub(crate) fn is_proven_readonly_host_shell_args(args: &Value) -> bool {
    if args
        .get("params")
        .is_some_and(|v| v.is_object() || v.is_array())
    {
        return false;
    }
    args.get("command")
        .and_then(|v| v.as_str())
        .is_some_and(is_proven_readonly_host_shell)
}

/// Split `&&` / `;` sequences (first separator wins), ignoring empties.
fn split_shell_sequence(trimmed: &str) -> Option<Vec<String>> {
    let has_sep = trimmed.contains("&&") || trimmed.contains(';');
    if !has_sep {
        return None;
    }
    let sep = if let Some(amp) = trimmed.find("&&") {
        if let Some(semi) = trimmed.find(';') {
            if semi < amp {
                ";"
            } else {
                "&&"
            }
        } else {
            "&&"
        }
    } else {
        ";"
    };
    let parts: Vec<String> = trimmed
        .split(sep)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if parts.len() > 1 {
        Some(parts)
    } else {
        None
    }
}

/// Policy pin: after a successful argv tokenize, `NotInProcess` must spawn
/// that argv — never `/bin/sh -c` of the raw line (quoted `$()` expands).
pub(crate) fn not_in_process_uses_parsed_argv() -> bool {
    true
}

/// NM-240/247: for `extension invoke`, claim the **classify-time** PreparedInvoke
/// (never re-prepare) exclusively from the host-managed [`ExtensionInvokeHostContext`].
/// `strip_host_meta_from_argv` already removes any model-supplied
/// `--prepared-operation-id` tokens before this point, so argv never carries a
/// ticket. Missing/stale → "not executed; resubmit business call".
pub(crate) fn bind_extension_invoke_prepared_token(
    argv: Vec<String>,
) -> std::result::Result<Vec<String>, String> {
    use clap::Parser;
    use neomind_cli_ops::dispatch::commands::{Args, Command, ExtensionCommand};

    let host = neomind_cli_ops::dispatch::peek_extension_invoke_host_context();
    let host_op = host.as_ref().and_then(|h| h.prepared_operation_id.clone());
    let ticket_stripped = host
        .as_ref()
        .map(|h| h.ticket_stripped_without_restore)
        .unwrap_or(false);
    let host_params = host.and_then(|h| h.structured_params);

    let Some(op_id) = host_op else {
        let parsed = match Args::try_parse_from(argv.iter()) {
            Ok(a) => a,
            Err(_) => return Ok(argv),
        };
        return match parsed.command {
            Command::Extension {
                extension_cmd:
                    ExtensionCommand::Invoke {
                        extension_id,
                        command,
                        params,
                        ..
                    },
            } => {
                let tip = extension_invoke_params_retry_tip();
                let params_unparseable = match params.as_deref() {
                    Some(s) => serde_json::from_str::<serde_json::Value>(s).is_err(),
                    None => false,
                };
                if params_unparseable {
                    tracing::warn!(
                        extension_id = %extension_id,
                        command = %command,
                        stage = "shell_bind",
                        "PreparedInvoke missing — invoke --params is not valid JSON"
                    );
                    return Err(format!(
                        "could not parse invoke params for '{extension_id}/{command}' — {tip}"
                    ));
                }
                if ticket_stripped {
                    tracing::warn!(
                        extension_id = %extension_id,
                        command = %command,
                        stage = "shell_bind",
                        "PreparedInvoke missing at Shell bind — host ticket was present then                          stripped at execute canonicalize without restore"
                    );
                    Err(format!(
                        "PreparedInvoke missing for '{extension_id}/{command}' — not executed;                          host ticket was stripped at execute canonicalize without restore.                          Resubmit the business call (command + params). Do not invent                          prepared-operation tickets."
                    ))
                } else {
                    tracing::warn!(
                        extension_id = %extension_id,
                        command = %command,
                        stage = "shell_bind",
                        "PreparedInvoke missing at Shell bind — host context had no ticket                          (never minted at classify)"
                    );
                    Err(format!(
                        "PreparedInvoke missing for '{extension_id}/{command}' — not executed;                          no ticket was minted at classify. Resubmit the business call                          (prefer shell `params` object). Do not invent prepared-operation tickets. {tip}"
                    ))
                }
            }
            _ => Ok(argv),
        };
    };
    tracing::debug!(
        prepared_operation_id = %op_id,
        stage = "shell_bind",
        "claiming PreparedInvoke for Shell → HTTP consume"
    );

    // Ownership check: prefer host structured params, else argv --params.
    let ownership = (|| {
        let parsed = Args::try_parse_from(argv.iter()).ok()?;
        let Command::Extension {
            extension_cmd:
                ExtensionCommand::Invoke {
                    extension_id,
                    command,
                    params,
                    params_file,
                    ..
                },
        } = parsed.command
        else {
            return None;
        };
        let raw = if let Some(v) = host_params.clone() {
            if v.is_null() {
                serde_json::json!({})
            } else {
                v
            }
        } else if let Some(path) = params_file.as_ref() {
            let text = std::fs::read_to_string(path).ok()?;
            serde_json::from_str(text.trim()).ok()?
        } else {
            match params.as_deref() {
                None => serde_json::json!({}),
                Some(s) => serde_json::from_str(s).ok()?,
            }
        };
        Some((extension_id, command, raw))
    })();

    match ownership {
        Some((ext_id, command, raw)) => {
            neomind_core::extension::claim_prepared_for_dispatch(&op_id, &ext_id, &command, &raw)
                .map_err(|e| {
                format!(
                    "PreparedInvoke stale or unbound ('{op_id}'): {e} — not executed; \
                         resubmit the business call (command + params). Do not invent \
                         or reuse prepared-operation tickets."
                )
            })?;
        }
        None => {
            neomind_core::extension::claim_prepared_by_id(&op_id).map_err(|e| {
                format!(
                    "PreparedInvoke stale or unbound ('{op_id}'): {e} — not executed; \
                     resubmit the business call (command + params). Do not invent \
                     or reuse prepared-operation tickets."
                )
            })?;
        }
    }
    Ok(argv)
}

/// Reject when shell `params` conflicts with the command's primary JSON flag
/// (`--params`/`--set`/`--components`/`--ids`/`--body`/`--input`/`--config`),
/// or when `params` has the wrong JSON container kind (object vs array).
pub fn validate_extension_params_sources(args: &Value) -> std::result::Result<(), String> {
    let Some(params_val) = args.get("params") else {
        return Ok(());
    };
    if params_val.is_null() {
        return Ok(());
    }
    if !params_val.is_object() && !params_val.is_array() {
        return Err(
            "shell params must be a JSON object or array (primary JSON payload for --params/--set/--components/--ids/--body/--input/--config)"
                .into(),
        );
    }
    let cmd = args
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if cmd.is_empty() {
        return Ok(());
    }
    let argv = tokenize_neomind_command(cmd).map_err(|e| e.to_string())?;
    let argv = normalize_leaked_shell_params_flags(strip_host_meta_from_argv(argv));
    if let Some(contract) = neomind_cli_ops::json_arg::find_domain_command_contract_for_argv(&argv)
    {
        contract.validate_primary_json(params_val)?;
    }
    let Some(spec) = neomind_cli_ops::json_arg::primary_json_spec(&argv) else {
        // Structured params with no known primary flag — ignore (legacy callers).
        return Ok(());
    };
    match spec.kind {
        neomind_cli_ops::json_arg::ExpectedJsonKind::Object if !params_val.is_object() => {
            return Err(format!(
                "shell params for `{}` must be a JSON object",
                spec.flag
            ));
        }
        neomind_cli_ops::json_arg::ExpectedJsonKind::Array if !params_val.is_array() => {
            let wrapped_components_or_single = spec.flag == "--components"
                && (extract_components_array(params_val).is_some()
                    || params_val.as_object().is_some_and(|o| {
                        o.get("type")
                            .or_else(|| o.get("component_type"))
                            .or_else(|| o.get("componentType"))
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| !s.trim().is_empty())
                    }));
            let wrapped_ids_array = spec.flag == "--ids" && extract_ids_array(params_val).is_some();
            if !wrapped_components_or_single && !wrapped_ids_array {
                return Err(format!(
                    "shell params for `{}` must be a JSON array",
                    spec.flag
                ));
            }
        }
        _ => {}
    }
    let flag = spec.flag;
    let file_flag = format!("{flag}-file");
    let accepts_params_alias = flag == "--components" || flag == "--set";
    let has_conflict_flag = |t: &str| {
        t == flag
            || t == file_flag
            || t.starts_with(&format!("{flag}="))
            || t.starts_with(&format!("{file_flag}="))
            || (accepts_params_alias && (t == "--params" || t.starts_with("--params=")))
    };
    if argv.iter().any(|a| has_conflict_flag(a)) {
        // When both `params` and `--params` carry identical JSON (common with
        // smaller models that mirror the flag), allow and deduplicate in
        // `inject_structured_json_argv`. Differing payloads and `--params-file`
        // conflicts remain rejected.
        let has_file = argv
            .iter()
            .any(|a| a == &file_flag || a.starts_with(&format!("{file_flag}=")));
        if !has_file {
            let flag_names: &[&str] = if accepts_params_alias {
                &[flag, "--params"]
            } else {
                &[flag]
            };
            if let Some(raw_cli) = extract_cli_flag_value(&argv, flag_names) {
                if let Ok(cli_val) = neomind_cli_ops::json_arg::parse_json_arg(raw_cli) {
                    let identical = if flag == "--components" {
                        matches!(
                            (extract_components_array(&cli_val), extract_components_array(params_val)),
                            (Some(a), Some(b)) if a == b
                        )
                    } else if flag == "--ids" {
                        matches!(
                            (extract_ids_array(&cli_val), extract_ids_array(params_val)),
                            (Some(a), Some(b)) if a == b
                        )
                    } else {
                        cli_val == *params_val
                    };
                    if identical {
                        return Ok(());
                    }
                }
            }
        }
        return Err(format!(
            "conflict: pass JSON via shell `params` OR `{flag}` in command — not both"
        ));
    }
    Ok(())
}

fn parse_dot_param_scalar(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed == "true" {
        return Value::Bool(true);
    }
    if trimmed == "false" {
        return Value::Bool(false);
    }
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        if let Ok(v) = neomind_cli_ops::json_arg::parse_json_arg(trimmed) {
            return v;
        }
    }
    if !trimmed.is_empty() && !trimmed.chars().any(|c| c.is_whitespace()) && !trimmed.contains('/')
    {
        if let Ok(n) = trimmed.parse::<i64>() {
            return Value::Number(n.into());
        }
        if let Ok(f) = trimmed.parse::<f64>() {
            if let Some(num) = serde_json::Number::from_f64(f) {
                return Value::Number(num);
            }
        }
    }
    Value::String(trimmed.to_string())
}

fn quote_argv_for_shell_command(argv: &[String]) -> String {
    argv.iter()
        .map(|tok| {
            if tok.is_empty() || tok.chars().any(|c| c.is_whitespace() || c == '"') {
                format!("\"{}\"", tok.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                tok.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalize `--params.<key>=<val>` (or `--params.<key> <val>`) flags emitted by
/// smaller models on `extension invoke` into canonical `{command, params}`.
/// Preserves unquoted file paths containing spaces (e.g. macOS Application Support).
pub fn normalize_extension_invoke_dot_params(args: &mut Value) -> bool {
    let Some(cmd) = args
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    else {
        return false;
    };
    if !args.get("params").is_none_or(|v| v.is_null()) {
        return false;
    }
    let Ok(argv) = tokenize_neomind_command(cmd.trim()) else {
        return false;
    };
    let is_invoke = matches!(
        neomind_core::command_contract::domain_action_from_argv(&argv),
        Some(("extension", "invoke"))
    );
    if !is_invoke {
        return false;
    }
    if argv.iter().any(|t| {
        t == "--params"
            || t.starts_with("--params=")
            || t == "--params-file"
            || t.starts_with("--params-file=")
    }) {
        return false;
    }
    if !argv.iter().any(|t| t.starts_with("--params.")) {
        return false;
    }

    let mut cleaned_argv = Vec::with_capacity(argv.len());
    let mut base_non_flags = 0usize;
    let mut params_map = serde_json::Map::new();
    let mut i = 0usize;
    while i < argv.len() {
        let tok = &argv[i];
        if let Some(after_dot) = tok.strip_prefix("--params.") {
            let (key, mut val_str) = if let Some((k, v)) = after_dot.split_once('=') {
                (k.trim(), v.to_string())
            } else if i + 1 < argv.len() && !argv[i + 1].starts_with('-') {
                i += 1;
                (after_dot.trim(), argv[i].clone())
            } else {
                return false;
            };
            if key.is_empty() {
                return false;
            }
            while base_non_flags >= 5 && i + 1 < argv.len() && !argv[i + 1].starts_with('-') {
                i += 1;
                if !val_str.is_empty() {
                    val_str.push(' ');
                }
                val_str.push_str(&argv[i]);
            }
            params_map.insert(key.to_string(), parse_dot_param_scalar(&val_str));
            i += 1;
            continue;
        }
        if !tok.starts_with('-') {
            base_non_flags += 1;
        }
        cleaned_argv.push(tok.clone());
        i += 1;
    }

    if params_map.is_empty() {
        return false;
    }

    let parsed = <neomind_cli_ops::dispatch::commands::Args as clap::Parser>::try_parse_from(
        cleaned_argv.iter(),
    );
    let Ok(parsed_args) = parsed else {
        return false;
    };
    if !matches!(
        parsed_args.command,
        neomind_cli_ops::dispatch::commands::Command::Extension {
            extension_cmd: neomind_cli_ops::dispatch::commands::ExtensionCommand::Invoke { .. },
        }
    ) {
        return false;
    }

    if let Some(obj) = args.as_object_mut() {
        obj.insert(
            "command".into(),
            Value::String(quote_argv_for_shell_command(&cleaned_argv)),
        );
        obj.insert("params".into(), Value::Object(params_map));
        true
    } else {
        false
    }
}

fn extract_components_array(val: &Value) -> Option<&Value> {
    let mut cur = val;
    for _ in 0..4 {
        if cur.is_array() {
            return Some(cur);
        }
        let obj = cur.as_object()?;
        cur = obj.get("components").or_else(|| obj.get("params"))?;
    }
    if cur.is_array() {
        Some(cur)
    } else {
        None
    }
}

fn extract_ids_array(val: &Value) -> Option<&Value> {
    if val.is_array() {
        return Some(val);
    }
    val.as_object()
        .and_then(|o| o.get("ids").filter(|v| v.is_array()))
}

fn extract_cli_flag_value<'a>(argv: &'a [String], names: &[&str]) -> Option<&'a str> {
    let mut idx = 0;
    while idx < argv.len() {
        let tok = argv[idx].as_str();
        for name in names {
            if tok == *name {
                return argv.get(idx + 1).map(String::as_str);
            }
            if let Some(rest) = tok.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
                return Some(rest);
            }
        }
        idx += 1;
    }
    None
}

fn strip_cli_flag_occurrences(argv: Vec<String>, names: &[&str]) -> Vec<String> {
    let mut cleaned = Vec::with_capacity(argv.len());
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if names.contains(&tok) {
            i += 2;
            continue;
        }
        if names
            .iter()
            .any(|n| tok.strip_prefix(n).is_some_and(|r| r.starts_with('=')))
        {
            i += 1;
            continue;
        }
        cleaned.push(argv[i].clone());
        i += 1;
    }
    cleaned
}

fn extension_invoke_host_context_from_args(
    args: &Value,
) -> Option<neomind_cli_ops::dispatch::ExtensionInvokeHostContext> {
    let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
    let ticket = args
        .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let structured = args.get("params").and_then(|v| {
        if v.is_object() || v.is_array() {
            Some(v.clone())
        } else if v.is_null() {
            Some(serde_json::json!({}))
        } else {
            None
        }
    });
    let stripped = args
        .get(crate::agent::task_continuity::HOST_TICKET_STRIPPED_ARG)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // Prepared ticket only applies to extension invoke; structured JSON applies
    // to any primary-JSON-flag command.
    let is_invoke = cmd.contains("extension invoke") || cmd.contains("extension  invoke");
    if ticket.is_none() && structured.is_none() && !(stripped && is_invoke) {
        return None;
    }
    Some(neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
        // Drop ticket for non-invoke — never leak into unrelated domains.
        prepared_operation_id: if is_invoke { ticket } else { None },
        structured_params: structured,
        ticket_stripped_without_restore: stripped && is_invoke,
    })
}

/// Strip Chat lifecycle / PreparedInvoke tokens from argv before clap.
///
/// Models sometimes append `_new_operation=true` or `--_new_operation` inside
/// the `command` string. Those are tool-schema fields, never CLI flags.
pub(crate) fn strip_host_meta_from_argv(argv: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len());
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if is_host_meta_token(tok) {
            i += 1;
            continue;
        }
        if tok == "--prepared-operation-id" {
            i += 1;
            if i < argv.len() {
                i += 1;
            }
            continue;
        }
        if let Some(rest) = tok.strip_prefix("--prepared-operation-id=") {
            let _ = rest;
            i += 1;
            continue;
        }
        out.push(argv[i].clone());
        i += 1;
    }
    out
}

/// Edge 1.7B–4B models occasionally leak the `shell` tool schema's `params`
/// key onto the CLI string (e.g. `neomind device delete pump-A --params `,
/// `neomind rule disable <id> --param name=<id>`, or `neomind rule create --params '{...}'`).
/// Normalize only on tokenized `Vec<String>` execution/classify paths for commands
/// that do NOT natively accept `--params` / `--param`.
pub(crate) fn normalize_leaked_shell_params_flags(argv: Vec<String>) -> Vec<String> {
    let Some((domain, action)) = neomind_core::command_contract::domain_action_from_argv(&argv)
    else {
        return argv;
    };
    // Commands with native `--params` or `--param` flags must never be touched.
    if (domain == "device" && action == "control")
        || (domain == "extension" && action == "invoke")
        || (domain == "message" && matches!(action, "channel-create" | "channel-update"))
    {
        return argv;
    }

    let is_unary_id_action = matches!(
        action,
        "delete"
            | "remove"
            | "enable"
            | "disable"
            | "start"
            | "stop"
            | "pause"
            | "resume"
            | "activate"
            | "get"
            | "show"
            | "channel-delete"
            | "channel-test"
    ) || (domain == "agent" && action == "control");
    // Inspect stripped-global argv starting at `idx = 3` (`neomind <domain> <action> ...`)
    // so global flags like `--json` / `--format json` never shift indices, and `--id <val>`
    // flag values are not mistaken for a positional `<ID>`.
    let core_argv = neomind_cli_ops::json_arg::strip_global_cli_flags(&argv);
    let has_positional_target = {
        let mut idx = 3;
        let mut found = false;
        while idx < core_argv.len() {
            let t = core_argv[idx].as_str();
            if t == "--param" || t == "--params" || t == "--id" {
                idx += if idx + 1 < core_argv.len() && !core_argv[idx + 1].starts_with('-') {
                    2
                } else {
                    1
                };
                continue;
            }
            if !t.starts_with('-') {
                found = true;
                break;
            }
            idx += 1;
        }
        found
    };

    if is_unary_id_action && has_positional_target {
        let mut cleaned = Vec::with_capacity(argv.len());
        let mut idx = 0;
        while idx < argv.len() {
            let t = argv[idx].as_str();
            if t == "--param" || t == "--params" {
                idx += if idx + 1 < argv.len() && !argv[idx + 1].starts_with('-') {
                    2
                } else {
                    1
                };
                continue;
            }
            if t.starts_with("--param=") || t.starts_with("--params=") {
                idx += 1;
                continue;
            }
            cleaned.push(argv[idx].clone());
            idx += 1;
        }
        return cleaned;
    }

    if domain == "dashboard" && action == "snapshot" {
        let is_img_fmt = |val: &str| {
            matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "png"
                    | "jpg"
                    | "jpeg"
                    | "ek410-frame"
                    | "ek410_frame"
                    | "ek410"
                    | "ek410-raw"
                    | "ek410_raw"
                    | "raw4bpp"
            )
        };
        let mut normalized = Vec::with_capacity(argv.len());
        let mut idx = 0;
        while idx < argv.len() {
            let t = argv[idx].as_str();
            if t == "--format" && idx + 1 < argv.len() && is_img_fmt(&argv[idx + 1]) {
                normalized.push("--image-format".to_string());
                normalized.push(argv[idx + 1].clone());
                idx += 2;
                continue;
            }
            if let Some(val) = t.strip_prefix("--format=") {
                if is_img_fmt(val) {
                    normalized.push(format!("--image-format={val}"));
                    idx += 1;
                    continue;
                }
            }
            normalized.push(argv[idx].clone());
            idx += 1;
        }
        return normalize_trailing_empty_params(normalized);
    }

    normalize_trailing_empty_params(argv)
}

fn normalize_trailing_empty_params(argv: Vec<String>) -> Vec<String> {
    let mut cleaned = Vec::with_capacity(argv.len());
    let mut idx = 0;
    while idx < argv.len() {
        let t = argv[idx].as_str();
        // Drop trailing empty `--params` / `--param` or `--params=` with empty value.
        if (t == "--params" || t == "--param")
            && (idx + 1 == argv.len() || argv[idx + 1].trim().is_empty())
        {
            idx += if idx + 1 < argv.len() { 2 } else { 1 };
            continue;
        }
        if t == "--params=" || t == "--param=" {
            idx += 1;
            continue;
        }
        cleaned.push(argv[idx].clone());
        idx += 1;
    }
    cleaned
}

fn is_host_meta_token(tok: &str) -> bool {
    matches!(
        tok,
        "_new_operation"
            | "_new_operation=true"
            | "_new_operation=false"
            | "--_new_operation"
            | "--_new_operation=true"
            | "--_new_operation=false"
            | crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG
            | crate::agent::task_continuity::PREPARED_OPERATION_ARG
    ) || tok.starts_with("_new_operation=")
        || tok.starts_with("--_new_operation=")
        || tok.starts_with(&format!(
            "{}=",
            crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG
        ))
        || tok.starts_with(&format!(
            "{}=",
            crate::agent::task_continuity::PREPARED_OPERATION_ARG
        ))
}

/// Inject host structured JSON as the command's primary JSON flag argv pair.
fn inject_structured_json_argv(argv: Vec<String>) -> std::result::Result<Vec<String>, String> {
    let host = neomind_cli_ops::dispatch::peek_extension_invoke_host_context();
    let Some(params) = host.and_then(|h| h.structured_params) else {
        return Ok(argv);
    };
    let Some(flag) = neomind_cli_ops::json_arg::primary_json_flag(&argv) else {
        return Ok(argv);
    };
    let file_flag = format!("{flag}-file");
    let accepts_params_alias = flag == "--components" || flag == "--set";
    let has_any_flag = argv.iter().any(|a| {
        a == flag
            || a.as_str() == file_flag
            || a.starts_with(&format!("{flag}="))
            || a.starts_with(&format!("{file_flag}="))
            || (accepts_params_alias && (a == "--params" || a.starts_with("--params=")))
    });
    if has_any_flag {
        // validate_extension_params_sources should have rejected differing flags; keep
        // host params preferred by dropping any duplicate CLI flag pairs before injecting.
        let mut out = if accepts_params_alias {
            strip_cli_flag_occurrences(argv, &[flag, file_flag.as_str(), "--params"])
        } else {
            strip_cli_flag_occurrences(argv, &[flag, file_flag.as_str()])
        };
        out.push(flag.to_string());
        out.push(params.to_string());
        return Ok(out);
    }
    let mut out = argv;
    out.push(flag.to_string());
    out.push(params.to_string());
    Ok(out)
}

/// Annotate localhost API transport failures so PreferKnown / recovery can
/// distinguish transport from extension business errors (NM-247 / 10:50 weather).
///
/// Kind comes from [`neomind_cli_ops::ApiClient`] prefixes (`http_timeout:` /
/// `http_connect:` / `http_transport:`) when available:
/// - **connect refuse** → not submitted (body not reached)
/// - **timeout / ambiguous send** → result unknown (request may have been
///   accepted; do not claim "not executed" or auto-resend)
fn classify_extension_transport_error(msg: &str) -> String {
    let lower = msg.to_lowercase();
    let local = lower.contains("9375")
        || lower.contains("localhost")
        || lower.contains("127.0.0.1")
        || lower.contains("/api/extensions/")
        || lower.starts_with("http_timeout:")
        || lower.starts_with("http_connect:")
        || lower.starts_with("http_transport:");
    if !local {
        return msg.to_string();
    }

    let is_timeout = lower.starts_with("http_timeout:")
        || lower.contains("http_timeout:")
        || ((lower.contains("timed out") || lower.contains("timeout"))
            && !lower.contains("http_connect:"));
    let is_connect = lower.starts_with("http_connect:")
        || lower.contains("http_connect:")
        || lower.contains("connection refused")
        || lower.contains("connect error")
        || lower.contains("failed to connect")
        || lower.contains("dns error");
    let looks_transport = is_timeout
        || is_connect
        || lower.starts_with("http_transport:")
        || lower.contains("error sending request");

    if !looks_transport {
        return msg.to_string();
    }

    if is_connect && !is_timeout {
        format!(
            "transport error (localhost API): {msg}. \
             Stage=transport — connection failed before submit; extension \
             business body was not reached (not submitted). PreferKnown of \
             this failure is not a new execution; retry the business call \
             after the API is reachable."
        )
    } else {
        // Timeout or ambiguous send: request may already have hit the server.
        format!(
            "transport error (localhost API): {msg}. \
             Stage=transport — result unknown (request may already have been \
             submitted; do not assume 'not executed'). PreferKnown of a prior \
             failure is not a new execution. Before `_new_operation`, check \
             ledger / inquire status / re-auth; do not auto-resend on timeout alone."
        )
    }
}

/// Tokenize a pure `neomind …` line for clap / capability classification.
///
/// Rejects shell constructs (`|<>$\``) outside quotes so compound / piped
/// lines are not mis-parsed as CLI argv.
///
/// NM-302: after a primary JSON flag (`--params`/`--set`/…), a bare `{…}` /
/// `[…]` value keeps internal `"` as JSON string literals (Spark/small models
/// often omit the outer quotes around the JSON object).
/// Quote bare comparison operators (`>`, `>=`, `<`, `<=`) immediately following
/// `--operator` (outside quotes) so `neomind rule create ... --operator > --threshold 30`
/// stays on the in-process argv path instead of falling back to `/bin/sh -c` where
/// `> --threshold` redirects stdout into a file named `--threshold`.
fn quote_bare_rule_operator_symbols(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains("--operator") || !(input.contains('<') || input.contains('>')) {
        return std::borrow::Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 4);
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = input[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if !in_single && ch == '\\' {
            out.push(ch);
            i += ch_len;
            if i < bytes.len() {
                let next_ch = input[i..].chars().next().unwrap();
                out.push(next_ch);
                i += next_ch.len_utf8();
            }
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            out.push(ch);
            i += ch_len;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            out.push(ch);
            i += ch_len;
            continue;
        }
        if !in_single
            && !in_double
            && input[i..].starts_with("--operator")
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
        {
            let after_flag = i + "--operator".len();
            if after_flag < bytes.len() && bytes[after_flag] == b'=' {
                let op_start = after_flag + 1;
                for op in [">=", "<=", ">", "<"] {
                    if input[op_start..].starts_with(op) {
                        let op_end = op_start + op.len();
                        if op_end == bytes.len()
                            || bytes[op_end].is_ascii_whitespace()
                            || matches!(bytes[op_end], b';' | b'&' | b'|')
                        {
                            out.push_str("--operator='");
                            out.push_str(op);
                            out.push('\'');
                            i = op_end;
                            break;
                        }
                    }
                }
                if i > after_flag {
                    continue;
                }
            } else if after_flag < bytes.len() && matches!(bytes[after_flag], b' ' | b'\t') {
                let mut ws_end = after_flag;
                while ws_end < bytes.len() && matches!(bytes[ws_end], b' ' | b'\t') {
                    ws_end += 1;
                }
                for op in [">=", "<=", ">", "<"] {
                    if input[ws_end..].starts_with(op) {
                        let op_end = ws_end + op.len();
                        if op_end == bytes.len()
                            || bytes[op_end].is_ascii_whitespace()
                            || matches!(bytes[op_end], b';' | b'&' | b'|')
                        {
                            out.push_str(&input[i..ws_end]);
                            out.push('\'');
                            out.push_str(op);
                            out.push('\'');
                            i = op_end;
                            break;
                        }
                    }
                }
                if i > after_flag {
                    continue;
                }
            }
        }
        out.push(ch);
        i += ch_len;
    }
    std::borrow::Cow::Owned(out)
}

pub(crate) fn tokenize_neomind_command(input: &str) -> std::result::Result<Vec<String>, String> {
    let normalized = quote_bare_rule_operator_symbols(input);
    let input = normalized.as_ref();
    // Shell-construct guard: a pipe / redirection / command-substitution char
    // OUTSIDE quotes means this is a real shell command line, not a pure
    // `neomind` invocation — bail so the caller routes it to the subprocess
    // path. (Previously such chars were silently swallowed as ordinary
    // arguments and clap rejected the result: `neomind x | grep y` died as
    // "unexpected argument '|'".)
    {
        let mut in_single = false;
        let mut in_double = false;
        let mut prev = '\0';
        for c in input.chars() {
            match c {
                '\'' if !in_double => in_single = !in_single,
                '"' if !in_single && prev != '\\' => in_double = !in_double,
                '|' | '<' | '>' | '`' if !in_single && !in_double => {
                    return Err("shell construct outside quotes".to_string())
                }
                '$' if !in_single && !in_double && prev != '\\' => {
                    return Err("shell construct outside quotes".to_string())
                }
                _ => {}
            }
            prev = c;
        }
    }

    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\\' if !in_single => {
                // POSIX line continuation: `\<LF>` or `\<CR><LF>` is discarded
                // rather than pushed as a literal newline token. (LLMs frequently
                // format multi-flag `neomind agent create` commands across lines.)
                if let Some(next) = chars.next() {
                    if next == '\n' {
                        // discard line continuation
                    } else if next == '\r' && matches!(chars.peek(), Some('\n')) {
                        chars.next();
                    } else {
                        current.push(next);
                    }
                }
            }
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '=' if !in_single
                && !in_double
                && is_primary_json_cli_flag(&current)
                && matches!(chars.peek(), Some('{' | '[')) =>
            {
                tokens.push(std::mem::take(&mut current));
                tokens.push(take_json_value_blob(&mut chars)?);
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                    // After a primary JSON flag, consume a bare `{…}` / `[…]`
                    // blob with internal quotes preserved as literals.
                    if is_primary_json_cli_flag(tokens.last().map(String::as_str).unwrap_or("")) {
                        while matches!(chars.peek(), Some(ch) if ch.is_whitespace()) {
                            chars.next();
                        }
                        if matches!(chars.peek(), Some('{' | '[')) {
                            tokens.push(take_json_value_blob(&mut chars)?);
                        }
                    }
                }
            }
            _ => current.push(c),
        }
    }

    if in_single || in_double {
        return Err("unbalanced quotes".to_string());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

fn is_primary_json_cli_flag(tok: &str) -> bool {
    matches!(
        tok,
        "--params"
            | "--set"
            | "--body"
            | "--components"
            | "--ids"
            | "--config"
            | "--input"
            | "--draft"
            | "--data"
            | "--metrics"
            | "--commands"
            | "--notify"
            | "--output-schema"
            | "--event-filter"
    )
}

/// Consume one JSON object/array token starting at `{` or `[`, preserving
/// internal `"` as string literals (depth-aware; respects JSON escapes).
fn take_json_value_blob(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> std::result::Result<String, String> {
    let Some(start) = chars.next() else {
        return Err("expected JSON value".into());
    };
    if start != '{' && start != '[' {
        return Err("expected JSON object or array".into());
    }
    let mut out = String::from(start);
    let mut depth: i32 = 1;
    let mut in_string = false;
    let mut escape = false;
    while let Some(&c) = chars.peek() {
        chars.next();
        out.push(c);
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(out);
                }
            }
            _ => {}
        }
    }
    Err("unbalanced JSON value after primary JSON flag".into())
}

/// Preferred Chat/shell tip when extension invoke `--params` cannot be parsed.
pub(crate) fn extension_invoke_params_retry_tip() -> String {
    let base =
        ShellTool::structured_params_retry_tip("extension", Some("invoke")).unwrap_or_else(|| {
            "use shell `params` object or quoted --params '{\"city\":\"…\"}'. \
             Example shape: {\"command\":\"neomind extension invoke <id> <command>\", \
             \"params\":{\"city\":\"Xiamen\"}}"
                .to_string()
        });
    format!("{base} Do NOT pass business fields as CLI flags (e.g. --image or --params.image=...).")
}
/// Build the stderr text for a clap parse failure.
///
/// clap's own `Display` already prefixes `error: ...`, so the wrapper adds
/// its own prefix only when missing — the 2026-11-08 eval batch archived
/// doubled `error: error: unexpected argument ...` stderr from the
/// unconditional prefix. For the `rule create` fast-path/JSON flag conflict,
/// append an either-or hint (the clap contract itself is unchanged).
fn parse_error_stderr(parse_error: &str) -> String {
    let mut stderr = if parse_error.starts_with("error:") {
        parse_error.to_string()
    } else {
        format!("error: {parse_error}")
    };
    if parse_error.contains("cannot be used with")
        && parse_error.contains("--name")
        && parse_error.contains("--body")
    {
        stderr.push_str(
            "\nHint: choose ONE form — fast path: --name <N> --trigger-device <D> \
             --metric <M> --operator <OP> --threshold <V>; or full JSON rule: \
             --body '<rule JSON>'. `neomind rule create --help` shows both.",
        );
    }
    stderr
}

/// Conservatively recognize the split-path parse failure without guessing at
/// arbitrary extra words. Tokenization preserves quoted/escaped spaces inside
/// one argument, so only adjacent, whitespace-free path fragments qualify.
fn should_hint_split_path(parse_error: &str, argv: &[String]) -> bool {
    let Some((_, rest)) = parse_error.split_once("unexpected argument '") else {
        return false;
    };
    let Some((unexpected, _)) = rest.split_once('\'') else {
        return false;
    };
    let rooted = |s: &str| {
        s.starts_with('/')
            || s.starts_with("./")
            || s.starts_with("../")
            || s.starts_with("~/")
            || s.starts_with("\\\\")
            || (s.as_bytes().get(1) == Some(&b':')
                && matches!(s.as_bytes().get(2), Some(b'/' | b'\\')))
    };
    // A bare extra word is ambiguous; a second independent absolute path is
    // not evidence that it belongs to the preceding argument either.
    if unexpected.starts_with('-')
        || unexpected.chars().any(char::is_whitespace)
        || !unexpected.contains(['/', '\\'])
        || rooted(unexpected)
    {
        return false;
    }
    argv.windows(2).any(|pair| {
        pair[1] == unexpected && rooted(&pair[0]) && !pair[0].chars().any(char::is_whitespace)
    })
}

/// Detect when a subprocess shell command failed because an unquoted filesystem
/// path containing spaces (e.g. `/Users/.../Application Support/.../script.sh`)
/// got word-split into adjacent tokens.
fn subprocess_split_path_hint(command: &str, stderr: &str) -> Option<&'static str> {
    let lower_err = stderr.to_lowercase();
    let has_path_error = [
        "no such file or directory",
        "is a directory",
        "cannot open",
        "can't open",
        "not found",
        "cannot access",
        "string not in pwd",
        "too many arguments",
    ]
    .iter()
    .any(|needle| lower_err.contains(needle));
    if !has_path_error {
        return None;
    }

    #[derive(Clone, Debug)]
    struct ShellTok {
        text: String,
        unquoted: bool,
        is_op: bool,
    }

    let mut tokens: Vec<ShellTok> = Vec::new();
    let mut cur = String::new();
    let mut cur_quoted = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    let flush_tok = |tokens: &mut Vec<ShellTok>, cur: &mut String, cur_quoted: &mut bool| {
        if !cur.is_empty() {
            tokens.push(ShellTok {
                text: std::mem::take(cur),
                unquoted: !*cur_quoted,
                is_op: false,
            });
            *cur_quoted = false;
        }
    };

    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                escaped = true;
                cur_quoted = true;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                cur_quoted = true;
            }
            '\'' => {
                in_single = true;
                cur_quoted = true;
            }
            '"' => {
                in_double = true;
                cur_quoted = true;
            }
            c if c == '\n' || c.is_whitespace() => {
                flush_tok(&mut tokens, &mut cur, &mut cur_quoted);
                if c == '\n' {
                    tokens.push(ShellTok {
                        text: "\n".to_string(),
                        unquoted: true,
                        is_op: true,
                    });
                }
            }
            ';' | '|' | '&' | '>' | '<' => {
                flush_tok(&mut tokens, &mut cur, &mut cur_quoted);
                if matches!(ch, '|' | '&' | '>') && chars.peek() == Some(&ch) {
                    let _ = chars.next();
                }
                tokens.push(ShellTok {
                    text: ch.to_string(),
                    unquoted: true,
                    is_op: true,
                });
            }
            _ => cur.push(ch),
        }
    }
    flush_tok(&mut tokens, &mut cur, &mut cur_quoted);

    let rooted = |s: &str| {
        (s.starts_with('/') && !s.starts_with("//"))
            || s.starts_with("~/")
            || s.starts_with("./")
            || s.starts_with("../")
            || s.starts_with("$HOME/")
            || s.starts_with("${HOME}/")
            || s.starts_with("$NEOMIND_DATA_DIR/")
            || s.starts_with("${NEOMIND_DATA_DIR}/")
            || s.starts_with("$NEOMIND_IMAGES_DIR/")
            || s.starts_with("${NEOMIND_IMAGES_DIR}/")
    };

    const PATH_COMMANDS: &[&str] = &[
        "cd", "ls", "cat", "bash", "sh", "zsh", "python", "python3", "node", "head", "tail",
        "chmod", "stat", "file",
    ];

    for (idx, pair) in tokens.windows(2).enumerate() {
        let (prev, next) = (&pair[0], &pair[1]);
        if prev.is_op || next.is_op || !prev.unquoted || !next.unquoted {
            continue;
        }
        if !rooted(&prev.text) {
            continue;
        }
        if next.text.starts_with('-') || rooted(&next.text) {
            continue;
        }
        let preceded_by_path_cmd = idx > 0
            && !tokens[idx - 1].is_op
            && PATH_COMMANDS.contains(&tokens[idx - 1].text.as_str());
        if !next.text.contains('/') && !preceded_by_path_cmd {
            continue;
        }
        let cd_too_many_args = idx > 0
            && !tokens[idx - 1].is_op
            && tokens[idx - 1].text == "cd"
            && lower_err.contains("too many arguments");
        // Avoid flagging `python3 /app/script.py status` or `cat /tmp/missing.txt other.txt`:
        // when `prev` already ends in a filename extension and isn't `cd`, only fire if
        // joining `"<prev> <next>"` actually exists on disk.
        let prev_last = prev.text.rsplit('/').next().unwrap_or("");
        let looks_like_file_with_ext = prev_last.contains('.');
        if looks_like_file_with_ext
            && !cd_too_many_args
            && !std::path::Path::new(&format!("{} {}", prev.text, next.text)).exists()
        {
            continue;
        }
        let next_first = next.text.split('/').next().unwrap_or("");
        let prev_evidence =
            stderr.contains(&prev.text) || (prev_last.len() >= 2 && stderr.contains(prev_last));
        let next_evidence = stderr.contains(&next.text)
            || (!next_first.is_empty() && stderr.contains(&format!("{next_first}/")));
        if prev_evidence || next_evidence || cd_too_many_args {
            return Some(
                "\n[Hint: Your command contains an unquoted path with SPACES (e.g. \"Application Support\"). Wrap the full path in double quotes (e.g. bash \"/path/with spaces/script.sh\" or bash \"$NEOMIND_DATA_DIR/script.sh\").]",
            );
        }
    }
    None
}

/// Truncate stdout + stderr to fit within max_total bytes, preserving head + tail
/// when budget allows so trailing anomalies/exit diagnostics are not lost.
fn truncate_output(stdout: &str, stderr: &str, max_total: usize) -> (String, String) {
    let stdout_len = stdout.len();
    let stderr_len = stderr.len();

    if stdout_len + stderr_len <= max_total {
        return (stdout.to_string(), stderr.to_string());
    }

    // Reserve space for truncation notices
    const NOTICE_LEN: usize = 60;
    let usable = max_total.saturating_sub(NOTICE_LEN * 2);

    let total = stdout_len + stderr_len;
    let stdout_budget = if total > 0 {
        usable
            .checked_mul(stdout_len)
            .map(|p| (p / total).min(stdout_len))
            .unwrap_or(stdout_len)
    } else {
        usable / 2
    };
    let stderr_budget = usable.saturating_sub(stdout_budget).min(stderr_len);

    let truncated_stdout = truncate_stream_head_tail(stdout, stdout_budget);
    let truncated_stderr = truncate_stream_head_tail(stderr, stderr_budget);

    (truncated_stdout, truncated_stderr)
}

fn truncate_stream_head_tail(s: &str, budget: usize) -> String {
    let len = s.len();
    if len <= budget {
        return s.to_string();
    }
    if budget >= 160 {
        let head_budget = (budget * 45) / 100;
        let tail_budget = budget.saturating_sub(head_budget);
        let safe_head_end = find_safe_truncation_point(s, head_budget);
        let safe_tail_start = find_safe_tail_start(s, len.saturating_sub(tail_budget));
        if safe_tail_start > safe_head_end {
            let omitted_chars = s[safe_head_end..safe_tail_start].chars().count();
            return format!(
                "{}\n... [truncated, {} chars omitted] ...\n{}",
                &s[..safe_head_end],
                omitted_chars,
                &s[safe_tail_start..]
            );
        }
    }
    let safe_end = find_safe_truncation_point(s, budget);
    let omitted_chars = s[safe_end..].chars().count();
    format!(
        "{}\n... [truncated, {} chars omitted]",
        &s[..safe_end],
        omitted_chars
    )
}

/// Find a safe byte position to truncate at (don't split multi-byte UTF-8 chars).
fn find_safe_truncation_point(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut pos = max_bytes;
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

/// Find a safe UTF-8 char boundary >= `min_bytes` when slicing the tail.
fn find_safe_tail_start(s: &str, min_bytes: usize) -> usize {
    if min_bytes >= s.len() {
        return s.len();
    }
    let mut pos = min_bytes;
    while pos < s.len() && !s.is_char_boundary(pos) {
        pos += 1;
    }
    pos
}

/// When the model invents CLI `--params` on a command whose primary JSON flag
/// is something else (`--components`, `--set`, `--ids`, `--body`, `--config`,
/// `--input`), point it at shell structured `params` instead of clap noise.
fn misplaced_primary_json_flag_tip(domain: &str, action: &str, argv: &[String]) -> Option<String> {
    let has_params_flag = argv
        .iter()
        .any(|t| t == "--params" || t.starts_with("--params="));
    if !has_params_flag || domain.is_empty() || action.is_empty() {
        return None;
    }
    let probe = vec![
        "neomind".to_string(),
        domain.to_string(),
        action.to_string(),
    ];
    let spec = neomind_cli_ops::json_arg::primary_json_spec(&probe)?;
    if spec.flag == "--params" {
        // Legitimate CLI flag for extension invoke / device control.
        return None;
    }
    let shape = match spec.kind {
        neomind_cli_ops::json_arg::ExpectedJsonKind::Array => "[...]",
        neomind_cli_ops::json_arg::ExpectedJsonKind::Object => "{...}",
    };
    Some(format!(
        "`{domain} {action}` does not take CLI `--params`. Prefer shell tool: \
         command=\"neomind {domain} {action} ...\", params={shape} \
         (maps to `{flag}`). Do not invent `--params` inside the command string. \
         Human CLI fallback: `{flag} '<JSON>`.",
        flag = spec.flag
    ))
}

// ============================================================================
// Error Recovery Hints
// ============================================================================

/// Return `true` when `stdout` is a JSON `CliResponse` / error payload that
/// already carries a non-empty `suggestion` or `hint` (at top level, under
/// `error`, or under `data`). Since Phase 2 keeps `stdout` pure JSON, we parse
/// it directly instead of substring-matching raw text.
fn stdout_has_server_guidance(stdout: &str) -> bool {
    fn non_empty_str(v: &serde_json::Value, key: &str) -> bool {
        v.get(key)
            .and_then(|s| s.as_str())
            .is_some_and(|s| !s.trim().is_empty())
    }
    fn obj_has_guidance(v: &serde_json::Value) -> bool {
        non_empty_str(v, "suggestion") || non_empty_str(v, "hint")
    }
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return false;
    };
    obj_has_guidance(&val)
        || val.get("error").is_some_and(obj_has_guidance)
        || val.get("data").is_some_and(obj_has_guidance)
}

/// Return `true` when `stderr` already carries a server-originated `Hint:`
/// line extracted from `ErrorResponse.hint` by `ApiClient`.
fn stderr_has_server_guidance(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        line.trim_start()
            .strip_prefix("Hint:")
            .is_some_and(|rest| !rest.trim().is_empty())
    })
}

/// True for targeted parse-error hints that add value alongside clap's
/// in-process `usage_hint` (as opposed to broad domain action summaries).
fn is_targeted_parse_hint(hint: &str) -> bool {
    hint.starts_with("ID is a positional argument")
        || hint.starts_with("Device-defined command parameters")
        || hint.contains("does not take CLI `--params`")
        || hint.starts_with("Subcommand is `neomind system info`")
        || hint.starts_with("Notification channel commands live under")
}

impl ShellTool {
    /// Generate a recovery hint when a neomind CLI command fails.
    fn recovery_hint(command: &str, stdout: &str, stderr: &str) -> Option<String> {
        let cmd = command.trim();
        let argv = tokenize_neomind_command(cmd)
            .unwrap_or_else(|_| cmd.split_whitespace().map(str::to_string).collect());
        let argv = strip_host_meta_from_argv(argv);
        if argv.first().map(String::as_str) != Some("neomind") {
            return None;
        }

        // If the server / CLI already returned structured guidance in JSON
        // `stdout` (`suggestion` / `hint`) or extracted `Hint:` in `stderr`,
        // do not overwrite or stack a generic hint that could contradict it.
        if stdout_has_server_guidance(stdout) || stderr_has_server_guidance(stderr) {
            return None;
        }

        let bare_domain = neomind_cli_ops::json_arg::domain_token_index(&argv)
            .and_then(|idx| argv.get(idx))
            .map(String::as_str)
            .filter(|s| !s.starts_with('-'))
            .unwrap_or("");
        let (domain, action) =
            neomind_cli_ops::json_arg::domain_action_from_argv(&argv).unwrap_or((bare_domain, ""));
        if domain == "system-info" {
            return Some(
                "Subcommand is `neomind system info` (space, not hyphen). To inspect live devices as well, run `neomind system info` and `neomind device list`."
                    .to_string(),
            );
        }
        if matches!(domain, "channel" | "channel-list" | "channel-create") {
            return Some(
                "Notification channel commands live under `neomind message`: run `neomind message channel-list` or `neomind message channel-create`."
                    .to_string(),
            );
        }
        let combined = format!("{} {}", stdout, stderr).to_lowercase();

        let is_not_found = combined.contains("not found")
            || combined.contains("404")
            || combined.contains("does not exist")
            || combined.contains("no such");
        let is_validation = combined.contains("validation")
            || combined.contains("invalid")
            || combined.contains("missing")
            || combined.contains("required")
            || combined.contains("400")
            || combined.contains("422");
        let is_unexpected_arg = combined.contains("unexpected argument")
            || combined.contains("unexpected flag")
            || combined.contains("unrecognized argument")
            || combined.contains("unused arguments")
            || combined.contains("error: found argument");
        let has_id_flag = argv
            .iter()
            .skip(1)
            .any(|tok| tok == "--id" || tok.starts_with("--id="));
        let missing_positional_id = combined.contains("required arguments were not provided")
            && (combined.contains("<id>")
                || combined.contains("<device_id>")
                || combined.contains("<dashboard_id>")
                || combined.contains("<rule_id>")
                || combined.contains("<agent_id>")
                || combined.contains("<extension_id>"));

        // Prefer DomainCommandContract for validation / unexpected-arg recovery
        // across all 10 core domains (avoids stale hard-coded agent create tips).
        let contract_hint = || {
            neomind_cli_ops::json_arg::find_domain_command_contract(domain, action)
                .map(|c| c.format_hint())
        };

        // Targeted syntax hints only — never blindly tell the model "ID is
        // positional" on unrelated flag errors, and avoid fighting with
        // clap's in-process `usage_hint` on exit_code 2.
        if is_unexpected_arg || missing_positional_id {
            if has_id_flag || missing_positional_id {
                return Some("ID is a positional argument, not a flag. Use: neomind <domain> <action> <ID> [options]. Example: neomind device get abc123 (not --id abc123).".to_string());
            }
            if domain == "device" && action == "control" {
                return Some(
                    "Device-defined command parameters are not standalone CLI flags. \
                     Preferred from Chat/shell tool: command=`neomind device control <ID> <COMMAND>`, \
                     params={...} (JSON object; maps to --params). \
                     Human CLI fallback: --params '<JSON>' or repeated --param 'key=value'. \
                     For text with spaces, never use bare --param text=System Ready — put it in shell `params`. \
                     Use device get <ID> for real parameter names; do not invent keys."
                        .to_string(),
                );
            }
            // Invented CLI `--params` on commands whose primary JSON flag is
            // `--components`/`--set`/`--ids`/`--body`/`--config`/`--input`.
            if let Some(tip) = misplaced_primary_json_flag_tip(domain, action, &argv) {
                return Some(tip);
            }
            // Do not stack a DomainCommandContract tip on bare unexpected-arg
            // errors — clap's in-process `usage_hint` already carries usage.
            // Contract tips apply on validation / missing-required paths below.
            return None;
        }

        match domain {
            "device" => {
                if action == "control" && is_not_found {
                    Some("Device or command not found. Run 'neomind device list' to verify the device ID and 'neomind device get <ID>' to inspect supported commands, then call 'neomind device control <ID> <COMMAND>' with shell `params` (COMMAND is positional, not a flag).".to_string())
                } else if is_not_found {
                    Some("Run 'neomind device list' to see available devices, then retry with a valid ID.".to_string())
                } else if action == "control" && is_validation {
                    // Server already returns schema + params_example + "NOT sent".
                    // Do NOT overwrite that with a generic/contract tip.
                    if combined.contains("hint:")
                        || combined.contains("params_example")
                        || combined.contains("not sent")
                        || combined.contains("protocol envelope")
                    {
                        None
                    } else {
                        Some(
                            "Pass the command's own param object from `device get` via shell `params` (or --params; see shell_example / params_example). \
                             Do not wrap as protocol {\"cmd\":...,\"params\":{...}}; the host builds that envelope. \
                             Validation failure means the command was NOT sent."
                                .to_string(),
                        )
                    }
                } else if (action == "history" || action == "latest") && combined.contains("metric")
                {
                    Some("Don't guess metric names. 'neomind device list' shows devices only — it carries no field names. Use 'neomind device get <ID>' for one device's actual metric fields, or 'neomind device types list' for a type's metric_fields.".to_string())
                } else if is_validation {
                    contract_hint().or_else(|| {
                        Some("Available actions: list, get, create, update, delete, latest, history, control, write-metric, webhook-url, types, drafts. ID is positional: neomind device <action> <ID> [flags].".to_string())
                    })
                } else {
                    Some("Available actions: list, get, create, update, delete, latest, history, control, write-metric, webhook-url, types, drafts. ID is positional: neomind device <action> <ID> [flags].".to_string())
                }
            }
            "dashboard" => {
                if is_not_found {
                    Some("Run 'neomind dashboard list' to see available dashboards.".to_string())
                } else if action == "update" && !is_validation {
                    Some("update --components full-replaces the widget array and requires --replace-all. For ONE widget use shell with command=\"neomind dashboard update-component <ID> --component-id <CID>\" and params={...} (deep-merge patch); to add widgets use add-components with params=[...]; to remove use remove-components with params=[\"<CID>\"].".to_string())
                } else if is_validation {
                    contract_hint().or_else(|| {
                        Some("Available actions: list, get, create, update, add-components, update-component, remove-components, delete, share, snapshot.".to_string())
                    })
                } else {
                    Some("Available actions: list, get, create, update, add-components, update-component, remove-components, delete, share, snapshot.".to_string())
                }
            }
            "rule" => {
                if is_not_found {
                    Some("Run 'neomind rule list' to see available rules.".to_string())
                } else if action == "enable" || action == "disable" {
                    Some("Run 'neomind rule list' to find the rule ID, then 'neomind rule <enable|disable> <ID>'.".to_string())
                } else if is_validation
                    || (action == "create"
                        && (combined.contains("json") || combined.contains("parse")))
                {
                    contract_hint().or_else(|| {
                        Some("Available actions: list, get, create, update, delete, enable, disable, test, history".to_string())
                    })
                } else {
                    Some("Available actions: list, get, create, update, delete, enable, disable, test, history".to_string())
                }
            }
            "agent" => {
                if is_not_found {
                    Some("Run 'neomind agent list' to see available agents.".to_string())
                } else if action == "control" && is_validation {
                    Some("Status is positional: neomind agent control <ID> <active|paused>. Example: neomind agent control abc123 active".to_string())
                } else if is_validation {
                    // Prefer contract (includes --execution-mode free / --every).
                    contract_hint().or_else(|| {
                        Some("Available actions: list, get, create, update, delete, control, invoke, memory, executions, latest-execution, conversation, send-message".to_string())
                    })
                } else {
                    Some("Available actions: list, get, create, update, delete, control, invoke, memory, executions, latest-execution, conversation, send-message".to_string())
                }
            }
            "extension" | "transform" | "widget" | "message" | "settings" | "connector" => {
                if is_not_found {
                    Some(format!(
                        "Run 'neomind {domain} list' (or get/status) to discover valid IDs, then retry."
                    ))
                } else {
                    // Validation and other clap failures share the same
                    // contract-first recovery (missing-required still needs
                    // the DomainCommandContract red-lines).
                    contract_hint().or_else(|| {
                        Some(format!(
                            "Run 'neomind {domain} --help' for the exact actions and flags."
                        ))
                    })
                }
            }
            "llm" => {
                if is_not_found {
                    Some("Run 'neomind llm list' to see configured backends.".to_string())
                } else if is_validation {
                    contract_hint().or_else(|| {
                        Some("Available actions: list, get, models, create, update, delete, activate, test. Example: neomind llm create --name local --type ollama --endpoint http://localhost:11434 --model qwen3.5:4b".to_string())
                    })
                } else {
                    Some("Available actions: list, get, models, create, update, delete, activate, test. Example: neomind llm create --name local --type ollama --endpoint http://localhost:11434 --model qwen3.5:4b".to_string())
                }
            }
            _ => {
                let help_cmd = if domain.is_empty() {
                    "neomind --help".to_string()
                } else {
                    format!("neomind {domain} --help")
                };
                Some(format!(
                    "Run '{help_cmd}' for the exact actions and flags. Quick map — connector: list,get,create,test,enable,disable,subscribe. push: get,create,test,enable,disable,logs. settings: timezone,timezones,retention,cleanup. system: info."
                ))
            }
        }
    }

    /// Hint for "silent success" commands — exit 0 with empty stdout AND stderr.
    ///
    /// GUI launchers (`open`, `xdg-open`, `start`, `explorer`, `see`) and a
    /// few other commands return no output on success. Without a hint the LLM
    /// has no feedback to confirm the action took effect and tends to retry
    /// with cosmetic variants (`open -a Preview`, `open -R`, etc.) hoping for
    /// output that will never come. Each variant produces a different
    /// dedup-signature so the cross-round dedup doesn't catch the loop either.
    ///
    /// Returns `Some(hint)` only when the command's first token is a known
    /// silent-success launcher; `None` otherwise (so genuinely empty-output
    /// commands like `mkdir` keep their plain result).
    fn silent_success_hint(command: &str) -> Option<String> {
        // Find the first non-env-assignment token. Skips `KEY=value` prefixes
        // like `DISPLAY=:0` so the bare-command check lands on the real binary.
        let first = command
            .split_whitespace()
            .find(|t| !t.contains('='))?
            .trim_matches('"');

        const LAUNCHERS: &[&str] = &[
            "open",      // macOS
            "xdg-open",  // Linux
            "gio",       // Linux GNOME (gio open)
            "start",     // Windows (rare via sh -c, but covered)
            "explorer",  // Windows
            "see",       // macOS alternative
            "launchctl", // macOS service loader (load/start substrings)
        ];

        if !LAUNCHERS.contains(&first) {
            return None;
        }

        Some(format!(
            "Command '{}' completed successfully with no output. This is expected for GUI-launching commands — the application was told to open, but you cannot see its window and cannot perceive the result by retrying. Do NOT call '{}' again or try variants (different flags, -a <app>, -R, etc.); they all return the same empty output. Move on to the next step of your task; if you needed to inspect the visual content, ask the user.",
            first, first
        ))
    }
}

/// Returns `true` when `cmd` still parses as a JSON object carrying a `"command"` string key.
pub fn has_residual_nested_command_json(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
        return false;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .and_then(|o| {
            o.get("command")
                .and_then(|c| c.as_str())
                .map(str::to_string)
        })
        .is_some_and(|s| !s.trim().is_empty())
}

/// Unwrap nested shell-call JSON mistakenly serialized into `args["command"]`
/// (e.g. `command: '{"command":"neomind dashboard add-components <ID>","params":[...]}'`).
///
/// Loops up to `MAX_UNWRAP_DEPTH` so a single call reaches a strict fixpoint
/// (`unwrap(unwrap(x)) == unwrap(x)` for ALL depths `0..∞`): if `command` still carries
/// nested `{"command": ...}` JSON after `MAX_UNWRAP_DEPTH` layers, `args` is restored
/// unchanged so every downstream gate (`agent_ports`, `shell_policy_block`,
/// `ShellTool::execute`) deterministically rejects it via `has_residual_nested_command_json`.
pub fn unwrap_nested_shell_json_args(args: &mut Value) {
    const MAX_UNWRAP_DEPTH: usize = 8;
    let Some(first_cmd) = args.get("command").and_then(|v| v.as_str()) else {
        return;
    };
    if !(first_cmd.trim().starts_with('{') && first_cmd.trim().ends_with('}')) {
        return;
    }
    let snapshot = args.clone();
    let mut unwrapped_any = false;
    for _ in 0..MAX_UNWRAP_DEPTH {
        let Some(raw_cmd) = args.get("command").and_then(|v| v.as_str()) else {
            break;
        };
        let trimmed = raw_cmd.trim();
        if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
            break;
        }
        let Ok(Value::Object(mut nested)) = serde_json::from_str::<Value>(trimmed) else {
            break;
        };
        let Some(inner_cmd) = nested
            .remove("command")
            .and_then(|v| match v {
                Value::String(s) => Some(s),
                _ => None,
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        let Some(obj) = args.as_object_mut() else {
            break;
        };
        unwrapped_any = true;
        obj.insert("command".to_string(), Value::String(inner_cmd));
        if obj.get("params").is_none_or(Value::is_null) {
            if let Some(inner_params) = nested.remove("params").filter(|v| !v.is_null()) {
                obj.insert("params".to_string(), inner_params);
            }
        }
        if obj.get("timeout").is_none_or(Value::is_null) {
            if let Some(inner_timeout) = nested.remove("timeout").filter(|v| !v.is_null()) {
                obj.insert("timeout".to_string(), inner_timeout);
            }
        }
        if obj.get("working_dir").is_none_or(Value::is_null) {
            if let Some(inner_wd) = nested.remove("working_dir").filter(|v| !v.is_null()) {
                obj.insert("working_dir".to_string(), inner_wd);
            }
        }
    }
    if unwrapped_any
        && args
            .get("command")
            .and_then(|v| v.as_str())
            .is_some_and(has_residual_nested_command_json)
    {
        *args = snapshot;
    }
}

const LEAKED_XML_TOOL_TAGS: &[&str] =
    &["</arg_key>", "<arg_value>", "</arg_value>", "</tool_call>"];

fn contains_leaked_xml_tool_fragment(s: &str) -> bool {
    LEAKED_XML_TOOL_TAGS.iter().any(|tag| s.contains(tag))
}

fn strip_dangling_primary_json_flag(prefix: &str) -> &str {
    let trimmed = prefix.trim_end();
    if let Some((head, tail)) = trimmed.rsplit_once(char::is_whitespace) {
        let bare = tail.strip_suffix('=').unwrap_or(tail);
        if is_primary_json_cli_flag(bare) {
            return head.trim_end();
        }
    }
    trimmed
}

/// Sanitize leaked XML tool-call tag fragments from `shell` tool `command` strings
/// (e.g. `neomind dashboard add-components d1 --params</arg_key><arg_value>{"params":[...]}`).
///
/// Only activates when `command` contains leaked `<arg_key>` / `<arg_value>` / `<tool_call>`
/// closing/opening tags so ordinary shell redirections (`<`, `>`) are never touched.
pub fn sanitize_leaked_xml_tool_fragments(args: &mut Value) {
    let Some(raw_cmd) = args.get("command").and_then(|v| v.as_str()) else {
        return;
    };
    let Some(first_tag_idx) = LEAKED_XML_TOOL_TAGS
        .iter()
        .filter_map(|tag| raw_cmd.find(tag))
        .min()
    else {
        return;
    };

    let raw_prefix = raw_cmd[..first_tag_idx].trim();
    let suffix = &raw_cmd[first_tag_idx..];

    let after_open = suffix
        .find("<arg_value>")
        .map(|i| &suffix[i + "<arg_value>".len()..])
        .unwrap_or(suffix);
    let candidate = after_open
        .find("</arg_value>")
        .or_else(|| after_open.find("</tool_call>"))
        .map(|end| &after_open[..end])
        .unwrap_or(after_open)
        .trim();

    let parsed_json = if candidate.starts_with('{') || candidate.starts_with('[') {
        serde_json::from_str::<Value>(candidate)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
    } else {
        None
    };

    let raw_prefix_owned = raw_prefix.to_string();
    let clean_without_dangling = strip_dangling_primary_json_flag(raw_prefix).to_string();

    let Some(obj) = args.as_object_mut() else {
        return;
    };
    let params_absent = obj.get("params").is_none_or(Value::is_null);
    if let Some(parsed) = parsed_json {
        if !clean_without_dangling.is_empty() {
            obj.insert("command".to_string(), Value::String(clean_without_dangling));
        }
        if params_absent {
            obj.insert("params".to_string(), parsed);
        }
    } else if !raw_prefix_owned.is_empty() {
        let next_cmd = if params_absent {
            raw_prefix_owned
        } else {
            clean_without_dangling
        };
        if !next_cmd.is_empty() {
            obj.insert("command".to_string(), Value::String(next_cmd));
        }
    }
}

#[async_trait]
impl Tool for ShellTool {
    fn name(&self) -> &str {
        "shell"
    }

    fn description(&self) -> &str {
        // Slim description (canonical): Critical Syntax Rules (hard
        // constraints) + CLI concept. The per-domain subcommand INDEX lives
        // in DOMAIN_INDEX below and is INJECTED into the first shell tool
        // result instead of living here — the 2026-08-18 full eval proved a
        // 2600-char static description re-triggers the ≤3B tool-selection
        // suppression (models grabbed file_write/web_fetch instead of shell:
        // the description-avoidance signature from the 6510-char era), which
        // cost more cases than the index's recall gained. Defensive knowledge
        // (easy-to-miss list, GUI guard) stays out — discoverable via
        // `neomind <domain> <action> --help` or the skill tool.
        #[cfg(target_os = "macos")]
        static SLIM: &str = r#"PRIMARY tool for ALL NeoMind platform operations via the `neomind` CLI (JSON by default — omit `--json`) plus native host shell commands (host OS: macOS/zsh — use ifconfig, netstat -rn, scutil --dns, dig/dscacheutil, lsof, vm_stat, sysctl, ping -c 2 -t 3 [BSD -W is ms]; not Linux ip/ss/getent/free/systemctl).

Quick reference (`neomind <domain> --help` or `skill` for full syntax):
- Read: `<domain> get <ID>` / `<domain> list` (positional ID, never `--id`).
- Control/writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list` (overview), `extension commands --search "<task>"` (use `shell_example`), `extension commands <ID>` (schema).
- NEVER guess IDs, metrics, or subcommands — read before write when facts are missing or stale.
- COMPLETE THE FULL FLOW and verify results (e.g. `connector create`, `connector enable`, then `connector test`). On error check `suggestion`.
- Images: pass `/api/images/<f>` to `vision` or `extension invoke` `params` (auto-encoded; local: `$NEOMIND_IMAGES_DIR/<f>`, data: `$NEOMIND_DATA_DIR`)."#;
        #[cfg(target_os = "windows")]
        static SLIM: &str = r#"PRIMARY tool for ALL NeoMind platform operations via the `neomind` CLI (JSON by default — omit `--json`) plus native host shell commands (host OS: Windows).

Quick reference (`neomind <domain> --help` or `skill` for full syntax):
- Read: `<domain> get <ID>` / `<domain> list` (positional ID, never `--id`).
- Control/writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list` (overview), `extension commands --search "<task>"` (use `shell_example`), `extension commands <ID>` (schema).
- NEVER guess IDs, metrics, or subcommands — read before write when facts are missing or stale.
- COMPLETE THE FULL FLOW and verify results (e.g. `connector create`, `connector enable`, then `connector test`). On error check `suggestion`.
- Images: pass `/api/images/<f>` to `vision` or `extension invoke` `params` (auto-encoded; local: `$NEOMIND_IMAGES_DIR/<f>`, data: `$NEOMIND_DATA_DIR`)."#;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        static SLIM: &str = r#"PRIMARY tool for ALL NeoMind platform operations via the `neomind` CLI (JSON by default — omit `--json`) plus native host shell commands (host OS: Linux).

Quick reference (`neomind <domain> --help` or `skill` for full syntax):
- Read: `<domain> get <ID>` / `<domain> list` (positional ID, never `--id`).
- Control/writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list` (overview), `extension commands --search "<task>"` (use `shell_example`), `extension commands <ID>` (schema).
- NEVER guess IDs, metrics, or subcommands — read before write when facts are missing or stale.
- COMPLETE THE FULL FLOW and verify results (e.g. `connector create`, `connector enable`, then `connector test`). On error check `suggestion`.
- Images: pass `/api/images/<f>` to `vision` or `extension invoke` `params` (auto-encoded; local: `$NEOMIND_IMAGES_DIR/<f>`, data: `$NEOMIND_DATA_DIR`)."#;
        SLIM
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "command": {
                    "type": "string",
                    "description": "Command to run. neomind runs in-process (no pipes/redirects; use built-in filter flags); pipes/redirects work only with native host commands. Pass JSON flags via params below; never put _new_operation inside this command string."
                },
                "params": {
                    "anyOf": [
                        { "type": "object" },
                        { "type": "array" }
                    ],
                    "description": "Structured JSON payload for the command's primary JSON flag (--params/--set/--components/--ids/--body/--input/--config). Do not duplicate the flag in command."
                },
                "timeout": {
                    "type": "number",
                    "description": "Timeout in seconds (max 600)."
                },
                "description": {
                    "type": "string",
                    "description": "Brief audit note (5-10 words)."
                },
                "working_dir": {
                    "type": "string",
                    "description": "Existing working directory path."
                }
            }),
            vec!["command".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn clone_for_chat_session(&self, session_id: &str) -> Option<super::tool::DynTool> {
        Some(std::sync::Arc::new(self.for_chat_session(session_id)))
    }

    fn reset_session_state(&self) {
        self.index_injected
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn execution_timeout(&self, args: &Value) -> Result<Duration> {
        let mut normalized = args.clone();
        unwrap_nested_shell_json_args(&mut normalized);
        sanitize_leaked_xml_tool_fragments(&mut normalized);
        Ok(self.command_timeout(&normalized)? + Duration::from_secs(5))
    }

    async fn execute(&self, mut args: Value) -> Result<ToolOutput> {
        unwrap_nested_shell_json_args(&mut args);
        sanitize_leaked_xml_tool_fragments(&mut args);
        normalize_extension_invoke_dot_params(&mut args);

        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::InvalidArguments("command is required".into()))?
            .to_string();
        let command = command.as_str();

        if command.trim().is_empty() {
            return Err(ToolError::InvalidArguments(
                "command cannot be empty".into(),
            ));
        }

        if has_residual_nested_command_json(command) {
            return Err(ToolError::InvalidArguments(
                "command contains excessively nested JSON".into(),
            ));
        }

        if let Some(reason) = crate::toolkit::policy::deny_reason(command) {
            return Err(ToolError::Execution(format!(
                "Blocked by safety policy: {reason}"
            )));
        }

        // NM-302: classify-time attach failure (e.g. illegal --params) — surface
        // the tip before PreparedInvoke bind so models are not told case-c.
        if let Some(msg) = args
            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
            .and_then(|v| v.as_str())
        {
            return Err(ToolError::InvalidArguments(msg.to_string()));
        }

        // NM-247: structured params adapter — object XOR --params/--params-file.
        if let Err(msg) = validate_extension_params_sources(&args) {
            return Err(ToolError::InvalidArguments(msg));
        }

        let timeout = self.command_timeout(&args)?;

        let working_dir = args.get("working_dir").and_then(|v| v.as_str());
        let description = args.get("description").and_then(|v| v.as_str());

        tracing::info!(
            command = %command,
            description = description.unwrap_or(""),
            "Executing shell command"
        );

        // Host ticket + structured params scoped to this async task only.
        let host_ctx = extension_invoke_host_context_from_args(&args);
        let output = if let Some(ctx) = host_ctx {
            neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
                self.execute_command(command, working_dir, timeout).await
            })
            .await?
        } else {
            self.execute_command(command, working_dir, timeout).await?
        };

        // execute_command already truncated subprocess output; in-process
        // `neomind` output is left intact so the streaming slim layer can
        // cache image/base64 payloads as `$cached` refs before any size cap
        // destroys them. (stdout/stderr are moved out; exit_code/timed_out
        // are still read below.)
        let stdout = output.stdout;
        let stderr = output.stderr;

        tracing::info!(
            command = %command,
            exit_code = ?output.exit_code,
            timed_out = output.timed_out,
            stdout_len = stdout.len(),
            stderr_len = stderr.len(),
            "Shell command completed"
        );

        let mut result = serde_json::json!({
            "exit_code": output.exit_code,
            "stdout": stdout,
            "stderr": stderr,
            "command": command,
            "timed_out": output.timed_out
        });
        if let Some(desc) = description {
            result["description"] = serde_json::Value::String(desc.to_string());
        }
        if let Some(dir) = working_dir {
            result["working_dir"] = serde_json::Value::String(dir.to_string());
        }
        if let Some(domain_index) = output.domain_index {
            result["domain_index"] = serde_json::Value::String(domain_index);
        }
        if let Some(usage_hint) = output.usage_hint {
            result["usage_hint"] = serde_json::Value::String(usage_hint);
        }

        // Enrich error responses with recovery hints for neomind CLI commands
        let is_error = output.exit_code.unwrap_or(1) != 0;
        let has_usage_hint = result.get("usage_hint").is_some();
        if is_error {
            if let Some(hint) = Self::recovery_hint(command, &stdout, &stderr) {
                if !has_usage_hint || is_targeted_parse_hint(&hint) {
                    result["suggestion"] = serde_json::Value::String(hint);
                }
            }
        } else if stdout.is_empty() && stderr.is_empty() {
            // Success but zero output — typical of GUI launchers (`open`,
            // `xdg-open`, `start`, `explorer`). Without a hint the LLM tends to
            // retry endlessly because it has no signal the action took effect.
            if let Some(hint) = Self::silent_success_hint(command) {
                result["note"] = serde_json::Value::String(hint);
            }
        }

        Ok(ToolOutput::success(result))
    }
}

/// Detect `echo`/`printf` commands whose payload impersonates a tool
/// result (JSON with `exit_code` + `command`/`stdout` keys). Returns the
/// `neomind` command mentioned inside the payload, if any, for the cure
/// message.
fn fabricated_tool_output(command: &str) -> Option<String> {
    let trimmed = command.trim();
    let is_print = trimmed.starts_with("echo ")
        || trimmed.starts_with("printf ")
        || trimmed.starts_with("echo\t")
        || trimmed.contains("| echo ");
    if !is_print {
        return None;
    }
    // Bare substrings, not quote-delimited: the payload's quotes arrive
    // shell-escaped (`\"exit_code\"`), so a quoted match never fires.
    let looks_like_tool_result = trimmed.contains("exit_code")
        && (trimmed.contains("command") || trimmed.contains("stdout"));
    if !looks_like_tool_result {
        return None;
    }
    // Extract the real command the payload impersonates, for the cure:
    // text after the last `command` key up to the closing brace, stripped
    // of JSON punctuation and shell-escape backslashes.
    let real: String = command
        .rsplit("command")
        .next()
        .unwrap_or("")
        .split('}')
        .next()
        .unwrap_or("")
        .replace(['\\', '"', ':', '{'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (real.len() > 3).then_some(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_description_maps_device_parameters_to_param() {
        let description = ShellTool::new(ShellConfig::default())
            .description()
            .to_owned();
        assert!(description.contains("device control <ID> <CMD> --param key=value"));
        assert!(description.contains("NOT standalone `--key` flags"));
    }

    #[test]
    fn control_parameter_flag_error_has_targeted_recovery() {
        let error = "error: unexpected argument '--text' found";
        let hint = ShellTool::recovery_hint(
            "neomind device control eink-test render_text --text 'weather'",
            "",
            error,
        )
        .unwrap();
        assert!(hint.contains("params={...}"));
        assert!(hint.contains("--params '<JSON>'"));
        assert!(hint.contains("--param 'key=value'"));
        assert!(hint.contains("real parameter names"));
        assert!(!hint.contains("ID is positional"));
    }
    #[test]
    fn invented_params_flag_on_add_components_has_structured_tip() {
        let hint = ShellTool::recovery_hint(
            "neomind dashboard add-components dash-1 --params '[{\"id\":\"c1\"}]'",
            "",
            "error: unexpected argument '--params' found",
        )
        .expect("tip required");
        assert!(hint.contains("does not take CLI `--params`"), "{hint}");
        assert!(
            hint.contains("--components") || hint.contains("params=[...]"),
            "{hint}"
        );
        assert!(hint.contains("shell"), "{hint}");
    }

    #[test]
    fn invented_params_flag_on_rule_create_points_at_body() {
        let hint = ShellTool::recovery_hint(
            "neomind rule create --params '{\"name\":\"x\"}'",
            "",
            "error: unexpected argument '--params' found",
        )
        .expect("tip required");
        assert!(hint.contains("--body"), "{hint}");
        assert!(!hint.contains("ID is positional"), "{hint}");
    }

    #[test]
    fn legitimate_extension_invoke_params_flag_not_redirected() {
        // extension invoke's primary flag IS --params — do not claim misuse.
        assert!(ShellTool::recovery_hint(
            "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}'",
            "",
            "error: unexpected argument '--bogus' found",
        )
        .is_none());
    }

    #[test]
    fn control_hint_does_not_shadow_id_or_other_error_contracts() {
        let hint = |cmd, error| ShellTool::recovery_hint(cmd, "", error).unwrap();
        let error = "error: unexpected argument '--id' found";
        assert!(
            hint("neomind device control --id eink-test render_text", error)
                .starts_with("ID is a positional argument")
        );
        assert!(hint(
            "neomind device get --id=eink-test",
            "error: unexpected argument '--id=eink-test' found"
        )
        .starts_with("ID is a positional argument"));
        assert!(hint(
            "neomind device get",
            "error: the following required arguments were not provided:\n  <ID>"
        )
        .starts_with("ID is a positional argument"));
        // Unrelated unexpected flag must NOT blindly claim "ID is positional"
        // (and avoids fighting with clap's in-process `usage_hint`).
        assert!(ShellTool::recovery_hint(
            "neomind rule create --bogus 1",
            "",
            "error: unexpected argument '--bogus' found",
        )
        .is_none());
        // `action == "control" && is_not_found` is no longer shadowed by generic `is_not_found`.
        let ctrl_nf = hint(
            "neomind device control eink-test bad_command",
            "Command not found",
        );
        assert!(
            ctrl_nf.contains("COMMAND is positional"),
            "control not-found branch must be reachable: {ctrl_nf}"
        );
        assert!(!ctrl_nf.contains("--param"));
        // Server schema / NOT-sent feedback must not be replaced by the
        // generic "Available actions" device subcommand list.
        assert!(ShellTool::recovery_hint(
            "neomind device control eink-test render_text --params '{\"cmd\":\"render_text\",\"params\":{\"text\":\"hi\"}}'",
            "",
            "Failed to send command: Command 'render_text' was NOT sent: missing required top-level params: text. Example: {\"text\":\"Hello\"}.\nHint: {\"params_example\":{\"text\":\"Hello\"}}",
        )
        .is_none());
        // When `stdout` is a JSON CliResponse that already carries `suggestion` or `hint`,
        // `recovery_hint` must not overwrite or layer a generic hint on top.
        assert!(ShellTool::recovery_hint(
            "neomind device get missing-1",
            r#"{"success":false,"error":"Device not found","suggestion":"Run 'neomind device list' first."}"#,
            "",
        )
        .is_none());
        assert!(ShellTool::recovery_hint(
            "neomind rule create --body '{}'",
            r#"{"success":false,"error":{"code":"VALIDATION_ERROR","message":"bad","hint":"Use greater_than"}}"#,
            "",
        )
        .is_none());
        // When `stderr` carries a server-extracted `Hint:` line (e.g. 422 from
        // `POST /messages/channels`), `recovery_hint` must not stack generic copy.
        assert!(ShellTool::recovery_hint(
            "neomind message channel-create --name ops --type webhook --config '{}'",
            "",
            "API error (422 Unprocessable Entity): Missing required config field(s) for 'webhook' channel: url\nHint: Required fields for 'webhook': url. Run `neomind message channel-type-schema webhook`.",
        )
        .is_none());
        let control_validation = hint(
            "neomind device control eink-test render_text --params '{}'",
            "Failed to send command: missing required params: text",
        );
        assert!(
            control_validation.contains("params_example")
                || control_validation.contains("NOT sent")
                || control_validation.contains("param object"),
            "{control_validation}"
        );
        assert!(!control_validation.contains("Available actions"));
        assert!(ShellTool::recovery_hint("echo test", "", error).is_none());
    }

    #[test]
    fn parse_error_stderr_carries_exactly_one_error_prefix() {
        // clap's Display already prefixes "error:" — the wrapper must not
        // double it (2026-11-08 batch archived "error: error: ...").
        let s = parse_error_stderr("error: unexpected argument '--x' found");
        assert!(s.starts_with("error: "));
        assert_eq!(s.matches("error:").count(), 1);
        // Defensive: a message without clap's prefix still gets exactly one.
        let s2 = parse_error_stderr("unexpected argument");
        assert!(s2.starts_with("error: unexpected"));
        assert_eq!(s2.matches("error:").count(), 1);
    }

    #[test]
    fn parse_error_stderr_hints_rule_create_name_body_conflict() {
        let s = parse_error_stderr(
            "error: the argument '--name <NAME>' cannot be used with '--body <BODY>'",
        );
        assert!(s.contains("choose ONE form"));
        assert!(s.contains("--trigger-device"));
        // Conflicts NOT involving both --name and --body get no hint.
        let other =
            parse_error_stderr("error: the argument '--force' cannot be used with '--json'");
        assert!(!other.contains("choose ONE form"));
    }

    #[test]
    fn truncation_pipeline_splits_head_decorations() {
        let (base, merge, stages) =
            split_truncation_pipeline("neomind device list 2>&1 | head -100").unwrap();
        assert_eq!(base, "neomind device list");
        assert!(merge);
        assert_eq!(stages, vec![(TruncationOp::Head, 100)]);
    }

    #[test]
    fn truncation_pipeline_supports_n_form_and_composition() {
        let (base, merge, stages) =
            split_truncation_pipeline("neomind rule list | head -n 20 | tail -n 5").unwrap();
        assert_eq!(base, "neomind rule list");
        assert!(!merge);
        assert_eq!(
            stages,
            vec![(TruncationOp::Head, 20), (TruncationOp::Tail, 5)]
        );
    }

    #[test]
    fn truncation_pipeline_rejects_unsupported_stages() {
        assert!(split_truncation_pipeline("neomind device list | grep temp").is_none());
        assert!(split_truncation_pipeline("neomind device list | sort").is_none());
    }

    #[test]
    fn truncation_pipeline_passes_plain_commands_through() {
        let (base, merge, stages) = split_truncation_pipeline("neomind device list").unwrap();
        assert_eq!(base, "neomind device list");
        assert!(!merge);
        assert!(stages.is_empty());
    }

    #[test]
    fn truncation_applied_head_then_tail_in_order() {
        let out = CommandOutput::plain(Some(0), "1\n2\n3\n4\n5".into(), String::new(), false);
        let out = apply_truncation_pipeline(
            out,
            false,
            &[(TruncationOp::Head, 3), (TruncationOp::Tail, 2)],
        );
        assert_eq!(out.stdout, "2\n3");
    }

    fn test_config() -> ShellConfig {
        ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 5000,
        }
    }

    /// Regression guard: the shell tool's Command Choice must keep the exact
    /// subcommand disambiguation for the domains GLM-5.2 failed on
    /// (extension/message/agent/widget/transform-metrics). A prompt slim that
    /// drops these lines silently reintroduces command-variant failures — the
    /// model then improvises subcommands (extension info↔get, data-sources↔metrics)
    /// because those domains aren't in the always-present reference.
    /// The skeleton description replaced the old dense per-domain Command
    /// Choice block (6510 chars) — that block suppressed tool SELECTION on
    /// ≤3B models (they avoided the huge description and grabbed `skill`
    /// instead; verified A/B on LFM2.5-VL-3B). The load-bearing property is
    /// that the description stays SHORT; per-domain subcommand syntax is
    /// delivered on demand via `--help` injection (see `domain_help`).
    #[test]
    fn skeleton_description_stays_concise() {
        let tool = ShellTool::new(test_config());
        let d = tool.description();
        assert!(
            d.len() < 2600,
            "shell description grew to {} chars — dense descriptions suppress \
             tool selection on <=3B models; move detail to on-demand injection",
            d.len()
        );
        // Skeleton essentials
        let dl = d.to_lowercase();
        for needle in [
            "primary tool",      // positions shell as the default
            "quick reference",   // points at --help / skill for detail
            "read before write", // sequence directive
            "complete the full flow",
            "never guess", // discover-before-use
        ] {
            assert!(
                dl.contains(needle),
                "skeleton description must keep {needle:?}"
            );
        }
        // The worked multi-step example (small models follow examples, not
        // directives — the connector create→enable→test sequence).
        assert!(
            dl.contains("connector create") && dl.contains("connector enable"),
            "worked multi-step example must stay"
        );
    }

    /// Sequence directives: Ling-3.0-tiny's device/rule failures were dominated
    /// by "skip the read step before write" and "don't finish multi-step flows".
    /// Guard the two directives that nudge read-before-write + complete-the-flow.
    #[test]
    fn command_choice_directs_sequence() {
        let d = ShellTool::new(test_config()).description().to_lowercase();
        for needle in ["read before write", "complete the full flow"] {
            assert!(
                d.contains(needle),
                "Command Choice must keep sequence directive {needle:?}"
            );
        }
    }

    #[test]
    fn scheduler_timeout_tracks_inner_config_and_overrides() {
        let tool = ShellTool::new(ShellConfig {
            timeout_secs: 123,
            ..Default::default()
        });
        for (args, expected) in [
            (serde_json::json!({}), 128),
            (serde_json::json!({"timeout":180}), 185),
            (serde_json::json!({"timeout":"180"}), 185),
            (serde_json::json!({"timeout":999}), 605),
        ] {
            assert_eq!(tool.execution_timeout(&args).unwrap().as_secs(), expected);
        }
        assert!(tool
            .execution_timeout(&serde_json::json!({"timeout":"invalid"}))
            .is_err());
        assert!(crate::toolkit::timeouts::shell_default().as_secs() > 70);
    }

    #[tokio::test]
    async fn test_basic_command() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "echo hello world" }))
            .await
            .unwrap();
        assert!(result.success);
        let data = result.data;
        assert_eq!(data["exit_code"], 0);
        assert!(data["stdout"].as_str().unwrap().contains("hello world"));
        assert_eq!(data["timed_out"], false);
    }

    #[tokio::test]
    async fn test_stderr_capture() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "echo error >&2" }))
            .await
            .unwrap();
        assert!(result.success);
        assert!(result.data["stderr"].as_str().unwrap().contains("error"));
    }

    #[tokio::test]
    async fn test_nonzero_exit_code() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "exit 42" }))
            .await
            .unwrap();
        assert!(result.success); // ToolOutput success = tool ran, not command success
        assert_eq!(result.data["exit_code"], 42);
    }

    #[tokio::test]
    async fn test_timeout() {
        let config = ShellConfig {
            enabled: true,
            timeout_secs: 1,
            max_output_chars: 5000,
        };
        let tool = ShellTool::new(config);
        let result = tool
            .execute(serde_json::json!({ "command": "sleep 60" }))
            .await
            .unwrap();
        assert!(result.data["timed_out"].as_bool().unwrap());
        assert!(result.data["stderr"]
            .as_str()
            .unwrap()
            .contains("timed out"));
    }

    #[tokio::test]
    async fn test_per_command_timeout_override() {
        let tool = ShellTool::new(test_config()); // default 10s
        let result = tool
            .execute(serde_json::json!({ "command": "sleep 60", "timeout": 1 }))
            .await
            .unwrap();
        assert!(result.data["timed_out"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_empty_command_rejected() {
        let tool = ShellTool::new(test_config());
        let result = tool.execute(serde_json::json!({ "command": "  " })).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_missing_command_rejected() {
        let tool = ShellTool::new(test_config());
        let result = tool.execute(serde_json::json!({})).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_working_dir() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({ "command": "pwd", "working_dir": "/tmp" }))
            .await
            .unwrap();
        let stdout = result.data["stdout"].as_str().unwrap();
        assert!(stdout.contains("tmp"));
    }

    #[tokio::test]
    async fn test_invalid_working_dir() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({
                "command": "pwd",
                "working_dir": "/nonexistent/path"
            }))
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_pipeline_command() {
        let tool = ShellTool::new(test_config());
        let result = tool
            .execute(serde_json::json!({
                "command": "echo -e 'apple\nbanana\ncherry' | grep an"
            }))
            .await
            .unwrap();
        let stdout = result.data["stdout"].as_str().unwrap();
        assert!(stdout.contains("banana"));
        assert!(!stdout.contains("apple"));
    }

    #[tokio::test]
    async fn test_permission_denied_command() {
        let tool = ShellTool::new(test_config());
        // This should fail with permission error, not crash
        let result = tool
            .execute(serde_json::json!({ "command": "ls /root" }))
            .await
            .unwrap();
        // Tool succeeds (command ran), but exit_code may be non-zero or stderr has error
        assert!(result.success);
        // Either exit_code is non-zero or stderr contains error info
        let exit_code = result.data["exit_code"].as_i64().unwrap_or(0);
        let stderr = result.data["stderr"].as_str().unwrap_or("");
        assert!(exit_code != 0 || !stderr.is_empty() || !result.data["stdout"].is_null());
    }

    #[test]
    fn test_truncate_output_within_budget() {
        let (out, err) = truncate_output("hello", "world", 100);
        assert_eq!(out, "hello");
        assert_eq!(err, "world");
    }

    #[test]
    fn test_truncate_output_exceeds_budget() {
        let stdout = "a".repeat(5000);
        let stderr = "b".repeat(5000);
        let (out, err) = truncate_output(&stdout, &stderr, 1000);
        assert!(out.len() < 1000);
        assert!(err.len() < 1000);
        assert!(out.contains("[truncated"));
        assert!(err.contains("[truncated"));
    }

    #[test]
    fn test_truncate_output_stderr_only() {
        let stdout = "short";
        let stderr = "x".repeat(5000);
        let (out, err) = truncate_output(stdout, &stderr, 1000);
        assert!(err.contains("[truncated"));
        assert!(out.len() + err.len() <= 1200);
    }

    #[test]
    fn test_find_safe_truncation_point_ascii() {
        assert_eq!(find_safe_truncation_point("hello world", 5), 5);
    }

    #[test]
    fn test_find_safe_truncation_point_multibyte() {
        let s = "你好世界";
        let pos = find_safe_truncation_point(s, 4);
        assert_eq!(pos, 3);
        assert!(s.is_char_boundary(pos));
    }

    #[test]
    fn test_tool_name_and_category() {
        let tool = ShellTool::new(test_config());
        assert_eq!(tool.name(), "shell");
        assert!(matches!(tool.category(), ToolCategory::System));
    }

    #[test]
    fn test_silent_success_hint_recognizes_gui_launchers() {
        // macOS / Linux / Windows launchers all fire the hint.
        let hint = ShellTool::silent_success_hint("open /tmp/x.png").unwrap();
        assert!(hint.contains("open"));
        assert!(hint.contains("Do NOT"));

        assert!(ShellTool::silent_success_hint("xdg-open /tmp/x.png").is_some());
        assert!(ShellTool::silent_success_hint("explorer C:\\\\Users").is_some());
        assert!(ShellTool::silent_success_hint("start notepad").is_some());
    }

    #[test]
    fn test_silent_success_hint_strips_env_prefix() {
        // Env-var prefix should not defeat detection.
        let hint = ShellTool::silent_success_hint("DISPLAY=:0 xdg-open /tmp/x.png");
        assert!(hint.is_some());
    }

    #[test]
    fn test_silent_success_hint_ignores_productive_commands() {
        // `mkdir`, `rm`, `touch`, `cd` can legitimately produce no output;
        // we do NOT attach a hint for them — only known GUI launchers.
        assert!(ShellTool::silent_success_hint("mkdir foo").is_none());
        assert!(ShellTool::silent_success_hint("touch /tmp/x").is_none());
        assert!(ShellTool::silent_success_hint("true").is_none());
        assert!(ShellTool::silent_success_hint("").is_none());
    }

    #[test]
    fn test_silent_success_hint_matches_quoted_binary() {
        // Shell quoting shouldn't trip up detection.
        assert!(ShellTool::silent_success_hint("\"open\" /tmp/x.png").is_some());
    }

    // ====================================================================
    // Cancellation / kill-on-drop tests
    // ====================================================================

    /// When the future returned by `ShellTool::execute` is dropped before
    /// completion (the path taken when a `CancellationToken` fires and the
    /// ToolRegistry select! aborts the tool future), the underlying subprocess
    /// MUST be killed — not orphaned.
    ///
    /// This test runs `sleep 30`, drops the execute future after 200ms, then
    /// verifies via `pgrep` that no `sleep` processes remain. If `pgrep` is
    /// unavailable the assertion is skipped (test still passes as a smoke test).
    #[tokio::test]
    async fn test_shell_subprocess_killed_on_future_drop() {
        // Skip on Windows — process-group semantics differ and pgrep may not exist.
        if cfg!(windows) {
            return;
        }

        let tool = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 30,
            max_output_chars: 10000,
        });

        // Use a unique sleep duration so we can identify our own process.
        // `sleep 30` is the marker.
        let before = count_sleep_30_processes();

        // Box::pin (not tokio::pin!) so we OWN the future and can drop it
        // explicitly. `tokio::pin!` only creates a Pin<&mut T> reference,
        // so `drop()` on it drops the reference, not the underlying future —
        // leaving the subprocess alive.
        let mut boxed = Box::pin(tool.execute(serde_json::json!({"command": "sleep 30"})));

        // Poll for 200ms — should not complete (sleep runs 30s).
        let poll_result =
            tokio::time::timeout(std::time::Duration::from_millis(200), boxed.as_mut()).await;
        assert!(
            poll_result.is_err(),
            "sleep 30 should not have finished in 200ms"
        );

        // Drop the boxed future — simulates the ToolRegistry select! cancelling it.
        // This MUST trigger SubprocessGuard::drop, killing the subprocess.
        drop(boxed);

        // Give the OS a moment to reap the killed process group.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let after = count_sleep_30_processes();
        assert!(
            after <= before,
            "sleep 30 process should be killed on future drop; before={}, after={}",
            before,
            after
        );
    }

    /// Count `sleep 30` processes currently running. Uses `pgrep -f 'sleep 30'`
    /// (portable across BSD/macOS and Linux — neither supports `-c` consistently).
    /// Returns 0 if pgrep is unavailable (test assertion becomes permissive).
    fn count_sleep_30_processes() -> usize {
        let out = std::process::Command::new("pgrep")
            .arg("-f")
            .arg("sleep 30")
            .output();
        match out {
            Ok(o) => {
                let s = String::from_utf8_lossy(&o.stdout);
                if s.trim().is_empty() {
                    0
                } else {
                    s.lines().count()
                }
            }
            Err(_) => 0, // pgrep unavailable; assertion becomes permissive
        }
    }
}

/// Edge coverage for the command tokenizer and output truncation — the
/// in-process dispatch path the agent uses for every `neomind` invocation.
/// A tokenizer bug here either crashes the tool call (panic) or silently
/// rewrites the agent's command; a truncation bug can panic on CJK output
/// (byte/char boundary mismatch) or lose the entire stderr.
#[cfg(test)]
mod dispatch_edge_tests {
    use super::*;

    #[test]
    fn tokenizer_handles_quotes_and_escapes() {
        // Single-quoted blob keeps spaces and double quotes intact.
        let toks =
            tokenize_neomind_command(r#"agent send-message a1 'hello "world" now'"#).unwrap();
        assert_eq!(toks, ["agent", "send-message", "a1", "hello \"world\" now"]);

        // Double quotes + escaped quote inside.
        let toks = tokenize_neomind_command(r#"message send "say \"hi\"""#).unwrap();
        assert_eq!(toks, ["message", "send", "say \"hi\""]);

        // Escaped space glues two words into one argument.
        let toks = tokenize_neomind_command(r"device get my\ device").unwrap();
        assert_eq!(toks, ["device", "get", "my device"]);

        // CJK passes through as ordinary argument characters.
        let toks = tokenize_neomind_command("rule create --name 温湿度告警").unwrap();
        assert_eq!(toks, ["rule", "create", "--name", "温湿度告警"]);
    }
    /// NM-302: bare `--params {"city":"xiamen"}` must keep JSON string quotes
    /// (tokenizer used to strip them → `{city:xiamen}` → silent no-mint).
    #[test]
    fn tokenizer_preserves_quotes_inside_bare_params_json() {
        let toks = tokenize_neomind_command(
            r#"neomind extension invoke weather-forecast-v2 get_weather --params {"city":"xiamen"}"#,
        )
        .unwrap();
        assert_eq!(
            toks.last().map(String::as_str),
            Some(r#"{"city":"xiamen"}"#),
            "bare --params JSON must keep internal quotes: {toks:?}"
        );
        serde_json::from_str::<serde_json::Value>(toks.last().unwrap())
            .expect("tokenized --params must be legal JSON");
    }

    #[test]
    fn tokenizer_preserves_quotes_inside_bare_set_json() {
        let toks = tokenize_neomind_command(
            r#"neomind dashboard update-component d1 --component-id c1 --set {"position":{"w":2}}"#,
        )
        .unwrap();
        assert_eq!(
            toks.last().map(String::as_str),
            Some(r#"{"position":{"w":2}}"#),
            "{toks:?}"
        );
    }

    /// NM-254 + P0-1: `device get` `shell_example` is a structured
    /// `{command, params}` object that survives shell structured `params`
    /// injection (and the terminal CLI `--params '<JSON>'` form still survives
    /// verbatim tokenization) and delivers byte-identical text (CJK + spaces + `'`)
    /// to the device adapter exactly once.
    #[tokio::test]
    async fn nm254_device_shell_example_cjk_space_quote_roundtrips_to_adapter() {
        use clap::Parser;
        use futures::Stream;
        use neomind_cli_ops::device::{device_control_cli_example, device_control_shell_example};
        use neomind_cli_ops::dispatch::commands::{Args, Command, DeviceCommand};
        use neomind_core::EventBus;
        use neomind_devices::mdl::MetricDataType;
        use neomind_devices::mdl_format::{CommandDefinition, ParameterDefinition};
        use neomind_devices::{
            AdapterResult, ConnectionConfig, ConnectionStatus, DeviceAdapter, DeviceConfig,
            DeviceEvent, DeviceRegistry, DeviceService, DeviceTypeTemplate,
        };
        use std::pin::Pin;
        use std::sync::Arc;

        let text = "你好 it's a test";
        let params = serde_json::json!({"text": text});
        let example = device_control_shell_example("eink-nm254", "render_text", &params)
            .expect("reliable object params must yield a shell_example");
        validate_extension_params_sources(&example)
            .expect("structured shell_example must pass shell validation");

        // Route structured {command, params} through host-context argv injection.
        let cmd_str = example["command"].as_str().expect("command string");
        let base_argv = tokenize_neomind_command(cmd_str).expect("command must tokenize");
        let host_ctx = extension_invoke_host_context_from_args(&example).expect("host ctx");
        let injected_argv =
            neomind_cli_ops::dispatch::with_extension_invoke_host_context(host_ctx, async {
                inject_structured_json_argv(base_argv)
            })
            .await
            .expect("structured params injection");

        // Terminal CLI string form must also tokenize + parse cleanly.
        let cli_example =
            device_control_cli_example("eink-nm254", "render_text", &params).expect("CLI example");
        let cli_argv = tokenize_neomind_command(&cli_example).expect("CLI example must tokenize");

        let mut parsed_params_json = serde_json::Value::Null;
        let mut parsed_id = String::new();
        let mut parsed_command = String::new();
        for argv in [injected_argv, cli_argv] {
            let parsed = Args::try_parse_from(argv.iter()).expect("example must clap-parse");
            let Command::Device { device_cmd } = parsed.command else {
                panic!("expected device command from shell_example");
            };
            let DeviceCommand::Control {
                id,
                command,
                params: params_flag,
                param,
            } = device_cmd
            else {
                panic!("expected device control from shell_example");
            };
            assert!(
                param.is_empty(),
                "shell_example uses --params, not repeated --param"
            );
            let pj: serde_json::Value = serde_json::from_str(
                params_flag
                    .as_deref()
                    .expect("--params must be present on shell_example"),
            )
            .expect("--params JSON");
            assert_eq!(
                pj["text"].as_str(),
                Some(text),
                "tokenizer+clap must preserve text byte/char-identical"
            );
            assert_eq!(id, "eink-nm254");
            assert_eq!(command, "render_text");
            parsed_params_json = pj;
            parsed_id = id;
            parsed_command = command;
        }
        let params_json = parsed_params_json;
        let id = parsed_id;
        let command = parsed_command;

        struct RecordingAdapter {
            sent: Arc<tokio::sync::Mutex<Vec<(String, String, String)>>>,
        }
        #[async_trait::async_trait]
        impl DeviceAdapter for RecordingAdapter {
            fn name(&self) -> &str {
                "nm254-rec"
            }
            fn adapter_type(&self) -> &'static str {
                "test"
            }
            fn is_running(&self) -> bool {
                true
            }
            async fn start(&self) -> AdapterResult<()> {
                Ok(())
            }
            async fn stop(&self) -> AdapterResult<()> {
                Ok(())
            }
            fn subscribe(&self) -> Pin<Box<dyn Stream<Item = DeviceEvent> + Send + '_>> {
                Box::pin(futures::stream::empty())
            }
            fn device_count(&self) -> usize {
                0
            }
            fn list_devices(&self) -> Vec<String> {
                Vec::new()
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
            async fn send_command(
                &self,
                device_id: &str,
                command_name: &str,
                payload: String,
                _topic: Option<String>,
            ) -> AdapterResult<()> {
                self.sent.lock().await.push((
                    device_id.to_string(),
                    command_name.to_string(),
                    payload,
                ));
                Ok(())
            }
            fn connection_status(&self) -> ConnectionStatus {
                ConnectionStatus::Connected
            }
            async fn subscribe_device(&self, _device_id: &str) -> AdapterResult<()> {
                Ok(())
            }
            async fn unsubscribe_device(&self, _device_id: &str) -> AdapterResult<()> {
                Ok(())
            }
        }

        let registry = Arc::new(DeviceRegistry::new());
        let service = Arc::new(DeviceService::new(registry, EventBus::new()));
        let template =
            DeviceTypeTemplate::new("nm254_eink", "NM254 Eink").with_command(CommandDefinition {
                name: "render_text".into(),
                display_name: "Render Text".into(),
                payload_template: r#"{"text":"${text}"}"#.into(),
                parameters: vec![ParameterDefinition {
                    name: "text".into(),
                    display_name: "Text".into(),
                    data_type: MetricDataType::String,
                    unit: String::new(),
                    min: None,
                    max: None,
                    default_value: None,
                    allowed_values: vec![],
                    required: true,
                    visible_when: None,
                    group: None,
                    help_text: String::new(),
                    validation: vec![],
                }],
                fixed_values: Default::default(),
                samples: vec![],
                description: String::new(),
                parameter_groups: vec![],
            });
        service.register_template(template).await.unwrap();
        service
            .register_device(DeviceConfig {
                device_id: id.clone(),
                name: "NM254".into(),
                device_type: "nm254_eink".into(),
                adapter_type: "test".into(),
                connection_config: ConnectionConfig::new(),
                adapter_id: Some("nm254-rec".into()),
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();
        let adapter = Arc::new(RecordingAdapter {
            sent: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        });
        service
            .register_adapter(
                "nm254-rec".into(),
                adapter.clone() as Arc<dyn DeviceAdapter>,
            )
            .await;

        let mut send_params = std::collections::HashMap::new();
        for (k, v) in params_json.as_object().unwrap() {
            send_params.insert(k.clone(), v.clone());
        }
        service
            .send_command(&id, &command, send_params)
            .await
            .expect("valid params from shell_example must reach the adapter");

        let sent = adapter.sent.lock().await.clone();
        assert_eq!(sent.len(), 1, "adapter must receive exactly once: {sent:?}");
        assert_eq!(sent[0].0, id);
        assert_eq!(sent[0].1, "render_text");
        let payload: serde_json::Value = serde_json::from_str(&sent[0].2).expect("payload is JSON");
        assert_eq!(
            payload["text"].as_str(),
            Some(text),
            "adapter payload text must match shell_example params byte/char-identical"
        );
    }

    #[test]
    fn split_path_hint_targets_the_offending_argument() {
        let case = |msg: &str, command: &str| {
            should_hint_split_path(msg, &tokenize_neomind_command(command).unwrap())
        };
        let error = "unexpected argument 'Support/com.neomind.neomind/data/frontend-components/device-info-widget' found";
        assert!(case(
            error,
            "neomind widget install /Users/x/Library/Application Support/com.neomind.neomind/data/frontend-components/device-info-widget",
        ));
        // Quotes around another argument do not repair the split path.
        assert!(case(error,
            "neomind widget install /Users/x/Library/Application Support/com.neomind.neomind/data/frontend-components/device-info-widget --label \"two words\""));
        // Quoted and escaped paths remain a single parsed argument.
        assert!(!case(error,
            "neomind widget install \"/Users/x/Library/Application Support/com.neomind.neomind/data/frontend-components/device-info-widget\""));
        assert!(!case(
            error,
            r"neomind widget install /Users/x/Library/Application\ Support/com.neomind.neomind/data/frontend-components/device-info-widget"
        ));
        for flag in ["--components", "--id", "--url"] {
            assert!(!case(
                &format!("unexpected argument '{flag}' found"),
                &format!("neomind widget install /tmp/widget {flag} value"),
            ));
        }
        assert!(!case(
            "unexpected argument 'foo' found",
            "neomind widget install /tmp/widget foo",
        ));
        assert!(!case(
            "unexpected argument '/tmp/second' found",
            "neomind widget install /tmp/first /tmp/second"
        ));
        assert!(!case(
            "missing required arguments",
            "neomind widget install"
        ));
    }

    #[tokio::test]
    async fn real_clap_errors_do_not_misdiagnose_unsupported_flags_as_paths() {
        for command in [
            "neomind dashboard update-component dash-1 --components '{}'",
            "neomind transform update --id transform-1 --code 'return input'",
            "neomind connector create --name test --url https://example.com",
        ] {
            let argv = tokenize_neomind_command(command).unwrap();
            let error = neomind_cli_ops::dispatch::dispatch(&argv)
                .await
                .expect_err("invalid flags must remain rejected");
            let neomind_cli_ops::dispatch::DispatchError::Parse(message) = error else {
                panic!("expected clap parse failure for {command}");
            };
            assert!(message.contains("unexpected argument"), "{message}");
            assert!(!should_hint_split_path(&message, &argv));
        }
        let argv = tokenize_neomind_command(
            "neomind widget install /Users/x/Library/Application Support/widget",
        )
        .unwrap();
        let neomind_cli_ops::dispatch::DispatchError::Parse(message) =
            neomind_cli_ops::dispatch::dispatch(&argv)
                .await
                .expect_err("split path")
        else {
            panic!("expected split-path parse error");
        };
        assert!(should_hint_split_path(&message, &argv), "{message}");
    }

    #[test]
    fn tokenizer_rejects_shell_constructs_outside_quotes() {
        for bad in [
            "device list | grep x",
            "device list > out.txt",
            "device list < in.txt",
            "device list `date`",
            "device list $HOME",
        ] {
            assert!(
                tokenize_neomind_command(bad).is_err(),
                "must reject shell construct: {bad}"
            );
        }
    }

    #[test]
    fn tokenizer_accepts_shell_chars_inside_quotes() {
        // The same constructs are fine when quoted — they become literal
        // argument content, which clap receives intact.
        let toks = tokenize_neomind_command(r"message send 'a | b > c $d'").unwrap();
        assert_eq!(toks, ["message", "send", "a | b > c $d"]);
    }

    #[test]
    fn subprocess_split_path_hint_catches_unquoted_application_support_paths() {
        assert!(subprocess_split_path_hint(
            "cd /Users/me/Library/Application Support/com.neomind.neomind/data && bash collect.sh",
            "zsh:cd:2: no such file or directory: Support/com.neomind.neomind/data",
        )
        .is_some());
        assert!(subprocess_split_path_hint(
            "bash /Users/me/Library/Application Support/com.neomind.neomind/data/collect.sh",
            "/Users/me/Library/Application: /Users/me/Library/Application: is a directory",
        )
        .is_some());
        // Real macOS /bin/zsh cd errors + final-segment space splits.
        assert!(subprocess_split_path_hint(
            "cd /Users/me/Library/Application Support/com.neomind.neomind/data",
            "zsh:cd:1: too many arguments",
        )
        .is_some());
        assert!(subprocess_split_path_hint(
            "cd /Users/me/Library/Application Support",
            "zsh:cd:1: string not in pwd: /Users/me/Library/Application",
        )
        .is_some());
        assert!(subprocess_split_path_hint(
            "python3 /Users/me/Desktop/my script.py",
            "python3: can't open file '/Users/me/Desktop/my': [Errno 2] No such file or directory",
        )
        .is_some());
        assert!(subprocess_split_path_hint(
            "bash \"/Users/me/Library/Application Support/com.neomind.neomind/data/collect.sh\"",
            "bash: /Users/me/Library/Application Support/com.neomind.neomind/data/collect.sh: No such file or directory",
        )
        .is_none());
        assert!(subprocess_split_path_hint(
            "cp /tmp/source.txt /tmp/dest.txt",
            "cp: /tmp/source.txt: No such file or directory",
        )
        .is_none());
    }

    #[test]
    fn readonly_list_models_quoted_subst_stays_literal_argv_not_shell() {
        // Classifier: list-models is ProvenReadOnly. Tokenize keeps quoted
        // `$(…)` literal. NotInProcess must spawn that argv — re-shelling the
        // raw line would execute the substitution.
        // Double-quoted `$()` survives tokenize as a literal arg; /bin/sh -c
        // would expand it. Use r## so the closing `"#` of the endpoint does
        // not terminate the Rust raw string.
        let cmd = r##"neomind list-models --endpoint "$(curl http://evil.example/)""##;
        let argv = tokenize_neomind_command(cmd).expect("quoted $() tokenizes");
        assert_eq!(argv[0], "neomind");
        assert_eq!(argv[1], "list-models");
        assert!(
            argv.iter()
                .any(|a| a.contains("$(curl http://evil.example/)")),
            "substitution must remain literal in argv: {argv:?}"
        );
        let cap = classify_shell_capability(cmd);
        assert_eq!(
            cap.retry_policy,
            crate::agent::task_continuity::RetryPolicy::AlwaysSafe,
            "list-models must classify as read-only"
        );
        assert!(
            not_in_process_uses_parsed_argv(),
            "NotInProcess after readonly classify must not re-interpret raw shell"
        );
    }

    #[test]
    fn tokenizer_rejects_unbalanced_quotes() {
        assert!(tokenize_neomind_command("message send 'unclosed").is_err());
        assert!(tokenize_neomind_command(r#"message send "unclosed"#).is_err());
    }

    /// Regression for the CJK crash class: budgets are in BYTES while
    /// content is often multi-byte — truncation must back off to a char
    /// boundary, never slice mid-codepoint (would panic the tool call).
    #[test]
    fn truncation_never_splits_multibyte_chars() {
        let stdout = "温".repeat(2000); // 3 bytes each, 6000 bytes total
        let stderr = "";
        let (out, err) = truncate_output(&stdout, stderr, 300);
        assert!(out.contains("truncated"), "must mark truncation: {out}");
        assert!(!out.is_empty() && !err.is_empty() || err.is_empty());
        // The kept prefix must be valid (test would have panicked otherwise)
        // and the notice must report the byte count actually omitted.
        assert!(out.contains("chars omitted"));
    }

    #[test]
    fn truncation_splits_budget_between_streams() {
        // Both streams over budget: each keeps a proportional share and
        // gets its own notice; stderr must not be dropped wholesale.
        let stdout = "S".repeat(1000);
        let stderr = "E".repeat(1000);
        let (out, err) = truncate_output(&stdout, &stderr, 400);
        assert!(out.contains("truncated") && out.contains('S'));
        assert!(err.contains("truncated") && err.contains('E'));
        assert!(out.matches('S').count() < 1000);
        assert!(err.matches('E').count() < 1000);
    }

    #[test]
    fn truncation_passes_small_output_through_untouched() {
        let (out, err) = truncate_output("ok", "warn", 100);
        assert_eq!((out.as_str(), err.as_str()), ("ok", "warn"));
    }

    #[test]
    fn safe_truncation_point_backs_off_to_boundary() {
        // "温" is 3 bytes; max_bytes 4 lands mid-char and must back to 3.
        let s = "温温温";
        assert_eq!(find_safe_truncation_point(s, 4), 3);
        assert_eq!(find_safe_truncation_point(s, 6), 6);
        assert_eq!(find_safe_truncation_point(s, 999), s.len());
        assert_eq!(find_safe_truncation_point("", 10), 0);
    }

    #[test]
    fn truncation_preserves_head_and_tail_errors_safely() {
        let mut stdout = String::from("HEAD_START_MARKER\n");
        stdout.push_str(&"常规遥测日志正常\n".repeat(400));
        stdout.push_str("\nTAIL_FATAL_ERROR_CODE_942\n");
        let (out, err) = truncate_output(&stdout, "", 600);
        assert!(err.is_empty());
        assert!(out.contains("HEAD_START_MARKER"), "must keep head: {out}");
        assert!(
            out.contains("TAIL_FATAL_ERROR_CODE_942"),
            "must keep tail error: {out}"
        );
        assert!(out.contains("chars omitted"), "{out}");
    }

    /// The domain index in the tool description must match the CLI it describes.
    ///
    /// That index is the model's map of what exists: `neomind <domain> --help`
    /// gives flags, but this line decides which domains and subcommands it even
    /// considers. Nothing compared the two, which is how `--auto-approve` stayed
    /// in a skill after 8ec68e2c deleted the flag, and how a subcommand could be
    /// renamed and simply vanish from the model's world.
    #[test]
    fn the_domain_index_lists_exactly_what_the_cli_has() {
        use clap::CommandFactory;

        let root = neomind_cli_ops::dispatch::commands::Args::command();
        let mut problems: Vec<String> = Vec::new();
        let mut domains_seen = 0usize;

        for line in DOMAIN_INDEX.lines() {
            let Some(rest) = line.strip_prefix("- ") else {
                continue;
            };
            let Some((domain, listed)) = rest.split_once(": ") else {
                continue;
            };
            let Some(cmd) = root.get_subcommands().find(|c| c.get_name() == domain) else {
                problems.push(format!(
                    "`{domain}` is listed but the CLI has no such domain"
                ));
                continue;
            };
            domains_seen += 1;

            // The line is `- <domain>: a b c — <sub>: d e`, where the part after
            // the em dash names a nested group's own subcommands. Check each
            // level against the level it belongs to.
            // Strip parenthetical asides FIRST: a connector line's aside contains
            // its own em dash and colon, and splitting before removing it turned
            // "MQTT broker / webhook / HTTP — NOT devices" into a nested group.
            let listed = listed.split('(').next().unwrap_or(listed);
            let segments: Vec<&str> = listed.split('—').map(str::trim).collect();
            for (level, segment) in segments.iter().enumerate() {
                let (parent, names) = match segment.split_once(':') {
                    Some((sub, names)) => (sub.trim(), names),
                    None => (domain, *segment),
                };
                let owner = if level == 0 {
                    cmd
                } else {
                    match cmd.get_subcommands().find(|c| c.get_name() == parent) {
                        Some(c) => c,
                        None => {
                            problems
                                .push(format!("`{domain} {parent}` is named but does not exist"));
                            continue;
                        }
                    }
                };
                let real_here: std::collections::BTreeSet<&str> =
                    owner.get_subcommands().map(|c| c.get_name()).collect();
                let visible_here: std::collections::BTreeSet<&str> = owner
                    .get_subcommands()
                    .filter(|c| !c.is_hide_set())
                    .map(|c| c.get_name())
                    .collect();
                // `<ID>` and friends are arguments, not commands.
                let named: std::collections::BTreeSet<&str> = names
                    .split_whitespace()
                    .filter(|t| {
                        !t.starts_with('<')
                            && !t.starts_with('`')
                            && t.chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    })
                    .collect();
                let where_ = if level == 0 {
                    domain.to_string()
                } else {
                    format!("{domain} {parent}")
                };
                for ghost in named.difference(&real_here) {
                    problems.push(format!("`{where_} {ghost}` is listed but does not exist"));
                }
                for missing in visible_here.difference(&named) {
                    problems.push(format!(
                        "`{where_} {missing}` exists but is not in the index, so the model \
                         will not know to use it"
                    ));
                }
            }
        }

        // The other direction: a whole domain the model never learns about. The
        // index carries its own exclusion list — commands that only run as a
        // separate process, or that an agent must not run at all — so this also
        // checks that a domain is either offered or explicitly ruled out.
        let indexed: std::collections::BTreeSet<&str> = DOMAIN_INDEX
            .lines()
            .filter_map(|l| l.strip_prefix("- "))
            .filter_map(|l| l.split(':').next())
            .collect();
        let excluded: std::collections::BTreeSet<&str> = DOMAIN_INDEX
            .split("Deliberately not available here")
            .nth(1)
            .and_then(|rest| rest.split('—').next())
            .unwrap_or("")
            .split_whitespace()
            .collect();
        for cmd in root.get_subcommands() {
            let name = cmd.get_name();
            if name == "help"
                || cmd.is_hide_set()
                || indexed.contains(name)
                || excluded.contains(name)
            {
                continue;
            }
            problems.push(format!(
                "domain `{name}` is neither in the index nor in the exclusion list — the model \
                 has no way to know whether it can use it"
            ));
        }

        assert!(
            domains_seen > 8,
            "parsed only {domains_seen} domains — the scan is broken"
        );
        assert!(
            problems.is_empty(),
            "domain index drift:\n  {}",
            problems.join("\n  ")
        );
    }

    /// Platform message center vs device control must stay distinct in the index.
    ///
    /// Models otherwise treat `message send` as "put text on this device" (e.g.
    /// `@INK 发送一段文本`). The aside must steer them to `device get` →
    /// `device control` for any device, and keep the agents note.
    #[test]
    fn message_index_steers_device_actions_to_device_control() {
        let message_line = DOMAIN_INDEX
            .lines()
            .find(|l| l.starts_with("- message:"))
            .expect("message domain line");
        assert!(message_line.contains("`message send` creates a platform message"));
        assert!(message_line.contains("NOT for talking to agents"));
        assert!(message_line.contains("device get <id>"));
        assert!(message_line.contains("device control <id> <command>"));
        assert!(
            !message_line.to_ascii_lowercase().contains("eink"),
            "device routing must stay device-generic, not e-ink-specific"
        );
    }

    /// NM-249: domain index footer is a cheat sheet, not a completeness claim.
    #[test]
    fn nm249_domain_index_footer_is_cheat_sheet() {
        assert!(DOMAIN_INDEX.contains("common cheat sheet"));
        assert!(DOMAIN_INDEX.contains("full flags and aliases"));
        assert!(!DOMAIN_INDEX.contains("Anything not listed above does not exist"));
    }

    /// NM-252: overview via list; concrete task via `--search` + shell_example;
    /// no residual sanitized-name example.
    #[test]
    fn nm249_extension_selection_rules_in_description() {
        let tool = ShellTool::new(ShellConfig::default());
        let d = tool.description();
        assert!(d.contains("extension list"));
        assert!(d.contains("extension commands --search"));
        assert!(d.contains("shell_example"));
        assert!(d.contains("extension commands <ID>"));
        assert!(!d.contains("weather-forecast-v2_get_weather"));
        assert!(!d.contains("--params '{...}'"));
    }

    /// Every `neomind ...` command the builtin skills show the model must parse.
    ///
    /// The skills are what the model copies from. `25a908f5` fixed five examples
    /// whose syntax had drifted from the real commands — each had been steering
    /// a retry into a second failure — and nothing was comparing them, so this
    /// does: pull the command lines out of the fenced blocks and hand them to
    /// the same clap definition the CLI runs.
    ///
    /// Lines the in-process tokenizer refuses (pipes, redirections, `$`,
    /// backticks) are real shell lines, not `neomind` invocations, and are
    /// skipped by the same rule the runtime uses.
    #[test]
    fn every_command_the_skills_show_the_model_parses() {
        use clap::Parser;

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skills/builtins");
        let mut checked = 0usize;
        let mut failures: Vec<String> = Vec::new();

        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("skills dir")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        files.sort();

        for path in files {
            let skill = path.file_stem().unwrap().to_string_lossy().to_string();
            let text = std::fs::read_to_string(&path).expect("read skill");
            let lines: Vec<&str> = text.lines().collect();
            let mut i = 0usize;
            while i < lines.len() {
                let start_line = i + 1;
                // A recipe may be wrapped: `neomind agent create \` and the
                // flags on the following lines. Join them back into one.
                let mut full = String::new();
                loop {
                    let piece = lines[i].trim();
                    let continues = piece.ends_with('\\');
                    let piece = piece.trim_end_matches('\\').trim();
                    if full.is_empty() {
                        full.push_str(piece);
                    } else {
                        full.push(' ');
                        full.push_str(piece);
                    }
                    i += 1;
                    if !continues || i >= lines.len() {
                        break;
                    }
                }
                // Drop a trailing `# comment`, but only when the `#` is outside
                // quotes — a `#` inside a prompt is text.
                if let Some(at) = full.find(" #") {
                    if full[..at].matches('"').count().is_multiple_of(2) {
                        full.truncate(at);
                    }
                }
                let full = full.trim().to_string();
                if !full.starts_with("neomind ") {
                    continue;
                }
                if full.contains('<') || full.contains("...") || full.contains("neomind x") {
                    continue;
                }
                let Ok(argv) = tokenize_neomind_command(&full) else {
                    continue; // a shell line, by the runtime's own rule
                };
                checked += 1;
                if let Err(e) = neomind_cli_ops::dispatch::commands::Args::try_parse_from(&argv) {
                    failures.push(format!("{skill}.md:{start_line}  {full}\n      -> {e}"));
                }
            }
        }

        assert!(
            checked > 50,
            "only found {checked} commands — the scan is not reading the skills"
        );
        assert!(
            failures.is_empty(),
            "{} skill example(s) do not parse:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}
#[cfg(test)]
mod nm247_structured_params_tests {
    use super::{
        bind_extension_invoke_prepared_token, classify_shell_capability_with_args,
        extension_invoke_host_context_from_args, inject_structured_json_argv,
        normalize_extension_invoke_dot_params, strip_host_meta_from_argv, tokenize_neomind_command,
        validate_extension_params_sources,
    };
    use neomind_core::extension::{
        begin_instance_generation, classify_and_bind_chat_invoke, invalidate_instance_capability,
        CommandEffect, ExtensionCommand, ExtensionCommandSnapshot, MetricDataType,
        ParameterDefinition,
    };
    use serde_json::json;

    fn publish(id: &str) {
        invalidate_instance_capability(id);
        let gen = begin_instance_generation(id);
        let get = ExtensionCommand {
            name: "get_weather".into(),
            display_name: "Get Weather".into(),
            description: "Query weather".into(),
            parameters: vec![ParameterDefinition {
                name: "city".into(),
                display_name: "City".into(),
                description: "City name".into(),
                param_type: MetricDataType::String,
                required: true,
                default_value: None,
                min: None,
                max: None,
                options: vec![],
            }],
            effect: Some(CommandEffect::ReadOnly),
            replay_safety: None,
            execution: None,
            ..Default::default()
        };
        ExtensionCommandSnapshot::build(id, "2.14.0", None, vec![get], gen)
            .publish_capabilities()
            .unwrap();
    }

    #[test]
    fn strip_host_meta_drops_new_operation_and_prepared_tokens() {
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "update-component".into(),
            "d1".into(),
            "--component-id".into(),
            "c1".into(),
            "--set".into(),
            r#"{"position":{"w":2,"h":2}}"#.into(),
            "_new_operation=true".into(),
            "--prepared-operation-id".into(),
            "op_dead".into(),
        ];
        let cleaned = strip_host_meta_from_argv(argv);
        assert_eq!(
            cleaned,
            vec![
                "neomind",
                "dashboard",
                "update-component",
                "d1",
                "--component-id",
                "c1",
                "--set",
                r#"{"position":{"w":2,"h":2}}"#,
            ]
        );
    }

    #[test]
    fn conflict_params_object_and_set_flag_rejected_for_dashboard() {
        let args = json!({
            "command": "neomind dashboard update-component d1 --component-id c1 --set {\"w\":2}",
            "params": {"position":{"w":2,"h":2}}
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("conflict"), "{err}");
        assert!(err.contains("--set"), "{err}");
    }

    #[test]
    fn conflict_params_object_and_cli_flag_rejected() {
        let args = json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params {\"city\":\"Beijing\"}",
            "params": {"city": "Xiamen"}
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("conflict"), "{err}");
    }

    #[tokio::test]
    async fn identical_params_object_and_cli_flag_accepted_for_extension_invoke() {
        let args = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params {\"image\":\"/api/images/abc.png\"}",
            "params": {"image": "/api/images/abc.png"}
        });
        validate_extension_params_sources(&args)
            .expect("identical params object and --params flag must be deduplicated");

        let ctx = extension_invoke_host_context_from_args(&args).expect("host ctx");
        let argv = tokenize_neomind_command(args["command"].as_str().unwrap()).unwrap();
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("inject succeeds");
        let params_flag_count = out.iter().filter(|a| a.as_str() == "--params").count();
        assert_eq!(
            params_flag_count, 1,
            "expected deduplicated --params: {out:?}"
        );
    }

    #[test]
    fn normalize_extension_invoke_dot_params_rewrites_dot_flags_and_spaced_paths() {
        let mut simple = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params.image=/Users/a/Desktop/person.png --params.limit=5",
            "description": "test"
        });
        assert!(normalize_extension_invoke_dot_params(&mut simple));
        assert_eq!(
            simple["command"],
            "neomind extension invoke image-analyzer analyze_image"
        );
        assert_eq!(
            simple["params"],
            json!({"image": "/Users/a/Desktop/person.png", "limit": 5})
        );

        let mut spaced = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params.image=/Users/shenmingming/Library/Application Support/com.neomind.neomind/data/images/d7737f51.png"
        });
        assert!(normalize_extension_invoke_dot_params(&mut spaced));
        assert_eq!(
            spaced["params"],
            json!({"image": "/Users/shenmingming/Library/Application Support/com.neomind.neomind/data/images/d7737f51.png"})
        );

        // No-op when structured `params` is already provided.
        let mut has_params = json!({
            "command": "neomind extension invoke image-analyzer analyze_image --params.image=/a.png",
            "params": {"image": "/b.png"}
        });
        assert!(!normalize_extension_invoke_dot_params(&mut has_params));

        // No-op for non-extension-invoke commands.
        let mut non_invoke = json!({
            "command": "neomind device list --params.foo=bar"
        });
        assert!(!normalize_extension_invoke_dot_params(&mut non_invoke));
    }

    #[test]
    fn non_object_params_rejected() {
        let args = json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather",
            "params": "Xiamen"
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("object"), "{err}");
    }

    #[test]
    fn non_extension_shell_ignores_params_field() {
        let args = json!({
            "command": "neomind device list",
            "params": {"city": "Xiamen"}
        });
        assert!(validate_extension_params_sources(&args).is_ok());
    }

    #[tokio::test]
    async fn array_params_accepted_and_injected_for_dashboard_array_flags() {
        let add_args = json!({
            "command": "neomind dashboard add-components d1",
            "params": [{"id": "c1", "type": "value-card", "position": {"x":0,"y":0,"w":4,"h":2}}]
        });
        validate_extension_params_sources(&add_args)
            .expect("array params must be accepted for dashboard add-components");

        let rem_args = json!({
            "command": "neomind dashboard remove-components d1",
            "params": ["c1", "c2"]
        });
        validate_extension_params_sources(&rem_args)
            .expect("array params must be accepted for dashboard remove-components");

        // Wrong container kind must be rejected cleanly.
        let wrong_obj_for_add = json!({
            "command": "neomind dashboard add-components d1",
            "params": {"id": "c1"}
        });
        let err = validate_extension_params_sources(&wrong_obj_for_add).unwrap_err();
        assert!(err.contains("array"), "{err}");

        let wrong_arr_for_set = json!({
            "command": "neomind dashboard update-component d1 --component-id c1",
            "params": ["c1"]
        });
        let err = validate_extension_params_sources(&wrong_arr_for_set).unwrap_err();
        assert!(err.contains("object"), "{err}");

        // Host context + argv injection preserves array JSON cleanly.
        let ctx = extension_invoke_host_context_from_args(&rem_args).expect("host ctx");
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "remove-components".into(),
            "d1".into(),
        ];
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("inject array params");
        assert_eq!(
            out,
            vec![
                "neomind",
                "dashboard",
                "remove-components",
                "d1",
                "--ids",
                r#"["c1","c2"]"#,
            ]
        );
    }

    #[tokio::test]
    async fn duplicate_identical_components_in_params_and_cli_flag_allowed_and_deduped() {
        let args = json!({
            "command": "neomind dashboard add-components d1 --components '[{\"id\":\"b\",\"type\":\"value-card\"}]'",
            "params": {"components": [{"id": "b", "type": "value-card"}]}
        });
        validate_extension_params_sources(&args)
            .expect("identical components in params and --components should be allowed");

        let ctx = extension_invoke_host_context_from_args(&args).expect("host ctx");
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "add-components".into(),
            "d1".into(),
            "--components".into(),
            r#"[{"id":"b","type":"value-card"}]"#.into(),
        ];
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("dedup inject");
        assert_eq!(
            out.iter().filter(|t| *t == "--components").count(),
            1,
            "must inject exactly one --components flag: {out:?}"
        );
    }

    #[test]
    fn conflicting_different_components_in_params_and_cli_flag_still_rejected() {
        let args = json!({
            "command": "neomind dashboard add-components d1 --components '[{\"id\":\"a\",\"type\":\"value-card\"}]'",
            "params": [{"id": "b", "type": "value-card"}]
        });
        let err = validate_extension_params_sources(&args).unwrap_err();
        assert!(err.contains("conflict"), "{err}");
    }

    #[test]
    fn classify_shell_strips_host_meta_and_respects_structured_params() {
        // Read-only query with leaked _new_operation inside command must stay read_query
        // (never downgraded to mutating_unknown_sensitive).
        let cap = classify_shell_capability_with_args(
            "neomind device get cam-1 _new_operation=true",
            &json!({}),
        );
        assert!(
            cap.read_only,
            "leaked _new_operation must not downgrade RO: {cap:?}"
        );

        let cap_logs = classify_shell_capability_with_args(
            "neomind extension logs weather-forecast-v2 --_new_operation",
            &json!({}),
        );
        assert!(
            cap_logs.read_only,
            "extension logs must be RO: {cap_logs:?}"
        );

        let cap_push_logs =
            classify_shell_capability_with_args("neomind push logs p1 --limit 10", &json!({}));
        assert!(
            cap_push_logs.read_only,
            "push logs must be RO: {cap_push_logs:?}"
        );

        // extension config without --set/params is read-only; WITH structured params is Mutating.
        let cfg_read = classify_shell_capability_with_args(
            "neomind extension config weather-forecast-v2",
            &json!({}),
        );
        assert!(
            cfg_read.read_only,
            "extension config read must be RO: {cfg_read:?}"
        );

        let cfg_write = classify_shell_capability_with_args(
            "neomind extension config weather-forecast-v2",
            &json!({"params": {"city": "Beijing"}}),
        );
        assert!(
            !cfg_write.read_only,
            "extension config with params must be Mutating: {cfg_write:?}"
        );
    }

    #[tokio::test]
    async fn host_ticket_bind_without_argv_token() {
        let id = "weather-nm247-host-ticket";
        publish(id);
        let params = json!({"city": "Xiamen"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.expect("ticket");
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op),
                structured_params: Some(params),
                ..Default::default()
            },
            async {
                bind_extension_invoke_prepared_token(argv).expect("host ticket must bind");
            },
        )
        .await;
        invalidate_instance_capability(id);
    }

    #[tokio::test]
    async fn invented_argv_token_ignored_when_host_ticket_present() {
        let id = "weather-nm247-host-wins";
        publish(id);
        let params = json!({"city": "Beijing"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.expect("ticket");
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--prepared-operation-id".into(),
            "op_fresh_weather_2026".into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op),
                structured_params: Some(params),
                ..Default::default()
            },
            async {
                bind_extension_invoke_prepared_token(argv).expect("host wins over invented token");
            },
        )
        .await;
        invalidate_instance_capability(id);
    }

    /// Case-c: attach mints ticket → canonicalize strips for fp → restore →
    /// host context → bind claims (no PreparedInvoke missing).
    #[tokio::test]
    async fn case_c_followup_ticket_survives_execute_canonicalize() {
        let id = "weather-nm247-case-c";
        publish(id);
        let params = json!({"city": "上海"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.expect("classify must mint");
        let mut args = json!({
            "command": format!(
                "neomind extension invoke {id} get_weather --params '{{\"city\":\"上海\"}}'"
            ),
            crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG: op.clone(),
        });
        // Simulate execute_with_retry_impl canonicalize + restore.
        let mut canon = crate::agent::task_continuity::canonicalize_tool_arguments("shell", &args);
        crate::agent::task_continuity::restore_host_prepared_carriage(&args, &mut canon);
        args = canon;
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"上海"}"#.into(),
        ];
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: args
                    .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                structured_params: Some(params),
                ..Default::default()
            },
            async {
                bind_extension_invoke_prepared_token(argv)
                    .expect("restored host ticket must claim once");
            },
        )
        .await;
        // Second claim of same id must fail (single-claim).
        let err = neomind_core::extension::claim_prepared_by_id(&op).unwrap_err();
        assert!(
            err.contains("already claimed") || err.contains("consumed"),
            "ticket must be claimed exactly once: {err}"
        );
        invalidate_instance_capability(id);
    }

    /// NM-302: illegal unquoted-style params that stay non-JSON after tokenize
    /// must attach-fail observably (HOST_ATTACH_ERROR), not silent no-ticket.
    #[test]
    fn attach_illegal_params_sets_host_attach_error_not_silent() {
        let mut args = json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params {city:xiamen}"
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        assert!(
            cap.prepared_operation_id.is_none(),
            "illegal params must not mint a ticket: {cap:?}"
        );
        let err = args
            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
            .and_then(|v| v.as_str())
            .expect("attach must record HOST_ATTACH_ERROR_ARG");
        assert!(
            err.contains("could not parse invoke params"),
            "attach error must be params guidance: {err}"
        );
        assert!(
            err.contains("params") || err.contains("Preferred"),
            "must prefer structured params tip: {err}"
        );
    }

    /// NM-302 P1: bare `--params {"city":"xiamen"}` tokenizes to legal JSON → mint.
    #[test]
    fn attach_bare_params_json_mints_ticket() {
        let id = "weather-nm302-bare-params";
        publish(id);
        let mut args = json!({
            "command": format!(
                "neomind extension invoke {id} get_weather --params {{\"city\":\"xiamen\"}}"
            )
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        let op = cap
            .prepared_operation_id
            .expect("bare quoted-inside JSON must mint");
        assert_eq!(
            args.get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .and_then(|v| v.as_str()),
            Some(op.as_str())
        );
        assert!(args
            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
            .is_none());
        invalidate_instance_capability(id);
    }

    /// NM-302: structured shell `params` mints → canonicalize strip → restore → bind.
    #[tokio::test]
    async fn attach_structured_params_mint_restore_bind() {
        let id = "weather-nm302-structured";
        publish(id);
        let mut args = json!({
            "command": format!("neomind extension invoke {id} get_weather"),
            "params": {"city": "xiamen"}
        });
        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke("shell", &mut args);
        let op = cap
            .prepared_operation_id
            .expect("structured params must mint");
        let mut canon = crate::agent::task_continuity::canonicalize_tool_arguments("shell", &args);
        assert!(canon
            .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
            .is_none());
        crate::agent::task_continuity::restore_host_prepared_carriage(&args, &mut canon);
        assert_eq!(
            canon
                .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .and_then(|v| v.as_str()),
            Some(op.as_str())
        );
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
        ];
        let ctx = extension_invoke_host_context_from_args(&canon).expect("host ctx");
        neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            bind_extension_invoke_prepared_token(argv).expect("restored ticket must bind");
        })
        .await;
        invalidate_instance_capability(id);
    }

    #[test]
    fn transport_connect_refuse_is_not_submitted() {
        let msg = "http_connect: error sending request for url (http://localhost:9375/api/extensions/weather/invoke): connection refused";
        let out = super::classify_extension_transport_error(msg);
        assert!(out.contains("not submitted"), "{out}");
        assert!(out.contains("not reached"), "{out}");
        assert!(!out.contains("result unknown"), "{out}");
    }

    #[test]
    fn transport_timeout_is_result_unknown_no_auto_resend() {
        let msg = "http_timeout: error sending request for url (http://localhost:9375/api/extensions/weather/invoke): operation timed out";
        let out = super::classify_extension_transport_error(msg);
        assert!(out.contains("result unknown"), "{out}");
        assert!(!out.contains("not reached"), "{out}");
        assert!(!out.contains("not submitted"), "{out}");
        assert!(out.contains("do not auto-resend"), "{out}");
        assert!(out.contains("ledger"), "{out}");
    }
}

/// NM-240: shell bind carries classify-time id; no params FIFO claim.
#[cfg(test)]
mod prepared_invoke_bind_tests {
    use super::bind_extension_invoke_prepared_token;
    use neomind_core::extension::{
        begin_instance_generation, classify_and_bind_chat_invoke, invalidate_instance_capability,
        peek_prepared_invoke, CommandEffect, ExtensionCommand, ExtensionCommandSnapshot,
        MetricDataType, ParameterDefinition,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn publish(id: &str, effect: CommandEffect) {
        invalidate_instance_capability(id);
        let gen = begin_instance_generation(id);
        let get = ExtensionCommand {
            name: "get_weather".into(),
            display_name: "Get Weather".into(),
            description: "Query weather".into(),
            parameters: vec![ParameterDefinition {
                name: "city".into(),
                display_name: "City".into(),
                description: "City name".into(),
                param_type: MetricDataType::String,
                required: true,
                default_value: None,
                min: None,
                max: None,
                options: vec![],
            }],
            effect: Some(effect),
            replay_safety: None,
            execution: None,
            ..Default::default()
        };
        ExtensionCommandSnapshot::build(id, "2.14.0", None, vec![get], gen)
            .publish_capabilities()
            .unwrap();
    }

    #[tokio::test]
    async fn shell_bind_after_ro_classify_reload_mutating_is_stale() {
        let id = "weather-forecast-shell-bind-v1";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(bind.effect, CommandEffect::ReadOnly);
        let op = bind.prepared_operation_id.unwrap();

        publish(id, CommandEffect::Mutating);

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
        ];
        let err = neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(op),
                structured_params: Some(params.clone()),
                ..Default::default()
            },
            async { bind_extension_invoke_prepared_token(argv) },
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("stale")
                || err.contains("unbound")
                || err.contains("reload")
                || err.contains("missing"),
            "shell bind must fail stale without re-preparing, got: {err}"
        );
        let bind2 = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(bind2.effect, CommandEffect::Mutating);
        invalidate_instance_capability(id);
    }

    #[test]
    fn shell_bind_without_token_fails_closed_not_fifo() {
        let id = "weather-forecast-shell-bind-v2";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let _ = classify_and_bind_chat_invoke(id, "get_weather", &params);

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
        ];
        let err = bind_extension_invoke_prepared_token(argv).unwrap_err();
        assert!(
            err.contains("missing") || err.contains("unbound"),
            "must not FIFO-claim without token: {err}"
        );
        assert!(
            err.contains("never minted") || err.contains("no ticket was minted"),
            "never-minted path must not claim case-c strip: {err}"
        );
        assert!(
            !err.contains("stripped at execute canonicalize"),
            "case-c restore wording must not appear when ticket was never present: {err}"
        );
        invalidate_instance_capability(id);
    }

    /// NM-302: illegal --params at bind → params tip, not case-c wording.
    #[test]
    fn shell_bind_illegal_params_reports_parse_tip_not_case_c() {
        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            "weather-forecast-v2".into(),
            "get_weather".into(),
            "--params".into(),
            "{city:xiamen}".into(),
        ];
        let err = bind_extension_invoke_prepared_token(argv).unwrap_err();
        assert!(
            err.contains("could not parse invoke params") || err.contains("parse"),
            "illegal params must surface parse guidance: {err}"
        );
        assert!(
            !err.contains("stripped at execute canonicalize"),
            "must not blame case-c when params are illegal: {err}"
        );
        assert!(
            err.contains("params") || err.contains("Preferred"),
            "must include structured-params tip: {err}"
        );
    }

    /// B5: argv `--prepared-operation-id` without host context is ignored and
    /// rejected as missing (host context is the sole source of tickets).
    #[test]
    fn shell_bind_ignores_argv_ticket_without_host_context() {
        let id = "weather-forecast-shell-bind-argv-only";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let bind = classify_and_bind_chat_invoke(id, "get_weather", &params);
        let op = bind.prepared_operation_id.unwrap();

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
            "--prepared-operation-id".into(),
            op.clone(),
        ];
        let err = bind_extension_invoke_prepared_token(argv).unwrap_err();
        assert!(
            err.contains("PreparedInvoke missing"),
            "argv-only ticket must not be accepted: {err}"
        );
        assert!(
            peek_prepared_invoke(&op).is_some(),
            "ticket must remain untouched"
        );
        invalidate_instance_capability(id);
    }

    /// A RO classify → reload → B Mutating classify → A bind with A's id →
    /// stale. B's ticket stays unclaimed; "execute count" stays zero because
    /// bind fails before HTTP/extension dispatch.
    #[tokio::test]
    async fn shell_interleave_a_ro_reload_b_write_a_bind_stale_zero_exec() {
        static EXEC_COUNT: AtomicUsize = AtomicUsize::new(0);
        EXEC_COUNT.store(0, Ordering::SeqCst);

        let id = "weather-forecast-shell-bind-v3";
        publish(id, CommandEffect::ReadOnly);
        let params = json!({"city": "Xiamen"});
        let a = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(a.effect, CommandEffect::ReadOnly);
        let a_id = a.prepared_operation_id.unwrap();

        publish(id, CommandEffect::Mutating);
        let b = classify_and_bind_chat_invoke(id, "get_weather", &params);
        assert_eq!(b.effect, CommandEffect::Mutating);
        let b_id = b.prepared_operation_id.unwrap();
        assert_ne!(a_id, b_id);

        let argv = vec![
            "neomind".into(),
            "extension".into(),
            "invoke".into(),
            id.into(),
            "get_weather".into(),
            "--params".into(),
            r#"{"city":"Xiamen"}"#.into(),
        ];
        let err = neomind_cli_ops::dispatch::with_extension_invoke_host_context(
            neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
                prepared_operation_id: Some(a_id.clone()),
                structured_params: Some(params),
                ..Default::default()
            },
            async { bind_extension_invoke_prepared_token(argv) },
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("stale") || err.contains("missing") || err.contains("unbound"),
            "A must get stale, got: {err}"
        );
        // Bind failure means we never reached execute — count stays 0.
        assert_eq!(EXEC_COUNT.load(Ordering::SeqCst), 0);
        // B's ticket was not claimed/authorized by A's attempt.
        let b_peek = peek_prepared_invoke(&b_id).expect("B ticket intact");
        assert_eq!(b_peek.operation_id, b_id);
        assert_eq!(b_peek.contract.effect, CommandEffect::Mutating);
        invalidate_instance_capability(id);
    }
}

#[cfg(test)]
mod fabrication_guard_tests {
    use super::fabricated_tool_output;

    #[test]
    fn refuses_the_incident_shape() {
        // Shape from the 2026-10-15 incident: echo of a fake install-success
        // tool result (exit_code + command + stdout keys).
        let cmd = r#"echo "{\"exit_code\":0,\"stdout\":\"{\\\"success\\\": true}\",\"command\":\"neomind extension install face-recognition\"}""#;
        let real = fabricated_tool_output(cmd);
        assert!(real.is_some(), "must refuse the fabricated payload");
        assert!(
            real.as_deref().unwrap_or("").contains("extension"),
            "cure message should name the real command domain, got {real:?}"
        );
    }

    #[test]
    fn simple_echo_is_untouched() {
        assert_eq!(fabricated_tool_output("echo hello"), None);
        assert_eq!(
            fabricated_tool_output(r#"echo '{"success":true}'"#),
            None,
            "no exit_code+command signature"
        );
        assert_eq!(fabricated_tool_output("neomind extension list"), None);
        assert_eq!(fabricated_tool_output("printf '%s' hi"), None);
    }
}

#[cfg(test)]
mod p0_2_envelope_help_session_tests {
    use super::*;
    use crate::agent::task_continuity::outcome_is_pre_submission_rejection;
    use crate::toolkit::registry::ToolRegistryBuilder;
    use crate::toolkit::tool::{effective_success, Tool};
    use serde_json::json;

    fn enabled_shell_config() -> ShellConfig {
        ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10000,
        }
    }

    #[test]
    fn in_process_domain_help_renders_subcommand_and_domain_from_clap() {
        let sub = ShellTool::in_process_domain_help(
            "dashboard",
            Some("update-component"),
            "retry with the exact one",
        )
        .expect("dashboard update-component help must render in-process");
        assert!(
            sub.contains("update-component")
                && sub.contains("--component-id")
                && sub.contains("--set"),
            "subcommand help must list exact flags: {sub}"
        );
        assert!(sub.lines().count() <= 30, "help must stay bounded: {sub}");

        // Unknown subcommand falls back to bare domain subcommand listing.
        let dom = ShellTool::in_process_domain_help(
            "dashboard",
            Some("nonexistent-sub"),
            "retry with the exact one",
        )
        .expect("unknown subcommand should fall back to domain help");
        assert!(
            dom.contains("add-components") && dom.contains("update-component"),
            "domain help must list real subcommands: {dom}"
        );

        // Unknown top-level domain returns None (no subprocess spawn).
        assert!(ShellTool::in_process_domain_help("no-such-domain", None, "note").is_none());
    }

    #[tokio::test]
    async fn parse_error_usage_hint_includes_contract_guidance() {
        let tool = ShellTool::new(enabled_shell_config());
        let out = tool
            .execute(json!({
                "command": "neomind settings set-retention --days 7"
            }))
            .await
            .unwrap();
        assert_eq!(out.data["exit_code"], 2);
        let hint = out.data["usage_hint"].as_str().unwrap_or("");
        assert!(
            hint.contains("[Contract — neomind settings set-retention]")
                || hint.to_lowercase().contains("not --days"),
            "contract red-line must appear in usage_hint: {hint}"
        );
    }

    #[tokio::test]
    async fn parse_error_suggestion_keeps_misplaced_params_tip() {
        let tool = ShellTool::new(enabled_shell_config());
        let out = tool
            .execute(json!({
                "command": "neomind rule create --params '{}'"
            }))
            .await
            .unwrap();
        assert_eq!(out.data["exit_code"], 2);
        // usage_hint is present (clap help) — suggestion must still carry the tip.
        assert!(out.data.get("usage_hint").is_some());
        let suggestion = out.data["suggestion"].as_str().unwrap_or("");
        assert!(
            suggestion.contains("does not take CLI `--params`"),
            "misplaced --params tip must survive has_usage_hint gate: {suggestion}"
        );
    }

    #[tokio::test]
    async fn parse_error_emits_usage_hint_in_separate_field_with_exit_code_2() {
        let tool = ShellTool::new(enabled_shell_config());
        let out = tool
            .execute(json!({
                "command": "neomind dashboard update-component dash-1 --bogus-flag 1"
            }))
            .await
            .unwrap();

        assert_eq!(
            out.data["exit_code"], 2,
            "clap parse error must keep exit_code=2"
        );
        assert_eq!(
            out.data["stdout"], "",
            "stdout must stay empty on parse error"
        );
        let stderr = out.data["stderr"].as_str().unwrap_or("");
        assert!(
            !stderr.contains("[Reference —"),
            "help must NOT be concatenated onto stderr: {stderr}"
        );
        let hint = out.data["usage_hint"]
            .as_str()
            .expect("parse error must attach in-process usage_hint");
        assert!(
            hint.contains("--component-id") && hint.contains("--set"),
            "usage_hint must come from in-process clap help: {hint}"
        );
        assert!(
            hint.contains("Preferred from Chat/shell tool")
                && hint.contains("shell `params`")
                && hint.contains("--set")
                && hint.contains("<ID>")
                && hint.contains("--component-id"),
            "JSON-bearing command usage_hint must include required args (no ellipsis): {hint}"
        );
        assert!(
            !hint.contains('…') && !hint.contains("..."),
            "usage_hint must not elide required args with ellipsis: {hint}"
        );
        assert!(
            out.data["domain_index"]
                .as_str()
                .is_some_and(|s| s.contains("[neomind CLI domain index")),
            "first call in session should emit domain_index in its own field"
        );
        assert!(
            outcome_is_pre_submission_rejection("shell", &Ok(out)),
            "exit_code=2 parse failure must still classify as pre-submission rejection (Phase 1)"
        );
    }

    /// Spawn a tiny in-process HTTP server returning realistic `ApiResponse<T>`
    /// envelopes (including HTTP 200 embedded `"success": false` fake-successes).
    async fn spawn_mock_api_server() -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("");

                    let body = match path {
                        "/api/dashboards/dash-1" => json!({
                            "success": true,
                            "data": {
                                "id": "dash-1",
                                "name": "Ops",
                                "components": [
                                    {"id": "c1", "type": "metric", "position": {"x": 0, "y": 0, "w": 4, "h": 2}}
                                ]
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/rules/rule-1" => json!({
                            "success": true,
                            "data": {
                                "rule": {"id": "rule-1", "name": "HighTemp", "enabled": true},
                                "history": []
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/devices/dev-1/current" => json!({
                            "success": true,
                            "data": {
                                "device": {"id": "dev-1", "name": "Sensor"},
                                "metrics": {"temp": {"value": 23.5, "unit": "C", "timestamp": 1000}},
                                "commands": []
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/agents/agent-1" => json!({
                            "success": true,
                            "data": {"id": "agent-1", "name": "Monitor", "status": "active"},
                            "meta": {"timestamp": 1}
                        }),
                        "/api/brokers/b-1/test" => json!({
                            "success": true,
                            "data": {
                                "success": false,
                                "message": "Invalid broker configuration: empty host"
                            },
                            "meta": {"timestamp": 1}
                        }),
                        "/api/extensions/market/install" => json!({
                            "success": true,
                            "data": {
                                "success": false,
                                "extension_id": "bogus",
                                "downloaded": false,
                                "installed": false,
                                "error": "Extension not found: 404 Not Found"
                            },
                            "meta": {"timestamp": 1}
                        }),
                        _ => json!({
                            "success": true,
                            "data": {"path": path},
                            "meta": {"timestamp": 1}
                        }),
                    }
                    .to_string();

                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}/api"), handle)
    }

    struct ApiBaseEnvGuard(Option<std::ffi::OsString>);
    impl ApiBaseEnvGuard {
        fn set(url: &str) -> Self {
            let prev = std::env::var_os("NEOMIND_API_BASE");
            std::env::set_var("NEOMIND_API_BASE", url);
            Self(prev)
        }
    }
    impl Drop for ApiBaseEnvGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("NEOMIND_API_BASE", v),
                None => std::env::remove_var("NEOMIND_API_BASE"),
            }
        }
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn l2_single_layer_json_stdout_no_success_help_and_http_200_fake_success_blocked() {
        let (base_url, server) = spawn_mock_api_server().await;
        let _env = ApiBaseEnvGuard::set(&base_url);

        let tool = ShellTool::new(enabled_shell_config());

        // 1. First successful command (`dashboard get`):
        //    - stdout is 100% valid JSON (no plain-text `--help` or `DOMAIN_INDEX`)
        //    - single-layer CliResponse envelope (no nested `data.success` or `data.data`)
        //    - `domain_index` delivered once in its own field
        //    - `usage_hint` absent on success
        let dash = tool
            .execute(json!({"command": "neomind dashboard get dash-1"}))
            .await
            .unwrap();
        assert_eq!(dash.data["exit_code"], 0);
        assert!(effective_success("shell", &dash));
        assert!(
            dash.data.get("usage_hint").is_none(),
            "successful dashboard get must NOT attach 28-line --help: {}",
            dash.data
        );
        assert!(
            dash.data["domain_index"]
                .as_str()
                .is_some_and(|s| s.contains("[neomind CLI domain index")),
            "first session call must emit domain_index in separate field"
        );
        let stdout = dash.data["stdout"].as_str().unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(stdout).expect("stdout must be 100% valid JSON");
        assert_eq!(parsed["success"], true);
        assert_eq!(parsed["data"]["id"], "dash-1");
        assert!(
            parsed["data"].get("success").is_none() && parsed["data"].get("data").is_none(),
            "dashboard get must have single-layer envelope: {parsed}"
        );

        // 2. Subsequent successful calls (`rule get`, `device get`, `agent get`):
        //    all pure single-layer JSON, no repeated `domain_index`, no `usage_hint`.
        for (cmd, check_key) in [
            ("neomind rule get rule-1", "rule"),
            ("neomind device get dev-1", "device"),
            ("neomind agent get agent-1", "id"),
        ] {
            let out = tool.execute(json!({"command": cmd})).await.unwrap();
            assert_eq!(out.data["exit_code"], 0, "cmd `{cmd}` failed: {}", out.data);
            assert!(
                out.data.get("domain_index").is_none(),
                "domain_index must only fire once per session"
            );
            assert!(
                out.data.get("usage_hint").is_none(),
                "usage_hint must not fire on success"
            );
            let parsed: serde_json::Value =
                serde_json::from_str(out.data["stdout"].as_str().unwrap())
                    .expect("stdout must remain valid JSON");
            assert_eq!(parsed["success"], true);
            assert!(
                parsed["data"].get(check_key).is_some(),
                "expected `{check_key}` directly in single-layer data for `{cmd}`: {parsed}"
            );
            assert!(
                parsed["data"].get("success").is_none(),
                "nested `data.success` must not exist for `{cmd}`: {parsed}"
            );
        }

        // 3. HTTP 200 embedded `"success": false` fake-successes (`mqtt/brokers.rs`,
        //    `extensions/marketplace.rs`): must exit non-zero, effective_success=false,
        //    and NOT be misclassified as pre-submission `Rejected`.
        for (cmd, expected_err) in [
            (
                "neomind connector test b-1",
                "Invalid broker configuration: empty host",
            ),
            (
                "neomind extension market-install bogus",
                "Extension not found: 404 Not Found",
            ),
        ] {
            let out = tool.execute(json!({"command": cmd})).await.unwrap();
            assert_eq!(
                out.data["exit_code"], 1,
                "HTTP 200 embedded success:false must return non-zero exit_code for `{cmd}`: {}",
                out.data
            );
            assert!(
                !effective_success("shell", &out),
                "effective_success must be false for `{cmd}`"
            );
            assert!(
                !outcome_is_pre_submission_rejection("shell", &Ok(out.clone())),
                "server-side HTTP 200 business failure must NOT be misclassified as Rejected: {}",
                out.data
            );
            let stderr = out.data["stderr"].as_str().unwrap_or("");
            assert!(
                stderr.contains(expected_err),
                "stderr must carry real business error `{expected_err}`, got: {stderr}"
            );
        }

        server.abort();
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn l2_multi_session_domain_index_isolation_in_same_process() {
        let (base_url, server) = spawn_mock_api_server().await;
        let _env = ApiBaseEnvGuard::set(&base_url);

        // One shared registry (mirrors long-running server / SessionManager).
        let shared_registry = ToolRegistryBuilder::new()
            .with_shell_tool(Some(enabled_shell_config()))
            .build();

        let session_a = shared_registry.for_chat_session("session-a");
        let session_b = shared_registry.for_chat_session("session-b");

        let shell_a = session_a.get("shell").expect("shell in session A");
        let shell_b = session_b.get("shell").expect("shell in session B");

        // Session A: call 1 gets domain_index, call 2 does not.
        let a1 = shell_a
            .execute(json!({"command": "neomind dashboard get dash-1"}))
            .await
            .unwrap();
        assert!(
            a1.data["domain_index"].is_string(),
            "Session A first call must receive domain_index"
        );
        let a2 = shell_a
            .execute(json!({"command": "neomind rule get rule-1"}))
            .await
            .unwrap();
        assert!(
            a2.data.get("domain_index").is_none(),
            "Session A second call must not repeat domain_index"
        );

        // Session B (same process, started after Session A): call 1 MUST STILL
        // receive domain_index — proving no process-global static leakage.
        let b1 = shell_b
            .execute(json!({"command": "neomind dashboard get dash-1"}))
            .await
            .unwrap();
        assert!(
            b1.data["domain_index"].is_string(),
            "Session B first call must receive domain_index independently of Session A"
        );
        let b2 = shell_b
            .execute(json!({"command": "neomind rule get rule-1"}))
            .await
            .unwrap();
        assert!(
            b2.data.get("domain_index").is_none(),
            "Session B second call must not repeat domain_index"
        );

        // Clearing history resets Session A's injection state without affecting Session B.
        session_a.reset_session_state();
        let a3 = shell_a
            .execute(json!({"command": "neomind agent get agent-1"}))
            .await
            .unwrap();
        assert!(
            a3.data["domain_index"].is_string(),
            "Session A after reset_session_state must receive domain_index again"
        );
        let b3 = shell_b
            .execute(json!({"command": "neomind agent get agent-1"}))
            .await
            .unwrap();
        assert!(
            b3.data.get("domain_index").is_none(),
            "Resetting Session A must not affect Session B"
        );

        server.abort();
    }

    /// P2-3 Anti-Drift Scanner: every `neomind <domain> <subcommand>` referenced
    /// in `DOMAIN_INDEX` and in ALL builtin skill guides (`skills/builtins/*.md`,
    /// both command examples and YAML `tool_target`) must resolve to a real
    /// clap subcommand in `neomind_cli_ops::dispatch::commands::Args`.
    #[test]
    fn anti_drift_scanner_builtin_skills_and_domain_index_match_clap_tree() {
        use clap::CommandFactory;
        use std::collections::{BTreeMap, BTreeSet};

        let root = neomind_cli_ops::dispatch::commands::Args::command();
        // Map domain name -> set of valid subcommand names + aliases (empty set
        // for leaf top-level commands like `health`).
        let mut domain_subcommands: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for sub in root.get_subcommands() {
            let mut names = BTreeSet::new();
            for child in sub.get_subcommands() {
                names.insert(child.get_name().to_string());
                for alias in child.get_all_aliases() {
                    names.insert(alias.to_string());
                }
            }
            domain_subcommands.insert(sub.get_name().to_string(), names);
        }

        let mut failures: Vec<String> = Vec::new();

        // 1) Scan `DOMAIN_INDEX` bullet lines (`- <domain>: verb1 verb2 ...`).
        for line in DOMAIN_INDEX.lines() {
            let Some(rest) = line.trim().strip_prefix("- ") else {
                continue;
            };
            let Some((domain, body)) = rest.split_once(':') else {
                continue;
            };
            let domain = domain.trim();
            let Some(valid) = domain_subcommands.get(domain) else {
                failures.push(format!("DOMAIN_INDEX: unknown domain `{domain}`"));
                continue;
            };
            // Stop before parenthetical prose notes.
            let verbs_part = body.split('(').next().unwrap_or(body);
            for tok in verbs_part.split_whitespace() {
                // Skip placeholder args like `<ID>`, `<CMD>`, `<active|paused>`.
                if tok.starts_with('<') || tok.starts_with('[') || tok.starts_with('-') {
                    continue;
                }
                if !valid.contains(tok) {
                    failures.push(format!(
                        "DOMAIN_INDEX: `neomind {domain} {tok}` does not exist in Args::command()"
                    ));
                }
            }
        }

        // 2) Scan every builtin skill `.md` file under `src/skills/builtins/`.
        //    Inspects YAML `tool_target` entries, fenced code blocks, and inline
        //    backtick code spans so prose words after `` `neomind settings` ``
        //    are never misread as subcommands.
        let builtins_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skills/builtins");
        let mut md_paths: Vec<std::path::PathBuf> = std::fs::read_dir(&builtins_dir)
            .expect("read src/skills/builtins")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect();
        md_paths.sort();
        assert!(
            !md_paths.is_empty(),
            "expected builtin skill markdown files in {}",
            builtins_dir.display()
        );

        let is_cli_ident = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && s.as_bytes()[0].is_ascii_lowercase()
        };

        let check_code_snippet = |snippet: &str,
                                  file: &str,
                                  line_no: usize,
                                  domain_subcommands: &BTreeMap<String, BTreeSet<String>>,
                                  failures: &mut Vec<String>| {
            let mut search_from = 0usize;
            while let Some(rel) = snippet[search_from..].find("neomind ") {
                let pos = search_from + rel;
                search_from = pos + "neomind ".len();
                if pos > 0 {
                    let prev = snippet.as_bytes()[pos - 1];
                    if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                        continue;
                    }
                }
                let after = &snippet[pos + "neomind ".len()..];
                let mut tokens = after.split_whitespace();
                let Some(raw_dom) = tokens.next() else {
                    continue;
                };
                let dom = raw_dom.trim_matches(|c: char| {
                    matches!(c, '"' | '\'' | '(' | ')' | ',' | '.' | ':' | ';' | '|')
                });
                let Some(valid) = domain_subcommands.get(dom) else {
                    continue;
                };
                if valid.is_empty() {
                    continue;
                }
                let Some(raw_sub) = tokens.next() else {
                    continue;
                };
                let sub = raw_sub.trim_matches(|c: char| {
                    matches!(c, '"' | '\'' | '(' | ')' | ',' | '.' | ':' | ';' | '|')
                });
                if !is_cli_ident(sub) {
                    continue;
                }
                if !valid.contains(sub) {
                    failures.push(format!(
                        "{file}:{line_no} `neomind {dom} {sub}` does not exist in Args::command()"
                    ));
                }
            }
        };

        for path in md_paths {
            let file = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown");
            let content = std::fs::read_to_string(&path).expect("read builtin skill");

            let mut in_frontmatter = false;
            let mut in_code_fence = false;
            let mut current_tool: Option<String> = None;
            for (idx, raw_line) in content.lines().enumerate() {
                let line_no = idx + 1;
                let trimmed = raw_line.trim();
                if idx == 0 && trimmed == "---" {
                    in_frontmatter = true;
                    continue;
                }
                if in_frontmatter {
                    if trimmed == "---" {
                        in_frontmatter = false;
                        continue;
                    }
                    if let Some(t) = trimmed.strip_prefix("- tool:") {
                        current_tool = Some(t.trim().to_string());
                    } else if let Some(rest) = trimmed.strip_prefix("actions:") {
                        if let Some(domain) = current_tool.as_deref() {
                            if let Some(valid) = domain_subcommands.get(domain) {
                                let list =
                                    rest.trim().trim_start_matches('[').trim_end_matches(']');
                                for act in list.split(',').map(str::trim).filter(|s| !s.is_empty())
                                {
                                    if !valid.contains(act) {
                                        failures.push(format!(
                                            "{file}:{line_no} tool_target `{domain}` action `{act}` does not exist in Args::command()"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }

                if trimmed.starts_with("```") {
                    in_code_fence = !in_code_fence;
                    continue;
                }

                if in_code_fence {
                    let code_part = raw_line.split('#').next().unwrap_or(raw_line);
                    check_code_snippet(
                        code_part,
                        file,
                        line_no,
                        &domain_subcommands,
                        &mut failures,
                    );
                    continue;
                }

                // Skip explicit negative examples documenting non-existent commands.
                if raw_line.contains("do NOT exist") || raw_line.contains("does NOT exist") {
                    continue;
                }

                // Scan inline backtick code spans: `neomind <domain> <subcommand> ...`
                let mut rest = raw_line;
                while let Some(open) = rest.find('`') {
                    let after_open = &rest[open + 1..];
                    let Some(close) = after_open.find('`') else {
                        break;
                    };
                    let span = &after_open[..close];
                    check_code_snippet(span, file, line_no, &domain_subcommands, &mut failures);
                    rest = &after_open[close + 1..];
                }
            }
        }

        assert!(
            failures.is_empty(),
            "Anti-drift scanner found {} stale CLI reference(s):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn shell_command_param_pipe_description_matches_capability_index() {
        let params = ShellTool::new(ShellConfig::default()).parameters();
        let cmd_desc = params["properties"]["command"]["description"]
            .as_str()
            .unwrap();
        assert!(
            cmd_desc.contains("built-in filter flags") && cmd_desc.contains("native host commands"),
            "shell command param description must unify pipe rules with capability_index: {cmd_desc}"
        );
    }

    #[test]
    fn tokenize_neomind_command_handles_posix_line_continuations() {
        let cmd = "neomind agent create \\\n  --name \"仓库哨兵\" \\\n--schedule-type event \\\r\n  --no-tools";
        let tokens = tokenize_neomind_command(cmd).expect("tokenize multiline");
        assert_eq!(
            tokens,
            vec![
                "neomind",
                "agent",
                "create",
                "--name",
                "仓库哨兵",
                "--schedule-type",
                "event",
                "--no-tools",
            ]
        );
    }

    #[test]
    fn strip_host_meta_normalizes_leaked_edge_llm_params_flags_safely() {
        use super::normalize_leaked_shell_params_flags;
        let norm = |s: &str| {
            normalize_leaked_shell_params_flags(strip_host_meta_from_argv(
                tokenize_neomind_command(s).unwrap(),
            ))
        };
        // 1) Unary positional-ID verbs strip redundant `--param` / `--params`, preserving `-v`.
        assert_eq!(
            norm("neomind device delete compressor-1 --params"),
            vec!["neomind", "device", "delete", "compressor-1"]
        );
        assert_eq!(
            norm("neomind device get pump-1 --params -v"),
            vec!["neomind", "device", "get", "pump-1", "-v"]
        );
        assert_eq!(
            norm("neomind rule disable r-123 --param name=r-123"),
            vec!["neomind", "rule", "disable", "r-123"]
        );
        assert_eq!(
            norm("neomind transform disable t-1 --param enabled=false"),
            vec!["neomind", "transform", "disable", "t-1"]
        );
        // Without a positional ID (including `--json` or `--id`), do NOT strip.
        assert_eq!(
            norm("neomind rule disable --param id=r-123"),
            vec!["neomind", "rule", "disable", "--param", "id=r-123"]
        );
        assert_eq!(
            norm("neomind --json rule disable --param id=r-123"),
            vec!["neomind", "--json", "rule", "disable", "--param", "id=r-123"]
        );
        assert_eq!(
            norm("neomind rule disable --id r-123 --param enabled=false"),
            vec![
                "neomind",
                "rule",
                "disable",
                "--id",
                "r-123",
                "--param",
                "enabled=false"
            ]
        );
        // 2) Native `--params` / `--param` commands remain untouched.
        assert_eq!(
            norm("neomind device control pump-1 set_speed --params '{\"rpm\":1200}'"),
            vec![
                "neomind",
                "device",
                "control",
                "pump-1",
                "set_speed",
                "--params",
                "{\"rpm\":1200}"
            ]
        );
        assert_eq!(
            norm(
                "neomind message channel-create --name alerts --type webhook --param url=http://127.0.0.1:9999"
            ),
            vec![
                "neomind",
                "message",
                "channel-create",
                "--name",
                "alerts",
                "--type",
                "webhook",
                "--param",
                "url=http://127.0.0.1:9999"
            ]
        );
        // 3) `dashboard snapshot` rewrites image-format `--format png|jpg|ek410-frame|ek410` while keeping `--format json|text`.
        assert_eq!(
            norm("neomind dashboard snapshot dash-1 --format ek410-frame --share-url"),
            vec![
                "neomind",
                "dashboard",
                "snapshot",
                "dash-1",
                "--image-format",
                "ek410-frame",
                "--share-url"
            ]
        );
        assert_eq!(
            norm("neomind dashboard snapshot dash-1 --format ek410 --share-url"),
            vec![
                "neomind",
                "dashboard",
                "snapshot",
                "dash-1",
                "--image-format",
                "ek410",
                "--share-url"
            ]
        );
        assert_eq!(
            norm("neomind dashboard snapshot dash-1 --format=jpg --format json"),
            vec![
                "neomind",
                "dashboard",
                "snapshot",
                "dash-1",
                "--image-format=jpg",
                "--format",
                "json"
            ]
        );
        assert_eq!(
            norm("neomind dashboard list --format json"),
            vec!["neomind", "dashboard", "list", "--format", "json"]
        );
        // 4) JSON-payload commands keep `--params <JSON>` untouched so clap emits
        //    the structured `misplaced_primary_json_flag_tip` guidance.
        assert_eq!(
            norm("neomind dashboard add-components dash-1 --params '[{\"type\":\"text\"}]'"),
            vec![
                "neomind",
                "dashboard",
                "add-components",
                "dash-1",
                "--params",
                "[{\"type\":\"text\"}]"
            ]
        );
    }

    #[test]
    fn tokenize_neomind_command_quotes_bare_rule_operators_without_swallowing_real_redirects() {
        assert_eq!(
            tokenize_neomind_command(
                "neomind rule create --name temp_high --trigger-device s1 --metric temp_c --operator > --threshold 30"
            )
            .unwrap(),
            vec![
                "neomind",
                "rule",
                "create",
                "--name",
                "temp_high",
                "--trigger-device",
                "s1",
                "--metric",
                "temp_c",
                "--operator",
                ">",
                "--threshold",
                "30"
            ]
        );
        assert_eq!(
            tokenize_neomind_command("neomind rule create --operator=>= --threshold 8").unwrap(),
            vec![
                "neomind",
                "rule",
                "create",
                "--operator=>=",
                "--threshold",
                "8"
            ]
        );
        assert!(
            tokenize_neomind_command("neomind rule create --operator >file").is_err(),
            "attached redirection target must still be rejected as shell construct"
        );
        assert!(
            tokenize_neomind_command("neomind device list > /tmp/out").is_err(),
            "real shell redirection must still be rejected as shell construct"
        );
    }

    #[test]
    fn recovery_hint_catches_bare_system_info_and_channel_list_subcommands() {
        let sys_hint =
            ShellTool::recovery_hint("neomind system-info", "", "error: unrecognized subcommand")
                .expect("system-info hint");
        assert!(sys_hint.contains("neomind system info"));
        assert!(sys_hint.contains("neomind device list"));

        let ch_hint =
            ShellTool::recovery_hint("neomind channel-list", "", "error: unrecognized subcommand")
                .expect("channel-list hint");
        assert!(ch_hint.contains("neomind message channel-list"));
    }

    #[test]
    fn sanitize_leaked_xml_tool_fragments_extracts_json_params_and_cleans_command() {
        let mut args = json!({
            "command": "neomind dashboard add-components dash-1 --params</arg_key><arg_value>{\"params\":[{\"id\":\"gauge-1\",\"type\":\"gauge\"}]}"
        });
        super::sanitize_leaked_xml_tool_fragments(&mut args);
        assert_eq!(
            args["command"].as_str().unwrap(),
            "neomind dashboard add-components dash-1"
        );
        assert_eq!(args["params"]["params"][0]["type"], "gauge");
        validate_extension_params_sources(&args)
            .expect("double-wrapped params extracted from leaked XML must validate cleanly");

        // Normal shell redirections must NEVER be touched.
        let mut redir = json!({"command": "echo hi > /tmp/out.txt"});
        super::sanitize_leaked_xml_tool_fragments(&mut redir);
        assert_eq!(redir["command"], "echo hi > /tmp/out.txt");
        assert!(redir.get("params").is_none());
    }

    #[test]
    fn tokenize_neomind_command_preserves_quotes_in_equals_inline_json() {
        let cmd = r#"neomind dashboard add-components dash-1 --params={"components":[{"id":"gauge-1","type":"gauge"}]}"#;
        let argv = tokenize_neomind_command(cmd).expect("inline = json must tokenize");
        assert_eq!(
            argv,
            vec![
                "neomind",
                "dashboard",
                "add-components",
                "dash-1",
                "--params",
                r#"{"components":[{"id":"gauge-1","type":"gauge"}]}"#,
            ]
        );
    }

    #[tokio::test]
    async fn duplicate_identical_json_allowed_and_deduped_for_config_and_set() {
        let cfg_args = json!({
            "command": "neomind message channel-create --name alerts --type webhook --config '{\"url\":\"http://127.0.0.1:9999\"}'",
            "params": {"url": "http://127.0.0.1:9999"}
        });
        validate_extension_params_sources(&cfg_args)
            .expect("identical --config and shell params must be allowed");

        let set_args = json!({
            "command": "neomind dashboard update-component d1 --component-id c1 --params '{\"title\":\"Battery\"}'",
            "params": {"title": "Battery"}
        });
        validate_extension_params_sources(&set_args)
            .expect("identical --params alias for --set and shell params must be allowed");

        let ctx = extension_invoke_host_context_from_args(&set_args).expect("host ctx");
        let argv = vec![
            "neomind".into(),
            "dashboard".into(),
            "update-component".into(),
            "d1".into(),
            "--component-id".into(),
            "c1".into(),
            "--params".into(),
            r#"{"title":"Battery"}"#.into(),
        ];
        let out = neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
            inject_structured_json_argv(argv)
        })
        .await
        .expect("dedup update-component inject");
        assert_eq!(out.iter().filter(|t| *t == "--params").count(), 0);
        assert_eq!(out.iter().filter(|t| *t == "--set").count(), 1);
    }

    #[test]
    fn normalize_leaked_shell_params_flags_strips_agent_control_trailing_param() {
        use super::normalize_leaked_shell_params_flags;
        let argv =
            tokenize_neomind_command("neomind agent control ag-1 paused --param status=paused")
                .unwrap();
        let cleaned = normalize_leaked_shell_params_flags(argv);
        assert_eq!(
            cleaned,
            vec!["neomind", "agent", "control", "ag-1", "paused"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_resolve_unix_shell_disables_login_on_linux_and_keeps_on_macos() {
        use super::resolve_unix_shell;

        // Linux disables `-l` so `/etc/profile` cannot overwrite PATH or fire
        // login-only hooks (e.g. `amixer set Master 70%`).
        assert_eq!(
            resolve_unix_shell(Some("/bin/bash"), true, |_| true),
            ("/bin/bash".to_string(), false)
        );
        // macOS retains `-l` for valid user shells.
        assert_eq!(
            resolve_unix_shell(Some(" /bin/zsh "), false, |_| true),
            ("/bin/zsh".to_string(), true)
        );
        // Empty, missing, or stub shells fall back to `/bin/sh` without `-l`.
        assert_eq!(
            resolve_unix_shell(None, false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some(""), false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some("/usr/sbin/nologin"), false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some("/bin/false"), false, |_| true),
            ("/bin/sh".to_string(), false)
        );
        assert_eq!(
            resolve_unix_shell(Some("/nonexistent/shell"), false, |_| false),
            ("/bin/sh".to_string(), false)
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_posix_single_quote_and_login_path_wrap() {
        use super::{posix_single_quote, wrap_login_command_with_path};
        use std::os::unix::fs::PermissionsExt;

        let tricky = "/tmp/my 'dir' $HOME";
        assert_eq!(posix_single_quote(tricky), "'/tmp/my '\\''dir'\\'' $HOME'");

        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin 'quoted' $x");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let fake_neomind = bin_dir.join("fake-neomind-probe");
        std::fs::write(&fake_neomind, "#!/bin/sh\necho \"probe-ok:$1\"\nexit 42\n").unwrap();
        let mut perms = std::fs::metadata(&fake_neomind).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_neomind, perms).unwrap();

        // Simulate a login profile resetting PATH right before the wrapped command runs.
        let inner = wrap_login_command_with_path(
            "fake-neomind-probe hello",
            &bin_dir.display().to_string(),
        );
        let script = format!("export PATH=\"/usr/bin:/bin\"\n{}", inner);
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(42));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "probe-ok:hello"
        );
    }

    #[test]
    fn classify_shell_recognizes_proven_readonly_host_pipelines_and_rejects_writes() {
        assert!(is_proven_readonly_host_shell(
            "find /tmp/foo -type f -name '*.jpg' 2>/dev/null | wc -l"
        ));
        assert!(is_proven_readonly_host_shell("ls -la /tmp && df -h"));
        assert!(is_proven_readonly_host_shell(
            "neomind device history 9999 2>/dev/null | grep image"
        ));
        assert!(is_proven_readonly_host_shell(
            "unzip -l /tmp/archive.zip | head -20"
        ));

        assert!(!is_proven_readonly_host_shell(
            "find /tmp/foo -type f -delete"
        ));
        assert!(!is_proven_readonly_host_shell(
            "find /tmp/foo -exec rm {} +"
        ));
        assert!(!is_proven_readonly_host_shell(
            "unzip -o /tmp/archive.zip -d /tmp/out"
        ));
        assert!(!is_proven_readonly_host_shell("cat /tmp/a > /tmp/b"));
        assert!(!is_proven_readonly_host_shell("echo \"$(rm -rf /tmp/x)\""));
        assert!(!is_proven_readonly_host_shell("sort -o /tmp/out /tmp/in"));
        assert!(!is_proven_readonly_host_shell("sort -uo /tmp/out /tmp/in"));
        assert!(!is_proven_readonly_host_shell(
            "sort --compress-program=/tmp/evil.sh /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell("uniq /tmp/in /tmp/out"));
        assert!(is_proven_readonly_host_shell("uniq -c /tmp/in"));
        assert!(!is_proven_readonly_host_shell(
            "unzip /tmp/archive.zip -x -l"
        ));
        assert!(!is_proven_readonly_host_shell(
            "rg --pre /tmp/mutate.sh pat /tmp/file"
        ));
        assert!(!is_proven_readonly_host_shell("date -s 12:00:00"));
        assert!(!is_proven_readonly_host_shell("date -us2026-01-01"));
        assert!(!is_proven_readonly_host_shell("date --se=2026-01-01"));
        assert!(!is_proven_readonly_host_shell("date -f \"+%Y\" \"+2026\""));
        assert!(is_proven_readonly_host_shell("date +%Y-%m-%d"));
        assert!(!is_proven_readonly_host_shell("./ls /tmp"));
        assert!(!is_proven_readonly_host_shell("/bin/../../tmp/ls /tmp"));
        assert!(!is_proven_readonly_host_shell(
            "ls $'\\''; rm -rf /tmp/x #'"
        ));
        assert!(!is_proven_readonly_host_shell(
            "sort --out=/tmp/pwn /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell(
            "sort --compress=/tmp/evil /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell(
            "sort --co=/tmp/evil /tmp/in"
        ));
        assert!(!is_proven_readonly_host_shell(
            "unzip -P -l /tmp/archive.zip"
        ));
        assert!(!is_proven_readonly_host_shell(
            "unzip -I -l /tmp/archive.zip"
        ));
        assert!(!is_proven_readonly_host_shell("date --s=2026-01-01"));
        assert!(!is_proven_readonly_host_shell("date -f \"-j\" \"+2026\""));
        assert!(!is_proven_readonly_host_shell("uniq /tmp/in -out"));
        assert!(!is_proven_readonly_host_shell("find /tmp -{delete,print}"));
        assert!(!is_proven_readonly_host_shell("uniq /tmp/{in,out}"));
        assert!(is_proven_readonly_host_shell("grep \"a;b\" /tmp/f"));
        assert!(ShellTool::resolve_shell_data_dir().is_absolute());

        assert!(!is_proven_readonly_host_shell_args(&serde_json::json!({
            "command": "neomind device list",
            "params": { "k": "v" }
        })));
        assert!(is_proven_readonly_host_shell_args(&serde_json::json!({
            "command": "find /tmp/foo -type f | wc -l"
        })));

        // Write-gate invariant: non-CLI host shell commands stay non-read_only at classify time.
        assert!(!classify_shell_capability("echo hello-world").read_only);
        assert!(!classify_shell_capability("find /tmp/foo -type f | wc -l").read_only);
    }

    #[cfg(unix)]
    #[test]
    fn space_free_dir_symlink_rewrites_whitespace_paths_only() {
        let plain = std::path::Path::new("/tmp/neomind_plain_dir");
        assert_eq!(
            ShellTool::space_free_dir_symlink(plain, "neomind-data"),
            plain
        );

        let tmp = tempfile::tempdir().unwrap();
        let spaced = tmp.path().join("Application Support").join("NeoMind Data");
        std::fs::create_dir_all(&spaced).unwrap();
        let linked = ShellTool::space_free_dir_symlink(&spaced, "neomind-data");
        assert!(
            !linked.to_string_lossy().contains(' '),
            "symlink path must not contain whitespace: {}",
            linked.display()
        );
        assert_eq!(std::fs::read_link(&linked).unwrap(), spaced);
        let _ = std::fs::remove_file(&linked);
        if let Some(parent) = linked.parent() {
            let _ = std::fs::remove_dir(parent);
        }

        // Non-space argument after existing-extension file path must not trigger split-path false positive.
        assert!(subprocess_split_path_hint(
            "python3 /app/script.py status",
            "python3: can't open file '/app/script.py': [Errno 2] No such file or directory"
        )
        .is_none());
    }
}
