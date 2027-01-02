//! Проверки до операции: место, раскладка, что устарело, кто от кого зависит.

use super::*;

/// Правило одно с каталогом выпуска; `file:///` — только dev-сборке.
pub(super) fn url_ok(url: &str) -> bool {
    fetch::url_ok(url, cfg!(feature = "dev"))
}

/// Случайный: с нуля номер операции прежнего запуска ядра повторился бы, и панель приняла бы новую операцию
/// за ту. 32 бита: в JS целые точны до 2^53.
pub(super) fn first_id() -> u64 {
    let mut b = [0; 4];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom есть всегда: его читает и старт ядра");
    u32::from_ne_bytes(b).into()
}

/// Блокирующий файловый шаг — вне потока рантайма.
pub(super) async fn files<T: Send + 'static>(f: impl FnOnce() -> io::Result<T> + Send + 'static) -> Result<T, OpError> {
    spawn_blocking(f).await.unwrap_or_else(|e| Err(e.into())).map_err(|e| {
        if e.kind() == io::ErrorKind::StorageFull {
            return OpError::new(Code::NoSpace, "закончилось место".into());
        }
        OpError::new(Code::Internal, e.to_string())
    })
}

/// Что каталог предлагает этому роутеру: версия модуля и её архив. `NotFound` — модуля или архива под это
/// железо нет, `Misfit` — версия не для этого ядра.
pub(crate) fn offer<'a>(c: &'a Catalog, name: &ModuleName) -> Result<(&'a str, &'a Archive), Refused> {
    let e = c.get(name.as_str()).ok_or(Refused::NotFound)?;
    let a = e.archives.get(disk::ARCH).ok_or(Refused::NotFound)?;
    match e.misfit(crate::VERSION) {
        None => Ok((&e.version, a)),
        Some(why) => Err(Refused::Misfit(name.clone(), why)),
    }
}

pub(super) fn archive<'a>(c: &'a Catalog, name: &ModuleName) -> Option<&'a Archive> {
    offer(c, name).ok().map(|(_, a)| a)
}

/// Что ставить ради `roots`: они сами и зависимости, кроме уже стоящих и годных — какой бы ни была их версия;
/// нужный раньше зависящего (B11). Модуль из `--module` годен всегда: файлы не наши.
pub(super) fn plan(c: &Catalog, list: &[ModuleInfo], roots: &[ModuleName]) -> Vec<ModuleName> {
    let mut v = c.order(roots);
    v.retain(|n| roots.contains(n) || !list.iter().any(|m| m.name == *n && (m.fits || m.source != Source::Disk)));
    v
}

/// Ставить ли версию каталога вместо стоящей: негодную ядру — да, годную, но старшую каталога — по просьбе (`all`).
/// Понижать годную — только кнопкой у неё самой. Негодный в версии каталога не входит: новая установка дала бы то
/// же, а повреждённый чинит пользователь; недоделанное обновление (`stripped`) доделывается. Манифест ядро может не
/// разобрать — тогда версию называет ссылка `current`. Блокирующее.
pub(super) fn behind(c: &Catalog, modules: &Path, m: &ModuleInfo, all: bool) -> bool {
    if m.source != Source::Disk {
        return false;
    }
    let Ok((offered, _)) = offer(c, &m.name) else { return false };
    if m.fits {
        return all && m.version.as_ref().is_some_and(|v| compare_versions(offered, v).is_gt());
    }
    let linked = || Some(std::fs::read_link(modules.join(m.name.as_str()).join("current")).ok()?.to_string_lossy().into_owned());
    m.stripped() || m.version.clone().or_else(linked).as_deref() != Some(offered)
}

/// Что обновить (B18): `behind` и недостающее им, зависимости первыми.
pub(super) async fn outdated(ctx: &Ctx, all: bool) -> Vec<ModuleName> {
    let (c, root, list) = (ctx.catalog.clone(), ctx.cfg.modules.clone(), ctx.modules.list());
    let read = move || {
        let (old, own): (Vec<_>, Vec<_>) = list.into_iter().partition(|m| behind(&c, &root, m, all));
        let mut todo = c.order(&old.into_iter().map(|m| m.name).collect::<Vec<_>>());
        todo.retain(|n| !own.iter().any(|m| m.name == *n));
        todo
    };
    spawn_blocking(read).await.unwrap_or_default()
}

/// Чем ставить модуль (`fit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// Облегчённый архив, остальное — от стоящей версии; она цела до замены.
    Light,
    /// Полный архив рядом со стоящей версией.
    Full,
    /// Полный архив, но до скачивания стоящая версия срезается.
    Strip,
}

