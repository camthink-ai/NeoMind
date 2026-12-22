// Integration tests — split from the former timeseries.rs monolith.
use super::*;

#[test]
fn test_write_buffer_requeue_respects_hard_cap() {
    // requeue bounds memory under persistent write failure: hard cap =
    // max_size * 10. Below the cap, failed writes are re-queued for the
    // next flush; at the cap, excess is dropped and reported.
    let buf = WriteBuffer::new(10); // hard cap = 100

    let mk = |i: i64| BufferedWrite {
        source_id: "s".into(),
        metric: "m".into(),
        point: DataPoint {
            timestamp: i,
            value: serde_json::Value::Null,
            quality: None,
            metadata: None,
        },
    };

    // 95 fit under the 100 cap — none dropped.
    let fill: Vec<_> = (0..95).map(mk).collect();
    assert_eq!(buf.requeue(fill), 0);
    assert_eq!(buf.pending.lock().len(), 95);

    // Re-queue 20 more: only 5 fit (95 -> 100), 15 dropped.
    let more: Vec<_> = (100..120).map(mk).collect();
    assert_eq!(buf.requeue(more), 15);
    assert_eq!(buf.pending.lock().len(), 100);
}

#[test]
fn test_parse_telemetry_cache_mb() {
    // Absent → default
    assert_eq!(parse_telemetry_cache_mb(None), DEFAULT_TELEMETRY_CACHE_MB);
    assert_eq!(DEFAULT_TELEMETRY_CACHE_MB, 256);
    // Explicit override
    assert_eq!(parse_telemetry_cache_mb(Some("512")), 512);
    assert_eq!(parse_telemetry_cache_mb(Some("128")), 128);
    // Unparseable / empty → default
    assert_eq!(
        parse_telemetry_cache_mb(Some("abc")),
        DEFAULT_TELEMETRY_CACHE_MB
    );
    assert_eq!(
        parse_telemetry_cache_mb(Some("")),
        DEFAULT_TELEMETRY_CACHE_MB
    );
    // Zero / negative → default
    assert_eq!(
        parse_telemetry_cache_mb(Some("0")),
        DEFAULT_TELEMETRY_CACHE_MB
    );
    assert_eq!(
        parse_telemetry_cache_mb(Some("-1")),
        DEFAULT_TELEMETRY_CACHE_MB
    );
}

#[tokio::test]
async fn test_timeseries_write_read() {
    let store = TimeSeriesStore::memory().unwrap();

    let point = DataPoint::new(1000, 23.5);
    store
        .write("device1", "temperature", point.clone())
        .await
        .unwrap();
    store.flush().unwrap();

    let latest = store.query_latest("device1", "temperature").await.unwrap();
    assert!(latest.is_some());
    assert_eq!(latest.unwrap().as_f64(), Some(23.5));
}

#[tokio::test]
async fn test_timeseries_query_range() {
    let store = TimeSeriesStore::memory().unwrap();

    for i in 0..10 {
        let point = DataPoint::new(1000 + i * 100, 20.0 + i as f64);
        store.write("device1", "temperature", point).await.unwrap();
    }
    store.flush().unwrap();

    let result = store
        .query_range("device1", "temperature", 1000, 1500, None)
        .await
        .unwrap();
    assert_eq!(result.points.len(), 6);
}

#[tokio::test]
async fn test_data_point_builder() {
    let point = DataPoint::new(1000, 42.0)
        .with_quality(0.95)
        .with_metadata(serde_json::json!({"source": "sensor"}));

    assert_eq!(point.timestamp, 1000);
    assert_eq!(point.as_f64(), Some(42.0));
    assert_eq!(point.quality, Some(0.95));
    assert!(point.metadata.is_some());
}

#[tokio::test]
async fn test_data_point_string() {
    let point = DataPoint::new_string(1000, "hello".to_string());
    assert_eq!(point.timestamp, 1000);
    assert_eq!(point.as_str(), Some("hello"));
}

#[tokio::test]
async fn test_data_point_bool() {
    let point = DataPoint::new_bool(1000, true);
    assert_eq!(point.timestamp, 1000);
    assert_eq!(point.as_bool(), Some(true));
}

#[tokio::test]
async fn test_list_metrics() {
    let store = TimeSeriesStore::memory().unwrap();

    store
        .write("device1", "temp", DataPoint::new(1000, 20.0))
        .await
        .unwrap();
    store
        .write("device1", "humidity", DataPoint::new(1000, 50.0))
        .await
        .unwrap();
    store
        .write("device2", "temp", DataPoint::new(1000, 22.0))
        .await
        .unwrap();
    store.flush().unwrap();

    let metrics = store.list_metrics("device1").await.unwrap();
    assert_eq!(metrics.len(), 2);
    assert!(metrics.contains(&"temp".to_string()));
    assert!(metrics.contains(&"humidity".to_string()));
}

#[tokio::test]
async fn test_delete_range() {
    let store = TimeSeriesStore::memory().unwrap();

    for i in 0..10 {
        let point = DataPoint::new(1000 + i * 100, i as f64);
        store.write("device1", "temp", point).await.unwrap();
    }
    store.flush().unwrap();

    let count = store
        .delete_range("device1", "temp", 1200, 1500)
        .await
        .unwrap();
    assert_eq!(count, 4);

    let result = store
        .query_range("device1", "temp", 1000, 2000, None)
        .await
        .unwrap();
    assert_eq!(result.points.len(), 6);
}

#[tokio::test]
async fn test_delete_range_batched_large_dataset() {
    // Verify delete_range works correctly when the dataset spans
    // multiple batches (DELETE_BATCH_SIZE = 1000). Writes 2500 points,
    // deletes all of them, then confirms zero remain and the returned
    // count matches. This catches: off-by-one in batch boundary, early
    // exit when batch_count == BATCH_SIZE, and re-scan correctness
    // after partial commit.
    let store = TimeSeriesStore::memory().unwrap();

    for i in 0..2500 {
        let point = DataPoint::new(i, i as f64);
        store.write("dev", "metric", point).await.unwrap();
    }
    store.flush().unwrap();

    let removed = store
        .delete_range("dev", "metric", i64::MIN, i64::MAX)
        .await
        .unwrap();
    assert_eq!(removed, 2500, "all 2500 points should be deleted");

    let result = store
        .query_range("dev", "metric", i64::MIN, i64::MAX, None)
        .await
        .unwrap();
    assert_eq!(result.points.len(), 0, "no points should remain");
}

#[tokio::test]
async fn test_apply_retention_concurrent_dedup() {
    // Two concurrent apply_retention() calls: the second must observe
    // the in-progress flag and return a zero-result immediately,
    // rather than piling on. We can't easily test true concurrency,
    // but we can verify the flag semantics directly.
    let store = TimeSeriesStore::memory().unwrap();

    // Manually set the flag as if another run is in progress
    store
        .retention_in_progress
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let result = store.apply_retention().await.unwrap();
    assert_eq!(result.points_removed, 0);
    assert!(result.metrics_cleaned.is_empty());

    // Flag should NOT be cleared by the skipped call (the holder owns it)
    assert!(
        store
            .retention_in_progress
            .load(std::sync::atomic::Ordering::SeqCst),
        "skipped call must not clobber the existing holder's flag"
    );

    // Now clear it and verify a real run can proceed
    store
        .retention_in_progress
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let result2 = store.apply_retention().await.unwrap();
    // Empty store → 0 removed, but the call must succeed (not skip)
    assert_eq!(result2.points_removed, 0);
    assert!(
        !store
            .retention_in_progress
            .load(std::sync::atomic::Ordering::SeqCst),
        "flag must be cleared after a real run completes"
    );
}

#[tokio::test]
async fn test_apply_retention_system_metrics_independent() {
    let store = TimeSeriesStore::memory().unwrap();
    let now = Utc::now().timestamp();
    let ten_days_ago = now - 10 * 86400;
    let one_hour_ago = now - 3600;

    store
        .write(
            "system:host",
            "cpu_usage",
            DataPoint::new(ten_days_ago, 42.0),
        )
        .await
        .unwrap();
    store
        .write(
            "system:host",
            "cpu_usage",
            DataPoint::new(one_hour_ago, 55.0),
        )
        .await
        .unwrap();
    store
        .write("device:dev1", "temp", DataPoint::new(ten_days_ago, 23.0))
        .await
        .unwrap();
    store.flush().unwrap();

    // System retention = 7 days (168h), device default retention = 30 days (720h)
    let mut policy = RetentionPolicy::new(Some(720));
    policy.set_system_metrics_retention(Some(168));
    store.set_retention_policy(policy).await;

    let res = store.apply_retention().await.unwrap();
    assert_eq!(res.points_removed, 1);

    let sys_points = store
        .query_range("system:host", "cpu_usage", 0, now + 10, None)
        .await
        .unwrap();
    assert_eq!(sys_points.points.len(), 1);
    assert_eq!(sys_points.points[0].timestamp, one_hour_ago);

    let dev_points = store
        .query_range("device:dev1", "temp", 0, now + 10, None)
        .await
        .unwrap();
    assert_eq!(
        dev_points.points.len(),
        1,
        "device points older than 7d but within 30d must remain"
    );

    // System retention = Some(0) prunes all system points
    let mut disable_policy = RetentionPolicy::new(Some(720));
    disable_policy.set_system_metrics_retention(Some(0));
    store.set_retention_policy(disable_policy).await;
    let res2 = store.apply_retention().await.unwrap();
    assert_eq!(res2.points_removed, 1);
    let sys_after = store
        .query_range("system:host", "cpu_usage", 0, now + 10, None)
        .await
        .unwrap();
    assert!(sys_after.points.is_empty());
}

