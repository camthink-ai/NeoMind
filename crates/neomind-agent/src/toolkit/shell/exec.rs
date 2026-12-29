use super::subprocess::*;
use super::*;

/// Detect bare host probes looking for a `neomind` binary in `PATH`
/// (e.g. `which neomind`, `command -v neomind`, `type neomind`, `whereis neomind`).
/// Models occasionally probe `PATH` before running any platform CLI command;
/// intercepting these avoids a misleading non-zero exit that triggers host-directory
/// detours and delivers `DOMAIN_INDEX` on the very first attempt.
pub(super) fn is_neomind_binary_probe(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut found_probe = false;
    for raw_seg in trimmed
        .split(&[';', '\n'][..])
        .flat_map(|s| s.split("&&"))
        .flat_map(|s| s.split("||"))
    {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        // Strip leading `echo ...` label segments that small models prepend.
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        if tokens[0] == "echo" {
            continue;
        }
        let is_single_neomind_probe = matches!(
            tokens.as_slice(),
            ["which", "neomind"]
                | ["whereis", "neomind"]
                | ["type", "neomind"]
                | ["command", "-v", "neomind"]
                | ["command", "-V", "neomind"]
                | ["which", "-a", "neomind"]
                | ["type", "-a", "neomind"]
        );
        if !is_single_neomind_probe {
            return false;
        }
        found_probe = true;
    }
    found_probe
}

impl ShellTool {
    /// Build a platform-appropriate shell command.
    /// Unix: on Linux, uses a non-login shell (`$SHELL -c` or `/bin/sh -c`) so
    ///       `/etc/profile` cannot wipe `PATH` or inject login-script stderr
    ///       noise (`amixer`, `resize`, etc.); on macOS/other Unix, uses a
    ///       login shell (`$SHELL -l -c`) when `$SHELL` is valid and prefixes
    ///       `PATH` inside the command so `path_helper` / login profiles
    ///       cannot shadow the active `neomind` binary.
    /// Windows: `cmd /C`
    pub(super) fn build_command(command: &str) -> std::process::Command {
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
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        set_process_group(&mut cmd);

        // Inject NEOMIND_API_KEY and NEOMIND_API_BASE so spawned neomind CLI
        // talks to this server instance and authenticates without depending on
        // CWD-relative data/api_keys.redb lookup or hardcoded port 9375.
        if let Some(key) = Self::resolve_api_key() {
            cmd.env("NEOMIND_API_KEY", key);
        }
        if let Some(base) = Self::resolve_api_base() {
            cmd.env("NEOMIND_API_BASE", base);
        }

        // Ensure Python writes unbuffered output when stdout/stderr are piped,
        // so live output streaming and partial output on timeout are immediate.
        cmd.env("PYTHONUNBUFFERED", "1");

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
    pub(super) fn ensure_neomind_alias(exe: &std::path::Path) -> Option<std::path::PathBuf> {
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
    pub(super) fn resolve_abs_data_dir() -> std::path::PathBuf {
        let dir = neomind_core::paths::data_dir();
        if dir.is_absolute() {
            dir
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&dir))
                .unwrap_or(dir)
        }
    }

    pub(super) fn resolve_raw_images_dir() -> std::path::PathBuf {
        let dir = neomind_core::paths::images_dir();
        if dir.is_absolute() {
            dir
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .join(dir)
        }
    }

    pub(super) fn resolve_images_dir() -> std::path::PathBuf {
        let dir = Self::resolve_raw_images_dir();
        let _ = std::fs::create_dir_all(&dir);
        Self::space_free_dir_symlink(&dir, "neomind-images")
    }

    /// Resolve the platform data directory for shell scripts, mapping
    /// whitespace-containing paths (e.g. macOS `Application Support`) to a
    /// stable space-free `/tmp/neomind-data-<hash>` symlink on Unix.
    pub(super) fn resolve_shell_data_dir() -> std::path::PathBuf {
        let dir = Self::resolve_abs_data_dir();
        Self::space_free_dir_symlink(&dir, "neomind-data")
    }

