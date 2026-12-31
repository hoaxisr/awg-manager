//! Загрузка архива и его раскладка на носителе.

use super::*;
use awgm_proto::fetch::spawn::{Cut, Launch};

/// Ход установки (B17) — только зрителям; у шага без меры `done` и `total` — 0. `name` — `None` до
/// разбора стороннего архива.
pub(super) fn progress(bus: &Bus, name: Option<&ModuleName>, step: &str, done: u64, total: u64) {
    if bus.viewers() {
        let data = serde_json::json!({ "name": name, "step": step, "done": done, "total": total });
        bus.publish(Event::Stream { name: "modules:progress".to_owned(), data });
    }
}

/// Скачать, сверить и распаковать (B7). Ядро закрывает stdin после запроса: помощник читает его
/// до конца. Звать из задачи рантайма, а не из `spawn_blocking`: сигнал смерти родителя привязан к
/// потоку, запустившему процесс. `stop` закрыт — ядро останавливается. Возврат — строка `done`.
pub(super) async fn download(ctx: &Ctx, name: Option<&ModuleName>, req: &fetch::Request, stop: &mut watch::Receiver<()>) -> Result<Option<Progress>, OpError> {
    let bin = &ctx.cfg.fetch;
    let internal = |e: io::Error| OpError::new(Code::Internal, format!("{}: {e}", bin.display()));
    let body = serde_json::to_vec(req).map_err(|e| internal(e.into()))?;
    let mut cmd = Command::new(bin);
    cmd.arg("module");
    let core = std::process::id() as libc::pid_t;
    let orphaned = move || {
        // SAFETY: между `fork` и `exec` — только системные вызовы без указателей.
        unsafe {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(io::Error::last_os_error());
            }
            // Ядро умерло раньше `prctl`: сигнала уже не будет.
            if libc::getppid() != core {
                libc::_exit(1);
            }
        }
        Ok(())
    };
    // SAFETY: замыкание пригодно между `fork` и `exec` (см. выше).
    unsafe { cmd.pre_exec(orphaned) };
    // Своя группа: при снятии гибнут и потомки помощника.
    let launch = Launch { cmd, input: body, bound: FETCH_BOUND, own_group: true, stderr_max: STDERR_LINE_MAX };
    let mut why = Vec::new();
    let steps = |stdout| async {
        let (mut lines, mut end) = (BufReader::new(stdout).lines(), None);
        while let Ok(Some(l)) = lines.next_line().await {
            match l.parse() {
                Ok(Progress::Download { done, total }) => progress(&ctx.bus, name, "download", done, total),
                Ok(Progress::Verify) => progress(&ctx.bus, name, "verify", 0, 0),
                Ok(Progress::Unpack { done, total }) => progress(&ctx.bus, name, "unpack", done, total),
                Ok(d @ Progress::Done { .. }) => end = Some(d),
                Ok(Progress::Saved { .. }) | Err(_) => {}
            }
        }
        end
    };
    let stopped = async {
        let _ = stop.changed().await;
    };
    match launch.run(stopped, &mut why, steps).await {
        Ok(done) => fetch_exit(done.status.map_err(internal)?, why).map(|()| done.stdout),
        Err(Cut::Spawn(e)) => Err(internal(e)),
        Err(Cut::Stopped) => Err(action_error("", ActionError::Closed).into()),
        Err(Cut::Timeout) => Err(fetch_overdue()),
    }
}

/// Не уложилась в `FETCH_BOUND`.
pub fn fetch_overdue() -> OpError {
    OpError::new(Code::DownloadFailed, format!("загрузка не закончилась за {} мин", FETCH_BOUND.as_secs() / 60))
}

/// Код выхода помощника (B17); причина — его stderr.
pub fn fetch_exit(status: std::process::ExitStatus, why: Vec<u8>) -> Result<(), OpError> {
    if status.success() {
        return Ok(());
    }
    let code = match status.code().and_then(|c| u8::try_from(c).ok()) {
        Some(fetch::exit::DOWNLOAD | fetch::exit::TLS) => Code::DownloadFailed,
        Some(fetch::exit::HASH) => Code::HashMismatch,
        Some(fetch::exit::ARCHIVE) => Code::BadArchive,
        Some(fetch::exit::NO_SPACE) => Code::NoSpace,
        _ => Code::Internal,
    };
    let why = sup::text(why);
    let why = match why.trim_end() {
        "" => format!("awgm-fetch: {}", sup::ended(Some(status))),
        w => w.to_owned(),
    };
    Err(OpError::new(code, why))
}

