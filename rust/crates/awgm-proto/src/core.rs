//! Клиент модуля к `core.sock` (MODULES.md §1–2): соединение на запрос, заголовок
//! `Awgm-Module` в каждом, поток событий с одним переподключением.

use std::num::NonZeroU16;
use std::path::PathBuf;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Method, Request, Response, header};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::env::Env;
use crate::error::ErrorBody;
use crate::exclusive::ExclusiveState;
use crate::events::{Blocked, CoreEvent, Dep, Publish, Ready};
use crate::name::ModuleName;
use crate::ndms::{AclSet, CreateIface, CreatedIface, IfaceOut, WriteReply, WriteReq};
use crate::ports::{PortState, PortView, Proto};
use crate::publications::{Label, PublicationPut, PublicationView, Route};
use crate::tunnel::{Tunnel, TunnelId};
use crate::{CONTRACT, HEADER_MODULE, VERSION};

/// Срока на запросы нет: смерть ядра закрывает сокет, вызов кончается обрывом
/// (`Transport`), поток событий — `CoreGone` (MODULES.md §2).
#[derive(Debug, Clone)]
pub struct Core {
    sock: PathBuf,
    module: ModuleName,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreError {
    /// Ответ ядра не 2xx с телом ошибки контракта.
    Api { status: u16, body: ErrorBody },
    /// Нет соединения, обрыв или ответ не по контракту.
    Transport(String),
}

/// Поток событий не восстановился: выход с `exit::CORE_GONE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreGone;

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CoreError::Api { status, body } => write!(f, "ядро отказало: {status} {}: {}", body.code, body.message),
            CoreError::Transport(e) => write!(f, "обмен с ядром не удался: {e}"),
        }
    }
}

impl std::error::Error for CoreError {}

impl std::fmt::Display for CoreGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("поток событий ядра оборвался и не восстановился")
    }
}

impl std::error::Error for CoreGone {}

/// Предел кадра SSE, байт. События ядра несут только id и короткие поля (сотни байт);
/// кадр без разделителя длиннее предела — поток сломан, а не повод копить память.
pub const FRAME_MAX: usize = 4096;

/// Кадр SSE длиннее `FRAME_MAX`.
struct Oversized;

/// Открытый `GET /events`.
pub struct Events {
    core: Core,
    body: Incoming,
    /// Принятое, но ещё не разобранное (кадр SSE может прийти частями).
    buf: Vec<u8>,
    /// Начало буфера, уже просмотренное без разделителя: поиск идёт только по новому хвосту.
    seen: usize,
}

impl Core {
    pub fn new(sock: PathBuf, module: ModuleName) -> Core {
        Core { sock, module }
    }

    pub fn from_env(env: &Env, module: ModuleName) -> Core {
        Core::new(env.core_sock.clone(), module)
    }

    pub async fn ready(&self) -> Result<(), CoreError> {
        self.call(Method::POST, "/ready", Some(&Ready { version: VERSION.to_owned(), contract: CONTRACT })).await.map(drop)
    }

    pub async fn blocked(&self, dep: Dep) -> Result<(), CoreError> {
        self.call(Method::POST, "/blocked", Some(&Blocked { dep })).await.map(drop)
    }

    /// Открыть поток; первым придёт `connected`.
    pub async fn events(&self) -> Result<Events, CoreGone> {
        let resp = self.send(Method::GET, "/events", Vec::new()).await.map_err(|_| CoreGone)?;
        if resp.status() != hyper::StatusCode::OK {
            return Err(CoreGone);
        }
        Ok(Events { core: self.clone(), body: resp.into_body(), buf: Vec::new(), seen: 0 })
    }

    pub async fn publish(&self, p: &Publish) -> Result<(), CoreError> {
        self.call(Method::POST, "/events", Some(p)).await.map(drop)
    }

    pub async fn tunnels(&self) -> Result<Vec<Tunnel>, CoreError> {
        self.json(Method::GET, "/tunnels", None::<&()>).await
    }

    pub async fn tunnel(&self, id: &TunnelId) -> Result<Tunnel, CoreError> {
        self.json(Method::GET, &format!("/tunnels/{id}"), None::<&()>).await
    }

    /// Тело — как у `POST /api/tunnels`; создатель — вызывающий модуль (ставит ядро).
    pub async fn create_tunnel(&self, body: &serde_json::Value) -> Result<TunnelId, CoreError> {
        #[derive(serde::Deserialize)]
        struct Created {
            id: TunnelId,
        }
        self.json::<Created>(Method::POST, "/tunnels", Some(body)).await.map(|c| c.id)
    }

