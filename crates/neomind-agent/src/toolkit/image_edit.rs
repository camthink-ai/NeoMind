//! Image editing tool — crop, draw shapes/text/polygons, and blur regions.
//!
//! Returns an absolute file path under `data/images/` that the `vision` tool
//! (or another `image_edit` call) can consume directly. Operations are applied
//! as an in-memory RGBA pipeline; output is written atomically only after all
//! ops succeed.
//!
//! See `docs/superpowers/specs/2026-07-05-image-edit-tool-design.md` for the
//! full design contract. Notable invariants:
//! - `path` field in the response is absolute (vision.rs:263 requires this).
//! - File is written via current_dir().join() — NOT canonicalize — to avoid
//!   the macOS `/private/tmp → /var/` blocklist trap.

use crate::toolkit::error::{Result, ToolError};
use crate::toolkit::timeouts;
use crate::toolkit::tool::{Tool, ToolOutput};
use ab_glyph::Font as _;
use neomind_core::tools::ToolCategory;
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, OnceLock};

/// Color newtype with hex/CSS deserialization support.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Color(#[serde(deserialize_with = "deserialize_color")] pub image::Rgba<u8>);

/// Parse a color: `#RRGGBB` / `#RRGGBBAA` hex (prefix `#` optional), CSS
/// `rgb(r,g,b)` / `rgba(r,g,b,a)` (alpha 0-1 or 0-255; components 0-255), or a
/// case-insensitive CSS named color (`red`, `yellow`, `blue`, ...).
fn parse_color(s: &str) -> Option<image::Rgba<u8>> {
    let s = s.trim();
    if let Some(named) = match s.to_ascii_lowercase().as_str() {
        "red" => Some([255, 0, 0, 255]),
        "green" => Some([0, 128, 0, 255]),
        "lime" => Some([0, 255, 0, 255]),
        "blue" => Some([0, 0, 255, 255]),
        "yellow" => Some([255, 255, 0, 255]),
        "orange" => Some([255, 165, 0, 255]),
        "purple" => Some([128, 0, 128, 255]),
        "pink" => Some([255, 192, 203, 255]),
        "cyan" | "aqua" => Some([0, 255, 255, 255]),
        "magenta" | "fuchsia" => Some([255, 0, 255, 255]),
        "white" => Some([255, 255, 255, 255]),
        "black" => Some([0, 0, 0, 255]),
        "gray" | "grey" => Some([128, 128, 128, 255]),
        "brown" => Some([165, 42, 42, 255]),
        "gold" => Some([255, 215, 0, 255]),
        "navy" => Some([0, 0, 128, 255]),
        "teal" => Some([0, 128, 128, 255]),
        "transparent" => Some([0, 0, 0, 0]),
        _ => None,
    } {
        return Some(image::Rgba(named));
    }
    let as_hex = |hex: &str| -> Option<image::Rgba<u8>> {
        if hex.len() != 6 && hex.len() != 8 {
            return None;
        }
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let a = if hex.len() == 8 {
            u8::from_str_radix(&hex[6..8], 16).ok()?
        } else {
            255
        };
        Some(image::Rgba([r, g, b, a]))
    };
    // Bare hex (no '#') stays valid — the original parser accepted it.
    if let Some(hex) = s.strip_prefix('#') {
        return as_hex(hex);
    }
    let lower = s.to_ascii_lowercase();
    if !(lower.starts_with("rgb(") || lower.starts_with("rgba(")) {
        return as_hex(s);
    }
    let inner = lower
        .strip_prefix("rgba(")
        .and_then(|x| x.strip_suffix(')'))
        .or_else(|| lower.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')))?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let num = |v: &str| v.parse::<u32>().ok().filter(|n| *n <= 255);
    let r = num(parts[0])? as u8;
    let g = num(parts[1])? as u8;
    let b = num(parts[2])? as u8;
    let a = if parts.len() == 4 {
        // Accept both CSS alpha (0.0-1.0) and raw 0-255.
        if let Ok(f) = parts[3].parse::<f32>() {
            if (0.0..=1.0).contains(&f) {
                (f * 255.0).round() as u8
            } else if (0.0..=255.0).contains(&f) {
                f.round() as u8
            } else {
                return None;
            }
        } else {
            return None;
        }
    } else {
        255
    };
    Some(image::Rgba([r, g, b, a]))
}

/// Deserialize via [`parse_color`]; the error names the value and the forms.
fn deserialize_color<'de, D>(deserializer: D) -> std::result::Result<image::Rgba<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let s = String::deserialize(deserializer)?;
    parse_color(&s).ok_or_else(|| {
        D::Error::custom(format!(
            "invalid color '{s}': use #RRGGBB, #RRGGBBAA, rgb(r,g,b), rgba(r,g,b,a), or a named color (red, green, blue, yellow, white, black, ...)"
        ))
    })
}

/// Individual image editing operation (crop, draw, blur, etc.).
/// Internally tagged via `type` field — {"type":"crop","x":10,"y":10,...}.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "type")]
pub enum Operation {
    #[serde(rename = "crop")]
    Crop {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    #[serde(rename = "rotate")]
    Rotate { angle: i32 },
    #[serde(rename = "flip")]
    Flip { direction: FlipDirection },
    #[serde(rename = "resize")]
    Resize {
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        fit: Option<ResizeFit>,
        #[serde(default)]
        background: Option<Color>,
    },
    #[serde(rename = "adjust")]
    Adjust {
        #[serde(default)]
        brightness: Option<i32>,
        #[serde(default)]
        contrast: Option<i32>,
        #[serde(default)]
        saturation: Option<i32>,
    },
    #[serde(rename = "grayscale")]
    Grayscale {},
    #[serde(rename = "draw_rect")]
    DrawRect {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        #[serde(default = "default_rect_color")]
        color: Color,
        #[serde(
            default = "default_stroke_width",
            deserialize_with = "clamp_stroke_width"
        )]
        stroke_width: u32,
        #[serde(default)]
        fill: Option<Color>,
    },
    #[serde(rename = "draw_circle")]
    DrawCircle {
        #[serde(alias = "x")]
        cx: i32,
        #[serde(alias = "y")]
        cy: i32,
        radius: u32,
        #[serde(default = "default_rect_color")]
        color: Color,
        #[serde(
            default = "default_stroke_width",
            deserialize_with = "clamp_stroke_width"
        )]
        stroke_width: u32,
        #[serde(default)]
        fill: Option<Color>,
    },
    #[serde(rename = "draw_line")]
    DrawLine {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        #[serde(default = "default_rect_color")]
        color: Color,
        #[serde(
            default = "default_stroke_width",
            deserialize_with = "clamp_stroke_width"
        )]
        stroke_width: u32,
    },
    #[serde(rename = "draw_arrow")]
    DrawArrow {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        #[serde(default = "default_rect_color")]
        color: Color,
        #[serde(
            default = "default_stroke_width",
            deserialize_with = "clamp_stroke_width"
        )]
        stroke_width: u32,
        #[serde(
            default = "default_head_length",
            deserialize_with = "clamp_head_length"
        )]
        head_length: u32,
    },
    #[serde(rename = "draw_polygon")]
    DrawPolygon {
        points: Vec<PolygonPoint>,
        #[serde(default = "default_rect_color")]
        color: Color,
        #[serde(
            default = "default_stroke_width",
            deserialize_with = "clamp_stroke_width"
        )]
        stroke_width: u32,
        #[serde(default)]
        fill: Option<Color>,
        #[serde(default = "default_true")]
        closed: bool,
    },
    #[serde(rename = "draw_text")]
    DrawText {
        // Position is optional: the watermark case ("draw the current time")
        // routinely arrives without coordinates, and a hard failure on a
        // missing `x` aborts the whole pipeline. Missing x/y default to
        // `position` (if provided) or centering — see `resolve_text_position`.
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
        #[serde(default)]
        position: Option<TextPosition>,
        text: String,
        #[serde(default = "default_rect_color")]
        color: Color,
        #[serde(default = "default_font_size", deserialize_with = "clamp_font_size")]
        font_size: u32,
        #[serde(default)]
        background: Option<Color>,
        #[serde(default = "default_padding", deserialize_with = "clamp_padding")]
        padding: u32,
    },
    #[serde(rename = "blur_rect")]
    BlurRect {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        #[serde(default)]
        mode: Option<BlurMode>,
        intensity: Option<u32>,
    },
    // other variants added in later tasks — fields inlined per variant,
    // NO #[serde(flatten)] (incompatible with internally-tagged enums).
}

/// Flip direction for `flip` operation.
#[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FlipDirection {
    Horizontal,
    Vertical,
}

/// Resize fit mode when both `width` and `height` are supplied.
#[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResizeFit {
    Contain,
    Cover,
    Stretch,
}

/// Named anchor position for `draw_text` watermarks.
#[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TextPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}

/// Point for polygon drawing.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PolygonPoint {
    x: i32,
    y: i32,
}

/// Blur mode for region blurring.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlurMode {
    Pixelate,
    Gaussian,
}

/// Output image format for the encoded result.
#[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
pub enum OutputFormat {
    #[serde(rename = "png")]
    Png,
    #[serde(rename = "jpeg")]
    Jpeg,
    #[serde(rename = "webp")]
    Webp,
}

fn infer_output_format(input_mime: &str) -> OutputFormat {
    match input_mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => OutputFormat::Jpeg,
        "image/webp" => OutputFormat::Webp,
        _ => OutputFormat::Png,
    }
}

/// Top-level parameters for the `image_edit` tool.
#[derive(Debug, serde::Deserialize)]
pub struct ImageEditParams {
    pub image: String,
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub output_format: Option<OutputFormat>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub output_filename: Option<String>,
    #[serde(default)]
    pub include_base64: bool,
}

/// Deferred-deserialization form used inside [`ImageEditTool::execute`] so
/// per-operation `0..1` normalized coordinates can be scaled against the live
/// canvas dimensions (including post-crop / post-rotate / post-resize steps)
/// before strict integer deserialization into [`Operation`].
#[derive(Debug, serde::Deserialize)]
struct RawImageEditParams {
    image: String,
    operations: Vec<Value>,
    #[serde(default)]
    output_format: Option<OutputFormat>,
    #[serde(default)]
    quality: Option<u8>,
    #[serde(default)]
    output_filename: Option<String>,
    #[serde(default)]
    include_base64: bool,
}

/// Maximum number of operations in a single `image_edit` call.
const MAX_OPERATIONS: usize = 50;
/// Maximum decoded image dimension (width or height) in pixels.
const MAX_DIM: u32 = 8000;
/// Maximum input image size in bytes (10 MB). Matches `vision::MAX_IMAGE_SIZE`.
const MAX_IMAGE_SIZE: usize = 10 * 1024 * 1024;

/// Default functions for serde defaults.
fn default_rect_color() -> Color {
    Color(image::Rgba([255, 0, 0, 255]))
}
fn default_stroke_width() -> u32 {
    2
}
fn default_head_length() -> u32 {
    10
}
fn default_font_size() -> u32 {
    24
}
fn default_padding() -> u32 {
    4
}
fn default_true() -> bool {
    true
}

/// Clamp functions for deserialize_with.
fn clamp_stroke_width<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<u32, D::Error> {
    use serde::Deserialize;
    let v = u32::deserialize(deserializer)?;
    Ok(v.min(100))
}
fn clamp_head_length<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<u32, D::Error> {
    use serde::Deserialize;
    let v = u32::deserialize(deserializer)?;
    Ok(v.min(200))
}
fn clamp_font_size<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<u32, D::Error> {
    use serde::Deserialize;
    let v = u32::deserialize(deserializer)?;
    Ok(v.min(200))
}
fn clamp_padding<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<u32, D::Error> {
    use serde::Deserialize;
    let v = u32::deserialize(deserializer)?;
    Ok(v.min(50))
}

/// Operation-specific errors (pure validation/pixel logic, NO I/O).
#[derive(Debug, thiserror::Error)]
pub enum OpError {
    #[error("crop area ({x},{y},{w},{h}) outside image bounds {iw}×{ih}")]
    CropOutOfBounds {
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        iw: u32,
        ih: u32,
    },
    #[error("zero-area crop")]
    ZeroAreaCrop,
    #[error("invalid rotate angle {0}: must be a multiple of 90 (e.g. 90, 180, 270, -90)")]
    InvalidRotateAngle(i32),
    #[error("invalid resize dimensions: {0}")]
    InvalidResizeDims(String),
    #[error("circle radius must be >= 1")]
    CircleRadiusZero,
    #[error(
        "{op} width and height must both be >= 1 (canvas is {iw}x{ih}; pass pixel dimensions or 0..1 normalized floats)"
    )]
    ZeroSizeRect { op: &'static str, iw: u32, ih: u32 },
    #[error("no font available")]
    NoFont,
    #[error("invalid text (empty or too long)")]
    InvalidText,
}

/// Image editing tool entry point. Owns the data directory (where outputs land)
/// and the HTTP client used to fetch remote image URLs.
pub struct ImageEditTool {
    data_dir: std::path::PathBuf,
    http_client: reqwest::Client,
}

impl ImageEditTool {
    pub fn new(data_dir: impl Into<std::path::PathBuf>) -> Self {
        // Reuse the centralized timeout tier (DEFAULT = 30s, see toolkit/timeouts.rs).
        // `.no_proxy()` is intentionally OMITTED so the platform's HTTP(S)_PROXY
        // env vars apply (corporate proxy support, matches vision.rs behavior).
        let http_client = reqwest::Client::builder()
            .timeout(timeouts::DEFAULT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client for image_edit");
        Self {
            data_dir: data_dir.into(),
            http_client,
        }
    }
}

#[async_trait::async_trait]
impl Tool for ImageEditTool {
    fn name(&self) -> &str {
        "image_edit"
    }

    fn description(&self) -> &str {
        "Edit image via ops (px/0..1 coords). Source: [ORIGINAL] /api/images/…, $cached:user_image, URL, path. Never guess coords: vision(locate,annotate=true) boxes directly, or vision(locate) before crop/draw_rect. Ops: crop/draw_rect/blur_rect: x,y,width,height; rotate: angle(90|180|270); flip: direction; resize: width/height,fit?; adjust; grayscale; draw_circle; draw_line/arrow; draw_polygon: points; draw_text: text,x?,y?,position?. Color: hex/rgba/name."
    }

