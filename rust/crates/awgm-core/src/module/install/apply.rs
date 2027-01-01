//! Ход установки, обновления и apply.

use super::*;

/// Проверенный каталог `new` — на место: модуль остановлен и занят, затем файлы (В7).
pub(super) async fn settle(ctx: &Ctx, m: &Manifest, new: PathBuf, claim: &mut Option<Claim>) -> Result<(), OpError> {
    let name = &m.name;
    progress(&ctx.bus, Some(name), "start", 0, 0);
    if claim.is_none() {
        *claim = hold(ctx, name).await?;
    }
    // Право на группу, которой новая версия не объявляет, держать нечем. До файлов: не стёрлось —
    // прежняя версия цела.
    if ctx.exclusive.holds_other(name, m.exclusive.as_ref().map(|x| x.group.as_str())) {
        ctx.exclusive.forget(name).await.map_err(|e| OpError::new(Code::Internal, e.text()))?;
    }
    let (modules, n, version) = (ctx.cfg.modules.clone(), name.clone(), m.version.clone());
    files(move || disk::place(&modules, &n, &version, &new)).await?;
    // Заявки версии без права отзываются сразу, до её запуска.
    // `forget`, не `purge`: тот снял бы и доступ с интерфейса — его право другое.
    if Granted::<grant::Ports>::from_manifest(m).is_none()
        && let Err(left) = ctx.ports.forget(name).await
    {
        log::warn(format_args!("модуль {name}: порты не закрыты: {}", escape(&OpError::from(port_refused(left)).message)));
        // Порт модулю без права открыт не будет: заявки закрываются, строки снимет сверка.
        if let Err(e) = ctx.ports.shut(name).await {
            log::error(format_args!("модуль {name}: {}", escape(&e)));
        }
    }
    if Granted::<grant::Publications>::from_manifest(m).is_none()
        && let Err(left) = ctx.publications.purge(Some(name)).await
    {
        log::warn(format_args!("модуль {name}: записи публикаций не сняты: {}", escape(&unremoved(left).message)));
        // Вход таким заявкам служить не должен: они стираются, записи снимет следующее сведение.
        if let Err(e) = ctx.publications.shut(name).await {
            log::error(format_args!("модуль {name}: {}", escape(&e)));
        }
    }
    Ok(())
}

/// Установить или переустановить один модуль и запустить его (B12). Файл данных и право на группу
/// не трогаются (B13). После отказа занятый модуль получает запись по тому, что осталось на диске:
/// прежняя версия цела — работает снова, срезана — «файлы повреждены» или `outdated` (П9).
async fn install(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, stop: &mut watch::Receiver<()>) -> Result<(), OpError> {
    put(ctx, view, name, None, stop).await
}

/// `install`; `ready` — уже скачан, осталось поставить.
async fn put(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, ready: Option<Fetched>, stop: &mut watch::Receiver<()>) -> Result<(), OpError> {
    let mut claim = None;
    let res = match ready {
        Some((m, new)) => settle(ctx, &m, new, &mut claim).await,
        None => lay(ctx, view, name, stop, &mut claim).await,
    };
    finish(ctx, name, res, claim).await
}

/// Запись реестра — по тому, что вышло из установки (`res`) и что теперь на диске.
async fn finish(ctx: &Ctx, name: &ModuleName, res: Result<(), OpError>, claim: Option<Claim>) -> Result<(), OpError> {
    let (home, n, known) = (ctx.cfg.modules.join(name.as_str()), name.clone(), res.is_ok() || claim.is_some());
    let found = files(move || {
        disk::discard(&home);
        Ok(known.then(|| disk::inspect(&home, n, std::fs::read_link(home.join("current")))))
    });
    let put = match (found.await?, claim) {
        (Some(f), Some(c)) => c.replace(f).await,
        (Some(f), None) => ctx.modules.adopt(f),
        (None, _) => Ok(()),
    };
    match put {
        // Ядро останавливается: файлы на месте, модуль запустит следующий старт.
        Ok(()) | Err(ActionError::Closed) => {}
        Err(e) => return Err(action_error(name.as_str(), e).into()),
    }
    res?;
    log::info(format_args!("модуль {name} установлен"));
    ctx.bus.publish(changed("installed"));
    Ok(())
}

/// Скачать сторонний архив в `.staging` и разобрать (Q13): ничего не запущено и не установлено.
/// Места заранее не считает — размер неизвестен; `ENOSPC` работающего не касается (В3), а запас (B9)
/// сверяется после загрузки. Отказ называет имя из манифеста, если оно прочитано, и `.staging` не
/// оставляет. `stop` закрыт — ядро останавливается или загрузку отменили.
pub(super) async fn probe(ctx: &Ctx, from: ProbeSource, name: Option<&ModuleName>, stop: &mut watch::Receiver<()>) -> Result<Pending, ThirdFailure> {
    let res = stage(ctx, from, name, stop).await;
    if res.is_err() {
        unstage(ctx).await;
    }
    res
}

