//! Снятие модуля и пометки неудавшегося снятия.

use super::*;

/// Зависящий, чьё удаление только что не вышло, остался: без нужного он не встал бы, и тот тоже остаётся
/// (Q6).
pub(super) async fn uninstall_step(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, settings: Settings, by: Option<&ModuleName>) -> Result<(), OpError> {
    let kept = |n: &ModuleName| lock(view).steps.iter().any(|s| s.name == *n && matches!(s.state, StepState::Failed | StepState::Skipped));
    let stay = |o: &ModuleInfo| needs(o, name) && kept(&o.name);
    let left: Vec<ModuleName> = ctx.modules.list().into_iter().filter(stay).map(|o| o.name).collect();
    if !left.is_empty() {
        return Err(dependents(&format!("компонент {name} нужен"), &left).into());
    }
    uninstall(ctx, view, name, settings, false, by).await
}

/// Удаление по просьбе пользователя. Показанный сторонний ждёт дальше, но обновлять ему уже нечего.
pub(super) async fn uninstall(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, settings: Settings, force: bool, by: Option<&ModuleName>) -> Result<(), OpError> {
    remove(ctx, name, settings, force, by).await?;
    if let Some(p) = lock(view).pending.as_mut().filter(|p| p.manifest.name == *name) {
        (p.installed, p.from, p.same) = (None, None, false);
    }
    Ok(())
}

/// Отказ операции над модулем: в журнал (`what`) и в `View`; `gone` — как у `Todo`.
pub(super) fn fail(view: &Mutex<View>, gone: Option<Settings>, what: &str, name: ModuleName, error: OpError) {
    log_failure(what, &name, &error);
    let f = Failure { kind: kind(gone), force: gone.map(|_| error.forcible), settings: gone, error };
    lock(view).errors.insert(name, f);
}

/// То же о стороннем, который к списку модулей не отнести: загрузка по ссылке или установка нового.
pub(super) fn fail_third(view: &Mutex<View>, f: ThirdFailure) {
    log::error(format_args!("сторонний модуль: {}", escape(&f.error.message)));
    lock(view).probe_error = Some(f);
}

/// Операцию прервала остановка ядра: не отказ. `Unavailable` без неё — NDMS недоступна.
pub(super) fn cut(e: &OpError, stop: &watch::Receiver<()>) -> bool {
    e.code == Code::Unavailable && stop.has_changed().is_err()
}

fn log_failure(what: &str, name: &ModuleName, e: &OpError) {
    // Отказ хука в журнал уже написал владелец модуля.
    if e.code != Code::HookFailed {
        log::error(format_args!("модуль {name}: {what}: {}", escape(&e.message)));
    }
}

/// Удаление модуля (B22) — общее для ручки и `cleanup`. Отказ до удаления `current` оставляет
/// модуль установленным и свободным: его запускают или удаляют снова. `force` пропускает хук, а
/// отказ снятия по меткам сводит к `W` (В6); прочие отказы останавливают и его. `by` — кто ставится вместо него.
pub async fn remove(ctx: &Ctx, name: &ModuleName, settings: Settings, force: bool, by: Option<&ModuleName>) -> Result<(), OpError> {
    let home = ctx.cfg.modules.join(name.as_str());
    // Раньше остановки: такой модуль не удалить, и право его стирать незачем.
    let h = home.clone();
    files(move || disk::check_layout(&h)).await?;
    let claim = ctx.modules.claim(name.as_str()).await.map_err(|e| action_error(name.as_str(), e))?;
    if !force {
        claim.hook(by).await.map_err(|e| match e {
            HookError::Failed(why) => OpError { forcible: true, ..OpError::new(Code::HookFailed, why) },
            HookError::Closed => action_error(name.as_str(), ActionError::Closed).into(),
        })?;
    }
    unmark(ctx, name, settings, force).await?;
    // До каталога: модуль, установленный заново, не должен получить прежнее право (R018).
    ctx.exclusive.forget(name).await.map_err(|e| OpError::new(Code::Internal, e.text()))?;
    // И отметку прежнего восстановления: новый не стартовал бы.
    // Запись идёт через очередь хранилища, и всё поставленное раньше к возврату сделано: принятие, запрошенное
    // модулем перед концом, `forget_all_adopted` ниже в снимке увидит.
    ctx.unrestored.clear(name).await.map_err(|e| OpError::new(Code::Internal, e))?;
    if settings == Settings::Delete {
        let f = data_path(&ctx.cfg.data, name);
        files(move || disk::remove_data(&f)).await?;
        // После файла: записи о принятых серверах и туннелях — в нём.
        ctx.ndms.forget_all_adopted(name).await.map_err(guest_error).map_err(OpError::from)?;
    }
    ctx.guests.forget(name, settings == Settings::Delete).await.map_err(|e| OpError::new(Code::Internal, e))?;
    let h = home.clone();
    files(move || disk::remove_current(&h)).await?;
    match claim.retire().await {
        // Ядро останавливается: модуля на диске уже нет, а запустить его некому.
        Ok(()) | Err(ActionError::Closed) => {}
        // Процесс может быть жив: его файлы не трогаем, остаток уберёт старт ядра (B16).
        Err(e) => return Err(action_error(name.as_str(), e).into()),
    }
    files(move || {
        disk::remove(&home);
        Ok(())
    })
    .await?;
    log::info(format_args!("модуль {name} удалён"));
    Ok(())
}

