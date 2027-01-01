//! Запрос `find-junk` и выбор попытки из завершённой серии.

use super::*;

/// Запрос запуска `find-junk` (B31, B32; виды — `none`, `custom` по B26 и `auto` по B89).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FindJunkRequest {
    #[serde(default)]
    pub i1_profile: String,
    #[serde(default)]
    pub host_preset: String,
    #[serde(default)]
    pub domains: String,
    #[serde(default)]
    pub max_attempts: u32,
    #[serde(default)]
    pub threshold_pct: u32,
    #[serde(default)]
    pub per_subnet: usize,
    #[serde(default)]
    pub ifname: String,
    #[serde(default)]
    pub auto_apply: bool,
}

/// Запрос применения результата `find-junk` с явной привязкой к `run_id` (B35, B36).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FindJunkApplyRequest {
    pub run_id: u64,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub timing_jitter: Option<bool>,
    #[serde(default)]
    pub content_padding: Option<String>,
    #[serde(default)]
    pub random_trailers: Option<bool>,
    #[serde(default)]
    pub disable_cookies: Option<bool>,
}

/// Нормализует и проверяет `FindJunkRequest` в рамках B26 и B89 (`none`, `custom`, `auto`).
pub fn normalize_find_junk_request(
    mut req: FindJunkRequest,
) -> Result<FindJunkRequest, FreeVpnError> {
    let prof = req.i1_profile.trim().to_ascii_lowercase();
    req.i1_profile = match prof.as_str() {
        "" | "none" => "none".to_owned(),
        "custom" => "custom".to_owned(),
        "auto" => "auto".to_owned(),
        other => {
            return Err(FreeVpnError::InvalidInput(format!(
                "профиль сигнатуры {other:?} не поддерживается: используйте «без сигнатуры» (none), свою (custom) или подбор вида (auto)"
            )));
        }
    };
    if !req.host_preset.trim().is_empty() || !req.domains.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "пресеты доменов недоступны: используйте «без сигнатуры» (none) или свою (custom)"
                .to_owned(),
        ));
    }
    req.host_preset.clear();
    req.domains.clear();
    req.ifname = validate_scan_iface_name(&req.ifname)?;
    req.max_attempts = if req.max_attempts == 0 {
        FIND_JUNK_DEFAULT_ATTEMPTS
    } else {
        req.max_attempts.min(FIND_JUNK_MAX_ATTEMPTS)
    };
    req.threshold_pct = if req.threshold_pct == 0 {
        FIND_JUNK_DEFAULT_THRESHOLD
    } else {
        req.threshold_pct.clamp(50, 100)
    };
    req.per_subnet = if req.per_subnet == 0 {
        FIND_JUNK_DEFAULT_PER_SUBNET
    } else {
        req.per_subnet.min(FIND_JUNK_MAX_PER_SUBNET)
    };
    Ok(req)
}

impl FindJunkCoordinator {
    /// Маскировка выбранной (или лучшей) попытки и её номер (B35, B36). Флаги AWG 3.0/3.1 — из `cur`,
    /// если запрос не задал свои; никуда не пишет.
    pub fn pick(
        &self,
        req: &FindJunkApplyRequest,
        cur: &AwgParams,
    ) -> Result<(AwgParams, u32), FreeVpnError> {
        let cp_norm = match &req.content_padding {
            Some(cp) => Some(normalize_content_padding(cp)?),
            None => None,
        };
        if self.status.running {
            return Err(FreeVpnError::ScannerBusy(
                "подбор маскировки ещё выполняется".to_owned(),
            ));
        }
        if self.status.run_id == 0 || req.run_id != self.status.run_id {
            return Err(FreeVpnError::RunIdMismatch(format!(
                "результаты подбора маскировки устарели: запрошен запуск #{}, актуален #{}",
                req.run_id, self.status.run_id
            )));
        }

        let chosen = if req.attempt == 0 {
            self.status.best.clone()
        } else {
            let found = self
                .status
                .attempts
                .iter()
                .find(|a| a.attempt == req.attempt)
                .cloned();
            if found.is_none() {
                return Err(FreeVpnError::InvalidInput(format!(
                    "попытка #{} не найдена",
                    req.attempt
                )));
            }
            found
        };

        let Some(chosen) = chosen.filter(is_usable_junk_attempt) else {
            return Err(FreeVpnError::NoWorkingAttempt(
                "рабочие завершённые параметры маскировки не найдены".to_owned(),
            ));
        };

        let mut merged = merge_preserved_awg3(chosen.awg.clone(), cur);
        if let Some(v) = req.timing_jitter {
            merged.timing_jitter = v;
        }
        if let Some(cp) = cp_norm {
            merged.content_padding = cp;
        }
        if let Some(v) = req.random_trailers {
            merged.random_trailers = v;
        }
        if let Some(v) = req.disable_cookies {
            merged.disable_cookies = v;
        }

        Ok((validate_awg_params(merged)?, chosen.attempt))
    }

    /// [`Self::pick`] с записью в `data.config.awg`.
    pub fn apply(
        &self,
        req: &FindJunkApplyRequest,
        data: &mut ModuleData,
    ) -> Result<(AwgParams, u32), FreeVpnError> {
        let (awg, attempt) = self.pick(req, &data.config.awg)?;
        Ok((data.set_awg(awg), attempt))
    }
}
