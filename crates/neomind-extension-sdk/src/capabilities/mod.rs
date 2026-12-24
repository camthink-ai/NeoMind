//! Platform Capabilities Module (Native)
//!
//! Provides typed async capability helpers backed by the isolated runner host.

pub mod agent;
pub mod chat;
pub mod device;
pub mod event;
pub mod extension;
pub mod llm;
pub mod message;
pub mod rule;
pub mod storage;

// Re-export error type
pub use device::CapabilityError;

// Re-export storage types
pub use storage::{DeviceMetrics, MetricValue};

// Re-export core types from host module (now self-contained)
pub use crate::host::{
    capabilities as native_capabilities, AvailableCapabilities,
    CapabilityError as NativeCapabilityError, CapabilityManifest, EventFilter, EventSubscription,
    ExtensionCapability, ExtensionCapabilityProvider, ExtensionContext, ExtensionContextConfig,
};

// Re-export CapabilityContext for extensions
pub use crate::host::CapabilityContext;
