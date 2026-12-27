//! Мутирующие операции в отдельной задаче: переживают обрыв запроса.

use std::future::Future;

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;

use crate::error::FreeVpnError;
use crate::proton_http;
use super::Route;
use super::st::St;

/// Выносит мутирующую операцию вместе с записью в отдельную задачу Tokio;
/// закрытие HTTP-соединения клиентом отбрасывает только ожидание `JoinHandle`.
/// Удерживает `op_guard`, чтобы остановка модуля дождалась завершения отцепленной операции.
pub(super) async fn spawn_op<T, F, Fut>(st: St, f: F) -> Result<T, Fail>
where
    T: Send + 'static,
    F: FnOnce(St) -> Fut,
    Fut: Future<Output = Result<T, FreeVpnError>> + Send + 'static,
{
    let guard = st.op_guard();
    let fut = f(st);
    tokio::spawn(async move {
        let _guard = guard;
        fut.await
    })
    .await
    .map_err(|_| Fail::common(Code::Internal, "внутренняя ошибка операции"))?
    .map_err(Fail::from)
}

/// [`spawn_op`] для операций, после которых в `pending_retire` могут остаться регистрации: при любом
/// исходе будит их снятие маршрутом запроса.
pub(super) async fn spawn_account_op<T, F, Fut>(st: St, route: Route, f: F) -> Result<T, Fail>
where
    T: Send + 'static,
    F: FnOnce(St) -> Fut,
    Fut: Future<Output = Result<T, FreeVpnError>> + Send + 'static,
{
    spawn_op(st, |st| {
        let op = f(st.clone());
        async move {
            let result = op.await;
            st.wake_retire(route);
            result
        }
    })
    .await
}

/// [`spawn_op`] для операций ProtonVPN: при активной записи туннеля ProtonVPN в ядро сразу
/// возвращает `409 freevpn.conflict` без ожидания ядра; иначе берёт `proton_lock` и по завершении
/// (при любом исходе) будит фоновую задачу продления, чтобы срок сертификата всегда был взведён.
pub(super) async fn spawn_proton_op<T, F, Fut>(st: St, f: F) -> Result<T, Fail>
where
    T: Send + 'static,
    F: FnOnce(St) -> Fut,
    Fut: Future<Output = Result<T, FreeVpnError>> + Send + 'static,
{
    if st.proton_rt.is_core_write_in_flight() {
        return Err(FreeVpnError::Conflict(proton_http::PROTON_CORE_WRITE_BUSY.to_owned()).into());
    }
    spawn_op(st, |st| {
        let op = f(st.clone());
        async move {
            let mut cw_rx = st.proton_rt.core_write_rx();
            if *cw_rx.borrow() {
                return Err(FreeVpnError::Conflict(
                    proton_http::PROTON_CORE_WRITE_BUSY.to_owned(),
                ));
            }
            let guard = tokio::select! {
                biased;
                () = st.fetch.stopped() => {
                    return Err(FreeVpnError::TunnelsUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                is_busy = async { cw_rx.wait_for(|busy| *busy).await.is_ok() } => {
                    if is_busy {
                        return Err(FreeVpnError::Conflict(
                            proton_http::PROTON_CORE_WRITE_BUSY.to_owned(),
                        ));
                    }
                    tokio::select! {
                        biased;
                        () = st.fetch.stopped() => {
                            return Err(FreeVpnError::TunnelsUnavailable(
                                "модуль останавливается".to_owned(),
                            ));
                        }
                        guard = st.proton_lock.lock() => guard,
                    }
                }
                guard = st.proton_lock.lock() => guard,
            };
            let result = op.await;
            drop(guard);
            st.proton_rt.wake();
            result
        }
    })
    .await
}