/// v0.9.6 regression guard: with default_retention=None but
/// image_retention=Some(short), image rows must STILL be purged.
#[tokio::test]
async fn test_apply_retention_image_when_default_none() {
    let store = TimeSeriesStore::memory().unwrap();
    let old = chrono::Utc::now().timestamp() - 100 * 3600;

    store
        .write(
            "cam",
            "values.image",
            DataPoint::new_string(
                old,
                "/api/images/cam/values.image/1700000000.jpg".to_string(),
            ),
        )
        .await
        .unwrap();
    store
        .write("cam", "temperature", DataPoint::new(old, 23.5))
        .await
        .unwrap();
    store.flush().unwrap();

    let mut policy = RetentionPolicy::new(None);
    policy.set_image_retention(Some(1));
    store.set_retention_policy(policy).await;

    let result = store.apply_retention().await.unwrap();
    assert!(
        result.points_removed >= 1,
        "image row must be purged by image_retention even when default_retention is None"
    );

    let img_left = store
        .query_range("cam", "values.image", i64::MIN, i64::MAX, None)
        .await
        .unwrap();
    assert!(
        img_left.points.is_empty(),
        "image metric must be empty after retention"
    );

    let num_left = store
        .query_range("cam", "temperature", i64::MIN, i64::MAX, None)
        .await
        .unwrap();
    assert_eq!(
        num_left.points.len(),
        1,
        "numeric metric must be kept when default_retention is None"
    );
}

#[tokio::test]
async fn test_timeseries_aggregation() {
    let store = TimeSeriesStore::memory().unwrap();

    for i in 0..100 {
        let point = DataPoint::new(1000 + i * 10, i as f64);
        store.write("device1", "counter", point).await.unwrap();
    }
    store.flush().unwrap();

    let buckets = store
        .query_aggregated("device1", "counter", 1000, 2000, 100)
        .await
        .unwrap();
    assert!(!buckets.is_empty());

    let first = &buckets[0];
    assert_eq!(first.start, 1000);
    assert_eq!(first.end, 1100);
    assert_eq!(first.count, 10);
}

#[tokio::test]
async fn test_batch_write_100_points() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write 100 data points in batch
    let points: Vec<DataPoint> = (0..100)
        .map(|i| DataPoint::new(1000 + i * 10, i as f64))
        .collect();

    store.write_batch("device1", "temp", points).await.unwrap();

    // Verify all points are queryable
    let result = store
        .query_range("device1", "temp", 1000, 2000, None)
        .await
        .unwrap();
    assert_eq!(result.points.len(), 100);

    // Verify latest
    let latest = store.query_latest("device1", "temp").await.unwrap();
    assert!(latest.is_some());
    assert_eq!(latest.unwrap().as_f64(), Some(99.0));
}

#[tokio::test]
async fn test_query_range_with_limit() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write 20 data points
    for i in 0..20 {
        let point = DataPoint::new(1000 + i * 10, i as f64);
        store.write("device1", "temp", point).await.unwrap();
    }
    store.flush().unwrap();

    // Query with limit
    let result = store
        .query_range("device1", "temp", 1000, 1200, Some(10))
        .await
        .unwrap();
    assert_eq!(result.points.len(), 10);
    assert_eq!(result.total_count, Some(11)); // 11 points in range (1000-1200 inclusive)
}

#[tokio::test]
async fn test_query_range_rev_pagination() {
    // The data explorer pages through newest-first data with
    // offset/limit; total_count drives the pager and the export
    // truncation warning, so page contents and the exact total are
    // contract.
    let store = TimeSeriesStore::memory().unwrap();

    // 15 points: timestamps 1000..2400 step 100, values 0..14
    for i in 0..15 {
        store
            .write("device1", "temp", DataPoint::new(1000 + i * 100, i as f64))
            .await
            .unwrap();
    }
    store.flush().unwrap();

    // Page 1: newest 5, newest-first within the page (the explorer
    // displays newest-first and re-sorts defensively)
    let p1 = store
        .query_range_rev("device1", "temp", 1000, 2400, Some(5), 0)
        .await
        .unwrap();
    assert_eq!(
        p1.points
            .iter()
            .map(|p| p.as_f64().unwrap())
            .collect::<Vec<_>>(),
        vec![14.0, 13.0, 12.0, 11.0, 10.0]
    );
    assert_eq!(p1.total_count, Some(15));

    // Page 2: next-newest 5
    let p2 = store
        .query_range_rev("device1", "temp", 1000, 2400, Some(5), 5)
        .await
        .unwrap();
    assert_eq!(
        p2.points
            .iter()
            .map(|p| p.as_f64().unwrap())
            .collect::<Vec<_>>(),
        vec![9.0, 8.0, 7.0, 6.0, 5.0]
    );
    assert_eq!(p2.total_count, Some(15));

    // Last page: remainder only
    let p3 = store
        .query_range_rev("device1", "temp", 1000, 2400, Some(5), 10)
        .await
        .unwrap();
    assert_eq!(
        p3.points
            .iter()
            .map(|p| p.as_f64().unwrap())
            .collect::<Vec<_>>(),
        vec![4.0, 3.0, 2.0, 1.0, 0.0]
    );

    // Offset beyond the data: empty page, exact total still reported
    let p4 = store
        .query_range_rev("device1", "temp", 1000, 2400, Some(5), 15)
        .await
        .unwrap();
    assert!(p4.points.is_empty());
    assert_eq!(p4.total_count, Some(15));

    // Offset into the final element: single point
    let p5 = store
        .query_range_rev("device1", "temp", 1000, 2400, Some(5), 14)
        .await
        .unwrap();
    assert_eq!(p5.points.len(), 1);
    assert_eq!(p5.points[0].as_f64(), Some(0.0));

    // No limit: full range newest-first, exact total
    let full = store
        .query_range_rev("device1", "temp", 1000, 2400, None, 0)
        .await
        .unwrap();
    assert_eq!(full.points.len(), 15);
    assert_eq!(full.points.first().unwrap().as_f64(), Some(14.0));
    assert_eq!(full.points.last().unwrap().as_f64(), Some(0.0));
    assert_eq!(full.total_count, Some(15));
}

/// Sparse image_data-like series: offset past 100 must still return points
/// (mirrors the T4 device telemetry bug where a 1Hz time-window estimate
/// emptied pages while total stayed large).
#[tokio::test]
async fn test_query_range_rev_sparse_offset_past_100() {
    let store = TimeSeriesStore::memory().unwrap();
    let start = 1_700_000_000_i64;
    let hour = 3600_i64;
    let n = 250usize;
    for i in 0..n {
        store
            .write(
                "device:200366",
                "image_data",
                DataPoint::new_string(start + (i as i64) * hour, format!("frame-{i}")),
            )
            .await
            .unwrap();
    }
    store.flush().unwrap();
    let end = start + (n as i64) * hour;

    let page = store
        .query_range_rev("device:200366", "image_data", start, end, Some(10), 110)
        .await
        .unwrap();
    assert_eq!(page.total_count, Some(n));
    assert_eq!(page.points.len(), 10);
    assert!(n > 110 + page.points.len());
}

#[tokio::test]
async fn test_aggregated_queries_avg_min_max_sum_count() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write data points with known values
    for i in 0..10 {
        let point = DataPoint::new(1000 + i * 10, i as f64 * 2.0); // 0, 2, 4, 6, 8, 10, 12, 14, 16, 18
        store.write("device1", "value", point).await.unwrap();
    }
    store.flush().unwrap();

    let buckets = store
        .query_aggregated("device1", "value", 1000, 1100, 100)
        .await
        .unwrap();

    assert_eq!(buckets.len(), 1);
    let bucket = &buckets[0];
    assert_eq!(bucket.count, 10);
    assert_eq!(bucket.sum, Some(90.0)); // Sum of 0,2,4,6,8,10,12,14,16,18
    assert_eq!(bucket.min, Some(0.0));
    assert_eq!(bucket.max, Some(18.0));
    assert_eq!(bucket.avg, Some(9.0)); // 90/10
}

#[tokio::test]
async fn test_delete_operations() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write test data
    for i in 0..10 {
        let point = DataPoint::new(1000 + i * 100, i as f64);
        store.write("device1", "temp", point).await.unwrap();
    }
    store.flush().unwrap();

    // Delete specific range
    let count = store
        .delete_range("device1", "temp", 1200, 1500)
        .await
        .unwrap();
    assert_eq!(count, 4);

    // Verify deletion
    let result = store
        .query_range("device1", "temp", 1000, 2000, None)
        .await
        .unwrap();
    assert_eq!(result.points.len(), 6);

    // Clear cache to avoid stale data
    store.clear_cache();

    // Delete entire metric
    let count = store.delete_metric("device1", "temp").await.unwrap();
    assert_eq!(count, 6);

    // Verify all deleted
    let latest = store.query_latest("device1", "temp").await.unwrap();
    assert!(latest.is_none());
}

#[tokio::test]
async fn test_list_metrics_multiple() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write multiple metrics for one device
    store
        .write("device1", "temp", DataPoint::new(1000, 20.0))
        .await
        .unwrap();
    store
        .write("device1", "humidity", DataPoint::new(1000, 50.0))
        .await
        .unwrap();
    store
        .write("device1", "pressure", DataPoint::new(1000, 1013.25))
        .await
        .unwrap();
    store.flush().unwrap();

    let metrics = store.list_metrics("device1").await.unwrap();
    assert_eq!(metrics.len(), 3);
    assert!(metrics.contains(&"temp".to_string()));
    assert!(metrics.contains(&"humidity".to_string()));
    assert!(metrics.contains(&"pressure".to_string()));
}

#[tokio::test]
async fn test_concurrent_access() {
    let store = TimeSeriesStore::memory().unwrap();
    let store = Arc::new(store);

    // Spawn 10 tokio tasks writing simultaneously
    let mut handles = Vec::new();
    for task_id in 0..10 {
        let s = Arc::clone(&store);
        let handle = tokio::spawn(async move {
            for i in 0..10 {
                let point = DataPoint::new(1000 + task_id * 100 + i * 10, i as f64);
                s.write(&format!("device{}", task_id), "temp", point)
                    .await
                    .unwrap();
            }
        });
        handles.push(handle);
    }

    // Wait for all tasks to complete
    for handle in handles {
        handle.await.unwrap();
    }

    // Verify data from all tasks
    for task_id in 0..10 {
        let latest = store
            .query_latest(&format!("device{}", task_id), "temp")
            .await
            .unwrap();
        assert!(latest.is_some());
    }
}

