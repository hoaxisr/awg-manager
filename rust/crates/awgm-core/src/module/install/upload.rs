//! Потоковый приём локального архива стороннего модуля (`POST /api/modules/probe-file`) и его
//! гарантированная очистка при отмене, отказе или обрыве клиента.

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
    /// Роняется после `drop` выше: ждущий `cancel` видит уже свободный слот и удалённый файл.
    _gone: oneshot::Sender<()>,
    done: bool,
}

impl Upload {
    pub fn modules(&self) -> &Path {
        &self.inner.root
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Сигнал отмены (`DELETE /api/modules/pending`) или остановки ядра.
    pub async fn cancelled(&mut self) {
        let _ = self.stop.changed().await;
    }

    /// Передать принятый файл задаче установщика.
    pub fn finish(mut self) -> Result<(), Refused> {
        // Под этим замком отменяет `cancel`: проверка и передача неделимы.
        let hand = lock(&self.inner.hand);
        let Some(h) = &*hand else { return Err(Refused::Closed) };
        if !matches!(self.stop.has_changed(), Ok(false)) {
            return Err(Refused::Conflict("загрузка отменена"));
        }
        self.done = true;
        let source = ProbeSource::File(TempFile::new(self.path.clone()));
        let _ = h.tx.send(Op::Probe { source, name: None, stop: self.stop.clone() });
        Ok(())
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let _ = std::fs::remove_file(&self.path);
        {
            let mut hand = lock(&self.inner.hand);
            let mut v = lock(&self.inner.view);
            if v.id != self.id || v.operation.is_none() {
                return;
            }
            if let Some(h) = &mut *hand {
                (h.probe, h.upload) = (None, None);
            }
            (v.operation, v.title) = (None, None);
            v.id += 1;
            v.steps.clear();
            v.cancellable = false;
        }
        self.inner.bus.publish(changed("finished"));
    }
}

impl Installer {
    /// Занять слот операции `probe` для потокового приёма локального архива (B5). Прежнее
    /// неподтверждённое забыто сразу, как у загрузки по ссылке.
    pub fn begin_upload(&self) -> Result<Upload, Refused> {
        let x = &self.0;
        let (id, stop, gone) = {
            let mut hand = lock(&x.hand);
            let Some(h) = &mut *hand else { return Err(Refused::Closed) };
            let mut v = lock(&x.view);
            if v.operation.is_some() {
                return Err(Refused::Busy);
            }
            (v.operation, v.pending, v.probe_error) = (Some((None, "probe")), None, None);
            let (tx, stop) = watch::channel(());
            let (gone, gone_rx) = oneshot::channel();
            h.probe = Some(tx);
            h.upload = Some(gone_rx);
            (v.id, stop, gone)
        };
        x.bus.publish(changed("probe"));
        let path = x.root.join(format!("{}.{id}", disk::UPLOAD));
        Ok(Upload { inner: x.clone(), id, path, stop, _gone: gone, done: false })
    }
}
