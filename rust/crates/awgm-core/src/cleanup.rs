//! Команда `awgm-core cleanup`: снятие всего своего с роутера.

use super::*;

mod firc;

/// Удаление пакета (installer.md B26, Q4; package.md B21, Q3): модули — их хуками, метками и файлами,
/// туннели и модуль ядра Linux, скрипты хуков ядра, его токены, остатки пакета. Настройки и записи
/// туннелей остаются. Туннели и модули не запускаются. Прерванное доделывает повторный запуск.
/// `core.json` не прочитан — снимается всё, что узнаётся без него, а файл остаётся как был.
pub(super) async fn cleanup(a: CommonArgs) -> Result<(), String> {
    let lock = lock_core(&a.sys_root)?;
    let components = under(&a.sys_root, COMPONENTS_XML);
    let fw = firmware::read(&components);
    if fw.is_none() {
        log::warn(format_args!("версия прошивки не прочитана ({}): токены ядра в роутере не сняты", components.display()));
    }
    cleanup_with(&a.data_dir, &a.sys_root, ndms_config(&a.sys_root, a.rci, fw, lock), Arc::new(SysRunner { timeout: EXEC_TIMEOUT })).await
}

/// Отказ одного шага остальные не держит: другого случая снять остаток может не быть. `Err` — шаг
/// не вышел; отказы модулей и NDMS — только в журнале (П14).
async fn cleanup_with(data_dir: &Path, root: &Path, cfg: NdmsConfig, runner: Arc<dyn Runner>) -> Result<(), String> {
    // До конца, а не до остановки канала: ядро, стартовавшее раньше, осталось бы без скриптов хуков
    // и токена.
    let _lock = cfg.spool.clone();
    let mut failed = Vec::new();
    let (store, known) = match load_core(data_dir) {
        Ok(s) => (s, true),
        Err(e) => {
            failed.push(e);
            // Без пути: записать поверх нечитаемого файла нечем.
            (store::in_memory(CoreData::default()), false)
        }
    };
    let dir = under(root, MODULES_DIR);
    let (found, read) = match disk::find(&dir) {
        Ok(f) => (f, true),
        Err(e) => {
            failed.push(format!("каталог модулей {}: {e}", dir.display()));
            (Vec::new(), false)
        }
    };
    let reg = Registry::new(found)?;
    let bus = bus::Bus::new("cleanup".to_owned());
    let exclusive = Exclusive::new(store.clone(), bus.clone(), root.to_owned(), reg.clone());
    let (ndm, ndmc, fw) = (cfg.ndm_dir.clone(), cfg.rci.ndmc.clone(), cfg.rci.firmware);
    // Без хуков: события здесь никто не ждёт, а отказ spool или скриптов отменил бы удаление.
    let ndms = facade::connect(cfg, store.clone());
    // Снятие длится минутами; отложенное до конца сохранение — одно, и только снятого.
    let hold = ndms.saver().hold_for_edit().await;
    let paths = Paths { run: under(root, RUN_DIR), data: data_dir.join("modules"), fetch: fetch_bin()? };
    let run = paths.run.clone();
    let (cs_path, data) = (paths.run.join(CORE_SOCK_FILE), paths.data.clone());
    let auth_file = paths.run.join(AUTH_FILE);
    failed.extend(sys::tmpfs::remove(&auth_file).err().map(|e| format!("{}: {e}", auth_file.display())));
    let listener = coresock::bind(&paths.run);
    let modules = module::spawn(reg.clone(), paths, bus.clone(), None, Boot::Held);
    // Закрыть порт можно и без WAN, а открывать здесь некому.
    let ports = Ports::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), under(root, "/proc"), tokio::sync::watch::channel(tunnel::wan::Wans::default()).1);
    // Без `start`: здесь только снимают, вход не занимается.
    let ingress = Ingress::new(ingress::ADDR, ingress::MAX_CONNS, modules.clone());
    let nginx = Nginx::new(root.to_owned(), run, runner.clone());
    let publications = Publications::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), publications::Cfg { proc: under(root, "/proc"), ingress, nginx, fixed: None });
    let cs = match listener {
        Ok(cl) => {
            let r = coresock::router(CoreSock { tunnels: None, guests: None, ndms: ndms.clone(), store: store.clone(), bus: bus.clone(), modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone() });
            Some(Server::spawn(|rx| coresock::serve(cl, r, async move {
                let _ = rx.await;
            })))
        }
        // Хук, которому ядро нужно, откажет сам.
        Err(e) => {
            failed.push(e);
            None
        }
    };
    // Каталог выпуска и помощник — для установки: её здесь нет.
    let icfg = install::Cfg { modules: dir.clone(), ndm: ndm.clone(), data, catalog: Arc::new(disk::empty_catalog()), fetch: PathBuf::new(), space: disk::free_space };
    // Модель и версия прошивки нужны только запуску.
    let kmod = Kmod::new(under(root, KMOD_DIR), under(root, "/sys/module"), under(root, "/proc"), None);
    let sys = (under(root, "/sys/class/net"), under(root, "/proc"));
    let w = World { run: runner, ..World::system(ndms.clone(), store.clone(), kmod, sys, None, bus.clone(), Speed::new(root, bus.clone())) };
    let guests = Guests::new(w.clone(), modules.clone());
    let unrestored = Unrestored::load(store.clone(), reg, false).await;
    let ctx = install::Ctx { cfg: icfg, modules, exclusive: exclusive.clone(), ports, publications, guests, unrestored, ndms: ndms.clone(), bus, via: None };
    let refused: BTreeSet<_> = install::remove_all(&ctx).await.into_iter().map(|(n, _)| n).collect();
    if let Some(cs) = cs {
        failed.extend(stop_core_sock(cs, &cs_path, Instant::now() + HTTP_DRAIN_BOUND).await.err());
    }
    failed.extend(install::unmark_all(&ctx).await.err().map(|e| format!("хуки модулей: {}", e.message)));
    if read {
        let left = tokio::task::spawn_blocking(move || disk::remove_modules(&dir)).await.unwrap_or_else(|e| vec![e.into()]);
        if left.is_empty() {
            // Модулей больше нет — права тоже. После каталога: на полном `/opt` место для записи
            // `core.json` освобождает он.
            failed.extend(exclusive.forget_all().await.into_iter().map(|(n, e)| format!("право модуля {n}: {}", e.text())));
            failed.extend(ctx.unrestored.clear_all().await.err());
        }
        failed.extend(left.into_iter().map(|e| format!("каталог модулей {e}")));
        for n in refused.iter().filter(|n| ctx.cfg.modules.join(n.as_str()).symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)) {
            log::info(format_args!("модуль {n}: файлы удалены, несмотря на отказ"));
        }
    }
    // После модулей: их правила и маршруты стоят на интерфейсах туннелей (B25).
    failed.extend(tunnel::uninstall::all(&w).await);
    match w.kmod.unload_idle(&w.sysfs, &*w.run).await {
        Ok(false) if w.kmod.loaded() => log::info("модуль ядра amneziawg занят и остался до перезагрузки"),
        Ok(_) => {}
        Err(e) => failed.push(e.to_string()),
    }
    drop(hold);
    // Снятое прежним `cleanup`, который прервали до сохранения, иначе вернулось бы с перезагрузкой.
    ndms.saver().request();
    if ndms.close().await.is_err() {
        failed.push("конфигурация NDMS могла не попасть во флеш (причина — выше)".to_owned());
    }
    failed.extend(blocking(move || hooks::remove(&ndm)).await.err().map(|e| format!("скрипты хуков ndm: {e}")));
    // Последними: с токеном идёт и сохранение.
    if let Some(ndmc) = ndmc.filter(|_| fw.is_some_and(|f| f.supports_token())) {
        for desc in [TOKEN_DESCRIPTION, CLI_TOKEN_DESCRIPTION] {
            failed.extend(token::revoke_all(&*ndmc, desc).await);
        }
    }
    let at = root.to_owned();
    failed.extend(tokio::task::spawn_blocking(move || leftovers::remove(&at)).await.unwrap_or_else(|e| vec![e.to_string()]));
    if known {
        log::info(format_args!("остались настройки: {}, записей туннелей: {}", data_dir.display(), store.get().tunnels.len()));
    } else {
        log::warn(format_args!(
            "{} не прочитан и остался как был. Без него не найти, проверьте сами: записи KeenDNS (ip http proxy) на 127.0.0.1:{} и на порт панели (если его не меняли — {}); интерфейсы туннелей, с описания которых снята метка [awgm:…]. Маршруты до серверов туннелей уйдут с перезагрузкой роутера",
            data_dir.join(CORE_FILE).display(), ingress::ADDR.port(), data::Listen::default().port
        ));
    }
    if let Some(hint) = firc::left_off(root, data_dir) {
        log::info(hint);
    }
    if failed.is_empty() { Ok(()) } else { Err(escape(&failed.join("; "))) }
}

#[cfg(test)]
mod tests;
