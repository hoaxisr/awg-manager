//! Публичные команды и чтения `Tunnels`: намерение до события, удаление, модуль ядра, остановка.

use super::*;
use super::dispatch::check;

impl Tunnels {
    /// Запись и задача; `Created` — nativewg сразу делает запись NDMS (Р13), `Enable` — запуск
    /// (R038): отказ запуска создание не отменяет.
    pub async fn create(&self, c: TunnelCreate) -> Result<TunnelId, TunnelError> {
        let me = self.clone();
        self.x.detached(async move { me.create_body(c, None).await }).await
    }

    /// Создание модулем с правом `tunnels.write`: создатель записи — `module` (ставит ядро,
    /// не тело).
    pub async fn create_by(&self, _g: &Granted<TunnelsWrite>, module: &ModuleName, c: TunnelCreate) -> Result<TunnelId, TunnelError> {
        let (me, by) = (self.clone(), module.clone());
        self.x.detached(async move { me.create_body(c, Some(by)).await }).await
    }

    async fn create_body(&self, c: TunnelCreate, by: Option<ModuleName>) -> Result<TunnelId, TunnelError> {
        self.x.open()?;
        let id = {
            let snap = self.x.w.store.get();
            let mut rand = lock(&self.x.rand);
            // Подходящего варианта `Reason` нет; ближайший — `Kernel`: источник — ядро
            // (`/dev/urandom`), а не NDMS, хранилище или DNS.
            record::generate_id(&mut **rand, &|id| snap.tunnels.get(id).is_some())
                .map_err(|e| TunnelError::Failed(Reason::Kernel(format!("случайный id: {e}"))))?
        };
        let (rid, release, now) = (id.clone(), self.x.w.release.clone(), (self.x.now)());
        let event = if c.enabled { Event::Enable } else { Event::Created };
        // `conf::check` — в мутаторе: проверяется ровно та запись, что ляжет на диск
        // (функция чистая, версия прошивки взята заранее).
        self.x
            .w
            .store
            .update(move |d| {
                record::create(d, rid.clone(), c, by, now)?;
                check(d, &rid, release.as_ref())
            })
            .await?;
        self.x.add_task(&id)?;
        self.x.send(&id, event)?;
        Ok(id)
    }

    /// Тело — в своей задаче (`detached`): правка, принятая хранилищем, без события задаче
    /// (вызов отменён — разрыв HTTP) осталась бы неприменённой и без `stale`.
    pub async fn edit(&self, id: &TunnelId, e: TunnelEdit) -> Result<(), TunnelError> {
        let (me, id) = (self.clone(), id.clone());
        self.x.detached(async move { me.edit_body(&id, e, None).await }).await
    }

    /// Правка модулем с правом `tunnels.write` — только созданного им (`NotOwned` из
    /// мутатора: запись не меняется, задаче события нет).
    pub async fn edit_by(&self, _g: &Granted<TunnelsWrite>, module: &ModuleName, id: &TunnelId, e: TunnelEdit) -> Result<(), TunnelError> {
        let (me, id, by) = (self.clone(), id.clone(), module.clone());
        self.x.detached(async move { me.edit_body(&id, e, Some(by)).await }).await
    }

    async fn edit_body(&self, id: &TunnelId, e: TunnelEdit, by: Option<ModuleName>) -> Result<(), TunnelError> {
        self.x.open()?;
        let (rid, release) = (id.clone(), self.x.w.release.clone());
        // Прежняя запись — та, на которую легла правка (из мутатора, не из снимка до него):
        // параллельная правка не подменит задаче разницу.
        let (tx, rx) = oneshot::channel();
        self.x
            .w
            .store
            .update(move |d| {
                let old = d.tunnels.get(&rid).cloned().ok_or_else(|| RecordError::NotFound(rid.clone()))?;
                record::edit(d, &rid, e, by.as_ref())?;
                check(d, &rid, release.as_ref())?;
                let _ = tx.send(old);
                Ok(())
            })
            .await?;
        let old = rx.await.map_err(|_| TunnelError::Closed)?;
        self.x.send(id, Event::Edited(Box::new(old)))
    }

