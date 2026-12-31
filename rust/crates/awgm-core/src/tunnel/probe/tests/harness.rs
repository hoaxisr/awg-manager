//! Заготовки тестов пробы: локальный сервер и запуск.

use super::*;

/// Сервер на один запрос; ответ — дословно, соединение держится, пока его не закроет клиент.
pub(super) async fn serve(reply: String) -> String {
    serve_with(|_| reply).await
}

/// То же, а ответ выбирается по заголовкам запроса (в нижнем регистре).
pub(super) async fn serve_with(reply: impl FnOnce(&str) -> String + Send + 'static) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/x", l.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let (head, _) = read_req(&mut s).await.unwrap();
        assert!(head.starts_with("get /x http/1.1\r\n"), "{head}");
        let _ = s.write_all(reply(&head).as_bytes()).await;
        let _ = read_req(&mut s).await;
    });
    url
}

pub(super) fn spec(method: CheckMethod, target: String) -> ProbeSpec {
    ProbeSpec { iface: "lo".into(), dns: vec![], method, target, exclude_colos: vec![] }
}

pub(super) async fn run(s: ProbeSpec) -> Outcome {
    NetProbe::new(Arc::new(FakeResolve::default())).run(s).await
}

pub(super) async fn http(reply: String) -> Outcome {
    run(spec(CheckMethod::Http, serve(reply).await)).await
}

pub(super) fn trace(colo: &str, warp: &str) -> String {
    format!("fl=1f1\nh=cp.cloudflare.com\nip=203.0.113.77\nts=1.0\ncolo={colo}\nloc=fi\ntls=off\n{warp}gateway=off\n")
}

pub(super) async fn warp(body: &str, exclude: &[&str]) -> Outcome {
    let url = serve(resp("200 OK", "", body)).await;
    run(ProbeSpec { exclude_colos: exclude.iter().map(|c| (*c).to_owned()).collect(), ..spec(CheckMethod::Warp, url) }).await
}