    fn parameters(&self) -> Value {
        let mut op_props = serde_json::Map::new();
        let core_props = serde_json::json!({
            "type": {
                "type": "string",
                "enum": [
                    "crop", "rotate", "flip", "resize", "adjust", "grayscale",
                    "draw_rect", "draw_circle", "draw_line", "draw_arrow",
                    "draw_polygon", "draw_text", "blur_rect"
                ]
            },
            "x": { "type": "number" },
            "y": { "type": "number" },
            "width": { "type": "number" },
            "height": { "type": "number" },
            "angle": { "type": "integer" },
            "direction": { "type": "string" },
            "fit": { "type": "string" },
            "brightness": { "type": "integer" },
            "contrast": { "type": "integer" },
            "saturation": { "type": "integer" }
        });
        let draw_props = serde_json::json!({
            "cx": { "type": "number" },
            "cy": { "type": "number" },
            "radius": { "type": "number" },
            "x1": { "type": "number" },
            "y1": { "type": "number" },
            "x2": { "type": "number" },
            "y2": { "type": "number" },
            "points": { "type": "array", "items": { "type": "object" } },
            "text": { "type": "string" },
            "position": { "type": "string" },
            "color": { "type": "string" },
            "fill": { "type": "string" },
            "background": { "type": "string" },
            "stroke_width": { "type": "integer" },
            "font_size": { "type": "integer" },
            "mode": { "type": "string" }
        });
        if let Value::Object(m) = core_props {
            op_props.extend(m);
        }
        if let Value::Object(m) = draw_props {
            op_props.extend(m);
        }
        serde_json::json!({
            "type": "object",
            "required": ["image", "operations"],
            "properties": {
                "image": { "type": "string" },
                "operations": {
                    "type": "array",
                    "maxItems": 50,
                    "items": {
                        "type": "object",
                        "required": ["type"],
                        "properties": Value::Object(op_props)
                    }
                },
                "output_format": { "type": "string" },
                "quality": { "type": "integer" },
                "output_filename": { "type": "string" }
            }
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    async fn execute(&self, mut args: Value) -> Result<ToolOutput> {
        normalize_image_edit_args(&mut args);
        validate_operations(&args)?;
        let params: RawImageEditParams = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(format!("invalid image_edit args: {}", e)))?;

        if params.operations.is_empty() {
            return Err(ToolError::InvalidArguments(
                "operations must contain at least one entry".into(),
            ));
        }
        if params.operations.len() > MAX_OPERATIONS {
            return Err(ToolError::InvalidArguments(format!(
                "operations exceeds max {}",
                MAX_OPERATIONS
            )));
        }

        // 1. Load input bytes (data URL / HTTP URL / file path / raw base64).
        let (bytes, input_mime) =
            crate::image_utils::resolve_image(&params.image, &self.http_client, MAX_IMAGE_SIZE)
                .await
                .map_err(ToolError::from)?;

        // 2. Decode.
        let img = image::load_from_memory(&bytes)
            .map_err(|e| ToolError::Execution(format!("image decode failed: {}", e)))?;

        let (w, h) = (img.width(), img.height());
        if w > MAX_DIM || h > MAX_DIM {
            return Err(ToolError::InvalidArguments(format!(
                "decoded image {}x{} exceeds max dimensions {}x{}",
                w, h, MAX_DIM, MAX_DIM
            )));
        }

        // Normalize to RGBA8 upfront so JPEG inputs (decoded as RGB8) also
        // support pixel-diff checks on operation 0.
        let mut img = image::DynamicImage::ImageRgba8(img.to_rgba8());

        // 3. Apply operations atomically (fail -> no file written).
        // Each op reports `pixels_changed` — the "watermark was never visible"
        // failure mode (text drawn off-canvas / behind other ops) otherwise
        // surfaces only when the user complains.
        let mut warnings: Vec<String> = Vec::new();
        let mut operations_detail: Vec<Value> = Vec::new();
        let ops_applied = params.operations.len();
        for (idx, mut raw_op) in params.operations.into_iter().enumerate() {
            let normalized_coords =
                resolve_operation_coordinates(&mut raw_op, img.width(), img.height(), idx)?;
            let op: Operation = serde_json::from_value(raw_op).map_err(|e| {
                ToolError::InvalidArguments(format!(
                    "invalid image_edit operations[{}]: {}",
                    idx, e
                ))
            })?;
            let before: Option<(Vec<u8>, usize)> = {
                let bytes = img.as_bytes();
                (bytes.len() <= PIXEL_DIFF_MAX_BUFFER)
                    .then(|| (bytes.to_vec(), img.color().channel_count() as usize))
            };
            apply_operation(&mut img, &op, &mut warnings, idx).map_err(|e| match e {
                OpError::ZeroSizeRect { .. } => ToolError::InvalidArguments(e.to_string()),
                other => ToolError::Execution(format!("operation failed: {:?}", other)),
            })?;
            let pixels_changed =
                before.and_then(|(buf, ch)| count_changed_pixels(&buf, img.as_bytes(), ch));
            if let Some(0) = pixels_changed
                && is_positional_draw_op(&op)
            {
                // For draw ops, 0 changed pixels almost always means the edit
                // landed outside the canvas or was fully occluded.
                warnings.push(format!(
                        "operations[{}] ({}): changed 0 pixels — verify coordinates land inside the {}x{} canvas",
                        idx,
                        operation_type_name(&op),
                        img.width(),
                        img.height()
                    ));
            }
            let mut detail = serde_json::json!({
                "index": idx,
                "type": operation_type_name(&op),
                "pixels_changed": pixels_changed,
            });
            if normalized_coords {
                detail["normalized_coords"] = Value::Bool(true);
            }
            operations_detail.push(detail);
        }

        // 4. Encode result (preserve input format when caller omitted output_format).
        let target_format = params
            .output_format
            .unwrap_or_else(|| infer_output_format(&input_mime));
        let (out_bytes, mime, ext) = encode_with_quality(&img, target_format, params.quality)?;

        // 5. Write to data/images/<filename>.
        let path = write_image_bytes_to_dir(
            &neomind_core::paths::images_dir_for(&self.data_dir),
            &out_bytes,
            ext,
            params.output_filename.as_deref(),
        )?;

        // 6. Build response (expose durable `/api/images/...` url to the LLM; keep raw
        // host filesystem path in internal metadata so models never leak local paths).
        let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let mut resp = serde_json::json!({
            "url": format!("/api/images/{}", filename),
            "width": img.width(),
            "height": img.height(),
            "size_bytes": out_bytes.len(),
            "image_type": mime,
            "operations_applied": ops_applied,
            "operations_detail": Value::Array(operations_detail),
            "status": "success",
        });
        let source_trimmed = params.image.trim();
        let src_low = source_trimmed.to_ascii_lowercase();
        let is_inline_data = src_low.starts_with("data:")
            || src_low.starts_with("image/")
            || crate::image_utils::looks_like_raw_base64(source_trimmed);
        if !source_trimmed.is_empty() && !is_inline_data && source_trimmed.len() <= 256 {
            let safe_source = if src_low.starts_with("http://") || src_low.starts_with("https://") {
                reqwest::Url::parse(source_trimmed)
                    .ok()
                    .map(|mut parsed| {
                        let _ = parsed.set_username("");
                        let _ = parsed.set_password(None);
                        parsed.set_query(None);
                        parsed.set_fragment(None);
                        parsed.to_string()
                    })
                    .unwrap_or_else(|| source_trimmed.to_string())
            } else {
                source_trimmed.to_string()
            };
            resp["source_image"] = serde_json::Value::String(safe_source);
        }
        if !warnings.is_empty() {
            resp["warnings"] = Value::Array(warnings.into_iter().map(Value::String).collect());
        }
        if params.include_base64 {
            let b64 =
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &out_bytes);
            resp["base64"] = serde_json::Value::String(b64);
        }

        Ok(ToolOutput::success_with_metadata(
            resp,
            serde_json::json!({ "file_path": path.to_string_lossy() }),
        ))
    }
}

/// Pixel bounding box for one-step annotation rendering (e.g. `vision(locate=..., annotate=true)`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct AnnotatedBoxRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Persisted image metadata returned by [`render_annotated_boxes_to_file`].
#[derive(Debug, Clone)]
pub(crate) struct RenderedAnnotatedImage {
    pub path: String,
    pub url: String,
    pub size_bytes: usize,
}

/// Render hollow red bounding boxes onto full-resolution raw image bytes and
/// persist atomically under `images_dir` as `/api/images/<uuid>.<ext>`.
pub(crate) fn render_annotated_boxes_to_file(
    raw_bytes: &[u8],
    input_mime: &str,
    boxes: &[AnnotatedBoxRect],
    images_dir: &std::path::Path,
) -> Result<RenderedAnnotatedImage> {
    if boxes.is_empty() {
        return Err(ToolError::InvalidArguments(
            "render_annotated_boxes_to_file requires at least one box".into(),
        ));
    }
    let mut img = image::load_from_memory(raw_bytes)
        .map_err(|e| ToolError::Execution(format!("decode image for annotation failed: {e}")))?;
    let stroke_width = ((img.width().min(img.height())) / 160).clamp(3, 8);
    let red = image::Rgba([255, 48, 48, 255]);
    for b in boxes {
        if b.width == 0 || b.height == 0 {
            continue;
        }
        apply_draw_rect(
            &mut img,
            b.x,
            b.y,
            b.width,
            b.height,
            red,
            stroke_width,
            None,
        )
        .map_err(|e| ToolError::Execution(format!("draw_rect annotation failed: {e}")))?;
    }
    let target_format = infer_output_format(input_mime);
    let (out_bytes, _mime, ext) = encode_with_quality(&img, target_format, None)?;
    let path = write_image_bytes_to_dir(images_dir, &out_bytes, ext, None)?;
    let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    Ok(RenderedAnnotatedImage {
        path: path.to_string_lossy().into_owned(),
        url: format!("/api/images/{filename}"),
        size_bytes: out_bytes.len(),
    })
}

#[cfg(test)]
impl ImageEditTool {
    fn write_output(
        &self,
        bytes: &[u8],
        ext: &str,
        filename: Option<&str>,
    ) -> Result<std::path::PathBuf> {
        write_image_bytes_to_dir(
            &neomind_core::paths::images_dir_for(&self.data_dir),
            bytes,
            ext,
            filename,
        )
    }
}

/// Write encoded image bytes atomically to `<images_dir>/<filename>`.
///
/// Returns the **absolute** path without `canonicalize` (on macOS `canonicalize`
/// resolves `/tmp` to `/private/tmp`, which `vision.rs` blocklists under `/var/`).
fn write_image_bytes_to_dir(
    images_dir: &std::path::Path,
    bytes: &[u8],
    ext: &str,
    filename: Option<&str>,
) -> Result<std::path::PathBuf> {
    std::fs::create_dir_all(images_dir)
        .map_err(|e| ToolError::Execution(format!("create data/images failed: {}", e)))?;

    let final_name = match filename {
        None => format!("{}.{}", uuid::Uuid::new_v4(), ext),
        Some(name) => {
            let unwrapped = unwrap_images_dir_output_filename(images_dir, name);
            sanitize_filename(unwrapped, ext)?
        }
    };

    let mut path = images_dir.join(&final_name);
    if path.exists() {
        // Name collision — append a short UUID suffix to avoid clobbering.
        let suffix: String = uuid::Uuid::new_v4().to_string().chars().take(6).collect();
        let stem: String = final_name.split('.').next().unwrap_or("img").to_string();
        let new_name = format!("{}_{}.{}", stem, suffix, ext);
        path = images_dir.join(new_name);
    }

    // Write to a .tmp sidecar then rename — atomic on the same filesystem.
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)
        .map_err(|e| ToolError::Execution(format!("write failed: {}", e)))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| ToolError::Execution(format!("rename failed: {}", e)))?;

    if let Some(rel_name) = path.file_name().and_then(|n| n.to_str()) {
        let mime = match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            "tiff" | "tif" => "image/tiff",
            _ => "image/png",
        };
        neomind_core::s3::notify_image_saved(rel_name, &path, mime);
    }

    // Build absolute path WITHOUT canonicalize (see doc comment above).
    let abs = std::env::current_dir()
        .map_err(|e| ToolError::Execution(format!("current_dir failed: {}", e)))?
        .join(&path);
    Ok(abs)
}

/// Unwrap `/api/images/<name>` or `<images_dir>/<name>` when a caller echoes
/// a full path back into `output_filename`; leaves nested/traversal paths intact
/// so [`sanitize_filename`] rejects them cleanly.
fn unwrap_images_dir_output_filename<'a>(images_dir: &std::path::Path, raw: &'a str) -> &'a str {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.ends_with('/')
    {
        return raw;
    }
    if let Some(rest) = trimmed.strip_prefix("/api/images/") {
        if !rest.is_empty() && !rest.contains('/') {
            return rest;
        }
        return raw;
    }
    let trimmed_path = std::path::Path::new(trimmed);
    for candidate_dir in [
        Some(images_dir.to_path_buf()),
        std::env::current_dir().ok().map(|cwd| cwd.join(images_dir)),
        std::fs::canonicalize(images_dir).ok(),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(rel) = trimmed_path.strip_prefix(&candidate_dir)
            && let Some(rel_str) = rel.to_str()
            && !rel_str.is_empty()
            && !rel_str.contains('/')
            && let Some(prefix_len) = trimmed.len().checked_sub(rel_str.len())
            && trimmed.is_char_boundary(prefix_len)
            && &trimmed[prefix_len..] == rel_str
        {
            return &trimmed[prefix_len..];
        }
    }
    raw
}

/// Sanitize a user-supplied filename: reject path components, strip non-alnum
/// chars (keeping `_`, `-`, `.`), strip any trailing image extension the user
/// may have included, then re-attach the canonical `expected_ext`.
fn sanitize_filename(name: &str, expected_ext: &str) -> Result<String> {
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(ToolError::InvalidArguments(format!(
            "output_filename must be a bare filename (e.g. 'result.jpg') or omitted for auto-naming; contains path components: {}",
            name
        )));
    }
    let kept: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect();
    if kept.is_empty() {
        return Err(ToolError::InvalidArguments(format!(
            "output_filename has no valid chars after sanitize: {}",
            name
        )));
    }
    // Strip any known image extension(s) the user may have included, then
    // re-attach the canonical one. We match case-insensitively but preserve
    // the original case of the stem.
    let lower = kept.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(&format!(".{}", expected_ext))
        .or_else(|| lower.strip_suffix(".png"))
        .or_else(|| lower.strip_suffix(".jpeg"))
        .or_else(|| lower.strip_suffix(".jpg"))
        .or_else(|| lower.strip_suffix(".webp"))
        .map(|s| kept[..s.len()].to_string())
        .unwrap_or(kept);
    Ok(format!("{}.{}", stem, expected_ext))
}

/// Required fields per operation type, beyond the `type` tag itself.
/// `draw_text` position (x/y/position) is intentionally absent — defaults to centered.
fn required_fields_for(op_type: &str) -> &'static [&'static str] {
    match op_type {
        "crop" | "draw_rect" | "blur_rect" => &["x", "y", "width", "height"],
        "rotate" => &["angle"],
        "flip" => &["direction"],
        "draw_circle" => &["cx", "cy", "radius"],
        "draw_line" | "draw_arrow" => &["x1", "y1", "x2", "y2"],
        "draw_polygon" => &["points"],
        "draw_text" => &["text"],
        _ => &[],
    }
}

/// Compact per-type required-fields table, embedded in actionable errors (and
/// mirrored in the tool schema description) so the LLM can self-correct on the
/// next round instead of staring at a bare serde "missing field `x`".
const OPERATIONS_CHEAT_SHEET: &str = "crop/draw_rect/blur_rect: x,y,width,height | rotate: angle(90|180|270) | flip: direction(horizontal|vertical) | resize: width and/or height (fit?: contain|cover|stretch) | adjust: brightness/contrast/saturation (-100..100) | grayscale | draw_circle: cx,cy,radius | draw_line/draw_arrow: x1,y1,x2,y2 | draw_polygon: points:[{x,y},...] | draw_text: text (x,y or position optional, defaults to centered)";

/// Operation type tag for `operations_detail` reporting.
fn operation_type_name(op: &Operation) -> &'static str {
    match op {
        Operation::Crop { .. } => "crop",
        Operation::Rotate { .. } => "rotate",
        Operation::Flip { .. } => "flip",
        Operation::Resize { .. } => "resize",
        Operation::Adjust { .. } => "adjust",
        Operation::Grayscale {} => "grayscale",
        Operation::DrawRect { .. } => "draw_rect",
        Operation::DrawCircle { .. } => "draw_circle",
        Operation::DrawLine { .. } => "draw_line",
        Operation::DrawArrow { .. } => "draw_arrow",
        Operation::DrawPolygon { .. } => "draw_polygon",
        Operation::DrawText { .. } => "draw_text",
        Operation::BlurRect { .. } => "blur_rect",
    }
}

/// Coordinate-based draw/blur operations where 0 changed pixels strongly
/// indicates off-canvas coordinates or full occlusion.
fn is_positional_draw_op(op: &Operation) -> bool {
    matches!(
        op,
        Operation::DrawRect { .. }
            | Operation::DrawCircle { .. }
            | Operation::DrawLine { .. }
            | Operation::DrawArrow { .. }
            | Operation::DrawPolygon { .. }
            | Operation::DrawText { .. }
            | Operation::BlurRect { .. }
    )
}

/// Skip per-op pixel diffing above this buffer size — a full-frame clone per
/// operation would double memory for huge images for a purely informational stat.
const PIXEL_DIFF_MAX_BUFFER: usize = 64 * 1024 * 1024;

/// Count pixels whose bytes differ between two same-layout frame buffers.
/// `None` when lengths differ (layout/dimension change, e.g. crop) or the
/// channel count is invalid.
fn count_changed_pixels(before: &[u8], after: &[u8], channels: usize) -> Option<u64> {
    if channels == 0 || before.len() != after.len() {
        return None;
    }
    Some(
        before
            .chunks_exact(channels)
            .zip(after.chunks_exact(channels))
            .filter(|(b, a)| b != a)
            .count() as u64,
    )
}

/// Normalize common schema slips emitted by small models (`fill: true/"true"`
/// using the op's `color`, `fill: false/"false"/"none"` omitting fill, and
/// `x1/y1/x2/y2` corner bounds on `draw_rect`/`blur_rect`/`crop` converted to
/// `x/y/width/height`).
fn normalize_image_edit_args(args: &mut Value) {
    let Some(ops) = args.get_mut("operations").and_then(Value::as_array_mut) else {
        return;
    };
    for op in ops {
        let Some(obj) = op.as_object_mut() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) == Some("draw_text")
            && obj.get("text").is_none_or(Value::is_null)
        {
            for alias in ["label", "content"] {
                if let Some(Value::String(s)) = obj.get(alias)
                    && !s.is_empty()
                {
                    let val = s.clone();
                    obj.remove(alias);
                    obj.insert("text".to_string(), Value::String(val));
                    break;
                }
            }
        }
        if matches!(
            obj.get("type").and_then(Value::as_str),
            Some("draw_rect" | "blur_rect" | "crop")
        ) && !obj.contains_key("x")
            && !obj.contains_key("y")
            && !obj.contains_key("width")
            && !obj.contains_key("height")
            && let (Some(v_x1), Some(v_y1), Some(v_x2), Some(v_y2)) = (
                obj.get("x1").cloned(),
                obj.get("y1").cloned(),
                obj.get("x2").cloned(),
                obj.get("y2").cloned(),
            )
            && let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                v_x1.as_f64().filter(|v| v.is_finite()),
                v_y1.as_f64().filter(|v| v.is_finite()),
                v_x2.as_f64().filter(|v| v.is_finite()),
                v_y2.as_f64().filter(|v| v.is_finite()),
            )
            && (x2 - x1).abs().is_finite()
            && (y2 - y1).abs().is_finite()
        {
            let all_ints = [v_x1, v_y1, v_x2, v_y2]
                .iter()
                .all(|v| v.as_number().is_some_and(|n| n.is_i64() || n.is_u64()));
            obj.remove("x1");
            obj.remove("y1");
            obj.remove("x2");
            obj.remove("y2");
            let (min_x, min_y, w, h) = (x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs());
            if all_ints {
                obj.insert("x".to_string(), Value::from(min_x.round() as i64));
                obj.insert("y".to_string(), Value::from(min_y.round() as i64));
                obj.insert("width".to_string(), Value::from(w.round() as u64));
                obj.insert("height".to_string(), Value::from(h.round() as u64));
            } else {
                obj.insert("x".to_string(), serde_json::json!(min_x));
                obj.insert("y".to_string(), serde_json::json!(min_y));
                obj.insert("width".to_string(), serde_json::json!(w));
                obj.insert("height".to_string(), serde_json::json!(h));
            }
        }
        let fill_action = match obj.get("fill") {
            Some(Value::Bool(true)) => Some(true),
            Some(Value::Bool(false)) => Some(false),
            Some(Value::String(s)) => {
                let low = s.trim().to_ascii_lowercase();
                if low == "true" {
                    Some(true)
                } else if low == "false" || low == "none" {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        };
        match fill_action {
            Some(true) => {
                let fallback = obj
                    .get("color")
                    .cloned()
                    .unwrap_or_else(|| Value::String("#FF0000".into()));
                obj.insert("fill".to_string(), fallback);
            }
            Some(false) => {
                obj.remove("fill");
            }
            None => {}
        }
    }
}

fn is_supported_operation_type(op_type: &str) -> bool {
    matches!(
        op_type,
        "crop"
            | "rotate"
            | "flip"
            | "resize"
            | "adjust"
            | "grayscale"
            | "draw_rect"
            | "draw_circle"
            | "draw_line"
            | "draw_arrow"
            | "draw_polygon"
            | "draw_text"
            | "blur_rect"
    )
}

/// Returns `true` when every coordinate in `vals` is finite within `0.0..=1.0`
/// and either at least one is strictly fractional (`0.0 < v < 1.0`) or every
/// coordinate was passed as an explicit float (`0.0` / `1.0`) with at least
/// one positive value (e.g. full-frame `crop(0.0, 0.0, 1.0, 1.0)` vs pixel
/// integer `draw_rect(0, 0, 1, 1)`).
fn is_unit_normalized_json(vals: &[&Value]) -> bool {
    if vals.is_empty() {
        return false;
    }
    let mut nums = Vec::with_capacity(vals.len());
    let mut all_explicit_floats = true;
    for v in vals {
        let Some(n) = v.as_number() else {
            return false;
        };
        let Some(f) = n
            .as_f64()
            .filter(|f| f.is_finite() && (0.0..=1.0).contains(f))
        else {
            return false;
        };
        if n.is_i64() || n.is_u64() {
            all_explicit_floats = false;
        }
        nums.push(f);
    }
    nums.iter().any(|&v| v > 0.0 && v < 1.0)
        || (all_explicit_floats && nums.iter().any(|&v| v > 0.0))
}

/// Round any finite float JSON number under `obj[key]` to an integer JSON value
/// so `serde_json::from_value::<Operation>` accepts rounded pixel floats like
/// `150.4` or `10.0`. Leaves negative numbers untouched when `!allow_negative`.
fn round_json_number_to_int(val: &mut Value, allow_negative: bool) {
    let Some(n) = val.as_number() else {
        return;
    };
    if n.is_i64() || n.is_u64() {
        return;
    }
    let Some(f) = n.as_f64().filter(|v| v.is_finite()) else {
        return;
    };
    if !allow_negative && f < 0.0 {
        return;
    }
    let rounded = f.round();
    if allow_negative {
        if rounded >= i64::MIN as f64 && rounded <= i64::MAX as f64 {
            *val = Value::from(rounded as i64);
        }
    } else if rounded >= 0.0 && rounded <= u64::MAX as f64 {
        *val = Value::from(rounded as u64);
    }
}

fn round_obj_int_field(obj: &mut serde_json::Map<String, Value>, key: &str, allow_negative: bool) {
    if let Some(val) = obj.get_mut(key) {
        round_json_number_to_int(val, allow_negative);
    }
}

