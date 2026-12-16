"""Schema validation for eval case JSON files (spec §13 step 7).

Ported from crates/eval-runner/src/validate.rs. Run before any case to catch
shape errors early.
"""
from __future__ import annotations

ALLOWED_DIMS = {
    "tool_accuracy",
    "task_completion",
    "response_quality",
    "context_retention",
    "error_recovery",
    "language_adherence",
}

KNOWN_QUERY_TYPES = {
    "device_exists",
    "device_count",
    "rule_exists",
    "rule_count",
    "rule_enabled",
    "agent_exists",
    "agent_status",
    "agent_execution_count",
    "agent_config",
    "agent_has_write_target",
    "transform_exists",
    "transform_count",
    "dashboard_exists",
    "dashboard_component_count",
    "dashboard_component_bound",
    "dashboard_component_expr",
    "dashboard_has_widget_type",
    "channel_exists",
    "message_count",
    "push_enabled",
    "extension_installed",
    "connector_exists",
    "widget_exists",
    "llm_backend_exists",
    "settings_value",
    "device_type_has_metric",
    "device_command_sent",
    "rule_references_source",
    "rule_action_type",
    "latest_telemetry",
    "agent_status",
    "device_count",
    "response_contains",
    "file_contains",
    "skill_exists",
    "skill_quality",
    "skill_match_hits",
    "rule_condition_matches",
    "dashboard_component_ids_preserved",
    "transform_config_matches",
    "rule_not_duplicated_for_source",
    "entity_field_matches",
    "api_key_exists",
    "agent_user_message_contains",
    "message_status_count",
}


def _check_eval_asset_path(rel_path: object, ctx: str, errors: list[str]) -> None:
    """Validate an eval-relative asset path under eval/ without traversal."""
    from pathlib import Path as _Path

    if not isinstance(rel_path, str) or not rel_path.strip():
        errors.append(f"{ctx} asset path must be a non-empty string")
        return
    rel = _Path(rel_path)
    if rel.is_absolute() or ".." in rel.parts:
        errors.append(f"{ctx} path '{rel_path}' must be relative without '..'")
        return
    eval_root = _Path(__file__).resolve().parent.parent
    target = (eval_root / rel).resolve()
    try:
        target.relative_to(eval_root)
    except ValueError:
        errors.append(f"{ctx} path '{rel_path}' escapes eval directory")
        return
    if not target.is_file():
        errors.append(f"{ctx} asset file not found: '{rel_path}'")