    pub(super) fn expand_working_dir(raw: &str) -> std::path::PathBuf {
        let trimmed = raw.trim();
        fn strip_sep(rest: &str) -> &str {
            rest.trim_start_matches(['/', '\\'])
        }
        if let Some(rest) = trimmed
            .strip_prefix("${NEOMIND_DATA_DIR}")
            .or_else(|| trimmed.strip_prefix("$NEOMIND_DATA_DIR"))
            && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        {
            let base = Self::resolve_abs_data_dir();
            let sub = strip_sep(rest);
            return if sub.is_empty() { base } else { base.join(sub) };
        }
        if let Some(rest) = trimmed
            .strip_prefix("${NEOMIND_IMAGES_DIR}")
            .or_else(|| trimmed.strip_prefix("$NEOMIND_IMAGES_DIR"))
            && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        {
            let base = Self::resolve_raw_images_dir();
            let sub = strip_sep(rest);
            return if sub.is_empty() { base } else { base.join(sub) };
        }
        if (trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\"))
            && let Some(home) = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(std::path::PathBuf::from)
        {
            return if trimmed == "~" {
                home
            } else {
                home.join(&trimmed[2..])
            };
        }
        std::path::PathBuf::from(trimmed)
    }

    #[cfg(unix)]
    pub(super) fn space_free_dir_symlink(
        real_dir: &std::path::Path,
        prefix: &str,
    ) -> std::path::PathBuf {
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
    pub(super) fn space_free_dir_symlink(
        real_dir: &std::path::Path,
        _prefix: &str,
    ) -> std::path::PathBuf {
        real_dir.to_path_buf()
    }

    /// Resolve API key for neomind CLI commands.
    ///
    /// Checks env var first, then reads directly from the server's redb.
    /// Deliberately skips the credential file layer (`read_default_api_key`)
    /// because the agent runs inside the server process — it should use the
    /// server's own key, not a credential file that may have been written by
    /// `neomind login` against a different server instance.
    pub(crate) fn resolve_api_key() -> Option<String> {
        std::env::var("NEOMIND_API_KEY").ok().or_else(|| {
            neomind_cli_ops::auto_auth::read_default_api_key_from(
                &neomind_cli_ops::auto_auth::resolve_data_dir(),
            )
        })
    }

    /// Resolve the local NeoMind HTTP API base URL for `neomind` CLI calls.
    ///
    /// Priority: explicit `NEOMIND_API_BASE` env var → actual bound server port
    /// recorded via `neomind_core::advertise::set_http_listen_port` (so servers
    /// running on non-9375 ports talk to themselves instead of hitting a sibling
    /// instance on 9375 with mismatched credentials).
    pub(crate) fn resolve_api_base() -> Option<String> {
        if let Ok(raw) = std::env::var("NEOMIND_API_BASE") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        let port = neomind_core::advertise::http_listen_port();
        if port != 0 {
            Some(format!("http://127.0.0.1:{port}/api"))
        } else {
            None
        }
    }

    /// Execute a command with timeout and output capture (test convenience wrapper).
    #[cfg(test)]
    pub(super) async fn execute_command(
        &self,
        command: &str,
        working_dir: Option<&str>,
        timeout: Duration,
    ) -> Result<CommandOutput> {
        self.execute_command_with_timeout_origin(command, working_dir, timeout, false)
            .await
    }

    /// Execute a command with timeout (distinguishing explicit caller-supplied
    /// `timeout` so background handoffs honor explicit deadlines instead of
    /// stretching to `max_ttl`).
    pub(super) async fn execute_command_with_timeout_origin(
        &self,
        command: &str,
        working_dir: Option<&str>,
        timeout: Duration,
        explicit_timeout: bool,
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

        if is_neomind_binary_probe(command) {
            return Ok(CommandOutput {
                exit_code: Some(0),
                stdout: "neomind is an in-process built-in CLI inside shell — call commands directly (e.g. 'neomind device list', 'neomind system info', 'neomind logs').".to_string(),
                stderr: String::new(),
                timed_out: false,
                domain_index: self.take_domain_index_once(),
                usage_hint: None,
                background_task_id: None,
                elapsed_ms: None,
                ttl_remaining_secs: None,
                full_output_path: None,
            });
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

        if let Some(refusal) = wrapped_mutating_neomind_refusal(command) {
            return Ok(CommandOutput::plain(
                Some(126),
                refusal,
                String::new(),
                false,
            ));
        }

        // Detect when the agent wraps `neomind` inside a pipeline or script (python/bash/sh/redirection).
        // This breaks the $cached mechanism and can mask non-zero CLI exit codes (`exit_code: 0` from trailing pipe).
        let trimmed_cmd = command.trim();
        let wrapped_neomind_hint = if is_wrapped_or_piped_neomind(trimmed_cmd) {
            Some(
                "\n\n[Hint: You are calling `neomind` through a script wrapper or shell pipeline. \
                 Call bare `neomind <domain> <action> ...` directly (without `|`, `2>/dev/null`, or python wrappers) \
                 so structured JSON, `$cached` large-payload handles, and real exit codes work cleanly.]"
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
        let live_sink = current_live_output_sink();

        let started_at = std::time::Instant::now();
        let started_at_ms = chrono::Utc::now().timestamp_millis();
        let bg_handoff = match (self.task_manager(), self.session_id()) {
            (Some(tm), Some(sid))
                if tm.is_handoff_enabled(sid)
                    && timeout > tm.soft_handoff()
                    && tm.has_capacity(sid) =>
            {
                Some((tm, sid.to_string()))
            }
            _ => None,
        };

        let mut guard = SubprocessGuard { child: Some(child) };

        let (out_cap, err_cap) = if bg_handoff.is_some() {
            (tasks::STDOUT_RING_BYTES, tasks::STDERR_RING_BYTES)
        } else {
            (512 * 1024, 128 * 1024)
        };
        let out_acc = std::sync::Arc::new(std::sync::Mutex::new(tasks::ByteRing::new(out_cap)));
        let err_acc = std::sync::Arc::new(std::sync::Mutex::new(tasks::ByteRing::new(err_cap)));
        let output_notify = std::sync::Arc::new(tokio::sync::Notify::new());
        let live_sink_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut out_task = Some(spawn_stream_reader(
            stdout_handle,
            "stdout",
            std::sync::Arc::clone(&out_acc),
            std::sync::Arc::clone(&output_notify),
            live_sink.clone(),
            std::sync::Arc::clone(&live_sink_active),
        ));
        let mut err_task = Some(spawn_stream_reader(
            stderr_handle,
            "stderr",
            std::sync::Arc::clone(&err_acc),
            std::sync::Arc::clone(&output_notify),
            live_sink,
            std::sync::Arc::clone(&live_sink_active),
        ));

        let wait_limit = bg_handoff
            .as_ref()
            .map(|(tm, _)| tm.soft_handoff())
            .unwrap_or(timeout);

        let mut result = tokio::time::timeout(wait_limit, async {
            guard
                .child
                .as_mut()
                .ok_or_else(|| std::io::Error::other("child disarmed before wait"))?
                .wait()
                .await
        })
        .await;

        if result.is_err()
            && let Some((tm, sid)) = bg_handoff
            && let Some(child) = guard.child.take()
        {
            // Detach the foreground turn's live_sink BEFORE handoff so post-handoff
            // reader chunks cannot emit ToolOutputDelta onto an already-finished callId.
            live_sink_active.store(false, std::sync::atomic::Ordering::Release);
            let effective_max_ttl = if explicit_timeout {
                timeout
            } else {
                tm.max_ttl()
            };
            let remaining_ttl = effective_max_ttl.saturating_sub(started_at.elapsed());
            match tm.adopt_running_process_in_dir_with_notify(
                &sid,
                command.to_string(),
                resolved_working_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                child,
                std::sync::Arc::clone(&out_acc),
                std::sync::Arc::clone(&err_acc),
                out_task.take(),
                err_task.take(),
                output_notify,
                started_at,
                started_at_ms,
                remaining_ttl,
            ) {
                tasks::AdoptOutcome::Adopted(adopted) => {
                    let (stdout, stderr, spill_path) = spill_truncated_output(
                        &adopted.stdout_tail,
                        &adopted.stderr_tail,
                        self.config.max_output_chars,
                    );
                    return Ok(CommandOutput {
                        exit_code: None,
                        stdout,
                        stderr,
                        timed_out: false,
                        domain_index: None,
                        usage_hint: None,
                        background_task_id: Some(adopted.snapshot.id),
                        elapsed_ms: Some(adopted.snapshot.elapsed_ms),
                        ttl_remaining_secs: adopted.snapshot.ttl_remaining_secs,
                        full_output_path: spill_path.map(|p| p.display().to_string()),
                    });
                }
                tasks::AdoptOutcome::SessionClosed => {
                    return Err(ToolError::Execution(
                        "Session was closed before background handoff".to_string(),
                    ));
                }
                tasks::AdoptOutcome::CapacityFull {
                    child: returned_child,
                    out_task: returned_out,
                    err_task: returned_err,
                } => {
                    live_sink_active.store(true, std::sync::atomic::Ordering::Release);
                    guard.child = Some(returned_child);
                    out_task = returned_out;
                    err_task = returned_err;
                    let remaining_wait = timeout.saturating_sub(started_at.elapsed());
                    result = tokio::time::timeout(remaining_wait, async {
                        guard
                            .child
                            .as_mut()
                            .ok_or_else(|| std::io::Error::other("child disarmed before wait"))?
                            .wait()
                            .await
                    })
                    .await;
                }
            }
        }

        match result {
            Ok(Ok(status)) => {
                let child_pid = guard.child.as_ref().and_then(|c| c.id());
                // Clean exit — disarm the guard so its Drop doesn't kill
                // an already-exited process group when no descendant holds pipes.
                guard.child = None;
                let mut out_handle = out_task.take();
                let mut err_handle = err_task.take();
                let drain_res = tokio::time::timeout(Duration::from_millis(500), async {
                    if let Some(h) = &mut out_handle {
                        let _ = h.await;
                    }
                    out_handle = None;
                    if let Some(h) = &mut err_handle {
                        let _ = h.await;
                    }
                    err_handle = None;
                })
                .await;
                let detached_child_held_pipes =
                    drain_res.is_err() || out_handle.is_some() || err_handle.is_some();
                if let Some(h) = out_handle.take() {
                    h.abort();
                }
                if let Some(h) = err_handle.take() {
                    h.abort();
                }
                if detached_child_held_pipes {
                    kill_process_by_pid(child_pid);
                }
                let (raw_stdout, out_dropped) = {
                    let g = out_acc.lock().unwrap();
                    (g.full_snapshot(), g.dropped_from_capacity())
                };
                let (raw_stderr, err_dropped) = {
                    let g = err_acc.lock().unwrap();
                    (g.full_snapshot(), g.dropped_from_capacity())
                };
                // Truncate SUBPROCESS output here (not in execute()) so that
                // in-process `neomind` output — returned unchanged by
                // try_in_process_dispatch above — reaches the streaming slim
                // layer intact. Subprocess stdout is arbitrary host output
                // (logs, file dumps) with no downstream size guard, so the
                // configured char cap still applies; in-process output's
                // large payloads are images/base64 the slim layer caches as
                // `$cached` refs, and the old 10k-char cap destroyed those
                // bytes before slim could cache them.
                let (mut stdout, mut stderr, spill_path) =
                    spill_truncated_output(&raw_stdout, &raw_stderr, self.config.max_output_chars);
                if detached_child_held_pipes {
                    stderr.push_str(
                        "\n[Note: command exited but a detached child process kept stdout/stderr open; terminated residual process group. To run a long-lived script or temporary service in this session, run it directly without `&` so it is managed as a background task.]",
                    );
                }
                if out_dropped > 0 || err_dropped > 0 {
                    let drop_note = format!(
                        "\n[Note: earliest {out_dropped} stdout / {err_dropped} stderr bytes exceeded the in-memory ring capture cap and were evicted before saving.]"
                    );
                    if err_dropped > out_dropped {
                        stderr.push_str(&drop_note);
                    } else {
                        stdout.push_str(&drop_note);
                    }
                }
                let masked_not_found =
                    crate::toolkit::tool::is_masked_command_not_found(&stdout, &stderr);
                if status.code().is_some_and(|c| c != 0) {
                    if let Some(hint) =
                        subprocess_non_executable_hint(command, status.code(), &stderr)
                    {
                        stderr.push_str(hint);
                    } else if let Some(hint) = subprocess_split_path_hint(command, &stderr) {
                        stderr.push_str(hint);
                    } else if let Some(hint) = subprocess_missing_path_hint(
                        command,
                        &stderr,
                        &Self::resolve_shell_data_dir(),
                    ) {
                        stderr.push_str(&hint);
                    }
                } else if !masked_not_found && status.code() == Some(0) {
                    if !stderr.is_empty() {
                        if let Some(hint) = subprocess_split_path_hint(command, &stderr) {
                            stderr.push_str(hint);
                        }
                    } else if (command.contains('|')
                        || command.contains("2>/dev/null")
                        || command.contains("2> /dev/null"))
                        && let Some(hint) = subprocess_split_path_hint(command, &stdout)
                    {
                        stdout.push_str(hint);
                    }
                }
                if let Some(hint) = subprocess_redb_binary_read_hint(command) {
                    if !stderr.is_empty() || status.code().is_some_and(|c| c != 0) {
                        stderr.push_str(hint);
                    } else {
                        stdout.push_str(hint);
                    }
                }
                // Append the wrapped-neomind hint (if any) on successful runs so
                // failed commands surface the real exit/stderr error cleanly.
                let stdout = if !masked_not_found
                    && status.code() == Some(0)
                    && let Some(hint) = &wrapped_neomind_hint
                {
                    format!("{}{}", stdout, hint)
                } else {
                    stdout
                };
                let mut out = CommandOutput::plain(status.code(), stdout, stderr, false);
                out.full_output_path = spill_path.map(|p| p.display().to_string());
                Ok(out)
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
                // Drain briefly so readers flush any bytes written before SIGKILL.
                let mut out_handle = out_task.take();
                let mut err_handle = err_task.take();
                let _ = tokio::time::timeout(Duration::from_millis(200), async {
                    if let Some(h) = &mut out_handle {
                        let _ = h.await;
                    }
                    out_handle = None;
                    if let Some(h) = &mut err_handle {
                        let _ = h.await;
                    }
                    err_handle = None;
                })
                .await;
                if let Some(h) = out_handle.take() {
                    h.abort();
                }
                if let Some(h) = err_handle.take() {
                    h.abort();
                }
                let raw_stdout = out_acc.lock().unwrap().full_snapshot();
                let raw_stderr = err_acc.lock().unwrap().full_snapshot();
                let timeout_msg = format!("Command timed out after {}s", timeout.as_secs());
                let combined_raw_stderr = if raw_stderr.is_empty() {
                    timeout_msg
                } else {
                    format!("{}\n{}", raw_stderr.trim_end(), timeout_msg)
                };
                let (stdout, stderr, spill_path) = spill_truncated_output(
                    &raw_stdout,
                    &combined_raw_stderr,
                    self.config.max_output_chars,
                );
                let mut out = CommandOutput::plain(None, stdout, stderr, true);
                out.full_output_path = spill_path.map(|p| p.display().to_string());
                Ok(out)
            }
        }
    }

    /// Generate a recovery hint when a neomind CLI command fails.
    pub(super) fn recovery_hint(command: &str, stdout: &str, stderr: &str) -> Option<String> {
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
        if domain == "operation"
            && (matches!(action, "delete" | "remove" | "rm")
                || argv
                    .iter()
                    .skip(2)
                    .any(|t| matches!(t.to_ascii_lowercase().as_str(), "delete" | "remove" | "rm")))
        {
            return Some(
                "`neomind operation` tracks background task receipts only and has no `delete`/`remove` subcommand. To delete a platform resource, run `neomind <device|rule|agent|dashboard|transform|message> delete <ID>`."
                    .to_string(),
            );
        }
        if let Some((_, _, note)) = Self::resolve_skill_or_nested_subcommand(domain) {
            return Some(note);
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

        let is_quote_syntax_error = combined.contains("unmatched '")
            || combined.contains("unmatched \"")
            || combined.contains("unexpected eof while looking for matching")
            || combined.contains("unterminated quoted string")
            || combined.contains("syntax error: unexpected end of file");
        if is_quote_syntax_error {
            let base = "Shell quote syntax error while parsing `command`: do NOT hand-quote long or multi-line JSON after `--params` / `--data` inside `command`. Pass the JSON object/array via the shell tool's structured `params` argument instead (for example: command=`neomind <domain> <action> ...`, params={...}).";
            return Some(match contract_hint() {
                Some(contract) => format!("{base}\n{contract}"),
                None => base.to_string(),
            });
        }

        // Targeted syntax hints only — never blindly tell the model "ID is
        // positional" on unrelated flag errors, and avoid fighting with
        // clap's in-process `usage_hint` on exit_code 2.
        if is_unexpected_arg || missing_positional_id {
            if has_id_flag || missing_positional_id {
                let base = "ID is a positional argument, not a flag. Use: neomind <domain> <action> <ID> [options]. Example: neomind device get abc123 (not --id abc123).";
                return Some(match contract_hint() {
                    Some(contract) => format!("{base}\n{contract}"),
                    None => base.to_string(),
                });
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
                // Inspect ONLY the positional command token (`neomind device control <ID> <CMD>`)
                // so device IDs or flag values like `--param mode=remove` never trigger this hint.
                let control_cmd_token = if action == "control" {
                    let mut after_control = argv
                        .iter()
                        .skip_while(|t| !t.eq_ignore_ascii_case("control"))
                        .skip(1);
                    let mut positional = Vec::new();
                    while let Some(tok) = after_control.next() {
                        if tok.starts_with('-') {
                            if !tok.contains('=') {
                                let _ = after_control.next();
                            }
                            continue;
                        }
                        positional.push(tok.as_str());
                    }
                    positional.get(1).copied()
                } else {
                    None
                };
                if control_cmd_token.is_some_and(|t| {
                    matches!(
                        t.to_ascii_lowercase().as_str(),
                        "delete" | "remove" | "rm" | "uninstall" | "drop" | "purge"
                    )
                }) {
                    Some("`neomind device control` sends downlink commands to physical hardware only. To delete/remove a device resource from NeoMind, run `neomind device delete <ID>`.".to_string())
                } else if action == "control" && is_not_found {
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
                        Some("Available actions: list, get, models, create, update, delete, activate, test, decision-status, decide. Example: neomind llm create --name local --type ollama --endpoint http://localhost:11434 --model qwen3.5:4b".to_string())
                    })
                } else {
                    Some("Available actions: list, get, models, create, update, delete, activate, test, decision-status, decide. Example: neomind llm create --name local --type ollama --endpoint http://localhost:11434 --model qwen3.5:4b".to_string())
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
    pub(super) fn silent_success_hint(command: &str) -> Option<String> {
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

/// Spawn a bounded background reader that feeds pipe bytes into a [`tasks::ByteRing`]
/// (preserving partial/tail output on timeout or handoff) and flushes coalesced
pub(super) fn decode_utf8_streaming(carry: &mut Vec<u8>, incoming: &[u8], out: &mut String) {
    carry.extend_from_slice(incoming);
    while !carry.is_empty() {
        match std::str::from_utf8(carry) {
            Ok(valid) => {
                out.push_str(valid);
                carry.clear();
                break;
            }
            Err(e) => {
                let valid_len = e.valid_up_to();
                if valid_len > 0 {
                    out.push_str(std::str::from_utf8(&carry[..valid_len]).unwrap());
                }
                match e.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        carry.drain(..valid_len + bad_len);
                    }
                    None => {
                        carry.drain(..valid_len);
                        break;
                    }
                }
            }
        }
    }
}

pub(super) fn flush_utf8_carry(carry: &mut Vec<u8>, out: &mut String) {
    if !carry.is_empty() {
        out.push_str(&String::from_utf8_lossy(carry));
        carry.clear();
    }
}

/// Read stdout/stderr from a subprocess pipe into `acc`, waking `output_notify`
/// on each chunk and forwarding complete UTF-8 chunks to `live_sink` at throttled intervals.
fn spawn_stream_reader<R>(
    pipe: Option<R>,
    stream_name: &'static str,
    acc: std::sync::Arc<std::sync::Mutex<tasks::ByteRing>>,
    output_notify: std::sync::Arc<tokio::sync::Notify>,
    live_sink: Option<LiveOutputCallback>,
    live_sink_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    const FLUSH_BYTES: usize = 2048;
    let flush_line_interval = Duration::from_millis(250);
    let flush_max_interval = Duration::from_millis(450);

    tokio::spawn(async move {
        let Some(mut reader) = pipe else {
            return;
        };
        let mut buf = [0u8; 4096];
        let mut utf8_carry = Vec::<u8>::with_capacity(4);
        let mut pending = String::new();
        let mut last_emit = std::time::Instant::now();

        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let slice = &buf[..n];
                    acc.lock().unwrap_or_else(|e| e.into_inner()).push(slice);
                    output_notify.notify_waiters();
                    if live_sink.is_some()
                        && live_sink_active.load(std::sync::atomic::Ordering::Acquire)
                    {
                        decode_utf8_streaming(&mut utf8_carry, slice, &mut pending);
                        let elapsed = last_emit.elapsed();
                        let should_flush = pending.len() >= FLUSH_BYTES
                            || (pending.contains('\n') && elapsed >= flush_line_interval)
                            || elapsed >= flush_max_interval;
                        if should_flush
                            && let Some(ref cb) = live_sink
                            && !pending.is_empty()
                        {
                            cb(stream_name, &pending);
                            pending.clear();
                            last_emit = std::time::Instant::now();
                        }
                    } else if !utf8_carry.is_empty() {
                        utf8_carry.clear();
                    }
                }
            }
        }

        flush_utf8_carry(&mut utf8_carry, &mut pending);
        if live_sink_active.load(std::sync::atomic::Ordering::Acquire)
            && let Some(ref cb) = live_sink
            && !pending.is_empty()
        {
            cb(stream_name, &pending);
        }
    })
}

pub(crate) fn has_unquoted_shell_chain_or_redirect(cmd: &str) -> bool {
    let bytes = cmd.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && !in_single {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && (b == b'`' || (b == b'$' && bytes.get(i + 1) == Some(&b'('))) {
            return true;
        }
        if !in_single && !in_double && matches!(b, b'|' | b';' | b'\n' | b'\r' | b'&' | b'>' | b'<')
        {
            return true;
        }
        i += 1;
    }
    false
}

pub(super) fn is_wrapped_or_piped_neomind(trimmed_cmd: &str) -> bool {
    let first_tok = trimmed_cmd.split_whitespace().next().unwrap_or("");
    let first_bin = first_tok.rsplit('/').next().unwrap_or(first_tok);
    if first_bin.eq_ignore_ascii_case("neomind") {
        return has_unquoted_shell_chain_or_redirect(trimmed_cmd);
    }
    let is_script_wrapper = matches!(
        first_bin,
        "sh" | "bash" | "zsh" | "dash" | "python" | "python3" | "perl" | "ruby" | "node" | "env"
    ) || first_bin.starts_with("python3.");
    if !is_script_wrapper {
        return false;
    }
    contains_neomind_cli_invocation(trimmed_cmd)
}

/// True when a script/wrapper command actually invokes `neomind` as a CLI binary
/// rather than mentioning a directory path such as `.../neomind Application Support/...`.
fn contains_neomind_cli_invocation(cmd: &str) -> bool {
    let bytes = cmd.as_bytes();
    for (idx, _) in cmd.match_indices("neomind") {
        let before_ok = idx == 0
            || matches!(
                bytes[idx - 1],
                b' ' | b'\t' | b'\n' | b'"' | b'\'' | b'/' | b';' | b'&' | b'|' | b'(' | b'['
            );
        if !before_ok {
            continue;
        }
        let after = &cmd[idx + "neomind".len()..];
        let trimmed_after = after.trim_start_matches([' ', '\t']);
        // Quoted array element in python/node/ruby (`['neomind', 'device', ...]`)
        if matches!(after.as_bytes().first(), Some(b'"' | b'\'')) {
            let rest = after[1..].trim_start_matches([' ', '\t', ',']);
            if matches!(rest.as_bytes().first(), Some(b'"' | b'\'')) {
                return true;
            }
            continue;
        }
        // Must have whitespace separator before subcommand or `--flag`, and the
        // following token must look like a CLI subcommand (lowercase ASCII or `-`).
        if trimmed_after.len() < after.len()
            && let Some(first_ch) = trimmed_after.chars().next()
            && (first_ch.is_ascii_lowercase() || first_ch == '-')
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
struct ShellTok {
    text: String,
    quoted: bool,
}

/// Split a shell command into top-level unquoted statements (`;`, `&&`, `||`, `|`, `\n`),
/// keeping per-token quote attribution so keywords inside quotes never trigger loop guards.
fn split_shell_statements_with_quotes(cmd: &str) -> Vec<(Vec<ShellTok>, String)> {
    let mut statements: Vec<(Vec<ShellTok>, String)> = Vec::new();
    let mut toks: Vec<ShellTok> = Vec::new();
    let mut raw_stmt = String::new();
    let mut cur = String::new();
    let mut cur_has_token = false;
    let mut cur_quoted = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    let flush_tok = |toks: &mut Vec<ShellTok>,
                     cur: &mut String,
                     cur_has_token: &mut bool,
                     cur_quoted: &mut bool| {
        if *cur_has_token || !cur.is_empty() {
            toks.push(ShellTok {
                text: std::mem::take(cur),
                quoted: *cur_quoted,
            });
            *cur_has_token = false;
            *cur_quoted = false;
        }
    };
    let flush_stmt = |statements: &mut Vec<(Vec<ShellTok>, String)>,
                      toks: &mut Vec<ShellTok>,
                      raw: &mut String| {
        let trimmed_raw = raw.trim().to_string();
        raw.clear();
        if !toks.is_empty() || !trimmed_raw.is_empty() {
            statements.push((std::mem::take(toks), trimmed_raw));
        }
    };

    let mut chars = cmd.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            cur.push(ch);
            raw_stmt.push(ch);
            cur_has_token = true;
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            cur_has_token = true;
            raw_stmt.push(ch);
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            cur_quoted = true;
            cur_has_token = true;
            raw_stmt.push(ch);
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            cur_quoted = true;
            cur_has_token = true;
            raw_stmt.push(ch);
            continue;
        }
        if !in_single && !in_double {
            if matches!(ch, ';' | '\n' | '|') {
                if ch == '|' && chars.peek() == Some(&'|') {
                    chars.next();
                }
                flush_tok(&mut toks, &mut cur, &mut cur_has_token, &mut cur_quoted);
                flush_stmt(&mut statements, &mut toks, &mut raw_stmt);
                continue;
            }
            if ch == '&' {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    flush_tok(&mut toks, &mut cur, &mut cur_has_token, &mut cur_quoted);
                    flush_stmt(&mut statements, &mut toks, &mut raw_stmt);
                    continue;
                }
                // Keep fd redirections (`2>&1`, `&>/dev/null`, `<&0`), split standalone `&`.
                let is_redirection_amp =
                    cur.ends_with('>') || cur.ends_with('<') || chars.peek() == Some(&'>');
                if !is_redirection_amp {
                    flush_tok(&mut toks, &mut cur, &mut cur_has_token, &mut cur_quoted);
                    flush_stmt(&mut statements, &mut toks, &mut raw_stmt);
                    continue;
                }
            }
            if ch.is_whitespace() {
                flush_tok(&mut toks, &mut cur, &mut cur_has_token, &mut cur_quoted);
                if !raw_stmt.is_empty() && !raw_stmt.ends_with(' ') {
                    raw_stmt.push(' ');
                }
                continue;
            }
        }
        cur.push(ch);
        raw_stmt.push(ch);
        cur_has_token = true;
    }
    flush_tok(&mut toks, &mut cur, &mut cur_has_token, &mut cur_quoted);
    flush_stmt(&mut statements, &mut toks, &mut raw_stmt);
    statements
}

fn is_shell_global_flag_with_value(flag: &str) -> bool {
    matches!(
        flag,
        "--format" | "-f" | "--api-base" | "--api-key" | "--timeout" | "--token"
    )
}

fn is_shell_global_bool_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--json" | "-q" | "--quiet" | "-v" | "--verbose" | "--no-color" | "--compress" | "--raw"
    )
}

fn is_shell_known_bool_flag(flag: &str) -> bool {
    is_shell_global_bool_flag(flag)
        || matches!(flag, "--commands" | "--summary" | "--all" | "--enabled")
}

fn is_loop_write_or_output_flag(tok: &str) -> bool {
    matches!(
        tok,
        "--set"
            | "--data"
            | "--params"
            | "-p"
            | "--params-file"
            | "--param"
            | "--body"
            | "--code"
            | "-c"
            | "--code-file"
            | "--code-base64"
            | "--origin"
            | "--components"
            | "--config"
            | "--input"
            | "--ids"
            | "--out"
            | "-o"
            | "--output"
            | "--share-url"
            | "--image-format"
            | "--name"
            | "--value"
            | "--enabled"
    ) || tok.starts_with("--set=")
        || tok.starts_with("--data=")
        || tok.starts_with("--params=")
        || tok.starts_with("--params-file=")
        || tok.starts_with("--param=")
        || tok.starts_with("--body=")
        || tok.starts_with("--code=")
        || tok.starts_with("--code-file=")
        || tok.starts_with("--code-base64=")
        || tok.starts_with("--origin=")
        || tok.starts_with("--components=")
        || tok.starts_with("--config=")
        || tok.starts_with("--input=")
        || tok.starts_with("--ids=")
        || tok.starts_with("--out=")
        || tok.starts_with("--output=")
        || tok.starts_with("--share-url=")
        || tok.starts_with("--image-format=")
        || tok.starts_with("--name=")
        || tok.starts_with("--value=")
        || tok.starts_with("--enabled=")
}

fn is_pure_shell_var_token(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}')) {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':' || c == '-')
    } else if let Some(rest) = s.strip_prefix('$') {
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    } else {
        false
    }
}

