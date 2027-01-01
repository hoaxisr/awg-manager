//! Тела записей туннеля в ядро и разбор отказов.

use super::*;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateInterface {
    private_key: String,
    addresses: Vec<String>,
    mtu: u16,
    dns: Vec<String>,
    awg: ProtoAwgParams,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreatePeer {
    public_key: String,
    endpoint: String,
    allowed_ips: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persistent_keepalive: Option<String>,
}

/// Проверка туннеля, как её ставит модуль. Дальше он ведёт только `excludeColos`: остальное —
/// настройка пользователя, а ядро правит `check` по полям.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateCheck {
    method: CheckMethod,
    interval_sec: u32,
    exclude_colos: Vec<String>,
}

/// Провал — три пробы подряд: сервер меняется минуты через полторы после обрыва.
const CHECK_INTERVAL_SEC: u32 = 30;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody<'a> {
    name: String,
    enabled: bool,
    backend: &'static str,
    default_route: bool,
    wan: &'a WanRef,
    interface: CreateInterface,
    peer: CreatePeer,
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<CreateCheck>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EditInterface {
    #[serde(skip_serializing_if = "Option::is_none")]
    private_key: Option<String>,
    addresses: Vec<String>,
    mtu: u16,
    dns: Vec<String>,
    awg: ProtoAwgParams,
}

impl EditInterface {
    /// Интерфейс туннеля `t`, каким был, с маскировкой `awg`.
    fn with_awg(t: &Tunnel, awg: ProtoAwgParams) -> Self {
        Self {
            private_key: None,
            addresses: t.interface.addresses.clone(),
            mtu: t.interface.mtu,
            dns: t.interface.dns.iter().map(ToString::to_string).collect(),
            awg,
        }
    }

    /// То же с новым закрытым ключом.
    fn with_key(t: &Tunnel, awg: ProtoAwgParams, private_key: &str) -> Self {
        Self { private_key: Some(private_key.to_owned()), ..Self::with_awg(t, awg) }
    }

    /// То же с ключом и IPv4 записи `account`; остальные адреса туннеля прежние.
    fn with_account(t: &Tunnel, awg: ProtoAwgParams, account: &WarpAccount) -> Self {
        let mut out = Self::with_key(t, awg, &account.private_key);
        let host = |a: &str| a.split('/').next().unwrap_or(a).to_owned();
        if let Some(v4) = out.addresses.iter_mut().find(|a| !a.contains(':'))
            && host(v4) != host(&account.address_v4)
        {
            *v4 = format!("{}/32", host(&account.address_v4));
        }
        out
    }
}

/// Открытый ключ сервера WARP для записи `account`.
fn warp_peer_key(account: &WarpAccount) -> &str {
    if account.peer_public_key.is_empty() { WARP_PEER_PUBLIC_KEY } else { &account.peer_public_key }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EditPeer {
    public_key: String,
    endpoint: String,
    allowed_ips: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persistent_keepalive: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EditCheck {
    exclude_colos: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSwapBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<EditInterface>,
    peer: EditPeer,
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<EditCheck>,
}

/// Общие параметры сборки тела `POST /tunnels` для туннелей WARP и ProtonVPN.
pub struct TunnelCreateSpec<'a> {
    pub mode: TargetMode,
    pub name: &'a str,
    pub private_key: &'a str,
    pub address_v4: &'a str,
    pub peer_public_key: &'a str,
    pub endpoint: &'a str,
    pub protocol: Protocol,
    pub awg: &'a WarpAwgParams,
    pub wan: &'a WanRef,
    /// Города, которые проверка WARP считает провалом. `None` — проверку ведёт умолчание ядра.
    pub exclude_colos: Option<Vec<String>>,
}

/// Собирает тело `POST /tunnels` напрямую (без промежуточного `.conf`), сразу включая туннель.
pub fn build_tunnel_create_body(spec: TunnelCreateSpec<'_>) -> Result<Value, FreeVpnError> {
    let mut addr = spec.address_v4.trim().to_owned();
    if addr.is_empty() {
        addr = DEFAULT_TUNNEL_IPV4.to_owned();
    }
    if !addr.contains('/') {
        addr.push_str("/32");
    }
    let persistent_keepalive = Some(
        if spec.protocol != Protocol::Wg
            && spec.mode == TargetMode::Kernel
            && spec.awg.timing_jitter
        {
            WARP_JITTER_KEEPALIVE.to_owned()
        } else {
            "25".to_owned()
        },
    );
    let body = CreateBody {
        name: spec.name.trim().to_owned(),
        // Туннель создаёт пользователь кнопкой — он ждёт его работающим.
        enabled: true,
        backend: backend_of(spec.mode),
        default_route: false,
        wan: spec.wan,
        interface: CreateInterface {
            private_key: spec.private_key.to_owned(),
            addresses: vec![addr],
            mtu: DEFAULT_MTU,
            dns: vec!["1.1.1.1".to_owned(), "1.0.0.1".to_owned()],
            awg: proto_awg_from_warp(spec.awg, Some(spec.protocol)),
        },
        peer: CreatePeer {
            public_key: spec.peer_public_key.to_owned(),
            endpoint: spec.endpoint.to_owned(),
            allowed_ips: vec!["0.0.0.0/0".to_owned()],
            persistent_keepalive,
        },
        check: spec.exclude_colos.map(|exclude_colos| CreateCheck {
            method: CheckMethod::Warp,
            interval_sec: CHECK_INTERVAL_SEC,
            exclude_colos,
        }),
    };
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("сериализация тела туннеля: {e}")))
}