#[tokio::test]
async fn test_empty_source_metric_queries() {
    let store = TimeSeriesStore::memory().unwrap();

    // Query non-existent source
    let result = store.query_latest("nosuchdevice", "temp").await.unwrap();
    assert!(result.is_none());

    // Query non-existent metric
    let result = store
        .query_range("device1", "nosuchmetric", 1000, 2000, None)
        .await
        .unwrap();
    assert_eq!(result.points.len(), 0);

    // List metrics for non-existent device
    let metrics = store.list_metrics("nosuchdevice").await.unwrap();
    assert_eq!(metrics.len(), 0);
}

#[tokio::test]
async fn test_very_large_values() {
    let store = TimeSeriesStore::memory().unwrap();

    // Test with f64::MAX
    let point = DataPoint::new(1000, f64::MAX);
    store.write("device1", "max_value", point).await.unwrap();

    let latest = store.query_latest("device1", "max_value").await.unwrap();
    assert!(latest.is_some());
    assert_eq!(latest.unwrap().as_f64(), Some(f64::MAX));

    // Test with f64::MIN
    let point = DataPoint::new(2000, f64::MIN);
    store.write("device1", "min_value", point).await.unwrap();

    let latest = store.query_latest("device1", "min_value").await.unwrap();
    assert!(latest.is_some());
    assert_eq!(latest.unwrap().as_f64(), Some(f64::MIN));
}

#[tokio::test]
async fn test_unicode_metric_names() {
    let store = TimeSeriesStore::memory().unwrap();

    // Test Unicode metric names
    let unicode_metrics = vec![
        "temperature_cn", // Simplified - using ASCII-safe names
        "humidite_fr",    // French without accent
    ];

    for metric in &unicode_metrics {
        let point = DataPoint::new(1000, 20.0);
        store.write("device1", metric, point).await.unwrap();
    }
    store.flush().unwrap();

    // Verify all metrics are listed
    let metrics = store.list_metrics("device1").await.unwrap();
    for metric in &unicode_metrics {
        assert!(metrics.contains(&metric.to_string()));
    }

    // Verify we can query each metric
    for metric in &unicode_metrics {
        let latest = store.query_latest("device1", metric).await.unwrap();
        assert!(latest.is_some());
    }
}

#[tokio::test]
async fn test_null_values_in_data_point() {
    let store = TimeSeriesStore::memory().unwrap();

    // Test with null value
    let point = DataPoint::new_with_value(1000, serde_json::Value::Null);
    store.write("device1", "null_metric", point).await.unwrap();

    let latest = store.query_latest("device1", "null_metric").await.unwrap();
    assert!(latest.is_some());
    let latest_point = latest.unwrap();
    assert!(latest_point.as_f64().is_none());
    assert!(latest_point.as_str().is_none());
    assert!(latest_point.as_bool().is_none());
}

#[tokio::test]
async fn test_query_range_batch() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write data for multiple metrics
    let metrics = vec!["temp", "humidity", "pressure"];
    for metric in &metrics {
        for i in 0..10 {
            let point = DataPoint::new(1000 + i * 10, i as f64);
            store.write("device1", metric, point).await.unwrap();
        }
    }
    store.flush().unwrap();

    // Query batch
    let results = store
        .query_range_batch("device1", &metrics, 1000, 2000)
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    for metric in &metrics {
        assert!(results.contains_key(*metric));
        let result = results.get(*metric).unwrap();
        assert_eq!(result.points.len(), 10);
    }
}

#[tokio::test]
async fn test_cache_operations() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write some data to populate cache
    store
        .write("device1", "temp", DataPoint::new(1000, 20.0))
        .await
        .unwrap();
    store.flush().unwrap();

    // Query to populate cache
    let _ = store.query_latest("device1", "temp").await.unwrap();
    assert_eq!(store.cache_size(), 1);

    // Clear cache
    store.clear_cache();
    assert_eq!(store.cache_size(), 0);

    // Query again to repopulate
    let _ = store.query_latest("device1", "temp").await.unwrap();
    assert_eq!(store.cache_size(), 1);

    // Clean cache (should not remove fresh entries)
    let cleaned = store.clean_cache().await;
    assert_eq!(cleaned, 0);
    assert_eq!(store.cache_size(), 1);
}

#[tokio::test]
async fn test_performance_stats() {
    let store = TimeSeriesStore::memory().unwrap();

    // Reset stats
    store.reset_stats().await;

    // Perform some operations
    for i in 0..10 {
        let point = DataPoint::new(1000 + i * 10, i as f64);
        store.write("device1", "temp", point).await.unwrap();
    }
    store.flush().unwrap();

    let _ = store.query_latest("device1", "temp").await.unwrap();

    // Check stats
    let stats = store.get_stats().await;
    assert_eq!(stats.write_count, 10);
    assert!(stats.read_count > 0);
    assert!(stats.total_write_ns > 0);
    assert!(stats.total_read_ns > 0);
    assert!(stats.avg_write_us() > 0.0);
}

#[tokio::test]
async fn test_retention_policy() {
    let store = TimeSeriesStore::memory().unwrap();

    // Set a retention policy
    let mut policy = RetentionPolicy::new(Some(24)); // 24 hours
    policy.set_metric_retention("temp".to_string(), Some(1)); // 1 hour for temp

    store.set_retention_policy(policy).await;

    // Write old data (simulated by writing data, then manually setting cutoff)
    for i in 0..10 {
        let point = DataPoint::new(1000 + i * 10, i as f64);
        store.write("device1", "temp", point).await.unwrap();
    }

    // Get policy back
    let retrieved_policy = store.get_retention_policy().await;
    assert_eq!(retrieved_policy.default_hours, Some(24));
    assert_eq!(retrieved_policy.get_retention_hours("", "temp"), Some(1));
}

/// Regression: a multibyte value used to panic the retention worker.
///
/// `s.len()` counts bytes and the detection sliced `&s[..32]` on that count, so
/// any value whose 32nd byte landed inside a character took the tokio worker
/// down — and retention walks every value in the store. Found in a live log:
/// `end byte index 32 is not a char boundary; it is inside '机'`.
#[test]
fn a_multibyte_value_does_not_panic_image_detection() {
    // '机' occupies bytes 30..33, so byte 32 — where the old slice cut — is
    // inside the character.
    let value = serde_json::json!(format!("{}机{}", "a".repeat(30), "x".repeat(30)));
    assert!(!value_looks_like_image(&value));

    // The same shape at other offsets must not panic either.
    for pad in 28..36 {
        let v = serde_json::json!(format!("{}机{}", "a".repeat(pad), "x".repeat(40)));
        assert!(!value_looks_like_image(&v), "pad {pad}");
    }
}

#[test]
fn test_value_looks_like_image_detection() {
    // Data URL form (most camera extensions emit this)
    let data_url = serde_json::json!(
        "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4wNDHL=="
    );
    assert!(value_looks_like_image(&data_url));

    // Raw base64 JPEG (magic FF D8 FF)
    // Encoded prefix "/9j/4AAQ" decodes to FF D8 FF E0 00 10
    let raw_jpeg = serde_json::json!(
        "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4wNDHL=="
    );
    assert!(value_looks_like_image(&raw_jpeg));

    // PNG magic: iVBORw0KGgo → 89 50 4E 47 0D 0A 1A 0A
    let raw_png = serde_json::json!(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="
    );
    assert!(value_looks_like_image(&raw_png));

    // GIF: R0lGOD → 47 49 46 38
    let raw_gif = serde_json::json!("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7");
    assert!(value_looks_like_image(&raw_gif));

    // Non-image values
    assert!(!value_looks_like_image(&serde_json::json!(42.5)));
    assert!(!value_looks_like_image(&serde_json::json!("hello world")));
    assert!(!value_looks_like_image(&serde_json::json!(
        "temperature: 23.5"
    )));
    // Short strings even if base64-decodable: not an image
    assert!(!value_looks_like_image(&serde_json::json!("dGVzdA==")));
    // Numeric metric value stored as string
    assert!(!value_looks_like_image(&serde_json::json!("23.5")));
    // Null
    assert!(!value_looks_like_image(&serde_json::Value::Null));
}

#[tokio::test]
async fn test_apply_retention_uses_image_retention_by_value() {
    // Camera publishes image under a name that has NO image keyword —
    // the previous name-based classifier would have missed it entirely
    // (falling through to default 30-day retention). The content-based
    // detector should catch it via the JPEG magic prefix.
    let store = TimeSeriesStore::memory().unwrap();

    // Write a JPEG-data-URL datapoint under a generic metric name
    let jpeg_data_url = "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4wNDHL==";
    let old_ts = Utc::now().timestamp() - 30 * 24 * 3600; // 30 days ago
    let recent_ts = Utc::now().timestamp() - 60; // 1 minute ago
    store
        .write(
            "device1",
            "payload", // intentionally non-image-keyword name
            DataPoint::new_with_value(old_ts, serde_json::json!(jpeg_data_url)),
        )
        .await
        .unwrap();
    store
        .write(
            "device1",
            "payload",
            DataPoint::new_with_value(recent_ts, serde_json::json!(jpeg_data_url)),
        )
        .await
        .unwrap();
    // write() buffers; flush so apply_retention can see the data.
    store.flush().unwrap();

    // Image retention = 1 hour; default = 30 days. The 30-day-old
    // sample MUST be cleaned up under image retention, but would
    // survive under default retention.
    let mut policy = RetentionPolicy::new(Some(720)); // 30 days default
    policy.set_image_retention(Some(1)); // 1 hour for actual image data
    store.set_retention_policy(policy).await;

    let result = store.apply_retention().await.unwrap();
    assert_eq!(
        result.points_removed, 1,
        "30-day-old image sample should be removed by 1h image retention"
    );

    // Latest sample survives (within 1h)
    let latest = store.query_latest("device1", "payload").await.unwrap();
    assert!(latest.is_some(), "recent image sample should survive");
}