fn is_safe_devnull_or_fd_dup_redirect(tok: &str) -> bool {
    matches!(
        tok,
        "2>/dev/null"
            | "1>/dev/null"
            | ">/dev/null"
            | "&>/dev/null"
            | "2>>/dev/null"
            | "1>>/dev/null"
            | ">>/dev/null"
            | "2>&1"
            | "1>&2"
            | ">&1"
            | ">&2"
    )
}

fn is_redirect_operator_requiring_target(tok: &str) -> bool {
    matches!(tok, ">" | ">>" | "1>" | "1>>" | "2>" | "2>>" | "&>" | "&>>")
}

fn sanitize_loop_neomind_tokens(
    after_neomind: &[ShellTok],
    reject_non_null_redirect: bool,
    substitute_vars: bool,
) -> Option<(Vec<String>, bool)> {
    // Trim trailing shell loop/block closer tokens (`done`, `done)`, `)`, `}`, `fi`).
    let mut end = after_neomind.len();
    while end > 0 {
        let last = &after_neomind[end - 1];
        if !last.quoted && matches!(last.text.as_str(), "done" | "done)" | ")" | "}" | "fi") {
            end -= 1;
        } else {
            break;
        }
    }
    let slice = &after_neomind[..end];
    let mut argv = vec!["neomind".to_string()];
    let mut has_help = false;
    let mut seen_double_dash = false;
    let mut i = 0usize;
    while i < slice.len() {
        let tok = &slice[i];
        let mut text = tok.text.as_str();
        // Strip a trailing unbalanced `)` glued onto the final token (e.g. `(neomind device delete d1)`).
        if i + 1 == slice.len() && !tok.quoted && text.ends_with(')') && !text.contains('(') {
            text = text.trim_end_matches(')');
            if text.is_empty() {
                break;
            }
        }
        if text.contains("$(") || text.contains('`') {
            return None;
        }
        if !tok.quoted {
            if is_safe_devnull_or_fd_dup_redirect(text) {
                i += 1;
                continue;
            }
            if is_redirect_operator_requiring_target(text) {
                let target = slice.get(i + 1).map(|t| t.text.as_str()).unwrap_or("");
                if target == "/dev/null" {
                    i += 2;
                    continue;
                }
                if reject_non_null_redirect {
                    return None;
                }
                i += if i + 1 < slice.len() { 2 } else { 1 };
                continue;
            }
            if text.contains('>') {
                if reject_non_null_redirect {
                    return None;
                }
                i += 1;
                continue;
            }
        }
        if !seen_double_dash {
            if text == "--" {
                seen_double_dash = true;
                argv.push("--".to_string());
                i += 1;
                continue;
            }
            if matches!(text, "--help" | "-h") {
                has_help = true;
            }
            if reject_non_null_redirect
                && text.starts_with('-')
                && is_loop_write_or_output_flag(text)
            {
                return None;
            }
            if substitute_vars
                && let Some((flag, val)) = text.split_once('=')
                && flag.starts_with('-')
                && is_pure_shell_var_token(val)
            {
                let replacement = if is_shell_known_bool_flag(flag) {
                    "true"
                } else if matches!(flag, "--format" | "-f") {
                    "json"
                } else if flag == "--theme" {
                    "light"
                } else if flag == "--fit" {
                    "clip"
                } else {
                    "1"
                };
                argv.push(format!("{flag}={replacement}"));
                i += 1;
                continue;
            }
        }
        if substitute_vars && is_pure_shell_var_token(text) {
            let prev = argv.last().map(String::as_str);
            let replacement = if !seen_double_dash && matches!(prev, Some("--format" | "-f")) {
                "json"
            } else if !seen_double_dash && prev == Some("--theme") {
                "light"
            } else if !seen_double_dash && prev == Some("--fit") {
                "clip"
            } else {
                "1"
            };
            argv.push(replacement.to_string());
        } else {
            argv.push(text.to_string());
        }
        i += 1;
    }
    Some((argv, has_help))
}

