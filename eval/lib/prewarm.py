"""Background TestServer pre-warmer for Eval v2.

Each `neomind serve` cold-start spends ~1-3s reaching `/health` plus ~15-17s
for its embedded MQTT adapter to finish ConnAck (seed.py). Across 138 cases
that adds 25-40 minutes of pure non-LLM dead time.

`ServerPrewarmer` overlaps case N+1's server startup + LLM backend setup with
case N's LLM inference on a daemon thread, giving each prewarmed server its
own free HTTP port AND private free MQTT port so two servers never collide on
:1883. If a prewarmed server is unused (early stop, error, Ctrl-C), `close()`
shuts it down cleanly.
"""
from __future__ import annotations

import threading
from typing import Callable, Optional


class ServerPrewarmer:
    """Single-slot background pre-warmer for the next eval case."""

    def __init__(
        self,
        server_factory: Callable[[], object],
        *,
        configure_llm: bool = True,
        enabled: bool = True,
    ):
        self._factory = server_factory
        self._configure_llm = configure_llm
        self._enabled = enabled
        self._lock = threading.Lock()
        self._thread: Optional[threading.Thread] = None
        self._ready = threading.Event()
        self._server = None
        self._case_id: Optional[str] = None
        self._error: Optional[Exception] = None
        self._closed = False

    @property
    def enabled(self) -> bool:
        return self._enabled

    def start_next(self, case_id: Optional[str] = None) -> None:
        """Kick off background boot for the upcoming case (no-op if disabled)."""
        if not self._enabled or self._closed:
            return
        # Clean up any leftover unclaimed server before starting a new one.
        self._discard_pending()
        self._ready = threading.Event()
        self._server = None
        self._case_id = case_id
        self._error = None

        ready_evt = self._ready

        def _boot():
            srv = None
            try:
                srv = self._factory()
                # Always isolate prewarmed servers on a private free MQTT port
                # so the currently-running case and the prewarming case never
                # fight over :1883.
                srv.spawn(case_id=case_id, mqtt_port="auto")
                if self._configure_llm:
                    srv.configure_llm_backend()
                with self._lock:
                    if self._closed:
                        srv.shutdown()
                        srv = None
                    else:
                        self._server = srv
            except Exception as exc:  # noqa: BLE001
                self._error = exc
                if srv is not None:
                    try:
                        srv.shutdown()
                    except Exception:  # noqa: BLE001
                        pass
            finally:
                ready_evt.set()

        t = threading.Thread(target=_boot, name=f"prewarm-{case_id or 'next'}", daemon=True)
        self._thread = t
        t.start()

    def take(self, expected_case_id: Optional[str] = None, timeout: float = 45.0):
        """Claim the pre-warmed server if available and matching `expected_case_id`.

        Returns the ready `TestServer` or `None` (caller falls back to normal
        synchronous spawn). If `expected_case_id` mismatches (e.g. a case was
        skipped), discards the mismatched server and returns `None`.
        """
        if not self._enabled or self._thread is None:
            return None
        if not self._ready.wait(timeout):
            # Still booting past wait bound — abandon cleanly in background.
            self._discard_pending()
            return None
        with self._lock:
            srv = self._server
            cid = self._case_id
            self._server = None
            self._case_id = None
            self._thread = None
        if srv is None:
            return None
        if expected_case_id is not None and cid is not None and cid != expected_case_id:
            try:
                srv.shutdown()
            except Exception:  # noqa: BLE001
                pass
            return None
        # Ensure process is still alive before handing it over.
        proc = getattr(srv, "process", None)
        if proc is not None and proc.poll() is not None:
            try:
                srv.shutdown()
            except Exception:  # noqa: BLE001
                pass
            return None
        return srv

    def _discard_pending(self) -> None:
        t = self._thread
        with self._lock:
            srv = self._server
            self._server = None
            self._case_id = None
            self._thread = None
        if srv is not None:
            try:
                srv.shutdown()
            except Exception:  # noqa: BLE001
                pass
        elif t is not None and t.is_alive():
            # Wait briefly so any just-spawned server gets torn down cleanly.
            self._ready.wait(2.0)
            with self._lock:
                srv2 = self._server
                self._server = None
            if srv2 is not None:
                try:
                    srv2.shutdown()
                except Exception:  # noqa: BLE001
                    pass

    def close(self) -> None:
        """Tear down any background server so no orphan process or tmpdir leaks."""
        with self._lock:
            self._closed = True
        self._discard_pending()