/// Scale `0..1` normalized coordinates for one operation against live `(img_w, img_h)`
/// canvas dimensions, or round non-normalized float pixels to integers.
/// Returns `Ok(true)` iff `0..1` normalized scaling was applied.
fn resolve_operation_coordinates(
    op: &mut Value,
    img_w: u32,
    img_h: u32,
    op_idx: usize,
) -> Result<bool> {
    let Some(obj) = op.as_object_mut() else {
        return Ok(false);
    };
    let Some(op_type) = obj.get("type").and_then(Value::as_str).map(str::to_string) else {
        return Ok(false);
    };

    for style_key in [
        "stroke_width",
        "font_size",
        "padding",
        "head_length",
        "intensity",
    ] {
        round_obj_int_field(obj, style_key, false);
    }

    match op_type.as_str() {
        "crop" | "draw_rect" | "blur_rect" => {
            let signed_origin = op_type != "crop";
            if let (Some(vx), Some(vy), Some(vw), Some(vh)) = (
                obj.get("x"),
                obj.get("y"),
                obj.get("width"),
                obj.get("height"),
            ) {
                if is_unit_normalized_json(&[vx, vy, vw, vh]) {
                    let (x, y, w, h) = (
                        vx.as_f64().unwrap(),
                        vy.as_f64().unwrap(),
                        vw.as_f64().unwrap(),
                        vh.as_f64().unwrap(),
                    );
                    let mut x_px = (x * img_w as f64).round() as u64;
                    let mut y_px = (y * img_h as f64).round() as u64;
                    let mut w_px = if w > 0.0 {
                        ((w * img_w as f64).round() as u64).max(1)
                    } else {
                        0
                    };
                    let mut h_px = if h > 0.0 {
                        ((h * img_h as f64).round() as u64).max(1)
                    } else {
                        0
                    };
                    if op_type == "crop" {
                        if x < 1.0 && w > 0.0 {
                            x_px = x_px.min((img_w as u64).saturating_sub(1));
                        }
                        if y < 1.0 && h > 0.0 {
                            y_px = y_px.min((img_h as u64).saturating_sub(1));
                        }
                        if x + w <= 1.0 + 1e-6 {
                            w_px = w_px.min((img_w as u64).saturating_sub(x_px));
                        }
                        if y + h <= 1.0 + 1e-6 {
                            h_px = h_px.min((img_h as u64).saturating_sub(y_px));
                        }
                    }
                    obj.insert("x".to_string(), Value::from(x_px));
                    obj.insert("y".to_string(), Value::from(y_px));
                    obj.insert("width".to_string(), Value::from(w_px));
                    obj.insert("height".to_string(), Value::from(h_px));
                    return Ok(true);
                }
                if let (Some(x), Some(y), Some(w), Some(h)) =
                    (vx.as_f64(), vy.as_f64(), vw.as_f64(), vh.as_f64())
                {
                    let vals = [x, y, w, h];
                    let has_gt_one = vals.iter().any(|&v| v.is_finite() && v > 1.0);
                    let has_unit_frac = vals.iter().any(|&v| v.is_finite() && v > 0.0 && v < 1.0);
                    if has_gt_one && has_unit_frac {
                        return Err(ToolError::InvalidArguments(format!(
                            "operations[{op_idx}] ({op_type}) mixes normalized 0..1 fractions with pixel coordinates > 1 (x={x}, y={y}, width={w}, height={h}). Pass EITHER all integer pixels from vision.boxes (0..{img_w} x 0..{img_h}) OR all 0..1 floats."
                        )));
                    }
                }
            }
            round_obj_int_field(obj, "x", signed_origin);
            round_obj_int_field(obj, "y", signed_origin);
            round_obj_int_field(obj, "width", false);
            round_obj_int_field(obj, "height", false);
            Ok(false)
        }
        "draw_circle" => {
            let cx_key = if obj.contains_key("cx") { "cx" } else { "x" };
            let cy_key = if obj.contains_key("cy") { "cy" } else { "y" };
            if let (Some(vcx), Some(vcy), Some(vr)) =
                (obj.get(cx_key), obj.get(cy_key), obj.get("radius"))
                && is_unit_normalized_json(&[vcx, vcy, vr])
            {
                let (cx, cy, r) = (
                    vcx.as_f64().unwrap(),
                    vcy.as_f64().unwrap(),
                    vr.as_f64().unwrap(),
                );
                let cx_px = (cx * img_w as f64).round() as i64;
                let cy_px = (cy * img_h as f64).round() as i64;
                let r_px = if r > 0.0 {
                    ((r * img_w.min(img_h) as f64).round() as u64).max(1)
                } else {
                    0
                };
                obj.insert(cx_key.to_string(), Value::from(cx_px));
                obj.insert(cy_key.to_string(), Value::from(cy_px));
                obj.insert("radius".to_string(), Value::from(r_px));
                return Ok(true);
            }
            round_obj_int_field(obj, cx_key, true);
            round_obj_int_field(obj, cy_key, true);
            round_obj_int_field(obj, "radius", false);
            Ok(false)
        }
        "draw_line" | "draw_arrow" => {
            if let (Some(vx1), Some(vy1), Some(vx2), Some(vy2)) =
                (obj.get("x1"), obj.get("y1"), obj.get("x2"), obj.get("y2"))
                && is_unit_normalized_json(&[vx1, vy1, vx2, vy2])
            {
                let (x1, y1, x2, y2) = (
                    vx1.as_f64().unwrap(),
                    vy1.as_f64().unwrap(),
                    vx2.as_f64().unwrap(),
                    vy2.as_f64().unwrap(),
                );
                obj.insert(
                    "x1".to_string(),
                    Value::from((x1 * img_w as f64).round() as i64),
                );
                obj.insert(
                    "y1".to_string(),
                    Value::from((y1 * img_h as f64).round() as i64),
                );
                obj.insert(
                    "x2".to_string(),
                    Value::from((x2 * img_w as f64).round() as i64),
                );
                obj.insert(
                    "y2".to_string(),
                    Value::from((y2 * img_h as f64).round() as i64),
                );
                return Ok(true);
            }
            round_obj_int_field(obj, "x1", true);
            round_obj_int_field(obj, "y1", true);
            round_obj_int_field(obj, "x2", true);
            round_obj_int_field(obj, "y2", true);
            Ok(false)
        }
        "draw_polygon" => {
            let Some(pts) = obj.get_mut("points").and_then(Value::as_array_mut) else {
                return Ok(false);
            };
            let is_norm = {
                let mut refs = Vec::with_capacity(pts.len() * 2);
                let mut valid = true;
                for p in pts.iter() {
                    let Some(po) = p.as_object() else {
                        valid = false;
                        break;
                    };
                    match (po.get("x"), po.get("y")) {
                        (Some(vx), Some(vy)) => {
                            refs.push(vx);
                            refs.push(vy);
                        }
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
                valid && is_unit_normalized_json(&refs)
            };
            if is_norm {
                for pt in pts.iter_mut() {
                    if let Some(po) = pt.as_object_mut()
                        && let (Some(x), Some(y)) = (
                            po.get("x").and_then(Value::as_f64),
                            po.get("y").and_then(Value::as_f64),
                        )
                    {
                        po.insert(
                            "x".to_string(),
                            Value::from((x * img_w as f64).round() as i64),
                        );
                        po.insert(
                            "y".to_string(),
                            Value::from((y * img_h as f64).round() as i64),
                        );
                    }
                }
                return Ok(true);
            }
            for pt in pts {
                if let Some(po) = pt.as_object_mut() {
                    round_obj_int_field(po, "x", true);
                    round_obj_int_field(po, "y", true);
                }
            }
            Ok(false)
        }
        "draw_text" => {
            let mut present_vals: Vec<&Value> = Vec::with_capacity(2);
            for key in ["x", "y"] {
                if let Some(val) = obj.get(key)
                    && !val.is_null()
                {
                    present_vals.push(val);
                }
            }
            if is_unit_normalized_json(&present_vals) {
                if let Some(x) = obj.get("x").and_then(Value::as_f64) {
                    obj.insert(
                        "x".to_string(),
                        Value::from((x * img_w as f64).round() as i64),
                    );
                }
                if let Some(y) = obj.get("y").and_then(Value::as_f64) {
                    obj.insert(
                        "y".to_string(),
                        Value::from((y * img_h as f64).round() as i64),
                    );
                }
                return Ok(true);
            }
            round_obj_int_field(obj, "x", true);
            round_obj_int_field(obj, "y", true);
            Ok(false)
        }
        "resize" => {
            for dim_key in ["width", "height"] {
                if let Some(v) = obj.get(dim_key).and_then(Value::as_f64)
                    && v > 0.0
                    && v < 1.0
                {
                    return Err(ToolError::InvalidArguments(format!(
                        "operations[{op_idx}] (type \"resize\") {dim_key} must be pixel dimensions >= 1, not 0..1 ratios (got {v})"
                    )));
                }
            }
            round_obj_int_field(obj, "width", false);
            round_obj_int_field(obj, "height", false);
            Ok(false)
        }
        "rotate" => {
            round_obj_int_field(obj, "angle", true);
            Ok(false)
        }
        "adjust" => {
            round_obj_int_field(obj, "brightness", true);
            round_obj_int_field(obj, "contrast", true);
            round_obj_int_field(obj, "saturation", true);
            Ok(false)
        }
        _ => Ok(false),
    }
}

/// Pre-scan raw `operations` JSON for missing required fields before serde
/// rejects the whole call with an opaque "missing field `x`". Emits an error
/// that names the failing operation index and exactly what to add.
fn validate_operations(args: &Value) -> Result<()> {
    let Some(ops) = args.get("operations").and_then(|v| v.as_array()) else {
        return Ok(()); // absent / wrong shape — let serde report it
    };
    for (i, op) in ops.iter().enumerate() {
        let Some(obj) = op.as_object() else {
            return Err(ToolError::InvalidArguments(format!(
                "operations[{i}] must be a JSON object with a `type` field"
            )));
        };
        let Some(op_type) = obj.get("type").and_then(|t| t.as_str()) else {
            return Err(ToolError::InvalidArguments(format!(
                "operations[{}] has no `type` field. Valid types: crop, rotate, flip, resize, adjust, grayscale, draw_rect, draw_circle, draw_line, draw_arrow, draw_polygon, draw_text, blur_rect. Required fields per type: {}",
                i, OPERATIONS_CHEAT_SHEET
            )));
        };
        if !is_supported_operation_type(op_type) {
            return Err(ToolError::InvalidArguments(format!(
                "operations[{}] has unknown `type` \"{}\". Valid types: crop, rotate, flip, resize, adjust, grayscale, draw_rect, draw_circle, draw_line, draw_arrow, draw_polygon, draw_text, blur_rect",
                i, op_type
            )));
        }
        if op_type == "resize"
            && obj.get("width").is_none_or(Value::is_null)
            && obj.get("height").is_none_or(Value::is_null)
        {
            return Err(ToolError::InvalidArguments(format!(
                "operations[{}] (type \"resize\") requires at least one of: width, height. Required fields per type: {}",
                i, OPERATIONS_CHEAT_SHEET
            )));
        }
        let missing: Vec<&str> = required_fields_for(op_type)
            .iter()
            .filter(|f| {
                if obj.contains_key(**f) {
                    return false;
                }
                if op_type == "draw_circle" {
                    return match **f {
                        "cx" => !obj.contains_key("x"),
                        "cy" => !obj.contains_key("y"),
                        _ => true,
                    };
                }
                true
            })
            .copied()
            .collect();
        if !missing.is_empty() {
            return Err(ToolError::InvalidArguments(format!(
                "operations[{}] (type \"{}\") is missing required field(s): {}. Required fields per type: {}",
                i,
                op_type,
                missing.join(", "),
                OPERATIONS_CHEAT_SHEET
            )));
        }
        // Pre-validate numeric coordinate fields and enums before image I/O.
        for coord_field in [
            "x", "y", "width", "height", "cx", "cy", "radius", "x1", "y1", "x2", "y2",
        ] {
            if let Some(val) = obj.get(coord_field)
                && !val.is_null()
                && val.as_f64().is_none_or(|f| !f.is_finite())
            {
                return Err(ToolError::InvalidArguments(format!(
                    "operations[{i}] (type \"{op_type}\") field \"{coord_field}\" must be a finite number"
                )));
            }
        }
        let enum_check: Option<(&str, &[&str])> = match op_type {
            "flip" => Some(("direction", &["horizontal", "vertical"])),
            "resize" => Some(("fit", &["contain", "cover", "stretch"])),
            "blur_rect" => Some(("mode", &["pixelate", "gaussian"])),
            "draw_text" => Some((
                "position",
                &[
                    "top_left",
                    "top_right",
                    "bottom_left",
                    "bottom_right",
                    "center",
                ],
            )),
            _ => None,
        };
        if let Some((field, valid)) = enum_check
            && let Some(val) = obj.get(field)
            && !val.is_null()
        {
            let coord_tip = if op_type == "draw_text" && field == "position" {
                "; for explicit pixel or 0..1 coordinates pass numeric \"x\" and \"y\" fields instead of \"position\""
            } else {
                ""
            };
            match val.as_str() {
                Some(s) if valid.contains(&s) => {}
                Some(s) => {
                    return Err(ToolError::InvalidArguments(format!(
                        "operations[{i}] (type \"{op_type}\") field \"{field}\": invalid value '{s}', expected one of: {}{coord_tip}",
                        valid.join(", ")
                    )));
                }
                None => {
                    return Err(ToolError::InvalidArguments(format!(
                        "operations[{i}] (type \"{op_type}\") field \"{field}\" must be a string ({}){coord_tip}",
                        valid.join(", ")
                    )));
                }
            }
        }
        // Color-format pre-check: serde's raw failure ("invalid digit found
        // in string") names neither the field nor the accepted forms — the
        // model gets nothing to act on (observed: an `rgba(...)` background
        // produced four flailing retries after it).
        for field in ["color", "fill", "background"] {
            if let Some(val) = obj.get(field)
                && !val.is_null()
            {
                let Some(raw) = val.as_str() else {
                    return Err(ToolError::InvalidArguments(format!(
                        "operations[{i}] (type \"{op_type}\") field \"{field}\" must be a color string (#RRGGBB, rgba(...), or color name)"
                    )));
                };
                if parse_color(raw).is_none() {
                    return Err(ToolError::InvalidArguments(format!(
                        "operations[{}] (type \"{}\") field \"{}\": invalid color '{}'. Use #RRGGBB, #RRGGBBAA, rgb(r,g,b), rgba(r,g,b,a), or a named color (red, green, blue, yellow, white, black, ...).",
                        i, op_type, field, raw
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Measure rendered text bounding box `(width, height)` via `imageproc::drawing::text_size`.
fn measure_text_box(font: &ab_glyph::FontArc, font_size: u32, text: &str) -> (u32, u32) {
    let scale = ab_glyph::PxScale::from(font_size as f32);
    let (w, h) = imageproc::drawing::text_size(scale, font, text);
    (w.max(1), h.max(font_size))
}

/// Resolve draw_text top-left `(x, y)` using actual glyph dimensions.
///
/// Priority:
/// 1. Explicit `x` and/or `y` coordinates;
/// 2. Named `position` anchor (`top_left`, `top_right`, `bottom_left`, `bottom_right`, `center`);
/// 3. Fallback to centered (sets `defaulted = true` so a non-fatal notice is surfaced).
#[allow(clippy::too_many_arguments)]
fn resolve_text_position(
    img: &image::DynamicImage,
    x: Option<i32>,
    y: Option<i32>,
    position: Option<TextPosition>,
    text_w: u32,
    text_h: u32,
    padding: u32,
) -> (i32, i32, bool) {
    let box_w = text_w + 2 * padding;
    let box_h = text_h + 2 * padding;
    let iw = img.width() as i32;
    let ih = img.height() as i32;
    let margin = ((img.width().min(img.height()) / 40).clamp(8, 32)) as i32;

    let (anchor_x, anchor_y) = match position.unwrap_or(TextPosition::Center) {
        TextPosition::TopLeft => (margin, margin),
        TextPosition::TopRight => ((iw - box_w as i32 - margin).max(0), margin),
        TextPosition::BottomLeft => (margin, (ih - box_h as i32 - margin).max(0)),
        TextPosition::BottomRight => (
            (iw - box_w as i32 - margin).max(0),
            (ih - box_h as i32 - margin).max(0),
        ),
        TextPosition::Center => (
            ((iw - box_w as i32) / 2).max(0),
            ((ih - box_h as i32) / 2).max(0),
        ),
    };

    let defaulted = x.is_none() && y.is_none() && position.is_none();
    (x.unwrap_or(anchor_x), y.unwrap_or(anchor_y), defaulted)
}

/// Dispatch a single operation against `img`.
///
/// `warnings` collects non-fatal fallback notices (e.g. defaulted draw_text
/// position) surfaced in the tool response so the LLM can adjust next round.
fn apply_operation(
    img: &mut image::DynamicImage,
    op: &Operation,
    warnings: &mut Vec<String>,
    op_index: usize,
) -> std::result::Result<(), OpError> {
    match op {
        Operation::Crop {
            x,
            y,
            width,
            height,
        } => apply_crop(img, *x, *y, *width, *height),
        Operation::Rotate { angle } => apply_rotate(img, *angle),
        Operation::Flip { direction } => {
            apply_flip(img, *direction);
            Ok(())
        }
        Operation::Resize {
            width,
            height,
            fit,
            background,
        } => apply_resize(img, *width, *height, *fit, background.as_ref().map(|c| c.0)),
        Operation::Adjust {
            brightness,
            contrast,
            saturation,
        } => {
            apply_adjust(img, *brightness, *contrast, *saturation);
            Ok(())
        }
        Operation::Grayscale {} => {
            apply_grayscale(img);
            Ok(())
        }
        Operation::DrawRect {
            x,
            y,
            width,
            height,
            color,
            stroke_width,
            fill,
        } => {
            if let Some(fill_color) = fill
                && fill_color.0.0[3] >= 200
            {
                warnings.push(format!(
                    "operations[{op_index}] (draw_rect): opaque `fill` covers the target interior; omit `fill` for hollow bounding boxes (or use low-alpha rgba)."
                ));
            }
            apply_draw_rect(
                img,
                *x,
                *y,
                *width,
                *height,
                color.0,
                *stroke_width,
                fill.clone().map(|c| c.0),
            )
        }
        Operation::DrawCircle {
            cx,
            cy,
            radius,
            color,
            stroke_width,
            fill,
        } => apply_draw_circle(
            img,
            *cx,
            *cy,
            *radius,
            color.0,
            *stroke_width,
            fill.clone().map(|c| c.0),
        ),
        Operation::DrawLine {
            x1,
            y1,
            x2,
            y2,
            color,
            stroke_width,
        } => {
            apply_draw_line(img, *x1, *y1, *x2, *y2, color.0, *stroke_width);
            Ok(())
        }
        Operation::DrawArrow {
            x1,
            y1,
            x2,
            y2,
            color,
            stroke_width,
            head_length,
        } => {
            apply_draw_arrow(
                img,
                *x1,
                *y1,
                *x2,
                *y2,
                color.0,
                *stroke_width,
                *head_length,
            );
            Ok(())
        }
        Operation::DrawPolygon {
            points,
            color,
            stroke_width,
            fill,
            closed,
        } => {
            apply_draw_polygon(
                img,
                points,
                color.0,
                *stroke_width,
                fill.clone().map(|c| c.0),
                *closed,
            );
            Ok(())
        }
        Operation::DrawText {
            x,
            y,
            position,
            text,
            color,
            font_size,
            background,
            padding,
        } => {
            if text.is_empty() || text.chars().count() > 200 {
                return Err(OpError::InvalidText);
            }
            let Some((font, covered, total)) = select_font_for(text) else {
                return Err(OpError::NoFont);
            };
            if covered < total {
                // Missing glyphs rasterize as tofu boxes — distinguish color/bitmap
                // emoji from CJK characters so the warning never misleads.
                let has_emoji = text
                    .chars()
                    .any(|c| c as u32 >= 0x1F000 || matches!(c as u32, 0x2600..=0x27BF));
                if has_emoji {
                    warnings.push(format!(
                        "operations[{}]: draw_text — bitmap/color emoji glyphs are not supported by vector fonts ({}/{} char(s) missing in {}); use plain text or draw_circle/draw_polygon shapes instead",
                        op_index,
                        total - covered,
                        total,
                        font.source
                    ));
                } else {
                    warnings.push(format!(
                        "operations[{}]: draw_text — best probed font ({}) still lacks glyphs for {}/{} char(s) (e.g. CJK); they will render as boxes. Install a CJK font (Linux: `apt install fonts-noto-cjk` / `dnf install google-noto-sans-cjk-ttc-fonts`)",
                        op_index,
                        font.source,
                        total - covered,
                        total
                    ));
                }
            }
            let (text_w, text_h) = measure_text_box(&font.font, *font_size, text);
            let (rx, ry, defaulted) =
                resolve_text_position(img, *x, *y, *position, text_w, text_h, *padding);
            if defaulted {
                warnings.push(format!(
                    "operations[{}]: draw_text x/y omitted — defaulted to centered ({}, {})",
                    op_index, rx, ry
                ));
            }
            apply_draw_text(
                img,
                rx,
                ry,
                text,
                color.0,
                *font_size,
                background.clone().map(|c| c.0),
                *padding,
                &font.font,
            )
        }
        Operation::BlurRect {
            x,
            y,
            width,
            height,
            mode,
            intensity,
        } => apply_blur_rect(img, *x, *y, *width, *height, *mode, *intensity),
    }
}

/// Encode the image to the requested format using default quality.
#[cfg(test)]
fn encode(
    img: &image::DynamicImage,
    fmt: OutputFormat,
) -> Result<(Vec<u8>, &'static str, &'static str)> {
    encode_with_quality(img, fmt, None)
}

/// Encode the image to the requested format with optional JPEG quality (1..=100).
/// Returns `(bytes, mime, extension)`.
fn encode_with_quality(
    img: &image::DynamicImage,
    fmt: OutputFormat,
    quality: Option<u8>,
) -> Result<(Vec<u8>, &'static str, &'static str)> {
    use image::ImageFormat;
    let mut buf = std::io::Cursor::new(Vec::new());
    match fmt {
        OutputFormat::Png => {
            img.write_to(&mut buf, ImageFormat::Png)
                .map_err(|e| ToolError::Execution(format!("png encode: {}", e)))?;
            Ok((buf.into_inner(), "image/png", "png"))
        }
        OutputFormat::Jpeg => {
            // JPEG has no alpha channel — composite onto white if any transparency.
            let to_encode = if has_transparency(img) {
                composite_onto_white(img)
            } else {
                img.clone()
            };
            let q = quality.unwrap_or(85).clamp(1, 100);
            let rgb = to_encode.to_rgb8();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, q);
            enc.encode_image(&rgb)
                .map_err(|e| ToolError::Execution(format!("jpeg encode: {}", e)))?;
            Ok((buf.into_inner(), "image/jpeg", "jpg"))
        }
        OutputFormat::Webp => match img.write_to(&mut buf, ImageFormat::WebP) {
            Ok(()) => Ok((buf.into_inner(), "image/webp", "webp")),
            Err(e) => {
                tracing::warn!(error = %e, "webp encode failed, falling back to png");
                // Replace the cursor entirely. `clear()` only empties the underlying
                // Vec but leaves the cursor position at N — subsequent writes would
                // prepend zero-padding up to N before emitting any new bytes.
                buf = std::io::Cursor::new(Vec::new());
                img.write_to(&mut buf, ImageFormat::Png).map_err(|e2| {
                    ToolError::Execution(format!("png fallback after webp fail: {}", e2))
                })?;
                Ok((buf.into_inner(), "image/png", "png"))
            }
        },
    }
}

fn has_transparency(img: &image::DynamicImage) -> bool {
    img.as_rgba8()
        .map(|b| b.pixels().any(|p| p.0[3] < 255))
        .unwrap_or(false)
}

fn composite_onto_white(img: &image::DynamicImage) -> image::DynamicImage {
    let mut bg = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        img.width(),
        img.height(),
        image::Rgba([255, 255, 255, 255]),
    ));
    image::imageops::overlay(&mut bg, img, 0, 0);
    bg
}

fn apply_crop(
    img: &mut image::DynamicImage,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) -> std::result::Result<(), OpError> {
    if w == 0 || h == 0 {
        return Err(OpError::ZeroAreaCrop);
    }
    let (iw, ih) = (img.width(), img.height());
    // checked_add — `x + w` could overflow u32 in release mode and panic otherwise.
    let x2 = x
        .checked_add(w)
        .ok_or(OpError::CropOutOfBounds { x, y, w, h, iw, ih })?;
    let y2 = y
        .checked_add(h)
        .ok_or(OpError::CropOutOfBounds { x, y, w, h, iw, ih })?;
    if x2 > iw || y2 > ih {
        return Err(OpError::CropOutOfBounds { x, y, w, h, iw, ih });
    }
    let cropped = img.crop_imm(x, y, w, h);
    *img = cropped;
    Ok(())
}

fn apply_rotate(img: &mut image::DynamicImage, angle: i32) -> std::result::Result<(), OpError> {
    match angle.rem_euclid(360) {
        0 => Ok(()),
        90 => {
            *img = img.rotate90();
            Ok(())
        }
        180 => {
            *img = img.rotate180();
            Ok(())
        }
        270 => {
            *img = img.rotate270();
            Ok(())
        }
        _ => Err(OpError::InvalidRotateAngle(angle)),
    }
}

fn apply_flip(img: &mut image::DynamicImage, direction: FlipDirection) {
    match direction {
        FlipDirection::Horizontal => *img = img.fliph(),
        FlipDirection::Vertical => *img = img.flipv(),
    }
}

fn apply_resize(
    img: &mut image::DynamicImage,
    width: Option<u32>,
    height: Option<u32>,
    fit: Option<ResizeFit>,
    background: Option<image::Rgba<u8>>,
) -> std::result::Result<(), OpError> {
    use image::imageops::FilterType;
    let (iw, ih) = (img.width(), img.height());
    if iw == 0 || ih == 0 {
        return Err(OpError::InvalidResizeDims(
            "source image has zero size".into(),
        ));
    }

    let validate_dim = |label: &str, v: u32| -> std::result::Result<u32, OpError> {
        if v == 0 || v > MAX_DIM {
            Err(OpError::InvalidResizeDims(format!(
                "{label} must be in 1..={MAX_DIM}, got {v}"
            )))
        } else {
            Ok(v)
        }
    };

    match (width, height) {
        (None, None) => Err(OpError::InvalidResizeDims(
            "provide at least width or height".into(),
        )),
        (Some(w), None) => {
            let w = validate_dim("width", w)?;
            let h = (((ih as u64) * (w as u64) + (iw as u64 / 2)) / (iw as u64)).max(1) as u32;
            let h = validate_dim("computed height", h)?;
            *img = img.resize_exact(w, h, FilterType::Lanczos3);
            Ok(())
        }
        (None, Some(h)) => {
            let h = validate_dim("height", h)?;
            let w = (((iw as u64) * (h as u64) + (ih as u64 / 2)) / (ih as u64)).max(1) as u32;
            let w = validate_dim("computed width", w)?;
            *img = img.resize_exact(w, h, FilterType::Lanczos3);
            Ok(())
        }
        (Some(w), Some(h)) => {
            let w = validate_dim("width", w)?;
            let h = validate_dim("height", h)?;
            match fit {
                None => {
                    *img = img.resize(w, h, FilterType::Lanczos3);
                }
                Some(ResizeFit::Stretch) => {
                    *img = img.resize_exact(w, h, FilterType::Lanczos3);
                }
                Some(ResizeFit::Cover) => {
                    *img = img.resize_to_fill(w, h, FilterType::Lanczos3);
                }
                Some(ResizeFit::Contain) => {
                    let scaled = img.resize(w, h, FilterType::Lanczos3);
                    let bg_color = background.unwrap_or(image::Rgba([255, 255, 255, 255]));
                    let mut canvas = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                        w, h, bg_color,
                    ));
                    let dx = ((w.saturating_sub(scaled.width())) / 2) as i64;
                    let dy = ((h.saturating_sub(scaled.height())) / 2) as i64;
                    image::imageops::overlay(&mut canvas, &scaled, dx, dy);
                    *img = canvas;
                }
            }
            Ok(())
        }
    }
}

fn apply_adjust(
    img: &mut image::DynamicImage,
    brightness: Option<i32>,
    contrast: Option<i32>,
    saturation: Option<i32>,
) {
    if let Some(b) = brightness {
        let clamped = b.clamp(-100, 100);
        if clamped != 0 {
            let delta = ((clamped as f32) * 1.28).round() as i32;
            *img = img.brighten(delta);
        }
    }
    if let Some(c) = contrast {
        let clamped = c.clamp(-100, 100);
        if clamped != 0 {
            *img = img.adjust_contrast(clamped as f32);
        }
    }
    if let Some(s) = saturation {
        let clamped = s.clamp(-100, 100);
        if clamped != 0 {
            let factor = 1.0 + (clamped as f32) / 100.0;
            let mut rgba = img.to_rgba8();
            for p in rgba.pixels_mut() {
                let r = p.0[0] as f32;
                let g = p.0[1] as f32;
                let b = p.0[2] as f32;
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                p.0[0] = (luma + (r - luma) * factor).round().clamp(0.0, 255.0) as u8;
                p.0[1] = (luma + (g - luma) * factor).round().clamp(0.0, 255.0) as u8;
                p.0[2] = (luma + (b - luma) * factor).round().clamp(0.0, 255.0) as u8;
            }
            *img = image::DynamicImage::ImageRgba8(rgba);
        }
    }
}

fn apply_grayscale(img: &mut image::DynamicImage) {
    let mut rgba = img.to_rgba8();
    for p in rgba.pixels_mut() {
        let luma = (0.2126 * p.0[0] as f32 + 0.7152 * p.0[1] as f32 + 0.0722 * p.0[2] as f32)
            .round()
            .clamp(0.0, 255.0) as u8;
        p.0[0] = luma;
        p.0[1] = luma;
        p.0[2] = luma;
    }
    *img = image::DynamicImage::ImageRgba8(rgba);
}

/// A parsed system font kept alive for the process lifetime. Only SELECTED
/// winners are ever materialized (see [`FONT_WINNERS`]) — ab_glyph's owned
/// faces each carry a full copy of the source file, so caching every face of
/// every TTC parked ~200MB of fonts on macOS (Hiragino 24.7MB x4 faces +
/// STHeiti 53.2MB x2).
struct FontCandidate {
    font: ab_glyph::FontArc,
    source: std::borrow::Cow<'static, str>,
}

/// What [`select_font_for`] hands the caller: an Arc HANDLE to the winning
/// face (clone-cheap, shares the cached tables) plus where it came from for
/// diagnostics.
struct FontSelection {
    font: ab_glyph::FontArc,
    source: std::borrow::Cow<'static, str>,
}

/// A face ADDRESS — path + TTC index, no font data held. The scan reads only
/// file headers, so listing every candidate face is effectively free.
struct FaceAddr {
    path: std::borrow::Cow<'static, str>,
    index: u32,
}

/// All probed face addresses (scanned once). CJK-capable paths are listed
/// FIRST in [`system_font_paths`] so they win coverage ties.
static FACE_ADDRS: OnceLock<Vec<FaceAddr>> = OnceLock::new();

/// Parsed WINNERS, one per dominant script class (CJK / everything else).
/// draw_text traffic resolves to one of at most two faces in practice, which
/// bounds the font-resident set to two file copies however many TTCs exist.
static FONT_WINNERS: std::sync::Mutex<[Option<FontCandidate>; 2]> =
    std::sync::Mutex::new([None, None]);

#[derive(Clone, Copy, PartialEq)]
enum ScriptClass {
    Cjk,
    Other,
}

fn script_class(text: &str) -> ScriptClass {
    // Any CJK char makes the text CJK-class: mixed watermark strings
    // ("有人 NE302 …") must resolve to the CJK face, never the Latin one.
    let cjk = text.chars().any(|c| {
        matches!(c as u32,
            0x3000..=0x303F   // CJK punctuation
            | 0x3040..=0x30FF // kana
            | 0x3400..=0x4DBF // ext A
            | 0x4E00..=0x9FFF // unified
            | 0xF900..=0xFAFF // compat
            | 0xFF00..=0xFFEF // fullwidth
        )
    });
    if cjk {
        ScriptClass::Cjk
    } else {
        ScriptClass::Other
    }
}

/// Candidate system font files, CJK-capable first. Order matters: for text
/// every font covers equally (pure Latin), the earliest candidate is chosen.
fn system_font_paths() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Helvetica.ttc",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            "C:\\Windows\\Fonts\\msyh.ttc",
            "C:\\Windows\\Fonts\\msyh.ttf",
            "C:\\Windows\\Fonts\\simhei.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ]
    } else {
        &[
            // Noto CJK — the standard answer on Ubuntu/Debian (fonts-noto-cjk)
            // and Arch-style layouts.
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            // WenQuanYi and Droid fallbacks — common on minimal/headless boxes.
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
            // Latin-only last resort (no CJK glyphs — coverage check will
            // surface a warning instead of silently drawing tofu).
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            // Additional common Linux/Debian/Ubuntu headless font locations.
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/liberation2/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
            "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        ]
    }
}

/// Enumerate candidate faces (headers only, no font data retained). TTC
/// collections contribute one address per face: `try_from_vec` alone would
/// only ever get face 0 (for NotoSansCJK-*.ttc that is the JP variant —
/// legible for Chinese, but the other faces are kept as candidates too).
/// ab_glyph exposes no name table, so faces are distinguished only by glyph
/// coverage downstream.
fn parse_face_addrs(bytes: &[u8], path: std::borrow::Cow<'static, str>, out: &mut Vec<FaceAddr>) {
    const MAX_CACHED_FACES: usize = 8;
    if out.len() >= MAX_CACHED_FACES {
        return;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"ttcf" {
        // TTC header: tag(4) version(4) numFonts(4 BE) offsets[...]
        let num_faces = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        for index in 0..num_faces.min(8) {
            out.push(FaceAddr {
                path: path.clone(),
                index,
            });
            if out.len() >= MAX_CACHED_FACES {
                break;
            }
        }
    } else {
        out.push(FaceAddr { path, index: 0 });
    }
}

fn probe_font_file_header(
    fs_path: &std::path::Path,
    source_path: std::borrow::Cow<'static, str>,
    out: &mut Vec<FaceAddr>,
) {
    let mut header = [0u8; 12];
    let Ok(mut f) = std::fs::File::open(fs_path) else {
        return;
    };
    if std::io::Read::read_exact(&mut f, &mut header).is_ok() {
        let before = out.len();
        parse_face_addrs(&header, source_path.clone(), out);
        if out.len() > before {
            tracing::debug!(
                font_path = %source_path,
                faces = out.len() - before,
                "image_edit: font discovered"
            );
        }
    }
}

/// Bounded fallback walk of Linux font directories when none of the fixed
/// [`system_font_paths`] exist on minimal/container distributions.
#[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
fn probe_fonts_in_dirs(
    roots: &[&std::path::Path],
    max_depth: usize,
    max_files: usize,
    out: &mut Vec<FaceAddr>,
) {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> = roots
        .iter()
        .filter(|p| p.exists())
        .map(|p| ((*p).to_path_buf(), 0usize))
        .collect();
    let mut inspected = 0usize;

    while let Some((dir, depth)) = queue.pop_front() {
        if inspected >= max_files {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if inspected >= max_files {
                break;
            }
            inspected += 1;
            let path = entry.path();
            if path.is_dir() {
                if depth < max_depth {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "ttc" | "otf") {
                candidates.push(path);
            }
        }
    }

    candidates.sort_by(|a, b| {
        let rank = |p: &std::path::Path| {
            let s = p.to_string_lossy().to_ascii_lowercase();
            (
                !(s.contains("cjk") || s.contains("noto")),
                !(s.contains("sans") || s.contains("dejavu") || s.contains("liberation")),
                !s.contains("regular"),
                s,
            )
        };
        rank(a).cmp(&rank(b))
    });

    for path in candidates {
        if out.len() >= 8 {
            break;
        }
        let cow = std::borrow::Cow::Owned(path.to_string_lossy().into_owned());
        probe_font_file_header(&path, cow, out);
    }
}

/// Scan system font paths and enumerate faces. Reads only the first 12
/// bytes of each existing file — cheap, and nothing is retained.
fn probe_faces() -> &'static [FaceAddr] {
    FACE_ADDRS.get_or_init(|| {
        let mut out = Vec::new();
        for path in system_font_paths() {
            probe_font_file_header(
                std::path::Path::new(path),
                std::borrow::Cow::Borrowed(path),
                &mut out,
            );
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        if out.is_empty() {
            probe_fonts_in_dirs(
                &[
                    std::path::Path::new("/usr/share/fonts"),
                    std::path::Path::new("/usr/local/share/fonts"),
                ],
                4,
                64,
                &mut out,
            );
        }
        if out.is_empty() {
            tracing::debug!("image_edit: no system font found");
        }
        out
    })
}

/// Parse ONE face into an owned FontArc (one file copy — the unit of memory
/// this module budgets).
fn load_face(addr: &FaceAddr, bytes: Vec<u8>) -> Option<FontCandidate> {
    if addr.index == 0 && !(bytes.len() >= 12 && &bytes[0..4] == b"ttcf") {
        ab_glyph::FontArc::try_from_vec(bytes).ok()
    } else {
        ab_glyph::FontVec::try_from_vec_and_index(bytes, addr.index)
            .ok()
            .map(ab_glyph::FontArc::new)
    }
    .map(|font| FontCandidate {
        font,
        source: addr.path.clone(),
    })
}

/// Glyph coverage of `text` in a ZERO-COPY borrowed face (probe without
/// paying the owned-copy). Same counting rules as [`coverage`].
fn coverage_of_ref(font: &ab_glyph::FontRef, text: &str) -> (usize, usize) {
    let mut covered = 0usize;
    let mut total = 0usize;
    for ch in text.chars().filter(|c| !c.is_whitespace()) {
        total += 1;
        if font.glyph_id(ch).0 != 0 {
            covered += 1;
        }
    }
    (covered, total.max(1))
}

/// Available-face predicate for tests (warning paths probe inline).
#[cfg(test)]
fn probe_fonts_available() -> bool {
    !probe_faces().is_empty()
}

/// Glyph coverage of `text` in `font`: (covered, total) over non-whitespace
/// chars. `glyph_id == 0` is .notdef — the tofu box the rasterizer draws for
/// unsupported scripts.
fn coverage(font: &ab_glyph::FontArc, text: &str) -> (usize, usize) {
    let mut covered = 0usize;
    let mut total = 0usize;
    for ch in text.chars().filter(|c| !c.is_whitespace()) {
        total += 1;
        if font.glyph_id(ch).0 != 0 {
            covered += 1;
        }
    }
    (covered, total.max(1))
}

/// Pick the font that covers the most of `text`; ties go to the earlier
/// candidate (CJK-capable paths are ordered first in [`system_font_paths`]).
/// Returns the candidate with its (covered, total) so the caller can warn on
/// partial coverage.
/// Byte-bounded cache of raw font-file bytes for the SLOW probe path (text
/// the cached winners don't fully cover — emoji, rare scripts). Without it
/// every such call re-reads every candidate file from disk (~80MB of
/// transient reads on a stock macOS font set, worse on edge-device SD
/// cards); with it, repeat probes are CPU-only. FIFO eviction, budget well
/// under the two owned winner copies the module already holds.
struct FontBytesCache {
    entries: Vec<(std::borrow::Cow<'static, str>, Arc<Vec<u8>>)>,
    bytes: usize,
}

impl FontBytesCache {
    const BUDGET: usize = 32 * 1024 * 1024;

    fn get(&self, path: &str) -> Option<Arc<Vec<u8>>> {
        self.entries
            .iter()
            .find(|(p, _)| p.as_ref() == path)
            .map(|(_, b)| Arc::clone(b))
    }

    fn put(&mut self, path: std::borrow::Cow<'static, str>, bytes: Arc<Vec<u8>>) {
        // A single file over budget would evict everything else for one
        // entry — skip caching it (it still gets read this call).
        if bytes.len() > Self::BUDGET {
            return;
        }
        if self.get(path.as_ref()).is_some() {
            return;
        }
        self.bytes += bytes.len();
        self.entries.push((path, bytes));
        while self.bytes > Self::BUDGET {
            let Some((_, evicted)) = self.entries.first() else {
                break;
            };
            self.bytes -= evicted.len();
            self.entries.remove(0);
        }
    }
}

static FONT_BYTES_CACHE: std::sync::Mutex<FontBytesCache> = std::sync::Mutex::new(FontBytesCache {
    entries: Vec::new(),
    bytes: 0,
});

/// Read a font file through [`FONT_BYTES_CACHE`] — hit: Arc clone, miss:
/// disk read + insert. Lock failures degrade to an uncached read.
fn read_font_bytes(path: std::borrow::Cow<'static, str>) -> Option<Arc<Vec<u8>>> {
    if let Ok(cache) = FONT_BYTES_CACHE.lock()
        && let Some(hit) = cache.get(path.as_ref())
    {
        return Some(hit);
    }
    let bytes = Arc::new(std::fs::read(path.as_ref()).ok()?);
    if let Ok(mut cache) = FONT_BYTES_CACHE.lock() {
        cache.put(path, Arc::clone(&bytes));
    }
    Some(bytes)
}

fn select_font_for(text: &str) -> Option<(FontSelection, usize, usize)> {
    let class = script_class(text) as usize;
    // Fast path: the cached winner for this script class still fully covers
    // the text (re-checked — coverage is per-text, and a mixed follow-up
    // string can outrun a Latin winner).
    if let Ok(winners) = FONT_WINNERS.lock()
        && let Some(cand) = &winners[class]
    {
        let (covered, total) = coverage(&cand.font, text);
        if covered == total {
            return Some((
                FontSelection {
                    font: ab_glyph::FontArc::clone(&cand.font),
                    source: cand.source.clone(),
                },
                covered,
                total,
            ));
        }
    }

    // Slow path: transient zero-copy probing of every candidate face, then
    // materialize ONLY the winner (one owned copy) into the class slot.
    let mut best: Option<(FaceAddr, usize, usize)> = None;
    for addr in probe_faces() {
        let Some(bytes) = read_font_bytes(addr.path.clone()) else {
            continue;
        };
        let face = if addr.index == 0 && !(bytes.len() >= 12 && &bytes[0..4] == b"ttcf") {
            ab_glyph::FontRef::try_from_slice(&bytes)
        } else {
            ab_glyph::FontRef::try_from_slice_and_index(&bytes, addr.index)
        };
        let Ok(face) = face else { continue };
        let (covered, total) = coverage_of_ref(&face, text);
        let take = match best {
            None => true,
            Some((_, best_covered, _)) => covered > best_covered,
        };
        if take {
            best = Some((
                FaceAddr {
                    path: addr.path.clone(),
                    index: addr.index,
                },
                covered,
                total,
            ));
        }
    }
    let (addr, covered, total) = best?;

    // Prefer an already-cached face that ties (memory budget beats re-read).
    if let Ok(winners) = FONT_WINNERS.lock()
        && let Some(existing) = &winners[class]
    {
        let (ecov, etot) = coverage(&existing.font, text);
        if ecov >= covered {
            return Some((
                FontSelection {
                    font: ab_glyph::FontArc::clone(&existing.font),
                    source: existing.source.clone(),
                },
                ecov,
                etot,
            ));
        }
    }

    let bytes = read_font_bytes(addr.path.clone())?;
    let cand = load_face(&addr, (*bytes).clone())?;
    let selection = FontSelection {
        font: ab_glyph::FontArc::clone(&cand.font),
        source: cand.source.clone(),
    };
    if let Ok(mut winners) = FONT_WINNERS.lock() {
        winners[class] = Some(cand);
    }
    Some((selection, covered, total))
}

/// Porter-Duff `source-over` alpha blend of `src` onto pixel `(x, y)` of `rgba`.
/// Out-of-bounds coordinates are safely ignored.
#[inline]
fn blend_pixel(rgba: &mut image::RgbaImage, x: i32, y: i32, src: image::Rgba<u8>) {
    if x < 0 || y < 0 {
        return;
    }
    let (ux, uy) = (x as u32, y as u32);
    if ux >= rgba.width() || uy >= rgba.height() {
        return;
    }
    let sa = src.0[3];
    if sa == 0 {
        return;
    }
    let dst = rgba.get_pixel_mut(ux, uy);
    if sa == 255 {
        *dst = src;
        return;
    }
    let sa_f = sa as f32 / 255.0;
    let da_f = dst.0[3] as f32 / 255.0;
    let inv_sa = 1.0 - sa_f;
    let out_a = sa_f + da_f * inv_sa;
    if out_a <= 0.0 {
        *dst = image::Rgba([0, 0, 0, 0]);
        return;
    }
    for ch in 0..3 {
        let out_c = (src.0[ch] as f32 * sa_f + dst.0[ch] as f32 * da_f * inv_sa) / out_a;
        dst.0[ch] = out_c.round().clamp(0.0, 255.0) as u8;
    }
    dst.0[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// Fill `[x..x+w, y..y+h)` with alpha blending (clipped to image bounds).
fn draw_filled_rect_blended(
    rgba: &mut image::RgbaImage,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    color: image::Rgba<u8>,
) {
    if w == 0 || h == 0 || color.0[3] == 0 {
        return;
    }
    let iw = rgba.width() as i64;
    let ih = rgba.height() as i64;
    let x0 = (x as i64).max(0).min(iw);
    let y0 = (y as i64).max(0).min(ih);
    let x1 = (x as i64 + w as i64).max(0).min(iw);
    let y1 = (y as i64 + h as i64).max(0).min(ih);
    for py in y0..y1 {
        for px in x0..x1 {
            blend_pixel(rgba, px as i32, py as i32, color);
        }
    }
}

/// Draw a capsule-shaped thick line segment with exact `stroke_width` and
/// single-pass alpha blending (no double-blending at overlapping pixels).
fn draw_thick_segment(
    rgba: &mut image::RgbaImage,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: image::Rgba<u8>,
    stroke_width: u32,
) {
    if color.0[3] == 0 {
        return;
    }
    let iw = rgba.width() as i32;
    let ih = rgba.height() as i32;
    if iw == 0 || ih == 0 {
        return;
    }
    let half = (stroke_width.max(1) as f32) * 0.5;
    let r = if stroke_width <= 1 { 0.55_f32 } else { half };
    let r_sq = r * r;

    let dx = x2 - x1;
    let dy = y2 - y1;
    let len_sq = dx * dx + dy * dy;

    let min_y = ((y1.min(y2) - r).floor() as i32).max(0);
    let max_y = ((y1.max(y2) + r).ceil() as i32).min(ih - 1);
    let seg_min_x = ((x1.min(x2) - r).floor() as i32).max(0);
    let seg_max_x = ((x1.max(x2) + r).ceil() as i32).min(iw - 1);
    if min_y > max_y || seg_min_x > seg_max_x {
        return;
    }

    // For near-horizontal or short segments, scanline bounding box is tiny; for
    // tall diagonal segments, tighten x-span per row around the line intersection.
    let inv_dy = if dy.abs() > 1e-4 { Some(dx / dy) } else { None };
    let x_pad = if let Some(slope) = inv_dy {
        r * (1.0 + slope * slope).sqrt() + 1.0
    } else {
        0.0
    };

    for py in min_y..=max_y {
        let py_f = py as f32;
        let (row_x0, row_x1) = if let Some(slope) = inv_dy {
            let x_at_y = x1 + (py_f - y1) * slope;
            let lo = ((x_at_y - x_pad).floor() as i32).max(seg_min_x);
            let hi = ((x_at_y + x_pad).ceil() as i32).min(seg_max_x);
            (lo, hi)
        } else {
            (seg_min_x, seg_max_x)
        };
        for px in row_x0..=row_x1 {
            let px_f = px as f32;
            let dist_sq = if len_sq < 1e-6 {
                let ox = px_f - x1;
                let oy = py_f - y1;
                ox * ox + oy * oy
            } else {
                let t = (((px_f - x1) * dx + (py_f - y1) * dy) / len_sq).clamp(0.0, 1.0);
                let cx = x1 + t * dx;
                let cy = y1 + t * dy;
                let ox = px_f - cx;
                let oy = py_f - cy;
                ox * ox + oy * oy
            };
            if dist_sq <= r_sq {
                blend_pixel(rgba, px, py, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_draw_rect(
    img: &mut image::DynamicImage,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    color: image::Rgba<u8>,
    stroke_width: u32,
    fill: Option<image::Rgba<u8>>,
) -> std::result::Result<(), OpError> {
    if w == 0 || h == 0 {
        return Err(OpError::ZeroSizeRect {
            op: "draw_rect",
            iw: img.width(),
            ih: img.height(),
        });
    }
    let mut rgba = img.to_rgba8();
    if let Some(fill_color) = fill {
        draw_filled_rect_blended(&mut rgba, x, y, w, h, fill_color);
    }
    let t = stroke_width.max(1);
    let top_h = t.min(h);
    let bot_h = t.min(h.saturating_sub(top_h));
    // Top and bottom horizontal edges
    draw_filled_rect_blended(&mut rgba, x, y, w, top_h, color);
    if bot_h > 0 {
        let bot_y =
            (y as i64 + h as i64 - bot_h as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        draw_filled_rect_blended(&mut rgba, x, bot_y, w, bot_h, color);
    }
    // Left and right vertical edges (between top and bottom bands — no corner double-blend)
    let mid_h = h.saturating_sub(top_h + bot_h);
    if mid_h > 0 {
        let mid_y = (y as i64 + top_h as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let left_w = t.min(w);
        let right_w = t.min(w.saturating_sub(left_w));
        draw_filled_rect_blended(&mut rgba, x, mid_y, left_w, mid_h, color);
        if right_w > 0 {
            let right_x = (x as i64 + w as i64 - right_w as i64)
                .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            draw_filled_rect_blended(&mut rgba, right_x, mid_y, right_w, mid_h, color);
        }
    }
    *img = image::DynamicImage::ImageRgba8(rgba);
    Ok(())
}

fn apply_draw_circle(
    img: &mut image::DynamicImage,
    cx: i32,
    cy: i32,
    radius: u32,
    color: image::Rgba<u8>,
    stroke_width: u32,
    fill: Option<image::Rgba<u8>>,
) -> std::result::Result<(), OpError> {
    if radius < 1 {
        return Err(OpError::CircleRadiusZero);
    }
    let mut rgba = img.to_rgba8();
    let iw = rgba.width() as i32;
    let ih = rgba.height() as i32;
    let r = radius as f32;
    let t = stroke_width.max(1) as f32;
    let r_out = r + (t - 1.0) * 0.5 + 0.5;
    let r_in = (r - t * 0.5).max(0.0);
    let r_out_sq = r_out * r_out;
    let r_in_sq = r_in * r_in;
    let fill_sq = r * r;

    let min_x = ((cx as f32 - r_out).floor() as i32).max(0);
    let max_x = ((cx as f32 + r_out).ceil() as i32).min(iw - 1);
    let min_y = ((cy as f32 - r_out).floor() as i32).max(0);
    let max_y = ((cy as f32 + r_out).ceil() as i32).min(ih - 1);

    for py in min_y..=max_y {
        let dy = py as f32 - cy as f32;
        let dy_sq = dy * dy;
        for px in min_x..=max_x {
            let dx = px as f32 - cx as f32;
            let dist_sq = dx * dx + dy_sq;
            if let Some(fill_color) = fill
                && dist_sq <= fill_sq
            {
                blend_pixel(&mut rgba, px, py, fill_color);
            }
            if dist_sq <= r_out_sq && dist_sq >= r_in_sq {
                blend_pixel(&mut rgba, px, py, color);
            }
        }
    }
    *img = image::DynamicImage::ImageRgba8(rgba);
    Ok(())
}

fn apply_draw_line(
    img: &mut image::DynamicImage,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    color: image::Rgba<u8>,
    stroke_width: u32,
) {
    let mut rgba = img.to_rgba8();
    draw_thick_segment(
        &mut rgba,
        x1 as f32,
        y1 as f32,
        x2 as f32,
        y2 as f32,
        color,
        stroke_width,
    );
    *img = image::DynamicImage::ImageRgba8(rgba);
}

#[allow(clippy::too_many_arguments)]
fn apply_draw_arrow(
    img: &mut image::DynamicImage,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    color: image::Rgba<u8>,
    stroke_width: u32,
    head_length: u32,
) {
    let mut rgba = img.to_rgba8();

    // Main line
    draw_thick_segment(
        &mut rgba,
        x1 as f32,
        y1 as f32,
        x2 as f32,
        y2 as f32,
        color,
        stroke_width,
    );

    // Arrowhead: two lines at ~25 degrees from the main line
    let dx = x2 as f32 - x1 as f32;
    let dy = y2 as f32 - y1 as f32;
    let angle = f32::atan2(dy, dx);
    let head_angle1 = angle + 25.0_f32.to_radians();
    let head_angle2 = angle - 25.0_f32.to_radians();
    let hl = head_length as f32;

    let hx1 = x2 as f32 - hl * head_angle1.cos();
    let hy1 = y2 as f32 - hl * head_angle1.sin();
    let hx2 = x2 as f32 - hl * head_angle2.cos();
    let hy2 = y2 as f32 - hl * head_angle2.sin();

    draw_thick_segment(
        &mut rgba,
        x2 as f32,
        y2 as f32,
        hx1,
        hy1,
        color,
        stroke_width,
    );
    draw_thick_segment(
        &mut rgba,
        x2 as f32,
        y2 as f32,
        hx2,
        hy2,
        color,
        stroke_width,
    );
    *img = image::DynamicImage::ImageRgba8(rgba);
}

fn apply_draw_polygon(
    img: &mut image::DynamicImage,
    points: &[PolygonPoint],
    color: image::Rgba<u8>,
    stroke_width: u32,
    fill: Option<image::Rgba<u8>>,
    closed: bool,
) {
    if points.is_empty() {
        return;
    }

    let mut rgba = img.to_rgba8();
    let ipoints: Vec<imageproc::point::Point<i32>> = points
        .iter()
        .map(|p| imageproc::point::Point { x: p.x, y: p.y })
        .collect();

    if closed {
        if ipoints.len() < 3 {
            tracing::warn!(
                "draw_polygon with closed=true requires >=3 points, got {}. Falling back to line.",
                ipoints.len()
            );
            for window in ipoints.windows(2) {
                draw_thick_segment(
                    &mut rgba,
                    window[0].x as f32,
                    window[0].y as f32,
                    window[1].x as f32,
                    window[1].y as f32,
                    color,
                    stroke_width,
                );
            }
            *img = image::DynamicImage::ImageRgba8(rgba);
            return;
        }
        if let Some(fill_color) = fill {
            let min_x = ipoints.iter().map(|p| p.x).min().unwrap();
            let max_x = ipoints.iter().map(|p| p.x).max().unwrap();
            let min_y = ipoints.iter().map(|p| p.y).min().unwrap();
            let max_y = ipoints.iter().map(|p| p.y).max().unwrap();
            let (iw, ih) = (rgba.width() as i32, rgba.height() as i32);
            let xs_lo = min_x.max(0);
            let xs_hi = max_x.min(iw - 1);
            let ys_lo = min_y.max(0);
            let ys_hi = max_y.min(ih - 1);
            for py in ys_lo..=ys_hi {
                for px in xs_lo..=xs_hi {
                    if point_in_polygon(px, py, &ipoints) {
                        blend_pixel(&mut rgba, px, py, fill_color);
                    }
                }
            }
        }
        let n = ipoints.len();
        for i in 0..n {
            let a = &ipoints[i];
            let b = &ipoints[(i + 1) % n];
            draw_thick_segment(
                &mut rgba,
                a.x as f32,
                a.y as f32,
                b.x as f32,
                b.y as f32,
                color,
                stroke_width,
            );
        }
    } else {
        for window in ipoints.windows(2) {
            draw_thick_segment(
                &mut rgba,
                window[0].x as f32,
                window[0].y as f32,
                window[1].x as f32,
                window[1].y as f32,
                color,
                stroke_width,
            );
        }
    }
    *img = image::DynamicImage::ImageRgba8(rgba);
}

/// Standard ray-casting point-in-polygon test.
fn point_in_polygon(px: i32, py: i32, pts: &[imageproc::point::Point<i32>]) -> bool {
    let mut inside = false;
    let n = pts.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (pts[i].x, pts[i].y);
        let (xj, yj) = (pts[j].x, pts[j].y);
        if (yi > py) != (yj > py) {
            let x_inter = (xj - xi) as f32 * (py - yi) as f32 / (yj - yi) as f32 + xi as f32;
            if (px as f32) < x_inter {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

#[allow(clippy::too_many_arguments)]
fn apply_draw_text(
    img: &mut image::DynamicImage,
    x: i32,
    y: i32,
    text: &str,
    color: image::Rgba<u8>,
    font_size: u32,
    background: Option<image::Rgba<u8>>,
    padding: u32,
    font: &ab_glyph::FontArc,
) -> std::result::Result<(), OpError> {
    if text.is_empty() || text.chars().count() > 200 {
        return Err(OpError::InvalidText);
    }

    // Measure actual glyph bounds (fixes CJK width over-estimation from UTF-8 byte len).
    let (text_w, text_h) = measure_text_box(font, font_size, text);

    // Draw alpha-blended background if provided
    if let Some(bg) = background {
        let mut rgba = img.to_rgba8();
        draw_filled_rect_blended(
            &mut rgba,
            x,
            y,
            text_w + 2 * padding,
            text_h + 2 * padding,
            bg,
        );
        *img = image::DynamicImage::ImageRgba8(rgba);
    }

    // Draw text at (x + padding, y + padding)
    use imageproc::drawing::draw_text_mut;
    let scale = ab_glyph::PxScale::from(font_size as f32);
    let draw_x = x + padding as i32;
    let draw_y = y + padding as i32;
    draw_text_mut(img, color, draw_x, draw_y, scale, font, text);

    Ok(())
}

fn apply_blur_rect(
    img: &mut image::DynamicImage,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    mode: Option<BlurMode>,
    intensity: Option<u32>,
) -> std::result::Result<(), OpError> {
    if w == 0 || h == 0 {
        return Err(OpError::ZeroSizeRect {
            op: "blur_rect",
            iw: img.width(),
            ih: img.height(),
        });
    }
    let (x, y) = (x.max(0), y.max(0));
    let (w, h) = (w, h);
    let (iw, ih) = (img.width(), img.height());
    if x as u32 >= iw || y as u32 >= ih {
        return Ok(());
    }
    let x2 = ((x as u32) + w).min(iw);
    let y2 = ((y as u32) + h).min(ih);
    let (cw, ch) = (x2 - x as u32, y2 - y as u32);

    match mode.unwrap_or(BlurMode::Pixelate) {
        BlurMode::Pixelate => {
            let block = intensity.unwrap_or(16).clamp(1, 256);
            let mut rgba = img.to_rgba8();
            let mut by = y as u32;
            while by < y2 {
                let mut bx = x as u32;
                while bx < x2 {
                    let mut rs: u64 = 0;
                    let mut gs: u64 = 0;
                    let mut bs: u64 = 0;
                    let mut as_: u64 = 0;
                    let mut n: u64 = 0;
                    let by_end = (by + block).min(y2);
                    let bx_end = (bx + block).min(x2);
                    for yy in by..by_end {
                        for xx in bx..bx_end {
                            let p = rgba.get_pixel(xx, yy);
                            rs += p.0[0] as u64;
                            gs += p.0[1] as u64;
                            bs += p.0[2] as u64;
                            as_ += p.0[3] as u64;
                            n += 1;
                        }
                    }
                    if n > 0 {
                        let mean = image::Rgba([
                            (rs.checked_div(n).unwrap_or(0)) as u8,
                            (gs.checked_div(n).unwrap_or(0)) as u8,
                            (bs.checked_div(n).unwrap_or(0)) as u8,
                            (as_.checked_div(n).unwrap_or(0)) as u8,
                        ]);
                        for yy in by..by_end {
                            for xx in bx..bx_end {
                                rgba.put_pixel(xx, yy, mean);
                            }
                        }
                    }
                    bx += block;
                }
                by += block;
            }
            *img = image::DynamicImage::ImageRgba8(rgba);
        }
        BlurMode::Gaussian => {
            let radius = intensity.unwrap_or(5).clamp(1, 100) as f32;
            // CRITICAL: use `crop_imm` to get a sub-image, then blur and overlay.
            // NOTE: crop_imm returns a NEW image, it doesn't mutate the receiver.
            let sub = img.crop_imm(x as u32, y as u32, cw, ch);
            let blurred = image::imageops::blur(&sub, radius);
            image::imageops::overlay(img, &blurred, x as i64, y as i64);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, GenericImageView, RgbaImage};

    #[test]
    fn tool_name_and_category() {
        let t = ImageEditTool::new("/tmp");
        assert_eq!(t.name(), "image_edit");
        assert!(matches!(t.category(), ToolCategory::System));
    }

    #[tokio::test]
    async fn execute_rejects_empty_operations() {
        let t = ImageEditTool::new("/tmp");
        let res = t
            .execute(serde_json::json!({
                "image": "data:image/png;base64,",
                "operations": []
            }))
            .await;
        assert!(res.is_err());
    }

    #[test]
    fn sanitize_strips_path_components() {
        assert!(sanitize_filename("../../../etc/foo", "png").is_err());
        assert!(sanitize_filename("a/b", "png").is_err());
        assert!(sanitize_filename("a\\b", "png").is_err());
    }

    #[test]
    fn sanitize_replaces_invalid_chars_and_forces_ext() {
        // Spaces and `!` are dropped; user-supplied `.png` is stripped, `.jpeg` appended.
        let n = sanitize_filename("Alert Zone!.png", "jpeg").unwrap();
        assert_eq!(n, "AlertZone.jpeg");
    }

    #[test]
    fn sanitize_rejects_empty() {
        assert!(sanitize_filename("!!!", "png").is_err());
    }

    /// A throwaway directory for the writer, outside the working tree.
    ///
    /// `std::env::temp_dir()` is not usable here: on macOS it resolves under
    /// `/var/folders/…`, and `image_utils::read_local_image` blocklists `/var/`
    /// (and `/tmp/`), which breaks the read-back these tests exercise. `target/`
    /// is the next best thing — git ignores it, so a run leaves nothing behind
    /// for `git status` to show, and the name carries the pid so two copies of
    /// the suite running at once cannot share a directory.
    ///
    /// `parent()` twice rather than `join("../../target")`: the latter leaves a
    /// literal `..` in the string, and `resolve_image` rejects any path that
    /// contains one.
    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/<crate> sits two levels under the workspace root");
        let dir = workspace
            .join("target")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_preserves_dashes_and_underscores() {
        let n = sanitize_filename("my-snapshot_01", "png").unwrap();
        assert_eq!(n, "my-snapshot_01.png");
    }

    #[test]
    fn write_output_returns_absolute_path() {
        let test_root = scratch_dir("test-tmp-image-edit");
        let tool = ImageEditTool::new(&test_root);
        // 8-byte PNG header is enough for the writer — we don't decode it back.
        let png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let path = tool.write_output(&png, "png", None).unwrap();
        assert!(path.is_absolute(), "path must be absolute, got: {:?}", path);
        #[cfg(unix)]
        assert!(path.starts_with("/"), "unix absolute must start with /");
        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[test]
    fn write_output_honors_custom_filename() {
        let test_root = scratch_dir("test-tmp-image-edit-named");
        let tool = ImageEditTool::new(&test_root);
        let png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let path = tool
            .write_output(&png, "png", Some("custom-name.png"))
            .unwrap();
        assert!(
            path.to_string_lossy().ends_with("custom-name.png"),
            "expected custom-name.png suffix, got: {:?}",
            path
        );
        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[test]
    fn jpeg_output_composites_alpha_onto_white() {
        // Fully transparent 10x10 image — would normally encode as black in JPEG.
        let img = DynamicImage::ImageRgba8(RgbaImage::new(10, 10));
        let (bytes, mime, _ext) = encode(&img, OutputFormat::Jpeg).unwrap();
        assert_eq!(mime, "image/jpeg");
        let decoded = image::load_from_memory(&bytes).unwrap();
        // After compositing onto white, the top-left pixel must be near-white.
        let p = decoded.get_pixel(0, 0);
        assert!(
            p[0] > 200 && p[1] > 200 && p[2] > 200,
            "expected white background after alpha compositing, got {:?}",
            p
        );
    }

    #[test]
    fn png_output_preserves_alpha() {
        // PNG supports alpha — a transparent image should round-trip without
        // being composited.
        let img = DynamicImage::ImageRgba8(RgbaImage::new(10, 10));
        let (bytes, mime, _ext) = encode(&img, OutputFormat::Png).unwrap();
        assert_eq!(mime, "image/png");
        let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
        let p = decoded.get_pixel(0, 0);
        // Alpha channel preserved (transparent).
        assert_eq!(p[3], 0, "png should preserve alpha=0, got {:?}", p);
    }

    /// Build a base64-encoded PNG data URL of the given dimensions.
    fn make_test_png_data_url(w: u32, h: u32) -> String {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let b64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, buf.into_inner());
        format!("data:image/png;base64,{}", b64)
    }

    #[tokio::test]
    async fn chain_image_edit_to_resolve_image_works() {
        let test_root = scratch_dir("test-tmp-image-edit-chain");
        let tool = ImageEditTool::new(&test_root);

        // 1. Build a base64 PNG data URL input.
        let png_url = make_test_png_data_url(200, 200);

        // 2. Run image_edit with a crop operation.
        let args = serde_json::json!({
            "image": png_url,
            "operations": [{"type": "crop", "x": 10, "y": 10, "width": 100, "height": 80}],
            "output_filename": "cropped.png"
        });
        let out = tool.execute(args).await.expect("execute should succeed");
        assert!(
            out.data.get("path").is_none(),
            "LLM-facing image_edit payload must not expose raw host filesystem path: {}",
            out.data
        );
        let url_str = out.data["url"].as_str().expect("url field in response");
        assert!(
            url_str.starts_with("/api/images/"),
            "url must be a durable /api/images/ ref, got: {url_str}"
        );
        let path_str = out
            .metadata
            .as_ref()
            .and_then(|m| m.get("file_path"))
            .and_then(|v| v.as_str())
            .expect("file_path metadata in response")
            .to_string();

        // 3. Path must be absolute.
        assert!(
            path_str.starts_with('/'),
            "path must be absolute, got: {}",
            path_str
        );

        // 4. resolve_image should accept the produced path (round-trip).
        let client = reqwest::Client::new();
        let (bytes, mime) = crate::image_utils::resolve_image(&path_str, &client, 10 * 1024 * 1024)
            .await
            .expect("resolve_image should accept the path");
        assert_eq!(mime, "image/png");
        assert!(!bytes.is_empty());

        // 5. The reloaded image should have the cropped dimensions.
        let reloaded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(
            reloaded.dimensions(),
            (100, 80),
            "cropped image should be 100x80"
        );

        // Cleanup.
        let _ = std::fs::remove_dir_all(&test_root);
    }

    /// Regression for the "missing field `x`" failure: a draw_text without
    /// coordinates must succeed (centered) instead of aborting the whole call.
    #[tokio::test]
    async fn draw_text_without_position_defaults_centered() {
        if !probe_fonts_available() {
            eprintln!("skipping: no system font available");
            return;
        }
        let test_root = scratch_dir("test-tmp-image-edit-center");
        let tool = ImageEditTool::new(&test_root);
        let args = serde_json::json!({
            "image": make_test_png_data_url(200, 100),
            "operations": [{ "type": "draw_text", "text": "2026-09-29 11:37" }]
        });
        let out = tool
            .execute(args)
            .await
            .expect("draw_text without x/y must succeed");
        assert_eq!(out.data["status"].as_str(), Some("success"));
        let warnings = out.data["warnings"].as_array().expect("warnings surfaced");
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("centered")),
            "expected a centered-default warning, got: {:?}",
            warnings
        );
        let _ = std::fs::remove_dir_all(&test_root);
    }

    /// Missing required fields must yield an actionable error naming the
    /// operation index and the per-type cheat sheet — not a bare serde
    /// "missing field `x`" the model cannot recover from.
    #[tokio::test]
    async fn missing_required_field_gives_actionable_error() {
        let tool = ImageEditTool::new("/tmp");
        let args = serde_json::json!({
            "image": make_test_png_data_url(20, 20),
            "operations": [{ "type": "draw_text" }]
        });
        let err = tool.execute(args).await.expect_err("must fail");
        let msg = match err {
            ToolError::InvalidArguments(m) => m,
            _ => panic!("expected InvalidArguments"),
        };
        assert!(
            msg.contains("operations[0]"),
            "error must name the failing index: {}",
            msg
        );
        assert!(
            msg.contains("text"),
            "error must name the missing field: {}",
            msg
        );
        assert!(
            msg.contains("crop/draw_rect/blur_rect"),
            "error must carry the cheat sheet: {}",
            msg
        );
    }

    #[tokio::test]
    async fn operation_without_type_gives_actionable_error() {
        let tool = ImageEditTool::new("/tmp");
        let args = serde_json::json!({
            "image": make_test_png_data_url(20, 20),
            "operations": [{}]
        });
        let err = tool.execute(args).await.expect_err("must fail");
        match err {
            ToolError::InvalidArguments(m) => {
                assert!(
                    m.contains("operations[0]") && m.contains("no `type`"),
                    "got: {}",
                    m
                );
            }
            _ => panic!("expected InvalidArguments"),
        }
    }

    /// The "watermark was never visible" failure mode: text drawn far
    /// off-canvas must report `pixels_changed: 0` + a warning instead of a
    /// bare success the model relays as "done".
    #[tokio::test]
    async fn pixels_changed_flags_off_canvas_text() {
        if !probe_fonts_available() {
            eprintln!("skipping: no system font available");
            return;
        }
        let test_root = scratch_dir("test-tmp-image-edit-offcanvas");
        let tool = ImageEditTool::new(&test_root);
        let args = serde_json::json!({
            "image": make_test_png_data_url(100, 100),
            "operations": [
                { "type": "draw_text", "text": "invisible", "x": -5000, "y": -5000 }
            ]
        });
        let out = tool.execute(args).await.expect("execute succeeds");
        let detail = out.data["operations_detail"][0].clone();
        assert_eq!(detail["pixels_changed"].as_u64(), Some(0));
        let warnings = out.data["warnings"].as_array().expect("warnings surfaced");
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("changed 0 pixels")),
            "expected a 0-pixel warning, got: {:?}",
            warnings
        );
        let _ = std::fs::remove_dir_all(&test_root);
    }

    /// A visible edit must report a positive pixel count and no 0-pixel warning.
    #[tokio::test]
    async fn pixels_changed_positive_for_visible_edit() {
        let test_root = scratch_dir("test-tmp-image-edit-visible");
        let tool = ImageEditTool::new(&test_root);
        let args = serde_json::json!({
            "image": make_test_png_data_url(100, 100),
            "operations": [
                { "type": "draw_rect", "x": 10, "y": 10, "width": 20, "height": 20 }
            ]
        });
        let out = tool.execute(args).await.expect("execute succeeds");
        let detail = out.data["operations_detail"][0].clone();
        assert!(
            detail["pixels_changed"].as_u64().unwrap_or(0) > 0,
            "visible rect must change pixels, got: {}",
            detail["pixels_changed"]
        );
        assert!(
            out.data["warnings"]
                .as_array()
                .map(|w| w.is_empty())
                .unwrap_or(true),
            "no 0-pixel warning expected"
        );
        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[test]
    fn count_changed_pixels_handles_layout_change() {
        assert_eq!(
            count_changed_pixels(&[1, 2, 3, 4], &[1, 2, 3, 4], 4),
            Some(0)
        );
        assert_eq!(
            count_changed_pixels(&[1, 2, 3, 4], &[1, 2, 9, 4], 4),
            Some(1)
        );
        // Dimension/layout change (e.g. crop) → lengths differ → None.
        assert_eq!(count_changed_pixels(&[1, 2, 3, 4], &[1, 2], 4), None);
        assert_eq!(count_changed_pixels(&[1], &[1], 0), None);
    }

    /// The compact flat schema must enumerate all 13 operation types, document
    /// per-type required fields in the description, and stay small enough not
    /// to crowd out 8K-window models; runtime `validate_operations` enforces
    /// per-type required fields.
    #[test]
    fn schema_declares_per_type_required_fields() {
        let t = ImageEditTool::new("/tmp");
        let schema = t.parameters();
        let types = schema["properties"]["operations"]["items"]["properties"]["type"]["enum"]
            .as_array()
            .expect("13-value enum in flat operations items schema");
        assert_eq!(types.len(), 13, "all 13 operation types declared");
        for expected in [
            "crop",
            "rotate",
            "flip",
            "resize",
            "adjust",
            "grayscale",
            "draw_rect",
            "draw_circle",
            "draw_line",
            "draw_arrow",
            "draw_polygon",
            "draw_text",
            "blur_rect",
        ] {
            assert!(
                types.iter().any(|v| v == expected),
                "missing operation type {expected}"
            );
        }
        let desc = t.description();
        assert!(desc.contains("crop/draw_rect/blur_rect: x,y,width,height"));
        assert!(desc.contains("rotate: angle"));
        assert!(desc.contains("draw_text: text"));
        // Runtime validation enforces per-type requirements while keeping draw_text x/y optional.
        assert!(
            validate_operations(&serde_json::json!({
                "image": "$cached:user_image",
                "operations": [{"type": "crop", "x": 0, "y": 0}]
            }))
            .is_err()
        );
        assert!(
            validate_operations(&serde_json::json!({
                "image": "$cached:user_image",
                "operations": [{"type": "resize"}]
            }))
            .is_err()
        );
        assert!(
            validate_operations(&serde_json::json!({
                "image": "$cached:user_image",
                "operations": [{"type": "rotate"}]
            }))
            .is_err()
        );
        assert!(
            validate_operations(&serde_json::json!({
                "image": "$cached:user_image",
                "operations": [{"type": "draw_text"}]
            }))
            .is_err()
        );
        assert!(
            validate_operations(&serde_json::json!({
                "image": "$cached:user_image",
                "operations": [{"type": "draw_text", "text": "ok"}]
            }))
            .is_ok()
        );
    }

    #[tokio::test]
    async fn rotate_jpeg_preserves_format_and_swaps_dimensions() {
        let test_root = scratch_dir("test-tmp-image-edit-rotate-jpg");
        let tool = ImageEditTool::new(&test_root);

        let mut raw = RgbaImage::from_pixel(120, 80, image::Rgba([20, 40, 60, 255]));
        raw.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(raw)
            .to_rgb8()
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .unwrap();
        let b64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, buf.into_inner());
        let jpg_url = format!("data:image/jpeg;base64,{}", b64);

        let out = tool
            .execute(serde_json::json!({
                "image": jpg_url,
                "operations": [{"type": "rotate", "angle": 90}],
                "quality": 80
            }))
            .await
            .expect("rotate jpeg should succeed");
        assert_eq!(out.data["width"].as_u64(), Some(80));
        assert_eq!(out.data["height"].as_u64(), Some(120));
        assert_eq!(out.data["image_type"].as_str(), Some("image/jpeg"));
        assert!(
            out.data["url"].as_str().unwrap_or("").ends_with(".jpg"),
            "expected .jpg url, got {:?}",
            out.data["url"]
        );
        let _ = std::fs::remove_dir_all(&test_root);
    }
}

#[cfg(test)]
mod op_tests {
    use super::*;
    use image::{DynamicImage, GenericImage, GenericImageView, Rgba, RgbaImage};

    fn solid(w: u32, h: u32, c: [u8; 4]) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba(c)))
    }

    #[test]
    fn crop_happy_path() {
        let mut img = solid(200, 200, [255, 0, 0, 255]);
        apply_crop(&mut img, 10, 10, 100, 80).unwrap();
        assert_eq!(img.dimensions(), (100, 80));
    }

    #[test]
    fn crop_out_of_bounds_rejected() {
        let mut img = solid(200, 200, [255, 0, 0, 255]);
        let err = apply_crop(&mut img, 150, 150, 100, 100).unwrap_err();
        assert!(matches!(err, OpError::CropOutOfBounds { .. }));
    }

    #[test]
    fn crop_zero_area_rejected() {
        let mut img = solid(200, 200, [255, 0, 0, 255]);
        let err = apply_crop(&mut img, 10, 10, 0, 50).unwrap_err();
        assert!(matches!(err, OpError::ZeroAreaCrop));
    }

    #[test]
    fn crop_overflow_returns_error_not_panic() {
        let mut img = solid(200, 200, [255, 0, 0, 255]);
        // width = u32::MAX would overflow `x + w` if unchecked.
        let err = apply_crop(&mut img, 100, 100, u32::MAX, 10).unwrap_err();
        assert!(matches!(err, OpError::CropOutOfBounds { .. }));
    }

    #[test]
    fn draw_rect_default_color_red() {
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        apply_draw_rect(
            &mut img,
            10,
            10,
            100,
            80,
            image::Rgba([255, 0, 0, 255]),
            2,
            None,
        )
        .unwrap();
        // The rect's TOP-LEFT CORNER (10,10) is unambiguously on the outline.
        assert_eq!(img.get_pixel(10, 10), image::Rgba([255, 0, 0, 255]));
    }

    #[test]
    fn draw_circle_radius_zero_rejected() {
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        let err = apply_draw_circle(
            &mut img,
            100,
            100,
            0,
            image::Rgba([255, 0, 0, 255]),
            2,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, OpError::CircleRadiusZero));
    }

    #[test]
    fn draw_line_colors_pixel() {
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        apply_draw_line(&mut img, 10, 10, 50, 50, image::Rgba([255, 0, 0, 255]), 2);
        // Midpoint of the line should be colored
        let mid = img.get_pixel(30, 30);
        assert_eq!(mid, image::Rgba([255, 0, 0, 255]));
    }

    #[test]
    fn draw_arrow_draws_arrowhead() {
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        apply_draw_arrow(
            &mut img,
            10,
            10,
            50,
            50,
            image::Rgba([255, 0, 0, 255]),
            2,
            10,
        );
        // Pixel near arrowhead tip (50,50) should be colored
        let tip = img.get_pixel(50, 50);
        assert_eq!(tip, image::Rgba([255, 0, 0, 255]));
    }

    #[test]
    fn draw_polygon_closed_connects_last_to_first() {
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        let points = vec![
            PolygonPoint { x: 10, y: 10 },
            PolygonPoint { x: 50, y: 10 },
            PolygonPoint { x: 50, y: 50 },
        ];
        apply_draw_polygon(
            &mut img,
            &points,
            image::Rgba([255, 0, 0, 255]),
            2,
            None,
            true,
        );
        // Last point (50,50) should connect to first (10,10)
        // Pixel on the closing edge at (30, 30) should be colored
        let closing_edge = img.get_pixel(30, 30);
        assert_eq!(closing_edge, image::Rgba([255, 0, 0, 255]));
    }

    #[test]
    fn draw_polygon_open_does_not_connect() {
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        let points = vec![
            PolygonPoint { x: 10, y: 10 },
            PolygonPoint { x: 50, y: 10 },
            PolygonPoint { x: 50, y: 50 },
        ];
        apply_draw_polygon(
            &mut img,
            &points,
            image::Rgba([255, 0, 0, 255]),
            2,
            None,
            false,
        );
        // Last point (50,50) should NOT connect to first (10,10)
        // Pixel on the would-be closing edge at (30, 30) should NOT be colored
        let no_edge = img.get_pixel(30, 30);
        assert_eq!(no_edge, image::Rgba([0, 0, 0, 255]));
    }

    #[test]
    fn draw_polygon_fill_covers_interior() {
        // Filled triangle: vertices (10,10), (90,10), (50,90).
        // Centroid (50, ~36) is unambiguously interior — outline-only would
        // leave it black. This guards against Gap 2 regression (fill branch
        // identical to outline).
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        let points = vec![
            PolygonPoint { x: 10, y: 10 },
            PolygonPoint { x: 90, y: 10 },
            PolygonPoint { x: 50, y: 90 },
        ];
        apply_draw_polygon(
            &mut img,
            &points,
            image::Rgba([255, 0, 0, 255]),
            2,
            Some(image::Rgba([0, 255, 0, 255])), // green fill
            true,
        );
        // Interior point should be green (fill color).
        let interior = img.get_pixel(50, 36);
        assert_eq!(interior, image::Rgba([0, 255, 0, 255]));
    }

    #[test]
    fn draw_rect_fill_covers_interior() {
        // Guards against Gap 1 regression (fill branch did nothing).
        let mut img = solid(200, 200, [0, 0, 0, 255]);
        apply_draw_rect(
            &mut img,
            10,
            10,
            100,
            80,
            image::Rgba([255, 0, 0, 255]), // red outline
            2,
            Some(image::Rgba([0, 255, 0, 255])), // green fill
        )
        .unwrap();
        // Interior pixel (not on the 1px outline) should be green.
        let interior = img.get_pixel(50, 50);
        assert_eq!(interior, image::Rgba([0, 255, 0, 255]));
    }

    #[test]
    fn draw_text_renders_glyphs_with_background() {
        // System-font dependent: skip cleanly on systems without any of the probed fonts
        let Some((sel, _, _)) = select_font_for("Hi") else {
            eprintln!("skipping: no system font available");
            return;
        };
        let mut img = solid(200, 100, [0, 0, 0, 255]);
        apply_draw_text(
            &mut img,
            10,
            10,
            "Hi",
            image::Rgba([255, 255, 255, 255]),
            24,
            Some(image::Rgba([0, 0, 0, 255])),
            4,
            &sel.font,
        )
        .unwrap();
        // (x,y) is the top-left of the background rect — still pure black bg
        assert_eq!(img.get_pixel(10, 10), image::Rgba([0, 0, 0, 255]));
    }

    #[test]
    fn select_font_covers_drawn_text_when_cjk_font_present() {
        // The field bug: watermark "有人 … 厦门" rendered as tofu because the
        // probe fell back to a Latin-only font. If ANY probed font covers the
        // drawn CJK text, selection must report full coverage.
        let text = "有人 NE302 2026-09-30 厦门市公安局";
        if !probe_fonts_available() {
            eprintln!("skipping: no system font available");
            return;
        }
        let Some((_, covered, total)) = select_font_for(text) else {
            panic!("fonts probed but select_font_for returned None");
        };
        // Transient zero-copy scan: does ANY candidate face cover CJK?
        let any_cjk = probe_faces().iter().any(|addr| {
            let Ok(b) = std::fs::read(addr.path.as_ref()) else {
                return false;
            };
            let face = if addr.index == 0 && !(b.len() >= 12 && &b[0..4] == b"ttcf") {
                ab_glyph::FontRef::try_from_slice(&b)
            } else {
                ab_glyph::FontRef::try_from_slice_and_index(&b, addr.index)
            };
            face.map(|f| coverage_of_ref(&f, "厦门") == (2, 2))
                .unwrap_or(false)
        });
        if !any_cjk {
            eprintln!("skipping: no CJK-capable font probed (expected on bare CI)");
            return;
        }
        assert_eq!(
            covered, total,
            "CJK-capable font present but selection lacks glyphs"
        );
    }

    #[test]
    fn cjk_draw_text_changes_pixels() {
        if !probe_fonts_available() {
            eprintln!("skipping: no system font available");
            return;
        }
        let any_cjk = probe_faces().iter().any(|addr| {
            let Ok(b) = std::fs::read(addr.path.as_ref()) else {
                return false;
            };
            let face = if addr.index == 0 && !(b.len() >= 12 && &b[0..4] == b"ttcf") {
                ab_glyph::FontRef::try_from_slice(&b)
            } else {
                ab_glyph::FontRef::try_from_slice_and_index(&b, addr.index)
            };
            face.map(|f| coverage_of_ref(&f, "厦门") == (2, 2))
                .unwrap_or(false)
        });
        if !any_cjk {
            eprintln!("skipping: no CJK-capable font probed");
            return;
        }
        let mut img = solid(200, 60, [0, 0, 0, 255]);
        let before = img.as_bytes().to_vec();
        apply_draw_text(
            &mut img,
            10,
            10,
            "厦门市公安局",
            image::Rgba([255, 255, 255, 255]),
            24,
            None,
            0,
            &select_font_for("厦门市公安局").unwrap().0.font,
        )
        .unwrap();
        assert_ne!(img.as_bytes(), before.as_slice(), "CJK text drew no pixels");
    }

    /// Parses the exact font the server deployment uses. Opt-in via
    /// NEOMIND_TEST_CJK_TTC=/path/to/NotoSansCJK-Regular.ttc (CI has no CJK
    /// fonts); run locally after `apt install fonts-noto-cjk`.
    #[test]
    fn noto_cjk_ttc_exposes_all_faces_with_full_hanzi_coverage() {
        let Ok(path) = std::env::var("NEOMIND_TEST_CJK_TTC") else {
            eprintln!("skipping: NEOMIND_TEST_CJK_TTC not set");
            return;
        };
        let bytes = std::fs::read(&path).expect("read NEOMIND_TEST_CJK_TTC");
        let mut addrs = Vec::new();
        parse_face_addrs(&bytes, std::borrow::Cow::Borrowed("env"), &mut addrs);
        assert!(
            addrs.len() >= 2,
            "ttc must expose multiple faces, got {}",
            addrs.len()
        );
        // Every face of NotoSansCJK covers the full pan-CJK charset — the
        // field bug (tofu) must be impossible once this font is probed.
        for addr in &addrs {
            let face =
                load_face(addr, std::fs::read(&path).expect("re-read face")).expect("face parses");
            assert_eq!(
                coverage(&face.font, "厦门有人公安"),
                (6, 6),
                "face {}[{}] lacks hanzi coverage",
                face.source,
                addr.index
            );
        }
    }

    #[test]
    fn blur_rect_pixelate_uniform_blocks() {
        let mut img = solid(80, 80, [200, 100, 50, 255]); // uniform input
        apply_blur_rect(&mut img, 0, 0, 80, 80, Some(BlurMode::Pixelate), Some(16)).unwrap();
        assert_eq!(img.get_pixel(40, 40), image::Rgba([200, 100, 50, 255]));
        // Dimensions MUST be unchanged.
        assert_eq!(img.dimensions(), (80, 80));
    }

    #[test]
    fn probe_fonts_in_dirs_discovers_prioritized_fonts_and_respects_bounds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("truetype/liberation");
        let deep = dir.path().join("a/b/c/d/too_deep");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&deep).unwrap();

        let fake_ttf = b"\x00\x01\x00\x00rest_of_header_bytes";
        let sym_font = dir.path().join("SymbolFont.ttf");
        let lib_font = nested.join("LiberationSans-Regular.ttf");
        let ignored_txt = nested.join("README.txt");
        let deep_font = deep.join("Hidden.ttf");
        std::fs::write(&sym_font, fake_ttf).unwrap();
        std::fs::write(&lib_font, fake_ttf).unwrap();
        std::fs::write(&ignored_txt, b"not a font file header").unwrap();
        std::fs::write(&deep_font, fake_ttf).unwrap();

        let mut addrs = Vec::new();
        probe_fonts_in_dirs(&[dir.path()], 3, 32, &mut addrs);
        assert_eq!(
            addrs.len(),
            2,
            "must find only bounded font files: {:#?}",
            addrs.iter().map(|a| &a.path).collect::<Vec<_>>()
        );
        assert!(
            addrs[0].path.contains("LiberationSans-Regular.ttf"),
            "sans/liberation/regular font must rank first, got {}",
            addrs[0].path
        );
        assert!(
            addrs.iter().all(|a| !a.path.contains("Hidden.ttf")),
            "depth bound must skip files deeper than max_depth"
        );
    }

    #[test]
    fn blur_rect_gaussian_alters_pixels_and_preserves_dimensions() {
        let mut img = image::DynamicImage::ImageRgba8(image::RgbaImage::new(100, 100));
        for x in 0..50 {
            for y in 0..100 {
                img.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
            }
        }
        for x in 50..100 {
            for y in 0..100 {
                img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        apply_blur_rect(&mut img, 0, 0, 100, 100, Some(BlurMode::Gaussian), Some(10)).unwrap();
        let mid = img.get_pixel(50, 50);
        assert!(
            mid[0] > 10 && mid[0] < 245,
            "gaussian produced gradient: {}",
            mid[0]
        );
        // CRITICAL regression guard: gaussian mode MUST NOT shrink the image.
        assert_eq!(img.dimensions(), (100, 100));
    }

    #[test]
    fn rotate_90_180_270_and_negative() {
        let mut img = solid(100, 50, [0, 0, 0, 255]);
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        apply_rotate(&mut img, 90).unwrap();
        assert_eq!(img.dimensions(), (50, 100));
        // Top-left (0, 0) rotated 90° CW lands at top-right (49, 0)
        assert_eq!(img.get_pixel(49, 0), Rgba([255, 0, 0, 255]));

        // -90° rotates back to original (100, 50) with red at (0, 0)
        apply_rotate(&mut img, -90).unwrap();
        assert_eq!(img.dimensions(), (100, 50));
        assert_eq!(img.get_pixel(0, 0), Rgba([255, 0, 0, 255]));

        // Non-multiple of 90 rejected cleanly
        assert!(matches!(
            apply_rotate(&mut img, 45),
            Err(OpError::InvalidRotateAngle(45))
        ));
    }

    #[test]
    fn flip_horizontal_and_vertical() {
        let mut img = solid(40, 20, [0, 0, 0, 255]);
        img.put_pixel(0, 0, Rgba([10, 20, 30, 255]));
        apply_flip(&mut img, FlipDirection::Horizontal);
        assert_eq!(img.get_pixel(39, 0), Rgba([10, 20, 30, 255]));
        apply_flip(&mut img, FlipDirection::Vertical);
        assert_eq!(img.get_pixel(39, 19), Rgba([10, 20, 30, 255]));
    }

    #[test]
    fn resize_aspect_contain_cover_and_stretch() {
        // Single dimension keeps aspect ratio (200x100 -> width 100 => 100x50)
        let mut a = solid(200, 100, [100, 100, 100, 255]);
        apply_resize(&mut a, Some(100), None, None, None).unwrap();
        assert_eq!(a.dimensions(), (100, 50));

        // Cover crops to exact target (200x100 -> 80x80)
        let mut b = solid(200, 100, [50, 100, 150, 255]);
        apply_resize(&mut b, Some(80), Some(80), Some(ResizeFit::Cover), None).unwrap();
        assert_eq!(b.dimensions(), (80, 80));

        // Contain pads to exact target with requested background color
        let mut c = solid(200, 100, [10, 10, 10, 255]);
        apply_resize(
            &mut c,
            Some(100),
            Some(100),
            Some(ResizeFit::Contain),
            Some(Rgba([255, 255, 0, 255])),
        )
        .unwrap();
        assert_eq!(c.dimensions(), (100, 100));
        assert_eq!(c.get_pixel(0, 0), Rgba([255, 255, 0, 255]));
        assert_eq!(c.get_pixel(50, 50), Rgba([10, 10, 10, 255]));

        // Stretch hits exact dimensions
        let mut d = solid(200, 100, [0, 0, 0, 255]);
        apply_resize(&mut d, Some(60), Some(90), Some(ResizeFit::Stretch), None).unwrap();
        assert_eq!(d.dimensions(), (60, 90));
    }

    #[test]
    fn adjust_and_grayscale_modify_pixels() {
        let mut img = solid(20, 20, [200, 50, 50, 255]);
        apply_grayscale(&mut img);
        let p = img.get_pixel(10, 10);
        assert_eq!(p[0], p[1]);
        assert_eq!(p[1], p[2]);
        assert_eq!(p[3], 255);

        let mut bright = solid(20, 20, [100, 100, 100, 255]);
        apply_adjust(&mut bright, Some(30), Some(10), None);
        assert!(bright.get_pixel(10, 10)[0] > 100);

        let mut sat = solid(20, 20, [200, 50, 50, 255]);
        apply_adjust(&mut sat, None, None, Some(-100));
        let ps = sat.get_pixel(10, 10);
        assert_eq!(ps[0], ps[1]);
        assert_eq!(ps[1], ps[2]);
    }

    #[test]
    fn stroke_width_and_alpha_blend_are_honored() {
        // Thick 6px red border on black canvas: pixel at (13, 13) (3px inward) must be red!
        let mut img = solid(100, 100, [0, 0, 0, 255]);
        apply_draw_rect(&mut img, 10, 10, 60, 60, Rgba([255, 0, 0, 255]), 6, None).unwrap();
        assert_eq!(img.get_pixel(13, 13), Rgba([255, 0, 0, 255]));
        // Interior beyond 6px stays black
        assert_eq!(img.get_pixel(30, 30), Rgba([0, 0, 0, 255]));

        // Semi-transparent blue fill over white background blends (~50% blue) instead of erasing white!
        let mut blend_img = solid(100, 100, [255, 255, 255, 255]);
        apply_draw_rect(
            &mut blend_img,
            10,
            10,
            40,
            40,
            Rgba([0, 0, 255, 255]),
            1,
            Some(Rgba([0, 0, 255, 128])),
        )
        .unwrap();
        let mid = blend_img.get_pixel(30, 30);
        assert!(
            mid[0] > 100 && mid[0] < 150 && mid[2] == 255 && mid[3] == 255,
            "expected ~50% alpha-blended blue over white, got {:?}",
            mid
        );
    }

    #[test]
    fn draw_text_accepts_more_than_67_cjk_chars() {
        // 80 CJK characters = 240 UTF-8 bytes (> 200 bytes) but only 80 chars (<= 200 chars).
        let text = "测".repeat(80);
        assert!(text.len() > 200 && text.chars().count() == 80);
        let Some((sel, _, _)) = select_font_for(&text) else {
            return;
        };
        let mut img = solid(400, 80, [0, 0, 0, 255]);
        apply_draw_text(
            &mut img,
            10,
            10,
            &text,
            Rgba([255, 255, 255, 255]),
            16,
            None,
            2,
            &sel.font,
        )
        .expect("80 CJK chars must not hit byte-length limit");
    }

    #[test]
    fn resolve_text_position_honors_named_anchors() {
        let img = solid(400, 300, [0, 0, 0, 255]);
        let (tlx, tly, d_tl) =
            resolve_text_position(&img, None, None, Some(TextPosition::TopLeft), 80, 20, 4);
        let (brx, bry, d_br) =
            resolve_text_position(&img, None, None, Some(TextPosition::BottomRight), 80, 20, 4);
        assert!(!d_tl && !d_br, "explicit position must not flag defaulted");
        assert!(tlx < 30 && tly < 30);
        assert!(brx > 280 && bry > 240);
    }
}

#[cfg(test)]
mod color_tests {
    use super::*;

    fn make_test_png_data_url(w: u32, h: u32) -> String {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let b64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, buf.into_inner());
        format!("data:image/png;base64,{}", b64)
    }

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root");
        let dir = workspace
            .join("target")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_color_accepts_all_documented_forms() {
        assert_eq!(parse_color("#FF0000"), Some(image::Rgba([255, 0, 0, 255])));
        assert_eq!(parse_color("00ff00"), Some(image::Rgba([0, 255, 0, 255])));
        assert_eq!(parse_color("#00000080"), Some(image::Rgba([0, 0, 0, 128])));
        // The exact field failure: CSS rgba with fractional alpha.
        assert_eq!(
            parse_color("rgba(0, 0, 0, 0.7)"),
            Some(image::Rgba([0, 0, 0, 179]))
        );
        // rgb() = opaque; alpha 0-255 also accepted.
        assert_eq!(
            parse_color("rgb(10, 20, 30)"),
            Some(image::Rgba([10, 20, 30, 255]))
        );
        assert_eq!(
            parse_color("rgba(1, 2, 3, 128)"),
            Some(image::Rgba([1, 2, 3, 128]))
        );
        assert_eq!(parse_color("red"), Some(image::Rgba([255, 0, 0, 255])));
        assert_eq!(parse_color("Yellow"), Some(image::Rgba([255, 255, 0, 255])));
        assert_eq!(parse_color("transparent"), Some(image::Rgba([0, 0, 0, 0])));
        assert!(parse_color("notacolor").is_none());
        assert!(parse_color("rgba(300, 0, 0, 1)").is_none());
        assert!(parse_color("#GGGGGG").is_none());
        assert!(parse_color("").is_none());
    }

    /// The flail-prevention contract: a bad color names the field, the value,
    /// and the accepted forms — not serde's "invalid digit found in string".
    #[tokio::test]
    async fn bad_color_error_names_field_and_forms() {
        let tool = ImageEditTool::new("/tmp");
        let args = serde_json::json!({
            "image": make_test_png_data_url(20, 20),
            "operations": [
                { "type": "draw_text", "text": "x", "background": "notacolor" }
            ]
        });
        let err = tool.execute(args).await.expect_err("must fail");
        let msg = err.to_string();
        assert!(msg.contains("background"), "{msg}");
        assert!(msg.contains("notacolor"), "{msg}");
        assert!(msg.contains("#RRGGBB"), "{msg}");
    }

    /// End-to-end: the CSS rgba form that used to hard-fail now renders.
    #[tokio::test]
    async fn rgba_background_text_renders() {
        if !probe_fonts_available() {
            eprintln!("skipping: no system font available");
            return;
        }
        let test_root = scratch_dir("test-tmp-image-edit-rgba");
        let tool = ImageEditTool::new(&test_root);
        let args = serde_json::json!({
            "image": make_test_png_data_url(100, 100),
            "operations": [
                { "type": "draw_text", "text": "CamThink", "background": "rgba(0,0,0,0.7)", "font_size": 24 }
            ]
        });
        let out = tool
            .execute(args)
            .await
            .expect("rgba background must succeed");
        assert_eq!(out.data["status"].as_str(), Some("success"));
        assert!(
            out.data["operations_detail"][0]["pixels_changed"]
                .as_u64()
                .unwrap_or(0)
                > 0,
            "text+background must change pixels"
        );
        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[tokio::test]
    async fn named_color_and_source_image_echo_work_end_to_end() {
        let test_root = scratch_dir("test-tmp-image-edit-named-color");
        let src_path = test_root.join("source.png");
        let img = image::RgbaImage::from_pixel(40, 40, image::Rgba([240, 240, 240, 255]));
        img.save(&src_path).unwrap();

        let tool = ImageEditTool::new(&test_root);
        let out = tool
            .execute(serde_json::json!({
                "image": src_path.to_string_lossy(),
                "operations": [
                    { "type": "draw_rect", "x": 4, "y": 4, "width": 20, "height": 20, "color": "red" }
                ]
            }))
            .await
            .expect("named color red must succeed");
        assert_eq!(out.data["status"].as_str(), Some("success"));
        assert_eq!(
            out.data["source_image"].as_str(),
            Some(src_path.to_string_lossy().as_ref())
        );
        assert!(
            out.data["operations_detail"][0]["pixels_changed"]
                .as_u64()
                .unwrap_or(0)
                > 0
        );

        // Case-insensitive RGB/RGBA parses cleanly.
        assert!(parse_color("RGB(10, 20, 30)").is_some());
        assert!(parse_color("RGBA(10, 20, 30, 0.5)").is_some());

        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[tokio::test]
    async fn tolerates_circle_xy_alias_bool_fill_and_jpeg_pixels_changed() {
        let test_root = scratch_dir("test-tmp-image-edit-tolerance-jpeg");
        let src_jpg = test_root.join("photo.jpg");
        let rgb = image::RgbImage::from_pixel(64, 64, image::Rgb([220, 220, 220]));
        rgb.save(&src_jpg).unwrap();

        let tool = ImageEditTool::new(&test_root);

        // 1. JPEG input + draw_circle with x/y aliases + fill: "true" -> positive pixels_changed on op 0.
        let out = tool
            .execute(serde_json::json!({
                "image": src_jpg.to_string_lossy(),
                "operations": [
                    { "type": "draw_circle", "x": 32, "y": 32, "radius": 12, "color": "rgba(255,120,180,0.85)", "fill": "true" },
                    { "type": "draw_rect", "x": 4, "y": 4, "width": 10, "height": 10, "color": "red", "fill": false }
                ]
            }))
            .await
            .expect("circle x/y alias and boolean fill must succeed");
        assert!(
            out.data["operations_detail"][0]["pixels_changed"]
                .as_u64()
                .unwrap_or(0)
                > 0,
            "JPEG op 0 pixels_changed must be positive, got {:?}",
            out.data["operations_detail"]
        );

        // 2. Off-canvas JPEG op 0 must report pixels_changed == 0 + warning.
        let off = tool
            .execute(serde_json::json!({
                "image": src_jpg.to_string_lossy(),
                "operations": [
                    { "type": "draw_rect", "x": 500, "y": 500, "width": 20, "height": 20, "color": "red" }
                ]
            }))
            .await
            .expect("off-canvas still returns success with warning");
        assert_eq!(
            off.data["operations_detail"][0]["pixels_changed"].as_u64(),
            Some(0)
        );
        assert!(
            off.data["warnings"].as_array().is_some_and(|w| w
                .iter()
                .any(|v| v.as_str().unwrap_or("").contains("changed 0 pixels"))),
            "expected 0-pixel warning on JPEG op 0: {:?}",
            off.data["warnings"]
        );

        // 3. output_filename accepting <data_dir>/images/flower.jpg & /api/images/flower.jpg while rejecting escapes.
        let images_sub = test_root.join("images");
        let full_target = images_sub.join("flower.jpg");
        let out_full = tool
            .execute(serde_json::json!({
                "image": src_jpg.to_string_lossy(),
                "output_filename": full_target.to_string_lossy(),
                "operations": [{ "type": "draw_rect", "x": 2, "y": 2, "width": 10, "height": 10 }]
            }))
            .await
            .expect("exact data_dir/images basename should unwrap cleanly");
        assert_eq!(
            out_full.data["url"].as_str(),
            Some("/api/images/flower.jpg")
        );

        let out_api = tool
            .execute(serde_json::json!({
                "image": src_jpg.to_string_lossy(),
                "output_filename": "/api/images/api_named.jpg",
                "operations": [{ "type": "draw_rect", "x": 2, "y": 2, "width": 10, "height": 10 }]
            }))
            .await
            .expect("/api/images/<name> should unwrap cleanly");
        assert_eq!(
            out_api.data["url"].as_str(),
            Some("/api/images/api_named.jpg")
        );

        for bad in [
            "../escape.jpg",
            "/etc/passwd",
            "nested/sub.jpg",
            &format!("{}/中文.png/", images_sub.display()),
            &format!("{}/cat.png/", images_sub.display()),
        ] {
            assert!(
                tool.execute(serde_json::json!({
                    "image": src_jpg.to_string_lossy(),
                    "output_filename": bad,
                    "operations": [{ "type": "grayscale" }]
                }))
                .await
                .is_err(),
                "expected rejection for {bad}"
            );
        }
        let non_ascii_path = format!("{}/中文_out.png", images_sub.display());
        assert_eq!(
            unwrap_images_dir_output_filename(&images_sub, &non_ascii_path),
            "中文_out.png"
        );

        // 4. Emoji missing-glyph warning mentions emoji rather than CJK font install instructions.
        let emoji_out = tool
            .execute(serde_json::json!({
                "image": src_jpg.to_string_lossy(),
                "operations": [{ "type": "draw_text", "text": "🌸", "position": "center" }]
            }))
            .await
            .expect("emoji draw_text executes with warning");
        let warn_joined = emoji_out.data["warnings"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        assert!(warn_joined.contains("emoji"), "{warn_joined}");
        assert!(!warn_joined.contains("fonts-noto-cjk"), "{warn_joined}");

        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[tokio::test]
    async fn zero_size_rect_and_blur_rejected_without_writing_output() {
        let test_root = scratch_dir("test-tmp-image-edit-zerosize");
        let tool = ImageEditTool::new(&test_root);
        for op in [
            serde_json::json!({ "type": "draw_rect", "x": 10, "y": 10, "width": 0, "height": 20 }),
            serde_json::json!({ "type": "draw_rect", "x": 10, "y": 10, "width": 20, "height": 0 }),
            serde_json::json!({ "type": "blur_rect", "x": 10, "y": 10, "width": 0, "height": 10 }),
            serde_json::json!({ "type": "draw_rect", "x": 0.0, "y": 0.0, "width": 0.0, "height": 0.0 }),
        ] {
            let err = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(100, 80),
                    "operations": [op]
                }))
                .await
                .expect_err("zero-size rect/blur must return InvalidArguments");
            match err {
                ToolError::InvalidArguments(msg) => {
                    assert!(
                        msg.contains("100x80"),
                        "expected canvas size in error: {msg}"
                    );
                    assert!(msg.contains("0..1"), "expected 0..1 hint in error: {msg}");
                }
                other => panic!("expected InvalidArguments, got {other:?}"),
            }
        }
        let images_dir = test_root.join("images");
        assert!(
            !images_dir.exists() || std::fs::read_dir(&images_dir).unwrap().next().is_none(),
            "zero-size rect rejection must not write any output file"
        );
        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[tokio::test]
    async fn unit_normalized_0_to_1_coordinates_render_across_ops_and_pipelines() {
        let test_root = scratch_dir("test-tmp-image-edit-norm01");
        let tool = ImageEditTool::new(&test_root);

        // 1. MiniCPM-V corner form and x/y/width/height on 521x383 canvas.
        let out = tool
            .execute(serde_json::json!({
                "image": make_test_png_data_url(521, 383),
                "operations": [
                    { "type": "draw_rect", "x": 0.1, "y": 0.2, "width": 0.4, "height": 0.5, "color": "red", "stroke_width": 2 },
                    { "type": "draw_rect", "x1": 0.5, "y1": 0.1, "x2": 0.9, "y2": 0.4, "color": "lime", "stroke_width": 2 },
                    { "type": "draw_circle", "cx": 0.5, "cy": 0.5, "radius": 0.1, "color": "blue" },
                    { "type": "draw_line", "x1": 0.0, "y1": 0.5, "x2": 0.25, "y2": 0.5, "color": "white" },
                    { "type": "draw_polygon", "points": [
                        {"x": 0.6, "y": 0.6}, {"x": 0.8, "y": 0.6}, {"x": 0.7, "y": 0.8}
                    ], "color": "yellow" },
                    { "type": "blur_rect", "x": 0.8, "y": 0.8, "width": 0.15, "height": 0.15 }
                ]
            }))
            .await
            .expect("0..1 normalized ops should succeed");
        for i in 0..5 {
            assert_eq!(
                out.data["operations_detail"][i]["normalized_coords"].as_bool(),
                Some(true),
                "op {i} should report normalized_coords: true"
            );
            assert!(
                out.data["operations_detail"][i]["pixels_changed"]
                    .as_u64()
                    .unwrap_or(0)
                    > 0,
                "op {i} must modify real pixels"
            );
        }
        let file_path = out
            .metadata
            .as_ref()
            .and_then(|m| m.get("file_path"))
            .and_then(|v| v.as_str())
            .expect("file_path metadata");
        let img = image::open(file_path).unwrap().to_rgba8();
        // Rect 1 top-left border sits at round(0.1 * 521) = 52, round(0.2 * 383) = 77.
        let p = img.get_pixel(52, 77);
        assert!(
            p[0] > 200 && p[1] < 50,
            "expected red border at (52,77), got {p:?}"
        );

        // 2. Odd-width normalized crop + subsequent normalized draw_rect uses post-crop dims!
        let piped = tool
            .execute(serde_json::json!({
                "image": make_test_png_data_url(521, 383),
                "operations": [
                    { "type": "crop", "x": 0.5, "y": 0.5, "width": 0.5, "height": 0.5 },
                    { "type": "draw_rect", "x": 0.1, "y": 0.2, "width": 0.5, "height": 0.5, "color": "red", "stroke_width": 2 }
                ]
            }))
            .await
            .expect("odd-width 0.5 crop + post-crop 0..1 rect must succeed");
        let cw = piped.data["width"].as_u64().unwrap() as u32;
        let ch = piped.data["height"].as_u64().unwrap() as u32;
        assert_eq!((cw, ch), (260, 191));
        assert!(
            piped.data["operations_detail"][1]["pixels_changed"]
                .as_u64()
                .unwrap_or(0)
                > 0
        );

        // 3. Non-normalized pixel floats round cleanly, and integer 1x1 pixel rect stays 1px (no ambiguity).
        let exact_1px = tool
            .execute(serde_json::json!({
                "image": make_test_png_data_url(50, 50),
                "operations": [
                    { "type": "draw_rect", "x": 0, "y": 0, "width": 1, "height": 1, "color": "red" },
                    { "type": "draw_rect", "x": 10.4, "y": 10.6, "width": 15.2, "height": 15.8, "color": "lime" }
                ]
            }))
            .await
            .expect("integer 1x1 and float pixel coords should succeed");
        assert!(
            exact_1px.data["operations_detail"][0]
                .get("normalized_coords")
                .is_none()
        );
        assert_eq!(
            exact_1px.data["operations_detail"][0]["pixels_changed"].as_u64(),
            Some(1)
        );
        assert!(
            exact_1px.data["operations_detail"][1]
                .get("normalized_coords")
                .is_none()
        );
        assert!(
            exact_1px.data["operations_detail"][1]["pixels_changed"]
                .as_u64()
                .unwrap()
                > 10
        );

        // 4. schema declares numeric coord fields.
        let schema = tool.parameters();
        assert_eq!(
            schema["properties"]["operations"]["items"]["properties"]["x"]["type"].as_str(),
            Some("number")
        );

        // 5. Full-frame 0.0..=1.0 float crop preserves full canvas vs integer 1x1 pixel rect.
        let full_crop = tool
            .execute(serde_json::json!({
                "image": make_test_png_data_url(80, 60),
                "operations": [{ "type": "crop", "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0 }]
            }))
            .await
            .expect("full-frame 0.0..=1.0 crop succeeds");
        assert_eq!(full_crop.data["width"].as_u64(), Some(80));
        assert_eq!(full_crop.data["height"].as_u64(), Some(60));
        assert_eq!(
            full_crop.data["operations_detail"][0]["normalized_coords"].as_bool(),
            Some(true)
        );

        // 6. Near-edge normalized crop clamps cleanly instead of ZeroAreaCrop.
        let edge_crop = tool
            .execute(serde_json::json!({
                "image": make_test_png_data_url(521, 383),
                "operations": [{ "type": "crop", "x": 0.9999, "y": 0.0, "width": 0.0001, "height": 0.5 }]
            }))
            .await
            .expect("near-edge normalized crop clamps to 1px");
        assert_eq!(edge_crop.data["width"].as_u64(), Some(1));

        // 7. Reject 0..1 ratio on resize, negative float -0.4 on crop, invalid enum, and non-object op.
        for bad_args in [
            serde_json::json!({
                "image": make_test_png_data_url(100, 100),
                "operations": [{ "type": "resize", "width": 0.5, "height": 0.5 }]
            }),
            serde_json::json!({
                "image": make_test_png_data_url(100, 100),
                "operations": [{ "type": "crop", "x": -0.4, "y": 0, "width": 50, "height": 50 }]
            }),
            serde_json::json!({
                "image": make_test_png_data_url(100, 100),
                "operations": [{ "type": "flip", "direction": "diagonal" }]
            }),
            serde_json::json!({
                "image": make_test_png_data_url(100, 100),
                "operations": [123]
            }),
        ] {
            let err = tool
                .execute(bad_args)
                .await
                .expect_err("invalid op must return InvalidArguments");
            assert!(
                matches!(err, ToolError::InvalidArguments(_)),
                "expected InvalidArguments, got {err:?}"
            );
        }

        // 8. draw_text with normalized x and explicit null y scales x.
        if probe_fonts_available() {
            let text_null_y = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(200, 100),
                    "operations": [{ "type": "draw_text", "text": "Hi", "x": 0.5, "y": null }]
                }))
                .await
                .expect("draw_text x=0.5, y=null succeeds");
            assert_eq!(
                text_null_y.data["operations_detail"][0]["normalized_coords"].as_bool(),
                Some(true)
            );

            // 9. draw_text description mentions x/y, accepts label/content aliases,
            //    and rejects non-anchor `position` with explicit x/y guidance.
            assert!(
                tool.description()
                    .contains("draw_text: text,x?,y?,position?")
            );

            let via_label = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(200, 100),
                    "operations": [{ "type": "draw_text", "label": "A", "x": 20, "y": 20 }]
                }))
                .await
                .expect("draw_text label alias succeeds");
            assert_eq!(via_label.data["operations_applied"].as_u64(), Some(1));

            let via_content = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(200, 100),
                    "operations": [{ "type": "draw_text", "content": "B", "x": 20, "y": 20 }]
                }))
                .await
                .expect("draw_text content alias succeeds");
            assert_eq!(via_content.data["operations_applied"].as_u64(), Some(1));

            let bad_pos = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(200, 100),
                    "operations": [{ "type": "draw_text", "text": "Hi", "position": "x:21,y:106" }]
                }))
                .await
                .expect_err("coordinate string in draw_text.position must fail with x/y hint");
            let msg = bad_pos.to_string();
            assert!(
                msg.contains("numeric \"x\" and \"y\""),
                "expected actionable x/y hint in error: {msg}"
            );

            // 5. Mixed normalized (0..1) and pixel (>1) rect coords are rejected cleanly
            //    (prevents invisible 1x1 dots when models mix vision.boxes with normalized values).
            let mixed_wh = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(200, 100),
                    "operations": [{ "type": "draw_rect", "x": 1.6, "y": 3.2, "width": 0.89, "height": 0.987 }]
                }))
                .await
                .expect_err("mixed pixel origin + normalized size must be rejected");
            assert!(
                mixed_wh.to_string().contains("mixes normalized 0..1"),
                "expected mixed-unit hint: {mixed_wh}"
            );

            let mixed_xy = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(200, 100),
                    "operations": [{ "type": "draw_rect", "x": 0.22, "y": 0.0, "width": 120, "height": 50 }]
                }))
                .await
                .expect_err("mixed normalized origin + pixel size must be rejected");
            assert!(
                mixed_xy.to_string().contains("mixes normalized 0..1"),
                "expected mixed-unit hint: {mixed_xy}"
            );

            // 6. Opaque `fill` on draw_rect surfaces an explicit warning about covering interior.
            let opaque = tool
                .execute(serde_json::json!({
                    "image": make_test_png_data_url(200, 100),
                    "operations": [{ "type": "draw_rect", "x": 10, "y": 10, "width": 40, "height": 30, "color": "red", "fill": "red" }]
                }))
                .await
                .expect("opaque fill still executes");
            let warn_text = opaque.data["warnings"]
                .as_array()
                .expect("opaque fill should emit a warning")
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                warn_text.contains("omit `fill`"),
                "expected hollow-box warning, got: {warn_text}"
            );
        }

        let _ = std::fs::remove_dir_all(&test_root);
    }
}
