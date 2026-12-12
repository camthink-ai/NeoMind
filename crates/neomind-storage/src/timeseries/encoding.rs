//! Self-describing compact binary encoding for [`DataPoint`].
//!
//! Format v1 (`0x01` leading version byte, distinct from legacy JSON `0x7b` `'{'`):
//! - Byte `0`: `0x01` format tag
//! - Byte `1`: flags
//!   - bits `0..=2`: value kind (`0=f64`, `1=i64`, `2=u64`, `3=bool`, `4=null`, `5=string`, `6=json`)
//!   - bit `3` (`0x08`): `quality` present (`f32` LE)
//!   - bit `4` (`0x10`): `metadata` present (`u32` LE byte length + JSON bytes)
//! - Bytes `2..10`: `timestamp` (`i64` LE)
//! - Value payload + optional quality + optional metadata
//!
//! Legacy JSON records in existing `telemetry.redb` files are decoded
//! transparently via `serde_json::from_slice` without any migration.

use serde_json::{Number, Value};

use super::DataPoint;
use crate::Error;

const ENCODING_V1: u8 = 0x01;

const KIND_F64: u8 = 0;
const KIND_I64: u8 = 1;
const KIND_U64: u8 = 2;
const KIND_BOOL: u8 = 3;
const KIND_NULL: u8 = 4;
const KIND_STRING: u8 = 5;
const KIND_JSON: u8 = 6;
const KIND_MASK: u8 = 0x07;

const FLAG_HAS_QUALITY: u8 = 0x08;
const FLAG_HAS_METADATA: u8 = 0x10;

/// Encode a [`DataPoint`] into self-describing compact binary v1 bytes.
pub(crate) fn encode_datapoint(point: &DataPoint) -> Result<Vec<u8>, Error> {
    let mut flags: u8 = match &point.value {
        Value::Number(n) => {
            if n.is_i64() {
                KIND_I64
            } else if n.is_u64() {
                KIND_U64
            } else {
                KIND_F64
            }
        }
        Value::Bool(_) => KIND_BOOL,
        Value::Null => KIND_NULL,
        Value::String(_) => KIND_STRING,
        Value::Array(_) | Value::Object(_) => KIND_JSON,
    };

    if point.quality.is_some() {
        flags |= FLAG_HAS_QUALITY;
    }
    if point.metadata.is_some() {
        flags |= FLAG_HAS_METADATA;
    }

    let approx_val = match &point.value {
        Value::String(s) => 4 + s.len(),
        Value::Bool(_) => 1,
        Value::Null => 0,
        Value::Number(_) => 8,
        Value::Array(_) | Value::Object(_) => 64,
    };
    let mut buf = Vec::with_capacity(10 + approx_val + 8);
    buf.push(ENCODING_V1);
    buf.push(flags);
    buf.extend_from_slice(&point.timestamp.to_le_bytes());

    match &point.value {
        Value::Number(n) => {
            if let Some(v) = n.as_i64() {
                buf.extend_from_slice(&v.to_le_bytes());
            } else if let Some(v) = n.as_u64() {
                buf.extend_from_slice(&v.to_le_bytes());
            } else if let Some(v) = n.as_f64() {
                buf.extend_from_slice(&v.to_le_bytes());
            } else {
                return Err(Error::Storage(
                    "Unsupported JSON number in DataPoint".into(),
                ));
            }
        }
        Value::Bool(b) => buf.push(u8::from(*b)),
        Value::Null => {}
        Value::String(s) => {
            let bytes = s.as_bytes();
            let len = u32::try_from(bytes.len())
                .map_err(|_| Error::Storage("DataPoint string exceeds u32 length".into()))?;
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        Value::Array(_) | Value::Object(_) => {
            let json_bytes = serde_json::to_vec(&point.value)?;
            let len = u32::try_from(json_bytes.len())
                .map_err(|_| Error::Storage("DataPoint JSON payload exceeds u32 length".into()))?;
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(&json_bytes);
        }
    }

    if let Some(q) = point.quality {
        buf.extend_from_slice(&q.to_le_bytes());
    }
    if let Some(meta) = &point.metadata {
        let meta_bytes = serde_json::to_vec(meta)?;
        let len = u32::try_from(meta_bytes.len())
            .map_err(|_| Error::Storage("DataPoint metadata exceeds u32 length".into()))?;
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&meta_bytes);
    }

    Ok(buf)
}

