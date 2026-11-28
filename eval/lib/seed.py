"""Seed fixture + case extras into a running TestServer via HTTP POST.

Ported from crates/eval-runner/src/seed.rs. Routes verified against
crates/neomind-api/src/server/router.rs.
"""
from __future__ import annotations

import time

import requests


def _post(server, path: str, body):
    return server.post(path, body)


def _seed_device_types(server, items: list):
    """Register custom device-type templates (POST /device-types) BEFORE devices.

    Required for vertical-scenario fixtures whose devices use domain types
    (soil_moisture_probe, irrigation_valve, …) that aren't built-in. A
    re-register of an existing type returns a conflict — treat as success so
    re-seeding the same server is idempotent.
    """
    for t in items or []:
        r = _post(server, "/device-types", t)
        if not r.ok:
            tlow = (r.text or "").lower()
            if "exist" in tlow or "duplicate" in tlow or "already" in tlow:
                continue
            raise RuntimeError(
                f"seed device_type {t.get('device_type')} -> "
                f"{r.status_code}: {r.text}"
            )


def _is_template_race(resp_text: str) -> bool:
    """True for the startup-race signature: 'template ... not found'.

    `spawn()` returns as soon as /health goes green, but the backend seeds
    built-in device-type templates slightly after — a device POST landing in
    that window 500s with "Device type template 'ne101_camera' not found".
    Flaky across runs (same fixture passes/fails). Retry just this signature.
    """
    t = (resp_text or "").lower()
    return "not found" in t and "template" in t


def _is_adapter_startup_window(resp_text: str) -> bool:
    """True for the internal-mqtt adapter startup window.

    /health goes green ~1-3s after spawn, but the internal-mqtt adapter only
    finishes connecting ~15-17s in (observed 2026-11-17 diagnostic: broker
    listens at t=0 but the adapter's connection ack lands at t≈16s). With the
    BindIncomplete strictness, a device POST in that window returns
    "No MQTT adapter found to subscribe device ..." with config_applied=true
    — retrying the same POST re-binds the already-registered device.
    """
    t = (resp_text or "").lower()
    if "no mqtt adapter found" in t and "config_applied" in t:
        return True
    # Same window, later phase: the adapter exists but its broker session
    # isn't ConnAcked yet — the server's own error text says "retry after
    # ConnAck (config_applied=true)". Observed 2026-11-17: 4/40 seeds hit
    # this after the adapter-found fix landed.
    return "session not ready" in t and "retry after connack" in t


def _seed_devices(server, items: list):
    for d in items or []:
        # Bounded retries on STARTUP RACES only (see _is_template_race and
        # _is_adapter_startup_window): /health precedes both template seeding
        # (~1-2s) and the internal-mqtt adapter connect (~15-17s). Real
        # 400/500 failures raise immediately.
        deadline = time.monotonic() + 30.0
        while True:
            r = _post(server, "/devices", d)
            if r.ok:
                break
            race = _is_template_race(r.text) or _is_adapter_startup_window(r.text)
            if race and time.monotonic() < deadline:
                time.sleep(1.0)
                continue
            raise RuntimeError(
                f"seed device {d.get('device_id') or d.get('id')} -> "
                f"{r.status_code}: {r.text}"
            )


def _seed_metrics(server, items: list):
    # WriteMetricRequest expects field "metric".
    for m in items or []:
        device_id = m.get("device_id")
        if not device_id:
            raise RuntimeError(f"metric missing device_id: {m}")
        body = {
            "metric": m.get("metric"),
            "value": m.get("value"),
        }
        r = _post(server, f"/devices/{device_id}/metrics", body)
        if not r.ok:
            raise RuntimeError(
                f"seed metric -> {r.status_code}: {r.text}"
            )


def _seed_simple(server, items: list, path: str, kind: str):
    for x in items or []:
        r = _post(server, path, x)
        if not r.ok:
            raise RuntimeError(
                f"seed {kind} -> {r.status_code}: {r.text}"
            )


