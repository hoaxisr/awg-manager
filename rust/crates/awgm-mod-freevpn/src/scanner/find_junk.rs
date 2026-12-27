//! `find-junk`: запрос, попытки и состояние серии.

use super::*;

/// Запрос запуска `find-junk` (B31, B32; профили строго `none`/`custom` по B26).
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

/// Итог одной попытки `find-junk` (B33).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JunkAttempt {
    pub attempt: u32,
    pub awg: AwgParams,
    pub profile: String,
    pub working: u32,
    pub scanned: u32,
    pub total: u32,
    pub pct: u32,
    #[serde(default)]
    pub avg_ping_ms: u32,
    pub duration_ms: u32,
    #[serde(default)]
    pub incomplete: bool,
    #[serde(default)]
    pub good_enough: bool,
}

/// Снимок состояния `find-junk` (B31–B36).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindJunkStatus {
    pub run_id: u64,
    pub running: bool,
    pub stage: ScanStage,
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i1_profile: String,
    pub scan_interface: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub threshold_pct: u32,
    pub attempts: Vec<JunkAttempt>,
    pub best: Option<JunkAttempt>,
    pub applied: bool,
    pub applied_attempt: u32,
    pub aborted: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Нормализует и проверяет `FindJunkRequest` в рамках B26 (`none`/`custom` only).
