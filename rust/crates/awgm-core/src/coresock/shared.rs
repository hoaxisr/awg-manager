//! Чтение у соседа (MODULES.md §1): открытое в `shares` его манифеста — тому, кто назвал ключ в `reads`.
//! Запрос соседу — голый `GET`: имя читающего, строка запроса, тело и заголовки не передаются.

use awgm_proto::SHARED_PATH;
use awgm_proto::error::Code;
use awgm_proto::events::{CoreEvent, ModuleState};
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Request, State};
use axum::response::{IntoResponse, Response};
use tokio::time::timeout;

use super::{Caller, St};
use crate::guard::Entry;
use crate::http::ApiError;
use crate::module::{Modules, proxy};

/// Смена состояния соседа `owner` — смена открытого им: по событию на каждый ключ читающего.
pub(super) fn of<'a>(reader: &'a Manifest, owner: &'a ModuleName) -> impl Iterator<Item = CoreEvent> + 'a {
    let theirs = move |k: &&String| k.split_once('.').is_some_and(|(name, _)| name == owner.as_str());
    reader.reads.iter().filter(theirs).map(|k| CoreEvent::SharedChanged { key: k.clone() })
}

pub(super) async fn get(State(st): State<St>, c: Caller, UrlPath(key): UrlPath<String>) -> Response {
    read(&st.s.modules, &c.manifest, &key).await
}

async fn read(modules: &Modules, reader: &Manifest, key: &str) -> Response {
    if !reader.reads.iter().any(|k| k == key) {
        return ApiError::new(Code::CapabilityMissing, format!("{key} нет в reads манифеста"))
            .with_details(serde_json::json!({ "capability": "reads" }))
            .into_response();
    }
    // Открывший — имя до первой точки; `shares` начинаются с имени своего модуля (проверяет манифест).
    let owner = key.split_once('.').map_or("", |(name, _)| name);
    if !modules.manifest(owner).is_some_and(|m| m.shares.iter().any(|k| k == key)) {
        return ApiError::new(Code::NotFound, format!("{key} никто не открывает")).into_response();
    }
    let req = Request::get(format!("{SHARED_PATH}/{key}")).header("host", "localhost").body(Body::empty()).expect("ключ из манифеста годен в пути");
    // Молчит только запущенный: остальным `forward` отвечает сразу.
    timeout(proxy::BOUND, proxy::forward(modules, owner, Entry::Open, req)).await.unwrap_or_else(|_| proxy::unavailable(owner, ModuleState::Running))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::to_bytes;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use serde_json::{Value, json};

    use super::*;
    use crate::module::test_module;
    use crate::testutil::{TmpDir, modules_up, serve_module};

    async fn answer(r: Response) -> (StatusCode, Value) {
        let s = r.status();
        (s, serde_json::from_slice(&to_bytes(r.into_body(), 1 << 16).await.unwrap()).unwrap())
    }

    // Мутации: без проверки `reads` или `shares`; без срока; владелец не из ключа; путь или имя читающего не те.
    #[tokio::test]
    async fn neighbour_is_asked_only_for_what_both_manifests_name() {
        let d = TmpDir::new("shared");
        let names = ["mute", "other", "starts"];
        let mods = names.map(|n| {
            let mut m = test_module(&d, n, "exec sleep 1000");
            Arc::make_mut(&mut m.manifest).shares = vec![format!("{n}.x")];
            m
        });
        let m = modules_up(&d, mods.into());
        for n in ["mute", "other"] {
            m.ready(&n.parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        }
        let asked: Arc<Mutex<Vec<(String, HeaderMap)>>> = Arc::default();
        for n in names {
            let seen = asked.clone();
            let ans = move |req: Request| async move {
                seen.lock().unwrap().push((req.uri().to_string(), req.headers().clone()));
                if n == "mute" {
                    std::future::pending::<()>().await;
                }
                (StatusCode::ACCEPTED, r#"{"v":1}"#)
            };
            serve_module(&m, n, Router::new().route("/shared/{key}", get(ans)));
        }
        let mut reader = crate::grant::manifest(&[]);
        reader.reads = ["other.x", "other.hidden", "absent.x", "starts.x", "mute.x"].map(str::to_owned).into();

        let (s, v) = answer(read(&m, &reader, "other.x").await).await;
        assert_eq!((s, v), (StatusCode::ACCEPTED, json!({ "v": 1 })), "ответ соседа — как есть");
        {
            let asked = asked.lock().unwrap();
            let (uri, headers) = &asked[0];
            assert_eq!(uri, "/shared/other.x");
            assert!(headers.get(awgm_proto::HEADER_MODULE).is_none() && headers.contains_key(awgm_proto::HEADER_CORE_VERSION), "{headers:?}");
        }
        for (key, status, code) in [
            ("other.y", 403, "capability_missing"),
            ("other.hidden", 404, "not_found"),
            ("absent.x", 404, "not_found"),
        ] {
            let (s, v) = answer(read(&m, &reader, key).await).await;
            assert_eq!((s.as_u16(), v["code"].as_str()), (status, Some(code)), "{key}: {v}");
        }
        assert_eq!(asked.lock().unwrap().len(), 1, "отказ ядра — до соседа");
        assert_eq!(answer(read(&m, &reader, "other.y").await).await.1["details"], json!({ "capability": "reads" }));
        let (s, v) = answer(read(&m, &reader, "starts.x").await).await;
        assert_eq!((s.as_u16(), &v["details"]), (503, &json!({ "state": "starting" })), "{v}");
        tokio::time::pause();
        let from = tokio::time::Instant::now();
        // Без срока чтение не кончается: остановленные часы доводят до этой границы сразу.
        let asked_mute = timeout(Duration::from_secs(60), read(&m, &reader, "mute.x")).await.expect("срока нет");
        let (s, v) = answer(asked_mute).await;
        assert_eq!((s.as_u16(), &v["code"], &v["details"]), (503, &json!("module_unavailable"), &json!({ "state": "running" })), "{v}");
        assert_eq!(from.elapsed().as_secs(), 5);
        tokio::time::resume();
        m.shutdown().await;
    }
}
