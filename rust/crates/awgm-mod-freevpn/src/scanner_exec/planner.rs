//! Адаптивный перебор: какой набор маскировки пробовать следующим.

use super::*;

/// Подготовленный шаг адаптивного перебора маскировки (B28–B30).
pub(crate) struct AdaptiveTrialSpec {
    pub index: usize,
    pub total: usize,
    pub candidate: AwgParams,
    pub params: ScanParams,
    pub hard_deadline: Instant,
}

/// Единый пошаговый планировщик адаптивного перебора для ручного скана и «Получить WARP».
pub(crate) struct AdaptivePlanner {
    base_awg: AwgParams,
    profiles: std::vec::IntoIter<&'static str>,
    total: usize,
    index: usize,
    budget_deadline: Instant,
}

impl AdaptivePlanner {
    pub fn new(base_awg: &AwgParams, budget_ms: u32) -> Self {
        let profiles = if budget_ms > 0 {
            adaptive_profiles_for(base_awg)
        } else {
            Vec::new()
        };
        let total = profiles.len();
        Self {
            base_awg: base_awg.clone(),
            profiles: profiles.into_iter(),
            total,
            index: 0,
            budget_deadline: Instant::now() + Duration::from_millis(u64::from(budget_ms)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn budget_expired(&self) -> bool {
        Instant::now() >= self.budget_deadline
    }

    pub fn next_trial(
        &mut self,
        base_params: &ScanParams,
    ) -> Result<Option<AdaptiveTrialSpec>, FreeVpnError> {
        let Some(profile) = self.profiles.next() else {
            return Ok(None);
        };
        let rem_ms = self
            .budget_deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        if rem_ms < 100 {
            return Ok(None);
        }
        let candidate = adaptive_candidate(profile, &self.base_awg)?;
        let sig = signature_hex_runtime(&candidate, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
        let left_slots = (self.total - self.index) as u32;
        let share = rem_ms / left_slots;
        let trial_deadline = share.max(rem_ms.min(ADAPTIVE_MIN_TRIAL_MS));
        let mut trial_cands = ADAPTIVE_MIN_CANDIDATES
            .max(trial_deadline.saturating_mul(ADAPTIVE_CANDIDATES_PER_SEC) / 1000);
        if base_params.max_candidates > 0 {
            trial_cands = trial_cands.min(base_params.max_candidates);
        }
        let mut params = base_params.clone();
        params.awg = EngineAwg {
            jc: candidate.jc,
            jmin: candidate.jmin,
            jmax: candidate.jmax,
            i: sig,
        };
        params.deadline_ms = trial_deadline;
        params.max_candidates = trial_cands;
        let hard_deadline = (Instant::now()
            + Duration::from_millis(u64::from(trial_deadline))
            + HARD_DEADLINE_GRACE)
            .min(self.budget_deadline + HARD_DEADLINE_GRACE);
        let index = self.index;
        self.index += 1;
        Ok(Some(AdaptiveTrialSpec {
            index,
            total: self.total,
            candidate,
            params,
            hard_deadline,
        }))
    }
}
