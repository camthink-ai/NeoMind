"""TestServer: spawn `neomind serve` per case with full isolation.

Python port of crates/eval-runner/src/test_server.rs, plus the seed/HTTP-chat
helpers that lived in seed.rs.

Architecture (pivoted 2026-06-29 per user feedback):
- Agent under test runs INSIDE the `neomind serve` subprocess via the
  production chat pipeline (POST /api/sessions/:id/chat). This exercises the
  real system prompts, real tool registry, real multi-round tool-calling
  continuation, real list-only-dead-end detection — everything the chat UI
  exercises. (The previous in-process SessionManager bypassed all of it and
  caused multi-tool calls to silently fail in eval despite working fine in
  the chat UI.)
- LLM backend is configured via the standard API (POST /api/llm-backends +
  /activate) so the eval exercises whatever backend AGENT_LLM_* points at.
- Auth: we run `neomind api-key create` BEFORE spawning the server to
  pre-seed `<tmpdir>/data/api_keys.redb` with a known plaintext key. Then
  the server's `AuthState::new()` (CWD-relative path → resolves to same
  file) loads that key. This avoids needing to read redb from Python.
"""
from __future__ import annotations

import asyncio
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Optional

import requests


def _find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _resolve_neomind_bin() -> str:
    """Locate the neomind binary (always returned as an absolute path when on disk).

    Priority:
    1. $NEOMIND_TEST_BIN override (resolved to abspath so `cwd=tmpdir` never
       breaks relative paths like `target/debug/neomind`)
    2. <cwd>/target/release/neomind (workspace's freshly-built binary —
       preferred over PATH because installed `neomind` is often stale; e.g.
       v0.8.11 on PATH while repo is at v0.9.0 caused silent API drift)
    3. <cwd>/target/debug/neomind
    4. `neomind` on PATH (last resort)
    """
    env = os.environ.get("NEOMIND_TEST_BIN")
    if env:
        return os.path.abspath(env) if (os.sep in env or os.path.exists(env)) else env
    cwd = os.getcwd()
    for rel in (os.path.join("target", "release", "neomind"),
                os.path.join("target", "debug", "neomind")):
        candidate = os.path.join(cwd, rel)
        if os.path.exists(candidate):
            _warn_if_stale(candidate)
            return os.path.abspath(candidate)
    return "neomind"  # fall back to PATH


def _warn_if_stale(bin_path: str) -> None:
    """Warn loudly if the release binary predates any source file.

    Eval results from a stale binary are meaningless — recent fixes don't
    take effect and cases fail for reasons already patched. We compare the
    binary mtime against the newest .rs file under crates/ and print a
    hard-to-miss warning when the binary is older. Set NEOMIND_SKIP_STALE_CHECK=1
    to suppress (e.g. for prod binaries built elsewhere).
    """
    if os.environ.get("NEOMIND_SKIP_STALE_CHECK"):
        return
    try:
        bin_mtime = os.path.getmtime(bin_path)
    except OSError:
        return
    newest_src = 0.0
    newest_path = ""
    for root, _dirs, files in os.walk("crates"):
        for f in files:
            if f.endswith(".rs"):
                p = os.path.join(root, f)
                try:
                    m = os.path.getmtime(p)
                except OSError:
                    continue
                if m > newest_src:
                    newest_src = m
                    newest_path = p
    if newest_src > bin_mtime:
        from datetime import datetime
        bin_t = datetime.fromtimestamp(bin_mtime).strftime("%H:%M:%S")
        src_t = datetime.fromtimestamp(newest_src).strftime("%H:%M:%S")
        print(
            "⚠️  STALE BINARY WARNING: target/release/neomind was built at "
            f"{bin_t} but {newest_path} was modified at {src_t}.\n"
            "    Recent source changes are NOT in the binary the eval will "
            "run against.\n"
            "    Rebuild with `cargo build --release -p neomind-cli` before "
            "trusting eval results,\n"
            "    or set NEOMIND_SKIP_STALE_CHECK=1 to silence this warning.",
            file=__import__("sys").stderr,
            flush=True,
        )


