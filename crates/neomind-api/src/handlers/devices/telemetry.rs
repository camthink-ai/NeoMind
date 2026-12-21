//! Device telemetry and command history handlers.

use axum::extract::{Path, Query, State};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::handlers::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::ErrorResponse;

/// Maximum metrics per request to prevent resource exhaustion.
const MAX_METRICS_PER_REQUEST: usize = 50;
/// Maximum metrics per request in `compress=true` mode.
const MAX_COMPRESS_METRICS: usize = 10;
/// Maximum points queried per metric in `compress=true` mode.
const MAX_COMPRESS_POINTS_PER_METRIC: usize = 50_000;

/// Transform-generated metric namespaces.
/// Cached for performance - avoids recreating this array on every request.
static TRANSFORM_NAMESPACES: OnceLock<[&str; 5]> = OnceLock::new();

/// Get the transform namespaces array.
fn get_transform_namespaces() -> &'static [&'static str; 5] {
    TRANSFORM_NAMESPACES.get_or_init(|| {
        [
            "transform.",
            "virtual.",
            "computed.",
            "derived.",
            "aggregated.",
        ]
    })
}

/// Get device telemetry data (time series).
///
/// GET /api/devices/:id/telemetry
///
/// Query parameters:
/// - metric: optional metric name (if not specified, returns all metrics)
/// - start: optional start timestamp (default: 24 hours ago)
/// - end: optional end timestamp (default: now)
/// - limit: optional limit on number of data points (default: 100, max: 5000)
/// - offset: optional offset for pagination (default: 0)
/// - aggregate: optional aggregation type (avg, min, max, sum, last)
fn parse_requested_metrics(raw: &str) -> Result<Vec<String>, ErrorResponse> {
    use crate::validator::validate_string_length;
    let mut out = Vec::new();
    for part in raw.split(',') {
        let name = part.trim();
        if name.is_empty() {
            continue;
        }
        validate_string_length(name, "metric", 1, 100)?;
        if !out.iter().any(|existing: &String| existing == name) {
            out.push(name.to_string());
        }
    }
    if out.is_empty() {
        validate_string_length(raw, "metric", 1, 100)?;
        return Err(ErrorResponse::bad_request(
            "Invalid metric: must specify at least one non-empty metric name",
        ));
    }
    Ok(out)
}