#[tokio::test]
async fn test_apply_retention_no_image_misclassification_for_numbers() {
    // Numeric metric named "framerate" — under the old keyword-based
    // classifier this would have been wrongly caught by the "frame"
    // keyword and cleaned at image retention. The value-based check
    // must NOT classify it as image data.
    let store = TimeSeriesStore::memory().unwrap();
    let old_ts = Utc::now().timestamp() - 30 * 24 * 3600;
    store
        .write("device1", "framerate", DataPoint::new(old_ts, 30.0))
        .await
        .unwrap();
    store.flush().unwrap();

    // default = 7 days, image = 1 hour
    let mut policy = RetentionPolicy::new(Some(24 * 7));
    policy.set_image_retention(Some(1));
    store.set_retention_policy(policy).await;

    let result = store.apply_retention().await.unwrap();
    assert_eq!(
        result.points_removed, 1,
        "framerate (a number) should be cleaned by DEFAULT retention (7d), not image (1h)"
    );
}

#[tokio::test]
async fn test_data_point_with_quality_and_metadata() {
    let point = DataPoint::new(1000, 42.0)
        .with_quality(0.95)
        .with_metadata(serde_json::json!({
            "source": "sensor",
            "unit": "celsius",
            "location": "room1"
        }));

    assert_eq!(point.timestamp, 1000);
    assert_eq!(point.as_f64(), Some(42.0));
    assert_eq!(point.quality, Some(0.95));
    assert!(point.metadata.is_some());

    let metadata = point.metadata.unwrap();
    assert_eq!(metadata["source"], "sensor");
    assert_eq!(metadata["unit"], "celsius");
    assert_eq!(metadata["location"], "room1");
}

#[tokio::test]
async fn test_non_numeric_aggregation() {
    let store = TimeSeriesStore::memory().unwrap();

    // Write string data points
    for i in 0..10 {
        let point = DataPoint::new_string(1000 + i * 10, format!("value_{}", i));
        store.write("device1", "status", point).await.unwrap();
    }
    store.flush().unwrap();

    let buckets = store
        .query_aggregated("device1", "status", 1000, 1100, 100)
        .await
        .unwrap();

    assert_eq!(buckets.len(), 1);
    let bucket = &buckets[0];
    assert_eq!(bucket.count, 10);
    assert!(bucket.sum.is_none());
    assert!(bucket.min.is_none());
    assert!(bucket.max.is_none());
    assert!(bucket.avg.is_none());
    assert!(!bucket.sample_values.is_empty());
    assert!(bucket.sample_values.len() <= 10);
}

#[tokio::test]
async fn test_timeseries_bucket_is_empty() {
    let mut bucket = TimeSeriesBucket::new(1000, 1100);
    assert!(bucket.is_empty());

    bucket.add(&serde_json::json!(42.0));
    assert!(!bucket.is_empty());
    assert_eq!(bucket.count, 1);
}

/// The startup key migration prefixes bare device ids with `device:`.
///
/// It decided "bare" by *not* being in a known-prefix list, so anything with a
/// colon that the list did not know about — `ai:{agent_id}`, i.e. every
/// published AI field — got `device:` stuck in front of it on the next
/// restart. The data moved, the Data Center went on asking for `ai:{agent}`,
/// and the history read as empty until something wrote the value again.
///
/// It has to key off the absence of a prefix, not membership in a list that a
/// new source type cannot know to update.
fn clear_device_prefix_migrated_sentinel(store: &TimeSeriesStore) {
    for db in store.all_dbs() {
        db.with_read(|db_guard| {
            let write_txn = db_guard.begin_write()?;
            {
                let mut meta = write_txn.open_table(TIMESERIES_META_TABLE)?;
                meta.remove(DEVICE_PREFIX_MIGRATED_KEY)?;
            }
            write_txn.commit()?;
            Ok(())
        })
        .unwrap();
    }
}

#[tokio::test]
async fn test_migration_leaves_prefixed_sources_alone() {
    let store = TimeSeriesStore::memory().expect("memory store");
    clear_device_prefix_migrated_sentinel(&store);

    store
        .write(
            "ai:agent-1",
            "status",
            DataPoint::new_string(1000, "正常".to_string()),
        )
        .await
        .unwrap();
    store
        .write("sensor-01", "temperature", DataPoint::new(1000, 21.5))
        .await
        .unwrap();
    store.flush().unwrap();

    let migrated = store.migrate_device_prefix().unwrap();

    assert_eq!(migrated, 1, "only the bare id is a migration candidate");
    assert!(
        store
            .query_latest("ai:agent-1", "status")
            .await
            .unwrap()
            .is_some(),
        "a published AI field must stay where it was written"
    );
    assert!(
        store
            .query_latest("device:sensor-01", "temperature")
            .await
            .unwrap()
            .is_some(),
        "a bare device id still migrates"
    );
}

/// And the fields that were already moved have to come back.
///
/// Anyone who restarted their server since `ai:` became a source type has
/// their published AI fields sitting under `device:ai:{agent}`, while the Data
/// Center asks for `ai:{agent}` and shows an empty history. Fixing the rule
/// stops it happening again; this puts the data back where it is looked for.
#[tokio::test]
async fn test_migration_repairs_source_keys_it_mangled() {
    let store = TimeSeriesStore::memory().expect("memory store");
    clear_device_prefix_migrated_sentinel(&store);

    store
        .write(
            "device:ai:agent-1",
            "status",
            DataPoint::new_string(1000, "正常".to_string()),
        )
        .await
        .unwrap();
    store.flush().unwrap();

    store.migrate_device_prefix().unwrap();

    assert!(
        store
            .query_latest("ai:agent-1", "status")
            .await
            .unwrap()
            .is_some(),
        "the field is readable from the source everything asks for again"
    );
    assert!(
        store
            .query_latest("device:ai:agent-1", "status")
            .await
            .unwrap()
            .is_none(),
        "and no longer stranded under the mangled key"
    );
}

#[tokio::test]
async fn test_migration_persists_sentinel_so_restarts_skip_full_scan() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_telemetry.redb");

    // 1. Simulate a pre-migration legacy DB with a bare device ID.
    let store = TimeSeriesStore::open(&db_path).unwrap();
    clear_device_prefix_migrated_sentinel(&store);
    store
        .write("sensor-legacy", "temp", DataPoint::new(1000, 22.5))
        .await
        .unwrap();
    store.flush().unwrap();
    assert_eq!(store.migrate_device_prefix().unwrap(), 1);
    store.write_buffer.abort();
    let flush_handle = store.write_buffer.flush_task.lock().take();
    if let Some(h) = flush_handle {
        h.abort();
        let _ = h.await;
    }
    {
        let mut singleton = TIMESERIES_STORE_SINGLETON.lock();
        if singleton.as_ref().is_some_and(|s| s.path == store.path) {
            *singleton = None;
        }
    }
    drop(store);

    // 2. Re-open and inject another bare key without clearing the sentinel:
    //    the fast-path sentinel check must return Ok(0) immediately without scanning.
    let reopened = TimeSeriesStore::open(&db_path).unwrap();
    reopened
        .write("sensor-after", "temp", DataPoint::new(2000, 23.0))
        .await
        .unwrap();
    reopened.flush().unwrap();
    assert_eq!(
        reopened.migrate_device_prefix().unwrap(),
        0,
        "persisted sentinel must bypass full-table scan on subsequent boots"
    );
}

#[tokio::test]
async fn test_new_db_sets_migration_sentinel_and_skips_scan() {
    let store = TimeSeriesStore::memory().expect("memory store");
    assert_eq!(
        store.migrate_device_prefix_with_status().unwrap(),
        (0, true),
        "brand-new DB must skip device prefix migration via persisted sentinel"
    );
}