    /// Правка своего туннеля; чужой — `403 not_owned`.
    pub async fn edit_tunnel(&self, id: &TunnelId, body: &serde_json::Value) -> Result<(), CoreError> {
        self.call(Method::PUT, &format!("/tunnels/{id}"), Some(body)).await.map(drop)
    }

    pub async fn ndms_interfaces(&self) -> Result<Vec<IfaceOut>, CoreError> {
        self.json(Method::GET, "/ndms/interfaces", None::<&()>).await
    }

    /// `path` — путь RCI без ведущего `/`, например `show/rc/interface/Wireguard2`.
    pub async fn ndms_rci(&self, path: &str) -> Result<serde_json::Value, CoreError> {
        self.json(Method::GET, &format!("/ndms/rci/{}", path_arg(path)?), None::<&()>).await
    }

    pub async fn ndms_write(&self, req: &WriteReq) -> Result<WriteReply, CoreError> {
        self.json(Method::POST, "/ndms/write", Some(req)).await
    }

    pub async fn ndms_create_iface(&self, req: &CreateIface) -> Result<CreatedIface, CoreError> {
        self.json(Method::POST, "/ndms/interfaces", Some(req)).await
    }

    pub async fn ndms_delete_iface(&self, id: &str) -> Result<(), CoreError> {
        self.call(Method::DELETE, &format!("/ndms/interfaces/{}", path_arg(id)?), None::<&()>).await.map(drop)
    }

    /// Полный набор разрешений своего интерфейса; ядро само ставит недостающее и снимает лишнее.
    pub async fn set_acl(&self, id: &str, set: &AclSet) -> Result<AclSet, CoreError> {
        self.json(Method::PUT, &format!("/ndms/interfaces/{}/acl", path_arg(id)?), Some(set)).await
    }

    /// Состояние своей группы. Держателю с занятым чужим замком — 409 `conflict`,
    /// `details.lock`: движок не включать.
    pub async fn exclusive(&self) -> Result<ExclusiveState, CoreError> {
        self.json(Method::GET, "/exclusive", None::<&()>).await
    }

    /// Взять право группы — до включения движка. Занято — 409, `details.holder` или
    /// `details.lock`.
    pub async fn exclusive_take(&self) -> Result<(), CoreError> {
        self.call(Method::POST, "/exclusive", None::<&()>).await.map(drop)
    }

    /// Вернуть право — когда движок остановлен и его правила сняты.
    pub async fn exclusive_free(&self) -> Result<(), CoreError> {
        self.call(Method::DELETE, "/exclusive", None::<&()>).await.map(drop)
    }

    /// Свои порты на WAN.
    pub async fn ports(&self) -> Result<Vec<PortView>, CoreError> {
        self.json(Method::GET, "/ports", None::<&()>).await
    }

    /// Открыть порт на WAN. Внешний адрес слушать только при `Applied`. Занят другим модулем или
    /// чужим процессом — 409 `conflict`.
    pub async fn put_port(&self, proto: Proto, port: NonZeroU16) -> Result<PortView, CoreError> {
        #[derive(serde::Deserialize)]
        struct Put {
            state: PortState,
            #[serde(default)]
            reason: Option<String>,
        }
        let Put { state, reason } = self.json(Method::PUT, &port_path(proto, port), None::<&()>).await?;
        Ok(PortView { proto, port, state, reason })
    }

    /// Отозвать заявку; заявки нет — тоже успех.
    pub async fn delete_port(&self, proto: Proto, port: NonZeroU16) -> Result<(), CoreError> {
        self.call(Method::DELETE, &port_path(proto, port), None::<&()>).await.map(drop)
    }

    /// Свои публикации.
    pub async fn publications(&self) -> Result<Vec<PublicationView>, CoreError> {
        self.json(Method::GET, "/publications", None::<&()>).await
    }

    /// Заявить весь свой набор путей на имени. Чужая пара или чужая запись роутера — 409 `conflict`.
    pub async fn put_publication(&self, name: &Label, routes: &[Route]) -> Result<PublicationView, CoreError> {
        let body = PublicationPut { routes: routes.to_vec() };
        self.json(Method::PUT, &format!("/publications/{name}"), Some(&body)).await
    }

