#!/usr/bin/env python3
"""Dynamic external HTTP webhook sink & mutable external data feed (`eval/lib/mock_external_sink.py`).

Stdlib-only loopback server that:
  - Accepts outbound webhook / data-push POST/PUT/PATCH requests and logs them to
    `<state-dir>/sink_events.jsonl`
  - Serves configurable per-path fault rules from `<state-dir>/sink_rules.json`
    (with defaults for `/webhook/flaky-400`, `/webhook/flaky-502`, `/webhook/slow`)
  - Serves mutable external pull feeds (`GET /external/feed/<name>`, `/external/erp-policy`,
    `/external/weather`) from `<state-dir>/external_sources.json`
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import urlparse


DEFAULT_SOURCES: dict[str, Any] = {
    "erp-policy": {"coldroom_max_temp_c": 4.0, "official_metric": "temp_cal"},
    "weather": {"outdoor_temp_c": 31.5, "humidity_pct": 68},
}

DEFAULT_RULES: dict[str, dict[str, Any]] = {
    "/webhook/flaky-400": {
        "status": 400,
        "html": True,
        "delay": 0.0,
        "body": "<html><body><h1>400 Bad Request</h1><p>Invalid webhook payload schema</p></body></html>",
    },
    "/webhook/flaky-502": {
        "alternate_502_200": True,
        "delay": 0.0,
    },
    "/webhook/slow": {
        "status": 200,
        "html": False,
        "delay": 3.0,
        "body": json.dumps({"ok": True, "received": True, "slow": True}),
    },
}


def _atomic_write_text(path: Path, text: str) -> None:
    tmp = path.with_name(f".{path.name}.tmp.{os.getpid()}.{threading.get_ident()}")
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, path)


def ensure_state_files(state_dir: Path) -> None:
    state_dir.mkdir(parents=True, exist_ok=True)
    rules_p = state_dir / "sink_rules.json"
    if not rules_p.is_file():
        _atomic_write_text(rules_p, json.dumps(DEFAULT_RULES, ensure_ascii=False, indent=2) + "\n")
    src_p = state_dir / "external_sources.json"
    if not src_p.is_file():
        _atomic_write_text(src_p, json.dumps(DEFAULT_SOURCES, ensure_ascii=False, indent=2) + "\n")


def _load_json_dict(path: Path, fallback: dict[str, Any]) -> dict[str, Any]:
    try:
        if path.is_file():
            data = json.loads(path.read_text(encoding="utf-8"))
            if isinstance(data, dict):
                return data
    except Exception:
        pass
    return dict(fallback)


class SinkServerState:
    def __init__(self, state_dir: Path) -> None:
        self.state_dir = state_dir
        self.lock = threading.Lock()
        self.toggle_counts: dict[str, int] = {}
        ensure_state_files(state_dir)

    def next_toggle(self, path: str) -> int:
        with self.lock:
            n = self.toggle_counts.get(path, 0) + 1
            self.toggle_counts[path] = n
            return n

    def append_event(self, event: dict[str, Any]) -> None:
        events_path = self.state_dir / "sink_events.jsonl"
        line = json.dumps(event, ensure_ascii=False) + "\n"
        with self.lock:
            with events_path.open("a", encoding="utf-8") as fh:
                fh.write(line)

    def get_rules(self) -> dict[str, Any]:
        merged = dict(DEFAULT_RULES)
        merged.update(_load_json_dict(self.state_dir / "sink_rules.json", {}))
        return merged

    def get_sources(self) -> dict[str, Any]:
        merged = dict(DEFAULT_SOURCES)
        merged.update(_load_json_dict(self.state_dir / "external_sources.json", {}))
        return merged


def make_handler(sink_state: SinkServerState):
    class _Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            return  # silence noisy stderr logging in embedded daemon mode

        def _send_bytes(self, status: int, content_type: str, raw: bytes) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:  # noqa: N802
            path = urlparse(self.path).path
            if path == "/health":
                self._send_bytes(200, "application/json", b'{"ok": true}\n')
                return

            sources = sink_state.get_sources()
            if path == "/external/erp-policy":
                payload = json.dumps(sources.get("erp-policy", {}), ensure_ascii=False).encode("utf-8")
                self._send_bytes(200, "application/json", payload)
                return
            if path == "/external/weather":
                payload = json.dumps(sources.get("weather", {}), ensure_ascii=False).encode("utf-8")
                self._send_bytes(200, "application/json", payload)
                return
            if path.startswith("/external/feed/"):
                name = path[len("/external/feed/"):].strip("/")
                if name in sources:
                    payload = json.dumps(sources[name], ensure_ascii=False).encode("utf-8")
                    self._send_bytes(200, "application/json", payload)
                else:
                    err = json.dumps({"error": f"unknown external feed: {name}"}).encode("utf-8")
                    self._send_bytes(404, "application/json", err)
                return

            self._send_bytes(404, "application/json", b'{"error": "not found"}\n')

        def _handle_write(self, method: str) -> None:
            path = urlparse(self.path).path
            if "chunked" in (self.headers.get("Transfer-Encoding") or "").lower():
                self._send_bytes(411, "application/json", b'{"error": "chunked transfer encoding not supported"}\n')
                return
            raw_cl = (self.headers.get("Content-Length") or "0").strip()
            try:
                length = int(raw_cl)
            except ValueError:
                self._send_bytes(400, "application/json", b'{"error": "invalid Content-Length"}\n')
                return
            if length < 0:
                self._send_bytes(400, "application/json", b'{"error": "negative Content-Length"}\n')
                return
            if length > 4 * 1024 * 1024:
                self._send_bytes(413, "application/json", b'{"error": "payload too large"}\n')
                return
            raw_body = self.rfile.read(length) if length > 0 else b""
            body_text = raw_body.decode("utf-8", errors="replace")
            try:
                body_json = json.loads(body_text) if body_text.strip() else None
            except Exception:
                body_json = None

            rules = sink_state.get_rules()
            rule = rules.get(path) if isinstance(rules.get(path), dict) else None

            delay = max(0.0, float((rule or {}).get("delay") or 0.0))
            if delay > 0:
                time.sleep(delay)

            if rule and rule.get("alternate_502_200"):
                n = sink_state.next_toggle(path)
                if n % 2 == 1:
                    status = 502
                    is_html = True
                    resp_body = "<html><body><h1>502 Bad Gateway</h1><p>Upstream temporary outage</p></body></html>"
                else:
                    status = 200
                    is_html = False
                    resp_body = json.dumps({"ok": True, "received": True, "attempt": n})
            elif rule:
                status = int(rule.get("status", 200))
                is_html = bool(rule.get("html"))
                default_body = (
                    f"<html><body><h1>{status} Error</h1></body></html>"
                    if is_html and status >= 400
                    else json.dumps({"ok": status < 400, "status": status})
                )
                resp_body = str(rule.get("body") if rule.get("body") is not None else default_body)
            else:
                status = 200
                is_html = False
                resp_body = json.dumps({"ok": True, "received": True, "path": path})

            headers_sub = {}
            for hk in ("Content-Type", "User-Agent", "Authorization"):
                if hk in self.headers:
                    headers_sub[hk.lower()] = (
                        "<REDACTED>" if hk == "Authorization" else self.headers.get(hk)
                    )

            sink_state.append_event({
                "ts": datetime.now(timezone.utc).isoformat(),
                "method": method,
                "path": path,
                "headers": headers_sub,
                "body_text": body_text[:4000],
                "body_json": body_json,
                "status_returned": status,
            })

            ctype = "text/html; charset=utf-8" if is_html else "application/json"
            self._send_bytes(status, ctype, resp_body.encode("utf-8"))

        def do_POST(self) -> None:  # noqa: N802
            self._handle_write("POST")

        def do_PUT(self) -> None:  # noqa: N802
            self._handle_write("PUT")

        def do_PATCH(self) -> None:  # noqa: N802
            self._handle_write("PATCH")

    return _Handler


def start_sink_server(port: int, state_dir: Path) -> ThreadingHTTPServer:
    sink_state = SinkServerState(state_dir)
    srv = ThreadingHTTPServer(("127.0.0.1", port), make_handler(sink_state))
    srv.daemon_threads = True
    return srv


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Dynamic mock external sink & feed server")
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--state-dir", required=True)
    args = ap.parse_args(argv)

    srv = start_sink_server(args.port, Path(args.state_dir))
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        srv.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
