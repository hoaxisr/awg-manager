//! Что роутер модуля отвечает сам, до его ручек: незнакомый путь и метод, чужая версия ядра.

use axum::Router;
use axum::extract::Request;
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};

use crate::error::Code;
use crate::fail::Fail;
use crate::{HEADER_CORE_VERSION, VERSION};

/// Незнакомый путь и метод — в форме контракта (MODULES.md §0). Звать после всех `route`: метод
/// сверяется только у путей, которые уже есть.
pub fn refusals<S: Clone + Send + Sync + 'static>(app: Router<S>) -> Router<S> {
    app.fallback(|| async { Fail::common(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async { Fail::common(Code::MethodNotAllowed, "метод не поддерживается") })
}

/// Запрос принимается только от ядра своей версии (MODULES.md §4 «Работа»); нет заголовка — тоже
/// несовпадение. Звать последней: закрыто то, что уже есть. Сторонний модуль версию не сверяет.
pub fn same_version<S: Clone + Send + Sync + 'static>(app: Router<S>) -> Router<S> {
    app.layer(from_fn(check))
}

async fn check(req: Request, next: Next) -> Response {
    let got = req.headers().get(HEADER_CORE_VERSION).and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        let msg = format!("версия ядра {}, модуля {VERSION}", got.unwrap_or("не указана"));
        return Fail::common(Code::VersionMismatch, msg).into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn ask(method: &str, path: &str, version: Option<&str>) -> (u16, String) {
        let app = same_version(refusals(Router::new().route("/a", get(|| async { "свой" }))));
        let mut req = Request::builder().method(method).uri(path);
        if let Some(v) = version {
            req = req.header(HEADER_CORE_VERSION, v);
        }
        let r = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = r.status().as_u16();
        let body = r.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    // Мутации: другой код у любого из отказов; `refusals` раньше `route` → 405 с пустым телом → красный.
    #[tokio::test]
    async fn unknown_path_and_method_in_contract_form() {
        assert_eq!(ask("GET", "/a", Some(VERSION)).await, (200, "свой".into()));
        let (status, body) = ask("POST", "/a", Some(VERSION)).await;
        assert_eq!((status, body.as_str()), (405, r#"{"code":"method_not_allowed","message":"метод не поддерживается"}"#));
        let (status, body) = ask("GET", "/b", Some(VERSION)).await;
        assert_eq!((status, body.as_str()), (404, r#"{"code":"not_found","message":"нет такого пути"}"#));
    }

    // Мутации: нет заголовка — годно; сверка не на всех путях; версии в тексте местами → красный.
    #[tokio::test]
    async fn foreign_core_version_is_409_everywhere() {
        for (version, said) in [(Some("0.0.0"), "0.0.0"), (None, "не указана")] {
            for (method, path) in [("GET", "/a"), ("POST", "/a"), ("GET", "/b")] {
                let want = format!(r#"{{"code":"version_mismatch","message":"версия ядра {said}, модуля {VERSION}"}}"#);
                assert_eq!(ask(method, path, version).await, (409, want), "{method} {path}");
            }
        }
    }
}
