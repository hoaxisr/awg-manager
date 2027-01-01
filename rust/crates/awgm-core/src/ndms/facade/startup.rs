//! Запуск канала NDMS и его остановка.

use super::*;

pub struct NdmsConfig {
    pub rci: RciConfig,
    pub bus_socket: PathBuf,
    /// Замок процесса; `start` отдаёт его читателю spool, `connect` — отпускает.
    pub spool: Arc<SpoolLock>,
    pub ndm_dir: PathBuf,
    pub sysfs: PathBuf,
    pub uptime: fn() -> Option<f64>,
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("хуки ndm: spool: {0}")]
    Spool(io::Error),
    #[error("хуки ndm: установка скриптов: {0}")]
    Hooks(io::Error),
}

pub struct Running {
    pub ndms: Ndms,
    pub(super) reader: SpoolReader,
    /// Насос хуков кончился: читатель spool остановился (сам или по `shutdown`).
    pub(super) reader_end: Arc<Notify>,
}

/// Канал без хуков (`cleanup`): ни читателя spool, ни скриптов. Карта интерфейсов обновляется только
/// списком — снос идёт по свежему.
pub fn connect(cfg: NdmsConfig, store: StoreHandle<CoreData>) -> Ndms {
    let rci = transport::spawn(cfg.rci);
    let bus = bus::spawn(cfg.bus_socket);
    let saver = save::spawn(rci.clone(), bus, cfg.uptime);
    let ifaces = ifaces::spawn(rci.clone(), cfg.sysfs.clone());
    Ndms::new(rci, ifaces, saver, Watchers::default(), cfg.sysfs, store)
}

/// Порядок (rci B13): читатель spool → насос хуков в карту → первый полный список →
/// скрипты хуков. Читатель до списка: событие между списком и чтением не теряется;
/// скрипты после: до каталога spool они пишут в никуда.
///
/// Приёмник хуков (Р23, потолок `HOOKS_CAP`): каждый хук — после применения к карте, в
/// порядке spool (Q2). Полон — насос ждёт, строки остаются в файле spool. Брошен — насос
/// ведёт карту дальше, наружу ничего.
///
/// Контракт потребителя: приёмник читает отдельная задача, которая сама не ждёт вызовов
/// NDMS (`create`, `hold_lists`, `snapshot`…) — их она передаёт другим задачам. Медленный
/// читатель останавливает и карту: насос, ждущий место в приёмнике, хуки не применяет.
pub async fn start(cfg: NdmsConfig, store: StoreHandle<CoreData>) -> Result<(Running, mpsc::Receiver<Hook>), StartError> {
    let (spool, ndm_dir) = (cfg.spool.clone(), cfg.ndm_dir.clone());
    let spool_file = spool.spool_dir().join(hooks::SPOOL_FILE);
    let ndms = connect(cfg, store);
    // Каталог и файл spool — tmpfs, не флеш: синхронно.
    let (reader, mut rx) = hooks::spawn_reader(spool).map_err(StartError::Spool)?;
    let (out_tx, out_rx) = mpsc::channel(hooks::HOOKS_CAP);
    let (pump, pump_watchers) = (ndms.ifaces.clone(), ndms.watchers.clone());
    let reader_end = Arc::new(Notify::new());
    let pump_end = reader_end.clone();
    // Насос кончается вместе с читателем: тот при остановке или своём конце закрывает канал.
    tokio::spawn(async move {
        let mut out = Some(out_tx);
        while let Some(h) = rx.recv().await {
            // «После применения»: команды владельцу карты идут одной очередью — вызов
            // карты, сделанный получившим хук, встаёт за этим хуком.
            match h.kind {
                HookKind::IfCreated => {
                    let mut w = pump_watchers.lock().unwrap_or_else(PoisonError::into_inner);
                    w.list.retain(|(_, _, tx)| !tx.is_closed());
                    if let Some((_, own, _)) = w.list.iter_mut().find(|(_, own, _)| own.is_some_and(|f| f(&h.id))) {
                        *own = None;
                        w.imported.insert(h.id.clone());
                        pump.apply_imported(h.clone());
                    } else {
                        pump.apply(h.clone());
                    }
                    for (_, _, tx) in w.list.iter().filter(|(id, _, _)| id.as_ref().is_none_or(|id| *id == h.id)) {
                        let _ = tx.send(h.clone());
                    }
                }
                HookKind::IfDestroyed => {
                    pump.apply(h.clone());
                    pump_watchers.lock().unwrap_or_else(PoisonError::into_inner).imported.remove(&h.id);
                }
                HookKind::IfLayerChanged | HookKind::IfIpChanged => pump.apply(h.clone()),
                // Не об интерфейсе: карте не нужен.
                HookKind::Time => {}
            }
            if let Some(tx) = &out
                && tx.send(h).await.is_err()
            {
                out = None;
            }
        }
        // notify_one хранит разрешение: ждущий, пришедший позже, его получит.
        pump_end.notify_one();
    });
    // Р6: ndm мог ещё грузиться — карта остаётся «грязной», следующий snapshot спросит снова.
    if let Err(e) = ndms.ifaces.snapshot(Duration::ZERO).await {
        crate::log::warn(format_args!("ndms: первый список интерфейсов: {e}"));
    }
    // Скрипты лежат на флеше: запись — не на потоке рантайма.
    let installed = tokio::task::spawn_blocking(move || hooks::install(&ndm_dir, &spool_file))
        .await
        .unwrap_or_else(|e| Err(io::Error::other(e)));
    if let Err(e) = installed {
        // Р6: без скриптов карта молча устаревает — канал не стартует.
        reader.stop().await;
        return Err(StartError::Hooks(e));
    }
    Ok((Running { ndms, reader, reader_end }, out_rx))
}