    /// Отозвать свою заявку; заявки нет — тоже успех.
    pub async fn delete_publication(&self, name: &Label) -> Result<(), CoreError> {
        self.call(Method::DELETE, &format!("/publications/{name}"), None::<&()>).await.map(drop)
    }

    async fn json<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&impl Serialize>) -> Result<T, CoreError> {
        let b = self.call(method, path, body).await?;
        serde_json::from_slice(&b).map_err(|e| CoreError::Transport(format!("{path}: ответ не по контракту: {e}")))
    }

    /// Запрос целиком: 2xx — тело, иначе тело ошибки контракта.
    async fn call(&self, method: Method, path: &str, body: Option<&impl Serialize>) -> Result<Bytes, CoreError> {
        let fail = |e: &dyn std::fmt::Display| CoreError::Transport(format!("{path}: {e}"));
        // Типы запросов сериализуются без отказа (строки, числа, Value).
        let body = body.map(|b| serde_json::to_vec(b).expect("тело запроса сериализуется")).unwrap_or_default();
        let resp = self.send(method, path, body).await.map_err(|e| fail(&e))?;
        let status = resp.status();
        let b = resp.into_body().collect().await.map_err(|e| fail(&e))?.to_bytes();
        if status.is_success() {
            return Ok(b);
        }
        match serde_json::from_slice::<ErrorBody>(&b) {
            Ok(body) => Err(CoreError::Api { status: status.as_u16(), body }),
            Err(_) => Err(fail(&format!("{status}: {}", String::from_utf8_lossy(&b)))),
        }
    }

    /// Новое соединение на каждый запрос: пула нет, ядро видит pid отправителя (`SO_PEERCRED`).
    async fn send(&self, method: Method, path: &str, body: Vec<u8>) -> Result<Response<Incoming>, String> {
        let s = tokio::net::UnixStream::connect(&self.sock).await.map_err(|e| format!("{}: {e}", self.sock.display()))?;
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.map_err(|e| e.to_string())?;
        tokio::spawn(conn);
        let mut req = Request::builder().method(method).uri(path).header(header::HOST, "localhost").header(HEADER_MODULE, self.module.to_string());
        if !body.is_empty() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let req = req.body(Full::new(Bytes::from(body))).map_err(|e| e.to_string())?;
        tx.send_request(req).await.map_err(|e| e.to_string())
    }
}

fn port_path(proto: Proto, port: NonZeroU16) -> String {
    format!("/ports/{}/{port}", proto.as_str())
}

/// Аргумент, подставляемый в путь: пустой, `?`, `#`, пробелы и управляющие символы сменили бы смысл
/// запроса — отказ без запроса. Остальное сверяет ядро.
fn path_arg(s: &str) -> Result<&str, CoreError> {
    if s.is_empty() {
        return Err(CoreError::Transport("пустой аргумент пути".into()));
    }
    match s.chars().find(|c| matches!(c, '?' | '#') || c.is_whitespace() || c.is_control()) {
        Some(c) => Err(CoreError::Transport(format!("{s:?}: символ {c:?} в пути недопустим"))),
        None => Ok(s),
    }
}

impl Events {
    /// Следующее известное событие. Комментарии и незнакомые имена пропускаются. Обрыв —
    /// одно немедленное переподключение (первым придёт новый `connected`); не вышло или новый
    /// поток оборвался до первого события — `CoreGone`.
    pub async fn next(&mut self) -> Result<CoreEvent, CoreGone> {
        let mut reconnected = false;
        loop {
            let broken = match self.take() {
                Ok(Some(e)) => return Ok(e),
                Err(Oversized) => true,
                Ok(None) => match self.body.frame().await {
                    Some(Ok(f)) => {
                        if let Ok(d) = f.into_data() {
                            self.buf.extend_from_slice(&d);
                        }
                        false
                    }
                    Some(Err(_)) | None => true,
                },
            };
            if broken {
                if reconnected {
                    return Err(CoreGone);
                }
                reconnected = true;
                *self = self.core.events().await?;
            }
        }
    }

