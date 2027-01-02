//! Операции установщика, которые вызывает панель.

use super::*;

impl Installer {
    /// Установка, обновление или переустановка модуля каталога. Место смотрится здесь — ради
    /// ответа — и ещё раз перед каждым скачиванием: зависимость могла его занять. Сторонний, который
    /// есть в реестре, — `probe` по его же ссылке (Q15).
    pub async fn install(&self, name: &str) -> Result<(), Refused> {
        let x = &self.0;
        let list = x.modules.list();
        #[cfg(feature = "dev")]
        if list.iter().any(|m| m.name.as_str() == name && m.source == Source::Flag) {
            return Err(FLAG);
        }
        if let Some(m) = list.iter().find(|m| m.name.as_str() == name && m.name.is_third_party()) {
            let (root, m, name) = (x.root.clone(), m.clone(), m.name.clone());
            let url = spawn_blocking(move || link(&root, &m)).await.ok().flatten().ok_or(Refused::NoOrigin)?;
            return self.look(url, Some(name));
        }
        let c = self.listing().catalog;
        let name = &c.get(name).ok_or(Refused::NotFound)?.name;
        let todo = plan(&c, &list, std::slice::from_ref(name));
        vacant(&c, &list, &todo, |_| false)?;
        let todo = todo.into_iter().map(|n| Ok((offer(&c, &n)?.1.clone(), n)));
        let todo: Vec<_> = todo.collect::<Result<_, Refused>>()?;
        let (space, root) = (x.space, x.root.clone());
        let fits = spawn_blocking(move || todo.iter().try_for_each(|(a, n)| fit(space, &root, n, a).map(drop))).await;
        let hand = lock(&x.hand);
        let Some(h) = &*hand else { return Err(Refused::Closed) };
        let mut v = lock(&x.view);
        if v.operation.is_some() {
            return Err(Refused::Busy);
        }
        // Есть неподтверждённое — операция сначала удалит его, а место смотрит сама (В2).
        if let Ok(Err((need, have))) = fits
            && v.pending.is_none()
        {
            return Err(Refused::NoSpace { need, have });
        }
        v.begin(name, "install");
        // Приёмник жив, пока отправитель в `hand`; о начале панели скажет сама операция.
        let _ = h.tx.send(Op::Install(name.clone(), c.clone()));
        Ok(())
    }

    /// Проверки — в ответе, операция — в задаче. Имя ищется только в реестре: диск не читается.
    pub async fn uninstall(&self, name: &str, settings: Settings, force: bool) -> Result<(), Refused> {
        let x = &self.0;
        let list = x.modules.list();
        let m = list.iter().find(|m| m.name.as_str() == name).ok_or(Refused::NotFound)?;
        #[cfg(feature = "dev")]
        if m.source == Source::Flag {
            return Err(FLAG);
        }
        {
            let hand = lock(&x.hand);
            let Some(h) = &*hand else { return Err(Refused::Closed) };
            let mut v = lock(&x.view);
            if v.operation.is_some() {
                return Err(Refused::Busy);
            }
            let dependents: Vec<ModuleName> = list.iter().filter(|o| needs(o, &m.name)).map(|o| o.name.clone()).collect();
            if !dependents.is_empty() {
                return Err(Refused::Dependents(dependents));
            }
            v.begin(&m.name, "uninstall");
            // Приёмник жив, пока отправитель в `hand`.
            let _ = h.tx.send(Op::Uninstall { name: m.name.clone(), settings, force });
        }
        x.bus.publish(changed("uninstall"));
        Ok(())
    }

    /// Скачать и показать сторонний модуль (Q13); прежний неподтверждённый забыт.
    pub async fn probe(&self, url: &str) -> Result<(), Refused> {
        self.look(url.to_owned(), None)
    }

    fn look(&self, url: String, name: Option<ModuleName>) -> Result<(), Refused> {
        if !url_ok(&url) {
            return Err(Refused::BadUrl);
        }
        self.begin(|v, h| {
            if let Some(n) = &name {
                v.errors.remove(n);
            }
            (v.operation, v.pending, v.probe_error) = (Some((name.clone(), "probe")), None, None);
            let (tx, stop) = watch::channel(());
            h.probe = Some(tx);
            Ok(Op::Probe { source: ProbeSource::Url(url), name, stop })
        })
    }

