//! Account order inside the provider-pool steps of a priority combo.
//!
//! A legacy combo step (`provider/model`) dispatches through the provider's
//! account selection (`getProviderCredentials`): the global
//! `fallbackStrategy`, with per-provider `providerStrategies` overrides,
//! picks the first account and the rest stay its fallback order. A native
//! provider-pool target expands into the provider's accounts in account
//! priority order at route reload; at dispatch each run of one pool step's
//! accounts is reordered here by the same strategy as a direct provider
//! pool (`account_rotation`). Fill-first and cost-optimized keep the
//! priority order.
use super::*;

impl ControlPlane {
    /// Reorder, in place, every run of one pool step's accounts in `order`
    /// (positions into `eligible`).
    pub(crate) async fn order_pool_steps(
        &self,
        tenant: &str,
        eligible: &[&crate::ModelTarget],
        order: &mut [usize],
    ) {
        let mut start = 0;
        while start < order.len() {
            let group = eligible[order[start]].pool_group;
            let mut end = start + 1;
            if group.is_some() {
                while end < order.len() && eligible[order[end]].pool_group == group {
                    end += 1;
                }
                if end - start > 1 {
                    self.order_pool_run(tenant, eligible, &mut order[start..end])
                        .await;
                }
            }
            start = end;
        }
    }

    async fn order_pool_run(
        &self,
        tenant: &str,
        eligible: &[&crate::ModelTarget],
        run: &mut [usize],
    ) {
        let Some(provider) = eligible[run[0]].provider_name.clone() else {
            return;
        };
        let ids: Vec<String> = run
            .iter()
            .filter_map(|index| eligible[*index].provider_id.as_deref().map(str::to_owned))
            .collect();
        if ids.len() != run.len() {
            return;
        }
        let (strategy, sticky_limit) = self
            .0
            .global_settings
            .read()
            .await
            .provider_strategy(&provider);
        // Least-used reads each account's backoff level (legacy #12279).
        let mut backoff = Vec::new();
        if strategy == crate::account_rotation::AccountStrategy::LeastUsed {
            for index in run.iter() {
                backoff.push(match eligible[*index].availability.as_ref() {
                    Some(availability) => availability
                        .status()
                        .await
                        .map_or(0, |status| status.connection_backoff_level),
                    None => 0,
                });
            }
        }
        let now_ms = unix_time_ms()
            .ok()
            .and_then(|now| u64::try_from(now).ok())
            .unwrap_or_default();
        let ordered = self.0.account_rotation.order(
            (tenant, &*provider),
            &ids,
            strategy,
            sticky_limit,
            &backoff,
            now_ms,
        );
        run.sort_by_key(|index| {
            let id = eligible[*index].provider_id.as_deref().unwrap_or_default();
            ordered
                .iter()
                .position(|candidate| candidate == id)
                .unwrap_or(usize::MAX)
        });
    }
}