    /// Первое известное событие из полных кадров буфера; разобранные кадры снимаются. Кадр
    /// длиннее `FRAME_MAX` — полный или незаконченный — `Oversized`.
    /// Разделитель — `\n\n`: так пишет ядро (`\r\n` не принимается; CARRY задачам 8/10).
    fn take(&mut self) -> Result<Option<CoreEvent>, Oversized> {
        loop {
            let from = self.seen.saturating_sub(1);
            let Some(i) = self.buf[from..].windows(2).position(|w| w == b"\n\n") else {
                self.seen = self.buf.len();
                return if self.buf.len() > FRAME_MAX { Err(Oversized) } else { Ok(None) };
            };
            let end = from + i + 2;
            if end > FRAME_MAX {
                return Err(Oversized);
            }
            self.seen = 0;
            let frame: Vec<u8> = self.buf.drain(..end).collect();
            let frame = String::from_utf8_lossy(&frame);
            let (mut name, mut data) = (None, Vec::new());
            for line in frame.lines() {
                if let Some(v) = line.strip_prefix("event:") {
                    name = Some(v.strip_prefix(' ').unwrap_or(v));
                } else if let Some(v) = line.strip_prefix("data:") {
                    data.push(v.strip_prefix(' ').unwrap_or(v));
                }
            }
            let Some(name) = name else { continue };
            match CoreEvent::parse(name, &data.join("\n")) {
                Some(Ok(e)) => return Ok(Some(e)),
                Some(Err(why)) => crate::log::warn(format!("событие ядра {name} пропущено: {why}")),
                None => {}
            }
        }
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::{CONTRACT, VERSION};
    use crate::events::{DepKind, HookName};
    use crate::ndms::{AclPair, IfaceClass};
    use crate::testkit::FakeCore;
    use serde_json::json;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Путь сокета в `temp_dir()`; файл снимается при выходе из теста.
    struct Sock(PathBuf);

    impl Sock {
        fn new() -> Sock {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            Sock(std::env::temp_dir().join(format!("awgmp-{}-{}.sock", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed))))
        }
    }

    impl Drop for Sock {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    async fn setup() -> (Sock, FakeCore, Core) {
        let s = Sock::new();
        let fake = FakeCore::start(&s.0).await;
        let core = Core::new(s.0.clone(), "hello".parse().unwrap());
        (s, fake, core)
    }

    fn count(fake: &FakeCore, method: &str, path: &str) -> usize {
        fake.requests().iter().filter(|r| r.method == method && r.path == path).count()
    }

    /// Начало каждого потока: `connected`, затем текущее `viewers` (MODULES.md §2).
    async fn opened(ev: &mut Events) {
        assert!(matches!(ev.next().await, Ok(CoreEvent::Connected { .. })));
        assert_eq!(ev.next().await, Ok(CoreEvent::Viewers { present: false }));
    }

    /// Пример MODULES.md §1 (фикстура `tunnel.rs`) с другим `id`.
    fn tunnel_json(id: &str) -> serde_json::Value {
        let mut v: serde_json::Value = serde_json::from_str(include_str!("../testdata/tunnel.json")).unwrap();
        v["id"] = json!(id);
        v
    }

    // Мутация: убрать заголовок у одного метода → у его записи `module == None`, красный.
    #[tokio::test]
    async fn core_sends_module_header_on_every_call() {
        let (_s, fake, core) = setup().await;
        fake.rule("GET", "/tunnels/", 200, tunnel_json("t-abcdef"));
        fake.rule("GET", "/ndms/interfaces", 200, json!([]));
        fake.rule("GET", "/ndms/rci/", 200, json!({"a":1}));
        fake.rule("POST", "/ndms/write", 200, json!({"replies":[]}));
        fake.rule("POST", "/ndms/interfaces", 201, json!({"id":"Wireguard2","kernel":"nwg2"}));
        fake.rule("DELETE", "/ndms/interfaces/", 204, json!(null));
        core.ready().await.unwrap();
        core.blocked(Dep { kind: DepKind::Iface, id: "Wireguard2".into() }).await.unwrap();
        let mut ev = core.events().await.unwrap();
        opened(&mut ev).await;
        core.publish(&Publish::Invalidate { resource: "hello.note".into(), reason: "r".into() }).await.unwrap();
        assert_eq!(core.tunnels().await.unwrap(), vec![]);
        let id: TunnelId = "t-abcdef".parse().unwrap();
        assert_eq!(core.tunnel(&id).await.unwrap().id, id);
        assert_eq!(core.ndms_interfaces().await.unwrap(), vec![]);
        assert_eq!(core.ndms_rci("show/rc/interface/Wireguard2").await.unwrap(), json!({"a":1}));
        assert_eq!(core.ndms_write(&WriteReq { cmds: vec![json!({})], tolerate: vec![] }).await.unwrap(), WriteReply { replies: vec![] });
        let c = CreateIface { class: IfaceClass::Wireguard, own_id: "srv-1".parse().unwrap(), description: "d".into() };
        assert_eq!(core.ndms_create_iface(&c).await.unwrap(), CreatedIface { id: "Wireguard2".into(), kernel: "nwg2".into() });
        core.ndms_delete_iface("Wireguard2").await.unwrap();
        let got: Vec<(String, String)> = fake.requests().into_iter().map(|r| (r.method, r.path)).collect();
        let want = [
            ("POST", "/ready"),
            ("POST", "/blocked"),
            ("GET", "/events"),
            ("POST", "/events"),
            ("GET", "/tunnels"),
            ("GET", "/tunnels/t-abcdef"),
            ("GET", "/ndms/interfaces"),
            ("GET", "/ndms/rci/show/rc/interface/Wireguard2"),
            ("POST", "/ndms/write"),
            ("POST", "/ndms/interfaces"),
            ("DELETE", "/ndms/interfaces/Wireguard2"),
        ];
        assert_eq!(got, want.map(|(m, p)| (m.to_owned(), p.to_owned())));
        let r = fake.requests();
        assert!(r.iter().all(|r| r.module.as_deref() == Some("hello")), "{r:#?}");
        // Тела — формы контракта.
        assert_eq!(r[1].body, json!({"dep":{"kind":"iface","id":"Wireguard2"}}));
        assert_eq!(r[3].body, json!({"resource":"hello.note","reason":"r"}));
        assert_eq!(r[8].body, json!({"cmds":[{}],"tolerate":[]}));
        assert_eq!(r[9].body, json!({"class":"Wireguard","ownId":"srv-1","description":"d"}));
    }