    /// Установить показанное; `sha256` — тот, что видел пользователь, `old` — движок, который он согласился
    /// заменить.
    pub async fn confirm(&self, sha256: &str, old: Option<&ModuleName>) -> Result<(), Refused> {
        self.begin(|v, _| {
            let p = v.pending.as_ref().ok_or(Refused::NotFound)?;
            if p.sha256 != sha256 {
                return Err(Refused::Conflict("скачан другой архив: проверьте компонент ещё раз"));
            }
            if p.same {
                return Err(Refused::Conflict("обновлений нет: этот архив уже установлен"));
            }
            let list = self.0.modules.list();
            #[cfg(feature = "dev")]
            if list.iter().any(|m| (m.name == p.manifest.name || Some(&m.name) == old) && m.source == Source::Flag) {
                return Err(FLAG);
            }
            may_replace(&self.listing().catalog, &list, &p.manifest, old)?;
            let p = p.clone();
            v.pending = None;
            v.begin(&p.manifest.name, "install");
            v.title = Some(p.manifest.title.clone());
            Ok(Op::Confirm(p, old.cloned()))
        })
    }

    /// Стереть только отказ загрузки или установки стороннего («Скрыть»). Скачанное и идущую загрузку не
    /// трогает: их могли начать с другого устройства, пока плашка отказа ещё на экране.
    pub fn dismiss(&self) {
        if lock(&self.0.view).probe_error.take().is_some() {
            self.0.bus.publish(changed("dismissed"));
        }
    }

    /// Отказаться от показанного, от идущей загрузки и от их отказа; отказываться не от чего — успех. Загрузку
    /// снимает и ждёт её конца: чужой сервер держал бы операцию до `FETCH_BOUND`. Файлы стирает
    /// задача после идущей операции.
    pub async fn cancel(&self) {
        self.dismiss();
        let x = &self.0;
        let (tx, done) = oneshot::channel();
        let (probing, uploading) = {
            let mut hand = lock(&x.hand);
            let Some(h) = &mut *hand else { return };
            let mut v = lock(&x.view);
            let probing = v.operation.as_ref().is_some_and(|(_, kind)| *kind == "probe");
            if v.pending.take().is_none() && !probing {
                return;
            }
            h.probe = None;
            // `Reserved` другой операции загрузка не касается.
            let uploading = if probing { h.reserved.take() } else { None };
            let _ = h.tx.send(Op::Cancel(tx));
            (probing, uploading)
        };
        x.bus.publish(changed("cancelled"));
        if let Some(u) = uploading {
            let _ = u.await;
        }
        if probing {
            let _ = done.await;
        }
    }

    /// Применить набор одной операцией (П2–П5); возврат — её номер. Отказ до начала — целиком: ни один шаг
    /// не сделан.
    pub async fn apply(&self, install: &[String], uninstall: &[Removal]) -> Result<u64, Refused> {
        let x = &self.0;
        let catalog = self.listing().catalog;
        let todo = self.todo(&catalog, install, uninstall)?;
        let (space, root, c) = (x.space, x.root.clone(), catalog.clone());
        let held = self.view().pending.map_or(0, |p| p.unpacked_size);
        let lack = spawn_blocking(move || short(space, &root, &c, &todo, held)).await;
        let mut id = 0;
        self.begin(|v, h| {
            // Пока читался диск, другая операция могла начаться и кончиться: набор — по нынешнему реестру.
            let todo = self.todo(&catalog, install, uninstall)?;
            if let Ok(Some((need, have))) = lack {
                return Err(Refused::NoSpace { need, have });
            }
            v.errors.clear();
            v.steps = todo.iter().map(|(n, gone)| Step { name: n.clone(), kind: kind(*gone), state: StepState::Pending }).collect();
            v.operation = todo.first().map(|(n, gone)| (Some(n.clone()), kind(*gone)));
            v.cancellable = true;
            id = v.id;
            let (tx, stop) = watch::channel(());
            h.apply = Some(tx);
            Ok(Op::Apply { todo, catalog, stop })
        })?;
        x.bus.publish(changed("apply"));
        Ok(id)
    }

