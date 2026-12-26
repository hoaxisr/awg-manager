//! Модуль FIRC (BEHAVIOR.md): старт по MODULES.md §4, статус интеграции,
//! события ядра и штатная остановка. Сетевой движок на этом этапе не
//! запускается (B35 закрыт до совместимого релиза, разрешение ядра — B7).

mod api;
mod data;

use std::future::Future;
use std::path::PathBuf;

use awgm_proto::env::Env;
use awgm_proto::exit;
use awgm_proto::log;
use awgm_proto::module;
use awgm_proto::start::{self, hold};

const NAME: &str = "firc";
/// Корень системы на роутере; тесты подставляют временный каталог.
const PACKAGE_ROOT: &str = "/";

fn main() {
    // B39: своего в системе модуль пока не создаёт — снимать нечего.
    start::main(async { exit::OK }, run)
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
/// Сокет слушается с самого начала: до `ready` ядро к модулю запросов не проксирует (§4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    run_at(PathBuf::from(PACKAGE_ROOT), get, stop).await
}

async fn run_at(root: PathBuf, get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let load = |env: &Env| awgm_store::load::<data::Data>(env.data_file.clone(), data::FIRC_SCHEMA, |w| log::warn(w));
    // B7: по `stop` новых соединений нет, запросы в полёте дорабатывают.
    module::run(NAME, get, stop, load, |core, _store| (api::router(api::St { root }), hold(core))).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::rig::{Rig, Running};
    use awgm_devkit::wired::{foreign_core, refuses_bad_data, wired};
    use awgm_mod_firc::MINIMUM_VERSION;
    use awgm_proto::VERSION;
    use awgm_proto::events::{CoreEvent, HookName};
    use awgm_proto::manifest::{Capability, Manifest, stamp};
    use serde_json::{Value, json};
    use std::path::Path;

    async fn rig(name: &str) -> Rig {
        Rig::new(name, NAME).await
    }

    /// Корень системы, под которым модуль ищет пакет.
    fn package_root(h: &Rig) -> PathBuf {
        h.d.join("root")
    }

    async fn started(h: &Rig) -> Running {
        let root = package_root(h);
        h.started(|get, stop| run_at(root, get, stop)).await
    }

    async fn status(h: &Rig) -> (u16, Value) {
        h.call("GET", api::STATUS_PATH, "").await
    }

    fn write_control(root: &Path, version: &str) {
        let info = root.join("opt/lib/opkg/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("firc.control"), format!("Package: firc\nVersion: {version}\n")).unwrap();
    }

    // B39: каркас подключён.
    #[tokio::test]
    async fn firc_is_wired() {
        wired(async || rig("wired").await, run, api::STATUS_PATH).await;
    }

    // B39. Пишущих ручек у модуля нет. Мутация: `api::router` без `routes::same_version` → красный.
    #[tokio::test]
    async fn firc_b39_refuses_a_foreign_core() {
        let h = rig("foreign").await;
        foreign_core(&h, h.started(run).await, api::STATUS_PATH, &[]).await;
    }

    // B39. Состояние пакета читается в момент запроса: готовый пакет, версия ниже той, что нужна
    // запуску (B35), и бинарь без пакета; модуль остаётся готовым и не меняет файл данных.
    // Мутации: статус сверяет с "0.9.1"; лишний запрос к ядру на старте → красный.
    #[tokio::test]
    async fn firc_b39_status_reports_package_states_without_stopping_module() {
        let h = rig("b39pkg").await;
        let m = started(&h).await;
        assert_eq!(h.requests(), ["GET /events", "POST /ready"]);
        // Пакета нет — модуль всё равно готов.
        assert_eq!(status(&h).await, (200, json!({"state": "absent", "minVersion": MINIMUM_VERSION})));
        let root = package_root(&h);
        write_control(&root, "0.10.0-1");
        let (st, v) = status(&h).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v, json!({"state": "ready", "version": "0.10.0-1", "minVersion": MINIMUM_VERSION}));
        write_control(&root, "0.9.2-1");
        let (st, v) = status(&h).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["state"], "unsupported");
        assert_eq!(v["version"], "0.9.2-1");
        assert!(v["reason"].as_str().unwrap().contains("0.9.2-1"), "{v}");
        std::fs::remove_dir_all(root.join("opt/lib/opkg/info")).unwrap();
        std::fs::create_dir_all(root.join("opt/sbin")).unwrap();
        std::fs::write(root.join("opt/sbin/fircd"), b"x").unwrap();
        let (st, v) = status(&h).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["state"], "unsupported");
        assert!(v.get("version").is_none(), "{v}");
        assert!(v["reason"].as_str().unwrap().contains("opt/sbin/fircd"), "{v}");
        assert!(!h.data().exists());
        assert!(!m.task.is_finished(), "модуль должен оставаться готовым");
        assert_eq!(m.stop().await, exit::OK);
    }

    // B39. Ошибка чтения установки — 500 `internal` в формате контракта; модуль жив.
    #[tokio::test]
    async fn firc_b39_status_read_error_is_internal_and_module_stays_ready() {
        let h = rig("b39err").await;
        let root = package_root(&h);
        std::fs::create_dir_all(root.join("opt/lib/opkg")).unwrap();
        std::fs::write(root.join("opt/lib/opkg/info"), b"not a directory").unwrap();
        let m = started(&h).await;
        let (st, v) = status(&h).await;
        assert_eq!(st, 500, "{v}");
        assert_eq!(v["code"], "internal");
        assert!(v["message"].as_str().unwrap().contains("opt/lib/opkg/info"), "{v}");
        assert!(!m.task.is_finished());
        assert_eq!(m.stop().await, exit::OK);
    }

    // B8/B39. Мутация: продолжать старт при отказе загрузки → красный.
    #[tokio::test]
    async fn firc_b39_corrupt_or_newer_data_exits_78_untouched() {
        let cases = [
            (r#"{"schema":1"#, "строка 1"),
            (r#"{"schema":1,"note":"x"}"#, "note"),
            (r#"{"schema":2}"#, "schema 2"),
            ("{}", "нет поля schema"),
        ];
        refuses_bad_data(&rig("b39data").await, run, &cases).await;
    }

    // B39. Манифест: имя, бинарь, схема, группа, пустые права/ресурсы/меню/потоки.
    #[test]
    fn firc_b39_manifest_is_valid_and_minimal() {
        let src = include_bytes!("../manifest.json");
        let m = Manifest::parse(&stamp(src, VERSION).unwrap()).unwrap();
        assert_eq!(m.name.as_str(), NAME);
        assert_eq!(m.version, VERSION);
        assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
        assert_eq!(m.capabilities, Vec::<Capability>::new());
        assert!(m.resources.is_empty());
        assert!(m.streams.is_empty());
        assert!(m.public.is_empty());
        assert!(m.menu.is_empty());
        assert!(m.ui.routes.is_empty());
        assert_eq!(m.schema, data::FIRC_SCHEMA);
        let x = m.exclusive.unwrap();
        assert_eq!(x.group, "routing");
        assert!(x.locks.is_empty());
    }

    // B39: статус не мешает событиям ядра; неизвестные события игнорируются без чтения таблиц.
    #[tokio::test]
    async fn firc_b39_ignores_unrelated_events() {
        let h = rig("b39ev").await;
        let m = started(&h).await;
        let start = h.fake.requests().len();
        h.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
        h.fake.emit(CoreEvent::Viewers { present: true });
        // События дойдут до модуля; после них он по-прежнему отвечает на статус.
        assert_eq!(status(&h).await.0, 200);
        assert_eq!(h.fake.requests().len(), start, "события и статус не ходят в ядро");
        assert_eq!(m.stop().await, exit::OK);
    }
}
