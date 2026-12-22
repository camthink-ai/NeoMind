use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use serde_json::json;

/// Get current timezone setting
pub async fn get_timezone(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/settings/timezone").await?;
    Ok(CliResponse::success(data, "Timezone retrieved"))
}

/// List current system settings (timezone + data retention).
pub async fn list_settings(client: &ApiClient) -> Result<CliResponse> {
    let (tz_res, ret_res) = tokio::join!(
        client.get("/settings/timezone"),
        client.get("/settings/retention")
    );
    let msg = "System settings listed (use `neomind settings set-timezone` or `neomind settings set-retention` to update)";
    match (tz_res, ret_res) {
        (Ok(tz), Ok(ret)) => Ok(CliResponse::success(
            json!({ "timezone": tz, "retention": ret }),
            msg,
        )),
        (Ok(tz), Err(e)) => Ok(CliResponse::success(
            json!({ "timezone": tz, "retention_error": e.to_string() }),
            msg,
        )),
        (Err(e), Ok(ret)) => Ok(CliResponse::success(
            json!({ "timezone_error": e.to_string(), "retention": ret }),
            msg,
        )),
        (Err(e), Err(_)) => Err(e),
    }
}

/// Update timezone setting
pub async fn update_timezone(client: &ApiClient, timezone: &str) -> Result<CliResponse> {
    let body = json!({ "timezone": timezone });
    let data = client.put("/settings/timezone", &body).await?;
    Ok(CliResponse::success(data, "Timezone updated"))
}

/// List available timezones
pub async fn list_timezones(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/settings/timezones").await?;
    Ok(CliResponse::success(data, "Available timezones listed"))
}

/// Get data retention settings
pub async fn get_retention(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/settings/retention").await?;
    Ok(CliResponse::success(data, "Retention settings retrieved"))
}