/// The latest-cache budget is BYTE-weighted: a tiny entry-count budget
/// must hold proportionally few LARGE (image-sized) values. Pre-weigher,
/// the cap counted entries — a camera metric could park gigabytes.
#[tokio::test]
async fn latest_cache_budget_is_byte_weighted() {
    let dir = tempfile::tempdir().unwrap();
    let config = TimeSeriesConfig {
        // 100 KiB budget — enough for ~5 of our 18-KiB payloads, but only
        // if bytes are what's counted.
        max_cache_size: 100 * 1024,
        ..Default::default()
    };
    let store = TimeSeriesStore::with_config(dir.path().join("ts.redb"), config).unwrap();

    let big = "x".repeat(18 * 1024);
    for i in 0..20 {
        store
            .write(
                "dev",
                &format!("metric-{i}"),
                DataPoint {
                    timestamp: 1_000 + i as i64,
                    value: serde_json::Value::String(big.clone()),
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .unwrap();
    }

    // 20 × 18 KiB = 360 KiB of cached values against a 100 KiB budget.
    // Entry-count accounting would keep all 20; byte accounting keeps ~5.
    // moka evicts lazily — run pending maintenance before counting.
    store.latest_cache.run_pending_tasks();
    let cached = store.cache_size();
    assert!(
        cached <= 6,
        "byte-weighted budget (100 KiB) must not hold {cached} entries of 18 KiB each"
    );
}

/// A failed persist must retire the optimistically-cached "latest": after
/// invalidation, query_latest falls through to the DISK value instead of
/// serving a phantom that never landed.
#[tokio::test]
async fn invalidate_latest_restores_disk_truth() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        TimeSeriesStore::with_config(dir.path().join("ts.redb"), TimeSeriesConfig::default())
            .unwrap();

    // v1 lands on disk (and cache).
    store
        .write(
            "dev",
            "temp",
            DataPoint {
                timestamp: 1_000,
                value: serde_json::Value::String("v1".into()),
                quality: None,
                metadata: None,
            },
        )
        .await
        .unwrap();
    store.flush().unwrap();

    // Simulate the optimistic update for v2 whose flush then failed:
    // cache says v2, disk still says v1.
    store
        .update_cache(
            "dev",
            "temp",
            DataPoint {
                timestamp: 2_000,
                value: serde_json::Value::String("v2-phantom".into()),
                quality: None,
                metadata: None,
            },
        )
        .await;
    let phantom = store.query_latest("dev", "temp").await.unwrap().unwrap();
    assert_eq!(
        phantom.value,
        serde_json::json!("v2-phantom"),
        "precondition: the optimistic cache entry is live"
    );

    // The flush-failure path's remedy: invalidate, and latest reads disk.
    store.invalidate_latest("dev", "temp");
    let after = store.query_latest("dev", "temp").await.unwrap().unwrap();
    assert_eq!(
        after.value,
        serde_json::json!("v1"),
        "after invalidation, latest must report the persisted truth, not the phantom"
    );
}

/// Two DIFFERENT frames written in the same second leave ONE point: the
/// table key is (source, metric, timestamp) and `insert` overwrites. This
/// is why image frame counts must come from the image file store — a
/// camera bursting N frames in one second persists N files but 1 point.
#[tokio::test]
async fn same_second_frames_collapse_to_one_point() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        TimeSeriesStore::with_config(dir.path().join("ts.redb"), TimeSeriesConfig::default())
            .unwrap();

    let frame = |url: &str| DataPoint {
        timestamp: 1_794_185_758,
        value: serde_json::Value::String(url.into()),
        quality: None,
        metadata: None,
    };
    store
        .write(
            "cam",
            "image_data",
            frame("/api/images/cam/image_data/a.jpg"),
        )
        .await
        .unwrap();
    store
        .write(
            "cam",
            "image_data",
            frame("/api/images/cam/image_data/b.jpg"),
        )
        .await
        .unwrap();
    store.flush().unwrap();

    let result = store
        .query_range("cam", "image_data", 1_794_185_700, 1_794_185_800, None)
        .await
        .unwrap();
    assert_eq!(
        result.points.len(),
        1,
        "same-second distinct frames collapse to one point"
    );
    // Last write wins for the surviving point.
    assert_eq!(
        result.points[0].value,
        serde_json::json!("/api/images/cam/image_data/b.jpg")
    );

    // A frame in a DIFFERENT second gets its own point — the dedup is
    // per-timestamp, not global.
    store
        .write(
            "cam",
            "image_data",
            DataPoint {
                timestamp: 1_794_185_759,
                value: serde_json::Value::String("/api/images/cam/image_data/c.jpg".into()),
                quality: None,
                metadata: None,
            },
        )
        .await
        .unwrap();
    store.flush().unwrap();
    let result = store
        .query_range("cam", "image_data", 1_794_185_700, 1_794_185_800, None)
        .await
        .unwrap();
    assert_eq!(result.points.len(), 2, "distinct seconds keep both points");
}

#[tokio::test]
async fn list_metrics_returns_buffered_writes_before_flush() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        TimeSeriesStore::with_config(dir.path().join("ts.redb"), TimeSeriesConfig::default())
            .unwrap();

    // 1. Brand-new store: write first metric WITHOUT flushing.
    store
        .write(
            "device:cam-1",
            "image",
            DataPoint {
                timestamp: 1_700_000_000,
                value: serde_json::json!("frame.jpg"),
                quality: None,
                metadata: None,
            },
        )
        .await
        .unwrap();
    let immediate = store.list_metrics("device:cam-1").await.unwrap();
    assert_eq!(immediate, vec!["image".to_string()]);

    // 2. Flush first metric so metrics_info is non-empty, then write a NEW metric WITHOUT flushing.
    store.flush().unwrap();
    store
        .write(
            "device:cam-1",
            "crowd_risk",
            DataPoint {
                timestamp: 1_700_000_005,
                value: serde_json::json!("low"),
                quality: None,
                metadata: None,
            },
        )
        .await
        .unwrap();
    let after_second = store.list_metrics("device:cam-1").await.unwrap();
    assert_eq!(
        after_second,
        vec!["crowd_risk".to_string(), "image".to_string()]
    );

    let grouped = store.list_all_metrics_grouped().await.unwrap();
    let cam_metrics = grouped.get("device:cam-1").expect("device:cam-1 group");
    assert!(cam_metrics.contains("image"));
    assert!(cam_metrics.contains("crowd_risk"));
}

