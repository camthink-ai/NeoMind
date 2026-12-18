//! Resource registry for resource indexing.
//!
//! Provides indexing for natural-language / alias → technical ID resolution
//! (e.g., "客厅灯" → device_id).

mod resource_index;

pub use resource_index::{Resource, ResourceDataHelper, ResourceIndex};
