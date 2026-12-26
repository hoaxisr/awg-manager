//! Сборщик «Обзора»: своя задача ведёт состояние в памяти, ручка его читает.

use tokio::sync::watch;
use tokio::task::AbortHandle;

#[derive(Clone)]
pub struct Sampler<T> {
    state: watch::Receiver<T>,
    task: AbortHandle,
}

impl<T: Default + Send + Sync + 'static> Sampler<T> {
    /// `run` пишет состояние в отправителя; до первой записи оно — `T::default()`.
    pub fn spawn<F: Future<Output = ()> + Send + 'static>(run: impl FnOnce(watch::Sender<T>) -> F) -> Sampler<T> {
        let (tx, state) = watch::channel(T::default());
        Sampler { state, task: tokio::spawn(run(tx)).abort_handle() }
    }

    /// Без сборщика — для тестов, которым замеры не нужны.
    #[cfg(test)]
    pub fn idle() -> Sampler<T> {
        Sampler::spawn(|_| async {})
    }

    /// `f` держит замок состояния: сборщик на это время ждёт.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.state.borrow())
    }

    pub fn shutdown(&self) {
        self.task.abort();
    }
}