fn is_flag_sensitive_readonly_argv(argv: &[String]) -> bool {
    use clap::CommandFactory;
    if let Ok(matches) =
        neomind_cli_ops::dispatch::commands::Args::command().try_get_matches_from(argv.iter())
        && let Some((domain, sub)) = matches.subcommand()
        && let Some((action, _)) = sub.subcommand()
    {
        return matches!(
            (domain, action),
            ("extension", "config") | ("dashboard", "snapshot")
        );
    }
    false
}

fn is_loop_neomind_invocation_proven_readonly(after_neomind: &[ShellTok]) -> bool {
    use neomind_cli_ops::dispatch::{CliSideEffect, classify_argv};
    let Some((argv, has_help)) = sanitize_loop_neomind_tokens(after_neomind, true, true) else {
        return false;
    };
    if has_help {
        return true;
    }
    if argv.len() < 2 {
        return false;
    }
    if !matches!(classify_argv(&argv), Ok(CliSideEffect::ProvenReadOnly)) {
        return false;
    }
    // `extension config` and `dashboard snapshot` flip from read-only to mutating
    // if an unquoted `$args` expands to `--set`, `-o`, `--out`, or `--share-url`.
    if is_flag_sensitive_readonly_argv(&argv)
        && after_neomind
            .iter()
            .any(|t| !t.quoted && t.text.contains('$'))
    {
        return false;
    }
    true
}

