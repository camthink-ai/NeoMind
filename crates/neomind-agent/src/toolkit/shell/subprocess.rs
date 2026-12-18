use super::*;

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
pub(super) struct SubprocessGuard {
    /// `None` after clean exit (disarmed) or after explicit reap on timeout.
    pub(super) child: Option<tokio::process::Child>,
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
pub(super) fn resolve_unix_shell(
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
pub(super) fn shell_path() -> (String, bool) {
    let shell_env = std::env::var("SHELL").ok();
    resolve_unix_shell(shell_env.as_deref(), cfg!(target_os = "linux"), |p| {
        std::path::Path::new(p).is_file()
    })
}

/// Safely single-quotes a string for POSIX sh/bash/zsh.
#[cfg(unix)]
pub(super) fn posix_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Prepends `dir` to `PATH` inside a login-shell command string so profile scripts
/// (e.g., `/etc/zprofile` running `/usr/libexec/path_helper`) cannot shadow `dir`.
#[cfg(unix)]
pub(super) fn wrap_login_command_with_path(command: &str, dir: &str) -> String {
    format!(
        "PATH={}:\"${{PATH:-}}\"; export PATH\n{}",
        posix_single_quote(dir),
        command
    )
}

#[cfg(windows)]
pub(super) fn shell_path() -> (&'static str, bool) {
    ("cmd", false)
}

/// Adds the shell flag argument.
/// Unix: `-l -c` when `is_login` is true, `-c` otherwise.
/// Windows: `/C`.
#[cfg(unix)]
pub(super) fn shell_arg(cmd: &mut std::process::Command, command: &str, is_login: bool) {
    if is_login {
        cmd.arg("-l");
    }
    cmd.arg("-c").arg(command);
}

#[cfg(windows)]
pub(super) fn shell_arg(cmd: &mut std::process::Command, command: &str, _is_login: bool) {
    cmd.arg("/C").arg(command);
}

/// Isolate the child into a new session and process group (Unix only).
///
/// Uses `setsid()` rather than `process_group(0)` (`setpgid`) so the child gets
/// BOTH a fresh PGID (`PGID == PID`, needed for `killpg`) AND no inherited
/// controlling terminal (`/dev/tty`). Without `setsid()`, reading `/dev/tty`
/// (e.g. `head /dev/tty`, `ssh`, `sudo`) triggers `SIGTTIN` in a background
/// process group and hangs until the task TTL kills it.
#[cfg(unix)]
pub(super) fn set_process_group(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: Only async-signal-safe syscalls (`setsid` / `setpgid`) are called
    // between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                // Fallback if the child is already a pgrp leader in an unusual harness.
                if libc::setpgid(0, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

#[cfg(windows)]
pub(super) fn set_process_group(_cmd: &mut std::process::Command) {
    // On Windows, child processes are naturally terminated when the parent dies
    // via Job Object inheritance. No explicit action needed for our use case.
}

/// PATH element delimiter — `:` on Unix, `;` on Windows.
#[cfg(unix)]
pub(super) fn path_delimiter() -> &'static str {
    ":"
}

#[cfg(windows)]
pub(super) fn path_delimiter() -> &'static str {
    ";"
}

/// Kill a process by PID. On Unix, kills the entire process group to prevent orphans.
/// Returns `true` when termination was confirmed (signal delivered or process already exited).
#[cfg(unix)]
pub(super) fn kill_process_by_pid(pid: Option<u32>) -> bool {
    let Some(pid) = pid else {
        return true;
    };
    // PID of child is also the PGID since we used setsid() (with setpgid fallback)
    unsafe {
        if libc::killpg(pid as i32, libc::SIGKILL) == 0 {
            return true;
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            // Process group already exited.
            return true;
        }
        if err.raw_os_error() == Some(libc::EPERM) {
            // On macOS, killpg on an exited/zombie child can return EPERM;
            // fall back to direct kill(pid). Only treat ESRCH as already-exited;
            // EPERM on kill(pid) indicates a real permission failure (or PID reuse)
            // so return false to preserve SessionTaskManager concurrency caps.
            if libc::kill(pid as i32, libc::SIGKILL) == 0 {
                return true;
            }
            let pid_err = std::io::Error::last_os_error();
            if pid_err.raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
        }
        tracing::warn!("Failed to kill process group {}: {}", pid, err);
        false
    }
}

#[cfg(windows)]
pub(super) fn kill_process_by_pid(pid: Option<u32>) -> bool {
    let Some(pid) = pid else {
        return true;
    };
    // TerminateProcess expects a HANDLE, not a PID. We must OpenProcess
    // first, terminate, then CloseHandle. The previous code cast the PID
    // directly to a HANDLE, which is always invalid — the call silently
    // failed and timed-out subprocesses kept running.
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            let err = std::io::Error::last_os_error();
            tracing::warn!("OpenProcess failed for pid {}: {}", pid, err);
            return err.raw_os_error() != Some(ERROR_ACCESS_DENIED as i32);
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
        terminated
    }
}

/// Verify that a persisted orphan PGID still belongs to the recorded shell task
/// before startup cleanup sends `SIGKILL`, preventing cross-reboot PID reuse
/// from killing an unrelated user process group.
#[cfg(unix)]
pub(super) fn verify_orphaned_pgid_matches(pid: u32, expected_started_at_ms: i64) -> bool {
    if pid <= 1 || pid == std::process::id() || expected_started_at_ms <= 0 {
        return false;
    }
    // Our children are spawned via `setsid()` (with `setpgid(0, 0)` fallback), so PGID == PID.
    let pgid = unsafe { libc::getpgid(pid as libc::pid_t) };
    if pgid != pid as libc::pid_t {
        return false;
    }

    #[cfg(target_os = "macos")]
    {
        let mut mib = [libc::CTL_KERN, libc::KERN_BOOTTIME];
        let mut boottime: libc::timeval = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<libc::timeval>();
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                2,
                &mut boottime as *mut _ as *mut libc::c_void,
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || size != std::mem::size_of::<libc::timeval>() {
            return false;
        }
        let boot_ms = (boottime.tv_sec as i64)
            .saturating_mul(1000)
            .saturating_add((boottime.tv_usec as i64) / 1000);
        if expected_started_at_ms < boot_ms.saturating_sub(5_000) {
            return false;
        }
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let expected_sz = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let ret = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDTBSDINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                expected_sz,
            )
        };
        if ret != expected_sz || info.pbi_pgid != pid {
            return false;
        }
        let proc_start_ms = (info.pbi_start_tvsec as i64)
            .saturating_mul(1000)
            .saturating_add((info.pbi_start_tvusec as i64) / 1000);
        (proc_start_ms - expected_started_at_ms).abs() <= 15_000
    }

    #[cfg(target_os = "linux")]
    {
        let Ok(proc_stat) = std::fs::read_to_string("/proc/stat") else {
            return false;
        };
        let Some(btime_secs) = proc_stat.lines().find_map(|line| {
            line.strip_prefix("btime ")
                .and_then(|s| s.trim().parse::<i64>().ok())
        }) else {
            return false;
        };
        let boot_ms = btime_secs.saturating_mul(1000);
        if expected_started_at_ms < boot_ms.saturating_sub(5_000) {
            return false;
        }
        let Ok(pid_stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some(rparen) = pid_stat.rfind(')') else {
            return false;
        };
        let fields: Vec<&str> = pid_stat[rparen + 1..].split_whitespace().collect();
        // Fields after `(comm)`: [0]=state, [1]=ppid, [2]=pgrp, ..., [19]=starttime (ticks).
        let Some(pgrp) = fields.get(2).and_then(|s| s.parse::<u32>().ok()) else {
            return false;
        };
        if pgrp != pid {
            return false;
        }
        let Some(start_ticks) = fields.get(19).and_then(|s| s.parse::<i64>().ok()) else {
            return false;
        };
        let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if clk_tck <= 0 {
            return false;
        }
        let proc_start_ms =
            boot_ms.saturating_add(((start_ticks as i128 * 1000) / (clk_tck as i128)) as i64);
        (proc_start_ms - expected_started_at_ms).abs() <= 15_000
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = expected_started_at_ms;
        false
    }
}