    /// Прервать набор (П6): скачивание снято, неначатые шаги не начинаются, сделанное остаётся; удаление и
    /// замена файлов доходят до конца. Возврат сразу; о конце операции — `finished`. `id` — номер набора:
    /// опоздавшая отмена не прерывает следующий. Уже прерван — успех.
    pub fn abort(&self, id: u64) -> Result<(), Refused> {
        {
            let mut hand = lock(&self.0.hand);
            let Some(h) = &mut *hand else { return Err(Refused::Closed) };
            let mut v = lock(&self.0.view);
            if v.operation.is_none() {
                return Err(Refused::NotFound);
            }
            if v.id != id {
                return Err(Refused::Conflict("та операция уже кончилась, идёт другая"));
            }
            if v.steps.is_empty() {
                return Err(Refused::Conflict("эту операцию прервать нельзя"));
            }
            if !v.cancellable {
                return Ok(());
            }
            v.cancellable = false;
            h.apply = None;
        }
        log::info("набор компонентов прерван");
        self.0.bus.publish(changed("aborted"));
        Ok(())
    }

    /// Проверенный набор по порядку исполнения (П3). Имена ищутся только в каталоге и в реестре: диск не
    /// читается.
    fn todo(&self, c: &Catalog, install: &[String], uninstall: &[Removal]) -> Result<Vec<Todo>, Refused> {
        let list = self.0.modules.list();
        let mut names = BTreeSet::new();
        if !install.iter().chain(uninstall.iter().map(|r| &r.name)).all(|n| names.insert(n.as_str())) {
            return Err(Refused::Invalid("компонент назван дважды"));
        }
        if names.is_empty() {
            return Err(Refused::Invalid("набор пуст: нечего ни ставить, ни снимать"));
        }
        #[cfg(feature = "dev")]
        if list.iter().any(|m| m.source == Source::Flag && names.contains(m.name.as_str())) {
            return Err(FLAG);
        }
        let at = |n: &str| list.iter().find(|m| m.name.as_str() == n);
        let mut roots = Vec::new();
        for n in install {
            let e = c.get(n).ok_or_else(|| Refused::Unknown(n.clone()))?;
            if at(n).is_some() {
                return Err(Refused::Installed(e.name.clone()));
            }
            roots.push(e.name.clone());
        }
        let gone: Vec<ModuleInfo> = uninstall.iter().map(|r| at(&r.name).cloned().ok_or_else(|| Refused::Unknown(r.name.clone()))).collect::<Result<_, _>>()?;
        let going = |n: &ModuleName| gone.iter().any(|m| m.name == *n);
        let stay: Vec<ModuleName> = list.iter().filter(|o| !going(&o.name) && gone.iter().any(|m| needs(o, &m.name))).map(|o| o.name.clone()).collect();
        if !stay.is_empty() {
            return Err(Refused::Dependents(stay));
        }
        // Снимаемый сам никого не держит: называется тот, кому нужен первый снимаемый на пути.
        for by in c.order(&roots).into_iter().filter(|n| !going(n)) {
            if let Some(n) = c.get(by.as_str()).and_then(|e| e.requires.iter().find(|n| going(n))) {
                return Err(Refused::Needed { name: n.clone(), by });
            }
        }
        let put = plan(c, &list, &roots);
        vacant(c, &list, &put, going)?;
        let settings = |n: &ModuleName| uninstall.iter().find(|r| r.name == n.as_str()).map(|r| r.settings);
        let mut todo: Vec<Todo> = dependents_first(gone).into_iter().map(|m| (m.name.clone(), settings(&m.name))).collect();
        for n in put {
            offer(c, &n).map_err(|e| if e == Refused::NotFound { Refused::Unknown(n.to_string()) } else { e })?;
            todo.push((n, None));
        }
        Ok(todo)
    }

    /// Принять операцию, если нет другой (B5). О её начале панели скажет она сама.
    fn begin(&self, op: impl FnOnce(&mut View, &mut Hand) -> Result<Op, Refused>) -> Result<(), Refused> {
        self.claim(|v, h| {
            // Приёмник жив, пока отправитель в `hand`.
            let op = op(v, h)?;
            let _ = h.tx.send(op);
            Ok(())
        })
    }

