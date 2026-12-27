//! Состояние прогона сканера.

use super::*;

/// Конечный автомат ручного скана с защитой от устаревших ответов и занятости (B20–B25).
#[derive(Debug, Default)]
pub struct ScanCoordinator {
    next_run_id: u64,
    active_scan_key: Option<String>,
    masks: MaskSearch,
    status: ScanStatus,
}

impl ScanCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &ScanStatus {
        &self.status
    }

    pub(crate) fn active_scan_key(&self) -> Option<&str> {
        self.active_scan_key.as_deref()
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    /// Переводит координатор в стадию подготовки до получения маршрутов и аккаунта сканера.
    pub fn begin_preparing(&mut self, now_unix: i64) -> u64 {
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.active_scan_key = None;
        self.masks = MaskSearch::default();
        self.status = ScanStatus {
            run_id,
            running: true,
            stage: ScanStage::Preparing,
            owner: "manual".to_owned(),
            started_at_unix: now_unix,
            ..ScanStatus::default()
        };
        run_id
    }

    /// Переводит подготовленный прогон в активное сканирование с фиксацией ключа.
    pub fn activate_prepared(&mut self, run_id: u64, scan_public_key: String) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.active_scan_key = Some(scan_public_key);
        self.status.stage = ScanStage::Scanning;
        true
    }

    /// Обновляет стадию активного прогона (например, переход к адаптивному подбору маски).
    pub(crate) fn set_stage(&mut self, run_id: u64, stage: ScanStage) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.stage = stage;
        true
    }

    /// Начинает прогон с маскировкой `awg` (`None` — обычный WireGuard).
    pub(crate) fn begin_mask(&mut self, run_id: u64, awg: Option<AwgParams>) {
        if self.status.running && self.status.run_id == run_id {
            self.masks.begin(awg);
        }
    }

    pub(crate) fn masks(&self) -> &MaskSearch {
        &self.masks
    }

    /// Прогон подбора кончился ошибкой: если серверы уже найдены, итог скана — они, а не ошибка.
    pub(crate) fn keep_hits_on_trial_error(&mut self, run_id: u64) -> bool {
        if !self.status.running || self.status.run_id != run_id || self.status.hits.is_empty() {
            return false;
        }
        self.status.error_code.clear();
        self.status.error.clear();
        true
    }

    /// Итог скана из нескольких прогонов: проверенные в последнем и общее время.
    pub(crate) fn set_totals(&mut self, run_id: u64, done: u32, elapsed_ms: u32) {
        if self.status.running && self.status.run_id == run_id {
            self.status.done = done;
            self.status.elapsed_ms = elapsed_ms;
        }
    }

    /// Принимает событие сканера, отбрасывая поздние/устаревшие ответы чужого `run_id` (B24).
    /// Находки и маскировка в статусе — всегда от одного, лучшего на этот момент прогона.
    pub fn on_event(&mut self, run_id: u64, ev: &EngineEvent, params: &ScanParams) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.masks.on_event(ev, params);
        let winner = self.masks.winner();
        self.status.hits = winner.hits.clone();
        self.status.awg = winner.awg.clone().filter(|_| !winner.hits.is_empty());
        match ev.kind.as_str() {
            "start" => {
                self.status.total = ev.total;
            }
            "progress" => {
                self.status.done = ev.done;
                self.status.total = ev.total;
            }
            "done" => {
                self.status.done = ev.scanned;
                self.status.aborted = ev.aborted;
                self.status.elapsed_ms = ev.elapsed_ms;
            }
            "error" => {
                self.status.error_code = FreeVpnError::Upstream(String::new()).code().to_owned();
                self.status.error = bound_scan_error(&ev.message);
            }
            _ => {}
        }
        true
    }

    /// Завершает активный прогон и гарантированно освобождает слот сканера (B23).
    pub fn finish(
        &mut self,
        run_id: u64,
        err_code: Option<&str>,
        err: Option<String>,
        aborted: bool,
        now_unix: i64,
    ) -> bool {
        if self.status.run_id != run_id || !self.status.running {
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
        } else if !self.status.error.is_empty() {
            self.status.stage = ScanStage::Failed;
        } else if self.status.hits.is_empty()
            && let Some(fallback) = self.masks.winner().fallback.clone()
        {
            let err = FreeVpnError::NoWorkingAttempt(
                "отвечают только серверы пропускаемых площадок".to_owned(),
            );
            self.status.error_code = err.code().to_owned();
            self.status.error = err.to_string();
            self.status.fallback_hit = Some(fallback);
            self.status.awg = self.masks.winner().awg.clone();
            self.status.stage = ScanStage::Failed;
        } else {
            self.status.stage = ScanStage::Done;
        }
        self.active_scan_key = None;
        true
    }

    /// Отменяет активный прогон, сохраняя уже собранные результаты; повторный вызов идемпотентен (B25).
    pub fn stop(&mut self, now_unix: i64) {
        if self.status.running {
            self.status.running = false;
            self.status.aborted = true;
            self.status.stage = ScanStage::Cancelled;
            self.status.finished_at_unix = now_unix;
            self.active_scan_key = None;
        }
    }

    /// Отменяет только указанный `run_id`, не затрагивая успевший стартовать новый прогон.
    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        if self.status.running && self.status.run_id == run_id {
            self.stop(now_unix);
            true
        } else {
            false
        }
    }
}

/// Вычисляет бюджет времени адаптивного поиска в миллисекундах (0 при выкл/wg/nested, B28).
pub fn adaptive_budget_ms(filters: &Filters, nested: bool) -> u32 {
    let f = normalize_filters(filters.clone());
    if !f.adaptive || nested {
        return 0;
    }
    adaptive_search_seconds(&f).saturating_mul(1000)
}