def validate_case(case: dict) -> list[str]:
    """Return list of error strings; empty list = valid."""
    errors: list[str] = []

    # Rule 1: ID must not have zh-/en- prefix (IDs are language-agnostic).
    cid = case.get("id", "")
    if isinstance(cid, str) and (cid.startswith("zh-") or cid.startswith("en-")):
        errors.append(f"id '{cid}' has lang prefix — IDs are language-agnostic")

    # Rule 2: applies[] dims must all be known.
    applies = case.get("applies", []) or []
    if not isinstance(applies, list):
        errors.append("applies must be a list")
    else:
        for d in applies:
            if d not in ALLOWED_DIMS:
                errors.append(f"applies '{d}' is not a known dimension")

    # Rule 3: single_turn cases must NOT include context_retention.
    scenario = case.get("scenario_type", "")
    if scenario == "single_turn" and "context_retention" in applies:
        errors.append("context_retention not applicable to single_turn")

    # Rule 4: per_turn length must equal turns length.
    turns = case.get("turns", []) or []
    per_turn = (case.get("expectations") or {}).get("per_turn", []) or []
    if len(turns) != len(per_turn):
        errors.append(
            f"per_turn length {len(per_turn)} != turns length {len(turns)}"
        )

    # Rule 5: state_queries types must be known (case-level + per-turn).
    sqs = case.get("state_queries") or []
    if isinstance(sqs, list):
        for q in sqs:
            t = q.get("type", "") if isinstance(q, dict) else ""
            if t not in KNOWN_QUERY_TYPES:
                errors.append(f"state_query type '{t}' not supported")

    from pathlib import Path as _Path

    if isinstance(turns, list):
        for tidx, turn in enumerate(turns):
            if not isinstance(turn, dict):
                errors.append(f"turns[{tidx}] must be an object")
                continue
            if "expect" in turn and turn["expect"] is not None and not isinstance(turn["expect"], dict):
                errors.append(f"turns[{tidx}].expect must be an object")
            tsqs = turn.get("state_queries") or []
            if not isinstance(tsqs, list):
                errors.append(f"turns[{tidx}].state_queries must be a list")
            else:
                for q in tsqs:
                    t = q.get("type", "") if isinstance(q, dict) else ""
                    if t not in KNOWN_QUERY_TYPES:
                        errors.append(f"turns[{tidx}] state_query type '{t}' not supported")
            mut = turn.get("mutate_before")
            if mut is not None:
                if not isinstance(mut, dict):
                    errors.append(f"turns[{tidx}].mutate_before must be an object")
                else:
                    mfiles = mut.get("files")
                    if mfiles is not None:
                        if not isinstance(mfiles, dict):
                            errors.append(f"turns[{tidx}].mutate_before.files must be an object")
                        else:
                            for rel_path, content in mfiles.items():
                                rel = _Path(str(rel_path))
                                if rel.is_absolute() or ".." in rel.parts:
                                    errors.append(
                                        f"turns[{tidx}].mutate_before.files path '{rel_path}' "
                                        f"must be relative without '..'"
                                    )
                                if not isinstance(content, str):
                                    errors.append(
                                        f"turns[{tidx}].mutate_before.files['{rel_path}'] "
                                        f"content must be a string"
                                    )
                    mmetrics = mut.get("metrics")
                    if isinstance(mmetrics, list):
                        for midx, mitem in enumerate(mmetrics):
                            if isinstance(mitem, dict) and mitem.get("value_file") is not None:
                                _check_eval_asset_path(
                                    mitem.get("value_file"),
                                    f"turns[{tidx}].mutate_before.metrics[{midx}].value_file",
                                    errors,
                                )
                    mhttp = mut.get("http")
                    if mhttp is not None:
                        if not isinstance(mhttp, list):
                            errors.append(f"turns[{tidx}].mutate_before.http must be a list")
                        else:
                            for hidx, item in enumerate(mhttp):
                                if not isinstance(item, dict):
                                    errors.append(f"turns[{tidx}].mutate_before.http[{hidx}] must be an object")
                                    continue
                                method = str(item.get("method") or "").upper()
                                path = str(item.get("path") or "")
                                if method not in ("POST", "PUT", "PATCH", "DELETE"):
                                    errors.append(
                                        f"turns[{tidx}].mutate_before.http[{hidx}] invalid method '{method}'"
                                    )
                                if not path.startswith("/"):
                                    errors.append(
                                        f"turns[{tidx}].mutate_before.http[{hidx}] path must start with '/'"
                                    )
            timg_files = turn.get("image_files")
            if timg_files is not None:
                if not isinstance(timg_files, list):
                    errors.append(f"turns[{tidx}].image_files must be a list")
                else:
                    for iidx, item in enumerate(timg_files):
                        _check_eval_asset_path(item, f"turns[{tidx}].image_files[{iidx}]", errors)

    # Rule 5b: setup.files (optional) must map safe relative paths to strings.
    setup = case.get("setup") or {}
    if isinstance(setup, dict) and "files" in setup and setup["files"] is not None:
        files_spec = setup["files"]
        if not isinstance(files_spec, dict):
            errors.append("setup.files must be a dict mapping relative path -> content")
        else:
            from pathlib import Path as _Path
            for rel_path, content in files_spec.items():
                rel = _Path(str(rel_path))
                if rel.is_absolute() or ".." in rel.parts:
                    errors.append(f"setup.files path '{rel_path}' must be relative without '..'")
                if not isinstance(content, str):
                    errors.append(f"setup.files['{rel_path}'] content must be a string")

    if isinstance(setup, dict) and "binary_files" in setup and setup["binary_files"] is not None:
        bin_spec = setup["binary_files"]
        if not isinstance(bin_spec, dict):
            errors.append("setup.binary_files must be a dict mapping relative path -> asset path")
        else:
            from pathlib import Path as _Path
            for rel_path, asset_path in bin_spec.items():
                rel = _Path(str(rel_path))
                if rel.is_absolute() or ".." in rel.parts:
                    errors.append(f"setup.binary_files path '{rel_path}' must be relative without '..'")
                _check_eval_asset_path(asset_path, f"setup.binary_files['{rel_path}']", errors)

    if isinstance(setup, dict):
        extras = setup.get("extras") or {}
        if isinstance(extras, dict) and isinstance(extras.get("metrics"), list):
            for midx, mitem in enumerate(extras["metrics"]):
                if isinstance(mitem, dict) and mitem.get("value_file") is not None:
                    _check_eval_asset_path(
                        mitem.get("value_file"),
                        f"setup.extras.metrics[{midx}].value_file",
                        errors,
                    )

    cimg_files = case.get("image_files")
    if cimg_files is not None:
        if not isinstance(cimg_files, list):
            errors.append("image_files must be a list")
        else:
            for iidx, item in enumerate(cimg_files):
                _check_eval_asset_path(item, f"image_files[{iidx}]", errors)

    runtime = case.get("runtime")
    if runtime is not None:
        if not isinstance(runtime, dict):
            errors.append("runtime must be an object")
        else:
            rexpect = runtime.get("expect") or []
            if not isinstance(rexpect, list):
                errors.append("runtime.expect must be a list")
            else:
                for ridx, rq in enumerate(rexpect):
                    rt = rq.get("type", "") if isinstance(rq, dict) else ""
                    if rt not in KNOWN_QUERY_TYPES:
                        errors.append(f"runtime.expect[{ridx}] type '{rt}' not supported")

    # Rule 6: fixture existence + state_query param contracts + assumed-device
    # presence (offline). Imported lazily so validate.rs-parity callers that
    # only need shape checks still work if case_precheck is absent.
    try:
        from case_precheck import precheck_case  # type: ignore
    except ImportError:  # pragma: no cover
        from eval.lib.case_precheck import precheck_case  # type: ignore
    errors.extend(precheck_case(case))

    return errors