#[cfg(not(unix))]
pub(super) fn verify_orphaned_pgid_matches(_pid: u32, _expected_started_at_ms: i64) -> bool {
    false
}

/// A supported truncation stage of a `| head/tail` pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum TruncationOp {
    Head,
    Tail,
}

/// Truncation stages of a split pipeline: `(op, line_count)` per stage.
/// Split a shell command line on unquoted `&&` or `;` (whichever appears first
/// outside single/double quotes). Returns `None` if neither operator appears
/// outside quotes.
pub(super) fn split_shell_chain_outside_quotes(input: &str) -> Option<(&'static str, Vec<&str>)> {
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
pub(super) fn can_in_process_dispatch_command(command: &str) -> bool {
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

pub(super) type TruncationStages = Vec<(TruncationOp, usize)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StderrRedirect {
    Keep,
    MergeIntoStdout,
    Discard,
}

/// Split a command line into its base command plus an in-process-able
/// truncation pipeline. Models routinely decorate queries as
/// `neomind device list 2>&1 | head -100` or `neomind device get --help 2>/dev/null | head -80`;
/// handling the `head/tail/cat` stages in-process keeps the dispatch on the
/// pure-data path (no subprocess auth dependency). Returns `None` when any
/// pipeline stage is unsupported (grep/sort/…) — the caller falls back to the
/// real shell.
///
/// Returns `(base_command, stderr_redirect, stages)`.
fn split_outside_quotes_first_pipe(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = s[i..].chars().next()?;
        let len = ch.len_utf8();
        if !in_single && ch == '\\' {
            i += len;
            if i < bytes.len() {
                let next_len = s[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                i += next_len;
            }
            continue;
        }
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '|' if !in_single && !in_double => {
                // Reject `||` logical-OR chain from being misparsed as a pipe stage.
                if s[i + len..].starts_with('|') {
                    return None;
                }
                return Some((&s[..i], &s[i + len..]));
            }
            _ => {}
        }
        i += len;
    }
    None
}

fn split_outside_quotes_all_pipes(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = s[i..].chars().next().unwrap();
        let len = ch.len_utf8();
        if !in_single && ch == '\\' {
            i += len;
            if i < bytes.len() {
                let next_len = s[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                i += next_len;
            }
            continue;
        }
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '|' if !in_single && !in_double => {
                out.push(&s[start..i]);
                start = i + len;
            }
            _ => {}
        }
        i += len;
    }
    out.push(&s[start..]);
    out
}