def _precreate_api_key(data_dir: Path) -> str:
    """Run `neomind api-key create` to seed a known plaintext key.

    Returns the plaintext key. The same redb file will be loaded by the
    subprocess because its CWD = tmpdir makes the hardcoded `data/api_keys.redb`
    resolve to the same path.
    """
    data_dir.mkdir(parents=True, exist_ok=True)
    data_dir_str = str(data_dir)
    bin_path = _resolve_neomind_bin()
    result = subprocess.run(
        [bin_path, "api-key", "create", "--name", "eval", "--data-dir", data_dir_str],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if result.returncode != 0:
        raise RuntimeError(
            f"api-key create failed (rc={result.returncode}):\n"
            f"stdout: {result.stdout}\nstderr: {result.stderr}"
        )
    # Output format (main.rs:1503-1509):
    #   API Key created successfully!
    #   Name: eval
    #   ID:   <uuid>
    #   Key:  <plaintext>
    for line in result.stdout.splitlines():
        stripped = line.strip()
        if stripped.startswith("Key:"):
            return stripped[4:].strip()
    raise RuntimeError(
        f"could not parse Key from api-key create output:\n{result.stdout}"
    )


class TestServer:
    """A per-case `neomind serve` subprocess with a temp data dir.

    Use as a context manager (`async with` not needed — sync) or call
    spawn()/shutdown() directly.
    """

    def __init__(self):
        self.tmpdir: Optional[tempfile.TemporaryDirectory] = None
        self.process: Optional[subprocess.Popen] = None
        self.api_base: str = ""
        self.api_key: str = ""
        self._out_thread = None
        self._err_thread = None
        self.port: int = 0
        self.mqtt_port: Optional[int] = None
        self._llm_configured: bool = False
        import threading
        self._log_lines: list[str] = []
        self._log_lock = threading.Lock()

    def spawn(
        self,
        startup_timeout: float = 30.0,
        case_id: Optional[str] = None,
        mqtt_port: Optional[int | str] = None,
        dir_prefix: str = "neomind-eval-",
    ) -> "TestServer":
        self.tmpdir = tempfile.TemporaryDirectory(prefix=dir_prefix)
        tmpdir_path = Path(self.tmpdir.name)
        data_dir = tmpdir_path / "data"

        # 1. Pre-seed a known API key (also creates the data dir + redb file).
        self.api_key = _precreate_api_key(data_dir)

        # 2. Pre-bind a port (avoids parsing the startup banner — the banner
        #    uses `bind.to_string()` which prints `127.0.0.1:0` when
        #    `--port 0` is used, not the actual OS-assigned port).
        self.port = _find_free_port()
        self.api_base = f"http://127.0.0.1:{self.port}/api"

        # 3. Spawn `neomind serve` with CWD=tmpdir so `AuthState::new()`'s
        #    hardcoded `data/api_keys.redb` lands inside tmpdir/data — same
        #    file we just seeded. Pass NEOMIND_API_BASE so in-process shell
        #    dispatch (CLAUDE.md "CLI In-Process Dispatch") inside the agent
        #    talks back to this same server.
        bin_path = _resolve_neomind_bin()
        env = os.environ.copy()
        env["NEOMIND_DATA_DIR"] = str(tmpdir_path)
        env["NEOMIND_API_BASE"] = self.api_base
        env["NEOMIND_API_KEY"] = self.api_key
        # v1.4.0 SSRF hardening blocks 127.0.0.1 webhooks and private market
        # URLs by default; allow loopback inside isolated eval test servers
        # unless the caller explicitly pinned a stricter policy.
        env.setdefault("NEOMIND_ALLOW_PRIVATE_WEBHOOKS", "true")
        env.setdefault("NEOMIND_ALLOW_PRIVATE_MARKET", "true")

        # Parallel-shard & pre-warm support: the embedded MQTT broker defaults
        # to :1883 and its bind FAILS when another worker/prewarmed server
        # already holds it. Accept an explicit `mqtt_port`, `"auto"` (bind a
        # free port), or NEOMIND_EVAL_MQTT_PORT (`<port>` or `"auto"`).
        resolved_mqtt = mqtt_port if mqtt_port is not None else os.environ.get("NEOMIND_EVAL_MQTT_PORT")
        if resolved_mqtt:
            mport = _find_free_port() if str(resolved_mqtt).lower() == "auto" else int(resolved_mqtt)
            self.mqtt_port = mport
            (tmpdir_path / "config.toml").write_text(
                f"[mqtt]\nport = {mport}\n"
            )

        # Per-case SFT trace isolation: when NEOMIND_TRACE_ROOT is set, route
        # each case's LLM traces into its own subdir so a batch run's traces
        # stay grouped by case. The SFT renderer then joins one case's trace
        # dir with its CaseRecord. Opt-in — unset => unchanged behavior.
        trace_root = os.environ.get("NEOMIND_TRACE_ROOT")
        if trace_root and case_id:
            case_trace_dir = Path(trace_root) / case_id
            case_trace_dir.mkdir(parents=True, exist_ok=True)
            # MUST be absolute: the subprocess runs with CWD=tmpdir, so a
            # relative path would route the trace into the tmpdir (deleted
            # after the case) — silently losing every trace.
            env["NEOMIND_TRACE_DIR"] = str(case_trace_dir.resolve())

        self.process = subprocess.Popen(
            [bin_path, "serve", "--host", "127.0.0.1", "--port", str(self.port)],
            cwd=str(tmpdir_path),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            # Kill the whole process group on shutdown — neomind spawns
            # child threads / extension subprocesses we don't want leaking.
            start_new_session=True,
        )

        # 4. Drain stdout/stderr on background threads so pipe buffers don't
        #    fill and block the child. Echo to our stderr for debugging.
        import threading

        def _drain(stream, prefix):
            for raw in iter(stream.readline, b""):
                if not raw:
                    break
                try:
                    line = raw.decode("utf-8", errors="replace")
                except Exception:
                    line = repr(raw)
                with self._log_lock:
                    self._log_lines.append(line.rstrip())
                sys_stderr_write(f"{prefix} {line.rstrip()}\n")

        threading.Thread(
            target=_drain, args=(self.process.stdout, "[server:out]"), daemon=True
        ).start()
        threading.Thread(
            target=_drain, args=(self.process.stderr, "[server:err]"), daemon=True
        ).start()

        # 5. Poll /health until ready.
        deadline = time.monotonic() + startup_timeout
        last_err = None
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError(
                    f"neomind serve exited early (rc={self.process.returncode})"
                )
            try:
                r = requests.get(f"{self.api_base}/health", timeout=2)
                if r.status_code < 500:
                    return self
            except requests.RequestException as e:
                last_err = e
            time.sleep(0.2)
        raise RuntimeError(
            f"server never became healthy at {self.api_base} within "
            f"{startup_timeout}s (last error: {last_err})"
        )

    def wait_for_log(self, needle: str, timeout: float = 30.0) -> str | None:
        """Block until the server's stdout/stderr contains `needle`.

        The embedded MQTT broker and its adapters start asynchronously and can
        lag ``/health`` going green — publishing telemetry before the adapter
        has subscribed silently drops the message. This is the deterministic
        readiness gate for system tests (vs a fixed sleep).
        """
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self._log_lock:
                for line in self._log_lines:
                    if needle in line:
                        return line
            time.sleep(0.2)
        return None

    # --- Observability -----------------------------------------------------

    def log_lines(self) -> list[str]:
        """Snapshot of the server's captured stdout/stderr lines.

        The agent emits its turn-guard ledger as structured lines
        (`turn guard decision guard=… outcome=…`); the eval reads them from
        here instead of re-deriving guard behaviour from the HTTP response.
        """
        with self._log_lock:
            return list(self._log_lines)

    def shutdown(self):
        if self.process is None:
            return
        try:
            self.process.terminate()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                try:
                    self.process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass  # leaked; tmpdir cleanup still happens
        finally:
            if self.tmpdir is not None:
                self.tmpdir.cleanup()
                self.tmpdir = None

    # --- HTTP helpers ------------------------------------------------------

    def _headers(self):
        return {"Authorization": f"Bearer {self.api_key}"}

    def post(self, path: str, body) -> requests.Response:
        url = f"{self.api_base}{path}" if path.startswith("/") else f"{self.api_base}/{path}"
        return requests.post(url, json=body, headers=self._headers(), timeout=60)

    def put(self, path: str, body) -> requests.Response:
        url = f"{self.api_base}{path}" if path.startswith("/") else f"{self.api_base}/{path}"
        return requests.put(url, json=body, headers=self._headers(), timeout=60)

    def patch(self, path: str, body) -> requests.Response:
        url = f"{self.api_base}{path}" if path.startswith("/") else f"{self.api_base}/{path}"
        return requests.patch(url, json=body, headers=self._headers(), timeout=60)

    def delete(self, path: str) -> requests.Response:
        url = f"{self.api_base}{path}" if path.startswith("/") else f"{self.api_base}/{path}"
        return requests.delete(url, headers=self._headers(), timeout=60)

    def get(self, path: str, timeout: float = 30.0) -> requests.Response:
        url = f"{self.api_base}{path}" if path.startswith("/") else f"{self.api_base}/{path}"
        return requests.get(url, headers=self._headers(), timeout=timeout)

    def configure_llm_backend(self):
        """Configure the agent-under-test's LLM backend via API.

        Reads AGENT_LLM_* env vars (same contract as the previous Rust runner).
        """
        api_key = os.environ.get("AGENT_LLM_API_KEY")
        endpoint = os.environ.get("AGENT_LLM_ENDPOINT")
        model = os.environ.get("AGENT_LLM_MODEL")
        if not (api_key and endpoint and model):
            raise RuntimeError(
                "AGENT_LLM_API_KEY / AGENT_LLM_ENDPOINT / AGENT_LLM_MODEL required"
            )
        backend_type = os.environ.get("AGENT_LLM_BACKEND_TYPE", "openai")
        thinking = os.environ.get("AGENT_LLM_THINKING", "false").lower() in ("1", "true")

        body = {
            "name": "eval-agent",
            "backend_type": backend_type,
            "endpoint": endpoint,
            "model": model,
            "api_key": api_key,
            "temperature": float(os.environ.get("AGENT_LLM_TEMPERATURE", "0.6")),
            "top_p": float(os.environ.get("AGENT_LLM_TOP_P", "0.85")),
            "thinking_enabled": thinking,
        }
        # Optional per-model official top_k (llama.cpp catalog cards specify
        # it; omitting falls back to the API default 20).
        if os.environ.get("AGENT_LLM_TOP_K"):
            body["top_k"] = int(os.environ["AGENT_LLM_TOP_K"])
        r = self.post("/llm-backends", body)
        if not r.ok:
            raise RuntimeError(f"create llm backend -> {r.status_code}: {r.text}")
        data = r.json().get("data", r.json())
        bid = data.get("id")
        if not bid:
            raise RuntimeError(f"missing backend id in response: {r.text}")

        r2 = self.post(f"/llm-backends/{bid}/activate", {})
        if not r2.ok:
            raise RuntimeError(
                f"activate backend -> {r2.status_code}: {r2.text}"
            )

        vlm_endpoint = os.environ.get("AGENT_VLM_ENDPOINT", "").strip()
        vlm_model = os.environ.get("AGENT_VLM_MODEL", "").strip()
        if vlm_endpoint and vlm_model:
            vlm_body = {
                "name": "eval-vlm-companion",
                "backend_type": os.environ.get("AGENT_VLM_BACKEND_TYPE", "llamacpp"),
                "endpoint": vlm_endpoint,
                "model": vlm_model,
                "api_key": os.environ.get("AGENT_VLM_API_KEY", "none"),
                "temperature": float(os.environ.get("AGENT_VLM_TEMPERATURE", "0.1")),
                "top_p": float(os.environ.get("AGENT_VLM_TOP_P", "0.95")),
                "thinking_enabled": False,
                "capabilities": {
                    "supports_streaming": True,
                    "supports_multimodal": True,
                    "multimodal_user_override": True,
                    "supports_thinking": False,
                    "supports_tools": False,
                    "max_context": int(os.environ.get("AGENT_VLM_MAX_CONTEXT", "8192")),
                },
            }
            if os.environ.get("AGENT_VLM_TOP_K"):
                vlm_body["top_k"] = int(os.environ["AGENT_VLM_TOP_K"])
            rv = self.post("/llm-backends", vlm_body)
            if not rv.ok:
                raise RuntimeError(f"create vlm companion -> {rv.status_code}: {rv.text}")

        decision_endpoint = os.environ.get("AGENT_DECISION_ENDPOINT", "").strip()
        if decision_endpoint:
            decision_model = os.environ.get("AGENT_DECISION_MODEL", "d1-2b").strip() or "d1-2b"
            model_lower = decision_model.lower()
            is_d1 = any(tok in model_lower for tok in ("d1-2b", "d1_2b", "lfm3-d1", "lfm3_d1"))
            primitives = (
                ["noul", "choice", "score", "number", "box", "boxes"]
                if is_d1
                else ["noul", "choice", "score"]
            )
            dec_body = {
                "name": "eval-decision-companion",
                "backend_type": os.environ.get("AGENT_DECISION_BACKEND_TYPE", "llamacpp"),
                "endpoint": decision_endpoint,
                "model": decision_model,
                "api_key": os.environ.get("AGENT_DECISION_API_KEY", "none"),
                "thinking_enabled": False,
                "capabilities": {
                    "supports_streaming": False,
                    "supports_multimodal": False,
                    "supports_thinking": False,
                    "supports_tools": False,
                    "max_context": int(os.environ.get("AGENT_DECISION_MAX_CONTEXT", "4096")),
                    "decision": {
                        "decision_only": True,
                        "supports_vision": (
                            os.environ.get("AGENT_DECISION_VISION", "1").lower() in ("1", "true")
                            and is_d1
                        ),
                        "max_ctx": int(os.environ.get("AGENT_DECISION_MAX_CONTEXT", "4096")),
                        "primitives": primitives,
                    },
                },
            }
            rd = self.post("/llm-backends", dec_body)
            if not rd.ok:
                raise RuntimeError(
                    f"create decision companion -> {rd.status_code}: {rd.text}"
                )

        self._llm_configured = True

    def create_chat_session(self) -> str:
        r = self.post("/sessions", {})
        if not r.ok:
            raise RuntimeError(f"create session -> {r.status_code}: {r.text}")
        data = r.json().get("data", r.json())
        sid = data.get("sessionId") or data.get("id")
        if not sid:
            raise RuntimeError(f"missing sessionId in response: {r.text}")
        return sid

    def compact_session(self, session_id: str, max_attempts: int = 12, poll_interval: float = 5.0) -> dict:
        """Trigger server-side conversation compaction (`POST /sessions/{id}/compact`)."""
        compact_timeout = int(os.environ.get("EVAL_COMPACT_TIMEOUT", "300"))
        last_err = None
        for attempt in range(max(1, max_attempts)):
            r = requests.post(
                f"{self.api_base}/sessions/{session_id}/compact",
                json={},
                headers=self._headers(),
                timeout=compact_timeout,
            )
            if r.ok:
                body = r.json()
                return body.get("data", body)
            if (
                r.status_code == 409
                and ("SESSION_COMPACTING" in r.text or "already in progress" in r.text.lower())
                and attempt + 1 < max_attempts
            ):
                time.sleep(poll_interval)
                last_err = f"compact session -> {r.status_code}: {r.text}"
                continue
            raise RuntimeError(f"compact session -> {r.status_code}: {r.text}")
        raise RuntimeError(last_err or "compact session failed after retries")

    def get_history(self, session_id: str) -> list:
        """Fetch full session message history.

        Each message has: role, content, tool_calls (with name/id/arguments/
        result/round), tool_call_id, tool_call_name, thinking, round_contents,
        round_thinking, timestamp. This is the rich trace the ChatResponse
        doesn't expose — see crates/neomind-agent/src/agent/types.rs:321.
        """
        r = requests.get(
            f"{self.api_base}/sessions/{session_id}/history",
            headers=self._headers(),
            timeout=30,
        )
        if not r.ok:
            raise RuntimeError(f"history -> {r.status_code}: {r.text}")
        body = r.json()
        data = body.get("data", body)
        return data.get("messages", []) or []

    def chat(self, session_id: str, message: str, timeout: float | None = None,
             images: list[str] | None = None,
             references: list[dict] | None = None,
             cancel_after_secs: float | None = None) -> dict:
        # timeout: env-tunable (EVAL_CHAT_TIMEOUT, default 1400). Raised 900→1400
        # (2026-08-14) because the chat path's own turn bound is
        # max_stream_duration=1200s — a 900s outer bound killed turns the agent
        # would have completed (empty-error agent_failed). Slow local models
        # (60-90 tok/s) make 20+-round deploy cases legitimately long; set
        # EVAL_CHAT_TIMEOUT=2400 etc. when re-running the heavyweight cases.
        if timeout is None:
            timeout = float(os.environ.get("EVAL_CHAT_TIMEOUT", "1400"))
        """One chat turn via WebSocket (production chat UI path).

        Routes through `ws://.../api/chat?api_key=...` →
        `process_message_events_with_backend_and_skills` →
        `agent::streaming::stream_core::process_stream_events_with_safeguards`,
        which is the SAME multi-round ReAct loop the chat UI uses (up to 30
        LLM rounds with tool-result feedback). The HTTP POST path
        (`process_message` → `process_with_llm`) is single-round only and was
        silently capping agent capabilities — see mod.rs:2153
        "unified ReAct loop — no Phase 2".

        Returns {response, tools_used, processing_time_ms, new_messages,
        tool_calls_stream, thinking_stream} where the *_stream fields are
        accumulated live from WS events (ToolCallStart/ToolCallEnd/Thinking)
        and new_messages is the post-call history delta.

        WS event protocol (handlers/sessions.rs:75-263):
        - Thinking / Content / ToolCallStart / ToolCallEnd / intermediate_end
        - Intent / Plan / Progress / Warning / Heartbeat
        - end (terminal) / Error (terminal)

        RETRY: if an attempt produces ZERO Content/ToolCall events AND the
        failure is a WS gap timeout (no event for 240s), retry up to 2 times
        with exponential backoff (5s, then 15s). This is the signature of a
        transient LLM backend stall (DeepSeek/OpenAI rate-limit windows,
        network blips) — verified non-pathological: the same case passes in
        7-9s on a clean retry. Real bugs produce at least one Thinking/Content
        event before stalling. Up to 3 total attempts; each stalled attempt
        can take up to `timeout` (900s) so a genuinely-down endpoint still
        terminates within ~3×timeout + backoff.
        """
        backoffs = [5.0, 15.0]  # sleeps BEFORE retry attempt #2 and #3
        retry_count = 0
        history_before = self._snapshot_history_len(session_id)
        result = _ws_chat(
            host="127.0.0.1",
            port=self.port,
            api_key=self.api_key,
            session_id=session_id,
            message=message,
            timeout=timeout,
            history_before=history_before,
            history_fetch=lambda sid: self.get_history(sid),
            images=images,
            references=references,
            cancel_after_secs=cancel_after_secs,
        )
        while _is_transient_stall(result) and retry_count < len(backoffs):
            retry_count += 1
            sys_stderr_write(
                f"[chat] transient stall detected (0 events + gap timeout); "
                f"retry #{retry_count}/{len(backoffs)} after {backoffs[retry_count-1]:.0f}s backoff\n"
            )
            time.sleep(backoffs[retry_count - 1])
            # Re-snapshot history in case the stalled attempt left a partial
            # assistant message — the retry starts fresh from current state.
            history_before = self._snapshot_history_len(session_id)
            result = _ws_chat(
                host="127.0.0.1",
                port=self.port,
                api_key=self.api_key,
                session_id=session_id,
                message=message,
                timeout=timeout,
                history_before=history_before,
                history_fetch=lambda sid: self.get_history(sid),
                references=references,
            )
        if retry_count:
            result["retried_after_transient_stall"] = True
            result["transient_stall_retry_count"] = retry_count
        return result

    def _snapshot_history_len(self, session_id: str) -> int:
        try:
            return len(self.get_history(session_id))
        except Exception:
            return 0


def sys_stderr_write(s: str):
    import sys
    print(s, file=sys.stderr, flush=True)


def _is_transient_stall(result: dict) -> bool:
    """Detect a transient LLM stall worth retrying.

    Criteria (all must hold):
    - 0 streamed Content chunks AND 0 ToolCall events
    - error message indicates a WS recv gap timeout (not an Error event
      from the server, not a connection close)
    - response text is empty

    A genuine production failure typically emits at least Thinking/Content
    before stalling; a transient rate-limit window or network blip produces
    zero events because the LLM HTTP call itself never returns.
    """
    if result.get("cancelled"):
        return False
    if not result.get("error"):
        return False
    err = result["error"]
    # Transient LLM-call failures worth retrying:
    #   1. WS recv gap timeout (no event for 240s) — the classic transient
    #      stall (rate-limit window / network blip before the LLM call returns).
    #   2. "Network error: error sending request" — the LLM HTTP request itself
    #      failed to send (connection refused/reset to the backend). Both
    #      produce ZERO streamed events with the LLM never really running, so
    #      both deserve a retry. Without this, a burst of backend connection
    #      failures silently records empty turns (suspected_fallback) and
    #      inflates the failure count for whatever model is under test.
    if ("WS recv gap timeout" not in err) and ("Network error: error sending request" not in err):
        return False
    if result.get("response"):
        return False
    if result.get("tool_calls_stream"):
        return False
    return True


# ---------------------------------------------------------------------------
# WebSocket chat helper
# ---------------------------------------------------------------------------

def _ws_chat(
    host: str,
    port: int,
    api_key: str,
    session_id: str,
    message: str,
    timeout: float,
    history_before: int,
    history_fetch,
    images: list[str] | None = None,
    references: list[dict] | None = None,
    cancel_after_secs: float | None = None,
) -> dict:
    """Synchronous wrapper around the async WS chat. Runs an event loop just
    for the duration of one chat call."""
    return asyncio.run(
        _ws_chat_async(
            host=host,
            port=port,
            api_key=api_key,
            session_id=session_id,
            message=message,
            timeout=timeout,
            history_before=history_before,
            history_fetch=history_fetch,
            images=images,
            references=references,
            cancel_after_secs=cancel_after_secs,
        )
    )


class _ToolCallTracker:
    """Pair WS ToolCallStart/ToolCallEnd events without clobbering parallel calls."""

    def __init__(self) -> None:
        self.by_call_id: dict[str, dict] = {}
        self.by_round_tool: dict[tuple, list[dict]] = {}

    def on_start(self, evt: dict) -> None:
        rnd = evt.get("round")
        tool = evt.get("tool") or "?"
        call_id = evt.get("callId") or evt.get("call_id")
        info = {
            "name": tool,
            "arguments": evt.get("arguments"),
            "round": rnd,
            "tool_call_id": call_id,
        }
        if call_id:
            self.by_call_id[call_id] = info
        self.by_round_tool.setdefault((rnd, tool), []).append(info)

    def on_end(self, evt: dict) -> dict:
        rnd = evt.get("round")
        tool = evt.get("tool") or "?"
        call_id = evt.get("callId") or evt.get("call_id")
        start_info = self.by_call_id.pop(call_id, None) if call_id else None
        q = self.by_round_tool.get((rnd, tool))
        if start_info is not None:
            if q:
                for i, entry in enumerate(q):
                    if entry.get("tool_call_id") == call_id:
                        q.pop(i)
                        break
        elif q:
            start_info = q.pop(0)
            popped_id = start_info.get("tool_call_id")
            if popped_id:
                self.by_call_id.pop(popped_id, None)
        if start_info is None:
            start_info = {
                "name": tool,
                "arguments": None,
                "round": rnd,
                "tool_call_id": call_id,
            }
        return {
            "name": evt.get("tool") or start_info.get("name") or "?",
            "arguments": start_info.get("arguments"),
            "result": evt.get("result"),
            "round": rnd,
            "success": evt.get("success"),
            "tool_call_id": call_id or start_info.get("tool_call_id"),
        }


async def _ws_chat_async(
    host: str,
    port: int,
    api_key: str,
    session_id: str,
    message: str,
    timeout: float,
    history_before: int,
    history_fetch,
    images: list[str] | None = None,
    references: list[dict] | None = None,
    cancel_after_secs: float | None = None,
) -> dict:
    """Connect to /api/chat, send the message, drain events until terminal."""
    import websockets

    url = f"ws://{host}:{port}/api/chat?api_key={api_key}"
    t0 = time.monotonic()

    # Accumulators
    content_chunks: list[str] = []
    thinking_chunks: list[str] = []
    # tool_calls_stream: list of {name, arguments, result, round, success, tool_call_id}
    tool_calls_stream: list[dict] = []
    tool_tracker = _ToolCallTracker()
    context_usage: list[dict] = []  # ContextUsage tokenUsage events (last = final ask)
    error_msg: str | None = None
    got_end = False  # terminal "end" event received (successful completion)
    server_msg_buffer: list[str] = []  # all raw event JSON, for forensic use
    cancel_deadline: float | None = None
    cancel_sent = False
    cancel_ack = False
    cancel_auto_wake_suppressed = None

    try:
        async with websockets.connect(
            url,
            open_timeout=30,
            close_timeout=5,
            max_size=None,  # allow large tool results
        ) as ws:
            # Drain welcome + optional history_complete before sending our msg.
            # Welcome = {"type":"system","content":"Connected..."}.
            # If sessionId was passed as query param, history events arrive too;
            # we don't pass sessionId in the URL so we just expect the welcome.
            welcome_deadline = time.monotonic() + 10.0
            while time.monotonic() < welcome_deadline:
                try:
                    raw = await asyncio.wait_for(ws.recv(), timeout=2.0)
                except asyncio.TimeoutError:
                    # No welcome within 2s — proceed to send anyway.
                    break
                try:
                    evt = json.loads(raw)
                except Exception:
                    continue
                if evt.get("type") == "system":
                    break  # welcome received

            # Send the chat message.
            payload_obj = {"message": message, "sessionId": session_id}
            # Multimodal: optional images (data URLs) — ChatImage{data, mimeType?}.
            if images:
                payload_obj["images"] = [{"data": u} for u in images]
            # Structured @-references: ChatRequest.references [{type,id,label}]
            # (resolved server-side into a bounded preamble; iteration-3 path).
            if references:
                payload_obj["references"] = references
            payload = json.dumps(payload_obj)
            await ws.send(payload)
            if cancel_after_secs is not None:
                cancel_deadline = time.monotonic() + max(0.05, cancel_after_secs)

            # Drain events until terminal.
            deadline = time.monotonic() + timeout
            inner_gap = 600.0
            max_repeat_failed = int(os.environ.get("EVAL_MAX_REPEAT_FAILED_CALLS", "0") or "0")
            max_thinking_chars = int(os.environ.get("EVAL_MAX_THINKING_CHARS", "0") or "0")
            last_failed_sig: tuple[str, str] | None = None
            repeat_failed_count = 0
            thinking_char_count = 0
            while time.monotonic() < deadline:
                remaining = max(0.0, deadline - time.monotonic())
                recv_timeout = min(inner_gap, remaining)
                if cancel_deadline is not None and not cancel_sent:
                    recv_timeout = min(recv_timeout, max(0.05, cancel_deadline - time.monotonic()))
                try:
                    raw = await asyncio.wait_for(ws.recv(), timeout=recv_timeout)
                except asyncio.TimeoutError:
                    if cancel_deadline is not None and not cancel_sent and time.monotonic() >= cancel_deadline:
                        await ws.send(json.dumps({"message": "__CANCEL__", "sessionId": session_id}))
                        cancel_sent = True
                        deadline = min(deadline, time.monotonic() + 8.0)
                        continue
                    if cancel_sent:
                        break
                    if time.monotonic() >= deadline:
                        error_msg = f"chat deadline exceeded ({timeout:.0f}s)"
                    else:
                        error_msg = f"WS recv gap timeout (no event for {inner_gap:.0f}s; total elapsed {time.monotonic() - t0:.0f}s)"
                    break
                except websockets.ConnectionClosed as e:
                    error_msg = f"WS connection closed: {e}"
                    break

                server_msg_buffer.append(raw if isinstance(raw, str) else raw.decode("utf-8", errors="replace"))
                try:
                    evt = json.loads(server_msg_buffer[-1])
                except Exception:
                    continue

                evt_sid = evt.get("sessionId")
                if evt_sid and evt_sid != session_id:
                    continue

                etype = evt.get("type")
                if etype == "Content":
                    content_chunks.append(evt.get("content", ""))
                elif etype == "Thinking":
                    chunk = evt.get("content", "")
                    thinking_chunks.append(chunk)
                    thinking_char_count += len(chunk)
                    if max_thinking_chars > 0 and thinking_char_count >= max_thinking_chars:
                        error_msg = (
                            f"early abort: thinking stream exceeded {max_thinking_chars} chars"
                        )
                        try:
                            await ws.send(json.dumps({"message": "__CANCEL__", "sessionId": session_id}))
                        except Exception:
                            pass
                        break
                elif etype == "ToolCallStart":
                    tool_tracker.on_start(evt)
                elif etype == "ToolCallEnd":
                    tc_rec = tool_tracker.on_end(evt)
                    tool_calls_stream.append(tc_rec)
                    if max_repeat_failed > 0:
                        res = tc_rec["result"]
                        failed_call = (tc_rec["success"] is False) or (
                            isinstance(res, dict) and res.get("exit_code") not in (None, 0)
                        )
                        if failed_call:
                            sig = (
                                str(tc_rec["name"]),
                                json.dumps(tc_rec["arguments"], sort_keys=True, ensure_ascii=False)
                                if not isinstance(tc_rec["arguments"], str)
                                else tc_rec["arguments"],
                            )
                            if sig == last_failed_sig:
                                repeat_failed_count += 1
                            else:
                                last_failed_sig = sig
                                repeat_failed_count = 1
                            if repeat_failed_count >= max_repeat_failed:
                                error_msg = (
                                    f"early abort: repeated identical failed tool call "
                                    f"({repeat_failed_count}x): {sig[0]}"
                                )
                                try:
                                    await ws.send(json.dumps({"message": "__CANCEL__", "sessionId": session_id}))
                                except Exception:
                                    pass
                                break
                        else:
                            last_failed_sig = None
                            repeat_failed_count = 0
                elif etype == "Error":
                    error_msg = evt.get("message", "unknown error")
                    break
                elif etype == "end":
                    got_end = True
                    break
                elif etype == "cancelled":
                    if cancel_sent:
                        cancel_ack = True
                        cancel_auto_wake_suppressed = evt.get("autoWakeSuppressed")
                        break
                elif etype == "ContextUsage":
                    # Per-request measured context meter (context-fix round).
                    # Keep the LAST measurement per turn — the ring shows the
                    # last measured model request, same semantics here.
                    context_usage.append(evt.get("tokenUsage") or {})
                elif etype in ("intermediate_end", "Intent", "Plan", "Progress",
                               "Warning", "Heartbeat", "system", "session_created",
                               "session_switched", "history", "history_complete"):
                    # Informational / control — ignore for accumulation.
                    pass
                else:
                    # Unknown event — already logged via server_msg_buffer.
                    pass

                if cancel_deadline is not None and not cancel_sent and time.monotonic() >= cancel_deadline:
                    await ws.send(json.dumps({"message": "__CANCEL__", "sessionId": session_id}))
                    cancel_sent = True
                    deadline = min(deadline, time.monotonic() + 8.0)

            # Deadline-exit observability & timeout cancel hygiene:
            # send __CANCEL__ before closing the WS so the timed-out turn releases
            # its session lock cleanly instead of wedging the next turn.
            if error_msg is None and not got_end and not cancel_sent and time.monotonic() >= deadline:
                error_msg = (
                    f"chat deadline exceeded ({timeout:.0f}s) — the agent turn did not "
                    f"complete within the outer bound (its own max_stream_duration is 1200s)"
                )
            if not got_end and not cancel_sent and error_msg is not None and (
                error_msg.startswith("WS recv gap timeout")
                or error_msg.startswith("chat deadline exceeded")
            ):
                try:
                    await ws.send(json.dumps({"message": "__CANCEL__", "sessionId": session_id}))
                    drain_end = time.monotonic() + 3.0
                    while time.monotonic() < drain_end:
                        rem = max(0.05, drain_end - time.monotonic())
                        raw_tail = await asyncio.wait_for(ws.recv(), timeout=rem)
                        try:
                            tail_evt = json.loads(
                                raw_tail if isinstance(raw_tail, str)
                                else raw_tail.decode("utf-8", errors="replace")
                            )
                        except Exception:
                            continue
                        tail_sid = tail_evt.get("sessionId")
                        if tail_sid and tail_sid != session_id:
                            continue
                        if tail_evt.get("type") in ("cancelled", "end", "Error"):
                            break
                except Exception:
                    pass
    except Exception as e:
        error_msg = f"WS chat failed: {e}"

    elapsed_ms = int((time.monotonic() - t0) * 1000)

    # Pull session history delta for raw_messages + final assistant_message.
    # The streamed Content chunks are the assistant's final text, but the
    # session-persisted version is the source of truth (especially if the
    # agent did multi-round tool calling — the persisted message consolidates
    # round_contents etc.). Prefer history; fall back to streamed chunks.
    new_messages: list = []
    final_response = "".join(content_chunks)
    try:
        history = history_fetch(session_id)
        new_messages = history[history_before:] if history_before <= len(history) else history
        # Find the last assistant message — that's the final user-facing reply.
        for m in reversed(new_messages):
            if m.get("role") == "assistant" and m.get("content"):
                final_response = m.get("content", final_response)
                break
    except Exception:
        pass

    # Build tools_used (names) for parity with the old HTTP return shape.
    tools_used = [tc["name"] for tc in tool_calls_stream if tc.get("name")]

    out = {
        "response": final_response,
        "tools_used": tools_used,
        "processing_time_ms": elapsed_ms,
        "new_messages": new_messages,
        # New: live-streamed tool calls with args + results.
        "tool_calls_stream": tool_calls_stream,
        # New: full thinking chain across rounds.
        "thinking_stream": "".join(thinking_chunks),
        # Measured context meter events (skill-routing token medians).
        "context_usage": context_usage,
        "error": error_msg,
        "server_events": server_msg_buffer,
        "generation_complete": got_end,
    }
    if cancel_after_secs is not None:
        out["cancelled"] = cancel_sent
        out["cancel_ack_received"] = cancel_ack
        out["cancel_auto_wake_suppressed"] = cancel_auto_wake_suppressed
    return out
