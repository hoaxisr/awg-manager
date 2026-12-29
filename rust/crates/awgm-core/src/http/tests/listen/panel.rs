//! Имя панели в KeenDNS: ручки и перевод записи за адресом (publications.md, B27–B29).

use super::*;

const RECORDS: &str = "/rci/show/rc/ip/http";

impl Api {
    async fn panel_call(&self, method: &str, path: &str) -> (u16, Value) {
        let extra = [("cookie", self.x.login()), ("origin", format!("http://{}", self.p.at(1)))];
        let (s, _, v) = self.send(method, path, self.p.at(1), &extra, "").await;
        (s, v)
    }

    /// Открывает панель по имени `awgm`.
    async fn opened(&self) {
        self.x._f.ndns(Some(("h", "keenetic.pro")));
        assert_eq!(self.panel_call("PUT", "/api/publications/awgm").await.0, 204);
        assert_eq!(self.led(), self.p.port.to_string());
    }

    /// Порт, на который ведёт запись.
    fn led(&self) -> String {
        self.x._f.proxies(|p| p["awgm"]["upstream"]["port"].as_str().unwrap().to_owned())
    }

    async fn until_led(&self, port: u16) {
        until(|| (self.led() == port.to_string()).then_some(())).await;
    }
}

// Мутации: `PUT` мимо таблицы; причина отказа не своя → красный.
#[tokio::test]
async fn http_panel_name() {
    let a = api().await;
    a.x._f.ndns(Some(("h", "keenetic.pro")));
    for name in ["apply", "awgm"] {
        assert_eq!(a.panel_call("PUT", &format!("/api/publications/{name}")).await.0, 204, "{name}");
        let (_, v) = a.panel_call("GET", "/api/publications").await;
        assert_eq!(v["panel"], json!({"name": name, "state": "applied", "fqdn": format!("{name}.h.keenetic.pro")}));
        assert_eq!(v["items"], json!([]));
        if name == "apply" {
            let (s, v) = a.panel_call("PUT", "/api/publications/awgm").await;
            assert_eq!(why(s, &v), (409, "conflict", "panel"));
            assert_eq!(a.panel_call("DELETE", "/api/publications/apply").await.0, 204);
        }
    }
    assert_eq!(a.panel_call("PUT", "/api/publications/admin").await.0, 400);
}

// Роутер не прочитан: `error` — код и слова. Мутации: строкой; другой код → красный.
#[tokio::test]
async fn http_publications_unread_router() {
    let a = api().await;
    a.x._f.get_rule(RECORDS, Reply::Http { status: 500, detail: "0x1" });
    let (_, v) = a.panel_call("GET", "/api/publications").await;
    assert_eq!(v["error"]["code"], "router", "{v}");
    assert!(v["error"]["message"].as_str().is_some_and(|m| m.contains("500")), "{v}");
}

// Запись переводит только состоявшееся подтверждение, и после него. Мутации: перевода нет; перевод до подтверждения
// или при отказе → красный.
#[tokio::test]
async fn http_panel_name_follows_confirm() {
    let a = api().await;
    a.opened().await;
    let (new, token) = a.changing().await;
    let was = a.x._f.gets(RECORDS);
    assert_eq!(a.confirm_at(lo(OLD, new), &"0".repeat(64)).await.0, 403);
    assert_eq!(a.confirm_at(lo(OLD, new), &token).await.0, 204);
    a.until_led(new).await;
    // Сведения идут по очереди: лишнее было бы раньше этого.
    assert_eq!(a.x._f.gets(RECORDS) - was, 1);
}

// Вкладку закрыли сразу после отправки. Мутация: подтверждение без своей задачи → красный.
#[tokio::test]
async fn http_panel_name_follows_dropped_confirm() {
    let a = api().await;
    a.opened().await;
    let (new, token) = a.changing().await;
    tokio::select! {
        biased;
        _ = a.confirm_at(lo(OLD, new), &token) => panic!("ответ раньше обрыва"),
        () = std::future::ready(()) => {}
    }
    a.until_led(new).await;
}
