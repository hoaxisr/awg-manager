//! Модули в отчёте: что о них знает ядро и раздел, который модуль отдаёт о себе сам (`MODULES.md` §6).

use std::time::Duration;

use awgm_proto::DIAGNOSTICS_PATH;
use awgm_proto::events::ModuleState;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::guard::Entry;
use crate::module::{ModuleInfo, Modules, proxy};

/// Срок раздела вместе с телом.
const BOUND: Duration = Duration::from_secs(5);
const BODY_MAX: usize = 256 * 1024;

/// Модули — разом: один молчащий задерживает отчёт на свой срок, а не на сумму.
pub(super) async fn list(modules: &Modules) -> Vec<Value> {
    let jobs: Vec<_> = modules.list().into_iter().map(|m| tokio::spawn(about(modules.clone(), m))).collect();
    let mut out = Vec::with_capacity(jobs.len());
    for j in jobs {
        // Паника в проде роняет процесс; здесь её дал бы только тест.
        out.push(j.await.expect("раздел модуля упал"));
    }
    out
}

async fn about(modules: Modules, m: ModuleInfo) -> Value {
    let mut v = json!({ "name": m.name, "version": m.version, "state": m.state, "reason": m.reason, "stderr": m.stderr_tail });
    if m.state == ModuleState::Running && m.manifest.is_some_and(|x| x.diagnostics) {
        v["diagnostics"] = match timeout(BOUND, section(&modules, m.name.as_str())).await {
            Ok(r) => r.unwrap_or_else(|e| json!({ "error": e })),
            Err(_) => json!({ "error": format!("нет ответа за {BOUND:?}") }),
        };
    }
    v
}

async fn section(modules: &Modules, name: &str) -> Result<Value, String> {
    let req = Request::get(DIAGNOSTICS_PATH).header("host", "localhost").body(Body::empty()).expect("запрос годен");
    let r = proxy::forward(modules, name, Entry::Open, req).await;
    let status = r.status();
    let b = to_bytes(r.into_body(), BODY_MAX).await.map_err(|e| format!("ответ не прочитан, предел {BODY_MAX} байт: {e}"))?;
    if !status.is_success() {
        return Err(format!("ответ {status}: {}", String::from_utf8_lossy(&b)));
    }
    serde_json::from_slice(&b).map_err(|e| format!("ответ не JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use tokio::net::UnixListener;

    use crate::bus::Bus;
    use crate::module::{Boot, Paths, Registry, test_module};
    use crate::testutil::TmpDir;

    // Мутации: без срока, предела, проверки статуса, состояния или поля манифеста; отказ одного обрывает сбор.
    #[tokio::test]
    async fn sections_of_modules_that_have_them() {
        let d = TmpDir::new("diagmod");
        let names = ["big", "fails", "good", "html", "silent", "stuck", "waits"];
        let mods = names.map(|n| {
            let mut m = test_module(&d, n, "exec sleep 1000");
            Arc::make_mut(&mut m.manifest).diagnostics = n != "silent";
            m
        });
        let paths = Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") };
        let m = crate::module::spawn(Registry::of(mods.into()), paths, Bus::new("t".into()), None, Boot::Run);
        for n in names {
            if n != "waits" {
                m.ready(&n.parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
            }
            let answer = move || async move {
                match n {
                    "big" => "1".repeat(BODY_MAX + 1).into_response(),
                    "fails" => (StatusCode::INTERNAL_SERVER_ERROR, "сломан").into_response(),
                    "html" => "<p>".into_response(),
                    "stuck" => std::future::pending().await,
                    _ => r#"{"engine":"up"}"#.into_response(),
                }
            };
            // После запуска: он снимает прежний файл сокета.
            let l = UnixListener::bind(m.sock(n).unwrap()).unwrap();
            tokio::spawn(async move { axum::serve(l, Router::new().route("/diagnostics", get(answer))).await });
        }
        tokio::time::pause();
        let got = list(&m).await;
        tokio::time::resume();
        let of = |n: &str| got.iter().find(|v| v["name"] == n).unwrap();
        assert_eq!(of("good")["diagnostics"], json!({ "engine": "up" }));
        assert_eq!(of("good")["state"], "running");
        for quiet in ["silent", "waits"] {
            assert!(of(quiet).get("diagnostics").is_none(), "{got:?}");
        }
        for (n, why) in [("big", "предел 262144"), ("fails", "500 Internal Server Error: сломан"), ("html", "не JSON"), ("stuck", "нет ответа за 5s")] {
            let e = of(n)["diagnostics"]["error"].as_str().unwrap();
            assert!(e.contains(why), "{n}: {e}");
        }
        m.shutdown().await;
    }
}
