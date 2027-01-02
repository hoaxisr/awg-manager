//! Клиент модуля к `core.sock` (MODULES.md §1–2): соединение на запрос, заголовок
//! `Awgm-Module` в каждом, поток событий с одним переподключением.

mod backup;
mod own_iface;
mod policies;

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
use crate::name::{ModuleName, OwnId};
use crate::ndms::{AclSet, AdoptIface, CreateIface, CreatedIface, DescribeIface, Egress, IfaceOut, WireguardOut, WriteReply, WriteReq, FRESH};
use crate::ports::{PortState, PortView, Proto};
use crate::publications::{Label, PublicationPut, PublicationView, Route};
use crate::sse::{Frames, Oversized};
use crate::tunnel::{Tunnel, TunnelId};
use crate::{CONTRACT, HEADER_MODULE};

/// Срока на запросы нет: смерть ядра закрывает сокет, вызов кончается обрывом
/// (`Transport`), поток событий — `CoreGone` (MODULES.md §2).
#[derive(Debug, Clone)]
pub struct Core {
    sock: PathBuf,
    module: ModuleName,
    /// `manifest.json` модуля: оттуда `ready` берёт версию. `None` — ядро названо без окружения модуля.
    manifest: Option<PathBuf>,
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

/// Открытый `GET /events`.
pub struct Events {
    core: Core,
    body: Incoming,
    frames: Frames,
}

impl Core {
    pub fn new(sock: PathBuf, module: ModuleName) -> Core {
        Core { sock, module, manifest: None }
    }

    pub fn from_env(env: &Env, module: ModuleName) -> Core {
        Core { manifest: Some(env.module_dir.join("manifest.json")), ..Core::new(env.core_sock.clone(), module) }
    }

    pub async fn ready(&self) -> Result<(), CoreError> {
        // Версия — справочная, ядро сверяет только контракт: не прочиталась — пустая, «готов» не срывается.
        let read = |p: &PathBuf| serde_json::from_slice::<serde_json::Value>(&std::fs::read(p).ok()?).ok();
        let version = self.manifest.as_ref().and_then(read).and_then(|m| m["version"].as_str().map(str::to_owned)).unwrap_or_default();
        self.call(Method::POST, "/ready", Some(&Ready { version, contract: CONTRACT })).await.map(drop)
    }

    pub async fn blocked(&self, dep: Dep) -> Result<(), CoreError> {
        self.call(Method::POST, "/blocked", Some(&Blocked { dep })).await.map(drop)
    }

    /// Открыть поток; первым придёт `connected`.
    pub async fn events(&self) -> Result<Events, CoreGone> {
        let resp = self.send(Method::GET, "/events", Bytes::new()).await.map_err(|_| CoreGone)?;
        if resp.status() != hyper::StatusCode::OK {
            return Err(CoreGone);
        }
        Ok(Events { core: self.clone(), body: resp.into_body(), frames: Frames::default() })
    }

    pub async fn publish(&self, p: &Publish) -> Result<(), CoreError> {
        self.call(Method::POST, "/events", Some(p)).await.map(drop)
    }

