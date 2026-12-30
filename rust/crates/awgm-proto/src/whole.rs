//! Правка в своей задаче: ушедший клиент бросает только ожидание ответа, а начатое доводится до конца.

use std::future::Future;

use crate::error::Code;
use crate::fail::Fail;

pub async fn whole<T, E>(change: impl Future<Output = Result<T, E>> + Send + 'static) -> Result<T, Fail>
where
    T: Send + 'static,
    E: Into<Fail> + Send + 'static,
{
    match tokio::spawn(change).await {
        Ok(done) => done.map_err(Into::into),
        Err(e) => Err(Fail::common(Code::Internal, e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    // Мутация: отказ правки заменён своим → красный.
    #[tokio::test]
    async fn whole_passes_the_outcome_on() {
        assert_eq!(whole(async { Ok::<_, Fail>(7) }).await.unwrap(), 7);
        let refused = whole(async { Err::<(), _>(Fail::common(Code::Conflict, "занято")) }).await.unwrap_err();
        assert_eq!((refused.0.as_u16(), refused.1.message.as_str()), (409, "занято"));
    }
}