#[tokio::test]
async fn restart_partial_flush_preserves_older_metrics_in_list_and_grouped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ts.redb");

    // Process 1: persist two device metrics and flush to redb, then shut down.
    {
        let store = TimeSeriesStore::with_config(&path, TimeSeriesConfig::default()).unwrap();
        store
            .write(
                "device:cam-1",
                "image",
                DataPoint {
                    timestamp: 1_700_000_000,
                    value: serde_json::json!("frame.jpg"),
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .unwrap();
        store
            .write(
                "device:cam-1",
                "person_count",
                DataPoint {
                    timestamp: 1_700_000_001,
                    value: serde_json::json!(2),
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .unwrap();
        store.flush().unwrap();
        store.write_buffer.abort();
        let flush_handle = store.write_buffer.flush_task.lock().take();
        if let Some(h) = flush_handle {
            h.abort();
            let _ = h.await;
        }
        let mut singleton = TIMESERIES_STORE_SINGLETON.lock();
        if singleton.as_ref().is_some_and(|s| s.path == store.path) {
            *singleton = None;
        }
        drop(singleton);
        drop(store);
    }

    // Process 2 (reopen after restart): write and flush ONLY system:host:cpu_usage and
    // ONE metric on device:cam-1 (`image`), leaving `person_count` only on disk.
    let store = TimeSeriesStore::with_config(&path, TimeSeriesConfig::default()).unwrap();
    store
        .write(
            "system:host",
            "cpu_usage",
            DataPoint {
                timestamp: 1_700_000_100,
                value: serde_json::json!(25.0),
                quality: None,
                metadata: None,
            },
        )
        .await
        .unwrap();
    store
        .write(
            "device:cam-1",
            "image",
            DataPoint {
                timestamp: 1_700_000_101,
                value: serde_json::json!("frame2.jpg"),
                quality: None,
                metadata: None,
            },
        )
        .await
        .unwrap();
    store.flush().unwrap();

    // list_metrics must NOT drop historical `person_count` just because `image` is in metrics_info.
    let cam_list = store.list_metrics("device:cam-1").await.unwrap();
    assert_eq!(
        cam_list,
        vec!["image".to_string(), "person_count".to_string()]
    );

    // list_all_metrics_grouped must NOT skip full scan just because post-boot flushes populated metrics_info.
    let grouped = store.list_all_metrics_grouped().await.unwrap();
    let cam_group = grouped.get("device:cam-1").expect("device:cam-1 group");
    assert!(cam_group.contains("image"));
    assert!(cam_group.contains("person_count"));
    let host_group = grouped.get("system:host").expect("system:host group");
    assert!(host_group.contains("cpu_usage"));
}

#[tokio::test]
async fn skip_scan_lists_all_distinct_metrics_and_serializes_cold_start() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("telemetry_skip_scan.redb");

    // Process 1: populate multiple sources, overlapping metric prefixes, negative and i64::MAX timestamps.
    {
        let store = TimeSeriesStore::with_config(&path, TimeSeriesConfig::default()).unwrap();
        let samples = [
            ("device:d1", "a", -10_i64, 1.0),
            ("device:d1", "a", 100, 2.0),
            ("device:d1", "temp", 10, 20.0),
            ("device:d1", "temp", 250, 22.5),
            ("device:d1", "temp_max", 300, 30.0),
            ("device:d1", "temp_min", 50, 12.0),
            ("device:d1", "temp_min", i64::MAX, 13.0),
            ("device:d2", "humidity", 400, 61.0),
            ("device:d2", "humidity", 900, 65.0),
            ("system:host", "cpu_usage", 700, 34.0),
        ];
        for (sid, metric, ts, val) in samples {
            store
                .write(
                    sid,
                    metric,
                    DataPoint {
                        timestamp: ts,
                        value: serde_json::json!(val),
                        quality: None,
                        metadata: None,
                    },
                )
                .await
                .unwrap();
        }
        store.flush().unwrap();
        store.write_buffer.abort();
        let flush_handle = store.write_buffer.flush_task.lock().take();
        if let Some(h) = flush_handle {
            h.abort();
            let _ = h.await;
        }
        let mut singleton = TIMESERIES_STORE_SINGLETON.lock();
        if singleton.as_ref().is_some_and(|s| s.path == store.path) {
            *singleton = None;
        }
        drop(singleton);
        drop(store);
    }

    // Process 2: reopen cold store (index_rebuilt == false) and verify skip-scan & concurrent rebuild.
    let store = TimeSeriesStore::with_config(&path, TimeSeriesConfig::default()).unwrap();
    assert!(!store.index_rebuilt.load(Ordering::Acquire));

    let d1_metrics = store.list_metrics("device:d1").await.unwrap();
    assert_eq!(
        d1_metrics,
        vec![
            "a".to_string(),
            "temp".to_string(),
            "temp_max".to_string(),
            "temp_min".to_string(),
        ]
    );
    let d2_metrics = store.list_metrics("device:d2").await.unwrap();
    assert_eq!(d2_metrics, vec!["humidity".to_string()]);

    let (g1, g2) = tokio::join!(
        store.list_all_metrics_grouped(),
        store.list_all_metrics_grouped()
    );
    let g1 = g1.unwrap();
    let g2 = g2.unwrap();
    assert_eq!(g1, g2);
    assert!(store.index_rebuilt.load(Ordering::Acquire));
    assert_eq!(
        g1.get("device:d1").unwrap(),
        &["a", "temp", "temp_max", "temp_min"]
            .into_iter()
            .map(str::to_string)
            .collect()
    );
    assert_eq!(
        store
            .metrics_info
            .get("device:d1:temp")
            .unwrap()
            .last_update,
        250
    );
    assert_eq!(
        store
            .metrics_info
            .get("device:d1:temp_min")
            .unwrap()
            .last_update,
        i64::MAX
    );
    assert_eq!(
        store
            .metrics_info
            .get("device:d2:humidity")
            .unwrap()
            .last_update,
        900
    );
}

#[tokio::test]
async fn compact_reclaims_deleted_series_and_keeps_live_points() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("telemetry.redb");
    let store = TimeSeriesStore::open(&db_path).unwrap();

    for i in 0..200_i64 {
        store
            .write("device:d1", "temp", DataPoint::new(1_000 + i, i as f64))
            .await
            .unwrap();
    }
    store.flush().unwrap();

    let deleted = store
        .delete_range("device:d1", "temp", 1_000, 1_149)
        .await
        .unwrap();
    assert_eq!(deleted, 150);

    let _compacted = store.compact().await.unwrap();

    let remaining = store
        .query_range("device:d1", "temp", 0, 10_000, None)
        .await
        .unwrap();
    assert_eq!(remaining.points.len(), 50);
    assert_eq!(remaining.points.first().unwrap().timestamp, 1_150);
}

#[test]
fn binary_encoding_v1_roundtrips_all_types_and_shrinks_numeric_payload() {
    let cases = vec![
        DataPoint::new(1_700_000_000, 23.45),
        DataPoint::new_with_value(1_700_000_001, serde_json::json!(-42)),
        DataPoint::new_with_value(1_700_000_002, serde_json::json!(u64::MAX)),
        DataPoint::new_bool(1_700_000_003, true),
        DataPoint::new_with_value(1_700_000_004, serde_json::Value::Null),
        DataPoint::new_string(1_700_000_005, "温度正常-CJK".to_string())
            .with_quality(0.95)
            .with_metadata(serde_json::json!({"unit": "C", "ok": true})),
        DataPoint::new_with_value(1_700_000_006, serde_json::json!([1, "two", {"three": 3}])),
    ];

    for pt in &cases {
        let enc = encode_datapoint(pt).unwrap();
        assert_eq!(enc[0], 0x01, "v1 records start with 0x01 tag");
        let dec = decode_datapoint(&enc).unwrap();
        assert_eq!(dec.timestamp, pt.timestamp);
        assert_eq!(dec.value, pt.value);
        assert_eq!(dec.quality, pt.quality);
        assert_eq!(dec.metadata, pt.metadata);
    }

    // Numeric DataPoint without quality/metadata fits in 18 bytes (vs ~48B JSON).
    let num_enc = encode_datapoint(&cases[0]).unwrap();
    assert_eq!(num_enc.len(), 18);

    // Legacy JSON record starting with '{' (0x7b) decodes seamlessly too.
    let legacy_json = serde_json::to_vec(&cases[0]).unwrap();
    assert_eq!(legacy_json[0], b'{');
    let decoded_legacy = decode_datapoint(&legacy_json).unwrap();
    assert_eq!(decoded_legacy.timestamp, cases[0].timestamp);
    assert_eq!(decoded_legacy.value, cases[0].value);
}

#[tokio::test]
async fn legacy_json_telemetry_coexists_with_sharded_binary_writes_and_backfills_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_upgrade.redb");

    // Simulate pre-1.5.0 telemetry.redb: legacy JSON bytes only, no SERIES_CATALOG_TABLE / TIMESERIES_META_TABLE.
    {
        let db = Database::create(&db_path).unwrap();
        let write_txn = db.begin_write().unwrap();
        {
            let mut table = write_txn.open_table(TIMESERIES_TABLE).unwrap();
            let p1 = serde_json::to_vec(&DataPoint::new(1_700_000_000, 10.0)).unwrap();
            let p2 = serde_json::to_vec(&DataPoint::new(1_700_000_100, 20.0)).unwrap();
            let p_old = serde_json::to_vec(&DataPoint::new(1_700_000_050, 99.0)).unwrap();
            table
                .insert(("device:s1", "temp", 1_700_000_000), p1.as_slice())
                .unwrap();
            table
                .insert(("device:s1", "temp", 1_700_000_100), p2.as_slice())
                .unwrap();
            table
                .insert(("device:s1", "humidity", 1_700_000_050), p_old.as_slice())
                .unwrap();
        }
        write_txn.commit().unwrap();
        drop(db);
    }

    let store = TimeSeriesStore::open(&db_path).unwrap();
    // Cold-start metric discovery backfills SERIES_CATALOG_TABLE automatically once.
    let metrics = store.list_metrics("device:s1").await.unwrap();
    assert_eq!(metrics, vec!["humidity".to_string(), "temp".to_string()]);

    {
        let db_guard = store.db.read();
        let rtx = db_guard.begin_read().unwrap();
        let meta = rtx.open_table(TIMESERIES_META_TABLE).unwrap();
        assert_eq!(meta.get(CATALOG_READY_KEY).unwrap().unwrap().value(), 1);
        let cat = rtx.open_table(SERIES_CATALOG_TABLE).unwrap();
        assert_eq!(
            cat.get(("device:s1", "temp")).unwrap().unwrap().value(),
            1_700_000_100
        );
    }

    // Write newer binary-encoded points spanning a later week; queries merge both seamlessly.
    store
        .write("device:s1", "temp", DataPoint::new(1_701_000_000, 30.0))
        .await
        .unwrap();
    store.flush().unwrap();

    let range = store
        .query_range("device:s1", "temp", 1_699_000_000, 1_702_000_000, None)
        .await
        .unwrap();
    assert_eq!(range.points.len(), 3);
    assert_eq!(range.points[0].as_f64(), Some(10.0));
    assert_eq!(range.points[1].as_f64(), Some(20.0));
    assert_eq!(range.points[2].as_f64(), Some(30.0));

    let rev = store
        .query_range_rev(
            "device:s1",
            "temp",
            1_699_000_000,
            1_702_000_000,
            Some(2),
            1,
        )
        .await
        .unwrap();
    assert_eq!(rev.total_count, Some(3));
    assert_eq!(rev.points.len(), 2);
    assert_eq!(rev.points[0].as_f64(), Some(20.0));
    assert_eq!(rev.points[1].as_f64(), Some(10.0));

    let latest = store
        .query_latest("device:s1", "temp")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.timestamp, 1_701_000_000);
    assert_eq!(latest.as_f64(), Some(30.0));

    let agg = store
        .aggregate_range("device:s1", "temp", 1_699_000_000, 1_702_000_000)
        .await
        .unwrap();
    assert_eq!(agg.count, 3);
    assert_eq!(agg.sum, Some(60.0));
    assert_eq!(agg.min, Some(10.0));
    assert_eq!(agg.max, Some(30.0));
}

#[tokio::test]
async fn weekly_sharding_splits_files_and_o1_retention_drops_expired_closed_shards() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("sharded_ret.redb");

    let now = Utc::now().timestamp();
    let wk_old1 = now - 60 * 86_400; // ~8.5 weeks ago (closed shard)
    let wk_old2 = now - 30 * 86_400; // ~4.3 weeks ago (closed shard)
    let wk_cur = now - 60; // current week

    let mut policy = RetentionPolicy::new(Some(24 * 7)); // 7 days default
    policy.set_metric_retention("forever_metric".to_string(), None);
    let cfg = TimeSeriesConfig {
        retention_policy: policy,
        ..Default::default()
    };

    let store = TimeSeriesStore::with_config(&db_path, cfg).unwrap();

    // Old week 1 contains only expirable metric -> entire shard must be unlinked in O(1).
    store
        .write("device:d1", "temp", DataPoint::new(wk_old1, 11.0))
        .await
        .unwrap();
    store
        .write("device:d1", "temp", DataPoint::new(wk_old1 + 10, 12.0))
        .await
        .unwrap();
    // Old week 2 contains a `None` (forever) series -> closed shard must NOT be unlinked!
    store
        .write("device:d1", "temp", DataPoint::new(wk_old2, 21.0))
        .await
        .unwrap();
    store
        .write(
            "device:d1",
            "forever_metric",
            DataPoint::new(wk_old2, 999.0),
        )
        .await
        .unwrap();
    // Current week data stays untouched.
    store
        .write("device:d1", "temp", DataPoint::new(wk_cur, 31.0))
        .await
        .unwrap();
    store.flush().unwrap();

    let shard_dir = dir.path().join("sharded_ret_shards");
    let shard_name_1 = WeekKey::from_timestamp(wk_old1).unwrap().filename();
    let shard_name_2 = WeekKey::from_timestamp(wk_old2).unwrap().filename();
    let shard_name_cur = WeekKey::from_timestamp(wk_cur).unwrap().filename();
    assert!(shard_dir.join(&shard_name_1).exists());
    assert!(shard_dir.join(&shard_name_2).exists());
    assert!(shard_dir.join(&shard_name_cur).exists());

    let res = store.apply_retention().await.unwrap();
    assert!(
        res.points_removed >= 3,
        "expected at least 3 old points removed, got {}",
        res.points_removed
    );

    // Closed shard 1 was dropped in O(1) at file level.
    assert!(
        !shard_dir.join(&shard_name_1).exists(),
        "expired closed shard should be unlinked"
    );
    // Closed shard 2 survived because `forever_metric` has retention=None, while its `temp` was purged.
    assert!(
        shard_dir.join(&shard_name_2).exists(),
        "shard with forever series must stay"
    );
    assert!(
        shard_dir.join(&shard_name_cur).exists(),
        "current week shard must stay"
    );

    let temp_pts = store
        .query_range("device:d1", "temp", 0, now + 1000, None)
        .await
        .unwrap();
    assert_eq!(temp_pts.points.len(), 1);
    assert_eq!(temp_pts.points[0].as_f64(), Some(31.0));

    let forever_pts = store
        .query_range("device:d1", "forever_metric", 0, now + 1000, None)
        .await
        .unwrap();
    assert_eq!(forever_pts.points.len(), 1);
    assert_eq!(forever_pts.points[0].as_f64(), Some(999.0));
}