    /// Намерение пишется до события (Review Focus 5); сведения не ждёт. Тело — в своей
    /// задаче: отмена вызова после записи намерения не теряет событие.
    pub async fn set_enabled(&self, id: &TunnelId, on: bool) -> Result<(), TunnelError> {
        let (me, id) = (self.clone(), id.clone());
        self.x.detached(async move { me.set_enabled_body(&id, on).await }).await
    }

    async fn set_enabled_body(&self, id: &TunnelId, on: bool) -> Result<(), TunnelError> {
        self.x.open()?;
        let rid = id.clone();
        self.x.w.store.update(move |d| record::set_enabled(d, &rid, on)).await?;
        self.x.send(id, if on { Event::Enable } else { Event::Disable })
    }

    /// Стоп и старт; итога не ждёт. `false` — туннель выключен.
    pub fn restart(&self, id: &TunnelId) -> Result<bool, TunnelError> {
        self.x.open()?;
        if !self.record(id)?.enabled() {
            return Ok(false);
        }
        self.x.send(id, Event::Restart).map(|()| true)
    }

    /// Запись `.conf` с закрытыми ключами.
    pub fn export(&self, id: &TunnelId) -> Result<String, TunnelError> {
        let t = self.record(id)?;
        t.exportable(id).map_err(TunnelError::Record)?;
        Ok(conf::export(&t))
    }

    pub(super) fn record(&self, id: &TunnelId) -> Result<Tunnel, TunnelError> {
        self.x.w.store.get().tunnels.get(id).cloned().ok_or_else(|| TunnelError::Record(RecordError::NotFound(id.clone())))
    }

    /// B25: дети — отказ до любой команды; снос задачей; запись удаляется после сноса;
    /// `tunnel.deleted` (ADR-0010) даёт сравнение снимков (`tunnel::events`) — когда записи
    /// на диске уже нет; неудачное удаление события не даёт.
    /// Р24: запись NDMS переименована пользователем — туннель забывается без команд в NDMS.
    pub async fn delete(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let (me, id) = (self.clone(), id.clone());
        self.x.detached(async move { me.delete_body(&id).await }).await
    }

    pub(super) async fn delete_body(&self, id: &TunnelId) -> Result<(), TunnelError> {
        self.x.open()?;
        // Тот же отказ, что даст удаление записи, — на копии, до сноса.
        record::remove(&mut CoreData::clone(&self.x.w.store.get()), id).map_err(TunnelError::Record)?;
        // Второе удаление того же id, пока идёт первое, — записи для него уже нет: иначе
        // его `Delete` застал бы кончившуюся задачу и вернул `Closed`.
        if !lock(&self.x.deleting).insert(id.clone()) {
            return Err(TunnelError::Record(RecordError::NotFound(id.clone())));
        }
        let r = self.delete_steps(id).await;
        lock(&self.x.deleting).remove(id);
        r
    }

    async fn delete_steps(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let (tx, rx) = oneshot::channel();
        self.x.send(id, Event::Delete(tx))?;
        match rx.await.map_err(|_| TunnelError::Closed)? {
            // Задача после сноса кончилась; запись не удалилась (флеш) — новая задача, иначе
            // туннель остался бы без неё до рестарта ядра.
            Ok(()) => self.forget(id).await.inspect_err(|_| drop(self.x.add_task(id))),
            Err(Reason::Foreign(n)) => {
                kernel::leave(&self.x.w, id, &n).await.map_err(TunnelError::Failed)?;
                self.x.route_freed(id);
                self.forget(id).await
            }
            Err(r) => Err(TunnelError::Failed(r)),
        }
    }

    async fn forget(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let rid = id.clone();
        self.x.w.store.update(move |d| record::remove(d, &rid)).await?;
        // Брошенный отправитель кончает задачу (у `Foreign` она жива).
        if let Some(t) = lock(&self.x.tasks).as_mut() {
            t.remove(id);
        }
        self.x.w.checks.forget(id);
        Ok(())
    }