/// Собирает тело `POST /tunnels` напрямую из плана создания WARP.
pub fn build_create_body(plan: &WarpCreatePlan, exclude_colos: Vec<String>) -> Result<Value, FreeVpnError> {
    let acct = plan.tunnel_account();
    build_tunnel_create_body(TunnelCreateSpec {
        mode: plan.mode(),
        name: plan.name(),
        private_key: &acct.private_key,
        address_v4: plan.address_v4(),
        peer_public_key: warp_peer_key(acct),
        endpoint: plan.endpoint(),
        protocol: plan.protocol(),
        awg: plan.awg(),
        wan: &WanRef::Auto,
        exclude_colos: Some(exclude_colos),
    })
}

/// Маскировка, которую смена запишет в туннель; `None` — прежняя.
pub(crate) fn written_awg(opts: &SwapOptions) -> Option<ProtoAwgParams> {
    if opts.protocol == Some(Protocol::Wg) {
        return Some(ProtoAwgParams::default());
    }
    opts.awg.as_ref().map(|a| proto_awg_from_warp(a, opts.protocol))
}

/// Собирает тело `PUT /tunnels/{id}` без потери посторонних полей туннеля, включая `qlen` и `name`.
/// `exclude_colos` уходит, если в ядре стоят другие, а туннель не принятый: проверку ему настроил
/// пользователь (B92); `account` — туннель получает новый ключ.
pub fn build_swap_body(
    t: &Tunnel,
    endpoint: &str,
    new_name: Option<&str>,
    opts: &SwapOptions,
    exclude_colos: Vec<String>,
    account: Option<&WarpAccount>,
) -> EditSwapBody {
    let awg = written_awg(opts).map(|awg| ProtoAwgParams { qlen: t.interface.awg.qlen, ..awg });
    let interface = match (account, awg) {
        (Some(account), awg) => {
            let awg = awg.unwrap_or_else(|| t.interface.awg.clone());
            Some(EditInterface::with_account(t, awg, account))
        }
        (None, awg) => awg.map(|awg| EditInterface::with_awg(t, awg)),
    };
    EditSwapBody {
        name: new_name.map(str::to_owned),
        interface,
        peer: EditPeer {
            public_key: account.map_or(t.peer.public_key.as_str(), warp_peer_key).to_owned(),
            endpoint: endpoint.to_owned(),
            allowed_ips: t.peer.allowed_ips.clone(),
            persistent_keepalive: t.peer.persistent_keepalive.clone(),
        },
        check: (!is_adopted(t) && t.check.settings.exclude_colos != exclude_colos)
            .then_some(EditCheck { exclude_colos }),
    }
}

/// Собирает тело `PUT /tunnels/{id}` для смены сервера и/или ключа ProtonVPN, сохраняя
/// все посторонние поля туннеля (`addresses`, `mtu`, `dns`, `awg` с `qlen`, `allowedIps`,
/// `persistentKeepalive`).
pub fn build_proton_edit_body(
    t: &Tunnel,
    endpoint: &str,
    peer_public_key: &str,
    private_key: Option<&str>,
) -> Result<Value, FreeVpnError> {
    let body = EditSwapBody {
        name: None,
        interface: private_key.map(|pk| EditInterface::with_key(t, t.interface.awg.clone(), pk)),
        peer: EditPeer {
            public_key: peer_public_key.to_owned(),
            endpoint: endpoint.to_owned(),
            allowed_ips: t.peer.allowed_ips.clone(),
            persistent_keepalive: t.peer.persistent_keepalive.clone(),
        },
        check: None,
    };
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT туннеля ProtonVPN: {e}")))
}

/// Тело `PUT`, которое возвращает туннелю `now` сервер и города проверки, какими они были у `before`, а
/// при `own_mask` — и маскировку.
pub fn build_return_body(now: &Tunnel, before: &Tunnel, own_mask: bool) -> EditSwapBody {
    let colos = before.check.settings.exclude_colos.clone();
    let mut body = build_swap_body(now, &before.peer.endpoint, None, &SwapOptions::default(), colos, None);
    // Ключ сервера — часть его адреса: у серверов ProtonVPN они разные. Туннелю дали новый ключ — его сервер
    // принимает и под прежним.
    if now.public_key == before.public_key {
        body.peer.public_key.clone_from(&before.peer.public_key);
    }
    let awg = &before.interface.awg;
    body.interface = (own_mask && now.interface.awg != *awg).then(|| EditInterface::with_awg(now, awg.clone()));
    body
}

#[derive(Debug)]
pub enum CoreWriteError {
    Definite(FreeVpnError),
    Ambiguous(FreeVpnError),
}

pub fn read_error(e: CoreError) -> FreeVpnError {
    FreeVpnError::TunnelsUnavailable(format!("туннели ядра недоступны: {e}"))
}

pub fn write_error(e: CoreError) -> CoreWriteError {
    match e {
        CoreError::Api { status, body } if (400..500).contains(&status) => {
            let msg = if body.message.trim().is_empty() {
                format!("ядро отклонило запрос (HTTP {status})")
            } else {
                body.message
            };
            let err = match status {
                403 if body.code == "not_owned" => FreeVpnError::NotOwned(msg),
                404 => FreeVpnError::TunnelGone(msg),
                409 => FreeVpnError::Conflict(msg),
                _ => FreeVpnError::RouterRefused(msg),
            };
            CoreWriteError::Definite(err)
        }
        other => CoreWriteError::Ambiguous(FreeVpnError::TunnelsUnavailable(format!(
            "ядро не подтвердило изменение туннеля: {other}"
        ))),
    }
}