pub fn normalize_find_junk_request(
    mut req: FindJunkRequest,
) -> Result<FindJunkRequest, FreeVpnError> {
    let prof = req.i1_profile.trim().to_ascii_lowercase();
    req.i1_profile = match prof.as_str() {
        "" | "none" => "none".to_owned(),
        "custom" => "custom".to_owned(),
        other => {
            return Err(FreeVpnError::InvalidInput(format!(
                "профиль сигнатуры {other:?} не поддерживается: используйте «без сигнатуры» (none) или свою (custom)"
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

/// Вычисляет дедлайн одной попытки `find-junk` в миллисекундах (B31).
pub fn find_junk_deadline_ms(sample_count: usize, outer_warp: bool) -> u32 {
    if sample_count == 0 {
        return 20_000;
    }
    if outer_warp {
        return (sample_count as u32) * 4500 + 5000;
    }
    let waves = sample_count.div_ceil(24) as u32;
    (waves * 6000 + 10_000).max(25_000)
}

/// Формирует детерминированную выборку эндпоинтов по `per_subnet` на каждую подсеть WARP (B31).
pub fn build_sample_endpoints(per_subnet: usize, outer_warp: bool, seed: u64) -> Vec<String> {
    let effective_per = if outer_warp && per_subnet > 1 {
        1
    } else {
        per_subnet.clamp(1, FIND_JUNK_MAX_PER_SUBNET)
    };
    let primary_ports: [u16; 4] = [2408, 500, 1701, 4500];
    let mut out = Vec::with_capacity(DEFAULT_PREFIXES.len() * effective_per);
    let mut seen = BTreeSet::new();
    let mut state = seed ^ 0x9e37_79b9_7f4a_7c15;

    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    for cidr in DEFAULT_PREFIXES {
        let Some(base) = cidr.strip_suffix(".0/24") else {
            continue;
        };
        for i in 0..effective_per {
            let host = (next_u64() % 254) as u8 + 1;
            let port = if i == 0 {
                primary_ports[(next_u64() as usize) % primary_ports.len()]
            } else {
                DEFAULT_PORTS[(next_u64() as usize) % DEFAULT_PORTS.len()]
            };
            let ep = format!("{base}.{host}:{port}");
            if seen.insert(ep.clone()) {
                out.push(ep);
            }
        }
    }
    out
}

/// Пригодна ли попытка `find-junk` к ранжированию и применению (B33, B36).
pub fn is_usable_junk_attempt(a: &JunkAttempt) -> bool {
    !a.incomplete && a.total > 0 && a.working > 0
}

/// Сравнивает кандидата `cand` с лучшим `cur` (B33).
pub fn better_junk_attempt(cand: &JunkAttempt, cur: Option<&JunkAttempt>) -> bool {
    let Some(cur) = cur else {
        return true;
    };
    if cand.working != cur.working {
        return cand.working > cur.working;
    }
    if cand.pct != cur.pct {
        return cand.pct > cur.pct;
    }
    cand.avg_ping_ms > 0 && (cur.avg_ping_ms == 0 || cand.avg_ping_ms < cur.avg_ping_ms)
}

/// Переносит флаги AWG 3.0/3.1 из текущих настроек поверх подобранной попытки (B35).
pub fn merge_preserved_awg3(mut cand: AwgParams, cur: &AwgParams) -> AwgParams {
    cand.timing_jitter = cur.timing_jitter;
    cand.content_padding = cur.content_padding.clone();
    cand.random_trailers = cur.random_trailers;
    cand.disable_cookies = cur.disable_cookies;
    cand
}

/// Конечный автомат `find-junk` с `run_id`, защитой от устаревших попыток и узким применением (B31–B36).
#[derive(Debug, Default, Clone)]
pub struct FindJunkCoordinator {
    next_run_id: u64,
    status: FindJunkStatus,
}

impl FindJunkCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &FindJunkStatus {
        &self.status
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    /// Переводит координатор `find-junk` в стадию подготовки.
    pub fn begin_preparing(&mut self, norm: &FindJunkRequest, now_unix: i64) -> u64 {
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.status = FindJunkStatus {
            run_id,
            running: true,
            stage: ScanStage::Preparing,
            started_at_unix: now_unix,
            i1_profile: norm.i1_profile.clone(),
            max_attempts: norm.max_attempts,
            threshold_pct: norm.threshold_pct,
            ..FindJunkStatus::default()
        };
        run_id
    }

    /// Переводит подготовленный прогон `find-junk` в активное выполнение.
    pub fn activate_prepared(&mut self, run_id: u64, scan_iface: String) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.scan_interface = scan_iface;
        self.status.stage = ScanStage::Scanning;
        true
    }

    /// Регистрирует итог попытки; отбрасывает чужой `run_id`, не ранжирует `incomplete`,
    /// возвращает `true`, если достигнут порог `threshold_pct` для досрочного завершения (B33).
    pub fn record_attempt(&mut self, run_id: u64, mut attempt: JunkAttempt) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        let complete = !attempt.incomplete && attempt.total > 0 && attempt.scanned >= attempt.total;
        attempt.incomplete = !complete;
        if attempt.working > attempt.total {
            attempt.working = attempt.total;
        }
        attempt.pct = attempt
            .working
            .saturating_mul(100)
            .checked_div(attempt.total)
            .unwrap_or(0);
        attempt.good_enough = complete && attempt.pct >= self.status.threshold_pct;

        if is_usable_junk_attempt(&attempt)
            && better_junk_attempt(&attempt, self.status.best.as_ref())
        {
            self.status.best = Some(attempt.clone());
        }
        self.status.attempt = attempt.attempt;
        let stop_early = attempt.good_enough;
        self.status.attempts.push(attempt);
        stop_early
    }

    /// Завершает серию `find-junk` (B33).
    pub fn finish(
        &mut self,
        run_id: u64,
        err_code: Option<&str>,
        err: Option<String>,
        aborted: bool,
        now_unix: i64,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.running = false;
        self.status.finished_at_unix = now_unix;
        if aborted {
            self.status.aborted = true;
            self.status.stage = ScanStage::Cancelled;
        } else if let Some(msg) = err {
            self.status.error_code = err_code
                .unwrap_or_else(|| FreeVpnError::Upstream(String::new()).code())
                .to_owned();
            self.status.error = bound_scan_error(&msg);
            self.status.stage = ScanStage::Failed;
        } else {
            self.status.stage = ScanStage::Done;
        }
        true
    }

    /// Останавливает `find-junk`, сохраняя лучшую завершённую попытку и `run_id` (B34).
    pub fn stop(&mut self, now_unix: i64) {
        if self.status.running {
            self.status.running = false;
            self.status.aborted = true;
            self.status.stage = ScanStage::Cancelled;
            self.status.finished_at_unix = now_unix;
        }
    }

    /// Останавливает только указанный `run_id`, не затрагивая новый прогон `find-junk`.
    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        if self.status.running && self.status.run_id == run_id {
            self.stop(now_unix);
            true
        } else {
            false
        }
    }

    /// Подготавливает и применяет выбранную (или лучшую) попытку к `data.config.awg` (B35, B36).
    pub fn apply(
        &self,
        req: &FindJunkApplyRequest,
        data: &mut ModuleData,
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

        let mut merged = merge_preserved_awg3(chosen.awg.clone(), &data.config.awg);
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

        let validated = validate_awg_params(merged)?;
        let saved = data.set_awg(validated);
        Ok((saved, chosen.attempt))
    }

    /// Обновляет номер текущей выполняемой попытки для активного `run_id`.
    pub fn set_current_attempt(&mut self, run_id: u64, attempt: u32) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.attempt = attempt;
        true
    }

    /// Фиксирует применение только если завершённый `run_id` совпадает с актуальным.
    pub fn mark_applied_for_run(&mut self, run_id: u64, attempt: u32) -> bool {
        if self.status.running || self.status.run_id != run_id || run_id == 0 {
            return false;
        }
        self.status.applied = true;
        self.status.applied_attempt = attempt;
        true
    }
}