impl Ndms {
    pub(super) fn new(rci: Rci, ifaces: Ifaces, saver: Saver, watchers: Watchers, sysfs: PathBuf, store: StoreHandle<CoreData>) -> Ndms {
        Ndms {
            rci,
            ifaces,
            saver,
            watchers,
            flight: Arc::default(),
            inflight: Arc::new(watch::channel(Inflight::default()).0),
            sysfs: Arc::new(sysfs),
            store,
            held: false,
        }
    }

    /// Закрыть приём записей (новая — `WriteError::Closed`) → дождаться записей в полёте
    /// (R001: их заказ сохранения встанет до `flush`) → сохранение несохранённого; всё — в
    /// границе `SHUTDOWN_FLUSH_BOUND`.
    pub async fn close(&self) -> Result<(), SaveError> {
        self.inflight.send_modify(|s| s.closed = true);
        let drained = async {
            // Отправитель жив (`self`): ожидание кончается только нулём.
            let _ = self.inflight.subscribe().wait_for(|s| s.n == 0).await;
            self.saver.flush().await
        };
        match tokio::time::timeout(SHUTDOWN_FLUSH_BOUND, drained).await {
            Ok(r) => r,
            Err(_) => {
                // Печатается здесь и только здесь: `serve` сообщает лишь итог для кода выхода.
                let e = SaveError(format!("остановка: сохранение не закончилось за {SHUTDOWN_FLUSH_BOUND:?}"));
                crate::log::error(&e);
                Err(e)
            }
        }
    }
}

impl Running {
    /// Читатель spool кончился без `shutdown` (каталог снесли, отказ inotify): без хуков карта
    /// молча устаревает (Р6) — `serve` останавливается по этой причине. Один ждущий.
    pub fn reader_end(&self) -> impl Future<Output = ()> + Send + 'static {
        let end = self.reader_end.clone();
        async move { end.notified().await }
    }

    /// `Ndms::close`, затем остановка читателя — каталог spool снят. Читатель останавливается и
    /// при сбое сохранения.
    pub async fn shutdown(self) -> Result<(), SaveError> {
        let r = self.ndms.close().await;
        self.reader.stop().await;
        r
    }
}