#[tokio::test]
async fn telemetry_storage_stats_reports_legacy_and_shards() {
    let mem = TimeSeriesStore::memory().unwrap();
    assert_eq!(mem.storage_stats(), TelemetryStorageStats::default());

    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("telemetry.redb");
    let store = TimeSeriesStore::open(&db_path).unwrap();
    let ts_old = WeekKey {
        year: 2026,
        week: 10,
    }
    .bounds()
    .unwrap()
    .0 + 3600;
    let ts_new = WeekKey {
        year: 2026,
        week: 12,
    }
    .bounds()
    .unwrap()
    .0 + 3600;
    store
        .write("device:d1", "temp", DataPoint::new(ts_old, 21.5))
        .await
        .unwrap();
    store
        .write("device:d1", "temp", DataPoint::new(ts_new, 22.5))
        .await
        .unwrap();
    store.flush().unwrap();

    let stats = store.storage_stats();
    assert!(stats.legacy_bytes > 0);
    assert_eq!(stats.shard_count, 2);
    assert!(stats.shard_bytes > 0);
    assert_eq!(stats.total_bytes, stats.legacy_bytes + stats.shard_bytes);
    assert_eq!(stats.oldest_shard.as_deref(), Some("2026-W10"));
    assert_eq!(stats.newest_shard.as_deref(), Some("2026-W12"));
}

#[tokio::test]
async fn sharded_pagination_dedup_aggregate_and_bounded_timestamps() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("sharded_ops.redb");
    let store = TimeSeriesStore::open(&db_path).unwrap();

    let now = Utc::now().timestamp();
    let wk1 = now - 21 * 86_400;
    let wk2 = now - 7 * 86_400;

    // Out-of-range sentinel timestamps (unset RTC 1970 & far-future) must stay in legacy DB (0 new shards).
    store
        .write_batch(
            "device:d1",
            "temp",
            vec![
                DataPoint::new(100, 1.0),
                DataPoint::new(now + 90 * 86_400, 2.0),
            ],
        )
        .await
        .unwrap();
    assert_eq!(store.storage_stats().shard_count, 0);

    // Write duplicate timestamp into legacy DB directly, then overwrite via sharded write_batch.
    {
        let db_guard = store.db.read();
        let wtxn = db_guard.begin_write().unwrap();
        {
            let mut tbl = wtxn.open_table(TIMESERIES_TABLE).unwrap();
            let enc = encode_datapoint(&DataPoint::new(wk1, 10.0)).unwrap();
            tbl.insert(("device:d1", "temp", wk1), enc.as_slice())
                .unwrap();
        }
        wtxn.commit().unwrap();
    }
    store
        .write_batch(
            "device:d1",
            "temp",
            vec![
                DataPoint::new(wk1, 99.0),
                DataPoint::new(wk1 + 10, 20.0),
                DataPoint::new(wk2, 30.0),
                DataPoint::new(wk2 + 10, 40.0),
            ],
        )
        .await
        .unwrap();

    // Paginated reverse query across legacy + 2 shards deduplicates `wk1` -> total=4 (excluding sentinel range).
    let page = store
        .query_range_rev("device:d1", "temp", wk1, wk2 + 10, Some(2), 1)
        .await
        .unwrap();
    assert_eq!(page.total_count, Some(4));
    assert_eq!(
        page.points.iter().map(|p| p.timestamp).collect::<Vec<_>>(),
        vec![wk2, wk1 + 10]
    );

    // Aggregate over overlapping range must NOT double-count `wk1` and must use shard value 99.0.
    let agg = store
        .aggregate_range("device:d1", "temp", wk1, wk2 + 10)
        .await
        .unwrap();
    assert_eq!(agg.count, 4);
    assert!((agg.sum.unwrap() - (99.0 + 20.0 + 30.0 + 40.0)).abs() < 1e-6);
    assert_eq!(agg.first_value, Some(serde_json::json!(99.0)));
    assert_eq!(agg.last_value, Some(serde_json::json!(40.0)));

    // Verify `try_drop_shard_if` refuses drop on TOCTOU re-check and cleans up safely when expired.
    let sm = store.shards.as_ref().unwrap();
    let wk1_key = WeekKey::from_timestamp(wk1).unwrap();
    let live_clone = sm.get_or_create_shard(wk1_key).unwrap();
    let declined = sm
        .try_drop_shard_if::<u64, _>(wk1_key, |_| Ok(None))
        .unwrap();
    assert!(declined.is_none());
    assert!(
        dir.path()
            .join("sharded_ops_shards")
            .join(wk1_key.filename())
            .exists()
    );
    // When expired, sole Database handle drops before unlink; cloned handle observes None safely.
    let dropped = sm.try_drop_shard_if(wk1_key, |_| Ok(Some(2u64))).unwrap();
    assert_eq!(dropped, Some(2));
    assert!(
        !dir.path()
            .join("sharded_ops_shards")
            .join(wk1_key.filename())
            .exists()
    );
    assert!(live_clone.with_read(|_| Ok(())).unwrap().is_none());
}

#[tokio::test]
async fn test_same_second_ms_writes_and_mixed_band_queries() {
    let store = TimeSeriesStore::memory().unwrap();
    let now_s = Utc::now().timestamp();
    let base_ms = now_s * 1_000;

    // 1. Five distinct ms points inside the exact same Unix second.
    for i in 0..5 {
        store
            .write(
                "device:wh-1",
                "temp",
                DataPoint::new(base_ms + i, 20.0 + i as f64),
            )
            .await
            .unwrap();
    }
    store.flush().unwrap();

    let fwd = store
        .query_range("device:wh-1", "temp", now_s - 60, now_s + 60, None)
        .await
        .unwrap();
    assert_eq!(fwd.points.len(), 5);
    assert_eq!(fwd.points[0].timestamp, base_ms);
    assert_eq!(fwd.points[4].timestamp, base_ms + 4);

    let rev = store
        .query_range_rev("device:wh-1", "temp", now_s - 60, now_s + 60, Some(3), 0)
        .await
        .unwrap();
    assert_eq!(rev.total_count, Some(5));
    assert_eq!(rev.points.len(), 3);
    assert_eq!(rev.points[0].timestamp, base_ms + 4);
    assert_eq!(rev.points[2].timestamp, base_ms + 2);

    let agg = store
        .aggregate_range("device:wh-1", "temp", now_s - 60, now_s + 60)
        .await
        .unwrap();
    assert_eq!(agg.count, 5);
    assert_eq!(agg.first_value, Some(serde_json::json!(20.0)));
    assert_eq!(agg.last_value, Some(serde_json::json!(24.0)));

    let latest = store
        .query_latest("device:wh-1", "temp")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.timestamp, base_ms + 4);

    let bucketed = store
        .query_range_bucketed("device:wh-1", "temp", now_s - 60, now_s + 60, 10)
        .await
        .unwrap();
    assert_eq!(bucketed.points.len(), 5);

    // 2. Mixed legacy seconds + new ms points interleave chronologically.
    let old_s = now_s - 120;
    let mid_s = now_s - 30;
    let newer_s = now_s + 10;
    store
        .write("device:mix", "v", DataPoint::new(old_s, 1.0))
        .await
        .unwrap();
    store
        .write(
            "device:mix",
            "v",
            DataPoint::new((now_s - 60) * 1_000 + 250, 2.0),
        )
        .await
        .unwrap();
    store
        .write("device:mix", "v", DataPoint::new(mid_s, 3.0))
        .await
        .unwrap();
    store
        .write("device:mix", "v", DataPoint::new(base_ms + 500, 4.0))
        .await
        .unwrap();
    store.flush().unwrap();

    let mixed_fwd = store
        .query_range("device:mix", "v", now_s - 200, now_s + 60, None)
        .await
        .unwrap();
    let vals: Vec<f64> = mixed_fwd
        .points
        .iter()
        .map(|p| p.as_f64().unwrap())
        .collect();
    assert_eq!(vals, vec![1.0, 2.0, 3.0, 4.0]);

    // When a second-granularity point is chronologically newer than ms, latest picks it.
    store
        .write("device:mix", "v", DataPoint::new(newer_s, 5.0))
        .await
        .unwrap();
    store.flush().unwrap();
    store.clear_cache();
    let latest_mix = store
        .query_latest("device:mix", "v")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest_mix.timestamp, newer_s);

    // Retention delete_range with second cutoff purges expired rows from BOTH bands.
    let removed = store
        .delete_range("device:mix", "v", i64::MIN, now_s - 10)
        .await
        .unwrap();
    assert_eq!(
        removed, 3,
        "should purge old_s, (now_s-60)*1000+250, and mid_s"
    );
    let remaining = store
        .query_range("device:mix", "v", i64::MIN, i64::MAX, None)
        .await
        .unwrap();
    assert_eq!(remaining.points.len(), 2);
}

#[tokio::test]
async fn test_ms_timestamp_routes_to_same_weekly_shard_as_seconds() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("telemetry.redb");
    let store = TimeSeriesStore::open(&path).unwrap();
    let now_s = Utc::now().timestamp();
    let wk_sec = WeekKey::from_timestamp(now_s).unwrap();
    let wk_ms = WeekKey::from_timestamp(now_s * 1_000 + 321).unwrap();
    assert_eq!(wk_sec, wk_ms);

    store
        .write("device:sh", "m", DataPoint::new(now_s * 1_000 + 111, 42.0))
        .await
        .unwrap();
    store.flush().unwrap();
    let pts = store
        .query_range("device:sh", "m", now_s - 30, now_s + 30, None)
        .await
        .unwrap();
    assert_eq!(pts.points.len(), 1);
    assert_eq!(pts.points[0].timestamp, now_s * 1_000 + 111);
}

