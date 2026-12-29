//! Потоковый приём локального архива стороннего модуля (`POST /api/modules/probe-file`) и его
//! гарантированная очистка при отмене, отказе или обрыве клиента.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

/// Временный файл загруженного архива: стирается при выходе из области видимости на любом пути,
/// включая отмену и остановку ядра.
pub(super) struct TempFile(PathBuf);

impl TempFile {
    pub(super) fn new(path: PathBuf) -> Self {
        TempFile(path)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Откуда `probe` берёт архив: по ссылке или из временного файла, принятого по HTTP.
pub(super) enum ProbeSource {
    Url(String),
    File(TempFile),
}

/// Зарезервированное место операции `probe` на время приёма тела `POST /api/modules/probe-file`.
/// Без `finish` снимает операцию и удаляет временный файл в `Drop`.
pub struct Upload {
    inner: Arc<Inner>,
    id: u64,
    path: PathBuf,
    stop: watch::Receiver<()>,
    live: Arc<AtomicBool>,
    _gone: Option<oneshot::Sender<()>>,
    done: bool,
}

impl Upload {
    pub fn modules(&self) -> &Path {
        &self.inner.root
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Флаг жизни владения загрузкой: `false` после `release`/`Drop`.
    pub fn live(&self) -> Arc<AtomicBool> {
        self.live.clone()
    }

    /// Сигнал отмены уже подан (`DELETE /api/modules/pending`, `send(())` или остановка ядра).
    pub fn is_cancelled(&self) -> bool {
        !matches!(self.stop.has_changed(), Ok(false))
    }

    /// Сигнал отмены (`DELETE /api/modules/pending`) или остановки ядра.
    pub async fn cancelled(&mut self) {
        let _ = self.stop.changed().await;
    }

    /// Передать принятый файл задаче установщика; прежнее неподтверждённое и ошибка пробы стираются.
    pub fn finish(mut self) -> Result<(), Refused> {
        let mut hand = lock(&self.inner.hand);
        let Some(h) = &mut *hand else { return Err(Refused::Closed) };
        let mut v = lock(&self.inner.view);
        if h.probe.is_none() || v.id != self.id || self.is_cancelled() {
            return Err(Refused::Conflict("загрузка отменена"));
        }
        (v.pending, v.probe_error) = (None, None);
        h.upload = None;
        let stop = self.stop.clone();
        let path = self.path.clone();
        self.done = true;
        // Сигнал об окончании фазы HTTP-приёма: дальше отмена ждёт `Op::Probe` через очередь.
        let _ = self._gone.take();
        let _ = h.tx.send(Op::Probe { source: ProbeSource::File(TempFile::new(path)), name: None, stop });
        Ok(())
    }

    fn release(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        self.live.store(false, Ordering::Release);
        let _ = std::fs::remove_file(&self.path);
        let mut changed_state = false;
        {
            let mut hand = lock(&self.inner.hand);
            let mut v = lock(&self.inner.view);
            if v.id == self.id && v.operation.is_some() {
                if let Some(h) = &mut *hand {
                    h.probe = None;
                    h.upload = None;
                }
                (v.operation, v.title) = (None, None);
                v.id += 1;
                v.steps.clear();
                v.cancellable = false;
                changed_state = true;
            }
        }
        // Отпускаем ждущий `cancel` уже после сброса `operation` и удаления файла.
        let _ = self._gone.take();
        if changed_state {
            self.inner.bus.publish(changed("finished"));
        }
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.release();
    }
}

impl Installer {
    /// Занять слот операции `probe` для потокового приёма локального архива (B5).
    pub fn begin_upload(&self) -> Result<Upload, Refused> {
        let x = &self.0;
        let (id, stop, gone_tx) = {
            let mut hand = lock(&x.hand);
            let Some(h) = &mut *hand else { return Err(Refused::Closed) };
            let mut v = lock(&x.view);
            if v.operation.is_some() {
                return Err(Refused::Busy);
            }
            v.operation = Some((None, "probe"));
            let (tx, stop) = watch::channel(());
            let (gone_tx, gone_rx) = oneshot::channel();
            h.probe = Some(tx);
            h.upload = Some(gone_rx);
            (v.id, stop, gone_tx)
        };
        x.bus.publish(changed("probe"));
        let path = x.root.join(format!("{}.{id}", disk::UPLOAD));
        Ok(Upload { inner: x.clone(), id, path, stop, live: Arc::new(AtomicBool::new(true)), _gone: Some(gone_tx), done: false })
    }
}