#[utoipa::path(
    get,
    path = "/api/devices/{id}/telemetry",
    tag = "telemetry",
    params(
        ("id" = String, Path, description = "Device id"),
        ("metric" = Option<String>, Query, description = "Single metric; omit for all"),
        ("start" = Option<i64>, Query, description = "Unix seconds"),
        ("end" = Option<i64>, Query, description = "Unix seconds"),
        ("hours" = Option<i64>, Query, description = "Window (1-720) when start absent"),
        ("aggregate" = Option<String>, Query, description = "avg|min|max|sum|last — drives the value field; unknown = 400"),
        ("limit" = Option<usize>, Query, description = "Points per page (1-5000, default 100)"),
        ("offset" = Option<usize>, Query, description = "Skip newest N"),
        ("cursor" = Option<i64>, Query, description = "Previous page's oldest ts; next page is strictly older; next_cursor null = last page"),
        ("history" = Option<bool>, Query, description = "true = read a deleted device's archive"),
        ("bucketed" = Option<bool>, Query, description = "Server-side downsampling for charts"),
    ),
    responses(
        (status = 200, description = "Telemetry series with pagination {offset,limit,total,next_cursor}"),
        (status = 404, description = "Unknown device (use history=true for deleted-device archives)"),
    )
)]
pub async fn get_device_telemetry_handler(
    State(state): State<ServerState>,
    Path(device_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> HandlerResult<serde_json::Value> {
    use crate::validator::{validate_numeric_range, validate_string_length};

    // Validate device_id if provided
    validate_string_length(&device_id, "device_id", 1, 100)?;

    // Unified source_id for storage queries
    let device_source_id = format!("device:{}", device_id);

    // Parse query parameters
    // Note: All timestamps in the storage layer are seconds since epoch
    let requested_metrics: Option<Vec<String>> = match params.get("metric") {
        Some(raw) => Some(parse_requested_metrics(raw)?),
        None => None,
    };
    let single_metric: Option<&str> = requested_metrics.as_deref().and_then(|v| {
        if v.len() == 1 {
            Some(v[0].as_str())
        } else {
            None
        }
    });

    // `hours` window support: when the caller asks for ?hours=N and does NOT
    // pin an explicit start, derive the window from now. The parameter was
    // previously accepted and silently ignored here (a known bug class —
    // explicit start/end callers are unaffected).
    let hours = params
        .get("hours")
        .and_then(|s| s.parse::<i64>().ok())
        .map(|h| h.clamp(1, 30 * 24));
    let start = params
        .get("start")
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| hours.map(|h| chrono::Utc::now().timestamp() - h * 3600))
        .unwrap_or_else(|| chrono::Utc::now().timestamp() - 86400); // 24 hours ago in seconds
    let end = params
        .get("end")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or_else(|| chrono::Utc::now().timestamp()); // now in seconds

    // Validate time range (normalize ms bounds to seconds so ms queries work seamlessly)
    const MAX_TIME_RANGE_SECS: i64 = 30 * 86400;
    let time_range =
        neomind_storage::timestamp_to_secs(end) - neomind_storage::timestamp_to_secs(start);
    if time_range < 0 {
        return Err(ErrorResponse::bad_request(
            "Invalid time range: end must be after start",
        ));
    }

    // Validate and cap limit
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(100.0);
    validate_numeric_range(limit, "limit", 1.0, 5000.0)?;
    let limit = limit as usize;

    // Cursor-based pagination: cursor = timestamp of the last point from previous page.
    // When provided, we scan from cursor timestamp (exclusive) to end, giving O(1) seek
    // instead of O(n) offset skip. Falls back to offset pagination when no cursor.
    let cursor = params.get("cursor").and_then(|s| s.parse::<i64>().ok());

    let offset = params
        .get("offset")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    validate_numeric_range(offset, "offset", 0.0, 100000.0)?;
    let offset = offset as usize;

    let aggregate = params.get("aggregate").cloned();
    // [aggregate contract] The requested function must drive `value` — it
    // was hardcoded to avg, so ?aggregate=max returned the AVERAGE as the
    // primary value (charts and agents silently got wrong data; min/max/sum
    // only survived as side fields). Validate up front so an unknown value
    // is a 400, not a silent avg.
    const AGGREGATE_FNS: [&str; 5] = ["avg", "min", "max", "sum", "last"];
    if let Some(ref requested) = aggregate
        && !AGGREGATE_FNS.contains(&requested.as_str())
    {
        return Err(ErrorResponse::bad_request(format!(
            "Invalid aggregate '{}': expected one of {}",
            requested,
            AGGREGATE_FNS.join("/")
        )));
    }

    // Bucketed downsampling: when true, use server-side time-bucket aggregation
    // to return at most `limit` evenly-spaced points covering the full time range.
    // Ideal for chart rendering — avoids transferring thousands of raw points.
    let bucketed = params
        .get("bucketed")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);

    // AI compression mode: lossless adaptive series (kept/fluctuated)
    let compress = params
        .get("compress")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);

    // When compress mode is active, allow up to 90 days and skip limit
    let effective_max_range = if compress {
        90 * 86400
    } else {
        MAX_TIME_RANGE_SECS
    };
    if time_range > effective_max_range {
        return Err(ErrorResponse::bad_request(format!(
            "Time range too large: {} seconds (max {} days)",
            time_range,
            effective_max_range / 86400
        )));
    }

    // Query device with template once to avoid duplicate database calls
    let device_with_template = state
        .devices
        .service
        .get_device_with_template(&device_id)
        .await;

    // [existence contract] Unknown device → 404, SAME as GET /devices/:id —
    // the old fallthrough answered 200 with _raw queries for nonexistent
    // ids, so clients could not write one existence/retry rule. Telemetry
    // for a DELETED device stays reachable with ?history=true (the storage
    // keys outlive the registry entry; dashboards archive old charts).
    let allow_deleted_history = params
        .get("history")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);
    if !allow_deleted_history
        && let Err(ref e) = device_with_template
        && matches!(
            e,
            neomind_devices::DeviceError::NotFoundStr(_)
                | neomind_devices::DeviceError::NotFound(_)
        )
    {
        return Err(ErrorResponse::not_found("Device"));
    }

    // Get device template to find available metrics
    // Also include virtual metrics (metrics in storage but not in template)
    let template_metric_names: std::collections::HashSet<String> = match &device_with_template {
        Ok((_, template)) => template.metrics.iter().map(|m| m.name.clone()).collect(),
        Err(_) => std::collections::HashSet::new(),
    };

    let available_metrics: Vec<String> = match device_with_template {
        Ok((_, template)) => {
            if template.metrics.is_empty() {
                // Device has no defined metrics - query actual metrics from storage
                match state
                    .devices
                    .telemetry
                    .list_metrics(&device_source_id)
                    .await
                {
                    Ok(metrics) if !metrics.is_empty() => metrics,
                    _ => vec!["_raw".to_string()],
                }
            } else {
                // Template metrics, plus every metric that actually exists in
                // storage: transform-generated, sub-metrics of template
                // containers, and runtime auto-extracted metrics the device
                // reported under names absent from the template. The old
                // whitelist (transform/sub-path only) made the default query
                // blind to the only metrics with data whenever a template
                // didn't match the device's real payload.
                let mut all_metrics: Vec<String> =
                    template.metrics.iter().map(|m| m.name.clone()).collect();

                if let Ok(storage_metrics) = state
                    .devices
                    .telemetry
                    .list_metrics(&device_source_id)
                    .await
                {
                    for metric in storage_metrics {
                        // Skip the raw payload dump and already-listed names
                        if metric == "_raw"
                            || template_metric_names.contains(&metric)
                            || all_metrics.contains(&metric)
                        {
                            continue;
                        }
                        all_metrics.push(metric);
                    }
                }

                all_metrics
            }
        }
        Err(_) => {
            // Device not found - try to query actual metrics from storage
            match state
                .devices
                .telemetry
                .list_metrics(&device_source_id)
                .await
            {
                Ok(metrics) if !metrics.is_empty() => metrics,
                _ => vec!["_raw".to_string()],
            }
        }
    };

    let target_metrics: Vec<String> = requested_metrics
        .clone()
        .unwrap_or_else(|| available_metrics.clone());

    // Don't return empty response - at least try to query _raw metric
    if target_metrics.is_empty() {
        return ok(json!({
            "device_id": device_id,
            "metrics": [],
            "data": {},
            "start": start,
            "end": end,
        }));
    }

    // Limit metrics per request to prevent resource exhaustion
    let max_metrics = if compress {
        MAX_COMPRESS_METRICS
    } else {
        MAX_METRICS_PER_REQUEST
    };
    if target_metrics.len() > max_metrics {
        return Err(ErrorResponse::bad_request(format!(
            "Too many metrics requested: {} (max {}{})",
            target_metrics.len(),
            max_metrics,
            if compress { " in compress mode" } else { "" }
        )));
    }

    // Flush write buffer to ensure recent writes are visible to range queries.
    // The latest cache is updated immediately on write, but the write buffer
    // only flushes to redb when full or every 5 seconds. Without flushing,
    // history queries could miss recently written data points.
    let _ = state.devices.telemetry.flush();

    // Query time series data for each metric
    //
    // Performance optimization: Use concurrent queries instead of sequential loop.
    // This reduces the total query time from O(n * query_time) to O(max_query_time).
    //
    // For pagination: we query all data, sort by timestamp (newest first), then apply offset/limit.
    // This ensures consistent pagination even when data is inserted during pagination.
    // (data per metric, per-metric totals, first cursor, per-metric
    // pagination stats) — the 4th element feeds the multi-metric contract.
    type TelemetryBundle = (
        HashMap<String, serde_json::Value>,
        HashMap<String, usize>,
        Option<i64>,
        Vec<(String, usize, Option<i64>)>,
    );
    // Bound via an intermediate `bundle` so the big if/else below keeps its
    // original indentation — annotating the destructure directly made
    // rustfmt re-indent the whole block (~650 noise lines in the diff).
    let bundle: TelemetryBundle = if aggregate.is_some() {
        // Aggregate queries - run concurrently
        let aggregate_futures: Vec<_> = target_metrics
            .iter()
            .map(|metric_name| {
                let telemetry = state.devices.telemetry.clone();
                let device_source_id = device_source_id.clone();
                let metric_name = metric_name.clone();
                let semaphore = state.telemetry_query_semaphore.clone();
                let aggregate = aggregate.clone();
                async move {
                    let _permit = match semaphore.acquire().await {
                        Ok(p) => p,
                        Err(e) => {
                            tracing::warn!(
                                "telemetry semaphore acquire failed for {}: {}",
                                metric_name,
                                e
                            );
                            return (metric_name, json!([]), 0);
                        }
                    };
                    let points = match telemetry
                        .aggregate(&device_source_id, &metric_name, start, end)
                        .await
                    {
                        Ok(agg) => {
                            // `value` reflects the REQUESTED aggregate (avg default);
                            // all raw fields stay available alongside.
                            vec![json!({
                                "timestamp": agg.start_timestamp,
                                "value": aggregate_value(&agg, aggregate.as_deref()),
                                "count": agg.count,
                                "min": agg.min,
                                "max": agg.max,
                                "sum": agg.sum,
                            })]
                        }
                        Err(e) => {
                            tracing::warn!(
                                "Aggregate query failed for {}/{}: {}",
                                device_source_id,
                                metric_name,
                                e
                            );
                            vec![]
                        }
                    };
                    (metric_name, json!(points), 1)
                }
            })
            .collect();

        let results = futures::future::join_all(aggregate_futures).await;
        // [alloc] counts derived by reference FIRST, then the JSON values
        // are MOVED into the data map — the old shape deep-cloned every
        // points array (whole series in compress mode) per request.
        let counts: HashMap<String, usize> =
            results.iter().map(|(k, _, c)| (k.clone(), *c)).collect();
        let data: HashMap<String, serde_json::Value> =
            results.into_iter().map(|(k, v, _)| (k, v)).collect();
        (data, counts, None, Vec::new())
    } else if compress {
        // AI compression mode: lossless adaptive series (kept/fluctuated)
        // Query all data points without limit, then compress
        let compress_futures: Vec<_> = target_metrics
            .iter()
            .map(|metric_name| {
                let telemetry = state.devices.telemetry.clone();
                let device_source_id = device_source_id.clone();
                let metric_name = metric_name.clone();
                let semaphore = state.telemetry_query_semaphore.clone();
                async move {
                    let _permit = match semaphore.acquire().await {
                        Ok(p) => p,
                        Err(e) => {
                            tracing::warn!(
                                "telemetry semaphore acquire failed for {}: {}",
                                metric_name,
                                e
                            );
                            return (metric_name, json!(null), 0);
                        }
                    };

                    // Use inner_store() to query raw storage DataPoints (serde_json::Value)
                    // directly, avoiding MetricValue→serde_json::Value round-trip conversion.
                    // Cap points per metric so compress=true cannot exhaust memory.
                    let store = telemetry.inner_store();
                    match store
                        .query_range(
                            &device_source_id,
                            &metric_name,
                            start,
                            end,
                            Some(MAX_COMPRESS_POINTS_PER_METRIC),
                        )
                        .await
                    {
                        Ok(result) => {
                            let total = result.total_count.unwrap_or(result.points.len());
                            let compressed = neomind_storage::compress_series_adaptive(
                                &result.points,
                                &device_source_id,
                                &metric_name,
                            );
                            (metric_name, compressed, total)
                        }
                        Err(e) => {
                            tracing::warn!(
                                "Telemetry query failed for {}/{}: {}",
                                device_source_id,
                                metric_name,
                                e
                            );
                            (metric_name, json!(null), 0)
                        }
                    }
                }
            })
            .collect();

        let results = futures::future::join_all(compress_futures).await;
        // [alloc] counts derived by reference FIRST, then the JSON values
        // are MOVED into the data map — the old shape deep-cloned every
        // points array (whole series in compress mode) per request.
        let counts: HashMap<String, usize> =
            results.iter().map(|(k, _, c)| (k.clone(), *c)).collect();
        let data: HashMap<String, serde_json::Value> =
            results.into_iter().map(|(k, v, _)| (k, v)).collect();
        (data, counts, None, Vec::new())
    } else {
        // Raw queries - run concurrently with pagination support
        let query_futures: Vec<_> = target_metrics
            .iter()
            .map(|metric_name| {
                let telemetry = state.devices.telemetry.clone();
                let device_service = state.devices.service.clone();
                let device_source_id = device_source_id.clone();
                let device_id_for_service = device_id.clone();
                let metric_name = metric_name.clone();
                let semaphore = state.telemetry_query_semaphore.clone();
                let cursor_ts = cursor;
                async move {
                    let _permit = match semaphore.acquire().await {
                        Ok(p) => p,
                        Err(e) => {
                            tracing::warn!(
                                "telemetry semaphore acquire failed for {}: {}",
                                metric_name,
                                e
                            );
                            return (metric_name, json!([]), 0, None::<i64>);
                        }
                    };

                    // Cursor-based pagination: use cursor as the scan end for O(1) seek.
                    // [boundary fix] The cursor is the OLDEST point of the previous page;
                    // the storage range is INCLUSIVE, so scanning to `ct` re-fetches
                    // that exact point — every page boundary was returned twice (chart
                    // duplicates, inflated counts). Start the scan at ct but filter to
                    // strictly-older points afterwards (the filter also keeps this correct
                    // if fetch_limit ever truncates the start).
                    // [cursor bound] The cursor is the UPPER bound of the next
                    // page, not its start: storage scans newest-first within
                    // [start, end], so passing ct as `start` while `end` stayed
                    // at now returned only points >= ct — every one of which the
                    // strictly-older filter then dropped, yielding an EMPTY page
                    // and a premature "end of data". (The pre-fix code had the
                    // mirror-image bug: an inclusive boundary that looped.) With
                    // the cursor as `end`, the reverse scan hands back the newest
                    // points older than ct; the < ct filter trims the boundary row.
                    //
                    // Offset path: push the real offset into storage (same as
                    // GET /api/telemetry). Never invent a 1Hz estimated time
                    // window for deep offsets — sparse metrics (image_data /
                    // PIR) are far below 1 Hz, so that shortcut returned empty
                    // pages while pagination.total stayed large (T4: offset≥110).
                    let (effective_start, effective_end, effective_offset) =
                        resolve_device_telemetry_window(start, end, offset, cursor_ts);

                    // Fast path: server-side bucketed downsampling for chart rendering.
                    // When no pagination (cursor/offset) and bucketed=true, use a single
                    // storage scan that returns at most `limit` evenly-spaced points.
                    if bucketed && cursor_ts.is_none() && effective_offset == 0 {
                        let (pts, total) = match telemetry
                            .query_bucketed(&device_source_id, &metric_name, start, end, limit)
                            .await
                        {
                            Ok((pts, total)) => (pts, total),
                            Err(e) => {
                                tracing::warn!(
                                    "query_bucketed failed for {}/{}: {}",
                                    device_source_id,
                                    metric_name,
                                    e
                                );
                                (Vec::new(), None)
                            }
                        };
                        let data: Vec<_> = pts
                            .into_iter()
                            .map(|p| {
                                json!({
                                    "timestamp": p.timestamp,
                                    "value": metric_value_to_json(&p.value),
                                })
                            })
                            .collect();
                        return (
                            metric_name,
                            json!(data),
                            total.unwrap_or(data.len()),
                            None::<i64>,
                        );
                    }

                    // Cursor mode over-fetches so the exclusive-boundary filter
                    // still yields a full page. Offset mode asks storage for
                    // exactly one page — skip happens in query_range_rev.
                    let fetch_limit = if cursor_ts.is_some() {
                        limit.saturating_mul(2).max(100)
                    } else {
                        limit
                    };
                    let (points, total) = match device_service
                        .query_telemetry(
                            &device_id_for_service,
                            &metric_name,
                            Some(effective_start),
                            Some(effective_end),
                            Some(fetch_limit),
                            // Cursor path applies the exclusive filter in memory
                            // (offset stays 0). Offset path is storage-side.
                            if cursor_ts.is_some() {
                                0
                            } else {
                                effective_offset
                            },
                        )
                        .await
                    {
                        Ok((all_points, range_total)) => {
                            // DB returns points in timestamp-asc order.
                            // For "newest first" pagination, reverse.
                            // Cursor mode: drop points at-or-after the cursor (the boundary
                            // point was already returned as the previous page's oldest).
                            // `range_total` is the exact count in the scanned window, not
                            // `all_points.len()` (that length is capped by fetch_limit).
                            let boundary = cursor_ts
                                .map(|ct| {
                                    let ct_key = (neomind_storage::timestamp_sort_key(ct), ct);
                                    all_points
                                        .iter()
                                        .filter(|(ts, _)| {
                                            (neomind_storage::timestamp_sort_key(*ts), *ts)
                                                >= ct_key
                                        })
                                        .count()
                                })
                                .unwrap_or(0);
                            let total = range_total.saturating_sub(boundary);
                            let paginated: Vec<_> = all_points
                                .into_iter()
                                .filter(|(ts, _)| {
                                    cursor_ts.is_none_or(|ct| {
                                        (neomind_storage::timestamp_sort_key(*ts), *ts)
                                            < (neomind_storage::timestamp_sort_key(ct), ct)
                                    })
                                })
                                .rev() // newest first without sorting
                                .take(limit)
                                .map(|(timestamp, value)| {
                                    json!({
                                        "timestamp": timestamp,
                                        "value": metric_value_to_json(&value),
                                    })
                                })
                                .collect();
                            (paginated, total)
                        }
                        Err(e) => {
                            tracing::debug!(
                                "query_telemetry failed for {}/{}: {}, trying direct fallback",
                                device_id_for_service,
                                metric_name,
                                e
                            );
                            // Fallback: storage newest-first page via query_with_limit
                            // (ASC after reverse). Same offset semantics as the primary path.
                            let storage_offset = if cursor_ts.is_some() {
                                0
                            } else {
                                effective_offset
                            };
                            match telemetry
                                .query_with_limit(
                                    &device_source_id,
                                    &metric_name,
                                    effective_start,
                                    effective_end,
                                    Some(fetch_limit),
                                    storage_offset,
                                )
                                .await
                            {
                                Ok((all_points, total_from_db)) => {
                                    let boundary = cursor_ts
                                        .map(|ct| {
                                            let ct_key =
                                                (neomind_storage::timestamp_sort_key(ct), ct);
                                            all_points
                                                .iter()
                                                .filter(|p| {
                                                    (
                                                        neomind_storage::timestamp_sort_key(
                                                            p.timestamp,
                                                        ),
                                                        p.timestamp,
                                                    ) >= ct_key
                                                })
                                                .count()
                                        })
                                        .unwrap_or(0);
                                    let total = total_from_db
                                        .unwrap_or(all_points.len())
                                        .saturating_sub(boundary);
                                    // DB returns points in timestamp-asc order.
                                    // Reverse for "newest first" without O(n log n) sort.
                                    // Same cursor boundary filter as the primary path.
                                    let paginated: Vec<_> = all_points
                                        .into_iter()
                                        .filter(|p| {
                                            cursor_ts.is_none_or(|ct| {
                                                (
                                                    neomind_storage::timestamp_sort_key(
                                                        p.timestamp,
                                                    ),
                                                    p.timestamp,
                                                ) < (neomind_storage::timestamp_sort_key(ct), ct)
                                            })
                                        })
                                        .rev()
                                        .take(limit)
                                        .map(|p| {
                                            json!({
                                                "timestamp": p.timestamp,
                                                "value": metric_value_to_json(&p.value),
                                            })
                                        })
                                        .collect();
                                    (paginated, total)
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        "Telemetry query failed for {}/{}: {}",
                                        device_source_id,
                                        metric_name,
                                        e
                                    );
                                    (vec![], 0)
                                }
                            }
                        }
                    };

                    // Extract next_cursor from the oldest point in the page
                    // (smallest timestamp). A full page is NOT "more data"
                    // when `total` says every point in the window was delivered
                    // — `points.len() >= limit` alone emits a cursor for an
                    // exactly-full last page and the client probes an empty one.
                    let has_more =
                        telemetry_page_has_more(points.len(), limit, total, effective_offset);
                    let next_cursor = if has_more {
                        points
                            .last()
                            .as_ref()
                            .and_then(|p| p.get("timestamp").and_then(|t| t.as_i64()))
                    } else {
                        None
                    };
                    (metric_name, json!(points), total, next_cursor)
                }
            })
            .collect();

        let results = futures::future::join_all(query_futures).await;
        // [alloc] same move-not-borrow discipline: derive per-metric stats by
        // ref first — the multi-metric pagination contract exposes them.
        let counts: HashMap<String, usize> =
            results.iter().map(|(k, _, c, _)| (k.clone(), *c)).collect();
        let per_metric_stats: Vec<(String, usize, Option<i64>)> = results
            .iter()
            .map(|(k, _, c, nc)| (k.clone(), *c, *nc))
            .collect();
        let next_cursor: Option<i64> = results.first().and_then(|(_, _, _, nc)| *nc);
        let data: HashMap<String, serde_json::Value> =
            results.into_iter().map(|(k, v, _, _)| (k, v)).collect();
        (data, counts, next_cursor, per_metric_stats)
    };

    let (telemetry_data, total_counts, next_cursor, per_metric_stats) = bundle;

    let latest_timestamp: Option<i64> = if aggregate.is_none() {
        if let Some(m) = single_metric {
            let is_empty = telemetry_data
                .get(m)
                .and_then(|v| v.as_array())
                .is_some_and(|a| a.is_empty());
            if is_empty {
                state
                    .devices
                    .telemetry
                    .latest(&device_source_id, m)
                    .await
                    .ok()
                    .flatten()
                    .map(|p| p.timestamp)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    ok(json!({
        "device_id": device_id,
        "metrics": target_metrics,
        "data": telemetry_data,
        "start": start,
        "end": end,
        "aggregated": aggregate.is_some(),
        "latest_timestamp": latest_timestamp,
        "pagination": build_pagination(
            single_metric,
            offset,
            limit,
            single_metric
                .map(|m| vec![(
                    m.to_string(),
                    total_counts.get(m).copied().unwrap_or(0),
                    next_cursor,
                )])
                .unwrap_or(per_metric_stats),
        ),
    }))
}

/// Resolve the storage window + offset for device telemetry pagination.
///
/// - Cursor: upper-bound the scan at the previous page's oldest ts; offset 0.
/// - Offset: keep the caller's `[start, end]` and real offset — never invent a
///   1Hz estimated sub-window (that emptied sparse pages past offset 100).
pub(crate) fn resolve_device_telemetry_window(
    start: i64,
    end: i64,
    offset: usize,
    cursor: Option<i64>,
) -> (i64, i64, usize) {
    if let Some(ct) = cursor {
        (start, ct, 0)
    } else {
        (start, end, offset)
    }
}

/// Another page exists only when this page filled `limit` AND the window
/// still has points past `offset + page_len`. An exactly-full last page
/// (`available == offset + page_len`) is the end.
pub(crate) fn telemetry_page_has_more(
    page_len: usize,
    limit: usize,
    available: usize,
    offset: usize,
) -> bool {
    page_len >= limit && available > offset.saturating_add(page_len)
}

/// Pagination block per the multi-metric contract (2026-11-10 round):
///
/// - SINGLE-metric query: `total` = that metric's total and `next_cursor` =
///   its cursor — unchanged semantics.
/// - MULTI-metric query: metrics paginate INDEPENDENTLY, so a single
///   top-level `total`/`next_cursor` cannot represent them (the old code
///   returned the FIRST metric's count as `total` — for a device whose
///   first template metric is empty that read as `total: 0` next to a page
///   full of data, and `next_cursor: null` suggested "no more pages" for
///   metrics that had more). Both fields are OMITTED (unknown, never
///   guessed) and `per_metric` carries each metric's `{total, next_cursor}`
///   — already computed by the query loop, zero extra work. Callers that
///   need precise paging should query one metric at a time.
pub(crate) fn build_pagination(
    metric_filter: Option<&str>,
    offset: usize,
    limit: usize,
    per_metric_stats: Vec<(String, usize, Option<i64>)>,
) -> serde_json::Value {
    let mut pagination = serde_json::Map::new();
    pagination.insert("offset".to_string(), json!(offset));
    pagination.insert("limit".to_string(), json!(limit));
    match metric_filter {
        Some(m) => {
            // Single metric: authoritative total + cursor for it.
            let stats = per_metric_stats
                .iter()
                .find(|(k, _, _)| k == m)
                .cloned()
                .unwrap_or_else(|| (m.to_string(), 0, None));
            pagination.insert("total".to_string(), json!(stats.1));
            // The cursor key is ALWAYS present for single-metric queries —
            // `null` on the last page — matching the pre-2026-11-10 shape
            // byte-for-byte (field presence is part of the compatibility
            // contract; omitting the key would be a silent breaking change).
            pagination.insert(
                "next_cursor".to_string(),
                stats.2.map(|c| json!(c)).unwrap_or(serde_json::Value::Null),
            );
        }
        None => {
            // Multi-metric: omit the meaningless single total/cursor; expose
            // per-metric stats instead.
            let map: serde_json::Map<String, serde_json::Value> = per_metric_stats
                .into_iter()
                .map(|(k, total, cur)| {
                    let mut v = serde_json::Map::new();
                    v.insert("total".to_string(), json!(total));
                    if let Some(c) = cur {
                        v.insert("next_cursor".to_string(), json!(c));
                    }
                    (k, serde_json::Value::Object(v))
                })
                .collect();
            pagination.insert("per_metric".to_string(), serde_json::Value::Object(map));
        }
    }
    serde_json::Value::Object(pagination)
}

/// Get aggregated device telemetry data (current values and statistics).
///
/// GET /api/devices/:id/telemetry/summary
///
/// Returns summary statistics for all device metrics over a time range.
#[utoipa::path(
    get,
    path = "/api/devices/{id}/telemetry/summary",
    tag = "telemetry",
    params(
        ("id" = String, Path, description = "Device id"),
        ("hours" = Option<i64>, Query, description = "Summary window in hours (default 24)"),
    ),
    responses(
        (status = 200, description = "Per-metric summary {current, avg, min, max, count}"),
        (status = 404, description = "Unknown device"),
    )
)]
pub async fn get_device_telemetry_summary_handler(
    State(state): State<ServerState>,
    Path(device_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> HandlerResult<serde_json::Value> {
    // Default to last 24 hours (timestamps in seconds), clamped to 1..=720h
    let end = chrono::Utc::now().timestamp();
    let start = params
        .get("hours")
        .and_then(|s| s.parse::<i64>().ok())
        .map(|h| {
            let clamped = h.clamp(1, 30 * 24);
            end.saturating_sub(clamped.saturating_mul(3600))
        })
        .unwrap_or_else(|| end.saturating_sub(86400));

    // Unified source_id for storage queries
    let device_source_id = format!("device:{}", device_id);

    // [existence contract] Same 404 rule as the telemetry + detail
    // endpoints (see the main handler's gate).
    let allow_deleted_history = params
        .get("history")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);
    if !allow_deleted_history {
        let probe = state
            .devices
            .service
            .get_device_with_template(&device_id)
            .await;
        if let Err(ref e) = probe
            && matches!(
                e,
                neomind_devices::DeviceError::NotFoundStr(_)
                    | neomind_devices::DeviceError::NotFound(_)
            )
        {
            return Err(ErrorResponse::not_found("Device"));
        }
    }

    // Get device template to find available metrics
    // Also include virtual metrics from transforms
    let (mut template_metrics, use_raw): (Vec<String>, bool) = match state
        .devices
        .service
        .get_device_with_template(&device_id)
        .await
    {
        Ok((_, template)) => {
            if template.metrics.is_empty() {
                // Device has no defined metrics - query actual metrics from storage
                match state
                    .devices
                    .telemetry
                    .list_metrics(&device_source_id)
                    .await
                {
                    Ok(metrics) if !metrics.is_empty() => (metrics, true),
                    _ => (vec!["_raw".to_string()], true),
                }
            } else {
                (
                    template.metrics.iter().map(|m| m.name.clone()).collect(),
                    false,
                )
            }
        }
        Err(_) => {
            // Device not found - try actual metrics from storage
            match state
                .devices
                .telemetry
                .list_metrics(&device_source_id)
                .await
            {
                Ok(metrics) if !metrics.is_empty() => (metrics, true),
                _ => (vec!["_raw".to_string()], true),
            }
        }
    };

    // Get all metrics from storage to identify virtual metrics
    // True virtual metrics = Transform-generated (start with transform., virtual., computed., derived.)
    // Auto-extracted metrics = have dot notation like values.battery - exclude these
    let mut non_template_runtime_metrics: Vec<String> = Vec::new();
    let mut virtual_metrics_set: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    // Transform-generated metric namespaces (with dot notation)
    let transform_namespaces = get_transform_namespaces();

    if let Ok(all_storage_metrics) = state
        .devices
        .telemetry
        .list_metrics(&device_source_id)
        .await
    {
        // Get template metric names for comparison
        let template_metric_names: std::collections::HashSet<String> = template_metrics
            .iter()
            .filter(|m| **m != "_raw")
            .cloned()
            .collect();

        // [log spam] These dump full metric lists on EVERY summary request
        // — info-level turned routine polling into log noise; the comment
        // always said "Debug".
        tracing::debug!(
            "Device {} storage metrics: {:?}",
            device_id,
            all_storage_metrics
        );
        tracing::debug!(
            "Device {} template metrics: {:?}",
            device_id,
            template_metric_names
        );

        // Include non-template metrics stored on the device: transform namespaces
        // (transform.*, virtual.*, ...), container sub-metrics (values.*), and
        // runtime / AI-written free-named metrics so Dashboard & Summary stay
        // consistent with GET /api/devices/:id/telemetry and /current.
        for metric in all_storage_metrics {
            if metric != "_raw" && !template_metric_names.contains(&metric) {
                let is_transform_metric =
                    transform_namespaces.iter().any(|p| metric.starts_with(p));
                let is_sub_metric = template_metric_names
                    .iter()
                    .any(|t| metric.starts_with(&format!("{}.", t)));

                if is_transform_metric || is_sub_metric {
                    virtual_metrics_set.insert(metric.clone());
                } else {
                    non_template_runtime_metrics.push(metric.clone());
                }
                if !template_metrics.contains(&metric) {
                    template_metrics.push(metric);
                }
            }
        }

        tracing::info!(
            "Device {} virtual metrics: {:?}",
            device_id,
            virtual_metrics_set
        );
    }

    // Build metric info with `(display_name, unit, data_type, is_virtual, is_template)`
    let mut metric_info_map: std::collections::HashMap<
        String,
        (String, String, String, bool, bool),
    > = std::collections::HashMap::new();

    if use_raw {
        // Raw mode - `_raw` is raw payload JSON; stored free-named metrics keep their own names/units.
        for metric in &template_metrics {
            if metric == "_raw" {
                metric_info_map.insert(
                    metric.clone(),
                    (
                        "Raw Payload Data".to_string(),
                        "JSON".to_string(),
                        "string".to_string(),
                        false,
                        false,
                    ),
                );
            } else {
                let is_virtual = transform_namespaces.iter().any(|p| metric.starts_with(p));
                metric_info_map.insert(
                    metric.clone(),
                    (
                        metric.clone(),
                        "-".to_string(),
                        "string".to_string(),
                        is_virtual,
                        false,
                    ),
                );
            }
        }
    } else {
        // Template mode - add template metrics
        if let Ok((_, template)) = state
            .devices
            .service
            .get_device_with_template(&device_id)
            .await
        {
            for m in &template.metrics {
                let data_type_str = match m.data_type {
                    neomind_devices::mdl::MetricDataType::Integer => "integer".to_string(),
                    neomind_devices::mdl::MetricDataType::Float => "float".to_string(),
                    neomind_devices::mdl::MetricDataType::String => "string".to_string(),
                    neomind_devices::mdl::MetricDataType::Boolean => "boolean".to_string(),
                    neomind_devices::mdl::MetricDataType::Binary => "binary".to_string(),
                    neomind_devices::mdl::MetricDataType::Enum { .. } => "enum".to_string(),
                    neomind_devices::mdl::MetricDataType::Array { .. } => "array".to_string(),
                };
                metric_info_map.insert(
                    m.name.clone(),
                    (
                        m.display_name.clone(),
                        m.unit.clone(),
                        data_type_str,
                        false,
                        true,
                    ),
                );
            }
        }
    }

    // Add virtual metrics with is_virtual=true flag
    for virtual_metric in &virtual_metrics_set {
        if !metric_info_map.contains_key(virtual_metric) {
            metric_info_map.insert(
                virtual_metric.clone(),
                (
                    virtual_metric.clone(),
                    "-".to_string(),
                    "float".to_string(),
                    true,
                    false,
                ),
            );
        }
    }

    // Add runtime / AI-written free-named metrics (provenance is enriched in build_summary_entry)
    for runtime_metric in &non_template_runtime_metrics {
        if !metric_info_map.contains_key(runtime_metric) {
            metric_info_map.insert(
                runtime_metric.clone(),
                (
                    runtime_metric.clone(),
                    "-".to_string(),
                    "string".to_string(),
                    false,
                    false,
                ),
            );
        }
    }

    let mut metric_info: Vec<_> = metric_info_map.into_iter().collect();
    if metric_info.len() > MAX_METRICS_PER_REQUEST {
        metric_info.sort_by(|a, b| a.0.cmp(&b.0));
        metric_info.truncate(MAX_METRICS_PER_REQUEST);
    }

    let _summary_data: HashMap<String, serde_json::Value> = HashMap::new();

    // [fan-out] Per-metric work runs CONCURRENTLY: the sequential loop did
    // 2N redb round-trips (aggregate + latest) — N×2×latency on every
    // summary request. latest() stays per metric (it piggybacks the
    // aggregate result branch below). Bounded by telemetry_query_semaphore.
    let metric_futures: Vec<_> = metric_info
        .iter()
        .map(|(metric_name, info)| {
            let state = state.clone();
            let device_source_id = device_source_id.clone();
            let metric_name = metric_name.clone();
            let info = info.clone();
            let device_id = device_id.clone();
            let semaphore = state.telemetry_query_semaphore.clone();
            async move {
                let _permit = match semaphore.acquire().await {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::warn!(
                            "telemetry semaphore acquire failed for summary metric {}: {}",
                            metric_name,
                            e
                        );
                        return (metric_name, None);
                    }
                };
                let entry = build_summary_entry(
                    &state,
                    &device_source_id,
                    &device_id,
                    &metric_name,
                    &info,
                    start,
                    end,
                )
                .await;
                (metric_name, entry)
            }
        })
        .collect();
    let summary_data: HashMap<String, serde_json::Value> =
        futures::future::join_all(metric_futures)
            .await
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k, v)))
            .collect();

    ok(json!({
        "device_id": device_id,
        "summary": summary_data,
        "start": start,
        "end": end,
    }))
}

