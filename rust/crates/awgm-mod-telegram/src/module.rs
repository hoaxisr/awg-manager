//! Запуск и удаление модуля `telegram` по контракту `MODULES.md §4`:
//! окружение → файл данных (`awgm-store`) → Unix-сокет `0600` → `GET /events` до `connected`
//! → стартовая сходимость (WAN-файрвол → MTProto → TProxy) → `POST /ready` → события ядра;
//! `SIGTERM` → `0`, обрыв событий → `75`, хук `uninstall` → идемпотентное снятие правил WAN-файрвола.

use std::future::Future;
use std::sync::Arc;

use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use awgm_proto::start::{bind, fail, next, ready, serve};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::api;
use crate::config::{CURRENT_SCHEMA_VERSION, TelegramConfig};
use crate::events::IfaceHookKind;
use crate::executor::MtprotoExecutor;
use crate::log;
use crate::ports::PortPolicy;
use crate::service::{
    LiveEventKind, SystemUpstreamHealthProber, TelegramService, UpstreamHealthProber,
    WanFirewallController, read_total_ram_mb,
};
use crate::wan_firewall::{WanFirewallLayout, WanFirewallManager};

/// Имя модуля, совпадающее с `manifest.json` и `MODULES.md §0`.
pub const NAME: &str = "telegram";

/// Код выхода хука `uninstall`, если внешние правила WAN-файрвола не удалось снять.
const UNINSTALL_LEFT: u8 = 1;

/// Идемпотентный хук удаления (`awgm-mod-telegram uninstall`, `MODULES.md §4`):
/// снимает собственный netfilter-хук и живые правила `AWGM_TG_MTPROTO_WAN` в `iptables`,
/// не открывает `AWGM_MODULE_SOCK`, не требует валидного `AWGM_DATA_FILE` и не вызывает `POST /ready`.
pub fn uninstall(get: impl Fn(&str) -> Option<String>) -> u8 {
    let wan = WanFirewallManager::with_system_runner(
        WanFirewallLayout::router_default(),
        PortPolicy::default(),
    );
    uninstall_with_wan_firewall(get, &wan)
}

/// Хук удаления с внедряемым контроллером WAN-файрвола (для офлайн-тестов).
pub fn uninstall_with_wan_firewall(
    _get: impl Fn(&str) -> Option<String>,
    wan_firewall: &dyn WanFirewallController,
) -> u8 {
    match wan_firewall.sync_direct_wan(None) {
        Ok(_) => {
            log::info("uninstall: внешние правила WAN-файрвола модуля telegram сняты");
            exit::OK
        }
        Err(err) => {
            log::error(format_args!("uninstall: {err}"));
            UNINSTALL_LEFT
        }
    }
}

/// Полный жизненный цикл процесса модуля; возвращает код выхода.
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let wan: Arc<dyn WanFirewallController> = Arc::new(WanFirewallManager::with_system_runner(
        WanFirewallLayout::router_default(),
        PortPolicy::default(),
    ));
    run_with_wan_firewall(get, stop, wan).await
}

/// Полный жизненный цикл процесса модуля с внедряемым контроллером WAN-файрвола (для тестов).
pub async fn run_with_wan_firewall(
    get: impl Fn(&str) -> Option<String>,
    stop: impl Future<Output = ()>,
    wan_firewall: Arc<dyn WanFirewallController>,
) -> u8 {
    run_with_deps(
        get,
        stop,
        wan_firewall,
        Arc::new(SystemUpstreamHealthProber::default()),
    )
    .await
}