def normalize_agent_draft(item: dict) -> dict:
    """Normalize a fixture/case agent dict into v1.4.0 AgentSpecDraft.

    Already-V2 dicts (carrying `trigger`, `input`, and `tool_policy`) are
    passed through untouched. Legacy V1 fixtures (`schedule`, `execution_mode`,
    `resources`) are translated cleanly so historical cases keep seeding
    against `POST /api/agents` without 422 errors.
    """
    if (
        isinstance(item, dict)
        and "trigger" in item
        and "input" in item
        and "tool_policy" in item
    ):
        return item

    sched = item.get("schedule") if isinstance(item.get("schedule"), dict) else {}
    stype = str(
        sched.get("schedule_type")
        or item.get("schedule_type")
        or "interval"
    ).lower()
    if stype == "cron":
        trigger: dict = {
            "kind": "cron",
            "expr": str(
                sched.get("cron_expression")
                or sched.get("expr")
                or "0 * * * *"
            ),
            "timezone": str(sched.get("timezone") or "UTC"),
        }
    elif stype == "event":
        trigger = {
            "kind": "event",
            "filter": sched.get("event_filter") or sched.get("filter") or {},
        }
    elif stype == "manual":
        trigger = {"kind": "manual"}
    else:
        every = int(
            sched.get("interval_seconds")
            or sched.get("every_secs")
            or 300
        )
        trigger = {"kind": "interval", "every_secs": max(1, every)}

    # Translate legacy `resources` into V2 InputContract requirements.
    requirements: list[dict] = []
    for idx, res in enumerate(item.get("resources") or []):
        if not isinstance(res, dict):
            continue
        rid = str(res.get("resource_id") or res.get("id") or "").strip()
        if not rid:
            continue
        rtype = str(res.get("resource_type") or "device").lower()
        metric = res.get("metric")
        if rtype == "extension":
            requirements.append({
                "key": f"ext_{idx}",
                "source": {"kind": "extension_instance", "id": rid},
                "timeout_secs": 15,
                "result_type": "structured_json",
                "freshness": {"kind": "any"},
                "on_missing": "undetermined",
            })
        elif metric or ":" in rid:
            dev_id, field = (
                (rid.split(":", 1)[0], rid.split(":", 1)[1])
                if ":" in rid and not metric
                else (rid, str(metric))
            )
            requirements.append({
                "key": f"{dev_id}_{field}",
                "source": {
                    "kind": "device_metric",
                    "device_id": dev_id,
                    "field": field,
                },
                "timeout_secs": 15,
                "result_type": "metric",
                "freshness": {"kind": "latest_within", "max_age_secs": 3600},
                "on_missing": "undetermined",
            })
        else:
            requirements.append({
                "key": f"dev_{rid}",
                "source": {"kind": "whole_device", "device_id": rid},
                "timeout_secs": 15,
                "result_type": "structured_json",
                "freshness": {"kind": "latest_within", "max_age_secs": 3600},
                "on_missing": "undetermined",
            })

    mode = str(item.get("execution_mode") or "").lower()
    if "tool_policy" in item:
        tool_policy = item["tool_policy"]
    elif mode in ("focused", "structured"):
        tool_policy = "disabled"
    else:
        tool_policy = "unrestricted"

    draft: dict = {
        "name": item.get("name", "unnamed-agent"),
        "user_prompt": item.get("user_prompt") or item.get("prompt") or "",
        "trigger": trigger,
        "input": item.get("input") or {"requirements": requirements},
        "tool_policy": tool_policy,
    }
    for opt in ("description", "llm_backend_id", "preset", "pacing", "controlled_actions"):
        if item.get(opt) is not None:
            draft[opt] = item[opt]
    if isinstance(item.get("output"), dict):
        draft["output"] = item["output"]
    elif mode == "structured":
        draft["output"] = {"fields": item.get("output_fields") or [], "publish": True}
    if isinstance(item.get("notify"), dict):
        n = item["notify"]
        if any(k in n for k in ("on_complete", "on_alert", "on_failure")):
            draft["notify"] = n
        else:
            on = str(n.get("on") or "failure").lower()
            draft["notify"] = {
                "channels": list(n.get("channels") or []),
                "on_complete": on == "always",
                "on_alert": False,
                "on_failure": on in ("failure", "always"),
            }
    return draft


def _seed_agents(server, items: list):
    for a in items or []:
        draft = normalize_agent_draft(a)
        r = _post(server, "/agents", draft)
        if not r.ok:
            raise RuntimeError(
                f"seed agent {draft.get('name')} -> {r.status_code}: {r.text}"
            )


def _seed_llm_backends(server, items: list):
    # Dummy backends for cases like llm-delete (the deletion target must
    # exist). Creation does not activate — the eval-agent backend the runner
    # configured stays the active one. Non-Ollama creation does not probe the
    # endpoint, so a dead port is fine.
    for b in items or []:
        body = {
            "name": b.get("name"),
            "backend_type": b.get("backend_type", "openai"),
            "endpoint": b.get("endpoint", "http://127.0.0.1:9"),
            "model": b.get("model", "dummy-model"),
            "api_key": b.get("api_key", "sk-dummy"),
        }
        r = _post(server, "/llm-backends", body)
        if not r.ok:
            raise RuntimeError(
                f"seed llm_backend {b.get('name')} -> {r.status_code}: {r.text}"
            )


def _seed_skills(server, items: list):
    """Register USER skills (POST /skills {content}) before the trial.

    Used by skill-routing cases that need a custom user-authored guide in the
    registry (custom-skill routing / builtin-override scenarios). Idempotent:
    a re-register of the same id returns a conflict we treat as success.
    """
    for s in items or []:
        content = s.get("content") if isinstance(s, dict) else None
        if not content:
            raise RuntimeError(f"fixture skill missing 'content': {s!r}")
        r = _post(server, "/skills", {"content": content})
        if not r.ok:
            tlow = (r.text or "").lower()
            if "exist" in tlow or "duplicate" in tlow or "already" in tlow:
                continue
            raise RuntimeError(f"seed skill -> {r.status_code}: {r.text}")


def seed_fixture(server, fixture: dict):
    # Register custom device-type templates FIRST — devices below reference
    # them, and a missing template 500s the device POST (see _seed_devices
    # race-retry for the built-in seeding window).
    _seed_device_types(server, fixture.get("device_types"))
    _seed_devices(server, fixture.get("devices"))
    _seed_metrics(server, fixture.get("metrics"))
    _seed_simple(server, fixture.get("rules"), "/rules", "rule")
    _seed_agents(server, fixture.get("agents"))
    _seed_simple(server, fixture.get("transforms"), "/automations", "transform")
    _seed_simple(server, fixture.get("dashboards"), "/dashboards", "dashboard")
    _seed_simple(server, fixture.get("channels"), "/messages/channels", "channel")
    _seed_skills(server, fixture.get("skills"))
    _seed_llm_backends(server, fixture.get("llm_backends"))
    # extensions omitted — Tier 1 doesn't ship .nep binaries


def seed_extras(server, extras: dict):
    seed_fixture(server, extras)