    /// Зависимость модуля `tunnel` (C1 ревью): включён и интерфейс поднят в NDMS
    /// (`admin_up`) по карте хуков; рукопожатие не читается.
    pub async fn is_up(&self, id: &TunnelId) -> bool {
        let Some(map) = self.map().await else { return false };
        self.x.w.store.get().tunnels.get(id).is_some_and(|t| t.enabled() && self.x.admin_up(t, &map))
    }

    /// Состояние — наблюдение на каждый вызов; карта — одна на вызов (финальное ревью I3).
    pub async fn list(&self) -> Vec<TunnelView> {
        let map = self.map().await;
        let snap = self.x.w.store.get();
        let mut out = Vec::with_capacity(snap.tunnels.len());
        for (id, t) in snap.tunnels.iter() {
            out.push(self.observed(id, t, map.as_deref()).await);
        }
        out
    }

    pub async fn view(&self, id: &TunnelId) -> Option<TunnelView> {
        let map = self.map().await;
        let snap = self.x.w.store.get();
        let t = snap.tunnels.get(id)?;
        Some(self.observed(id, t, map.as_deref()).await)
    }

    /// Карта наблюдения: `snapshot(MAX)` — её ведут хуки; `None` — NDMS не ответил.
    async fn map(&self) -> Option<Arc<BTreeMap<String, Iface>>> {
        self.x.w.ndms.ifaces().snapshot(Duration::MAX).await.ok()
    }

    async fn observed(&self, id: &TunnelId, t: &Tunnel, map: Option<&BTreeMap<String, Iface>>) -> TunnelView {
        let mem = self.x.mem(id);
        let observed = observe_on(&self.x.w, t, &mem, map).await;
        TunnelView { id: id.clone(), tunnel: t.clone(), observed, check: self.check(id, t) }
    }

    /// Состояние проверки. Его ведёт задача туннеля; правку она разбирает позже ответа на неё, а до первого
    /// запуска состояния нет вовсе — тогда настройки записи и «не идёт».
    fn check(&self, id: &TunnelId, t: &Tunnel) -> TunnelCheck {
        let counted = self.x.w.checks.view(id);
        shown(t, &self.check_settings().url, counted.as_ref().map(|(of, c)| (of, c.clone())))
    }

    /// Проверки всех туннелей (pingcheck B19) — по записям: NDMS не спрашивается.
    pub fn checks(&self) -> Vec<(TunnelId, TunnelCheck)> {
        self.x.w.store.get().tunnels.iter().map(|(id, t)| (id.clone(), self.check(id, t))).collect()
    }

    /// Журнал проверок: записи новее `after` и номер последней.
    pub fn check_log(&self, id: Option<&AnyTunnelId>, after: u64, last: usize) -> (Vec<LogEntry>, u64) {
        self.x.w.checks.log(id, after, last)
    }

    /// `None` — всех туннелей.
    pub fn clear_check_log(&self, id: Option<&AnyTunnelId>) {
        self.x.w.checks.clear(id);
    }

    /// Внеочередная проба туннеля, `None` — всех (pingcheck B20); итога не ждёт. Кого проверять, решает задача
    /// туннеля.
    pub fn check_now(&self, id: Option<&TunnelId>) -> Result<(), TunnelError> {
        self.x.open()?;
        let snap = self.x.w.store.get();
        if let Some(id) = id {
            snap.tunnels.get(id).ok_or_else(|| TunnelError::Record(RecordError::NotFound(id.clone())))?;
            return self.x.send(id, Event::CheckNow);
        }
        for (id, _) in snap.tunnels.iter() {
            // Удаляемому — нечего.
            let _ = self.x.send(id, Event::CheckNow);
        }
        Ok(())
    }