pub(crate) fn strip_truncation_pipeline_base(trimmed: &str) -> Option<String> {
    split_truncation_pipeline(trimmed).map(|(base, _, _)| base)
}

pub(super) fn split_truncation_pipeline(
    trimmed: &str,
) -> Option<(String, StderrRedirect, TruncationStages)> {
    // Only split on `|` outside single/double quotes so quoted `|` / `||` in
    // transform JS, agent prompts, or search queries never fall back to `/bin/sh -c`
    // and lose structured `params`.
    let (base_raw, pipe_part) = match split_outside_quotes_first_pipe(trimmed) {
        Some((b, p)) => (b.trim(), Some(p)),
        None => {
            // If there is an unquoted `||`, do not treat as a single truncation pipeline.
            let mut in_single = false;
            let mut in_double = false;
            let bytes = trimmed.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                let ch = trimmed[i..].chars().next()?;
                let len = ch.len_utf8();
                if !in_single && ch == '\\' {
                    i += len
                        + trimmed[i + len..]
                            .chars()
                            .next()
                            .map(char::len_utf8)
                            .unwrap_or(0);
                    continue;
                }
                match ch {
                    '\'' if !in_double => in_single = !in_single,
                    '"' if !in_single => in_double = !in_double,
                    '|' if !in_single && !in_double => return None,
                    _ => {}
                }
                i += len;
            }
            (trimmed, None)
        }
    };
    let (base, stderr_redirect) = if let Some(b) = base_raw.strip_suffix("2>&1") {
        (b.trim(), StderrRedirect::MergeIntoStdout)
    } else if let Some(b) = base_raw.strip_suffix("2>/dev/null") {
        (b.trim(), StderrRedirect::Discard)
    } else {
        (base_raw, StderrRedirect::Keep)
    };
    if base.is_empty() {
        return None;
    }
    let mut stages: Vec<(TruncationOp, usize)> = Vec::new();
    if let Some(pipes) = pipe_part {
        for stage in split_outside_quotes_all_pipes(pipes) {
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
    Some((base.to_string(), stderr_redirect, stages))
}

/// Apply `2>&1` / `2>/dev/null` stderr handling and `head/tail` line truncation,
/// in pipeline order, to an in-process dispatch result.
pub(super) fn apply_truncation_pipeline(
    mut output: CommandOutput,
    stderr_redirect: StderrRedirect,
    stages: &[(TruncationOp, usize)],
) -> CommandOutput {
    match stderr_redirect {
        StderrRedirect::Keep => {}
        StderrRedirect::MergeIntoStdout => {
            if !output.stderr.is_empty() {
                if !output.stdout.is_empty() {
                    output.stdout.push('\n');
                }
                output.stdout.push_str(&output.stderr);
            }
            output.stderr = String::new();
        }
        StderrRedirect::Discard => {
            output.stderr = String::new();
        }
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

/// Build the stderr text for a clap parse failure.
///
/// clap's own `Display` already prefixes `error: ...`, so the wrapper adds
/// its own prefix only when missing — the 2026-11-08 eval batch archived
/// doubled `error: error: unexpected argument ...` stderr from the
/// unconditional prefix. For the `rule create` fast-path/JSON flag conflict,
/// append an either-or hint (the clap contract itself is unchanged).
pub(super) fn parse_error_stderr(parse_error: &str) -> String {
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
pub(super) fn should_hint_split_path(parse_error: &str, argv: &[String]) -> bool {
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
pub(super) fn subprocess_split_path_hint(command: &str, stderr: &str) -> Option<&'static str> {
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
        "can't find '__main__' module",
        "cannot find '__main__' module",
    ]
    .iter()
    .any(|needle| lower_err.contains(needle));
    let silent_devnull = !has_path_error
        && stderr.is_empty()
        && (command.contains("2>/dev/null") || command.contains("2> /dev/null"));
    if !has_path_error && !silent_devnull {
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
        "chmod", "stat", "file", "find", "grep", "rg", "wc", "cp", "mv", "rm", "mkdir", "touch",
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
        let mut cmd_idx = idx;
        let mut cmd_base = "";
        while cmd_idx > 0 {
            cmd_idx -= 1;
            if tokens[cmd_idx].is_op {
                break;
            }
            if !tokens[cmd_idx].text.starts_with('-') {
                cmd_base = tokens[cmd_idx]
                    .text
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("");
                break;
            }
        }
        let preceded_by_path_cmd = !cmd_base.is_empty() && PATH_COMMANDS.contains(&cmd_base);
        if !next.text.contains('/') && !preceded_by_path_cmd {
            continue;
        }
        if silent_devnull {
            let mut joined = prev.text.clone();
            let mut joined_exists = false;
            for tok in tokens.iter().skip(idx + 1).take(3) {
                if tok.is_op || !tok.unquoted || tok.text.starts_with('-') || rooted(&tok.text) {
                    break;
                }
                joined.push(' ');
                joined.push_str(&tok.text);
                if std::path::Path::new(&joined).exists() {
                    joined_exists = true;
                    break;
                }
            }
            if joined_exists {
                return Some(
                    "\n[Hint: Your command contains an unquoted path with SPACES (e.g. \"Application Support\"). Wrap the full path in double quotes (e.g. bash \"/path/with spaces/script.sh\" or bash \"$NEOMIND_DATA_DIR/script.sh\").]",
                );
            }
            continue;
        }
        let cd_too_many_args = cmd_base == "cd" && lower_err.contains("too many arguments");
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

/// Detect when a shell segment tries to inspect internal binary `*.redb`
/// storage files using text-oriented CLI utilities (`cat`, `grep`, etc.)
/// instead of `neomind` CLI domain commands.
pub(super) fn subprocess_redb_binary_read_hint(command: &str) -> Option<&'static str> {
    const TEXT_READERS: &[&str] = &[
        "cat", "head", "tail", "grep", "egrep", "fgrep", "rg", "strings", "less", "more", "sed",
        "awk",
    ];

    // Split into shell segments respecting quotes, then inspect words in each segment.
    let mut segments: Vec<Vec<String>> = vec![Vec::new()];
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in command.chars() {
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
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            c if c == '\n' || c.is_whitespace() => {
                if !cur.is_empty() {
                    segments.last_mut().unwrap().push(std::mem::take(&mut cur));
                }
            }
            ';' | '|' | '&' => {
                if !cur.is_empty() {
                    segments.last_mut().unwrap().push(std::mem::take(&mut cur));
                }
                if !segments.last().unwrap().is_empty() {
                    segments.push(Vec::new());
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        segments.last_mut().unwrap().push(cur);
    }

    for seg in segments {
        let Some(first) = seg.first() else {
            continue;
        };
        let cmd_base = first.rsplit(['/', '\\']).next().unwrap_or("");
        if !TEXT_READERS.contains(&cmd_base) {
            continue;
        }
        if seg.iter().skip(1).any(|tok| {
            let trimmed = tok.trim_matches(|c| c == '\'' || c == '"');
            trimmed.to_ascii_lowercase().ends_with(".redb")
        }) {
            return Some(
                "\n[Hint: *.redb files are internal binary databases and cannot be read with shell text tools. Use `neomind` CLI commands (e.g. `neomind device list`, `neomind rule list`, `neomind dashboard list`, `neomind message list`) instead.]",
            );
        }
    }
    None
}

fn contains_workspace_root_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    let needle = b"/workspace";
    let mut start = 0;
    while let Some(rel) = s[start..].find("/workspace") {
        let idx = start + rel;
        let before_ok = idx == 0
            || matches!(
                bytes[idx - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b'\'' | b'"' | b'=' | b':' | b';'
            );
        let after_idx = idx + needle.len();
        let after_ok = after_idx == bytes.len()
            || matches!(
                bytes[after_idx],
                b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\'' | b'"' | b';' | b':' | b','
            );
        if before_ok && after_ok {
            return true;
        }
        start = idx + needle.len();
    }
    false
}

fn is_safe_relative_data_file(tok: &str) -> bool {
    let p = std::path::Path::new(tok);
    if p.is_absolute()
        || tok.starts_with('/')
        || tok.starts_with('\\')
        || tok.starts_with('$')
        || tok.starts_with('%')
        || tok.starts_with('-')
        || (tok.len() >= 2 && tok.as_bytes()[1] == b':')
    {
        return false;
    }
    let mut comps = Vec::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.starts_with('.') {
                    return false;
                }
                comps.push(s.to_string());
            }
            _ => return false,
        }
    }
    if comps.is_empty() || comps[0] == "memory" {
        return false;
    }
    if comps
        .last()
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".redb"))
    {
        return false;
    }
    true
}

/// Detect when a subprocess command failed with a missing file/directory error
/// due to guessing `/workspace` or running a relative script name written via
/// `file_write` into `data_dir` (`$NEOMIND_DATA_DIR`).
pub(super) fn subprocess_missing_path_hint(
    command: &str,
    stderr: &str,
    data_dir: &std::path::Path,
) -> Option<String> {
    let lower_err = stderr.to_lowercase();
    let is_missing_path = [
        "no such file or directory",
        "can't open file",
        "cannot open",
        "cannot access",
        "the system cannot find the file specified",
        "the system cannot find the path specified",
    ]
    .iter()
    .any(|needle| lower_err.contains(needle));
    if !is_missing_path {
        return None;
    }

    let env_ref = if cfg!(windows) {
        "%NEOMIND_DATA_DIR%"
    } else {
        "$NEOMIND_DATA_DIR"
    };

    if contains_workspace_root_token(command) || contains_workspace_root_token(stderr) {
        return Some(format!(
            "\n[Hint: `/workspace` does not exist here. Your NeoMind data/file_write root is `\"{}\"` (`{env_ref}`). Use paths returned by `file_write` or relative to `{env_ref}`.]",
            data_dir.display()
        ));
    }

    let Ok(canon_data) = std::fs::canonicalize(data_dir) else {
        return None;
    };

    // Scan arguments in `command`; skip bare token 0 (the binary name) unless it
    // looks like a script/path, and require `stderr` to cite the token/basename.
    for (idx, raw_tok) in command.split_whitespace().enumerate() {
        let tok = raw_tok.trim_matches(|c| matches!(c, '\'' | '"' | ';' | ','));
        if tok.is_empty() || (idx == 0 && !tok.contains('/') && !tok.contains('.')) {
            continue;
        }
        if !is_safe_relative_data_file(tok) {
            continue;
        }
        let base = std::path::Path::new(tok)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(tok);
        if !stderr.contains(tok) && !stderr.contains(base) {
            continue;
        }
        let candidate = canon_data.join(tok);
        if let Ok(canon_cand) = std::fs::canonicalize(&candidate)
            && canon_cand.starts_with(&canon_data)
            && canon_cand.is_file()
        {
            let sample = if cfg!(windows) {
                format!("\"%NEOMIND_DATA_DIR%\\{tok}\"")
            } else {
                format!("\"$NEOMIND_DATA_DIR/{tok}\"")
            };
            return Some(format!(
                "\n[Hint: `{tok}` exists under `{env_ref}` (`\"{}\"`). Run with {sample} or the exact absolute `path` returned by `file_write`.]",
                data_dir.display()
            ));
        }
    }

    None
}

fn extract_shell_target_token(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    if let Some(rest) = trimmed.strip_prefix('"') {
        rest.find('"').map(|end| &rest[..end])
    } else if let Some(rest) = trimmed.strip_prefix('\'') {
        rest.find('\'').map(|end| &rest[..end])
    } else {
        trimmed.split_whitespace().next()
    }
}

fn target_extension_lower(command: &str, stderr: &str) -> Option<String> {
    let lower_stderr = stderr.to_ascii_lowercase();
    let stderr_target = lower_stderr
        .find("permission denied:")
        .map(|idx| {
            let after = &stderr[idx + "permission denied:".len()..];
            after
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
        })
        .filter(|s| !s.is_empty());

    for candidate in [stderr_target, extract_shell_target_token(command)]
        .into_iter()
        .flatten()
    {
        if let Some(ext) = std::path::Path::new(candidate)
            .extension()
            .and_then(|e| e.to_str())
        {
            return Some(ext.to_ascii_lowercase());
        }
    }
    None
}

/// Detect POSIX exit 126 (`permission denied`) when a model tries to execute a
/// non-executable script directly without an interpreter (e.g. `"calc tool.py"`).
pub(super) fn subprocess_non_executable_hint(
    command: &str,
    exit_code: Option<i32>,
    stderr: &str,
) -> Option<&'static str> {
    if exit_code != Some(126) || !stderr.to_ascii_lowercase().contains("permission denied") {
        return None;
    }
    match target_extension_lower(command, stderr).as_deref() {
        Some("py") => Some(
            "\n[Hint: exit 126 means the script file lacks execute (+x) permission — not that the path is inaccessible. Run it with `python3 \"<path>\"` (or `chmod +x` first).]",
        ),
        Some("sh" | "bash" | "zsh") => Some(
            "\n[Hint: exit 126 means the script file lacks execute (+x) permission — not that the path is inaccessible. Run it with `sh \"<path>\"` or `bash \"<path>\"` (or `chmod +x` first).]",
        ),
        Some("js" | "mjs") => Some(
            "\n[Hint: exit 126 means the script file lacks execute (+x) permission — not that the path is inaccessible. Run it with `node \"<path>\"` (or `chmod +x` first).]",
        ),
        _ => Some(
            "\n[Hint: exit 126 means the file lacks execute (+x) permission — not that the path is inaccessible. Run it via its interpreter (e.g. `python3`, `sh`) or `chmod +x` first.]",
        ),
    }
}