/// Select the aggregate the caller asked for as the primary `value`.
/// `requested` is validated upstream (one of avg/min/max/sum/last, default avg).
/// Non-numeric windows (e.g. all-string metrics) yield null for the numeric
/// fns — the caller still has `count` and the other fields to tell "no data"
/// from "not numeric".
fn aggregate_value(
    agg: &neomind_devices::telemetry::AggregatedData,
    requested: Option<&str>,
) -> serde_json::Value {
    match requested {
        Some("min") => json!(agg.min),
        Some("max") => json!(agg.max),
        Some("sum") => json!(agg.sum),
        Some("last") => match &agg.last {
            Some(v) => metric_value_to_json(v),
            None => json!(null),
        },
        _ => json!(agg.avg),
    }
}

/// Convert MetricValue to JSON.
fn metric_value_to_json(value: &neomind_devices::MetricValue) -> serde_json::Value {
    use neomind_devices::MetricValue;
    match value {
        MetricValue::Float(v) => json!(v),
        MetricValue::Integer(v) => json!(v),
        MetricValue::String(v) => {
            // Try to parse as JSON first (for stored JSON objects like _raw data)
            if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(v) {
                json_val
            } else {
                json!(v)
            }
        }
        MetricValue::Boolean(v) => json!(v),
        // Return binary data as base64 string for frontend to detect images
        MetricValue::Binary(v) => json!(STANDARD.encode(v)),
        MetricValue::Array(arr) => {
            let json_arr: Vec<serde_json::Value> = arr
                .iter()
                .map(|v| match v {
                    MetricValue::Float(f) => json!(*f),
                    MetricValue::Integer(i) => json!(*i),
                    MetricValue::String(s) => json!(s),
                    MetricValue::Boolean(b) => json!(*b),
                    MetricValue::Null => json!(null),
                    MetricValue::Array(_) | MetricValue::Binary(_) => json!(null),
                })
                .collect();
            json!(json_arr)
        }
        MetricValue::Null => json!(null),
    }
}