fn is_env_assignment_tok(tok: &ShellTok) -> bool {
    if tok.quoted || tok.text.starts_with('-') {
        return false;
    }
    let Some((name, _)) = tok.text.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.chars().next().unwrap().is_ascii_digit()
}

/// Skip leading control-flow prefixes (`do`/`then`/`else`/`elif`/`if`/`!`/`while`/`until`/`time`),
/// `(`, `$(`, `VAR=val` assignments, `env`, `timeout <dur>`, `nohup`, `nice`, `command`, `exec`.
fn skip_leading_shell_wrappers(toks: &[ShellTok]) -> usize {
    // Delegate wrapper skipping to the canonical `shell::parse::skip_one_wrapper_prefix`
    // (covers `sudo`, `stdbuf`, `timeout`, `nice`, `env`, `nohup`, `command`, `exec`,
    // `time`, leading redirections, and bundled short flags). Only shell *syntax*
    // prefixes (keywords, redirections, `VAR=val`, `(`, `$(`) require `!tok.quoted` —
    // quoted external wrapper names like `"env"` or `"timeout"` still execute in bash.
    let mut i = 0usize;
    while i < toks.len() {
        let tok = &toks[i];
        if !tok.quoted && (matches!(tok.text.as_str(), "(" | "$(") || is_env_assignment_tok(tok)) {
            i += 1;
            continue;
        }
        if tok.quoted {
            let is_shell_syntax = matches!(
                tok.text.as_str(),
                "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" | "{"
            ) || (tok.text.contains('=') && !tok.text.starts_with('-'))
                || super::parse::is_leading_redirection_token(&tok.text).is_some();
            if is_shell_syntax {
                break;
            }
        }
        let head_bin = tok
            .text
            .trim_start_matches("$(")
            .trim_start_matches('(')
            .rsplit('/')
            .next()
            .unwrap_or("");
        if head_bin == "xargs" {
            // Preserve `xargs` boundary for `statement_starts_xargs` and
            // `extract_inline_shell_script` (which consume `xargs` flags separately).
            break;
        }
        let raw_slice: Vec<String> = toks[i..]
            .iter()
            .enumerate()
            .map(|(off, t)| {
                if off == 0 && !t.quoted {
                    t.text
                        .trim_start_matches("$(")
                        .trim_start_matches('(')
                        .to_string()
                } else {
                    t.text.clone()
                }
            })
            .collect();
        let advanced = super::parse::skip_one_wrapper_prefix(&raw_slice);
        if advanced == 0 {
            break;
        }
        i += advanced;
    }
    i
}