/// Decode either compact binary v1 or legacy JSON [`DataPoint`] bytes.
pub(crate) fn decode_datapoint(bytes: &[u8]) -> Result<DataPoint, Error> {
    if bytes.first() == Some(&ENCODING_V1) {
        decode_v1(bytes)
    } else {
        Ok(serde_json::from_slice(bytes)?)
    }
}

fn read_exact_slice<'a>(bytes: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8], Error> {
    let end = pos
        .checked_add(len)
        .ok_or_else(|| Error::Storage("Binary DataPoint offset overflow".into()))?;
    let slice = bytes
        .get(*pos..end)
        .ok_or_else(|| Error::Storage("Truncated binary DataPoint record".into()))?;
    *pos = end;
    Ok(slice)
}

fn read_u32_le(bytes: &[u8], pos: &mut usize) -> Result<usize, Error> {
    let raw = read_exact_slice(bytes, pos, 4)?;
    Ok(u32::from_le_bytes(raw.try_into().unwrap()) as usize)
}

fn decode_v1(bytes: &[u8]) -> Result<DataPoint, Error> {
    if bytes.len() < 10 {
        return Err(Error::Storage("Binary DataPoint header truncated".into()));
    }
    let flags = bytes[1];
    let mut pos = 2;

    let ts_raw = read_exact_slice(bytes, &mut pos, 8)?;
    let timestamp = i64::from_le_bytes(ts_raw.try_into().unwrap());

    let value = match flags & KIND_MASK {
        KIND_F64 => {
            let raw = read_exact_slice(bytes, &mut pos, 8)?;
            let v = f64::from_le_bytes(raw.try_into().unwrap());
            let num = Number::from_f64(v).ok_or_else(|| {
                Error::Storage("Non-finite f64 in binary DataPoint record".into())
            })?;
            Value::Number(num)
        }
        KIND_I64 => {
            let raw = read_exact_slice(bytes, &mut pos, 8)?;
            Value::Number(Number::from(i64::from_le_bytes(raw.try_into().unwrap())))
        }
        KIND_U64 => {
            let raw = read_exact_slice(bytes, &mut pos, 8)?;
            Value::Number(Number::from(u64::from_le_bytes(raw.try_into().unwrap())))
        }
        KIND_BOOL => {
            let raw = read_exact_slice(bytes, &mut pos, 1)?;
            Value::Bool(raw[0] != 0)
        }
        KIND_NULL => Value::Null,
        KIND_STRING => {
            let len = read_u32_le(bytes, &mut pos)?;
            let slice = read_exact_slice(bytes, &mut pos, len)?;
            let s = std::str::from_utf8(slice)
                .map_err(|e| Error::Storage(format!("Invalid UTF-8 in binary DataPoint: {e}")))?;
            Value::String(s.to_string())
        }
        KIND_JSON => {
            let len = read_u32_le(bytes, &mut pos)?;
            let slice = read_exact_slice(bytes, &mut pos, len)?;
            serde_json::from_slice(slice)?
        }
        kind => {
            return Err(Error::Storage(format!(
                "Unknown binary DataPoint value kind: {kind}"
            )));
        }
    };

    let quality = if (flags & FLAG_HAS_QUALITY) != 0 {
        let raw = read_exact_slice(bytes, &mut pos, 4)?;
        Some(f32::from_le_bytes(raw.try_into().unwrap()))
    } else {
        None
    };

    let metadata = if (flags & FLAG_HAS_METADATA) != 0 {
        let len = read_u32_le(bytes, &mut pos)?;
        let slice = read_exact_slice(bytes, &mut pos, len)?;
        Some(serde_json::from_slice(slice)?)
    } else {
        None
    };

    Ok(DataPoint {
        timestamp,
        value,
        quality,
        metadata,
    })
}