/// Truncate stdout + stderr to fit within `max_total` bytes (preserving head + tail)
/// and, when truncated, best-effort spill the complete un-truncated output to a
/// temp log file so `file_read` / `grep` can inspect omitted middle lines.
pub(crate) fn spill_truncated_output(
    stdout: &str,
    stderr: &str,
    max_total: usize,
) -> (String, String, Option<std::path::PathBuf>) {
    if stdout.len() + stderr.len() <= max_total {
        return (stdout.to_string(), stderr.to_string(), None);
    }

    let spill_path = write_spill_output_file(stdout, stderr);
    let (mut trunc_out, mut trunc_err) = truncate_output(stdout, stderr, max_total);

    if let Some(ref path) = spill_path {
        let note = format!(
            "\n[full output ({} stdout bytes / {} lines, {} stderr bytes) saved to \"{}\" — inspect middle lines with file_read or grep]",
            stdout.len(),
            stdout.lines().count(),
            stderr.len(),
            path.display()
        );
        if stdout.len() >= stderr.len() {
            trunc_out.push_str(&note);
        } else {
            trunc_err.push_str(&note);
        }
    }

    (trunc_out, trunc_err, spill_path)
}

fn write_spill_output_file(stdout: &str, stderr: &str) -> Option<std::path::PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SPILL_SEQ: AtomicU64 = AtomicU64::new(0);

    let dir = std::env::temp_dir().join("neomind-shell-outputs");
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = SPILL_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("out-{now_ms}-{}-{seq}.log", std::process::id()));

    let mut content = String::with_capacity(stdout.len() + stderr.len() + 32);
    content.push_str(stdout);
    if !stderr.is_empty() {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str("--- stderr ---\n");
        content.push_str(stderr);
    }

    if std::fs::write(&path, content).is_err() {
        return None;
    }

    prune_spill_output_dir(&dir);
    Some(path)
}