    // Мутация: тело не как есть / другой путь или метод / id не из `{"id"}` → красный.
    #[tokio::test]
    async fn core_create_edit_tunnel_paths() {
        let (_s, fake, core) = setup().await;
        fake.rule("POST", "/tunnels", 201, json!({"id": "t-abcdef"}));
        fake.rule("PUT", "/tunnels/", 204, json!(null));
        let body = json!({"name": "x", "peer": {"endpoint": "e:1"}});
        let id = core.create_tunnel(&body).await.unwrap();
        assert_eq!(id, "t-abcdef".parse::<TunnelId>().unwrap());
        let edit = json!({"name": "y"});
        core.edit_tunnel(&id, &edit).await.unwrap();
        let got: Vec<(String, String, serde_json::Value)> = fake.requests().into_iter().map(|r| (r.method, r.path, r.body)).collect();
        assert_eq!(got, [("POST".to_owned(), "/tunnels".to_owned(), body), ("PUT".to_owned(), "/tunnels/t-abcdef".to_owned(), edit)]);
        fake.rule("PUT", "/tunnels/", 403, json!({"code": "not_owned", "message": "чужой"}));
        let e = core.edit_tunnel(&id, &json!({})).await.unwrap_err();
        assert!(matches!(e, CoreError::Api { status: 403, ref body } if body.code == "not_owned"), "{e:?}");
    }

    // Мутации: другой путь или метод; `reason` не из ответа; `port` из ответа, которого там нет → красный.
    #[tokio::test]
    async fn core_ports_calls() {
        let (_s, fake, core) = setup().await;
        let port = NonZeroU16::new(2053).unwrap();
        let view = |state, reason: Option<&str>| PortView { proto: Proto::Tcp, port, state, reason: reason.map(str::to_owned) };
        fake.rule("GET", "/ports", 200, json!([{"proto":"tcp","port":2053,"state":"removed"}]));
        fake.rule("PUT", "/ports/", 200, json!({"state":"not_applied","reason":"нет WAN"}));
        fake.rule("DELETE", "/ports/", 204, json!(null));
        assert_eq!(core.ports().await.unwrap(), [view(PortState::Removed, None)]);
        assert_eq!(core.put_port(Proto::Tcp, port).await.unwrap(), view(PortState::NotApplied, Some("нет WAN")));
        core.delete_port(Proto::Udp, port).await.unwrap();
        let got: Vec<(String, String, serde_json::Value)> = fake.requests().into_iter().map(|r| (r.method, r.path, r.body)).collect();
        let want = [("GET", "/ports"), ("PUT", "/ports/tcp/2053"), ("DELETE", "/ports/udp/2053")];
        assert_eq!(got, want.map(|(m, p)| (m.to_owned(), p.to_owned(), json!(null))));
        fake.rule("PUT", "/ports/", 200, json!({"state":"opened"}));
        assert!(matches!(core.put_port(Proto::Tcp, port).await, Err(CoreError::Transport(_))), "незнакомое состояние");
    }