async fn stage(ctx: &Ctx, from: ProbeSource, name: Option<&ModuleName>, stop: &mut watch::Receiver<()>) -> Result<Pending, ThirdFailure> {
    let read = |name, title, error| ThirdFailure { kind: "probe", name, title, error };
    let anon = |e| read(None, None, e);
    let (modules, staging) = (ctx.cfg.modules.clone(), ctx.cfg.modules.join(disk::STAGING));
    let (fetch_src, url, temp) = match from {
        ProbeSource::Url(u) => (source(&u), Some(u), None),
        ProbeSource::File(f) => (fetch::Source::File(f.path().to_path_buf()), None, Some(f)),
    };
    let interface = route(ctx, &fetch_src).await.map_err(anon)?;
    let req = fetch::Request {
        source: fetch_src,
        archive: staging.join("archive"),
        dir: staging.join("tree"),
        sha256: None,
        size: None,
        max_archive: THIRD_ARCHIVE_MAX,
        max_unpacked: THIRD_UNPACKED_MAX,
        interface,
        dns: None,
    };
    // Прежнее неподтверждённое.
    files(move || disk::try_remove(&staging).and_then(|()| disk::make_home(&modules, &staging))).await.map_err(anon)?;
    let done = download(ctx, name, &req, stop).await;
    // Загруженный локальный архив больше не нужен: удаляем до проверки запаса места (В3, B9).
    if let Some(f) = temp {
        let _ = spawn_blocking(move || drop(f)).await;
    }
    let Some(Progress::Done { sha256, archive, unpacked }) = done.map_err(anon)? else {
        return Err(anon(OpError::new(Code::Internal, "awgm-fetch: нет строки done".to_owned())));
    };
    let m = files(move || Ok(disk::accept(&req.dir, None, disk::ARCH))).await.map_err(anon)?;
    // В причине — текст из манифеста: длина ограничена, как у строк помощника.
    let manifest = m.map_err(|u| read(u.name, u.title, OpError::new(u.code, sup::text(u.why.into_bytes()))))?;
    let (space, modules) = (ctx.cfg.space, ctx.cfg.modules.clone());
    if let Some((free, ubifs)) = files(move || Ok(space(&modules))).await.map_err(anon)?
        && free < disk::SPACE_RESERVE
    {
        let need = disk::need(archive, unpacked, ubifs);
        // Распакованное освободится вместе с отказом; архив уже удалён, его место — в `free`.
        return Err(read(Some(manifest.name), Some(manifest.title), no_space(need, need - archive - (disk::SPACE_RESERVE - free)).into()));
    }
    let now = ctx.modules.list().into_iter().find(|m| m.name == manifest.name);
    let from = match &now {
        Some(m) => origin(&ctx.cfg.modules, &m.name).await,
        None => None,
    };
    // Повреждённый ставится заново и из того же архива (B14).
    let same = now.as_ref().is_some_and(|m| !m.broken()) && from.as_ref().is_some_and(|o| o.sha256 == sha256);
    let (installed, from) = (now.and_then(|m| m.version), from.and_then(|o| o.url));
    Ok(Pending { manifest: Arc::new(manifest), url, sha256, size: archive, unpacked_size: unpacked, installed, from, same })
}

/// Ссылка для «Обновить» у установленного стороннего. `None` — ставили из файла, `origin.json` не
/// читается или файлы повреждены. Блокирующее.
pub(super) fn link(modules: &Path, m: &ModuleInfo) -> Option<String> {
    (!m.broken()).then(|| disk::origin(&modules.join(m.name.as_str()).join("current")))??.url
}

/// Откуда взят установленный модуль. `name` — из реестра, не из запроса.
pub(super) async fn origin(modules: &Path, name: &ModuleName) -> Option<disk::Origin> {
    let dir = modules.join(name.as_str()).join("current");
    spawn_blocking(move || disk::origin(&dir)).await.ok().flatten()
}

pub(super) async fn unstage(ctx: &Ctx) {
    let staging = ctx.cfg.modules.join(disk::STAGING);
    let _ = spawn_blocking(move || disk::remove(&staging)).await;
}

/// Поставить показанное (Q13), сняв раньше прежний движок `old`. Место не смотрится: файлы уже на диске.
/// Чем бы ни кончилось, `.staging` нет.
pub(super) async fn confirm(ctx: &Ctx, view: &Mutex<View>, p: Pending, old: Option<&ModuleName>, core: &watch::Receiver<()>) -> Result<(), OpError> {
    let mut claim = None;
    let m = p.manifest.clone();
    let res = lay_pending(ctx, view, p, old, core, &mut claim).await;
    let res = finish(ctx, &m.name, res, claim).await;
    unstage(ctx).await;
    res
}

