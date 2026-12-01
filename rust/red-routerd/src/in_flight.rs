//! Upstream requests in flight (legacy `pendingRequests` and the usage stats
//! `activeRequests` rows): a count per caller tenant, provider account and
//! model while an attempt holds its provider slot, through the end of its
//! response body.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    tenant_id: String,
    provider_id: String,
    provider_name: String,
    model: String,
}

/// The counts of one process.
#[derive(Debug, Default)]
pub(crate) struct InFlight(Mutex<BTreeMap<Key, usize>>);

/// One attempt's place in the counts, released when dropped.
#[derive(Debug)]
pub(crate) struct InFlightGuard {
    registry: Arc<InFlight>,
    key: Key,
}

/// One row of the in-flight view.
#[derive(Debug, PartialEq, serde::Serialize)]
pub(crate) struct InFlightRow {
    pub tenant_id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub count: usize,
}

impl InFlight {
    fn counts(&self) -> std::sync::MutexGuard<'_, BTreeMap<Key, usize>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Counts one attempt until the guard drops.
    pub(crate) fn enter(
        self: &Arc<Self>,
        tenant_id: &str,
        provider_id: &str,
        provider_name: Option<&str>,
        model: &str,
    ) -> InFlightGuard {
        let key = Key {
            tenant_id: tenant_id.to_owned(),
            provider_id: provider_id.to_owned(),
            provider_name: provider_name.unwrap_or(provider_id).to_owned(),
            model: model.to_owned(),
        };
        *self.counts().entry(key.clone()).or_insert(0) += 1;
        InFlightGuard {
            registry: self.clone(),
            key,
        }
    }

    /// The current counts, of one tenant when given, by tenant, provider and
    /// model.
    pub(crate) fn rows(&self, tenant_id: Option<&str>) -> Vec<InFlightRow> {
        self.counts()
            .iter()
            .filter(|(key, count)| {
                **count > 0 && tenant_id.is_none_or(|tenant| tenant == key.tenant_id)
            })
            .map(|(key, count)| InFlightRow {
                tenant_id: key.tenant_id.clone(),
                provider_id: key.provider_id.clone(),
                provider_name: key.provider_name.clone(),
                model: key.model.clone(),
                count: *count,
            })
            .collect()
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut counts = self.registry.counts();
        if let Some(count) = counts.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_are_counted_until_their_guards_drop() {
        let registry = Arc::new(InFlight::default());
        let first = registry.enter("red", "good", Some("Good"), "model-a");
        let second = registry.enter("red", "good", Some("Good"), "model-a");
        let other = registry.enter("acme", "bad", None, "model-b");
        let rows = registry.rows(None);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].tenant_id, "acme");
        assert_eq!(rows[0].provider_name, "bad");
        assert_eq!(rows[1].count, 2);
        assert_eq!(rows[1].provider_name, "Good");
        assert_eq!(registry.rows(Some("acme")).len(), 1);
        drop(first);
        assert_eq!(registry.rows(Some("red"))[0].count, 1);
        drop(second);
        drop(other);
        assert!(registry.rows(None).is_empty());
    }
}
