//! Состояние операции «Получить WARP»: кто занял слот и на какой она стадии.

use super::*;

/// Конечный автомат операции «Получить WARP» с защитой от устаревших `run_id`.
#[derive(Debug, Default)]
pub struct GetWarpCoordinator {
    next_run_id: u64,
    status: GetWarpStatus,
    /// Последняя операция пользователя, если после неё была автоподмена.
    manual: GetWarpStatus,
}

impl GetWarpCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &GetWarpStatus {
        &self.status
    }

    /// Операция пользователя: автоподмена её итога не затирает.
    pub fn manual(&self) -> &GetWarpStatus {
        if self.status.auto { &self.manual } else { &self.status }
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    pub fn start(
        &mut self,
        scanner_available: bool,
        other_engine_busy: bool,
        target_id: &str,
        now_unix: i64,
    ) -> Result<u64, FreeVpnError> {
        if !scanner_available {
            return Err(FreeVpnError::ScannerUnavailable(
                ERR_SCANNER_UNAVAILABLE.to_owned(),
            ));
        }
        if self.status.running || other_engine_busy {
            return Err(FreeVpnError::ScannerBusy(
                "сканирование, подбор маскировки или получение WARP уже выполняется".to_owned(),
            ));
        }
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        let status = GetWarpStatus {
            run_id,
            target_id: target_id.to_owned(),
            running: true,
            stage: GetWarpStage::Account,
            step: GetWarpStage::Account.step_number(),
            total_steps: GET_WARP_TOTAL_STEPS,
            started_at_unix: now_unix,
            ..GetWarpStatus::default()
        };
        let prev = std::mem::replace(&mut self.status, status);
        if !prev.auto {
            self.manual = prev;
        }
        Ok(run_id)
    }

    /// Помечает только что начатую операцию: её начала автоподмена.
    pub(crate) fn mark_auto(&mut self, run_id: u64, auto: bool) {
        if self.status.run_id == run_id {
            self.status.auto = auto;
        }
    }

    pub fn set_stage(&mut self, run_id: u64, stage: GetWarpStage) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.stage = stage;
        let step = stage.step_number();
        if step > 0 {
            self.status.step = step;
        }
        if matches!(stage, GetWarpStage::Search | GetWarpStage::Masking) {
            self.status.done = 0;
            self.status.total = 0;
        }
        true
    }

    pub fn set_account_created(&mut self, run_id: u64) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.account_created = true;
        true
    }

    pub fn set_scan_progress(
        &mut self,
        run_id: u64,
        done: u32,
        total: u32,
        hits_found: u32,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.done = done;
        self.status.total = total;
        self.status.hits_found = hits_found;
        true
    }

    pub fn set_mask_progress(&mut self, run_id: u64, attempt: u32, total: u32) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.mask_attempt = attempt;
        self.status.mask_total = total;
        self.status.done = 0;
        self.status.total = 0;
        self.status.hits_found = 0;
        true
    }

    pub fn set_selection(&mut self, run_id: u64, hits: Vec<Hit>, awg: AwgParams) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.selected_hit = hits.first().cloned();
        // Последний прогон мог победить не он: счёт — от того же, что и находки.
        self.status.hits_found = hits.len() as u32;
        self.status.hits = hits;
        self.status.hits.truncate(GET_WARP_KEEP_HITS);
        self.status.selected_awg = Some(awg);
        true
    }

    /// Запись туннеля принята, сервер `hit` проверяется.
    pub fn set_written(&mut self, run_id: u64, hit: &Hit, result: ApplyResult) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.selected_hit = Some(hit.clone());
        self.status.result = Some(result);
        true
    }

    /// Туннелю возвращён прежний сервер: записанного операцией у него больше нет.
    pub fn clear_written(&mut self, run_id: u64) {
        if self.status.run_id == run_id {
            self.status.result = None;
        }
    }

    pub fn finish_done(&mut self, run_id: u64, result: ApplyResult, now_unix: i64) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.mark_done(result, now_unix);
        true
    }

    fn mark_done(&mut self, result: ApplyResult, now_unix: i64) {
        self.status.running = false;
        self.status.stage = GetWarpStage::Done;
        self.status.step = GET_WARP_TOTAL_STEPS;
        self.status.finished_at_unix = now_unix;
        self.status.result = Some(result);
        self.status.aborted = false;
        self.status.error_code.clear();
        self.status.error.clear();
    }

    pub fn finish_cancelled(&mut self, run_id: u64, now_unix: i64) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.running = false;
        self.status.stage = GetWarpStage::Cancelled;
        self.status.aborted = true;
        self.status.finished_at_unix = now_unix;
        true
    }

    pub fn finish_failed(
        &mut self,
        run_id: u64,
        failed_stage: GetWarpStage,
        err: &FreeVpnError,
        message: &str,
        fallback_hit: Option<Hit>,
        now_unix: i64,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.set_error(failed_stage, err, message, now_unix);
        self.status.fallback_hit = fallback_hit;
        true
    }

    fn set_error(
        &mut self,
        failed_stage: GetWarpStage,
        err: &FreeVpnError,
        message: &str,
        now_unix: i64,
    ) {
        self.status.running = false;
        self.status.stage = match err {
            FreeVpnError::OutcomeUnknown(_) => GetWarpStage::Unknown,
            _ => GetWarpStage::Failed,
        };
        self.status.failed_stage = Some(failed_stage);
        self.status.finished_at_unix = now_unix;
        self.status.error_code = err.code().to_owned();
        self.status.error = bound_scan_error(message);
    }

    /// После отмены выяснилось, что исход отправленной записи неизвестен: `cancelled` обещал бы
    /// нетронутый туннель.
    pub fn set_late_unknown(
        &mut self,
        run_id: u64,
        failed_stage: GetWarpStage,
        err: &FreeVpnError,
        message: &str,
        now_unix: i64,
    ) -> bool {
        if self.status.run_id != run_id {
            return false;
        }
        self.set_error(failed_stage, err, message, now_unix);
        self.status.aborted = false;
        true
    }

    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        self.finish_cancelled(run_id, now_unix)
    }

    /// Фиксирует созданный в ядре туннель, если `POST /tunnels` успел завершиться после отмены
    /// стадии `create`: итог становится `done` с этим туннелем (без противоречия `cancelled` + туннель).
    /// Отменён перебор серверов — туннель уже был в `result`: меняется только его сервер.
    pub fn set_late_result(
        &mut self,
        run_id: u64,
        hit: &Hit,
        result: ApplyResult,
        now_unix: i64,
    ) -> bool {
        if self.status.run_id != run_id {
            return false;
        }
        self.status.selected_hit = Some(hit.clone());
        if let Some(written) = &mut self.status.result {
            written.name = result.name;
            written.endpoint = result.endpoint;
            return true;
        }
        self.mark_done(result, now_unix);
        true
    }
}