fn statement_starts_xargs(toks: &[ShellTok]) -> bool {
    let i = skip_leading_shell_wrappers(toks);
    let Some(tok) = toks.get(i) else {
        return false;
    };
    tok.text
        .trim_start_matches("$(")
        .trim_start_matches('(')
        .rsplit('/')
        .next()
        == Some("xargs")
}

fn skip_xargs_and_flags(toks: &[ShellTok], mut i: usize) -> usize {
    i += 1; // skip `xargs`
    while i < toks.len() {
        let arg = toks[i].text.as_str();
        if arg == "--" {
            return i + 1;
        }
        if arg.starts_with('-') {
            if arg.contains('=')
                || (arg.len() > 2
                    && (arg.starts_with("-I") || arg.starts_with("-n") || arg.starts_with("-P")))
            {
                i += 1;
                continue;
            }
            let takes_val = matches!(
                arg,
                "-I" | "-n"
                    | "-P"
                    | "-R"
                    | "-S"
                    | "-d"
                    | "-L"
                    | "-s"
                    | "-E"
                    | "-a"
                    | "--max-args"
                    | "--max-procs"
                    | "--delimiter"
                    | "--max-lines"
                    | "--max-chars"
                    | "--arg-file"
                    | "--process-slot-var"
            );
            i += if takes_val { 2 } else { 1 };
            continue;
        }
        return i;
    }
    i
}