/// Полный жизненный цикл процесса модуля с внедряемыми WAN-файрволом и B36-пробером (для тестов).
pub async fn run_with_deps(
    get: impl Fn(&str) -> Option<String>,
    stop: impl Future<Output = ()>,
    wan_firewall: Arc<dyn WanFirewallController>,
    health_prober: Arc<dyn UpstreamHealthProber>,
) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let store = match awgm_store::load::<TelegramConfig>(
        env.data_file.clone(),
        CURRENT_SCHEMA_VERSION,
        |w| log::warn(w),
    ) {
        Ok(store) => store,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(listener) => listener,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let engines = MtprotoExecutor::new(&env.module_dir, &env.run_dir);
    let service = match TelegramService::with_deps(
        store,
        core.clone(),
        env.run_dir.clone(),
        read_total_ram_mb(),
        PortPolicy::default(),
        engines.clone(),
        wan_firewall,
        health_prober,
    ) {
        Ok(service) => Arc::new(service.with_fetch_bin(env.fetch.clone())),
        Err(e) => return fail(exit::CONFIG, e),
    };
    let app = api::router(Arc::clone(&service), &engines);
    let server = serve(listener, app);

    let code = tokio::select! {
        () = stop => exit::OK,
        c = lifecycle(&core, &service) => c,
    };
    // B42: сначала закрываем HTTP-сокет, затем service.shutdown() останавливает
    // TProxy, и только после него — MTProto.
    server.close().await;
    service.shutdown().await;
    code
}

fn convert_hook(hook: HookName) -> IfaceHookKind {
    match hook {
        HookName::IfCreated => IfaceHookKind::Created,
        HookName::IfDestroyed => IfaceHookKind::Destroyed,
        HookName::IfLayerChanged => IfaceHookKind::LayerChanged,
        HookName::IfIpChanged => IfaceHookKind::IpChanged,
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn lifecycle(core: &Core, service: &Arc<TelegramService>) -> u8 {
    let mut events = match core.events().await {
        Ok(events) => events,
        Err(gone) => return fail(exit::CORE_GONE, gone),
    };
    loop {
        match next(&mut events).await {
            Ok(CoreEvent::Connected { instance_id, .. }) => {
                if let Err(e) = service.record_core_connected(instance_id) {
                    return fail(exit::CORE_GONE, e);
                }
                break;
            }
            Ok(_) => {}
            Err(code) => return code,
        }
    }

    if let Err(e) = service.converge_startup().await {
        service.shutdown().await;
        return fail(exit::CONFIG, format_args!("старт модуля: {e}"));
    }
    if let Err(code) = ready(core).await {
        service.shutdown().await;
        return code;
    }
    service.set_ready(true);

    // Обработчик живых событий вынесен в отдельную задачу, чтобы чтение `GET /events`
    // немедленно фиксировало новый `connected`/`instance_id` и инвалидировало
    // выполняющиеся в этот момент неатомарные GET-запросы ядра.
    let (live_tx, mut live_rx) = mpsc::unbounded_channel::<LiveEventKind>();
    let live_service = Arc::clone(service);
    let _live_worker = AbortOnDrop(tokio::spawn(async move {
        while let Some(kind) = live_rx.recv().await {
            live_service.converge_live(kind).await;
        }
    }));

    loop {
        match next(&mut events).await {
            Ok(CoreEvent::Connected {
                core_version,
                instance_id,
            }) => {
                if let Err(e) = service.record_core_connected(instance_id.clone()) {
                    log::warn(format_args!("некорректный instance_id в connected: {e}"));
                    continue;
                }
                let _ = live_tx.send(LiveEventKind::Connected {
                    core_version,
                    instance_id,
                });
            }
            Ok(CoreEvent::TunnelChanged { id }) => {
                let _ = live_tx.send(LiveEventKind::TunnelChanged { id: id.to_string() });
            }
            Ok(CoreEvent::TunnelDeleted { id }) => {
                let _ = live_tx.send(LiveEventKind::TunnelDeleted { id: id.to_string() });
            }
            Ok(CoreEvent::IfaceChanged { id, hook }) => {
                let _ = live_tx.send(LiveEventKind::IfaceChanged {
                    id,
                    hook: convert_hook(hook),
                });
            }
            Ok(_) => {}
            Err(code) => {
                drop(live_tx);
                drop(_live_worker);
                service.shutdown().await;
                return code;
            }
        }
    }
}
