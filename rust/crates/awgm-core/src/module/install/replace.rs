//! Место движка (B5, ADR-0025): в группе `exclusive` установлен один модуль. Кто занимает место и как один
//! движок ставится вместо другого.

use super::*;

/// Движки, скачанные раньше, чем снят прежний; ещё не поставлены.
pub(super) type Ahead = BTreeMap<ModuleName, Fetched>;

/// Группа установленного; его манифест не прочитан — та, что в каталоге.
fn group_of<'a>(c: &'a Catalog, m: &'a ModuleInfo) -> Option<&'a str> {
    match &m.manifest {
        Some(m) => m.exclusive.as_ref().map(|x| x.group.as_str()),
        None => c.get(m.name.as_str())?.exclusive.as_deref(),
    }
}

/// Кто мешает поставить `name` в `group`. Он уже в ней — никто: обновлению нового места не нужно.
fn rivals<'a>(c: &'a Catalog, list: &'a [ModuleInfo], name: &ModuleName, group: Option<&str>) -> Vec<&'a ModuleName> {
    let held: Vec<_> = list.iter().filter(|m| group.is_some() && group_of(c, m) == group).map(|m| &m.name).collect();
    if held.contains(&name) { Vec::new() } else { held }
}

/// Модули каталога `put` встают на свободные места: прежний снимается (`going`), двоих в одной группе нет.
pub(super) fn vacant(c: &Catalog, list: &[ModuleInfo], put: &[ModuleName], going: impl Fn(&ModuleName) -> bool) -> Result<(), Refused> {
    let group = |n: &ModuleName| c.get(n.as_str())?.exclusive.as_deref();
    for (i, n) in put.iter().enumerate() {
        let twin = put[..i].iter().find(|o| group(n).is_some() && group(o) == group(n));
        if let Some(o) = rivals(c, list, n, group(n)).into_iter().find(|o| !going(o)).or(twin) {
            return Err(Refused::Occupied(o.clone()));
        }
    }
    Ok(())
}

/// Сторонний `new` встаёт на свободное место или вместо `old` — того, кого назвал пользователь.
pub(super) fn may_replace(c: &Catalog, list: &[ModuleInfo], new: &Manifest, old: Option<&ModuleName>) -> Result<(), Refused> {
    let held = rivals(c, list, &new.name, new.exclusive.as_ref().map(|x| x.group.as_str()));
    if let Some(o) = held.iter().find(|o| Some(**o) != old) {
        return Err(Refused::Occupied((*o).clone()));
    }
    let Some(old) = old else { return Ok(()) };
    if !held.contains(&old) {
        return Err(Refused::Conflict("заменять нечего: названный компонент этого места не занимает"));
    }
    if new.requires.modules.contains(old) {
        return Err(Refused::Needed { name: old.clone(), by: new.name.clone() });
    }
    let stay: Vec<_> = list.iter().filter(|o| o.name != new.name && needs(o, old)).map(|o| o.name.clone()).collect();
    if stay.is_empty() { Ok(()) } else { Err(Refused::Dependents(stay)) }
}

/// Шаг набора, который ставит движок вместо снимаемого `name`.
pub(super) fn heir(ctx: &Ctx, todo: &[Todo], name: &ModuleName) -> Option<usize> {
    let (c, list) = (&ctx.cfg.catalog, ctx.modules.list());
    let group = group_of(c, list.iter().find(|m| m.name == *name)?)?;
    todo.iter().position(|(n, gone)| gone.is_none() && c.get(n.as_str()).is_some_and(|e| e.exclusive.as_deref() == Some(group)))
}

/// Скачать замену — шаг `j` — раньше, чем снимать `old`. `false` — прежнего не трогать: загрузка не
/// удалась или набор прервали.
pub(super) async fn prepare(ctx: &Ctx, view: &Mutex<View>, todo: &[Todo], old: &ModuleName, j: usize, own: &mut watch::Receiver<()>, ahead: &mut Ahead) -> bool {
    let name = &todo[j].0;
    if ahead.contains_key(name) {
        return true;
    }
    let set = |s: StepState| lock(view).steps[j].state = s;
    // Отказ уже был — у другого прежнего той же группы.
    if !matches!(lock(view).steps[j].state, StepState::Pending) {
        return false;
    }
    lock(view).begin(name, "install");
    set(StepState::Running);
    ctx.bus.publish(changed("install"));
    match beside(ctx, name, own).await {
        Ok(got) => {
            set(StepState::Pending);
            ahead.extend(got.map(|f| (name.clone(), f)));
            own.has_changed().is_ok()
        }
        Err(e) if cut(&e, own) => false,
        Err(e) => {
            set(StepState::Failed);
            fail(view, None, "установка", name.clone(), paired(e, "occupied", old));
            false
        }
    }
}

/// Скачать и проверить, пока прежний стоит. `None` — на оба нет места: прежний снимается первым.
async fn beside(ctx: &Ctx, name: &ModuleName, stop: &mut watch::Receiver<()>) -> Result<Option<Fetched>, OpError> {
    let (version, a) = offer(&ctx.cfg.catalog, name).ok_or_else(|| action_error(name.as_str(), ActionError::NotFound))?;
    let interface = route(ctx, &source(&a.url)).await?;
    let (space, modules, n, ar) = (ctx.cfg.space, ctx.cfg.modules.clone(), name.clone(), a.clone());
    let roomy = files(move || {
        let home = modules.join(n.as_str());
        disk::check_layout(&home)?;
        disk::discard(&home);
        Ok(matches!(fit(space, &modules, &n, &ar), Ok(Way::Full | Way::Light)))
    });
    if !roomy.await? {
        return Ok(None);
    }
    match fetch_new(ctx, name, version, a, None, interface, stop).await {
        Ok(f) => Ok(Some(f)),
        Err(e) => {
            drop_new(ctx, name).await;
            if e.code == Code::NoSpace { Ok(None) } else { Err(e) }
        }
    }
}

/// Стереть скачанное, но не поставленное.
pub(super) async fn drop_new(ctx: &Ctx, name: &ModuleName) {
    let home = ctx.cfg.modules.join(name.as_str());
    let _ = spawn_blocking(move || disk::discard(&home)).await;
}

/// Отказ половины замены называет другую: по ней панель повторяет пару. Одно удаление вернуло бы прежнего
/// пользователю, а новый не встал бы.
pub(super) fn paired(mut e: OpError, key: &str, other: &ModuleName) -> OpError {
    e.details.get_or_insert_with(|| serde_json::json!({}))[key] = serde_json::json!(other);
    e
}

/// Прежний не снялся: новому встать некуда.
pub(super) fn stuck(old: &ModuleName) -> OpError {
    refused("", Refused::Occupied(old.clone())).into()
}

/// Снять прежнего ради показанного стороннего `new`. Отказ прежнего — под его именем, возврат — отказ нового.
pub(super) async fn give_way(ctx: &Ctx, view: &Mutex<View>, old: &ModuleName, new: &Manifest, core: &watch::Receiver<()>) -> Result<(), OpError> {
    lock(view).begin(old, "uninstall");
    ctx.bus.publish(changed("uninstall"));
    let gone = Settings::Keep;
    if let Err(e) = uninstall(ctx, view, old, gone, false, Some(&new.name)).await {
        if cut(&e, core) {
            return Err(e);
        }
        fail(view, Some(gone), "удаление", old.clone(), paired(e, "replacedBy", &new.name));
        return Err(stuck(old));
    }
    lock(view).begin(&new.name, "install");
    ctx.bus.publish(changed("install"));
    Ok(())
}
