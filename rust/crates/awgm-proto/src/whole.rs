//! Правка в своей задаче: ушедший клиент бросает только ожидание ответа, а начатое доводится до конца.

use std::fmt;
use std::future::Future;

/// Задача правки не дожила до итога: паника (её текст уже в stderr) или остановка рантайма.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lost;

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("внутренняя ошибка: правка оборвалась, её итог неизвестен")
    }
}

pub async fn whole<T, E>(change: impl Future<Output = Result<T, E>> + Send + 'static) -> Result<T, E>
where
    T: Send + 'static,
    E: From<Lost> + Send + 'static,
{
    tokio::spawn(change).await.unwrap_or_else(|_| Err(Lost.into()))
}

#[cfg(all(test, feature = "start"))]
mod tests {
    use super::*;
    use crate::error::Code;
    use crate::fail::Fail;
    use std::sync::Arc;
    use tokio::sync::{Notify, oneshot};

    // Мутация: `change.await` без задачи → правка брошена вместе с ожиданием, красный.
    #[tokio::test]
    async fn whole_outlives_the_one_who_waits() {
        let (started, go) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (done, finished) = oneshot::channel();
        let (s, g) = (started.clone(), go.clone());
        let change = async move {
            s.notify_one();
            g.notified().await;
            done.send(()).map_err(|()| Fail::common(Code::Internal, "никто не ждёт"))
        };
        tokio::select! {
            _ = whole(change) => panic!("правка кончилась раньше времени"),
            () = started.notified() => {}
        }
        go.notify_one();
        assert_eq!(finished.await, Ok(()));
    }

    // Итог правки — как есть; паника — постоянный текст, а не текст паники. Мутации: отказ заменён своим;
    // `JoinError` в тексте → красный.
    #[tokio::test]
    async fn whole_passes_the_outcome_on() {
        assert_eq!(whole(async { Ok::<_, Fail>(7) }).await.unwrap(), 7);
        let refused = whole(async { Err::<(), _>(Fail::common(Code::Conflict, "занято")) }).await.unwrap_err();
        assert_eq!((refused.0.as_u16(), refused.1.message.as_str()), (409, "занято"));
        let lost = whole::<(), Fail>(async { panic!("SECRET") }).await.unwrap_err();
        assert_eq!((lost.0.as_u16(), lost.1.code.as_str(), lost.1.message), (500, "internal", Lost.to_string()));
    }
}