    /// «Связность» (pingcheck B21): разовая проба по общему адресу мимо счёта и журнала. `None` — туннель не
    /// работает.
    pub async fn connectivity(&self, id: &TunnelId) -> Result<Option<Outcome>, TunnelError> {
        let t = self.record(id)?;
        match ProbeSpec::of(&t, &CheckSettings::default(), &self.check_settings().url) {
            Some(spec) if self.is_up(id).await => Ok(Some(self.x.w.probe.run(spec).await)),
            _ => Ok(None),
        }
    }

    /// Система глазами туннелей — для диагностики: она только читает.
    pub(crate) fn world(&self) -> &World {
        &self.x.w
    }

    /// Растёт на каждом подъёме WAN. WAN, поднятый уже к старту ядра, не считается: повод тогда —
    /// сам старт.
    pub fn wan_ups(&self) -> watch::Receiver<u64> {
        self.x.wan_ups.subscribe()
    }

    /// Выходы в интернет; пусто — нет ни одного или список интерфейсов ещё не прочитан.
    pub fn wans(&self) -> watch::Receiver<Wans> {
        self.x.wans.subscribe()
    }

    /// Смещение пояса роутера — для «Обзора».
    pub async fn utc_offset(&self) -> Option<i64> {
        self.x.w.ndms.utc_offset().await
    }

    /// Выходы в интернет, какими их видит модель WAN (B26), с названиями: их спрашивает открытая форма.
    pub async fn wan_list(&self) -> Vec<WanEntry> {
        let map = self.x.w.ndms.ifaces().seen().await.ok();
        let wan = lock(&self.x.wan);
        wan.all()
            .map(|w| {
                let description = map.as_ref().and_then(|m| m.get(&w.id)).map(|i| i.description.as_str()).filter(|d| !d.is_empty());
                WanEntry { id: w.id.clone(), label: description.unwrap_or(&w.id).to_owned(), up: w.up }
            })
            .collect()
    }

    pub fn kmod(&self) -> KmodStatus {
        let k = &self.x.w.kmod;
        KmodStatus {
            loaded: k.loaded(),
            available: k.available(),
            loaded_version: k.loaded_version(),
            disk_version: k.disk_version(),
            restart_needed: k.restart_needed(),
        }
    }

    /// Q11: поднятые kernel-туннели останавливаются (намерение прежнее), модуль
    /// перезагружается, kernel-туннели получают `KmodLoaded`. Отказ остановки — модуль не
    /// трогается (остановленные поднимаются обратно): выгрузка под живым устройством не
    /// пройдёт, а туннель с отказом `KmodLoaded` не поднял бы (CARRY задачи 16).
    pub async fn kmod_reload(&self) -> Result<(), TunnelError> {
        let me = self.clone();
        self.x.detached(async move { me.kmod_reload_body().await }).await
    }

