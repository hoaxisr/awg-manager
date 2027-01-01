//! Операции над модулями через `Modules`.

use super::*;

impl Modules {
    /// Новая запись и владелец; годный модуль стартует. Имя занято — `Conflict`, после `shutdown`
    /// — `Closed`. Проверка «закрыт», запись и её очередь — под одним замком: `shutdown` либо
    /// увидит владельца, либо не даст ему появиться. `tap` шины берётся здесь, до возврата:
    /// события после него владелец не пропустит.
    pub fn adopt(&self, f: Found) -> Result<(), ActionError> {
        let Some(env) = &self.x.env else { return Err(ActionError::Closed) };
        let slot = Arc::new(Slot::new(f));
        {
            let mut r = self.x.reg.lock();
            if r.closed {
                return Err(ActionError::Closed);
            }
            let mut hands = lock(&self.x.hands);
            // Запись без владельца — из `spawn`: он её сейчас и получает.
            if let Some(old) = r.slots.get(slot.name())
                && hands.contains_key(slot.name())
            {
                return Err(ActionError::Conflict(old.state()));
            }
            hands.insert(slot.name().clone(), env.owner(&slot, &self.x.reg, None));
            r.slots.insert(slot.name().clone(), slot.clone());
        }
        slot.log_broken();
        env.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "added".to_owned() });
        Ok(())
    }

    pub fn manifest(&self, name: &str) -> Option<Arc<Manifest>> {
        self.x.reg.manifest(name)
    }

    /// Пути, доступные без входа (ADR-0024 п.4), — из манифестов модулей с годными файлами.
    pub fn public_paths(&self) -> Vec<String> {
        self.x.reg.slots().iter().filter_map(|s| s.found.installed()).flat_map(|i| i.manifest.public.iter().cloned()).collect()
    }

    /// Чьи `ui/` отдавать (`Ui::serve`): годные этому ядру (B2), по алфавиту; у стороннего — версия, не прочитана
    /// она — отдавать нечего. По манифесту, а не по состоянию: `outdated` владелец ставит позже.
    pub fn live_ui(&self) -> Vec<(ModuleName, Option<String>)> {
        let of = |s: &Arc<Slot>| match s.name().is_third_party() {
            true => Some((s.name().clone(), Some(s.found.version()?.to_owned()))),
            false => Some((s.name().clone(), None)),
        };
        let fits = |s: &&Arc<Slot>| match &s.found {
            Found::Ok(i) => i.manifest.compatible(crate::VERSION),
            Found::Broken(_) => true,
            Found::Foreign(_) => false,
        };
        self.x.reg.slots().iter().filter(fits).filter_map(of).collect()
    }

    /// pid процесса модуля, запущенного ядром; `None` — не запущен. Владелец снимает pid под
    /// тем же замком, что и подбирает процесс: повторно выданный номер опознание не пройдёт.
    /// Есть в реестре, и повреждённый тоже.
    pub fn has(&self, name: &ModuleName) -> bool {
        self.x.reg.slot(name.as_str()).is_some()
    }

    pub fn pid(&self, name: &str) -> Option<i32> {
        self.x.reg.slot(name).and_then(|s| lock(&s.sh).pid)
    }

    /// Все запущенные модули и их pid; у модуля своя группа процессов с этим номером.
    pub fn pids(&self) -> Vec<(ModuleName, i32)> {
        self.x.reg.slots().iter().filter_map(|s| Some((s.name().clone(), lock(&s.sh).pid?))).collect()
    }

    pub fn list(&self) -> Vec<ModuleInfo> {
        self.x
            .reg
            .slots()
            .iter()
            .map(|s| {
                let sh = lock(&s.sh);
                ModuleInfo {
                    name: s.name().clone(),
                    manifest: s.found.installed().map(|i| i.manifest.clone()),
                    version: s.found.version().map(str::to_owned),
                    source: s.found.installed().map_or(Source::Disk, |i| i.source),
                    state: sh.state,
                    reason: sh.reason.clone(),
                    waiting_for: sh.waiting_for.clone(),
                    stderr_tail: sh.tail.iter().cloned().collect(),
                    // Процесс при `startable` — только хук, брошенный вызвавшим.
                    startable: sh.startable && !sh.claimed && sh.pid.is_none(),
                    hookless: s.found.hookless(),
                    pages: s
                        .found
                        .installed()
                        // Вне каталога модулей (`serve --module`) раздача версию не найдёт.
                        .filter(|i| s.name().is_third_party() && i.source == Source::Disk && i.manifest.compatible(crate::VERSION))
                        .map(|i| i.dir.with_file_name(&i.manifest.version)),
                }
            })
            .collect()
    }

    pub fn state(&self, name: &str) -> Option<ModuleState> {
        self.x.reg.slot(name).map(|s| s.state())
    }

    /// Путь `mod-<имя>.sock`.
    pub fn sock(&self, name: &str) -> Option<PathBuf> {
        let s = self.x.reg.slot(name)?;
        Some(sock_path(&self.x.env.as_ref()?.paths.run, s.name()))
    }

    /// `AWGM_RUN_DIR` модуля; `None` — реестр без процессов (тесты).
    pub fn run_dir(&self, name: &ModuleName) -> Option<PathBuf> {
        Some(sup::run_path(&self.x.env.as_ref()?.paths, name))
    }

    /// Файл данных модуля; `None` — реестр без процессов (тесты).
    pub fn data_file(&self, name: &ModuleName) -> Option<PathBuf> {
        Some(data_path(&self.x.env.as_ref()?.paths.data, name))
    }

    pub(super) fn tx(&self, name: &str) -> Option<mpsc::UnboundedSender<Cmd>> {
        lock(&self.x.hands).iter().find(|(n, _)| n.as_str() == name).map(|(_, h)| h.tx.clone())
    }

    /// Команда владельцу и его ответ; владельца нет — остановлены, `Closed`.
    pub(super) async fn act(&self, name: &str, cmd: fn(oneshot::Sender<Result<(), ActionError>>) -> Cmd) -> Result<(), ActionError> {
        let Some(owner) = self.tx(name) else {
            return Err(if self.x.reg.slot(name).is_some() { ActionError::Closed } else { ActionError::NotFound });
        };
        let (tx, rx) = oneshot::channel();
        if owner.send(cmd(tx)).is_err() {
            return Err(ActionError::Closed);
        }
        rx.await.unwrap_or(Err(ActionError::Closed))
    }

    /// «Запустить»: `stopped`/`failed`, ожидание по `/blocked`. Ожидание `requires.modules` —
    /// `Conflict` (П16).
    pub async fn start(&self, name: &str) -> Result<(), ActionError> {
        self.act(name, Cmd::Start).await
    }

    /// «Остановить»: из `starting`, `running`, `waiting`; возврат — когда процесса уже нет.
    /// Перезапуск ядра остановку не помнит.
    pub async fn stop(&self, name: &str) -> Result<(), ActionError> {
        self.act(name, Cmd::Stop).await
    }

    /// Не откажет ли `reset`: спрашивают до шагов на роутере — в отказанном сбросе меняться нечему.
    pub async fn resettable(&self, name: &str) -> Result<(), ActionError> {
        self.act(name, Cmd::Resettable).await
    }

    /// «Сбросить настройки модуля»: только без процесса; удаляет `<имя>.json`, состояние не
    /// меняется.
    pub async fn reset(&self, name: &str) -> Result<(), ActionError> {
        self.act(name, Cmd::Reset).await
    }

    /// Остановить и занять: пока `Claim` жив, модуль не запускают ни «Запустить», ни событие, и
    /// настройки не сбрасывают. Ответ — когда процесса нет. Занят уже — `Conflict`; процесс прежнего
    /// ядра не снялся — `Prior`, не проверить его — `Io`; после `shutdown` — `Closed`. Отмена:
    /// начатая остановка доводится до конца, модуль свободен и остаётся `stopped`.
    pub async fn claim(&self, name: &str) -> Result<Claim, ActionError> {
        let claim = {
            let r = self.x.reg.lock();
            let slot = r.slots.values().find(|s| s.name().as_str() == name).ok_or(ActionError::NotFound)?;
            if r.closed {
                return Err(ActionError::Closed);
            }
            let mut sh = lock(&slot.sh);
            if sh.claimed {
                return Err(ActionError::Conflict(sh.state));
            }
            sh.claimed = true;
            // До ожидания: брошенное будущее отпускает модуль само.
            Claim { m: self.clone(), slot: slot.clone(), retired: false }
        };
        self.act(name, Cmd::Claim).await?;
        // Остановка ядра, начатая за время ожидания: дальше занявшему делать нечего.
        if self.x.reg.lock().closed { Err(ActionError::Closed) } else { Ok(claim) }
    }

    /// Остановка всех модулей одновременно; ожидание зависимостей и запуск по событию
    /// прекращаются, новых модулей нет (`adopt` — `Closed`). Команда уходит владельцам в момент
    /// вызова, ожидание — в возвращённом будущем: вызвавший до закрытия шины знает, что
    /// `Shutdown` в очереди раньше любого выхода модуля, вызванного концом потока событий.
    pub fn shutdown(self) -> impl Future<Output = ()> {
        let hands = {
            let mut r = self.x.reg.lock();
            r.closed = true;
            std::mem::take(&mut *lock(&self.x.hands))
        };
        for h in hands.values() {
            let _ = h.tx.send(Cmd::Shutdown);
        }
        async move {
            for h in hands.into_values() {
                let _ = h.task.await;
            }
        }
    }

    /// `POST /ready`: версия модуля — версия ядра (выпуск один), у стороннего сверяется номер
    /// контракта (Q11); переход `starting → running` сделан к возврату.
    pub async fn ready(&self, name: &ModuleName, version: &str, contract: u32) -> Result<(), ReadyError> {
        let fits = if name.is_third_party() { contract == CONTRACT } else { version == crate::VERSION };
        if !fits {
            return Err(ReadyError::VersionMismatch);
        }
        let Some(tx) = self.tx(name.as_str()) else { return Ok(()) };
        let (ack, done) = oneshot::channel();
        if tx.send(Cmd::Ready(ack)).is_ok() {
            let _ = done.await;
        }
        Ok(())
    }

    /// `POST /blocked`: ожидание зависимости регистрируется сейчас (П7) и сделано к возврату:
    /// модуль выходит с 69 сразу после 204, и выход не должен обогнать регистрацию.
    /// Состояние зависимости читает владелец.
    pub async fn blocked(&self, name: &ModuleName, dep: Dep) {
        let Some(tx) = self.tx(name.as_str()) else { return };
        let (ack, done) = oneshot::channel();
        if tx.send(Cmd::Blocked(dep, ack)).is_ok() {
            let _ = done.await;
        }
    }

    /// Владельцы разобрали всё, что пришло до вызова, включая проверки туннелей в полёте.
    #[cfg(test)]
    pub(crate) async fn sync(&self) {
        let txs: Vec<_> = lock(&self.x.hands).values().map(|h| h.tx.clone()).collect();
        for tx in txs {
            let (ack, done) = oneshot::channel();
            if tx.send(Cmd::Sync(ack)).is_ok() {
                let _ = done.await;
            }
        }
    }

    /// Владелец `name` не берёт событий, пока отправитель не отпущен (или брошен).
    #[cfg(test)]
    pub(crate) fn hold(&self, name: &str) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx(name).unwrap().send(Cmd::Hold(rx));
        tx
    }

    /// Реестр, чей владелец не кончается: процесс модуля пережил SIGKILL (завис в ядре ОС).
    #[cfg(test)]
    pub(crate) fn stuck() -> Modules {
        let m = Modules::fixed(Vec::new());
        let hand = Hand { tx: mpsc::unbounded_channel().0, task: tokio::spawn(std::future::pending()) };
        lock(&m.x.hands).insert("stuck".parse().unwrap(), hand);
        m
    }

    /// Реестр без процессов: манифесты и заданные pid. Тесты `coresock_*`.
    #[cfg(test)]
    pub(crate) fn fixed(mods: Vec<(Installed, Option<i32>)>) -> Modules {
        let (installed, pids): (Vec<_>, Vec<_>) = mods.into_iter().map(|(i, pid)| { let n = i.manifest.name.clone(); (i, (n, pid)) }).unzip();
        let reg = Registry::of(installed);
        for (name, pid) in pids {
            lock(&reg.slot(name.as_str()).unwrap().sh).pid = pid;
        }
        Modules { x: Arc::new(Inner { reg, hands: Mutex::default(), env: None }) }
    }
}
