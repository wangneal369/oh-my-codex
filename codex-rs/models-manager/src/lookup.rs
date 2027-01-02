//! Measures completed full-catalog reads and initialization. Storage returns a
//! candidate; the manager decides which snapshot actually satisfies the caller.

use std::future::Future;

use chrono::DateTime;
use chrono::Utc;

use crate::catalog::CatalogSelection;
use crate::catalog::CatalogState;

tokio::task_local! {
    static CURRENT_PURPOSE: CatalogLookupPurpose;
    static CURRENT_ENDPOINT: String;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatalogLookupPurpose {
    #[default]
    Foreground,
    ThreadStart,
    ColdResume,
    Warmup,
    Maintenance,
}

impl CatalogLookupPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::ThreadStart => "thread_start",
            Self::ColdResume => "cold_resume",
            Self::Warmup => "warmup",
            Self::Maintenance => "maintenance",
        }
    }

    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        CURRENT_PURPOSE.scope(self, future).await
    }

    pub async fn scope_with_endpoint<F: Future>(self, endpoint: String, future: F) -> F::Output {
        CURRENT_PURPOSE
            .scope(self, CURRENT_ENDPOINT.scope(endpoint, future))
            .await
    }

    pub fn dispatch_target(matches_endpoint: impl FnOnce(&str) -> bool) -> &'static str {
        CURRENT_ENDPOINT
            .try_with(|expected| {
                if matches_endpoint(expected) {
                    "configured"
                } else {
                    "other"
                }
            })
            .unwrap_or("unclassified")
    }

    pub fn current() -> Self {
        CURRENT_PURPOSE.try_with(|purpose| *purpose).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum CatalogLookupResult {
    Hit,
    Miss,
    Bypass,
    Error,
    Fallback,
}

#[cfg(test)]
impl CatalogLookupResult {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::Bypass => "bypass",
            Self::Error => "error",
            Self::Fallback => "fallback",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum CatalogLookupSource {
    CoreMemory,
    StartupMemory,
    SharedCache,
    Disk,
    OtherCache,
    Endpoint,
    Fallback,
    None,
}

#[cfg(test)]
impl CatalogLookupSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::CoreMemory => "core_memory",
            Self::StartupMemory => "startup_memory",
            Self::SharedCache => "shared_cache",
            Self::Disk => "disk",
            Self::OtherCache => "other_cache",
            Self::Endpoint => "endpoint",
            Self::Fallback => "fallback",
            Self::None => "none",
        }
    }
}

/// Where the cache adapter retrieved this candidate. Only used during the read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheLayer {
    StartupMemory,
    Shared,
    Disk,
    Other,
}

impl CacheLayer {
    fn source(self) -> CatalogLookupSource {
        match self {
            Self::StartupMemory => CatalogLookupSource::StartupMemory,
            Self::Shared => CatalogLookupSource::SharedCache,
            Self::Disk => CatalogLookupSource::Disk,
            Self::Other => CatalogLookupSource::OtherCache,
        }
    }
}

/// Track publication until the caller selects its snapshot. Another request
/// can replace a publication between releasing the write lock and selection.
#[derive(Debug)]
pub(crate) enum Resolution {
    Snapshot,
    Cached(CacheLayer, u64),
    Fetched(Option<u64>),
    Disabled,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct LookupOutcome(CatalogLookupResult, CatalogLookupSource);

impl Resolution {
    pub(crate) fn selected(
        self,
        state: &CatalogState,
        selection: CatalogSelection,
    ) -> LookupOutcome {
        let usable = selection == CatalogSelection::CurrentSnapshot
            && state.initialized
            && state.entry.fetched_at != DateTime::<Utc>::MIN_UTC;
        let source = if usable {
            CatalogLookupSource::CoreMemory
        } else {
            CatalogLookupSource::Fallback
        };
        match self {
            Self::Disabled => LookupOutcome(CatalogLookupResult::Bypass, source),
            Self::Snapshot if selection == CatalogSelection::DiscoveryDisabled => {
                LookupOutcome(CatalogLookupResult::Bypass, source)
            }
            Self::Failed => LookupOutcome(CatalogLookupResult::Error, source),
            Self::Fetched(generation) => {
                if usable && generation == Some(state.generation) {
                    LookupOutcome(CatalogLookupResult::Miss, CatalogLookupSource::Endpoint)
                } else {
                    LookupOutcome(CatalogLookupResult::Miss, source)
                }
            }
            Self::Cached(layer, generation) if usable && generation == state.generation => {
                LookupOutcome(CatalogLookupResult::Hit, layer.source())
            }
            Self::Snapshot | Self::Cached(..) => {
                if usable {
                    LookupOutcome(CatalogLookupResult::Hit, source)
                } else {
                    LookupOutcome(CatalogLookupResult::Fallback, source)
                }
            }
        }
    }
}

impl LookupOutcome {
    pub(crate) const BUSY: Self = Self(CatalogLookupResult::Error, CatalogLookupSource::None);

    pub(crate) fn record(self) {
        #[cfg(test)]
        {
            let purpose = CatalogLookupPurpose::current();
            let _ = OBSERVED.try_with(|rows| {
                rows.borrow_mut()
                    .push((self.0.as_str(), self.1.as_str(), purpose.as_str()))
            });
        }
    }
}

#[cfg(test)]
type Observation = (&'static str, &'static str, &'static str);

#[cfg(test)]
tokio::task_local! {
    static OBSERVED: std::cell::RefCell<Vec<Observation>>;
}

#[cfg(test)]
pub(crate) async fn observe<F: Future>(future: F) -> Vec<Observation> {
    OBSERVED
        .scope(Default::default(), async {
            future.await;
            OBSERVED.with(std::cell::RefCell::take)
        })
        .await
}