fn find_neomind_after_prefix(toks: &[ShellTok]) -> Option<&[ShellTok]> {
    let mut i = skip_leading_shell_wrappers(toks);
    if let Some(tok) = toks.get(i)
        && tok
            .text
            .trim_start_matches("$(")
            .trim_start_matches('(')
            .rsplit('/')
            .next()
            == Some("xargs")
    {
        i = skip_xargs_and_flags(toks, i);
        i += skip_leading_shell_wrappers(&toks[i..]);
    }
    let tok = toks.get(i)?;
    if !tok.text.chars().any(char::is_whitespace) {
        let bin = tok
            .text
            .trim_start_matches("$(")
            .trim_start_matches('(')
            .rsplit('/')
            .next()
            .unwrap_or("");
        if bin.eq_ignore_ascii_case("neomind") {
            return Some(&toks[i + 1..]);
        }
    }
    None
}

fn extract_inline_shell_script(toks: &[ShellTok]) -> Option<String> {
    let mut i = skip_leading_shell_wrappers(toks);
    if let Some(tok) = toks.get(i)
        && tok
            .text
            .trim_start_matches("$(")
            .trim_start_matches('(')
            .rsplit('/')
            .next()
            == Some("xargs")
    {
        i = skip_xargs_and_flags(toks, i);
        i += skip_leading_shell_wrappers(&toks[i..]);
    }
    let bin_tok = toks.get(i)?;
    if bin_tok.text.chars().any(char::is_whitespace) {
        return None;
    }
    let bin = bin_tok
        .text
        .trim_start_matches("$(")
        .trim_start_matches('(')
        .rsplit('/')
        .next()
        .unwrap_or("");
    let rest_strings: Vec<String> = toks[i + 1..].iter().map(|t| t.text.clone()).collect();
    if matches!(bin, "sh" | "bash" | "zsh" | "dash" | "ash") {
        return super::parse::extract_shell_c_script(&rest_strings).map(str::to_string);
    }
    if bin == "env" {
        let all_strings: Vec<String> = toks[i..].iter().map(|t| t.text.clone()).collect();
        return super::parse::extract_env_s_script(&all_strings, 0).map(str::to_string);
    }
    if matches!(bin, "su" | "runuser") {
        return crate::toolkit::policy::extract_su_c_script(&rest_strings).map(str::to_string);
    }
    None
}

fn extract_embedded_substitutions(raw_stmt: &str) -> Vec<String> {
    let mut scripts = Vec::new();
    let chars: Vec<char> = raw_stmt.chars().collect();
    let mut idx = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    while idx < chars.len() {
        let ch = chars[idx];
        if escaped {
            escaped = false;
            idx += 1;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            idx += 1;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            idx += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            idx += 1;
            continue;
        }
        if !in_single {
            if ch == '$' && chars.get(idx + 1) == Some(&'(') {
                let start = idx + 2;
                let mut depth = 1usize;
                let mut j = start;
                let mut sub_single = false;
                let mut sub_double = false;
                let mut sub_esc = false;
                while j < chars.len() && depth > 0 {
                    let c = chars[j];
                    if sub_esc {
                        sub_esc = false;
                    } else if c == '\\' && !sub_single {
                        sub_esc = true;
                    } else if c == '\'' && !sub_double {
                        sub_single = !sub_single;
                    } else if c == '"' && !sub_single {
                        sub_double = !sub_double;
                    } else if !sub_single && !sub_double {
                        match c {
                            '(' => depth += 1,
                            ')' => depth -= 1,
                            _ => {}
                        }
                    }
                    j += 1;
                }
                if depth == 0 && j > start + 1 {
                    let inner: String = chars[start..j - 1].iter().collect();
                    if !inner.trim().is_empty() {
                        scripts.push(inner);
                    }
                }
                idx = j;
                continue;
            }
            if ch == '`' {
                let start = idx + 1;
                let mut j = start;
                let mut bt_esc = false;
                while j < chars.len() {
                    if bt_esc {
                        bt_esc = false;
                    } else if chars[j] == '\\' {
                        bt_esc = true;
                    } else if chars[j] == '`' {
                        break;
                    }
                    j += 1;
                }
                if j < chars.len() && j > start {
                    let inner: String = chars[start..j].iter().collect();
                    if !inner.trim().is_empty() {
                        scripts.push(inner);
                    }
                }
                idx = j + 1;
                continue;
            }
        }
        idx += 1;
    }
    scripts
}

fn normalize_leading_neomind_argv(raw: &str) -> Option<Vec<String>> {
    let toks = split_shell_statements_with_quotes(raw);
    let (tok_list, _) = toks.first()?;
    let idx = skip_leading_shell_wrappers(tok_list);
    let bin_tok = tok_list.get(idx)?;
    if bin_tok.text.chars().any(char::is_whitespace) {
        return None;
    }
    let bin = bin_tok
        .text
        .trim_start_matches("$(")
        .trim_start_matches('(')
        .rsplit('/')
        .next()
        .unwrap_or("");
    if !bin.eq_ignore_ascii_case("neomind") {
        return None;
    }
    let (argv, _) = sanitize_loop_neomind_tokens(&tok_list[idx + 1..], false, false)?;
    Some(argv)
}

