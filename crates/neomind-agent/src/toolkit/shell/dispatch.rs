use super::argv_normalize::*;
use super::extension_bind::*;
use super::subprocess::*;
use super::*;

struct CliCommandIndex {
    top_domains: std::collections::HashSet<String>,
    nested_unique: std::collections::HashMap<String, (String, String)>,
    nested_shared: std::collections::HashMap<String, Vec<String>>,
    domain_list_str: String,
}

/// Detect a standalone `neomind ...` invocation containing an unquoted
/// angle-bracket placeholder like `<ID>` or `<dashboard_id>` (not shell pipes/chains).
fn looks_like_bare_neomind_placeholder(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if !trimmed.starts_with("neomind ") {
        return false;
    }
    if trimmed.contains("&&")
        || trimmed.contains("||")
        || trimmed.contains(';')
        || trimmed.contains('|')
    {
        return false;
    }
    let bytes = trimmed.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'<' {
            let rest = &trimmed[i + 1..];
            if let Some(close) = rest.find('>') {
                let inner = &rest[..close];
                if !inner.is_empty()
                    && inner.len() <= 40
                    && inner
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Default to JSON output in-process unless the caller explicitly asked for
/// `--format text` or `--format human`.
pub(super) fn in_process_output_format(argv: &[String]) -> neomind_cli_ops::types::OutputFormat {
    let explicit_text = argv
        .windows(2)
        .any(|w| w[0] == "--format" && matches!(w[1].as_str(), "text" | "human"))
        || argv
            .iter()
            .any(|a| matches!(a.as_str(), "--format=text" | "--format=human"));
    if explicit_text {
        neomind_cli_ops::types::OutputFormat::Human
    } else {
        neomind_cli_ops::types::OutputFormat::Json
    }
}

impl ShellTool {
    /// Render compact in-process `--help` directly from clap's
    /// `Args::command()` tree (zero subprocess spawn, no `current_exe()`
    /// hazard in desktop/Tauri binaries).
    ///
    /// Attached ONLY to the separate `usage_hint` JSON field on clap parse
    /// failure / unknown subcommand — never appended to `stdout` and never
    /// emitted on successful commands.
    pub(super) fn in_process_domain_help(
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
        if let Some(sub) = subcommand.filter(|s| !s.starts_with('-'))
            && let Some(sub_cmd) = domain_cmd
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
    pub(super) fn prefer_usage_sections(help: &str, max_lines: usize) -> String {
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

    fn cli_command_index() -> &'static CliCommandIndex {
        static INDEX: std::sync::OnceLock<CliCommandIndex> = std::sync::OnceLock::new();
        INDEX.get_or_init(|| {
            use clap::CommandFactory;
            let mut root = neomind_cli_ops::dispatch::commands::Args::command();
            root.build();
            let mut top_domains = std::collections::HashSet::new();
            let mut top_domain_list = Vec::new();
            let mut candidates: std::collections::HashMap<String, Vec<(String, String)>> =
                std::collections::HashMap::new();

            for d in root.get_subcommands() {
                let parent = d.get_name();
                if d.is_hide_set()
                    || !neomind_cli_ops::dispatch::is_in_process_top_level_command(parent)
                {
                    continue;
                }
                top_domains.insert(parent.to_string());
                top_domain_list.push(parent.to_string());
                for alias in d.get_all_aliases() {
                    top_domains.insert(alias.to_string());
                }
                for sub in d.get_subcommands() {
                    let sub_name = sub.get_name();
                    if sub_name == "help" {
                        continue;
                    }
                    candidates
                        .entry(sub_name.to_string())
                        .or_default()
                        .push((parent.to_string(), sub_name.to_string()));
                    for alias in sub.get_all_aliases() {
                        candidates
                            .entry(alias.to_string())
                            .or_default()
                            .push((parent.to_string(), sub_name.to_string()));
                    }
                }
            }
            top_domain_list.sort();
            let mut nested_unique = std::collections::HashMap::new();
            let mut nested_shared = std::collections::HashMap::new();
            for (sub_or_alias, owners) in candidates {
                let mut deduped = owners;
                deduped.sort();
                deduped.dedup();
                if deduped.len() == 1 {
                    nested_unique.insert(sub_or_alias, deduped.into_iter().next().unwrap());
                } else {
                    let mut parents: Vec<String> = deduped.into_iter().map(|(p, _)| p).collect();
                    parents.sort();
                    parents.dedup();
                    if !parents.is_empty() {
                        nested_shared.insert(sub_or_alias, parents);
                    }
                }
            }
            CliCommandIndex {
                top_domains,
                nested_unique,
                nested_shared,
                domain_list_str: top_domain_list.join(", "),
            }
        })
    }

    /// Resolve a mistakenly used skill ID (e.g. `rule-management`) or nested
    /// child subcommand placed in the top-level domain slot (e.g. `channel-list`)
    /// to `(real_domain, optional_subcommand, corrective_note)`.
    pub(super) fn resolve_skill_or_nested_subcommand(
        domain: &str,
    ) -> Option<(String, Option<String>, String)> {
        if domain.is_empty() || domain.starts_with('-') {
            return None;
        }
        let skill_target = match domain {
            "device-onboarding" | "device-management" | "onboarding" => Some(("device", None)),
            "rule-management" => Some(("rule", None)),
            "dashboard-management" => Some(("dashboard", None)),
            "extension-development" | "extension-dev" | "extension-management" => {
                Some(("extension", None))
            }
            "connector-management" | "broker" => Some(("connector", None)),
            "agent-management" | "automation-management" => Some(("agent", None)),
            "transform-management" => Some(("transform", None)),
            "widget-management" | "widget-development" | "widget-dev" => Some(("widget", None)),
            "message-management"
            | "notification-management"
            | "notification"
            | "notify"
            | "alerts"
            | "channels" => Some(("message", None)),
            "data-push-management" | "data-push" => Some(("push", None)),
            "llm-management" | "model" | "models" => Some(("llm", None)),
            "settings-management" => Some(("settings", None)),
            "system-management" => Some(("system", None)),
            "system-info" => Some(("system", Some("info"))),
            _ => None,
        };
        if let Some((real_domain, forced_sub)) = skill_target {
            let cmd_preview = match forced_sub {
                Some(sub) => format!("neomind {real_domain} {sub} ..."),
                None => format!("neomind {real_domain} ..."),
            };
            let label = if matches!(
                domain,
                "model" | "models" | "broker" | "notify" | "notification" | "alerts" | "channels"
            ) {
                "an alias"
            } else {
                "a skill ID"
            };
            return Some((
                real_domain.to_string(),
                forced_sub.map(str::to_string),
                format!("`{domain}` is {label}, not a CLI domain. Run `{cmd_preview}`."),
            ));
        }

        let idx = Self::cli_command_index();
        if idx.top_domains.contains(domain) {
            return None;
        }
        if let Some(singular) = domain
            .strip_suffix("es")
            .filter(|s| idx.top_domains.contains(*s))
            .or_else(|| {
                domain
                    .strip_suffix('s')
                    .filter(|s| idx.top_domains.contains(*s))
            })
        {
            return Some((
                singular.to_string(),
                None,
                format!(
                    "`{domain}` is a plural form, not a CLI domain. Run `neomind {singular} ...`."
                ),
            ));
        }
        if let Some((parent, sub)) = idx.nested_unique.get(domain) {
            let note = format!(
                "`{domain}` is a subcommand under `neomind {parent}`. Run `neomind {parent} {sub} ...`."
            );
            return Some((parent.clone(), Some(sub.clone()), note));
        }
        None
    }

    /// Build `domain sub <ID> --flag <NAME>` from clap required positionals
    /// and required non-JSON flags. The primary JSON flag is omitted because
    /// Chat should put that payload in shell `params`.
    pub(super) fn clap_required_command_template(
        domain: &str,
        sub: &str,
        json_flag: &str,
    ) -> String {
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
    pub(super) fn resolve_neomind_executable() -> std::path::PathBuf {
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
    pub(super) async fn spawn_neomind_argv(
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
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        set_process_group(&mut cmd);
        if let Some(key) = Self::resolve_api_key() {
            cmd.env("NEOMIND_API_KEY", key);
        }
        if let Some(base) = Self::resolve_api_base() {
            cmd.env("NEOMIND_API_BASE", base);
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
    pub(super) async fn try_in_process_dispatch_with_cwd(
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
        let (base, stderr_redirect, truncation) = split_truncation_pipeline(command.trim())?;
        let output = self
            .dispatch_in_process(&base, working_dir, timeout)
            .await?;
        Some(apply_truncation_pipeline(
            output,
            stderr_redirect,
            &truncation,
        ))
    }

    /// In-process dispatch of a single (pipe-free) neomind command line.
    pub(super) async fn dispatch_in_process(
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
                                    background_task_id: None,
                                    elapsed_ms: None,
                                    ttl_remaining_secs: None,
                                    full_output_path: None,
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
                                    background_task_id: None,
                                    elapsed_ms: None,
                                    ttl_remaining_secs: None,
                                    full_output_path: None,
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
                    background_task_id: None,
                    elapsed_ms: None,
                    ttl_remaining_secs: None,
                    full_output_path: None,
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
                if e.contains("angle-bracket placeholders")
                    && looks_like_bare_neomind_placeholder(trimmed)
                {
                    return Some(CommandOutput::plain(Some(2), String::new(), e, false));
                }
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
        let argv = strip_host_meta_from_argv(argv);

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

        // Pass auth + effective output format explicitly via DispatchContext —
        // default to JSON in-process unless the caller explicitly passed `--format text` / `human`.
        let out_format = in_process_output_format(&argv);
        let dispatch_ctx = neomind_cli_ops::dispatch::DispatchContext {
            api_base: Self::resolve_api_base(),
            api_key: Self::resolve_api_key(),
            output_format: Some(out_format),
            caller_origin: Some("agent".to_string()),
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
                let stdout = if out_format == neomind_cli_ops::types::OutputFormat::Human {
                    neomind_cli_ops::output::format_output(&resp, out_format)
                } else {
                    serde_json::to_string_pretty(&resp).unwrap_or_else(|e| {
                        format!(
                            "{{\"success\":false,\"error\":\"serialize failed: {}\"}}",
                            e
                        )
                    })
                };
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
                    background_task_id: None,
                    elapsed_ms: None,
                    ttl_remaining_secs: None,
                    full_output_path: None,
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
                    let (domain_opt, subcommand) = if let Some((domain, action)) =
                        neomind_cli_ops::json_arg::domain_action_from_argv(&argv)
                    {
                        (Some(domain), Some(action))
                    } else {
                        let domain_idx =
                            neomind_cli_ops::json_arg::domain_token_index(&argv).unwrap_or(1);
                        let dom = argv.get(domain_idx).map(String::as_str);
                        let sub = argv
                            .iter()
                            .skip(domain_idx + 1)
                            .find(|s| !s.starts_with('-'))
                            .map(String::as_str);
                        (dom, sub)
                    };

                    domain_opt.and_then(|domain| {
                        Self::in_process_domain_help(domain, subcommand, "retry with the exact one")
                            .or_else(|| {
                                Self::resolve_skill_or_nested_subcommand(domain).map(
                                    |(real_domain, forced_sub, note)| {
                                        let target_sub = forced_sub.as_deref().or(subcommand);
                                        match Self::in_process_domain_help(
                                            &real_domain,
                                            target_sub,
                                            "retry with the exact one",
                                        ) {
                                            Some(help) => format!("{note}\n{help}"),
                                            None => note,
                                        }
                                    },
                                )
                            })
                            .or_else(|| {
                                subcommand.and_then(|action| {
                                    neomind_cli_ops::json_arg::find_domain_command_contract(
                                        domain, action,
                                    )
                                    .map(|c| c.format_hint())
                                })
                            })
                            .or_else(|| {
                                if !domain.starts_with('-') {
                                    let idx = Self::cli_command_index();
                                    if let Some(owners) = idx.nested_shared.get(domain) {
                                        Some(format!(
                                            "Missing <domain> before `{domain}` — `{domain}` is a subcommand under: {}. Use `neomind <domain> {domain} ...`. Valid domains: {}.",
                                            owners.join(", "),
                                            idx.domain_list_str
                                        ))
                                    } else {
                                        Some(format!(
                                            "Unknown domain `{}`. Valid domains: {}.",
                                            domain,
                                            idx.domain_list_str
                                        ))
                                    }
                                } else {
                                    None
                                }
                            })
                    })
                };
                Some(CommandOutput {
                    exit_code: Some(2),
                    stdout: String::new(),
                    stderr,
                    timed_out: false,
                    domain_index,
                    usage_hint,
                    background_task_id: None,
                    elapsed_ms: None,
                    ttl_remaining_secs: None,
                    full_output_path: None,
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
                    background_task_id: None,
                    elapsed_ms: None,
                    ttl_remaining_secs: None,
                    full_output_path: None,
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
}