    // Мутации: другой метод или путь; тело не уходит; ответ не разбирается → красный.
    #[tokio::test]
    async fn core_publications_calls() {
        let (_s, fake, core) = setup().await;
        let name: Label = "cloud".parse().unwrap();
        let routes = json!([{"pathPrefix":"/","target":{"port":1}}]);
        let view = json!({"name":"cloud","state":"applied","routes":routes});
        fake.rule("GET", "/publications", 200, json!([view]));
        fake.rule("PUT", "/publications/", 200, view.clone());
        fake.rule("DELETE", "/publications/", 204, json!(null));
        let put: PublicationPut = serde_json::from_value(json!({"routes": routes})).unwrap();
        let want_view: PublicationView = serde_json::from_value(view).unwrap();
        assert_eq!(core.publications().await.unwrap(), std::slice::from_ref(&want_view));
        assert_eq!(core.put_publication(&name, &put.routes).await.unwrap(), want_view);
        core.delete_publication(&name).await.unwrap();
        let got: Vec<(String, String, serde_json::Value)> = fake.requests().into_iter().map(|r| (r.method, r.path, r.body)).collect();
        let want = [("GET", "/publications", json!(null)), ("PUT", "/publications/cloud", json!({"routes": routes})), ("DELETE", "/publications/cloud", json!(null))];
        assert_eq!(got, want.map(|(m, p, b)| (m.to_owned(), p.to_owned(), b)));
    }