async fn lay_pending(ctx: &Ctx, view: &Mutex<View>, p: Pending, old: Option<&ModuleName>, core: &watch::Receiver<()>, claim: &mut Option<Claim>) -> Result<(), OpError> {
    let (modules, home) = (ctx.cfg.modules.clone(), ctx.cfg.modules.join(p.manifest.name.as_str()));
    let tree = modules.join(disk::STAGING).join("tree");
    let (new, origin) = (tree.clone(), disk::Origin { url: p.url, sha256: p.sha256 });
    files(move || {
        disk::check_layout(&home)?;
        disk::discard(&home);
        disk::write_origin(&tree, &origin)?;
        disk::make_home(&modules, &home)
    })
    .await?;
    if let Some(old) = old {
        give_way(ctx, view, old, &p.manifest, core).await?;
    }
    settle(ctx, &p.manifest, new, claim).await
}

/// `root` и то, чего ему не хватает (B11). Отказ останавливает цепочку, поставленное остаётся;
/// отказ — под именем того модуля, на котором встали.
pub(super) async fn install_all(ctx: &Ctx, view: &Mutex<View>, root: &ModuleName, stop: &mut watch::Receiver<()>) -> Result<(), (ModuleName, OpError)> {
    for name in plan(&ctx.cfg.catalog, &ctx.modules.list(), std::slice::from_ref(root)) {
        lock(view).begin(&name, "install");
        ctx.bus.publish(changed("install"));
        install(ctx, view, &name, stop).await.map_err(|e| (name, e))?;
    }
    Ok(())
}

/// Проход обновления (B18): каждому модулю — одна попытка. Отказ держит только тех, кому модуль
/// нужен, и лежит под его именем. Ядро останавливается — следующий модуль не начинается, а
/// прерванный — не отказ: своё доделает следующий старт.
pub(super) async fn update_all(ctx: &Ctx, view: &Mutex<View>, todo: Vec<ModuleName>, stop: &mut watch::Receiver<()>) {
    let mut failed = Vec::new();
    for name in todo {
        if stop.has_changed().is_err() {
            return;
        }
        if ctx.cfg.catalog.get(name.as_str()).is_some_and(|e| e.requires.iter().any(|n| failed.contains(n))) {
            failed.push(name);
            continue;
        }
        lock(view).begin(&name, "install");
        ctx.bus.publish(changed("install"));
        match install(ctx, view, &name, stop).await {
            Ok(()) => {}
            // `Closed`: другого источника у этого кода здесь нет.
            Err(e) if e.code == Code::Unavailable => return,
            Err(e) => {
                fail(view, None, "обновление", name.clone(), e);
                failed.push(name);
            }
        }
    }
}

/// Набор (П3, П5): каждому шагу — одна попытка, отказ держит только тех, кому модуль нужен. Отказы — только
/// этого набора: принятие стёрло прежние. `own` закрыт (набор прервали или ядро останавливается) — следующий
/// шаг не начинается, а прерванное скачивание — не отказ. `core` закрывает только остановка ядра: удаление
/// отмена не прерывает, и его отказ после неё — отказ (П6). Замена движка: новый скачивается до удаления
/// прежнего, а скачанный встаёт на освобождённое место и после отмены.
pub(super) async fn apply_all(ctx: &Ctx, view: &Mutex<View>, todo: Vec<Todo>, own: &mut watch::Receiver<()>, core: &watch::Receiver<()>) {
    let mut ahead = Ahead::new();
    for (i, (name, gone)) in todo.iter().enumerate() {
        if own.has_changed().is_err() && !ahead.contains_key(name) {
            continue;
        }
        let set = |i: usize, s: StepState| lock(view).steps[i].state = s;
        // Замена, чья загрузка или прежний движок уже отказали.
        if !matches!(lock(view).steps[i].state, StepState::Pending) {
            continue;
        }
        if gone.is_none() && let Some(e) = lacking(&ctx.cfg.catalog, view, name) {
            set(i, StepState::Skipped);
            fail(view, *gone, "установка", name.clone(), e);
            continue;
        }
        let next = gone.and_then(|_| heir(ctx, &todo, name));
        if let Some(j) = next && !prepare(ctx, view, &todo, name, j, own, &mut ahead).await {
            set(i, StepState::Skipped);
            continue;
        }
        lock(view).begin(name, kind(*gone));
        set(i, StepState::Running);
        ctx.bus.publish(changed(kind(*gone)));
        let (what, res, stop) = match gone {
            Some(settings) => ("удаление", uninstall_step(ctx, view, name, *settings, next.map(|j| &todo[j].0)).await, core),
            None => ("установка", put(ctx, view, name, ahead.remove(name), own).await, &*own),
        };
        let Err(e) = res else {
            set(i, StepState::Done);
            continue;
        };
        if let Some(new) = next.map(|j| &todo[j].0) && ahead.remove(new).is_some() {
            drop_new(ctx, new).await;
        }
        if cut(&e, stop) {
            continue;
        }
        set(i, StepState::Failed);
        let e = match next {
            Some(j) => paired(e, "replacedBy", &todo[j].0),
            None => e,
        };
        fail(view, *gone, what, name.clone(), e);
        if let Some(j) = next {
            set(j, StepState::Skipped);
            fail(view, None, "установка", todo[j].0.clone(), stuck(name));
        }
    }
    for name in ahead.keys() {
        drop_new(ctx, name).await;
    }
}