/// Get command history for a device.
///
/// GET /api/devices/:id/commands
///
/// Query parameters:
/// - limit: maximum number of commands to return (default: 50)
#[utoipa::path(
    get,
    path = "/api/devices/{id}/commands",
    tag = "telemetry",
    params(
        ("id" = String, Path, description = "Device id"),
    ),
    responses(
        (status = 200, description = "Command history for a device"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_device_command_history_handler(
    State(state): State<ServerState>,
    Path(device_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> HandlerResult<serde_json::Value> {
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 500);

    // Get command history from DeviceService
    let commands = state
        .devices
        .service
        .get_command_history(&device_id, Some(limit))
        .await;

    // Convert CommandHistoryRecord to JSON
    let commands_json: Vec<serde_json::Value> = commands
        .into_iter()
        .map(|cmd| {
            json!({
                "command_id": cmd.command_id,
                "command_name": cmd.command_name,
                "parameters": cmd.parameters,
                "status": match cmd.status {
                    neomind_devices::CommandStatus::Pending => "pending",
                    neomind_devices::CommandStatus::Executing => "executing",
                    neomind_devices::CommandStatus::Success => "success",
                    neomind_devices::CommandStatus::Failed => "failed",
                    neomind_devices::CommandStatus::Timeout => "timeout",
                },
                "result": cmd.result,
                "error": cmd.error,
                "created_at": cmd.created_at,
                "completed_at": cmd.completed_at,
            })
        })
        .collect();

    ok(json!({
        "device_id": device_id,
        "commands": commands_json,
        "count": commands_json.len(),
    }))
}

/// Debug endpoint: List all metrics in storage for a device.
///
/// GET /api/devices/:id/metrics/list
///
/// This endpoint directly queries the time series storage to see what metrics
/// exist for a device, bypassing the device service and template logic.
pub async fn list_device_metrics_debug_handler(
    State(state): State<ServerState>,
    Path(device_id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    // Unified source_id for storage queries
    let device_source_id = format!("device:{}", device_id);

    // Query all metrics for this device from storage
    let metrics = state
        .devices
        .telemetry
        .list_metrics(&device_source_id)
        .await
        .unwrap_or_default();

    // For each metric, get the latest data point
    let mut metric_info = serde_json::Map::new();
    for metric in &metrics {
        if let Ok(Some(point)) = state
            .devices
            .telemetry
            .latest(&device_source_id, metric)
            .await
        {
            metric_info.insert(
                metric.clone(),
                json!({
                    "latest_timestamp": point.timestamp,
                    "latest_value": point.value,
                    "quality": point.quality,
                }),
            );
        } else {
            metric_info.insert(
                metric.clone(),
                json!({
                    "latest_timestamp": null,
                    "latest_value": null,
                }),
            );
        }
    }

    ok(json!({
        "device_id": device_id,
        "metrics_count": metrics.len(),
        "metrics": metrics,
        "latest_values": metric_info,
    }))
}

/// Debug endpoint: Analyze time series data timestamps for a device/metric.
///
/// GET /api/devices/:id/metrics/analyze?metric=values.battery
///
/// This endpoint directly queries the time series storage to analyze
/// the actual timestamps stored in the database, helping identify data gaps.
pub async fn analyze_metric_timestamps_handler(
    State(state): State<ServerState>,
    Path(device_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> HandlerResult<serde_json::Value> {
    // Unified source_id for storage queries
    let device_source_id = format!("device:{}", device_id);

    let metric = if let Some(m) = params.get("metric") {
        m.clone()
    } else {
        // Try to guess the metric name
        match state
            .devices
            .telemetry
            .list_metrics(&device_source_id)
            .await
        {
            Ok(m) if !m.is_empty() => m[0].clone(),
            _ => "_raw".to_string(),
        }
    };

    // Get current time for comparison (timestamps in seconds)
    let now = chrono::Utc::now().timestamp();

    // Query all data for this metric (wide time range)
    let start = now - 86400 * 2; // 2 days in seconds
    let end = now + 60; // 1 minute in future in seconds

    let points = state
        .devices
        .telemetry
        .query(&device_source_id, &metric, start, end)
        .await
        .unwrap_or_default();

    if points.is_empty() {
        return ok(json!({
            "device_id": device_id,
            "metric": metric,
            "error": "No data points found",
        }));
    }

    // Extract and sort timestamps chronologically across sec/ms bands
    let mut timestamps: Vec<i64> = points.iter().map(|p| p.timestamp).collect();
    timestamps.sort_by_key(|ts| (neomind_storage::timestamp_sort_key(*ts), *ts));

    // Safe: we already checked points is not empty, so timestamps has at least one element
    let oldest = timestamps.first().expect("timestamps should not be empty");
    let newest = timestamps.last().expect("timestamps should not be empty");
    let count = timestamps.len();

    // Calculate gaps in seconds
    let mut gaps = Vec::new();
    let mut largest_gap_seconds = 0i64;
    for i in 1..timestamps.len() {
        let gap = neomind_storage::timestamp_to_secs(timestamps[i])
            - neomind_storage::timestamp_to_secs(timestamps[i - 1]);
        if gap > largest_gap_seconds {
            largest_gap_seconds = gap;
        }
        // If gap > 30 minutes, consider it significant
        if gap > 1800 {
            gaps.push((timestamps[i - 1], timestamps[i], gap));
        }
    }

    // Convert timestamps to readable format
    let oldest_readable = neomind_storage::timestamp_to_datetime(*oldest)
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(|| "?".to_string());
    let newest_readable = neomind_storage::timestamp_to_datetime(*newest)
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(|| "?".to_string());

    let gap_from_now = now - neomind_storage::timestamp_to_secs(*newest);

    ok(json!({
        "device_id": device_id,
        "metric": metric,
        "analysis": {
            "total_points": count,
            "oldest_timestamp": oldest,
            "oldest_readable": oldest_readable,
            "newest_timestamp": newest,
            "newest_readable": newest_readable,
            "current_timestamp": now,
            "current_readable": chrono::Utc::now().to_rfc3339(),
            "gap_from_now_seconds": gap_from_now,
            "gap_from_now_hours": format!("{:.2}", gap_from_now as f64 / 3600.0),
            "largest_gap_seconds": largest_gap_seconds,
            "largest_gap_hours": format!("{:.2}", largest_gap_seconds as f64 / 3600.0),
        },
        "significant_gaps": {
            "count": gaps.len(),
            "gaps": gaps.iter().take(10).map(|(start, end, gap)| {
                json!({
                    "start": start,
                    "start_readable": neomind_storage::timestamp_to_datetime(*start).map(|d| d.to_rfc3339()).unwrap_or("?".to_string()),
                    "end": end,
                    "end_readable": neomind_storage::timestamp_to_datetime(*end).map(|d| d.to_rfc3339()).unwrap_or("?".to_string()),
                    "gap_seconds": gap,
                    "gap_minutes": gap / 60,
                })
            }).collect::<Vec<_>>(),
        },
        "sample_points": {
            "first_5": points.iter().take(5).map(|p| json!({
                "timestamp": p.timestamp,
                "readable": neomind_storage::timestamp_to_datetime(p.timestamp).map(|d| d.to_rfc3339()).unwrap_or("?".to_string()),
                "value": p.value,
            })).collect::<Vec<_>>(),
            "last_5": points.iter().skip(points.len().saturating_sub(5)).map(|p| json!({
                "timestamp": p.timestamp,
                "readable": neomind_storage::timestamp_to_datetime(p.timestamp).map(|d| d.to_rfc3339()).unwrap_or("?".to_string()),
                "value": p.value,
            })).collect::<Vec<_>>(),
        },
    }))
}

/// One summary entry: telemetry aggregate+latest, else DeviceService cache.
/// Returns None when neither source has data for the metric.
#[allow(clippy::too_many_arguments)]
async fn build_summary_entry(
    state: &ServerState,
    device_source_id: &str,
    device_id: &str,
    metric_name: &str,
    (display_name, unit, data_type, is_virtual, is_template): &(String, String, String, bool, bool),
    start: i64,
    end: i64,
) -> Option<serde_json::Value> {
    if let Ok(agg) = state
        .devices
        .telemetry
        .aggregate(device_source_id, metric_name, start, end)
        .await
    {
        let latest = state
            .devices
            .telemetry
            .latest(device_source_id, metric_name)
            .await
            .ok()
            .flatten();
        let provenance = latest
            .as_ref()
            .map(|p| super::metrics::extract_point_provenance(p.metadata.as_ref()))
            .unwrap_or_default();
        let effective_virtual = *is_virtual || (!*is_template && provenance.is_virtual());
        let effective_unit = if unit == "-" {
            provenance.unit.as_deref().unwrap_or(unit.as_str())
        } else {
            unit.as_str()
        };
        let effective_data_type = if !*is_template && provenance.is_virtual() {
            latest
                .as_ref()
                .map(|p| super::metrics::infer_metric_data_type(&p.value))
                .unwrap_or(data_type.as_str())
        } else {
            data_type.as_str()
        };
        let mut entry = json!({
            "display_name": display_name,
            "unit": effective_unit,
            "data_type": effective_data_type,
            "is_virtual": effective_virtual,
            "current": latest.as_ref().map(|p| metric_value_to_json(&p.value)),
            "current_timestamp": latest.map(|p| p.timestamp),
            "avg": agg.avg,
            "min": agg.min,
            "max": agg.max,
            "count": agg.count,
        });
        if let Some(ref src) = provenance.source {
            entry["source"] = json!(src);
        }
        if let Some(ref aid) = provenance.source_agent_id {
            entry["source_agent_id"] = json!(aid);
        }
        if let Some(ref aname) = provenance.source_agent_name {
            entry["source_agent_name"] = json!(aname);
        }
        Some(entry)
    } else if let Ok(current_values) = state.devices.service.get_current_metrics(device_id).await {
        current_values.get(metric_name).map(|val| {
            json!({
                "display_name": display_name,
                "unit": unit,
                "data_type": data_type,
                "is_virtual": is_virtual,
                "current": metric_value_to_json(val),
                "current_timestamp": chrono::Utc::now().timestamp(),
                "avg": null,
                "min": null,
                "max": null,
                "count": 0,
            })
        })
    } else {
        None
    }
}

#[cfg(test)]
mod aggregate_contract_tests {
    use super::*;

    fn sample_agg() -> neomind_devices::telemetry::AggregatedData {
        neomind_devices::telemetry::AggregatedData {
            start_timestamp: 1,
            end_timestamp: 2,
            count: 4,
            avg: Some(25.0),
            min: Some(10.0),
            max: Some(40.0),
            sum: Some(100.0),
            first: None,
            last: Some(neomind_devices::MetricValue::Float(31.5)),
        }
    }

    /// The P0: `value` must reflect the REQUESTED aggregate — it was
    /// hardcoded to avg, so ?aggregate=max returned the average.
    #[test]
    fn aggregate_value_reflects_requested_function() {
        let agg = sample_agg();
        assert_eq!(aggregate_value(&agg, None), json!(25.0), "default is avg");
        assert_eq!(aggregate_value(&agg, Some("avg")), json!(25.0));
        assert_eq!(aggregate_value(&agg, Some("min")), json!(10.0));
        assert_eq!(aggregate_value(&agg, Some("max")), json!(40.0));
        assert_eq!(aggregate_value(&agg, Some("sum")), json!(100.0));
        assert_eq!(aggregate_value(&agg, Some("last")), json!(31.5));
    }

    #[test]
    fn aggregate_value_null_on_non_numeric_window() {
        let mut agg = sample_agg();
        agg.avg = None;
        agg.min = None;
        agg.max = None;
        agg.sum = None;
        agg.last = None;
        assert_eq!(aggregate_value(&agg, Some("avg")), json!(null));
        assert_eq!(aggregate_value(&agg, Some("last")), json!(null));
    }
}

#[cfg(test)]
mod pagination_contract_tests {
    use super::{build_pagination, resolve_device_telemetry_window, telemetry_page_has_more};

    #[test]
    fn exact_full_page_has_no_more() {
        assert!(!telemetry_page_has_more(100, 100, 100, 0));
        assert!(telemetry_page_has_more(100, 100, 101, 0));
        assert!(!telemetry_page_has_more(40, 100, 40, 0));
        // offset 50 already consumed; 150 available and a full page means
        // nothing remains (50 + 100 == 150).
        assert!(!telemetry_page_has_more(100, 100, 150, 50));
        assert!(telemetry_page_has_more(100, 100, 151, 50));
    }

    /// Deep offset must keep the real time window — the old 1Hz estimate
    /// (`end - offset` seconds, offset forced to 0) emptied sparse series
    /// (image_data / PIR) once offset > 100.
    #[test]
    fn deep_offset_keeps_real_window_no_1hz_estimate() {
        let start = 1_700_000_000;
        let end = start + 30 * 86400;
        let (s, e, off) = resolve_device_telemetry_window(start, end, 110, None);
        assert_eq!((s, e, off), (start, end, 110));
        let (s2, e2, off2) = resolve_device_telemetry_window(start, end, 500, None);
        assert_eq!((s2, e2, off2), (start, end, 500));
        // Cursor still wins and zeroes offset.
        let (s3, e3, off3) = resolve_device_telemetry_window(start, end, 500, Some(end - 60));
        assert_eq!((s3, e3, off3), (start, end - 60, 0));
    }

    /// SINGLE-metric: authoritative total + cursor for the metric — the
    /// long-standing contract, unchanged.
    #[test]
    fn single_metric_keeps_total_and_cursor() {
        let p = build_pagination(
            Some("note"),
            0,
            100,
            vec![("note".to_string(), 400, Some(1_794_276_646))],
        );
        assert_eq!(p["total"], serde_json::json!(400));
        assert_eq!(p["next_cursor"], serde_json::json!(1_794_276_646));
        assert_eq!(p["offset"], serde_json::json!(0));
        assert_eq!(p["limit"], serde_json::json!(100));
        assert!(p.get("per_metric").is_none());
    }

    /// MULTI-metric: no single total/cursor is emitted (the old code
    /// returned the FIRST metric's count — for a device whose first
    /// template metric is empty that read as `total: 0` beside a full
    /// page, and `next_cursor: null` implied "no more pages" for metrics
    /// that had more). per_metric carries each metric's stats instead.
    #[test]
    fn multi_metric_omits_single_total_and_gives_per_metric() {
        let p = build_pagination(
            None,
            0,
            100,
            vec![
                ("values.devSn".to_string(), 0, None), // empty first template metric
                ("note".to_string(), 400, Some(1_794_276_646)),
            ],
        );
        // The misleading single fields are gone.
        assert!(p.get("total").is_none(), "no single total for multi-metric");
        assert!(
            p.get("next_cursor").is_none(),
            "no single cursor for multi-metric"
        );
        // Per-metric truth, including the empty one.
        assert_eq!(
            p["per_metric"]["values.devSn"]["total"],
            serde_json::json!(0)
        );
        assert!(
            p["per_metric"]["values.devSn"].get("next_cursor").is_none(),
            "no-cursor metrics omit the key"
        );
        assert_eq!(p["per_metric"]["note"]["total"], serde_json::json!(400));
        assert_eq!(
            p["per_metric"]["note"]["next_cursor"],
            serde_json::json!(1_794_276_646)
        );
    }

    /// The exact 2026-11-10 incident shape: empty first metric must NOT
    /// surface as a page-level total ever again.
    #[test]
    fn incident_shape_empty_first_metric_never_leaks_as_total() {
        let p = build_pagination(None, 0, 100, vec![("first.empty".to_string(), 0, None)]);
        assert!(p.get("total").is_none());
        assert_eq!(
            p["per_metric"]["first.empty"]["total"],
            serde_json::json!(0)
        );
    }

    /// Single-metric last page: cursor PRESENT as explicit null (the "stop
    /// without probing" termination signal) — field presence matches the
    /// legacy response; omitting it would be a silent shape change.
    #[test]
    fn single_metric_last_page_keeps_null_cursor() {
        let p = build_pagination(
            Some("note"),
            300,
            100,
            vec![("note".to_string(), 400, None)],
        );
        assert_eq!(p["total"], serde_json::json!(400));
        assert!(p["next_cursor"].is_null(), "explicit null on the last page");
        assert!(
            p.get("next_cursor").is_some(),
            "key present for compatibility"
        );
    }

    #[test]
    fn parse_requested_metrics_supports_single_comma_dedup_and_rejects_empty() {
        use super::parse_requested_metrics;
        assert_eq!(parse_requested_metrics("temp_c").unwrap(), vec!["temp_c"]);
        assert_eq!(
            parse_requested_metrics(" vibration_mm_s , temp_c, vibration_mm_s ").unwrap(),
            vec!["vibration_mm_s", "temp_c"]
        );
        assert!(parse_requested_metrics("").is_err());
        assert!(parse_requested_metrics(" , , ").is_err());
    }
}
