//! Слот операций ядра (B5, backup B11), занятый не задачей установщика: приём файла, резервная копия,
//! восстановление, самообновление. Одна операция на всё ядро: пока слот занят, установщик отвечает `Busy`.

use super::*;

/// Занятый слот; освобождает его `Drop`. Работа операции — в своей задаче, которой слот и принадлежит:
/// остановка ядра (`Installer::shutdown`) ждёт его в общем окне.
pub struct Reserved {
    pub(super) inner: Arc<Inner>,
    /// Отправитель брошен (или послал) — операцию просят закончить.
    pub(super) stop: watch::Receiver<()>,
    /// Слот передан задаче установщика: освободит его она.
    pub(super) passed: bool,
    /// Роняется после `drop` ниже: ждущий видит уже свободный слот.
    _gone: oneshot::Sender<()>,
}

impl Reserved {
    /// Ядро останавливается: новых шагов не начинать.
    pub fn stopping(&self) -> bool {
        !matches!(self.stop.has_changed(), Ok(false))
    }

    /// То же ожиданием — снять долгий шаг.
    pub async fn stopped(&mut self) {
        let _ = self.stop.changed().await;
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if self.passed {
            return;
        }
        if lock(&self.inner.view).end() {
            self.inner.want.send_modify(|_| {});
        }
        self.inner.bus.publish(changed("finished"));
    }
}

impl Installer {
    /// Занять слот операцией `kind`; вид её панели показывает каталог модулей. Прервать её отсюда нельзя.
    pub fn reserve(&self, kind: &'static str) -> Result<Reserved, Refused> {
        self.hold(kind, |_, h| h.stop.subscribe())
    }

    /// Свободно байт и «это ubifs» (`disk::free_space`). Блокирующее.
    pub fn space(&self, dir: &Path) -> Option<(u64, bool)> {
        (self.0.space)(dir)
    }

    /// `stop` — чем операцию прерывают; он же правит `View` под тем же замком.
    pub(super) fn hold(&self, kind: &'static str, stop: impl FnOnce(&mut View, &mut Hand) -> watch::Receiver<()>) -> Result<Reserved, Refused> {
        let x = &self.0;
        let (gone, reserved) = oneshot::channel();
        let stop = self.claim(|v, h| {
            v.operation = Some((None, kind));
            h.reserved = Some(reserved);
            Ok(stop(v, h))
        })?;
        x.bus.publish(changed(kind));
        Ok(Reserved { inner: x.clone(), stop, passed: false, _gone: gone })
    }
}
