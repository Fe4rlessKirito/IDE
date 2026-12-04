use std::time::{Duration, Instant};

use ide_core::config::{AccountConfig, ProviderConfig, RotationStrategy};
use ide_core::ids::AccountId;

/// A resolved credential set. Keys are read from the environment (preferred) or
/// an inline value when the pool is built.
#[derive(Debug, Clone)]
pub struct Account {
    pub id: AccountId,
    pub label: String,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub priority: i32,
    pub weight: u32,
}

impl Account {
    fn from_config(cfg: &AccountConfig) -> Self {
        Self {
            id: cfg.id,
            label: cfg.label.clone(),
            api_key: cfg.resolve_api_key(),
            base_url: cfg.base_url.clone(),
            model: cfg.model.clone(),
            priority: cfg.priority,
            weight: cfg.weight.max(1),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AccountHealth {
    pub consecutive_failures: u32,
    pub total_requests: u64,
    pub total_failures: u64,
    pub cooldown_until: Option<Instant>,
    pub last_used: Option<Instant>,
}

impl Default for AccountHealth {
    fn default() -> Self {
        Self {
            consecutive_failures: 0,
            total_requests: 0,
            total_failures: 0,
            cooldown_until: None,
            last_used: None,
        }
    }
}

impl AccountHealth {
    pub fn is_available(&self, now: Instant) -> bool {
        match self.cooldown_until {
            Some(until) => now >= until,
            None => true,
        }
    }

    pub fn cooldown_remaining(&self, now: Instant) -> Option<Duration> {
        self.cooldown_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|d| !d.is_zero())
    }
}

/// A provider's set of accounts plus health state and the rotation strategy.
///
/// The pool never performs I/O. `acquire` picks an index; the caller attempts a
/// request and reports back with `report_success` / `report_failure`, which is
/// what lets a request fail over *mid-work* onto the next account.
pub struct AccountPool {
    accounts: Vec<Account>,
    health: Vec<AccountHealth>,
    strategy: RotationStrategy,
    cursor: usize,
    sticky: Option<usize>,
}

const BASE_COOLDOWN: Duration = Duration::from_secs(10);
const MAX_COOLDOWN: Duration = Duration::from_secs(300);

impl AccountPool {
    pub fn new(accounts: Vec<Account>, strategy: RotationStrategy) -> Self {
        let health = vec![AccountHealth::default(); accounts.len()];
        Self {
            accounts,
            health,
            strategy,
            cursor: 0,
            sticky: None,
        }
    }

    pub fn from_config(cfg: &ProviderConfig) -> Self {
        let accounts: Vec<Account> = cfg.accounts.iter().map(Account::from_config).collect();
        Self::new(accounts, cfg.rotation)
    }

    pub fn len(&self) -> usize {
        self.accounts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    pub fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    pub fn health(&self) -> &[AccountHealth] {
        &self.health
    }

    pub fn get(&self, idx: usize) -> Option<&Account> {
        self.accounts.get(idx)
    }

    pub fn strategy(&self) -> RotationStrategy {
        self.strategy
    }

    pub fn set_strategy(&mut self, strategy: RotationStrategy) {
        self.strategy = strategy;
    }

    /// Pick the next account index to use, or `None` if every account is cooling
    /// down. Callers may force an attempt anyway with `acquire_any`.
    pub fn acquire(&mut self) -> Option<usize> {
        let now = Instant::now();
        self.acquire_at(now)
    }

    fn available_indices(&self, now: Instant) -> Vec<usize> {
        let max_priority = self
            .accounts
            .iter()
            .enumerate()
            .filter(|(i, _)| self.health[*i].is_available(now))
            .map(|(_, a)| a.priority)
            .max();

        let Some(max_priority) = max_priority else {
            return Vec::new();
        };

        self.accounts
            .iter()
            .enumerate()
            .filter(|(i, a)| a.priority == max_priority && self.health[*i].is_available(now))
            .map(|(i, _)| i)
            .collect()
    }

    fn acquire_at(&mut self, now: Instant) -> Option<usize> {
        let available = self.available_indices(now);
        if available.is_empty() {
            return None;
        }

        let chosen = match self.strategy {
            RotationStrategy::Sticky => match self.sticky {
                Some(idx) if available.contains(&idx) => idx,
                _ => available[0],
            },
            RotationStrategy::RoundRobin => {
                let chosen = *available
                    .iter()
                    .find(|&&idx| idx >= self.cursor)
                    .unwrap_or(&available[0]);
                chosen
            }
            RotationStrategy::LeastRecentlyUsed => *available
                .iter()
                .min_by_key(|&&idx| {
                    self.health[idx]
                        .last_used
                        .map(|t| t.elapsed().as_nanos())
                        .unwrap_or(u128::MAX)
                })
                .unwrap(),
            RotationStrategy::Weighted => {
                let total: u32 = available.iter().map(|&i| self.accounts[i].weight).sum();
                if total == 0 {
                    available[0]
                } else {
                    let mut slot = (self.cursor as u32) % total;
                    let mut chosen = available[0];
                    for &idx in &available {
                        let w = self.accounts[idx].weight;
                        if slot < w {
                            chosen = idx;
                            break;
                        }
                        slot -= w;
                    }
                    chosen
                }
            }
        };

        if self.strategy == RotationStrategy::Sticky {
            self.sticky = Some(chosen);
        }
        self.cursor = chosen + 1;

        // Optimistically mark used so LRU/round-robin keep moving even if the
        // caller forgets to report.
        self.health[chosen].last_used = Some(now);
        Some(chosen)
    }

    /// Ignore cooldowns and return the highest-priority account.
    pub fn acquire_any(&self) -> Option<usize> {
        self.accounts
            .iter()
            .enumerate()
            .max_by_key(|(_, a)| a.priority)
            .map(|(i, _)| i)
    }

    pub fn report_success(&mut self, idx: usize) {
        if let Some(h) = self.health.get_mut(idx) {
            h.consecutive_failures = 0;
            h.cooldown_until = None;
            h.total_requests = h.total_requests.saturating_add(1);
            h.last_used = Some(Instant::now());
        }
        if self.strategy == RotationStrategy::Sticky {
            self.sticky = Some(idx);
        }
    }

    /// Report a failed attempt. `retryable` failures (429 / 5xx / timeouts) put
    /// the account into exponential cooldown so the next attempt rotates away.
    pub fn report_failure(&mut self, idx: usize, retryable: bool) {
        if let Some(h) = self.health.get_mut(idx) {
            h.total_requests = h.total_requests.saturating_add(1);
            h.total_failures = h.total_failures.saturating_add(1);
            h.consecutive_failures = h.consecutive_failures.saturating_add(1);
            if retryable {
                let backoff = BASE_COOLDOWN
                    .saturating_mul(1u32 << h.consecutive_failures.min(5))
                    .min(MAX_COOLDOWN);
                h.cooldown_until = Some(Instant::now() + backoff);
            }
            if self.sticky == Some(idx) {
                self.sticky = None;
            }
        }
    }

    /// Seconds until the soonest account leaves cooldown, if any.
    pub fn soonest_available_in(&self) -> Option<Duration> {
        let now = Instant::now();
        self.health
            .iter()
            .filter_map(|h| h.cooldown_remaining(now))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::ids::AccountId;

    fn account(label: &str, priority: i32, weight: u32) -> Account {
        Account {
            id: AccountId::new(),
            label: label.into(),
            api_key: Some("test-key".into()),
            base_url: None,
            model: None,
            priority,
            weight,
        }
    }

    #[test]
    fn round_robin_cycles_through_accounts() {
        let mut pool = AccountPool::new(
            vec![account("a", 0, 1), account("b", 0, 1)],
            RotationStrategy::RoundRobin,
        );
        let now = Instant::now();
        assert_eq!(pool.acquire_at(now), Some(0));
        assert_eq!(pool.acquire_at(now), Some(1));
        assert_eq!(pool.acquire_at(now), Some(0));
    }

    #[test]
    fn priority_prefers_healthy_high_priority() {
        let mut pool = AccountPool::new(
            vec![account("low", 0, 1), account("high", 10, 1)],
            RotationStrategy::Sticky,
        );
        assert_eq!(pool.acquire_at(Instant::now()), Some(1));
    }

    #[test]
    fn failure_falls_back_to_next_priority() {
        let mut pool = AccountPool::new(
            vec![account("high", 10, 1), account("low", 0, 1)],
            RotationStrategy::Sticky,
        );
        let now = Instant::now();
        assert_eq!(pool.acquire_at(now), Some(0));
        pool.report_failure(0, true);
        assert_eq!(pool.acquire_at(now), Some(1));
    }

    #[test]
    fn retryable_failure_cools_down_then_recovers() {
        let mut pool = AccountPool::new(vec![account("only", 0, 1)], RotationStrategy::Sticky);
        pool.report_failure(0, true);
        assert!(pool.acquire_at(Instant::now()).is_none());
        assert!(pool
            .acquire_at(Instant::now() + Duration::from_secs(3600))
            .is_some());
    }

    #[test]
    fn success_clears_cooldown_and_failures() {
        let mut pool = AccountPool::new(vec![account("a", 0, 1)], RotationStrategy::Sticky);
        pool.report_failure(0, true);
        pool.report_success(0);
        assert_eq!(pool.health()[0].consecutive_failures, 0);
        assert!(pool.health()[0].cooldown_until.is_none());
        assert!(pool.acquire().is_some());
    }
}