    async fn kmod_reload_body(&self) -> Result<(), TunnelError> {
        self.x.open()?;
        let map = self.x.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| TunnelError::Failed(Reason::Ndms(e.to_string())))?;
        let snap = self.x.w.store.get();
        let kernel: Vec<&TunnelId> = snap.tunnels.iter().filter(|(_, t)| t.backend() == Backend::Kernel).map(|(id, _)| id).collect();
        // От первого `Suspend` до цикла `KmodLoaded` возврата нет: иначе остановленные
        // остались бы без повода подняться.
        let mut replies = Vec::new();
        for id in kernel.iter().filter(|id| snap.tunnels.get(id).is_some_and(|t| self.x.admin_up(t, &map))) {
            let (tx, rx) = oneshot::channel();
            if self.x.send(id, Event::Suspend(tx)).is_ok() {
                replies.push(rx);
            }
        }
        let mut failed = None;
        for rx in replies {
            // Ответ брошен — задачи нет (запись удалена, остановка): останавливать нечего.
            if let Ok(Err(r)) = rx.await {
                failed.get_or_insert(r);
            }
        }
        let reloaded = match failed {
            Some(r) => Err(TunnelError::Failed(r)),
            None => self.x.w.kmod.reload(&*self.x.w.run).await.map_err(|e| TunnelError::Failed(Reason::NoModule(e.to_string()))),
        };
        // И при отказе: модуль мог остаться на месте — туннели поднимаются, если он есть.
        // Только kernel: у nativewg `KmodLoaded` — повод старта лежащего (ревью T6).
        for id in kernel {
            let _ = self.x.send(id, Event::KmodLoaded);
        }
        reloaded
    }

    /// B23: приём событий закрыт, идущие шаги дожидаются, задачи кончаются. Команд
    /// остановки нет, модуль не выгружается. Ожидание — не дольше `TUNNELS_STOP_BOUND`:
    /// шаг, ждущий NDMS (RCI до 30 с, очередь до 45 с), не должен съесть время сохранения
    /// до SIGKILL init-скрипта; незакончившиеся задачи и тела вызовов снимаются и
    /// перечисляются в строке W.
    pub async fn shutdown(self) {
        let deadline = Instant::now() + TUNNELS_STOP_BOUND;
        // Отправители бросаются сразу: задача не разбирает и уже стоящее в очереди.
        let tasks: Vec<_> = lock(&self.x.tasks)
            .take()
            .into_iter()
            .flat_map(BTreeMap::into_iter)
            .map(|(id, TaskHandle { mem, abort, .. })| (id, mem, abort))
            .collect();
        let _ = self.x.msgs.send(Msg::Stop);
        let _ = tokio::time::timeout_at(deadline, self.x.w.speed.cancel()).await;
        let jobs = lock(&self.x.jobs).take();
        let mut busy = Vec::new();
        if let Some((reader, main)) = jobs {
            // Читатель только перекладывает хуки — отменять его безопасно; брошенный
            // приёмник насос пропускает, карта ведётся дальше.
            reader.abort();
            let main_abort = main.abort_handle();
            if tokio::time::timeout_at(deadline, main).await.is_err() {
                main_abort.abort();
                busy.push("цикл супервизора".to_owned());
            }
        }
        // По границе — снятие: шаг, оставшийся жить, встал бы в очередь RCI за сохранением
        // и дошёл бы до NDMS после него (запрос брошенного вызывающего транспорт не шлёт).
        for (id, mut alive, abort) in tasks {
            // Отправитель `mem` живёт в задаче: его закрытие — конец задачи.
            if tokio::time::timeout_at(deadline, async { while alive.changed().await.is_ok() {} }).await.is_err() {
                abort.abort();
                busy.push(id.to_string());
            }
        }
        let bodies = std::mem::take(&mut *lock(&self.x.bodies));
        for (abort, mut alive) in bodies {
            if tokio::time::timeout_at(deadline, async { while alive.changed().await.is_ok() {} }).await.is_err() {
                abort.abort();
                busy.push("вызов API".to_owned());
            }
        }
        if !busy.is_empty() {
            crate::log::warn(format_args!(
                "остановка: не закончились за {TUNNELS_STOP_BOUND:?} и сняты — {}; сохранение их не ждёт",
                busy.join(", ")
            ));
        }
    }

    /// Тестовая точка синхронизации: цикл и все задачи разобрали пришедшее до неё.
    #[cfg(test)]
    pub(crate) async fn sync(&self) {
        let (tx, rx) = oneshot::channel();
        if self.x.msgs.send(Msg::Probe(tx)).is_ok() {
            let _ = rx.await;
        }
        let probes: Vec<oneshot::Receiver<()>> = lock(&self.x.tasks)
            .iter()
            .flat_map(|t| t.values())
            .map(|h| {
                let (tx, rx) = oneshot::channel();
                let _ = h.send(Event::Probe(tx));
                rx
            })
            .collect();
        for p in probes {
            let _ = p.await;
        }
        // Уведомления задач, ушедшие до их проб, опубликованы (проба цикла их разбирает).
        let (tx, rx) = oneshot::channel();
        if self.x.msgs.send(Msg::Probe(tx)).is_ok() {
            let _ = rx.await;
        }
    }
}
