//! Запуск, атомарная привязка слушателей и штатная остановка [`TelegramProxyServer`].

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::config::ValidatedConfig;
use crate::egress::{EgressOutbound, Outbound};
use crate::guard::{DEFAULT_EVICT_COOLDOWN, ServerClientGuard};
use crate::protocol::TelegramProxyServer;

/// Фактически привязанные адреса слушателей MTProto.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MtprotoAddrs {
    pub direct: Option<SocketAddr>,
    pub raw: Option<SocketAddr>,
}

struct ListenerExitGuard {
    role: &'static str,
    shutdown: CancellationToken,
    fatal_tx: mpsc::UnboundedSender<(&'static str, String)>,
    armed: bool,
}

impl ListenerExitGuard {
    fn new(
        role: &'static str,
        shutdown: CancellationToken,
        fatal_tx: mpsc::UnboundedSender<(&'static str, String)>,
    ) -> Self {
        Self {
            role,
            shutdown,
            fatal_tx,
            armed: true,
        }
    }

    fn finish(mut self, res: &Result<(), String>) {
        self.armed = false;
        if !self.shutdown.is_cancelled() {
            let reason = match res {
                Ok(()) => format!("слушатель {} завершился неожиданно", self.role),
                Err(err) => err.clone(),
            };
            let _ = self.fatal_tx.send((self.role, reason));
        }
    }
}

impl Drop for ListenerExitGuard {
    fn drop(&mut self) {
        if self.armed && !self.shutdown.is_cancelled() {
            let _ = self
                .fatal_tx
                .send((self.role, format!("задача слушателя {} прервана", self.role)));
        }
    }
}

/// Работающий экземпляр исполнителя MTProto.
pub struct MtprotoRuntime {
    guard: Arc<ServerClientGuard>,
    shutdown: CancellationToken,
    tasks: Mutex<Vec<JoinHandle<Result<(), String>>>>,
    fatal_rx: AsyncMutex<mpsc::UnboundedReceiver<(&'static str, String)>>,
    addrs: MtprotoAddrs,
}

impl MtprotoRuntime {
    /// Атомарно привязывает все требуемые слушатели и запускает задачи приёма.
    ///
    /// Если второй слушатель (`raw`) не открылся, первый (`direct`) закрывается
    /// немедленно при выходе из функции.
    pub async fn start(config: &ValidatedConfig) -> Result<Self, &'static str> {
        if config
            .raw_listen
            .is_some_and(|addr| !addr.ip().is_loopback() || addr.port() == 0)
        {
            return Err("invalid_listen");
        }

        let direct = match config.direct_listen {
            Some(addr) => {
                let listener = TcpListener::bind(addr)
                    .await
                    .map_err(|_| "bind_direct_failed")?;
                let local = listener.local_addr().map_err(|_| "bind_direct_failed")?;
                Some((local, listener))
            }
            None => None,
        };

        let raw = match config.raw_listen {
            Some(addr) => {
                let listener = TcpListener::bind(addr)
                    .await
                    .map_err(|_| "bind_raw_failed")?;
                let local = listener.local_addr().map_err(|_| "bind_raw_failed")?;
                Some((local, listener))
            }
            None => None,
        };

        let outbound: Arc<dyn Outbound> = Arc::new(EgressOutbound::new(&config.upstreams));
        Ok(Self::start_with_outbound(config, outbound, direct, raw))
    }

    /// Запускает рантайм поверх готового `Outbound` и открытых слушателей (удобно для офлайн-тестов).
    pub fn start_with_outbound(
        config: &ValidatedConfig,
        outbound: Arc<dyn Outbound>,
        direct: Option<(SocketAddr, TcpListener)>,
        raw: Option<(SocketAddr, TcpListener)>,
    ) -> Self {
        let guard = ServerClientGuard::new(DEFAULT_EVICT_COOLDOWN);
        let server =
            TelegramProxyServer::new(outbound, Arc::clone(&guard), config.proxy_config.clone());
        let shutdown = CancellationToken::new();
        let (fatal_tx, fatal_rx) = mpsc::unbounded_channel();

        let addrs = MtprotoAddrs {
            direct: direct.as_ref().map(|(addr, _)| *addr),
            raw: raw.as_ref().map(|(addr, _)| *addr),
        };

        let mut tasks = Vec::with_capacity(2);
        if let Some((_, listener)) = direct {
            let srv = Arc::clone(&server);
            let token = shutdown.clone();
            let tx = fatal_tx.clone();
            tasks.push(tokio::spawn(async move {
                let exit_guard = ListenerExitGuard::new("direct", token.clone(), tx);
                let res = srv.serve_direct_listener(listener, token).await;
                exit_guard.finish(&res);
                res
            }));
        }
        if let Some((_, listener)) = raw {
            let srv = Arc::clone(&server);
            let token = shutdown.clone();
            let tx = fatal_tx.clone();
            tasks.push(tokio::spawn(async move {
                let exit_guard = ListenerExitGuard::new("raw", token.clone(), tx);
                let res = srv.serve_raw_web_listener(listener, token).await;
                exit_guard.finish(&res);
                res
            }));
        }
        drop(fatal_tx);
        drop(server);

        Self {
            guard,
            shutdown,
            tasks: Mutex::new(tasks),
            fatal_rx: AsyncMutex::new(fatal_rx),
            addrs,
        }
    }

    /// Ожидает аварийного завершения одного из слушателей до штатной остановки.
    pub async fn wait_fatal(&self) -> (&'static str, String) {
        let mut rx = self.fatal_rx.lock().await;
        match rx.recv().await {
            Some(failure) => failure,
            None => std::future::pending().await,
        }
    }

    pub fn addrs(&self) -> MtprotoAddrs {
        self.addrs
    }

    pub fn guard(&self) -> &Arc<ServerClientGuard> {
        &self.guard
    }

    /// Закрывает слушатели и немедленно обрывает активные клиентские сессии (`B40`).
    pub async fn shutdown(self) -> Result<(), String> {
        self.cancel_and_revoke();
        let tasks = {
            let mut guard = self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        let mut first_error = None;
        for task in tasks {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err.to_string());
                    }
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn cancel_and_revoke(&self) {
        self.shutdown.cancel();
        self.guard.sync_clients(&[]);
    }
}

impl Drop for MtprotoRuntime {
    fn drop(&mut self) {
        self.cancel_and_revoke();
    }
}