fn prune_spill_output_dir(dir: &std::path::Path) {
    const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(2 * 3600);
    const MAX_FILES: usize = 64;

    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("log") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if mtime.elapsed().is_ok_and(|age| age > MAX_AGE) {
            let _ = std::fs::remove_file(&p);
        } else {
            files.push((mtime, p));
        }
    }
    if files.len() > MAX_FILES {
        files.sort_by_key(|(mtime, _)| *mtime);
        let remove_count = files.len() - MAX_FILES;
        for (_, p) in files.into_iter().take(remove_count) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Truncate stdout + stderr to fit within max_total bytes, preserving head + tail
/// when budget allows so trailing anomalies/exit diagnostics are not lost.
pub(crate) fn truncate_output(stdout: &str, stderr: &str, max_total: usize) -> (String, String) {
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

pub(super) fn truncate_stream_head_tail(s: &str, budget: usize) -> String {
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
pub(super) fn find_safe_truncation_point(s: &str, max_bytes: usize) -> usize {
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
pub(super) fn find_safe_tail_start(s: &str, min_bytes: usize) -> usize {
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
pub(super) fn misplaced_primary_json_flag_tip(
    domain: &str,
    action: &str,
    argv: &[String],
) -> Option<String> {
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
pub(super) fn stdout_has_server_guidance(stdout: &str) -> bool {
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
pub(super) fn stderr_has_server_guidance(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        line.trim_start()
            .strip_prefix("Hint:")
            .is_some_and(|rest| !rest.trim().is_empty())
    })
}

/// True for targeted parse-error hints that add value alongside clap's
/// in-process `usage_hint` (as opposed to broad domain action summaries).
pub(super) fn is_targeted_parse_hint(hint: &str) -> bool {
    hint.starts_with("ID is a positional argument")
        || hint.starts_with("Device-defined command parameters")
        || hint.starts_with("Shell quote syntax error")
        || hint.contains("does not take CLI `--params`")
        || hint.starts_with("Subcommand is `neomind system info`")
        || hint.starts_with("Notification channel commands live under")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn build_command_detaches_controlling_tty_and_isolates_process_group() {
        let tool = ShellTool::new(ShellConfig::default());
        let out = tool
            .execute_command(
                "head -n 1 /dev/tty 2>&1; echo done",
                None,
                Duration::from_secs(3),
            )
            .await
            .expect("shell execution should succeed");
        assert!(
            !out.timed_out,
            "reading /dev/tty must not hang via SIGTTIN when controlling TTY is detached: stdout={:?} stderr={:?}",
            out.stdout, out.stderr
        );
        assert!(
            out.stdout.contains("done"),
            "command should continue past detached /dev/tty failure: stdout={:?}",
            out.stdout
        );

        let cmd = ShellTool::build_command("sleep 10");
        let mut child = tokio::process::Command::from(cmd)
            .spawn()
            .expect("spawn sleep");
        let pid = child.id().expect("child pid") as libc::pid_t;
        let pgid = unsafe { libc::getpgid(pid) };
        let sid = unsafe { libc::getsid(pid) };
        assert_eq!(pgid, pid, "child must lead its own process group");
        assert_eq!(sid, pid, "child must lead its own detached session");
        assert!(kill_process_by_pid(Some(pid as u32)));
        let _ = child.wait().await;
    }
}