    // Мутации: другой метод или путь; тело не уходит; ответ не разбирается → красный.
    #[tokio::test]
    async fn core_set_acl_call() {
        let (_s, fake, core) = setup().await;
        let set = AclSet { permit: vec![AclPair { from: "10.8.0.0/24".into(), to: "192.168.1.0/24".into() }] };
        fake.rule("PUT", "/ndms/interfaces/", 200, json!({"permit":[{"from":"10.8.0.0/24","to":"192.168.1.0/24"}]}));
        assert_eq!(core.set_acl("Wireguard5", &set).await.unwrap(), set);
        let r = fake.requests().pop().unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.body), ("PUT", "/ndms/interfaces/Wireguard5/acl", json!({"permit":[{"from":"10.8.0.0/24","to":"192.168.1.0/24"}]})));
        assert!(matches!(core.set_acl("a/../b?", &set).await, Err(CoreError::Transport(_))));
    }

    // Мутация: тело ошибки → `Transport` / потеря `details` → красный.
    #[tokio::test]
    async fn core_maps_error_body() {
        let (_s, fake, core) = setup().await;
        let body = json!({"code":"capability_missing","message":"m","details":{"capability":"ndms.write"}});
        fake.rule("POST", "/ndms/write", 403, body);
        let e = core.ndms_write(&WriteReq { cmds: vec![json!({})], tolerate: vec![] }).await.unwrap_err();
        let want = ErrorBody { code: "capability_missing".into(), message: "m".into(), details: Some(json!({"capability":"ndms.write"})) };
        assert_eq!(e, CoreError::Api { status: 403, body: want });
        // Без правила — 404 фейка тем же путём.
        let e = core.tunnel(&"t-zzzzzz".parse().unwrap()).await.unwrap_err();
        assert!(matches!(e, CoreError::Api { status: 404, ref body } if body.code == "not_found"), "{e:?}");
        // Тело не по контракту — `Transport`, не выдуманный код.
        fake.rule("GET", "/ndms/interfaces", 500, json!("oops"));
        assert!(matches!(core.ndms_interfaces().await, Err(CoreError::Transport(_))));
    }

    // Мутации: версия не `VERSION`; номер контракта не `CONTRACT` → красный.
    #[tokio::test]
    async fn core_ready_sends_own_version() {
        let (_s, fake, core) = setup().await;
        core.ready().await.unwrap();
        assert_eq!(fake.requests()[0].body, json!({ "version": VERSION, "contract": CONTRACT }));
    }

    // Кадры приходят и по одному, и по два в куске, и кадр — двумя кусками (в том числе по
    // разделителю). Мутации: брать последний полный кадр буфера (`rposition`); чистить буфер
    // после отданного события; искать с `seen` без отступа на байт — красный.
    #[tokio::test]
    async fn events_first_is_connected_then_emitted_in_order() {
        let (_s, fake, core) = setup().await;
        let mut ev = core.events().await.unwrap();
        let a = CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().unwrap() };
        let b = CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated };
        let c = CoreEvent::TunnelDeleted { id: "t-cccccc".parse().unwrap() };
        fake.emit(a.clone());
        fake.emit_raw(&format!("event: {}\ndata: {}\n\nevent: {}\ndata: {}\n\n", b.name(), b.data(), c.name(), c.data()));
        fake.emit_raw("event: viewers\ndata: {\"pre");
        fake.emit_raw("sent\":false}\n\n");
        assert_eq!(ev.next().await, Ok(CoreEvent::Connected { core_version: VERSION.into(), instance_id: "fake".into() }));
        assert_eq!(ev.next().await, Ok(CoreEvent::Viewers { present: false }));
        assert_eq!(ev.next().await, Ok(a));
        assert_eq!(ev.next().await, Ok(b));
        assert_eq!(ev.next().await, Ok(c));
        assert_eq!(ev.next().await, Ok(CoreEvent::Viewers { present: false }));
        // Разделитель `\n\n` разрезан между кусками.
        fake.emit_raw("event: viewers\ndata: {\"present\":true}\n");
        fake.emit_raw("\n");
        assert_eq!(ev.next().await, Ok(CoreEvent::Viewers { present: true }));
    }

    // Мутация: цикл переподключений → `GET /events` больше на ≥ 2; без переподключения — первый
    // обрыв сразу `CoreGone`, красный.
    #[tokio::test]
    async fn events_reconnects_once_then_gone() {
        let (_s, fake, core) = setup().await;
        let mut ev = core.events().await.unwrap();
        opened(&mut ev).await;
        fake.drop_events();
        opened(&mut ev).await;
        assert_eq!(count(&fake, "GET", "/events"), 2);
        fake.refuse_events(true);
        fake.drop_events();
        assert_eq!(ev.next().await, Err(CoreGone));
        assert_eq!(count(&fake, "GET", "/events"), 3);
        // Ответ не 200 — не поток.
        fake.refuse_events(false);
        fake.rule("GET", "/events", 503, json!({"code":"unavailable","message":"m"}));
        assert!(matches!(core.events().await, Err(CoreGone)));
        // Новый поток кончился до первого события — тоже неудача, без второго захода
        // (мутация `if false` → бесконечный цикл, тест висит).
        fake.rule("GET", "/events", 200, json!(null));
        let mut ev = core.events().await.unwrap();
        assert_eq!(ev.next().await, Err(CoreGone));
        assert_eq!(count(&fake, "GET", "/events"), 6);
    }

    // Мутация (в фейке): звать хуки после выбора ответа → правило из хука не действует на этот
    // запрос, `publish` вернёт Ok, красный.
    #[tokio::test]
    async fn fake_core_on_runs_before_reply() {
        let (_s, fake, core) = setup().await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let f = fake.clone();
        fake.on("POST", "/events", move |r| {
            f.rule("POST", "/events", 409, json!({"code":"conflict","message":"из хука"}));
            tx.send(r.body.clone()).unwrap();
        });
        let p = Publish::Stream { stream: "hello.s".into(), data: json!(1) };
        let res = core.publish(&p).await;
        assert_eq!(rx.try_recv().unwrap(), json!({"stream":"hello.s","data":1}));
        assert!(matches!(res, Err(CoreError::Api { status: 409, .. })), "{res:?}");
    }

    // F13. Мутация: не снимать прежнее правило и искать с начала → действует первое, красный.
    #[tokio::test]
    async fn fake_core_rule_replaces_same_key() {
        let (_s, fake, core) = setup().await;
        fake.rule("GET", "/tunnels", 200, json!([tunnel_json("t-aaaaaa")]));
        fake.rule("GET", "/tunnels", 200, json!([tunnel_json("t-bbbbbb")]));
        let t = core.tunnels().await.unwrap();
        assert_eq!(t.iter().map(|t| t.id.to_string()).collect::<Vec<_>>(), ["t-bbbbbb"]);
    }

    // Мутация: незнакомое имя или комментарий → `Transport`/конец потока → красный.
    #[tokio::test]
    async fn events_skip_comment_and_unknown() {
        let (_s, fake, core) = setup().await;
        let mut ev = core.events().await.unwrap();
        opened(&mut ev).await;
        fake.emit_raw(": ping\n\n");
        fake.emit_raw("event: future.thing\ndata: {\"x\":1}\n\n");
        let v = CoreEvent::Viewers { present: true };
        fake.emit(v.clone());
        assert_eq!(ev.next().await, Ok(v));
        assert_eq!(count(&fake, "GET", "/events"), 1);
        // Незнакомое имя — молча; известное с негодным телом — `W` с именем, событие пропущено.
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
        fake.emit_raw("event: viewers\ndata: {\"present\":1}\n\n");
        fake.emit(CoreEvent::Viewers { present: false });
        assert_eq!(ev.next().await, Ok(CoreEvent::Viewers { present: false }));
        let lines = crate::log::take_lines();
        assert!(matches!(lines.as_slice(), [l] if l.starts_with("W ") && l.contains("viewers")), "{lines:?}");
    }

    // Кадр длиннее предела без разделителя — обрыв: одно переподключение, новый `connected`.
    // Мутация: снять проверку предела → `next()` ждёт конца кадра вечно (тест висит).
    #[tokio::test]
    async fn events_oversized_frame_is_broken_stream() {
        let (_s, fake, core) = setup().await;
        let mut ev = core.events().await.unwrap();
        opened(&mut ev).await;
        fake.emit_raw(&format!("event: viewers\ndata: \"{}", "x".repeat(FRAME_MAX)));
        opened(&mut ev).await;
        assert_eq!(count(&fake, "GET", "/events"), 2);
    }

    // Предел — на кадр, а не на кусок. Мутация: проверять длину буфера до снятия полных
    // кадров → красный.
    #[tokio::test]
    async fn events_many_small_frames_in_one_chunk_not_oversized() {
        let (_s, fake, core) = setup().await;
        let mut ev = core.events().await.unwrap();
        opened(&mut ev).await;
        let e = CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().unwrap() };
        let frame = format!("event: {}\ndata: {}\n\n", e.name(), e.data());
        let n = FRAME_MAX / frame.len() + 2;
        fake.emit_raw(&frame.repeat(n));
        for _ in 0..n {
            assert_eq!(ev.next().await, Ok(e.clone()));
        }
        assert_eq!(count(&fake, "GET", "/events"), 1);
    }

    // Полный кадр длиннее предела — так же обрыв, как незаконченный. Мутация: проверять только
    // незаконченный кадр → придёт `Viewers`, красный.
    #[tokio::test]
    async fn events_complete_oversized_frame_is_broken_stream() {
        let (_s, fake, core) = setup().await;
        let mut ev = core.events().await.unwrap();
        opened(&mut ev).await;
        fake.emit_raw(&format!("event: viewers\ndata: {{\"present\":true,\"pad\":\"{}\"}}\n\n", "x".repeat(FRAME_MAX)));
        opened(&mut ev).await;
        assert_eq!(count(&fake, "GET", "/events"), 2);
    }

    // Мутация: снять проверку → запрос уходит (запись в фейке), красный.
    #[tokio::test]
    async fn path_args_rejected_before_request() {
        let (_s, fake, core) = setup().await;
        for bad in ["", "a?b", "a#b", "a b", "a\tb", "a\u{1}b", "a\nb"] {
            assert!(matches!(core.ndms_rci(bad).await, Err(CoreError::Transport(_))), "{bad:?}");
            assert!(matches!(core.ndms_delete_iface(bad).await, Err(CoreError::Transport(_))), "{bad:?}");
        }
        assert_eq!(fake.requests(), vec![]);
    }

    // Мутация: пустой текст у варианта → красный.
    #[test]
    fn errors_display_readable() {
        let api = CoreError::Api { status: 403, body: ErrorBody { code: "not_owned".into(), message: "чужой".into(), details: None } };
        let s = api.to_string();
        assert!(s.contains("403") && s.contains("not_owned") && s.contains("чужой"), "{s}");
        assert!(CoreError::Transport("обрыв".into()).to_string().contains("обрыв"));
        assert!(!CoreGone.to_string().is_empty());
        let _: &dyn std::error::Error = &api;
        let _: &dyn std::error::Error = &CoreGone;
    }

    #[test]
    fn from_env_takes_core_sock() {
        let e = Env::read(|k| Some(format!("/v/{k}"))).unwrap();
        let c = Core::from_env(&e, "hello".parse().unwrap());
        assert_eq!(c.sock, Path::new("/v/AWGM_CORE_SOCK"));
    }
}