    /// `take` — при свободном слоте и под замком.
    pub(super) fn claim<T>(&self, take: impl FnOnce(&mut View, &mut Hand) -> Result<T, Refused>) -> Result<T, Refused> {
        let mut hand = lock(&self.0.hand);
        let Some(h) = &mut *hand else { return Err(Refused::Closed) };
        let mut v = lock(&self.0.view);
        if v.operation.is_some() {
            return Err(Refused::Busy);
        }
        take(&mut v, h)
    }

    /// «Обновить все» (B18): и годные, чья версия старше каталога. Идёт операция — заявка запоминается, одна
    /// на все поводы за это время (П15).
    pub fn update(&self) {
        self.0.want.send_modify(|n| *n += 1);
    }

    pub fn view(&self) -> View {
        lock(&self.0.view).clone()
    }

    /// Поставит ли `m` новую версию «Обновить все» — то же, что `update` каталога. Диск — только ради версии, которую
    /// не назвал манифест (`behind`).
    pub async fn behind(&self, c: &Arc<Catalog>, m: &ModuleInfo) -> bool {
        let root = &self.0.root;
        if m.version.is_some() {
            return behind(c, root, m, true);
        }
        let (c, root, m) = (c.clone(), root.clone(), m.clone());
        spawn_blocking(move || behind(&c, &root, &m, true)).await.unwrap_or_default()
    }

    /// Читает диск при каждом вызове: файлов у модуля десятки, кэша нет.
    pub async fn usage(&self, c: Arc<Catalog>) -> Usage {
        let x = &self.0;
        let mods: Vec<_> = x.modules.list().into_iter().filter(|m| m.source == Source::Disk).collect();
        let (space, root) = (x.space, x.root.clone());
        let read = move || {
            let free = space(&root);
            let ubifs = free.is_some_and(|(_, u)| u);
            let bytes = |n: &ModuleName| disk::current_dir(&root.join(n.as_str())).map_or((0, 0), |d| (disk::occupied(&d, ubifs), disk::freed(&d, ubifs)));
            let unlinked = mods.iter().filter(|m| m.name.is_third_party() && link(&root, m).is_none()).map(|m| m.name.clone()).collect();
            let updates = mods.iter().filter(|m| behind(&c, &root, m, true)).map(|m| m.name.clone()).collect();
            let light = c.modules.iter().filter_map(|e| {
                let a = e.archives.get(disk::ARCH)?;
                let n = download_size(space, &root, &e.name, a);
                (n != a.size).then(|| (e.name.clone(), n))
            });
            Usage { free: free.map(|(n, _)| n), ubifs, updates, unlinked, light: light.collect(), installed: mods.into_iter().map(|m| (m.name.clone(), bytes(&m.name))).collect() }
        };
        spawn_blocking(read).await.unwrap_or_default()
    }

    /// Список компонентов сейчас; ответ и операция берут его раз.
    pub fn listing(&self) -> Listing {
        self.0.listing.borrow().clone()
    }

    /// Новых операций нет с момента вызова, идущее скачивание снято; будущее ждёт конца начатой.
    /// Её хук прерывает остановка модулей, поэтому `Modules::shutdown` вызывают, не дожидаясь этого
    /// будущего.
    pub fn shutdown(self) -> impl Future<Output = ()> {
        let left = lock(&self.0.hand).take().map(|h| (h.task, h.reserved));
        async move {
            let Some((task, reserved)) = left else { return };
            let _ = task.await;
            if let Some(gone) = reserved {
                let _ = gone.await;
            }
        }
    }

    /// Без задачи: список для чтения, операции — `Closed`.
    #[cfg(test)]
    pub(crate) fn idle(listing: Listing) -> Installer {
        let (modules, bus) = (Modules::fixed(Vec::new()), Bus::new("idle".into()));
        let (listing, root) = (watch::channel(listing).1, PathBuf::new());
        Installer(Arc::new(Inner { modules, bus, listing, root, space: |_| None, want: watch::channel(0).0, view: Arc::default(), hand: Mutex::new(None) }))
    }
}
