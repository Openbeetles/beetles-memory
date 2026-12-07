//! Optional host-supplied non-resource environment observations.
//!
//! Covers operational context outside `RuntimeResourceSnapshot` (network link
//! state, host user input idle seconds, active host tasks, queue depths, and
//! audio device state). Missing fields remain `None` and are omitted from prompts.
#![cfg_attr(feature = "target-esp", allow(dead_code))]

use std::sync::Arc;

use bm_core::memory::HostEnvironmentSnapshot;

use crate::Result;

/// Host-supplied environment observer. Implementations must be cheap, synchronous,
/// and return `None` for any metric that cannot be reliably observed.
pub trait HostEnvironmentProvider: Send + Sync {
    fn current_environment(&self, unix_secs: u64) -> Result<Option<HostEnvironmentSnapshot>>;
}

/// Default provider when the host supplies no environment observer.
pub struct UnavailableHostEnvironmentProvider;

impl HostEnvironmentProvider for UnavailableHostEnvironmentProvider {
    fn current_environment(&self, _unix_secs: u64) -> Result<Option<HostEnvironmentSnapshot>> {
        Ok(None)
    }
}

pub(crate) fn default_provider() -> Arc<dyn HostEnvironmentProvider> {
    Arc::new(UnavailableHostEnvironmentProvider)
}

pub(crate) fn resolve(
    provider: &dyn HostEnvironmentProvider,
    unix_secs: u64,
) -> Result<Option<HostEnvironmentSnapshot>> {
    provider.current_environment(unix_secs)
}
