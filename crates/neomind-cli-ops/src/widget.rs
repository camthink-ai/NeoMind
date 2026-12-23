use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use serde_json::json;
use std::fs;
use std::path::Path;

/// Widget type categories for scaffolding
const WIDGET_CATEGORIES: &[&str] = &["chart", "gauge", "stat", "table", "image", "custom"];

/// Scaffold a new widget component directory with manifest.json and bundle.js IIFE template.
/// This generates files locally under the project data directory — it does NOT call the API.
/// The user (or AI) then edits the files and installs via `neomind widget install`.
pub fn create_widget(
    name: &str,
    widget_type: &str,
    output_dir: Option<&str>,
) -> Result<CliResponse> {
    // Validate widget type
    if !WIDGET_CATEGORIES.contains(&widget_type) {
        return Ok(CliResponse::error(
            format!(
                "Invalid widget type '{}'. Must be one of: {}",
                widget_type,
                WIDGET_CATEGORIES.join(", ")
            ),
            "INVALID_TYPE",
        ));
    }

    // Generate a slug-style ID from name (ASCII-only for valid JS global names)
    let widget_id: String = name
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    // Collapse multiple consecutive hyphens
    let widget_id: String = widget_id
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let widget_id = if widget_id.is_empty() {
        // Non-ASCII name: generate a fallback ID from widget type + hash
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut hasher);
        let hash = hasher.finish() % 10000;
        format!("{}-{:04}", widget_type, hash)
    } else {
        widget_id
    };

    let global_name = format!("NeoMind{}", to_pascal_case(&widget_id));

    // Determine output directory: use data/frontend-components/{widget_id} by default
    let dir_path = if let Some(custom) = output_dir {
        Path::new(custom).to_path_buf()
    } else {
        let data_dir = crate::auto_auth::data_dir_for_paths();
        Path::new(&data_dir)
            .join("frontend-components")
            .join(&widget_id)
    };

    // Create directory
    fs::create_dir_all(&dir_path)?;

    // Generate manifest.json
    let manifest = json!({
        "id": widget_id,
        "name": {
            "en": name,
            "zh": name
        },
        "description": {
            "en": format!("{} widget", name),
            "zh": format!("{}组件", name)
        },
        "icon": get_icon_for_type(widget_type),
        "category": widget_type,
        "global_name": global_name,
        "export_name": "default",
        "size_constraints": {
            "min_width": 2,
            "min_height": 2
        },
        "has_data_source": true,
        "max_data_sources": 1,
        "config_schema": {
            "type": "object",
            "properties": {}
        },
        "default_config": {}
    });

    let manifest_path = dir_path.join("manifest.json");
    fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;

    // Generate bundle.js IIFE template
    let bundle_template = generate_bundle_template(&widget_id, &global_name, widget_type);
    let bundle_path = dir_path.join("bundle.js");
    fs::write(&bundle_path, bundle_template)?;

    let dir_str = dir_path.display().to_string();
    Ok(CliResponse::success(
        json!({
            "id": widget_id,
            "name": name,
            "type": widget_type,
            "directory": dir_str,
            "registered": false,
            "files": [
                { "name": "manifest.json", "path": manifest_path.display().to_string() },
                { "name": "bundle.js", "path": bundle_path.display().to_string() }
            ]
        }),
        // Scaffold ≠ deliverable: bundle.js is a TYPE TEMPLATE, and the
        // scaffold is not registered until `widget install`. Both facts
        // were missed live (round 7): the model treated the gauge template
        // as the finished component and moved straight to adding it to a
        // dashboard. State the whole pipeline in the success message.
        format!(
            "Widget scaffold created (TEMPLATE code, not yet registered): {dir_str}. \
             Next: 1) edit bundle.js to implement the component, \
             2) `neomind widget install {widget_id}` to register, \
             3) shell {{command:\"neomind dashboard add-components <dashboard-id>\", \
             params:[{{id:\"c1\",type:\"{widget_id}\",position:{{x:0,y:0,w:4,h:3}}}}]}}. \
             Shortcut: re-run create with --install to scaffold AND register in one step."
        ),
    ))
}

