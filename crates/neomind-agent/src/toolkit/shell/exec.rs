use super::subprocess::*;
use super::*;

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
    pub(super) fn resolve_api_key() -> Option<String> {
        std::env::var("NEOMIND_API_KEY").ok().or_else(|| {
            neomind_cli_ops::auto_auth::read_default_api_key_from(
                &neomind_cli_ops::auto_auth::resolve_data_dir(),
            )
        })
    }

    /// Execute a command with timeout and output capture.
    pub(super) async fn execute_command(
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
                    } else if let Some(hint) = subprocess_missing_path_hint(
                        command,
                        &stderr,
                        &Self::resolve_shell_data_dir(),
                    ) {
                        stderr.push_str(&hint);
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