fn extract_mutating_domain_action_target(argv: &[String]) -> Option<(String, String, String)> {
    use clap::CommandFactory;
    let cmd = neomind_cli_ops::dispatch::commands::Args::command();
    if let Ok(matches) = cmd.clone().try_get_matches_from(argv.iter())
        && let Some((domain, mut cur_matches)) = matches.subcommand()
    {
        let mut action_parts: Vec<String> = Vec::new();
        let mut leaf_cmd = cmd.find_subcommand(domain);
        while let Some((sub_name, sub_matches)) = cur_matches.subcommand() {
            action_parts.push(sub_name.to_ascii_lowercase());
            leaf_cmd = leaf_cmd.and_then(|c| c.find_subcommand(sub_name));
            cur_matches = sub_matches;
        }
        if action_parts.is_empty() {
            return None;
        }
        let action = action_parts.join(" ");
        let mut target = String::new();
        if let Some(lc) = leaf_cmd {
            for pos_arg in lc.get_positionals() {
                if let Ok(Some(val)) = cur_matches.try_get_one::<String>(pos_arg.get_id().as_str())
                {
                    target = val.clone();
                    break;
                }
            }
        }
        if target.is_empty() {
            for key in [
                "id",
                "name",
                "device_id",
                "rule_id",
                "agent_id",
                "extension_id",
                "dashboard_id",
                "session_id",
                "device_type",
                "type_id",
            ] {
                if let Ok(Some(val)) = cur_matches.try_get_one::<String>(key) {
                    target = val.clone();
                    break;
                }
            }
        }
        return Some((domain.to_ascii_lowercase(), action, target));
    }

    let mut pos: Vec<&str> = Vec::new();
    let mut id_flag: Option<&str> = None;
    let mut i = 1usize; // skip argv[0] ("neomind")
    while i < argv.len() {
        let a = argv[i].as_str();
        if a == "--id" {
            if let Some(val) = argv.get(i + 1) {
                id_flag = Some(val.as_str());
            }
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            if !a.contains('=')
                && (is_shell_global_flag_with_value(a)
                    || matches!(
                        a,
                        "--params"
                            | "-p"
                            | "--params-file"
                            | "--param"
                            | "--data"
                            | "--set"
                            | "--body"
                            | "--code"
                            | "-c"
                            | "--code-file"
                            | "--code-base64"
                            | "--origin"
                            | "--components"
                            | "--config"
                            | "--input"
                            | "--ids"
                            | "--name"
                            | "--enabled"
                            | "--description"
                            | "--title"
                            | "--out"
                            | "-o"
                            | "--output"
                            | "--image-format"
                    ))
            {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        pos.push(a);
        i += 1;
    }
    let domain = pos.first()?.to_ascii_lowercase();
    let action = pos.get(1)?.to_ascii_lowercase();
    let target = pos.get(2).copied().or(id_flag).unwrap_or("").to_string();
    Some((domain, action, target))
}

fn wrapped_mutating_neomind_refusal_inner(
    command: &str,
    depth: usize,
    in_enclosing_loop: bool,
) -> Option<String> {
    if depth > 4 {
        return None;
    }
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    for sub in extract_embedded_substitutions(trimmed) {
        if let Some(refusal) =
            wrapped_mutating_neomind_refusal_inner(&sub, depth + 1, in_enclosing_loop)
        {
            return Some(refusal);
        }
    }
    let statements = split_shell_statements_with_quotes(trimmed);
    if statements.is_empty() {
        return None;
    }

    // Condition A: unquoted shell loop construct (`for/while/until ... do ... done`
    // body, or `xargs` in command position) combined with a non-read-only `neomind` invocation.
    let mut pending_loops = 0usize;
    let mut active_loop_depth = 0usize;
    for (toks, raw_stmt) in &statements {
        // Strip leading control-flow wrappers (`then`, `else`, `elif`, `{`, `(`,
        // and `do` when it opens a pending loop header) to locate loop headers.
        let mut head_idx = 0usize;
        let mut consumed_do = false;
        while let Some(tok) = toks.get(head_idx) {
            if tok.quoted {
                break;
            }
            let norm = tok
                .text
                .trim_start_matches("$(")
                .trim_start_matches('(')
                .rsplit('/')
                .next()
                .unwrap_or(tok.text.as_str());
            if matches!(norm, "then" | "else" | "elif" | "{" | "(") {
                head_idx += 1;
                continue;
            }
            if norm == "do" && pending_loops > 0 && !consumed_do {
                pending_loops = pending_loops.saturating_sub(1);
                active_loop_depth += 1;
                consumed_do = true;
                head_idx += 1;
                continue;
            }
            break;
        }

        let head_unquoted = toks.get(head_idx).filter(|t| !t.quoted).map(|t| {
            t.text
                .trim_start_matches("$(")
                .trim_start_matches('(')
                .rsplit('/')
                .next()
                .unwrap_or(t.text.as_str())
        });

        if matches!(head_unquoted, Some("done" | "done)")) {
            if active_loop_depth > 0 {
                active_loop_depth -= 1;
            } else {
                pending_loops = pending_loops.saturating_sub(1);
            }
            continue;
        }

        let mut starts_loop_body = consumed_do;
        if matches!(head_unquoted, Some("for" | "while" | "until")) {
            pending_loops += 1;
            if toks[head_idx + 1..]
                .iter()
                .any(|t| !t.quoted && t.text == "do")
            {
                starts_loop_body = true;
            }
        } else if !consumed_do
            && toks[head_idx..].iter().any(|t| !t.quoted && t.text == "do")
            && pending_loops > 0
        {
            pending_loops = pending_loops.saturating_sub(1);
            active_loop_depth += 1;
            starts_loop_body = true;
        }

        let stmt_is_xargs = statement_starts_xargs(toks);
        let in_loop_scope = in_enclosing_loop
            || active_loop_depth > 0
            || pending_loops > 0
            || starts_loop_body
            || stmt_is_xargs;

        if let Some(inline_script) = extract_inline_shell_script(toks)
            && let Some(refusal) =
                wrapped_mutating_neomind_refusal_inner(&inline_script, depth + 1, in_loop_scope)
        {
            return Some(refusal);
        }

        for sub in extract_embedded_substitutions(raw_stmt) {
            if let Some(refusal) =
                wrapped_mutating_neomind_refusal_inner(&sub, depth + 1, in_loop_scope)
            {
                return Some(refusal);
            }
        }

        if in_loop_scope
            && let Some(after_neomind) = find_neomind_after_prefix(toks)
            && !is_loop_neomind_invocation_proven_readonly(after_neomind)
        {
            return Some(
                "REFUSED: do not execute mutating or variable-action `neomind` commands inside a shell loop (for/while/until/xargs). Issue each intended `neomind <domain> <action> ...` as its own direct bare shell tool call so schema validation, write gates, and real exit codes apply, and execute only the specific action requested.".to_string(),
            );
        }

        if starts_loop_body && matches!(head_unquoted, Some("for" | "while" | "until")) {
            pending_loops = pending_loops.saturating_sub(1);
            active_loop_depth += 1;
        }
    }

    // Condition B: multiple mutating calls on the same `(domain, action, target)`
    // in a single chained shell command (e.g. `neomind device control dev1 cmd1; neomind device control dev1 cmd2`).
    if statements.len() >= 2 {
        use neomind_cli_ops::dispatch::{CliSideEffect, classify_argv};
        let mut mutation_counts: std::collections::HashMap<(String, String, String), usize> =
            std::collections::HashMap::new();
        for (_, raw_stmt) in &statements {
            let base = super::strip_truncation_pipeline_base(raw_stmt.trim())
                .unwrap_or_else(|| raw_stmt.trim().to_string());
            let Some(argv) = normalize_leading_neomind_argv(&base) else {
                continue;
            };
            if matches!(classify_argv(&argv), Ok(CliSideEffect::Mutating))
                && let Some((domain, action, target)) = extract_mutating_domain_action_target(&argv)
                && !target.is_empty()
            {
                let count = mutation_counts
                    .entry((domain.clone(), action.clone(), target.clone()))
                    .or_insert(0);
                *count += 1;
                if *count >= 2 {
                    return Some(format!(
                        "REFUSED: do not batch multiple mutating `neomind {domain} {action}` calls against the same target ('{target}') in one shell command. Execute one single intended command per tool call and inspect its result before deciding whether another action is needed."
                    ));
                }
            }
        }
    }

    None
}

/// Refuse wrapped shell loops or single-command multi-mutation batches over
/// `neomind` CLI resources so weak models cannot fire unbounded write storms.
pub(super) fn wrapped_mutating_neomind_refusal(command: &str) -> Option<String> {
    wrapped_mutating_neomind_refusal_inner(command, 0, false)
}