/// Generate IIFE bundle.js template following NeoMind-Dashboard-Components standards.
/// Uses `window.React` and `window.jsxRuntime` — no build tools needed.
fn generate_bundle_template(widget_id: &str, global_name: &str, widget_type: &str) -> String {
    let component_name = to_pascal_case(widget_id);

    // Common card shell style: border + rounded corners + card background
    let card_style = "width: '100%', height: '100%', border: '1px solid var(--color-border)', borderRadius: '0.5rem', background: 'var(--color-card)', overflow: 'hidden'";

    // Different templates based on widget type
    let component_body = match widget_type {
        "chart" => format!(
            r#"  // Chart widget — line chart over props.dataSource (array of {{value, timestamp}})
  const {{ useEffect, useRef }} = React;
  const containerRef = useRef(null);

  useEffect(() => {{
    const container = containerRef.current;
    if (!container) return;
    const data = Array.isArray(props.dataSource) ? props.dataSource : [];

    // Canvas can't use var(--*) directly — resolve design tokens per draw
    const draw = () => {{
      const canvas = container.querySelector('canvas');
      if (!canvas || container.clientWidth === 0) return;
      const css = getComputedStyle(container);
      const lineColor = css.getPropertyValue('--color-primary').trim() || '#3b82f6';
      const textColor = css.getPropertyValue('--color-text-muted').trim() || '#94a3b8';
      const gridColor = css.getPropertyValue('--color-border').trim() || '#e2e8f0';

      const dpr = window.devicePixelRatio || 1;
      const w = container.clientWidth;
      const h = container.clientHeight;
      canvas.width = w * dpr;
      canvas.height = h * dpr;
      const ctx = canvas.getContext('2d');
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);
      if (data.length === 0) return;

      const pts = data.map(d => Number(d && d.value)).filter(v => Number.isFinite(v));
      if (pts.length === 0) return;
      const min = Math.min.apply(null, pts);
      const max = Math.max.apply(null, pts);
      const span = (max - min) || 1;

      const pad = {{ top: 10, right: 12, bottom: 20, left: 40 }};
      const iw = Math.max(w - pad.left - pad.right, 10);
      const ih = Math.max(h - pad.top - pad.bottom, 10);
      const xAt = i => pad.left + (pts.length === 1 ? iw / 2 : (i / (pts.length - 1)) * iw);
      const yAt = v => pad.top + ih - ((v - min) / span) * ih;

      // Gridlines + value labels
      ctx.strokeStyle = gridColor;
      ctx.fillStyle = textColor;
      ctx.font = '10px sans-serif';
      ctx.textAlign = 'right';
      ctx.lineWidth = 1;
      for (let g = 0; g <= 3; g++) {{
        const gy = pad.top + (ih / 3) * g;
        const val = max - (span / 3) * g;
        ctx.beginPath();
        ctx.moveTo(pad.left, gy);
        ctx.lineTo(w - pad.right, gy);
        ctx.stroke();
        ctx.fillText(String(Math.round(val * 100) / 100), pad.left - 6, gy + 3);
      }}

      // Data line
      ctx.strokeStyle = lineColor;
      ctx.lineWidth = 2;
      ctx.beginPath();
      for (let i = 0; i < pts.length; i++) {{
        if (i === 0) ctx.moveTo(xAt(i), yAt(pts[i]));
        else ctx.lineTo(xAt(i), yAt(pts[i]));
      }}
      ctx.stroke();

      // Latest value: dot on the line + label in the top-right corner
      const lx = xAt(pts.length - 1);
      const ly = yAt(pts[pts.length - 1]);
      ctx.fillStyle = lineColor;
      ctx.beginPath();
      ctx.arc(lx, ly, 3, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = textColor;
      ctx.fillText(String(pts[pts.length - 1]), w - pad.right, pad.top + 8);
    }};

    draw();
    // Redraw on container resize (dashboard grid drag/resize)
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(draw) : null;
    if (ro) ro.observe(container);
    return () => {{ if (ro) ro.disconnect(); }};
  }}, [props.dataSource]);

  return React.createElement('div', {{
    style: {{ {card_style}, position: 'relative' }},
    ref: containerRef,
  }},
    React.createElement('canvas', {{ style: {{ position: 'absolute', top: 0, left: 0, width: '100%', height: '100%' }} }}),
    (!Array.isArray(props.dataSource) || props.dataSource.length === 0) &&
      React.createElement('span', {{ style: {{ position: 'absolute', top: 0, left: 0, width: '100%', height: '100%', display: 'flex', alignItems: 'center', justifyContent: 'center', color: 'var(--color-text-muted)' }} }}, '{component_name} Chart')
  );"#
        ),
        "gauge" => format!(
            r#"  // Gauge widget — displays a single metric value
  const value = props.dataSource?.[0]?.value ?? 0;
  const max = props.config?.max ?? 100;

  return React.createElement('div', {{
    style: {{ {card_style}, display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center' }},
  }},
    React.createElement('div', {{ style: {{ fontSize: '2rem', fontWeight: 'bold', color: 'var(--color-text-primary)' }} }}, String(value)),
    React.createElement('div', {{ style: {{ color: 'var(--color-text-muted)', marginTop: '0.5rem' }} }}, '{component_name}'),
    React.createElement('div', {{ style: {{ width: '80%', height: '4px', background: 'var(--color-border)', borderRadius: '2px', marginTop: '1rem' }} }},
      React.createElement('div', {{ style: {{ width: Math.min(value / max * 100, 100) + '%', height: '100%', background: 'var(--color-success)', borderRadius: '2px' }}}})
    )
  );"#
        ),
        "stat" => format!(
            r#"  // Stat widget — displays a key metric with label
  const value = props.dataSource?.[0]?.value ?? '-';
  const label = props.config?.label ?? '{component_name}';

  return React.createElement('div', {{
    style: {{ {card_style}, display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', padding: '1rem' }},
  }},
    React.createElement('div', {{ style: {{ fontSize: '2.5rem', fontWeight: 'bold', color: 'var(--color-text-primary)' }} }}, String(value)),
    React.createElement('div', {{ style: {{ fontSize: '0.875rem', color: 'var(--color-text-muted)', marginTop: '0.25rem' }} }}, label)
  );"#
        ),
        "table" => format!(
            r#"  // Table widget — displays data in tabular form
  const rows = props.dataSource ?? [];

  return React.createElement('div', {{
    style: {{ {card_style}, overflow: 'auto', padding: '0.5rem' }},
  }},
    React.createElement('table', {{ style: {{ width: '100%', borderCollapse: 'collapse' }} }},
      React.createElement('thead', null,
        React.createElement('tr', null,
          ['Timestamp', 'Value'].map(h =>
            React.createElement('th', {{
              key: h,
              style: {{ padding: '0.5rem', textAlign: 'left', borderBottom: '1px solid var(--color-border)', color: 'var(--color-text-muted)', fontSize: '0.75rem' }}
            }}, h)
          )
        )
      ),
      React.createElement('tbody', null,
        rows.slice(0, 10).map((row, i) =>
          React.createElement('tr', {{ key: i }},
            React.createElement('td', {{ style: {{ padding: '0.5rem', borderBottom: '1px solid var(--color-border)', fontSize: '0.875rem' }} }},
              row.timestamp ?? ''),
            React.createElement('td', {{ style: {{ padding: '0.5rem', borderBottom: '1px solid var(--color-border)', fontSize: '0.875rem' }} }},
              String(row.value ?? ''))
          )
        )
      )
    )
  );"#
        ),
        "image" => format!(
            r#"  // Image widget — displays an image from data source
  const imageUrl = props.config?.url ?? '';
  const alt = props.config?.alt ?? '{component_name}';

  return React.createElement('div', {{
    style: {{ {card_style}, display: 'flex', alignItems: 'center', justifyContent: 'center' }},
  }},
    imageUrl
      ? React.createElement('img', {{ src: imageUrl, alt, style: {{ maxWidth: '100%', maxHeight: '100%', objectFit: 'contain' }} }})
      : React.createElement('span', {{ style: {{ color: 'var(--color-text-muted)' }} }}, '{component_name} Image')
  );"#
        ),
        _ => format!(
            r#"  // Custom widget — implement your logic here
  return React.createElement('div', {{
    style: {{ {card_style}, display: 'flex', alignItems: 'center', justifyContent: 'center' }},
  }},
    React.createElement('span', {{ style: {{ color: 'var(--color-text-muted)' }} }}, '{component_name}')
  );"#
        ),
    };

    format!(
        r#"// {component_name} Widget — {widget_id}
// Generated by neomind widget create
// NeoMind Dashboard Component (IIFE format)
//
// Runtime: uses window.React and window.jsxRuntime (provided by NeoMind)
// Styling: CSS variables only (var(--color-*), var(--spacing-*), etc.)
// Container: must fill w-full h-full

(function(global) {{
  'use strict';

  var React = global.React;
  var jsxRuntime = global.jsxRuntime;

  function {component_name}(props) {{
{component_body}
  }}

  // Assign to global for NeoMind component registry
  global['{global_name}'] = {component_name};

}})(window);
"#
    )
}

fn to_pascal_case(s: &str) -> String {
    s.split('-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect()
}

fn get_icon_for_type(widget_type: &str) -> &'static str {
    match widget_type {
        "chart" => "bar-chart-2",
        "gauge" => "gauge",
        "stat" => "activity",
        "table" => "table",
        "image" => "image",
        _ => "box",
    }
}

/// Resolve a widget `name` that may be a plain string or an i18n object
/// (`{"en":"...","zh":"..."}`). Prefer `en`, then `zh`, then any string value.
fn display_i18n_name(name: &serde_json::Value) -> String {
    if let Some(s) = name.as_str() {
        return s.to_string();
    }
    if let Some(obj) = name.as_object() {
        for key in ["en", "zh", "zh-CN", "zh_CN"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str())
                && !s.is_empty()
            {
                return s.to_string();
            }
        }
        for v in obj.values() {
            if let Some(s) = v.as_str()
                && !s.is_empty()
            {
                return s.to_string();
            }
        }
    }
    "(unnamed)".to_string()
}

/// Extract compact summary items for extension-contributed dashboard components.
fn summarize_extension_widgets(ext_data: &serde_json::Value) -> Vec<serde_json::Value> {
    let Some(items) = extract_list_array(ext_data, "components") else {
        return Vec::new();
    };
    items
        .iter()
        .map(|w| {
            let id = w
                .get("type")
                .or_else(|| w.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let mut entry = json!({
                "id": id,
                "name": w.get("name").map(display_i18n_name).unwrap_or_else(|| "(unnamed)".to_string()),
                "category": w.get("category").and_then(|v| v.as_str()).unwrap_or("extension"),
                "source": "extension",
                "has_data_source": w.get("has_data_source").and_then(|v| v.as_bool()).unwrap_or(false),
            });
            if let Some(ext_id) = w.get("extension_id").and_then(|v| v.as_str()) {
                entry["extension_id"] = json!(ext_id);
            }
            if let Some(desc) = w.get("description").and_then(|v| v.as_str())
                && !desc.is_empty() {
                    entry["description"] = json!(desc);
                }
            entry
        })
        .collect()
}

/// Find a single extension-contributed dashboard component by its `type` (or `id`).
fn find_extension_widget(ext_data: &serde_json::Value, id: &str) -> Option<serde_json::Value> {
    let items = extract_list_array(ext_data, "components")?;
    items.into_iter().find(|w| {
        w.get("type").and_then(|v| v.as_str()) == Some(id)
            || w.get("id").and_then(|v| v.as_str()) == Some(id)
    })
}

/// Produce a placeholder JSON value from a JSON Schema property definition.
fn sample_value_from_schema(prop: &serde_json::Value, key: &str) -> serde_json::Value {
    if let Some(default) = prop.get("default")
        && !default.is_null()
    {
        return default.clone();
    }
    if let Some(first_enum) = prop
        .get("enum")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
    {
        return first_enum.clone();
    }
    match prop.get("type").and_then(|v| v.as_str()).unwrap_or("") {
        "boolean" => json!(false),
        "integer" | "number" => json!(0),
        "array" => json!([]),
        "object" => {
            let mut obj = serde_json::Map::new();
            if let Some(sub) = prop.get("properties").and_then(|v| v.as_object()) {
                for (k, v) in sub {
                    obj.insert(k.clone(), sample_value_from_schema(v, k));
                }
            }
            serde_json::Value::Object(obj)
        }
        _ => json!(format!("<{}>", key)),
    }
}

/// Synthesize a ready-to-copy `neomind dashboard add-components` example
/// payload for ANY widget (built-in, extension-provided, marketplace, or
/// custom). Gives AI agents the exact JSON structure (`id`, `type`, `title`,
/// `position`, `data_source`, `display`, `config`) without guessing.
fn build_usage_example(id: &str, component: &serde_json::Value, source: &str) -> serde_json::Value {
    let title = component
        .get("name")
        .map(display_i18n_name)
        .filter(|s| s != "(unnamed)")
        .unwrap_or_else(|| id.to_string());

    // Size from size_constraints (built-in / community) or default_size (extension)
    let sc = component.get("size_constraints");
    let ds_size = component.get("default_size");
    let w = sc
        .and_then(|s| {
            s.get("default_w")
                .or_else(|| s.get("min_w"))
                .or_else(|| s.get("min_width"))
        })
        .or_else(|| ds_size.and_then(|s| s.get("w").or_else(|| s.get("width"))))
        .and_then(|v| v.as_u64())
        .unwrap_or(4);
    let h = sc
        .and_then(|s| {
            s.get("default_h")
                .or_else(|| s.get("min_h"))
                .or_else(|| s.get("min_height"))
        })
        .or_else(|| ds_size.and_then(|s| s.get("h").or_else(|| s.get("height"))))
        .and_then(|v| v.as_u64())
        .unwrap_or(3);

    let has_data_source = component
        .get("has_data_source")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let has_device_binding = component
        .get("has_device_binding")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut item = json!({
        "id": format!("{}-1", id),
        "type": id,
        "title": title,
        "position": { "x": 0, "y": 0, "w": w, "h": h }
    });

    // 1. data_source tailored by widget type & source
    let mut notes: Vec<String> = Vec::new();
    match id {
        "agent-monitor-widget" => {
            item["data_source"] = json!({
                "type": "agent",
                "agentId": "<agent-id>"
            });
            notes.push(
                "Bind the target agent in `data_source` (`type: \"agent\"`, `agentId`), NOT inside `config`. Run `neomind agent list` to get valid agent IDs.".to_string(),
            );
        }
        "ai-analyst" => {
            item["data_source"] = json!([{
                "type": "telemetry",
                "source": "device",
                "id": "<device-id>",
                "field": "<metric-name>",
                "mode": "timeseries",
                "sourceId": "<device-id>",
                "metricId": "<metric-name>",
                "timeRange": 1,
                "limit": 50,
                "timeWindow": { "type": "last_24hours" }
            }]);
            notes.push(
                "`data_source` is optional context telemetry; customize `config.systemPrompt`, `config.modelId`, or `config.contextWindowSize` (1-100).".to_string(),
            );
        }
        "toggle-switch" => {
            item["data_source"] = json!({
                "type": "command",
                "source": "device",
                "id": "<device-id>",
                "field": "<command-name>",
                "deviceId": "<device-id>",
                "command": "<command-name>"
            });
            notes.push(
                "Use `type: \"command\"` with a real device command from `neomind device get <device-id>` (or `type: \"extension-command\"`). Supports `config.controlMode`: `dialog` (default), `switch`, `slider`, or `segmented`.".to_string(),
            );
        }
        "gauge" => {
            item["data_source"] = json!({
                "type": "telemetry",
                "source": "device",
                "id": "<device-id>",
                "field": "<metric-name>",
                "mode": "latest",
                "sourceId": "<device-id>",
                "metricId": "<metric-name>"
            });
            notes.push(
                "Also accepts `source: \"system\"` (`id: \"host\"` / `\"neomind\"`, `metricId: \"cpu_usage\"`). Customize `config.variant` (`arc|semi|ring`), `min`, `max`, `unit`, `warningThreshold`, `dangerThreshold`.".to_string(),
            );
        }
        "kpi-group" => {
            item["data_source"] = json!([
                {
                    "type": "system",
                    "source": "system",
                    "id": "host",
                    "field": "cpu_usage",
                    "metricId": "cpu_usage",
                    "mode": "latest"
                },
                {
                    "type": "system",
                    "source": "system",
                    "id": "host",
                    "field": "memory_percent",
                    "metricId": "memory_percent",
                    "mode": "latest"
                }
            ]);
            notes.push(
                "Pass 2 to 6 DataSource entries (device, system, extension, transform, or ai metrics) in `data_source`.".to_string(),
            );
        }
        "status-table" => {
            item["data_source"] = json!([
                {
                    "type": "system",
                    "source": "system",
                    "id": "host",
                    "field": "cpu_usage",
                    "metricId": "cpu_usage",
                    "mode": "timeseries"
                }
            ]);
            notes.push(
                "Set `config.tableMode` to `\"metrics\"` (with `data_source` entries) or `\"devices\"` (lists all registered devices without needing `data_source`).".to_string(),
            );
        }
        "device-card" => {
            item["data_source"] = json!({
                "type": "device",
                "source": "device",
                "id": "<device-id>",
                "sourceId": "<device-id>"
            });
            notes.push(
                "Bind a whole device via `data_source` (`type: \"device\"`, `sourceId`). Optionally set `config.selectedMetrics` and `config.quickCommands`.".to_string(),
            );
        }
        "line-chart" | "area-chart" | "bar-chart" | "sparkline" | "image-history" => {
            item["data_source"] = json!({
                "type": "telemetry",
                "source": "device",
                "id": "<device-id>",
                "field": "<metric-name>",
                "mode": "timeseries",
                "sourceId": "<device-id>",
                "metricId": "<metric-name>",
                "timeRange": 1,
                "limit": 50,
                "timeWindow": { "type": "last_24hours" }
            });
        }
        "map-display" | "custom-layer" | "video-display" | "web-display" | "markdown-display"
        | "section-header" | "clock-banner" | "alert-feed" => {
            // Configured primarily via `config` (bindings / src / content / options)
        }
        _ if source == "extension" && has_data_source => {
            let ext_id = component
                .get("extension_id")
                .and_then(|v| v.as_str())
                .unwrap_or("<extension-id>");
            item["data_source"] = json!({
                "type": "extension-metric",
                "source": "extension",
                "id": ext_id,
                "field": "<COMMAND>:<FIELD>",
                "mode": "timeseries",
                "extensionId": ext_id,
                "extensionMetric": "<COMMAND>:<FIELD>"
            });
            notes.push(format!(
                "Discover `<COMMAND>:<FIELD>` via `neomind extension get {}`.",
                ext_id
            ));
        }
        _ if has_data_source => {
            item["data_source"] = json!({
                "type": "telemetry",
                "source": "device",
                "id": "<device-id>",
                "field": "<metric-name>",
                "mode": "latest",
                "sourceId": "<device-id>",
                "metricId": "<metric-name>",
                "timeRange": 1,
                "limit": 50
            });
        }
        _ => {}
    }

    // 2. display & config seeded from default_config + config_schema + complex built-in templates
    let mut display_obj = serde_json::Map::new();
    let mut config_obj = serde_json::Map::new();

    if let Some(def_cfg) = component.get("default_config").and_then(|v| v.as_object()) {
        // Built-in manifests wrap defaults as {"display": {...}, "config": {...}};
        // community & extension manifests store flat config keys directly.
        let is_enveloped = def_cfg.contains_key("display") || def_cfg.contains_key("config");
        if is_enveloped {
            if let Some(d) = def_cfg.get("display").and_then(|v| v.as_object()) {
                for (k, v) in d {
                    display_obj.insert(k.clone(), v.clone());
                }
            }
            if let Some(c) = def_cfg.get("config").and_then(|v| v.as_object()) {
                for (k, v) in c {
                    config_obj.insert(k.clone(), v.clone());
                }
            }
        } else {
            for (k, v) in def_cfg {
                config_obj.insert(k.clone(), v.clone());
            }
        }
    }

    // Fill concrete examples for complex built-in widgets so AI sees exact nested shapes
    match id {
        "led-indicator" => {
            config_obj
                .entry("variant".to_string())
                .or_insert_with(|| json!("badge-card"));
            config_obj.entry("rules".to_string()).or_insert_with(|| {
                json!([
                    { "threshold": { "operator": ">", "value": 80 }, "state": "error", "label": "High" },
                    { "threshold": { "operator": ">=", "value": 0 }, "state": "on", "label": "Normal" }
                ])
            });
            notes.push(
                "Use `config.variant`: `badge-card` for compact h=1 status strips, and `\"label\": \"{{value}}\"` in a rule to render dynamic values like Wi-Fi SSID.".to_string(),
            );
        }
        "progress-bar" => {
            notes.push(
                "Supports `config.variant`: `default`, `segmented`, `icon` (with `icon` / `iconColor`), or `circular`.".to_string(),
            );
        }
        "markdown-display" => {
            config_obj
                .entry("variant".to_string())
                .or_insert_with(|| json!("callout"));
            notes.push(
                "Supports static `config.content` OR optional live `data_source` (`source: \"system\"`, `id: \"neomind\"`, `metricId: \"services_summary_md\"` or `\"host_summary_md\"`). Variants: `default`, `compact`, `callout`, `minimal`.".to_string(),
            );
        }
        "map-display" => {
            config_obj
                .entry("autoRegionMarker".to_string())
                .or_insert_with(|| json!(true));
            config_obj.insert(
                "bindings".to_string(),
                json!([{
                    "id": "m1",
                    "type": "metric",
                    "name": "Sensor 1",
                    "dataSource": {
                        "type": "telemetry",
                        "source": "device",
                        "id": "<device-id>",
                        "field": "<metric-name>",
                        "mode": "latest",
                        "sourceId": "<device-id>",
                        "metricId": "<metric-name>"
                    },
                    "position": "auto"
                }]),
            );
            notes.push(
                "Add map markers in `config.bindings` (`position`: `{lat, lng}` or `\"auto\"`). Leave `config.center` omitted with `autoRegionMarker: true` to auto-center on the client region offline.".to_string(),
            );
        }
        "custom-layer" => {
            config_obj.insert(
                "bindings".to_string(),
                json!([{
                    "id": "b1",
                    "type": "metric",
                    "name": "Temp",
                    "dataSource": {
                        "type": "telemetry",
                        "source": "device",
                        "id": "<device-id>",
                        "field": "<metric-name>",
                        "mode": "latest",
                        "sourceId": "<device-id>",
                        "metricId": "<metric-name>"
                    },
                    "position": { "x": 30, "y": 40 },
                    "fontSize": "sm"
                }]),
            );
            notes.push(
                "Add overlay elements in `config.bindings`; `position.x/y` are 0-100 percentage coordinates on the canvas.".to_string(),
            );
        }
        "video-display" => {
            config_obj
                .entry("src".to_string())
                .or_insert_with(|| json!("https://example.com/stream/index.m3u8"));
        }
        "web-display" => {
            config_obj
                .entry("src".to_string())
                .or_insert_with(|| json!("https://example.com"));
        }
        "image-display" => {
            config_obj
                .entry("src".to_string())
                .or_insert_with(|| json!("https://example.com/snapshot.jpg"));
        }
        _ => {
            // For custom / marketplace / extension widgets with a flat JSON Schema,
            // populate missing schema properties with defaults or typed placeholders.
            if source != "builtin"
                && let Some(props) = component
                    .get("config_schema")
                    .and_then(|s| s.get("properties"))
                    .and_then(|p| p.as_object())
            {
                for (k, prop_schema) in props {
                    config_obj
                        .entry(k.clone())
                        .or_insert_with(|| sample_value_from_schema(prop_schema, k));
                }
            }
        }
    }

    if has_device_binding && id != "device-card" {
        config_obj
            .entry("deviceBinding".to_string())
            .or_insert_with(|| json!({ "deviceId": "<device-id>" }));
        notes.push(
            "This component uses device binding (`config.deviceBinding.deviceId`). Run `neomind device list` for valid device IDs.".to_string(),
        );
    }

    if !display_obj.is_empty() {
        item["display"] = serde_json::Value::Object(display_obj);
    }
    if !config_obj.is_empty() {
        item["config"] = serde_json::Value::Object(config_obj);
    }

    let mut usage = json!({
        "command": "neomind dashboard add-components <DASHBOARD_ID>",
        "params": [item]
    });
    if !notes.is_empty() {
        usage["notes"] = json!(notes.join(" "));
    }
    usage
}

/// List all available widgets with compact summary across every source:
/// 1) installed community / marketplace / custom widgets (`/frontend-components`)
/// 2) extension-provided dashboard widgets (`/extensions/dashboard-components`)
/// 3) built-in widget types (`builtin_types` from `neomind_core::dashboard::BUILTIN_WIDGET_TYPES`)
///
/// Full manifest & `config_schema` for any widget (built-in, custom/market, or
/// extension-provided) is available via `neomind widget get <id>`.
pub async fn list_widgets(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/frontend-components").await?;
    // Best-effort fetch of extension-provided dashboard components so CLI/AI
    // sees all 4 widget sources in a single discovery call.
    let ext_widgets = match client.get("/extensions/dashboard-components").await {
        Ok(ext_data) => summarize_extension_widgets(&ext_data),
        Err(_) => Vec::new(),
    };
    let ext_count = ext_widgets.len();

    let widgets = extract_list_array(&data, "components");

    let Some(widgets) = widgets else {
        return Ok(CliResponse::success(data, "Widgets listed"));
    };

    let total = widgets.len();
    let summary: Vec<serde_json::Value> = widgets
        .iter()
        .map(|w| {
            let mut entry = json!({
                "id": w.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                "name": w.get("name").map(display_i18n_name).unwrap_or_else(|| "(unnamed)".to_string()),
                "category": w.get("category").and_then(|v| v.as_str()).unwrap_or("unknown"),
                "version": w.get("version").and_then(|v| v.as_str()).unwrap_or("?"),
            });
            if let Some(src) = w.get("source").and_then(|v| v.as_str()) {
                entry["source"] = json!(src);
            }
            entry
        })
        .collect();

    // Built-in types come straight from the API response (sourced from
    // `neomind_core::dashboard::BUILTIN_WIDGET_TYPES` on the server) — the
    // CLI never hardcodes widget type names itself.
    let builtin_raw = data
        .get("builtin_types")
        .or_else(|| data.get("data").and_then(|d| d.get("builtin_types")))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let builtin_count = data
        .get("builtin_count")
        .and_then(|v| v.as_u64())
        .or_else(|| {
            data.get("data")
                .and_then(|d| d.get("builtin_count"))
                .and_then(|v| v.as_u64())
        })
        .unwrap_or(0);

    Ok(CliResponse::success(
        json!({
            "total": total,
            "widgets": summary,
            "extension_widgets": ext_widgets,
            "extension_count": ext_count,
            "builtin_types": builtin_raw,
            "builtin_count": builtin_count,
        }),
        format!(
            "{} custom/market widget(s), {} extension widget(s), and {} built-in types (use `neomind widget get <id>` for config_schema & usage_example, or `neomind widget market-list` to browse installable marketplace widgets)",
            total, ext_count, builtin_count,
        ),
    ))
}

/// Helper: extract an array from API response, trying common nesting patterns.
fn extract_list_array(data: &serde_json::Value, key: &str) -> Option<Vec<serde_json::Value>> {
    data.as_array()
        .cloned()
        .or_else(|| data.get(key).and_then(|v| v.as_array()).cloned())
        .or_else(|| data.get("data").and_then(|d| d.as_array()).cloned())
        .or_else(|| {
            data.get("data")
                .and_then(|d| d.get(key))
                .and_then(|v| v.as_array())
                .cloned()
        })
}

/// Get widget details (manifest, config_schema, data_binding, size_constraints) by ID.
/// Checks built-in + installed custom/marketplace widgets first, then falls back
/// to extension-provided dashboard components (`/extensions/dashboard-components`).
pub async fn get_widget(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let mut data = match client.get(&format!("/frontend-components/{}", id)).await {
        Ok(d) => d,
        Err(primary_err) => {
            if let Ok(ext_data) = client.get("/extensions/dashboard-components").await
                && let Some(ext_widget) = find_extension_widget(&ext_data, id)
            {
                let usage_example = build_usage_example(id, &ext_widget, "extension");
                return Ok(CliResponse::success(
                    json!({
                        "component": ext_widget,
                        "source": "extension",
                        "registered": true,
                        "usage_example": usage_example,
                    }),
                    "Widget retrieved (extension-provided component, ready to use)",
                ));
            }
            return Err(primary_err);
        }
    };

    // Attach a copy-ready `usage_example` payload for `neomind dashboard add-components`
    if let Some(component) = data.get("component").cloned() {
        let source = if data.get("builtin").and_then(|v| v.as_bool()) == Some(true) {
            "builtin"
        } else {
            component
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("custom")
        };
        let usage_example = build_usage_example(id, &component, source);
        if let Some(obj) = data.as_object_mut() {
            obj.insert("usage_example".to_string(), usage_example);
        }
    }

    // Scaffolds land in the same directory the store serves, so a bare
    // `widget create` output answers `get` BEFORE registration — surface
    // the difference instead of letting "get succeeded" read as
    // "installed" (live: round 7 concluded created == installed and
    // skipped the install step). Only act on the server's EXPLICIT
    // provenance flag: a server that predates it stays silent rather than
    // mislabeling registered widgets.
    let msg = match data.get("registered").and_then(|v| v.as_bool()) {
        Some(true) if data.get("builtin").and_then(|v| v.as_bool()) == Some(true) => {
            "Widget retrieved (built-in component, always available)"
        }
        Some(true) => "Widget retrieved (registered)",
        Some(false) => {
            "Widget retrieved — SCAFFOLD ONLY, not registered: run \
             `neomind widget install <id>` to register it before adding it to a dashboard"
        }
        None => "Widget retrieved",
    };
    Ok(CliResponse::success(data, msg))
}

/// Get widget bundle by ID
pub async fn get_widget_bundle(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client
        .get(&format!("/frontend-components/{}/bundle", id))
        .await?;
    Ok(CliResponse::success(data, "Widget bundle retrieved"))
}

/// Install widget from a directory (containing manifest.json + bundle.js) or a ZIP file.
///
/// - If `path` is a directory: reads manifest.json + bundle.js and uploads as separate fields.
/// - If `path` is a .zip file: uploads as a `package` field for server-side extraction.
pub async fn install_widget_file(client: &ApiClient, path: &str) -> Result<CliResponse> {
    // Data-relative paths resolve against the server DATA DIR — the model's
    // space-free form. Absolute paths under the macOS data root
    // ("~/Library/Application Support/...") must be shell-QUOTED (the
    // in-process tokenizer splits at unquoted whitespace); relative paths
    // sidestep the trap entirely. A bare WIDGET ID (what `widget list` /
    // `widget get` report) additionally resolves into the store directory —
    // callers should not need to know the layout (live: round 7 ran
    // `widget install gauge-3832` right after `widget get gauge-3832`
    // succeeded and hit PATH_NOT_FOUND).
    //
    // The dir comes from the FULL resolver (env → desktop app dir → ./data),
    // not `neomind_core::paths::data_dir()` (env or literal "data"): that
    // one is right inside the server process (env set) but a standalone
    // `neomind` terminal invocation falls back to cwd-relative "data" and
    // misses the desktop store entirely — `widget create` (which uses the
    // full resolver) then writes where `widget install` cannot find (live
    // smoke test caught exactly this split).
    let resolved;
    let p: &Path = if Path::new(path).is_absolute() || Path::new(path).exists() {
        Path::new(path)
    } else {
        let data_dir = std::path::PathBuf::from(crate::auto_auth::data_dir_for_paths());
        let by_data = data_dir.join(path);
        let by_id = data_dir.join("frontend-components").join(path);
        resolved = if by_data.exists() {
            by_data
        } else if by_id.exists() {
            by_id
        } else {
            return Ok(CliResponse::error(
                format!(
                    "Path not found: {}. Tried: as given, data-relative ({}), widget id ({}). \
                     Usage: neomind widget install <directory | widget-id | file.zip>",
                    path,
                    by_data.display(),
                    by_id.display()
                ),
                "PATH_NOT_FOUND",
            ));
        };
        resolved.as_path()
    };

    // Absolute paths skip the resolution branches above, so a mistyped
    // absolute path still needs its own existence check — without this it
    // fell through to the zip-extension check and reported a misleading
    // INVALID_PATH_TYPE instead of PATH_NOT_FOUND.
    if !p.exists() {
        return Ok(CliResponse::error(
            format!("Path not found: {}", p.display()),
            "PATH_NOT_FOUND",
        ));
    }

    let data = if p.is_dir() {
        // Directory mode: read manifest.json + bundle.js, upload as separate multipart fields
        let manifest_path = p.join("manifest.json");
        let bundle_path = p.join("bundle.js");

        if !manifest_path.exists() {
            return Ok(CliResponse::error(
                format!("No manifest.json found in {}", path),
                "MANIFEST_MISSING",
            ));
        }
        if !bundle_path.exists() {
            return Ok(CliResponse::error(
                format!("No bundle.js found in {}", path),
                "BUNDLE_MISSING",
            ));
        }

        let manifest_bytes = fs::read(&manifest_path)?;
        let bundle_bytes = fs::read(&bundle_path)?;

        // API expects text manifest + binary bundle
        let manifest_text = String::from_utf8(manifest_bytes)
            .map_err(|e| anyhow::anyhow!("manifest.json is not valid UTF-8: {}", e))?;

        client
            .post_multipart(
                "/frontend-components",
                vec![
                    (
                        "manifest",
                        manifest_text.into_bytes(),
                        "manifest.json".to_string(),
                    ),
                    ("bundle", bundle_bytes, "bundle.js".to_string()),
                ],
            )
            .await?
    } else {
        // File mode: upload as ZIP package or extract .tar.gz / .tgz archive
        let lower_name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_targz = lower_name.ends_with(".tar.gz") || lower_name.ends_with(".tgz");
        if is_targz {
            let (manifest_text, bundle_bytes) = extract_widget_from_targz(p)?;
            client
                .post_multipart(
                    "/frontend-components",
                    vec![
                        (
                            "manifest",
                            manifest_text.into_bytes(),
                            "manifest.json".to_string(),
                        ),
                        ("bundle", bundle_bytes, "bundle.js".to_string()),
                    ],
                )
                .await?
        } else {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !ext.eq_ignore_ascii_case("zip") {
                return Ok(CliResponse::error(
                    format!(
                        "Expected a directory, .zip, or .tar.gz/.tgz file, got: {}. \
                         Usage: neomind widget install <directory|file.zip|file.tgz>",
                        path
                    ),
                    "INVALID_PATH_TYPE",
                ));
            }
            let zip_bytes = fs::read(p)?;
            client
                .post_multipart(
                    "/frontend-components",
                    vec![(
                        "package",
                        zip_bytes,
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("package.zip")
                            .to_string(),
                    )],
                )
                .await?
        }
    };

    // API returns {"component": {...}} — extract from wrapper
    let component = data.get("component").cloned().unwrap_or(data.clone());

    Ok(CliResponse::success(component, "Widget installed"))
}

/// Extract `manifest.json` and `bundle.js` directly in memory from a `.tar.gz` / `.tgz` archive.
///
/// Tolerates archives where the files sit at the archive root OR inside a nested
/// directory (e.g. `tar -czf widget.tgz -C /tmp /tmp/my-widget`). Skips `node_modules/`,
/// `__MACOSX/`, and hidden dot-entries, prefers the shallowest match, caps decompressed
/// sizes (`1 MiB` manifest, `16 MiB` bundle) to prevent gzip-bomb OOMs, and never writes
/// to disk.
fn extract_widget_from_targz(path: &Path) -> Result<(String, Vec<u8>)> {
    use std::io::Read;
    const MAX_MANIFEST_BYTES: u64 = 1_048_576;
    const MAX_BUNDLE_BYTES: u64 = 16_777_216;

    let file = fs::File::open(path)?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let mut best_manifest: Option<(usize, Vec<u8>)> = None;
    let mut best_bundle: Option<(usize, Vec<u8>)> = None;

    for entry in archive.entries()? {
        let entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry.path()?.into_owned();
        let mut depth = 0usize;
        let mut ignored = false;
        for comp in entry_path.components() {
            match comp {
                std::path::Component::Normal(os) => {
                    let s = os.to_string_lossy();
                    if s == "node_modules" || s == "__MACOSX" || (s.starts_with('.') && s != ".") {
                        ignored = true;
                        break;
                    }
                    depth += 1;
                }
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_) => {
                    // Reject path traversal / absolute paths inside archives.
                    ignored = true;
                    break;
                }
            }
        }
        if ignored {
            continue;
        }
        let fname = entry_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if fname == "manifest.json" && best_manifest.as_ref().is_none_or(|(d, _)| depth < *d) {
            let mut buf = Vec::new();
            entry.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > MAX_MANIFEST_BYTES {
                anyhow::bail!(
                    "manifest.json in archive exceeds {} bytes limit",
                    MAX_MANIFEST_BYTES
                );
            }
            best_manifest = Some((depth, buf));
        } else if fname == "bundle.js" && best_bundle.as_ref().is_none_or(|(d, _)| depth < *d) {
            let mut buf = Vec::new();
            entry.take(MAX_BUNDLE_BYTES + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > MAX_BUNDLE_BYTES {
                anyhow::bail!(
                    "bundle.js in archive exceeds {} bytes limit",
                    MAX_BUNDLE_BYTES
                );
            }
            best_bundle = Some((depth, buf));
        }
        if best_manifest.as_ref().is_some_and(|(d, _)| *d <= 1)
            && best_bundle.as_ref().is_some_and(|(d, _)| *d <= 1)
        {
            break;
        }
    }

    let (_, manifest_raw) = best_manifest.ok_or_else(|| {
        anyhow::anyhow!(
            "manifest.json not found inside tar archive: {}",
            path.display()
        )
    })?;
    let (_, bundle_raw) = best_bundle.ok_or_else(|| {
        anyhow::anyhow!("bundle.js not found inside tar archive: {}", path.display())
    })?;
    let manifest_text = String::from_utf8(manifest_raw)
        .map_err(|e| anyhow::anyhow!("manifest.json in archive is not valid UTF-8: {}", e))?;
    Ok((manifest_text, bundle_raw))
}

fn validate_widget_contents(
    manifest_opt: Option<&str>,
    bundle_opt: Option<&str>,
    resolved_display: &str,
    fallback_label: &str,
) -> CliResponse {
    let mut errors: Vec<String> = Vec::new();
    let mut widget_id = None;
    let mut global_name = None;

    match manifest_opt {
        None => errors.push("missing manifest.json".to_string()),
        Some(raw) => match serde_json::from_str::<serde_json::Value>(raw) {
            Ok(m) if m.is_object() => {
                widget_id = m.get("id").and_then(|v| v.as_str()).map(str::to_string);
                global_name = m
                    .get("global_name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                if widget_id.as_deref().map(str::trim).unwrap_or("").is_empty() {
                    errors.push("manifest.json missing non-empty 'id'".to_string());
                }
                if m.get("name").is_none() {
                    errors.push("manifest.json missing 'name'".to_string());
                }
                if global_name
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    errors.push("manifest.json missing non-empty 'global_name'".to_string());
                }
            }
            _ => errors.push("manifest.json is not a valid JSON object".to_string()),
        },
    }

    let bundle_bytes = match bundle_opt {
        None => {
            errors.push("missing bundle.js".to_string());
            0
        }
        Some(b) => {
            if b.trim().is_empty() {
                errors.push("bundle.js is empty".to_string());
            } else if let Some(ref gn) = global_name
                && !b.contains(gn)
            {
                errors.push(format!(
                    "bundle.js does not reference manifest global_name '{}'",
                    gn
                ));
            }
            b.len()
        }
    };

    if !errors.is_empty() {
        return CliResponse::error_with_suggestion(
            format!("Widget validation failed: {}", errors.join("; ")),
            "INVALID_WIDGET",
            "Fix manifest.json / bundle.js and re-run `neomind widget validate <path>` before `neomind widget install`.",
        );
    }

    CliResponse::success(
        json!({
            "valid": true,
            "path": resolved_display,
            "id": widget_id,
            "global_name": global_name,
            "bundle_bytes": bundle_bytes,
        }),
        format!(
            "Widget '{}' validated ({} bytes bundle.js) — ready for `neomind widget install`",
            widget_id.as_deref().unwrap_or(fallback_label),
            bundle_bytes
        ),
    )
}

/// Uninstall widget
pub async fn uninstall_widget(client: &ApiClient, id: &str) -> Result<CliResponse> {
    client
        .delete(&format!("/frontend-components/{}", id))
        .await?;
    Ok(CliResponse::success(
        json!({ "id": id }),
        "Widget uninstalled",
    ))
}

/// Validate a local widget directory or `.zip` package before `widget install`.
pub fn validate_widget(path: &str) -> Result<CliResponse> {
    let p_in = Path::new(path);
    let data_dir = crate::auto_auth::data_dir_for_paths();
    let by_data = Path::new(&data_dir).join(path);
    let by_id = Path::new(&data_dir).join("frontend-components").join(path);
    let resolved = if p_in.exists() {
        p_in.to_path_buf()
    } else if by_data.exists() {
        by_data
    } else if by_id.exists() {
        by_id
    } else {
        return Ok(CliResponse::error(
            format!("Widget path not found: {}", path),
            "PATH_NOT_FOUND",
        ));
    };

    if resolved.is_dir() {
        let manifest_path = resolved.join("manifest.json");
        let bundle_path = resolved.join("bundle.js");
        let manifest_str = manifest_path
            .exists()
            .then(|| fs::read_to_string(&manifest_path).unwrap_or_default());
        let bundle_str = bundle_path
            .exists()
            .then(|| fs::read_to_string(&bundle_path).unwrap_or_default());
        return Ok(validate_widget_contents(
            manifest_str.as_deref(),
            bundle_str.as_deref(),
            &resolved.display().to_string(),
            path,
        ));
    }

    let lower_name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower_name.ends_with(".tar.gz") || lower_name.ends_with(".tgz") {
        let (manifest_text, bundle_bytes) = extract_widget_from_targz(&resolved)?;
        let bundle_text = String::from_utf8(bundle_bytes)
            .map_err(|e| anyhow::anyhow!("bundle.js in archive is not valid UTF-8: {}", e))?;
        return Ok(validate_widget_contents(
            Some(&manifest_text),
            Some(&bundle_text),
            &resolved.display().to_string(),
            path,
        ));
    }

    let ext = resolved.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !ext.eq_ignore_ascii_case("zip") {
        return Ok(CliResponse::error(
            format!(
                "Expected widget directory, .zip, or .tar.gz/.tgz package, got: {}",
                path
            ),
            "INVALID_PATH_TYPE",
        ));
    }
    let meta = fs::metadata(&resolved)?;
    if meta.len() == 0 {
        return Ok(CliResponse::error(
            "Widget .zip file is empty",
            "INVALID_WIDGET",
        ));
    }
    Ok(CliResponse::success(
        json!({
            "valid": true,
            "path": resolved.display().to_string(),
            "package_bytes": meta.len(),
        }),
        "Widget .zip package validated",
    ))
}

/// List marketplace widgets (compact, with optional case-insensitive substring filter).
pub async fn list_marketplace_widgets(
    client: &ApiClient,
    filter: Option<&str>,
) -> Result<CliResponse> {
    let data = client.get("/frontend-components/market/list").await?;
    let Some(items) = extract_list_array(&data, "components")
        .or_else(|| extract_list_array(&data, "widgets"))
        .or_else(|| extract_list_array(&data, "items"))
    else {
        return Ok(CliResponse::success(data, "Marketplace widgets listed"));
    };

    let needle = filter.map(|f| f.trim().to_ascii_lowercase());
    let filtered: Vec<serde_json::Value> = items
        .into_iter()
        .filter(|w| {
            let Some(ref q) = needle else {
                return true;
            };
            if q.is_empty() {
                return true;
            }
            let id = w
                .get("id")
                .or_else(|| w.get("component_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let name = w
                .get("name")
                .map(display_i18n_name)
                .unwrap_or_default();
            let desc = w
                .get("description")
                .map(display_i18n_name)
                .unwrap_or_default();
            let hay = format!("{} {} {}", id, name, desc).to_ascii_lowercase();
            hay.contains(q)
        })
        .map(|w| {
            json!({
                "id": w.get("id").or_else(|| w.get("component_id")).and_then(|v| v.as_str()).unwrap_or("?"),
                "name": w.get("name").map(display_i18n_name).unwrap_or_else(|| "(unnamed)".to_string()),
                "version": w.get("version").and_then(|v| v.as_str()).unwrap_or("?"),
                "category": w.get("category").and_then(|v| v.as_str()).unwrap_or("custom"),
                "description": w.get("description").map(display_i18n_name).unwrap_or_default(),
            })
        })
        .collect();

    let count = filtered.len();
    Ok(CliResponse::success(
        json!({
            "total": count,
            "filter": filter,
            "widgets": filtered,
        }),
        format!("{} marketplace widget(s) matched", count),
    ))
}

/// Install widget from marketplace
pub async fn install_widget_market(
    client: &ApiClient,
    widget_id: &str,
    version: Option<&str>,
) -> Result<CliResponse> {
    let mut body = json!({
        "component_id": widget_id,
    });
    if let Some(v) = version {
        body["version"] = json!(v);
    }

    let data = client
        .post("/frontend-components/market/install", &body)
        .await?;

    Ok(CliResponse::success(
        data,
        "Widget installed from marketplace",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_and_finds_extension_widgets() {
        let payload = json!({
            "data": [
                {
                    "type": "weather-forecast-card",
                    "name": "Weather Card",
                    "description": "5-day weather forecast widget",
                    "category": "extension",
                    "extension_id": "weather-forecast",
                    "has_data_source": true,
                    "config_schema": { "type": "object", "properties": { "city": { "type": "string" } } }
                },
                {
                    "type": "yolo-stream-overlay",
                    "name": { "en": "YOLO Overlay", "zh": "YOLO 叠加" },
                    "category": "media",
                    "extension_id": "yolo-video",
                    "has_data_source": true
                }
            ]
        });

        let summary = summarize_extension_widgets(&payload);
        assert_eq!(summary.len(), 2);
        assert_eq!(summary[0]["id"], "weather-forecast-card");
        assert_eq!(summary[0]["extension_id"], "weather-forecast");
        assert_eq!(summary[0]["source"], "extension");
        assert_eq!(summary[1]["id"], "yolo-stream-overlay");
        assert_eq!(summary[1]["name"], "YOLO Overlay");

        let found = find_extension_widget(&payload, "weather-forecast-card").unwrap();
        assert_eq!(
            found["config_schema"]["properties"]["city"]["type"],
            "string"
        );
        assert!(find_extension_widget(&payload, "missing-widget").is_none());
    }

    #[test]
    fn builds_usage_examples_for_complex_and_all_source_widgets() {
        // 1. agent-monitor-widget binds via data_source.type = "agent"
        let agent_mon = json!({
            "id": "agent-monitor-widget",
            "name": "Agent Monitor",
            "has_data_source": true,
            "size_constraints": { "default_w": 6, "default_h": 5 }
        });
        let ex = build_usage_example("agent-monitor-widget", &agent_mon, "builtin");
        let item = &ex["params"][0];
        assert_eq!(item["type"], "agent-monitor-widget");
        assert_eq!(item["position"]["w"], 6);
        assert_eq!(item["data_source"]["type"], "agent");
        assert_eq!(item["data_source"]["agentId"], "<agent-id>");

        // 2. led-indicator gets concrete threshold rules
        let led = json!({
            "id": "led-indicator",
            "name": "LED Indicator",
            "has_data_source": true,
            "default_config": { "config": { "defaultState": "unknown", "size": "md" } }
        });
        let ex_led = build_usage_example("led-indicator", &led, "builtin");
        assert!(ex_led["params"][0]["config"]["rules"].is_array());
        assert_eq!(ex_led["params"][0]["data_source"]["type"], "telemetry");

        // 3. custom-layer & map-display get bindings inside config
        let layer = json!({
            "id": "custom-layer",
            "name": "Custom Layer",
            "has_data_source": false,
            "default_config": { "config": { "backgroundType": "color", "gridSize": 20 } }
        });
        let ex_layer = build_usage_example("custom-layer", &layer, "builtin");
        assert!(ex_layer["params"][0]["config"]["bindings"].is_array());
        assert!(ex_layer["params"][0].get("data_source").is_none());

        // 4. extension widget gets extension-metric data_source + schema props in config
        let ext = json!({
            "type": "weather-forecast-card",
            "name": "Weather Card",
            "extension_id": "weather-forecast",
            "has_data_source": true,
            "default_size": { "w": 6, "h": 4 },
            "config_schema": {
                "type": "object",
                "properties": {
                    "city": { "type": "string", "default": "Beijing" },
                    "units": { "type": "string", "enum": ["metric", "imperial"] }
                }
            }
        });
        let ex_ext = build_usage_example("weather-forecast-card", &ext, "extension");
        let ext_item = &ex_ext["params"][0];
        assert_eq!(ext_item["position"]["w"], 6);
        assert_eq!(ext_item["data_source"]["type"], "extension-metric");
        assert_eq!(ext_item["data_source"]["id"], "weather-forecast");
        assert_eq!(ext_item["config"]["city"], "Beijing");
        assert_eq!(ext_item["config"]["units"], "metric");

        // 5. device-bound community/marketplace widget gets config.deviceBinding
        let market = json!({
            "id": "smart-thermostat-card",
            "name": { "en": "Smart Thermostat", "zh": "智能温控" },
            "has_data_source": false,
            "has_device_binding": true,
            "default_config": { "targetTemp": 22 }
        });
        let ex_market = build_usage_example("smart-thermostat-card", &market, "market");
        assert_eq!(ex_market["params"][0]["title"], "Smart Thermostat");
        assert_eq!(ex_market["params"][0]["config"]["targetTemp"], 22);
        assert_eq!(
            ex_market["params"][0]["config"]["deviceBinding"]["deviceId"],
            "<device-id>"
        );

        // 6. Stage 3 built-in widgets produce ready-to-use examples
        let gauge_ex = build_usage_example(
            "gauge",
            &json!({ "id": "gauge", "name": "Gauge", "has_data_source": true }),
            "builtin",
        );
        assert_eq!(gauge_ex["params"][0]["data_source"]["mode"], "latest");

        let kpi_ex = build_usage_example(
            "kpi-group",
            &json!({ "id": "kpi-group", "name": "KPI Group", "has_data_source": true }),
            "builtin",
        );
        assert!(kpi_ex["params"][0]["data_source"].as_array().unwrap().len() >= 2);

        let dev_ex = build_usage_example(
            "device-card",
            &json!({ "id": "device-card", "name": "Device Card", "has_data_source": true, "has_device_binding": true }),
            "builtin",
        );
        assert_eq!(dev_ex["params"][0]["data_source"]["type"], "device");
        assert!(
            dev_ex["params"][0]
                .get("config")
                .and_then(|c| c.get("deviceBinding"))
                .is_none()
        );

        let header_ex = build_usage_example(
            "section-header",
            &json!({ "id": "section-header", "name": "Section Header", "has_data_source": false, "default_config": { "config": { "variant": "bar" } } }),
            "builtin",
        );
        assert!(header_ex["params"][0].get("data_source").is_none());
        assert_eq!(header_ex["params"][0]["config"]["variant"], "bar");

        let clock_ex = build_usage_example(
            "clock-banner",
            &json!({ "id": "clock-banner", "name": "Clock Banner", "has_data_source": false }),
            "builtin",
        );
        assert!(clock_ex["params"][0].get("data_source").is_none());

        let progress_ex = build_usage_example(
            "progress-bar",
            &json!({ "id": "progress-bar", "name": "Progress Bar", "has_data_source": true }),
            "builtin",
        );
        let progress_note = progress_ex["notes"].to_string();
        assert!(progress_note.contains("circular"), "{progress_note}");
        assert!(!progress_note.contains("slim"), "{progress_note}");
        assert!(!progress_note.contains("striped"), "{progress_note}");
        assert!(!progress_note.contains("gradient"), "{progress_note}");
    }

    #[test]
    fn validate_widget_passes_scaffold_and_catches_bad_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let out_dir = tmp.path().join("my-probe");
        let created = create_widget("My Probe", "stat", Some(out_dir.to_str().unwrap())).unwrap();
        assert!(created.success);

        let ok = validate_widget(out_dir.to_str().unwrap()).unwrap();
        assert!(ok.success, "expected valid scaffold: {:?}", ok.message);

        fs::write(out_dir.join("manifest.json"), "{not-json").unwrap();
        let bad = validate_widget(out_dir.to_str().unwrap()).unwrap();
        assert!(!bad.success);
        assert_eq!(bad.code.as_deref(), Some("INVALID_WIDGET"));
    }

    #[test]
    fn extract_and_validate_widget_targz_nested_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let out_dir = tmp.path().join("my-tgz-widget");
        let created =
            create_widget("Tgz Widget", "custom", Some(out_dir.to_str().unwrap())).unwrap();
        assert!(created.success);

        let tgz_path = tmp.path().join("my-tgz-widget.tgz");
        {
            let file = fs::File::create(&tgz_path).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar_builder = tar::Builder::new(enc);
            tar_builder
                .append_path_with_name(out_dir.join("manifest.json"), "nested/dir/manifest.json")
                .unwrap();
            tar_builder
                .append_path_with_name(out_dir.join("bundle.js"), "nested/dir/bundle.js")
                .unwrap();
            tar_builder.finish().unwrap();
        }

        let (manifest, bundle) = extract_widget_from_targz(&tgz_path).unwrap();
        assert!(manifest.contains("tgz-widget"));
        assert!(!bundle.is_empty());

        let validated = validate_widget(tgz_path.to_str().unwrap()).unwrap();
        assert!(
            validated.success,
            "expected valid tgz: {:?}",
            validated.message
        );
    }
}
