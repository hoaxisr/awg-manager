//! Что роутер модуля отвечает сам, до его ручек: незнакомый путь и метод.

use axum::Router;

use crate::error::Code;
use crate::fail::Fail;

/// Незнакомый путь и метод — в форме контракта (MODULES.md §0). Звать после всех `route`: метод
/// сверяется только у путей, которые уже есть.
pub fn refusals<S: Clone + Send + Sync + 'static>(app: Router<S>) -> Router<S> {
    app.fallback(|| async { Fail::common(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async { Fail::common(Code::MethodNotAllowed, "метод не поддерживается") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::routing::get;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn ask(method: &str, path: &str) -> (u16, String) {
        let app = refusals(Router::new().route("/a", get(|| async { "свой" })));
        let req = Request::builder().method(method).uri(path);
        let r = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = r.status().as_u16();
        let body = r.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    // Мутации: другой код у любого из отказов; `refusals` раньше `route` → 405 с пустым телом → красный.
    #[tokio::test]
    async fn unknown_path_and_method_in_contract_form() {
        assert_eq!(ask("GET", "/a").await, (200, "свой".into()));
        let (status, body) = ask("POST", "/a").await;
        assert_eq!((status, body.as_str()), (405, r#"{"code":"method_not_allowed","message":"метод не поддерживается"}"#));
        let (status, body) = ask("GET", "/b").await;
        assert_eq!((status, body.as_str()), (404, r#"{"code":"not_found","message":"нет такого пути"}"#));
    }
}