/// Занять модуль; его нет — занимать нечего.
pub(super) async fn hold(ctx: &Ctx, name: &ModuleName) -> Result<Option<Claim>, OpError> {
    match ctx.modules.claim(name.as_str()).await {
        Ok(c) => Ok(Some(c)),
        Err(ActionError::NotFound) => Ok(None),
        Err(e) => Err(action_error(name.as_str(), e).into()),
    }
}

/// Откуда качать. Со ссылкой `file:///` сюда доходит только dev-сборка (П3).
pub(super) fn source(url: &str) -> fetch::Source {
    match url.strip_prefix("file://") {
        Some(p) if cfg!(feature = "dev") => fetch::Source::File(p.into()),
        _ => fetch::Source::Url(url.to_owned()),
    }
}

/// Интерфейс, к которому привязать загрузку («Скачивать через»). `None` — напрямую; локальному файлу он не нужен.
/// Туннель не работает — отказ: на прямой путь не переходим. Звать до того, что без загрузки пришлось бы вернуть.
pub(super) async fn route(ctx: &Ctx, source: &fetch::Source) -> Result<Option<String>, OpError> {
    if matches!(source, fetch::Source::File(_)) {
        return Ok(None);
    }
    let Some(via) = &ctx.via else { return Err(action_error("", ActionError::Closed).into()) };
    let id = via.setting();
    via.interface(id.as_ref()).await.map_err(|e| OpError { details: Some(serde_json::json!({ "via": id })), ..OpError::new(Code::DownloadFailed, e.to_string()) })
}

/// Скачать, проверить и поставить модуль каталога (B6, В7). `claim` — занятый модуль: процесса нет
/// с этой минуты, и при отказе. До неё модуль работает на прежних файлах. Места мало —
/// неподтверждённое стороннее удаляется раньше, чем срезается работающая версия (В2).
pub(super) async fn lay(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, stop: &mut watch::Receiver<()>, claim: &mut Option<Claim>) -> Result<(), OpError> {
    let cfg = &ctx.cfg;
    let a = archive(&cfg.catalog, name).ok_or_else(|| action_error(name.as_str(), ActionError::NotFound))?;
    let interface = route(ctx, &source(&a.url)).await?;
    let home = cfg.modules.join(name.as_str());
    let (space, modules, n, ar, h) = (cfg.space, cfg.modules.clone(), name.clone(), a.clone(), home.clone());
    let fits = files(move || {
        // Раньше среза и остановки: `rename` ссылки на настоящий каталог откажет слишком поздно.
        disk::check_layout(&h)?;
        // Остаток, который `sweep` не удалил: помощник на него наткнётся.
        disk::discard(&h);
        let (staging, mut fits) = (modules.join(disk::STAGING), fit(space, &modules, &n, &ar));
        let short = fits != Ok(false) && std::fs::symlink_metadata(&staging).is_ok();
        if short {
            disk::remove(&staging);
            fits = fit(space, &modules, &n, &ar);
        }
        Ok((fits, short))
    });
    let (fits, dropped) = fits.await?;
    if dropped {
        lock(view).pending = None;
    }
    if fits.map_err(|(need, have)| no_space(need, have))? {
        *claim = hold(ctx, name).await?;
        let h = home.clone();
        files(move || disk::current_dir(&h).map_or(Ok(()), |d| disk::strip(&d))).await?;
    }
    let (m, new) = fetch_new(ctx, name, a, interface, stop).await?;
    settle(ctx, &m, new, claim).await
}

/// Проверенный модуль каталога и его каталог `.new`.
pub(super) type Fetched = (Manifest, PathBuf);

/// Скачать и проверить; установленного не касается. `interface` — из `route`.
pub(super) async fn fetch_new(ctx: &Ctx, name: &ModuleName, a: &Archive, interface: Option<String>, stop: &mut watch::Receiver<()>) -> Result<Fetched, OpError> {
    let home = ctx.cfg.modules.join(name.as_str());
    let (modules, h) = (ctx.cfg.modules.clone(), home.clone());
    files(move || disk::make_home(&modules, &h)).await?;
    let req = fetch::Request {
        source: source(&a.url),
        archive: home.join(disk::ARCHIVE),
        dir: home.join(disk::NEW),
        sha256: Some(a.sha256.clone()),
        size: Some(a.size),
        max_archive: a.size,
        max_unpacked: a.unpacked_size,
        interface,
        dns: None,
    };
    download(ctx, Some(name), &req, stop).await?;
    let (n, dir) = (name.clone(), req.dir.clone());
    let m = files(move || Ok(disk::accept(&dir, Some(&n), disk::ARCH))).await?.map_err(|u| OpError::new(u.code, u.why))?;
    if m.version != crate::VERSION {
        return Err(OpError::new(Code::BadArchive, format!("манифест: версия {}, ядро {}", m.version, crate::VERSION)));
    }
    Ok((m, req.dir))
}