/// Как поставить модуль при нынешнем месте (B9, П9); `Err` — сколько нужно и сколько есть. Место неизвестно —
/// его хватает. Суммы файлов стоящей версии не сверяются (`disk::reusable`). Блокирующее.
pub(super) fn fit(space: Space, modules: &Path, name: &ModuleName, a: &Archive) -> Result<Way, (u64, u64)> {
    let home = modules.join(name.as_str());
    let old = disk::current_dir(&home);
    let light = a.light.as_ref().filter(|_| old.as_ref().is_some_and(|d| disk::reusable(d, a)));
    let beside = if light.is_some() { Way::Light } else { Way::Full };
    let Some((have, ubifs)) = space(modules) else { return Ok(beside) };
    let have = have.saturating_add(disk::resumable(&home));
    // Облегчённый просит не больше полного: не хватило ему — рядом не встанет и полный.
    let need = light.map_or((a.size, a.unpacked_size), |l| (l.size, l.unpacked_size));
    let need = disk::need(need.0, need.1, ubifs);
    if have >= need {
        return Ok(beside);
    }
    let freed = old.map_or(0, |d| disk::freed(&d, ubifs));
    if have.saturating_add(freed) >= disk::need(a.size, a.unpacked_size, ubifs) { Ok(Way::Strip) } else { Err((need, have)) }
}

/// Сколько байт скачает установка модуля, начнись она сейчас. Блокирующее.
pub(super) fn download_size(space: Space, modules: &Path, name: &ModuleName, a: &Archive) -> u64 {
    match &a.light {
        Some(l) if fit(space, modules, name, a) == Ok(Way::Light) => l.size,
        _ => a.size,
    }
}

/// Не хватает места набору целиком (П4): `Some` — сколько нужно и сколько есть вместе с тем, что
/// освободят удаления, — они идут первыми, — и замена прежних версий, как в `fit`. Порядок установок сумма не
/// учитывает: каждый шаг ещё раз сверяет место сам. Ставить нечего — `None`: снимать можно и с полного
/// накопителя. Место неизвестно — тоже `None`. `held` — распакованное ждущего стороннего: не хватит места —
/// установка его удалит (В2). Правило `packed` — к каждому отдельно, как в каталоге: панель складывает его
/// числа и обязана прийти к тому же ответу. Блокирующее.
pub(super) fn short(space: Space, modules: &Path, c: &Catalog, todo: &[Todo], held: u64) -> Option<(u64, u64)> {
    let put: Vec<_> = todo.iter().filter(|(_, gone)| gone.is_none()).filter_map(|(n, _)| Some((n, archive(c, n)?))).collect();
    // Архив удаляется сразу после распаковки: разом лежит один.
    let largest = put.iter().map(|(n, a)| download_size(space, modules, n, a)).max()?;
    let (free, ubifs) = space(modules)?;
    // И при облегчённом архиве — распакованное целиком: перешедшее от прежней версии вошло и в `freed`.
    let unpacked = put.iter().fold(0, |s: u64, (_, a)| s.saturating_add(disk::packed(a.unpacked_size, ubifs)));
    let freed = todo.iter().filter_map(|(n, gone)| {
        let d = disk::current_dir(&modules.join(n.as_str()))?;
        Some(if gone.is_some() { disk::occupied(&d, ubifs) } else { disk::freed(&d, ubifs) })
    });
    let kept = todo.iter().map(|(n, _)| disk::resumable(&modules.join(n.as_str())));
    let have = freed.chain(kept).fold(free.saturating_add(disk::packed(held, ubifs)), u64::saturating_add);
    let need = disk::need(largest, unpacked, false);
    (have < need).then_some((need, have))
}

/// Нужный модулю `name` в этом наборе не встал: ставить `name` незачем, причина — та же (П5).
pub(super) fn lacking(c: &Catalog, view: &Mutex<View>, name: &ModuleName) -> Option<OpError> {
    let v = lock(view);
    let (n, e) = c.get(name.as_str())?.requires.iter().find_map(|n| Some((n, &v.errors.get(n)?.error)))?;
    Some(OpError {
        code: e.code,
        message: format!("нужный компонент {n} не установлен: {}", e.message),
        details: Some(serde_json::json!({ "dependency": n })),
        forcible: false,
    })
}

/// Модулю `m` нужен `name`.
pub(super) fn needs(m: &ModuleInfo, name: &ModuleName) -> bool {
    m.manifest.as_ref().is_some_and(|m| m.requires.modules.contains(name))
}

/// Порядок удаления: зависящий раньше нужного; нужны друг другу — любой.
pub(super) fn dependents_first(mut left: Vec<ModuleInfo>) -> Vec<ModuleInfo> {
    let mut out = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let next = left.iter().position(|m| !left.iter().any(|o| needs(o, &m.name))).unwrap_or(0);
        out.push(left.remove(next));
    }
    out
}