/// Merge partial CLI updates against the existing `/settings/retention` config
/// so omitting `--enabled`, `--interval-hours`, or sibling retention limits
/// preserves existing values instead of silently disabling or clearing them.
pub fn merge_retention_update(
    existing: Option<&serde_json::Value>,
    enabled: Option<bool>,
    interval_hours: Option<u64>,
    default_retention: Option<u64>,
    image_retention: Option<u64>,
    system_metrics_retention: Option<u64>,
) -> Result<serde_json::Value> {
    merge_retention_update_with_quotas(
        existing,
        enabled,
        interval_hours,
        default_retention,
        image_retention,
        system_metrics_retention,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn merge_retention_update_with_quotas(
    existing: Option<&serde_json::Value>,
    enabled: Option<bool>,
    interval_hours: Option<u64>,
    default_retention: Option<u64>,
    image_retention: Option<u64>,
    system_metrics_retention: Option<u64>,
    max_images_mb: Option<u64>,
    max_telemetry_mb: Option<u64>,
    min_free_disk_percent: Option<u8>,
) -> Result<serde_json::Value> {
    if enabled.is_none()
        && interval_hours.is_none()
        && default_retention.is_none()
        && image_retention.is_none()
        && system_metrics_retention.is_none()
        && max_images_mb.is_none()
        && max_telemetry_mb.is_none()
        && min_free_disk_percent.is_none()
    {
        anyhow::bail!(
            "specify at least one flag (--enabled, --interval-hours, --default-retention, --image-retention, --system-metrics-retention, --max-images-mb, --max-telemetry-mb, or --min-free-disk-percent)"
        );
    }

    let ex = existing.and_then(|v| v.as_object());
    let merged_enabled = enabled
        .or_else(|| ex.and_then(|o| o.get("enabled").and_then(|v| v.as_bool())))
        .unwrap_or(true);
    let merged_interval = interval_hours
        .or_else(|| ex.and_then(|o| o.get("interval_hours").and_then(|v| v.as_u64())))
        .filter(|&h| h > 0)
        .unwrap_or(1);

    let mut body = json!({
        "enabled": merged_enabled,
        "interval_hours": merged_interval,
    });

    if let Some(r) = default_retention
        .or_else(|| ex.and_then(|o| o.get("default_retention").and_then(|v| v.as_u64())))
    {
        body["default_retention"] = json!(r);
    }
    if let Some(i) = image_retention
        .or_else(|| ex.and_then(|o| o.get("image_retention").and_then(|v| v.as_u64())))
    {
        body["image_retention"] = json!(i);
    }
    if let Some(sess) = ex.and_then(|o| o.get("session_retention_hours").and_then(|v| v.as_u64())) {
        body["session_retention_hours"] = json!(sess);
    }
    if let Some(s) = system_metrics_retention
        .or_else(|| ex.and_then(|o| o.get("system_metrics_retention").and_then(|v| v.as_u64())))
    {
        body["system_metrics_retention"] = json!(s);
    }
    if let Some(v) = max_images_mb {
        body["max_images_mb"] = if v == 0 {
            serde_json::Value::Null
        } else {
            json!(v)
        };
    }
    if let Some(v) = max_telemetry_mb {
        body["max_telemetry_mb"] = if v == 0 {
            serde_json::Value::Null
        } else {
            json!(v)
        };
    }
    if let Some(v) = min_free_disk_percent {
        body["min_free_disk_percent"] = if v == 0 {
            serde_json::Value::Null
        } else {
            json!(v)
        };
    }
    Ok(body)
}

/// Update data retention settings (partial update over existing config).
pub async fn update_retention(
    client: &ApiClient,
    enabled: Option<bool>,
    interval_hours: Option<u64>,
    default_retention: Option<u64>,
    image_retention: Option<u64>,
    system_metrics_retention: Option<u64>,
) -> Result<CliResponse> {
    update_retention_with_quotas(
        client,
        enabled,
        interval_hours,
        default_retention,
        image_retention,
        system_metrics_retention,
        None,
        None,
        None,
    )
    .await
}

/// Update data retention settings including optional storage quotas and disk watermark.
#[allow(clippy::too_many_arguments)]
pub async fn update_retention_with_quotas(
    client: &ApiClient,
    enabled: Option<bool>,
    interval_hours: Option<u64>,
    default_retention: Option<u64>,
    image_retention: Option<u64>,
    system_metrics_retention: Option<u64>,
    max_images_mb: Option<u64>,
    max_telemetry_mb: Option<u64>,
    min_free_disk_percent: Option<u8>,
) -> Result<CliResponse> {
    let existing = client.get("/settings/retention").await.ok();
    let body = merge_retention_update_with_quotas(
        existing.as_ref(),
        enabled,
        interval_hours,
        default_retention,
        image_retention,
        system_metrics_retention,
        max_images_mb,
        max_telemetry_mb,
        min_free_disk_percent,
    )?;
    let data = client.put("/settings/retention", &body).await?;
    Ok(CliResponse::success(data, "Retention settings updated"))
}

/// Trigger manual data cleanup
pub async fn trigger_cleanup(client: &ApiClient) -> Result<CliResponse> {
    let data = client.post_raw("/settings/retention/cleanup").await?;
    Ok(CliResponse::success(data, "Cleanup triggered"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_retention_partial_update_preserves_existing_fields() {
        let existing = json!({
            "enabled": true,
            "interval_hours": 2,
            "default_retention": 2160,
            "image_retention": 72,
            "session_retention_hours": 168,
            "system_metrics_retention": 336,
        });
        let merged = merge_retention_update(Some(&existing), None, None, Some(720), None, None)
            .expect("partial update");
        assert_eq!(merged["enabled"], true);
        assert_eq!(merged["interval_hours"], 2);
        assert_eq!(merged["default_retention"], 720);
        assert_eq!(merged["image_retention"], 72);
        assert_eq!(merged["session_retention_hours"], 168);
        assert_eq!(merged["system_metrics_retention"], 336);
    }

    #[test]
    fn merge_retention_can_explicitly_disable_and_rejects_all_none() {
        let existing = json!({
            "enabled": true,
            "interval_hours": 1,
            "default_retention": 720,
        });
        let disabled = merge_retention_update(Some(&existing), Some(false), None, None, None, None)
            .expect("disable update");
        assert_eq!(disabled["enabled"], false);
        assert_eq!(disabled["interval_hours"], 1);
        assert_eq!(disabled["default_retention"], 720);

        let err = merge_retention_update(Some(&existing), None, None, None, None, None)
            .expect_err("all-none must error");
        assert!(err.to_string().contains("specify at least one flag"));
    }

    #[test]
    fn merge_retention_with_quotas_sets_and_clears_caps() {
        let existing = json!({
            "enabled": true,
            "interval_hours": 1,
            "default_retention": 720,
            "max_images_mb": 2048,
            "min_free_disk_percent": 15,
        });
        let updated = merge_retention_update_with_quotas(
            Some(&existing),
            None,
            None,
            None,
            None,
            None,
            Some(0),
            Some(1024),
            Some(20),
        )
        .expect("quota update");
        assert_eq!(updated["max_images_mb"], serde_json::Value::Null);
        assert_eq!(updated["max_telemetry_mb"], 1024);
        assert_eq!(updated["min_free_disk_percent"], 20);
    }
}