/// Снять то, что узнаётся по метке модуля (Q3): интерфейсы NDMS, порты и файлы хуков NDM, — и его публикации. Принятые
/// серверы остаются; удаляют вместе с настройками — без строк доступа модуля. С `force` отказ — `W` (В6).
async fn unmark(ctx: &Ctx, name: &ModuleName, settings: Settings, force: bool) -> Result<(), OpError> {
    let unless_forced = |r: Result<(), OpError>| match r {
        Err(e) if force => {
            log::warn(format_args!("модуль {name}: удаление продолжено: {}", escape(&e.message)));
            Ok(())
        }
        r => r.map_err(|e| OpError { forcible: true, ..e }),
    };
    unless_forced(ctx.ndms.remove_labeled(Some(name)).await.map(drop).map_err(unremoved))?;
    if settings == Settings::Delete {
        unless_forced(ctx.ndms.close_adopted(name).await.map_err(unremoved))?;
        if force {
            // Назад дороги нет: забытому `purge` снимет и то, что сейчас осталось.
            unless_forced(ctx.ndms.forget_all_adopted(name).await.map_err(|e| guest_error(e).into()))?;
        }
    }
    unless_forced(ctx.ports.purge(Some(name)).await.map_err(unremoved))?;
    if force {
        unless_forced(ctx.ports.shut(name).await.map_err(|e| OpError::new(Code::Internal, e)))?;
    }
    unless_forced(ctx.publications.purge(Some(name)).await.map_err(unremoved))?;
    if force {
        unless_forced(ctx.publications.shut(name).await.map_err(|e| OpError::new(Code::Internal, e)))?;
    }
    let (ndm, n) = (ctx.cfg.ndm.clone(), name.clone());
    unless_forced(files(move || disk::remove_hook_files(&ndm, Some(&n)).map(drop)).await)
}

/// Код — первого отказа, в тексте — все, с именами интерфейсов и списков.
pub(in crate::module) fn unremoved(left: Vec<Unremoved>) -> OpError {
    let one = |u: Unremoved| {
        let mut e = OpError::from(guest_error(u.why));
        if let Some(id) = u.id {
            e.message = format!("{id}: {}", e.message);
        }
        e
    };
    let mut all = left.into_iter().map(one);
    let mut first = all.next().unwrap_or_else(|| OpError::new(Code::Internal, String::new()));
    for e in all {
        first.message = format!("{}; {}", first.message, e.message);
    }
    first
}

/// Снять всё с меткой модуля, есть он на диске или нет (`cleanup`): интерфейс, в сносе которого NDMS
/// прежде отказала, следы модуля, чьих файлов не прочитать. Отказ NDMS — в журнал, как и отказ
/// модуля (П14); возврат — отказ по файлам.
pub async fn unmark_all(ctx: &Ctx) -> Result<(), OpError> {
    if let Err(left) = ctx.ndms.remove_labeled(None).await {
        log::error(format_args!("интерфейсы модулей не сняты: {}", escape(&unremoved(left).message)));
    }
    if let Err(left) = ctx.ports.purge(None).await {
        log::error(format_args!("порты модулей не закрыты: {}", escape(&unremoved(left).message)));
    }
    if let Err(left) = ctx.publications.purge(None).await {
        log::error(format_args!("публикации не сняты: {}", escape(&unremoved(left).message)));
    }
    let ndm = ctx.cfg.ndm.clone();
    files(move || disk::remove_hook_files(&ndm, None).map(drop)).await
}

/// Все модули каталога (B26): зависимые раньше тех, кто им нужен. Отказ — в журнал и в возврат;
/// остальное от такого модуля (метки, файлы, право) снимает вызвавший — сразу у всех. `force` здесь
/// не нужен: он пропустил бы хук. К возврату процесс прежнего ядра снят или назван в отказе — у
/// каждого модуля.
pub async fn remove_all(ctx: &Ctx) -> Vec<(ModuleName, OpError)> {
    let all = ctx.modules.list().into_iter().filter(|m| m.source == Source::Disk).collect();
    let mut failed = Vec::new();
    for ModuleInfo { name, .. } in dependents_first(all) {
        let Err(e) = remove(ctx, &name, Settings::Keep, false, None).await else { continue };
        // `remove` мог отказать раньше занятия, а оно и ждёт снятия прежнего процесса.
        let prior = ctx.modules.claim(name.as_str()).await.err().map(|p| OpError::from(action_error(name.as_str(), p)));
        let prior = prior.filter(|p| *p != e);
        for e in std::iter::once(e).chain(prior) {
            log_failure("удаление", &name, &e);
            failed.push((name.clone(), e));
        }
    }
    failed
}