    /// Открытое соседом; ключ — из `reads` своего манифеста.
    pub async fn shared<T: DeserializeOwned>(&self, key: &str) -> Result<T, CoreError> {
        self.json(Method::GET, &format!("{}/{}", crate::SHARED_PATH, path_arg(key)?), None::<&()>).await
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

    /// Правка своего или принятого туннеля; чужой — `403 not_owned`.
    pub async fn edit_tunnel(&self, id: &TunnelId, body: &serde_json::Value) -> Result<(), CoreError> {
        self.call(Method::PUT, &format!("/tunnels/{id}"), Some(body)).await.map(drop)
    }

    /// Принять туннель, созданный пользователем: править его сможет и модуль.
    pub async fn adopt_tunnel(&self, id: &TunnelId) -> Result<(), CoreError> {
        self.call(Method::POST, &format!("/tunnels/{id}/adopt"), None::<&()>).await.map(drop)
    }

    /// Вернуть принятый туннель пользователю; сам туннель не меняется.
    pub async fn release_tunnel(&self, id: &TunnelId) -> Result<(), CoreError> {
        self.call(Method::DELETE, &format!("/tunnels/{id}/adopt"), None::<&()>).await.map(drop)
    }

    /// `fresh` — ядро читает список роутера заново: `global`, описание и уровень хуки не несут. Просить на
    /// действие человека, не на событие: полный список дорог роутеру.
    pub async fn ndms_interfaces(&self, fresh: bool) -> Result<Vec<IfaceOut>, CoreError> {
        let path = if fresh { format!("/ndms/interfaces?{FRESH}") } else { "/ndms/interfaces".to_owned() };
        self.json(Method::GET, &path, None::<&()>).await
    }

    /// Записи Wireguard настроек роутера — все, с портами; читаются в момент запроса.
    pub async fn ndms_wireguard(&self) -> Result<Vec<WireguardOut>, CoreError> {
        self.json(Method::GET, "/ndms/wireguard", None::<&()>).await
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

    /// Принять под управление запись Wireguard, заведённую в Keenetic. На роутере не меняется ничего.
    pub async fn ndms_adopt_iface(&self, id: &str, own_id: &OwnId) -> Result<CreatedIface, CoreError> {
        let body = AdoptIface { own_id: own_id.clone() };
        self.json(Method::POST, &format!("/ndms/interfaces/{}/adopt", path_arg(id)?), Some(&body)).await
    }

    /// Вернуть принятую запись Keenetic: ядро её забывает, на роутере она остаётся.
    pub async fn ndms_forget_iface(&self, id: &str) -> Result<(), CoreError> {
        self.call(Method::DELETE, &format!("/ndms/interfaces/{}/adopt", path_arg(id)?), None::<&()>).await.map(drop)
    }

    /// NAT и политика своего интерфейса, как они стоят сейчас.
    pub async fn ndms_egress(&self, id: &str) -> Result<Egress, CoreError> {
        self.json(Method::GET, &format!("/ndms/interfaces/{}/egress", path_arg(id)?), None::<&()>).await
    }

    /// Новое описание своего интерфейса; метка владельца остаётся.
    pub async fn ndms_describe_iface(&self, id: &str, description: &str) -> Result<(), CoreError> {
        let body = DescribeIface { description: description.to_owned() };
        self.call(Method::PUT, &format!("/ndms/interfaces/{}/description", path_arg(id)?), Some(&body)).await.map(drop)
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
            reason: Option<ErrorBody>,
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
        read(path, &self.call(method, path, body).await?)
    }

    async fn call(&self, method: Method, path: &str, body: Option<&impl Serialize>) -> Result<Bytes, CoreError> {
        // Типы запросов сериализуются без отказа (строки, числа, Value).
        let body = body.map(|b| serde_json::to_vec(b).expect("тело запроса сериализуется")).unwrap_or_default();
        self.exchange(method, path, body.into()).await
    }

    /// Запрос целиком, `body` — готовый JSON или пусто: 2xx — тело, иначе тело ошибки контракта.
    async fn exchange(&self, method: Method, path: &str, body: Bytes) -> Result<Bytes, CoreError> {
        let fail = |e: &dyn std::fmt::Display| CoreError::Transport(format!("{path}: {e}"));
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
    async fn send(&self, method: Method, path: &str, body: Bytes) -> Result<Response<Incoming>, String> {
        let s = tokio::net::UnixStream::connect(&self.sock).await.map_err(|e| format!("{}: {e}", self.sock.display()))?;
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.map_err(|e| e.to_string())?;
        tokio::spawn(conn);
        let mut req = Request::builder().method(method).uri(path).header(header::HOST, "localhost").header(HEADER_MODULE, self.module.to_string());
        if !body.is_empty() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let req = req.body(Full::new(body)).map_err(|e| e.to_string())?;
        tx.send_request(req).await.map_err(|e| e.to_string())
    }
}

fn read<T: DeserializeOwned>(path: &str, answer: &[u8]) -> Result<T, CoreError> {
    crate::lenient::from_slice(answer).map_err(|e| CoreError::Transport(format!("{path}: ответ не по контракту: {e}")))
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
                            self.frames.push(&d);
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

    /// Первое известное событие из принятых кадров; разобранные кадры снимаются.
    fn take(&mut self) -> Result<Option<CoreEvent>, Oversized> {
        while let Some(frame) = self.frames.take()? {
            let Some(name) = frame.name else { continue };
            match CoreEvent::parse(&name, &frame.data) {
                Some(Ok(e)) => return Ok(Some(e)),
                Some(Err(why)) => crate::log::warn(format!("событие ядра {name} пропущено: {why}")),
                None => {}
            }
        }
        Ok(None)
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests;
