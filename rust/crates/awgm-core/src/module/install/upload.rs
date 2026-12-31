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

/// Слот операции `probe` на время приёма тела `POST /api/modules/probe-file`. Без `finish` временный файл
/// удаляется в `Drop`, затем освобождается слот.
pub struct Upload {
    path: PathBuf,
    slot: Reserved,
}

impl Upload {
    pub fn modules(&self) -> &Path {
        &self.slot.inner.root
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Сигнал отмены (`DELETE /api/modules/pending`) или остановки ядра.
    pub async fn cancelled(&mut self) {
        self.slot.stopped().await;
    }

    /// Передать принятый файл задаче установщика.
    pub fn finish(mut self) -> Result<(), Refused> {
        // Под этим замком отменяет `cancel`: проверка и передача неделимы.
        let hand = lock(&self.slot.inner.hand);
        let Some(h) = &*hand else { return Err(Refused::Closed) };
        if self.slot.stopping() {
            return Err(Refused::Conflict("загрузка отменена"));
        }
        self.slot.passed = true;
        let source = ProbeSource::File(TempFile::new(self.path.clone()));
        let _ = h.tx.send(Op::Probe { source, name: None, stop: self.slot.stop.clone() });
        Ok(())
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        if !self.slot.passed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Installer {
    /// Занять слот операции `probe` для потокового приёма локального архива (B5). Прежнее
    /// неподтверждённое забыто сразу, как у загрузки по ссылке.
    pub fn begin_upload(&self) -> Result<Upload, Refused> {
        let mut id = 0;
        let slot = self.hold("probe", |v, h| {
            (v.pending, v.probe_error, id) = (None, None, v.id);
            let (tx, stop) = watch::channel(());
            h.probe = Some(tx);
            stop
        })?;
        Ok(Upload { path: self.0.root.join(format!("{}.{id}", disk::UPLOAD)), slot })
    }
}