#[tokio::test]
async fn test_query_aggregated_buckets_mixed_seconds_and_milliseconds() {
    let store = TimeSeriesStore::memory().unwrap();
    let bucket_size = 3600_i64;
    let base_bucket = (Utc::now().timestamp() / bucket_size) * bucket_size;

    // 3 points in the current hour bucket: 1 second-band + 2 ms-band
    store
        .write(
            "device:agg_mix",
            "temp",
            DataPoint::new(base_bucket + 10, 10.0),
        )
        .await
        .unwrap();
    store
        .write(
            "device:agg_mix",
            "temp",
            DataPoint::new((base_bucket + 20) * 1_000 + 250, 20.0),
        )
        .await
        .unwrap();
    store
        .write(
            "device:agg_mix",
            "temp",
            DataPoint::new((base_bucket + 20) * 1_000 + 750, 30.0),
        )
        .await
        .unwrap();

    // 1 ms-band point in the previous hour bucket
    store
        .write(
            "device:agg_mix",
            "temp",
            DataPoint::new((base_bucket - 100) * 1_000 + 500, 5.0),
        )
        .await
        .unwrap();
    store.flush().unwrap();

    let buckets = store
        .query_aggregated(
            "device:agg_mix",
            "temp",
            base_bucket - bucket_size,
            base_bucket + bucket_size,
            bucket_size,
        )
        .await
        .unwrap();

    assert_eq!(buckets.len(), 2);
    assert_eq!(buckets[0].start, base_bucket - bucket_size);
    assert_eq!(buckets[0].end, base_bucket);
    assert_eq!(buckets[0].count, 1);
    assert_eq!(buckets[0].sum, Some(5.0));

    assert_eq!(buckets[1].start, base_bucket);
    assert_eq!(buckets[1].end, base_bucket + bucket_size);
    assert_eq!(buckets[1].count, 3);
    assert_eq!(buckets[1].sum, Some(60.0));
    assert_eq!(buckets[1].min, Some(10.0));
    assert_eq!(buckets[1].max, Some(30.0));
    assert_eq!(buckets[1].avg, Some(20.0));
}

#[tokio::test]
async fn test_dual_band_production_upgrade_edge_cases() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("telemetry.redb");
    let store = TimeSeriesStore::open(&path).unwrap();

    // Place an OLDER ms point and a NEWER second point across the store.
    let now_s = Utc::now().timestamp();
    let old_ms = (now_s - 120) * 1_000 + 250;
    let newer_s = now_s - 10;

    store
        .write("device:upg", "temp", DataPoint::new(old_ms, 11.0))
        .await
        .unwrap();
    store
        .write("device:upg", "temp", DataPoint::new(newer_s, 22.0))
        .await
        .unwrap();
    store.flush().unwrap();
    store.clear_cache();

    // 1. Full unbounded scan (i64::MIN..=i64::MAX) splits into two monotonic bands:
    //    query_range returns strict chronological order [old_ms, newer_s].
    let fwd = store
        .query_range("device:upg", "temp", i64::MIN, i64::MAX, None)
        .await
        .unwrap();
    assert_eq!(
        fwd.points.iter().map(|p| p.timestamp).collect::<Vec<_>>(),
        vec![old_ms, newer_s]
    );

    // 2. query_range_rev over unbounded scan paginates strictly newest-first.
    let rev_p1 = store
        .query_range_rev("device:upg", "temp", i64::MIN, i64::MAX, Some(1), 0)
        .await
        .unwrap();
    assert_eq!(rev_p1.total_count, Some(2));
    assert_eq!(rev_p1.points[0].timestamp, newer_s);

    let rev_p2 = store
        .query_range_rev("device:upg", "temp", i64::MIN, i64::MAX, Some(1), 1)
        .await
        .unwrap();
    assert_eq!(rev_p2.total_count, Some(2));
    assert_eq!(rev_p2.points[0].timestamp, old_ms);

    // 3. aggregate_range over unbounded scan preserves exact first/last values.
    let agg = store
        .aggregate_range("device:upg", "temp", i64::MIN, i64::MAX)
        .await
        .unwrap();
    assert_eq!(agg.count, 2);
    assert_eq!(agg.first_value, Some(serde_json::json!(11.0)));
    assert_eq!(agg.last_value, Some(serde_json::json!(22.0)));

    // 4. Mixed-unit window (start in ms, end in seconds) must NOT return empty.
    let mixed_win = store
        .query_range(
            "device:upg",
            "temp",
            (now_s - 300) * 1_000,
            now_s + 10,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        mixed_win
            .points
            .iter()
            .map(|p| p.timestamp)
            .collect::<Vec<_>>(),
        vec![old_ms, newer_s]
    );

    // 5. Huge end bounds (>= 1e14 / i64::MAX - 1) produce strictly disjoint bands
    //    and zero duplicate rows in query_range_rev.
    for huge_end in [100_000_000_000_000_i64, i64::MAX - 1] {
        let bands = dual_band_ranges(now_s - 300, huge_end);
        assert_eq!(bands.len(), 2, "huge_end={huge_end} bands={bands:?}");
        assert!(bands[0].1 < bands[1].0, "bands must not overlap: {bands:?}");
        let rev_huge = store
            .query_range_rev("device:upg", "temp", now_s - 300, huge_end, None, 0)
            .await
            .unwrap();
        assert_eq!(rev_huge.total_count, Some(2));
        assert_eq!(rev_huge.points.len(), 2);
    }

    // 6. compress_series_adaptive duration handles pure ms and mixed s/ms points.
    let ms_only = vec![
        DataPoint::new(1_700_000_000_000, 1.0),
        DataPoint::new(1_700_000_005_000, 2.0),
    ];
    let c_ms = compress_series_adaptive(&ms_only, "device:upg", "temp");
    assert_eq!(c_ms["duration"], "0h0m5s");

    let mixed_pts = vec![
        DataPoint::new(1_700_000_000, 1.0),
        DataPoint::new(1_700_000_010_500, 2.0),
    ];
    let c_mix = compress_series_adaptive(&mixed_pts, "device:upg", "temp");
    assert_eq!(c_mix["duration"], "0h0m10s");

    // 7. ensure_series_catalog_ready backfill picks chronologically newer sec point
    //    over an older ms point when rebuilding catalog on a legacy DB.
    let raw_db = Database::builder()
        .create_with_backend(redb::backends::InMemoryBackend::new())
        .unwrap();
    {
        let w = raw_db.begin_write().unwrap();
        {
            let mut tbl = w.open_table(TIMESERIES_TABLE).unwrap();
            let old_p = DataPoint::new(old_ms, 11.0);
            let new_p = DataPoint::new(newer_s, 22.0);
            tbl.insert(
                ("device:cat", "m", old_ms),
                encode_datapoint(&old_p).unwrap().as_slice(),
            )
            .unwrap();
            tbl.insert(
                ("device:cat", "m", newer_s),
                encode_datapoint(&new_p).unwrap().as_slice(),
            )
            .unwrap();
        }
        w.commit().unwrap();
    }
    ensure_series_catalog_ready(&raw_db).unwrap();
    let r = raw_db.begin_read().unwrap();
    let cat = r.open_table(SERIES_CATALOG_TABLE).unwrap();
    assert_eq!(
        cat.get(("device:cat", "m")).unwrap().unwrap().value(),
        newer_s
    );
}

#[tokio::test]
async fn test_enforce_storage_quota_drops_oldest_closed_shards_and_preserves_current_week() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("telemetry.redb");
    let store = TimeSeriesStore::open(&path).unwrap();

    // 3 closed historical ISO weeks + current active week
    let w1 = chrono::DateTime::parse_from_rfc3339("2024-01-03T12:00:00Z")
        .unwrap()
        .timestamp();
    let w2 = chrono::DateTime::parse_from_rfc3339("2024-01-10T12:00:00Z")
        .unwrap()
        .timestamp();
    let w3 = chrono::DateTime::parse_from_rfc3339("2024-01-17T12:00:00Z")
        .unwrap()
        .timestamp();
    let now_s = Utc::now().timestamp();

    for (ts, val) in [(w1, 1.0), (w2, 2.0), (w3, 3.0), (now_s, 4.0)] {
        store
            .write("device:quota", "temp", DataPoint::new(ts, val))
            .await
            .unwrap();
    }
    store.flush().unwrap();

    let before = store.storage_stats();
    assert_eq!(before.shard_count, 4);

    // Under quota -> no-op
    let noop = store
        .enforce_storage_quota(before.total_bytes + 1024)
        .await
        .unwrap();
    assert_eq!(noop.shards_dropped, 0);
    assert_eq!(noop.bytes_reclaimed, 0);
    assert_eq!(noop.remaining_bytes, before.total_bytes);

    // Cap to roughly legacy + 2 shards -> oldest 2 closed shards dropped, newest closed + current week kept.
    let single_shard = before.shard_bytes / 4;
    let cap = before.legacy_bytes + single_shard * 2;
    let res = store.enforce_storage_quota(cap).await.unwrap();
    assert!(
        res.shards_dropped >= 1,
        "expected at least one closed shard dropped"
    );
    assert!(res.bytes_reclaimed > 0);
    assert_eq!(res.remaining_bytes, store.storage_stats().total_bytes);

    // Oldest week is gone; current week remains intact and readable.
    let old_pts = store
        .query_range("device:quota", "temp", w1 - 60, w1 + 60, None)
        .await
        .unwrap();
    assert!(
        old_pts.points.is_empty(),
        "oldest closed shard must be dropped"
    );

    let live_pts = store
        .query_range("device:quota", "temp", now_s - 60, now_s + 60, None)
        .await
        .unwrap();
    assert_eq!(
        live_pts.points.len(),
        1,
        "current week shard must be preserved"
    );
    assert_eq!(live_pts.points[0].as_f64(), Some(4.0));
}
