//! Типы ручек NDMS на `core.sock` (MODULES.md §1 «NDMS») и метка владельца интерфейса модуля.

pub mod answer;
pub mod iface;
pub mod peer;
pub mod route;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::name::{ModuleName, OwnId};

/// Р17: VPN-классы по началу имени ядра — запасной признак там, где `type` интерфейса неизвестен; один на
/// ядро и модули, вне `tunnel/link.rs` ядра других разборов имени нет. Начала — список Go
/// `query.IsNonISPInterface`; PPTP, L2TP, GRE, IPIP, EoIP не исключаются: ими ходят провайдеры. Цена:
/// VPN-класс с именем ядра без известного начала считается WAN. Имя ядра — в нижнем регистре.
pub fn vpn_by_kernel_name(name: &str) -> bool {
    name.starts_with("opkgtun")
        || name.starts_with("awg")
        || name.starts_with("nwg")
        || name.starts_with("wg")
        || name.starts_with("wireguard")
        || name.starts_with("ipsec")
        || name.starts_with("sstp")
        || name.starts_with("openvpn")
        || name.starts_with("proxy")
        || name.starts_with("t2s")
}

/// Тело `POST /ndms/write`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WriteReq {
    pub cmds: Vec<Value>,
    /// Подстроки отказов, которые модуль считает успехом.
    #[serde(default)]
    pub tolerate: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteReply {
    pub replies: Vec<Value>,
}

/// Класс создаваемого интерфейса — имена классов NDMS дословно.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IfaceClass {
    Wireguard,
    Proxy,
    OpkgTun,
}

impl IfaceClass {
    pub fn as_str(self) -> &'static str {
        match self {
            IfaceClass::Wireguard => "Wireguard",
            IfaceClass::Proxy => "Proxy",
            IfaceClass::OpkgTun => "OpkgTun",
        }
    }
}

/// Тело `POST /ndms/interfaces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CreateIface {
    pub class: IfaceClass,
    pub own_id: OwnId,
    pub description: String,
}

/// Ответ 201 на `POST /ndms/interfaces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedIface {
    pub id: String,
    pub kernel: String,
}

/// Тело `POST /ndms/interfaces/{id}/adopt`: чем запись станет у модуля. Ответ — [`CreatedIface`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AdoptIface {
    pub own_id: OwnId,
}

/// Тело `PUT /ndms/interfaces/{id}/description`: текст без метки — метку ядро сохраняет свою.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescribeIface {
    pub description: String,
}

/// Ответ `GET /ndms/interfaces/{id}/egress`: что стоит у своего интерфейса в `ip nat`,
/// `ip static` и `ip hotspot policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Egress {
    pub nat: bool,
    /// Выходы, на которые стоит static NAT.
    pub r#static: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
}

/// Пар в наборе `PUT /ndms/interfaces/{id}/acl`.
pub const ACL_MAX: usize = 64;

/// Пара «откуда — куда» списка доступа интерфейса: IPv4 CIDR без битов узла.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AclPair {
    pub from: String,
    pub to: String,
}

/// Тело `PUT /ndms/interfaces/{id}/acl` и ответ 200: полный набор разрешений интерфейса: `permit` — откуда пускать
/// приходящее с интерфейса, `permit_out` — кого пускать к тем, кто за ним.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AclSet {
    pub permit: Vec<AclPair>,
    #[serde(default, rename = "permitOut", skip_serializing_if = "Vec::is_empty")]
    pub permit_out: Vec<AclPair>,
}

/// Строка запроса `GET /ndms/interfaces?fresh=true` и ручек модулей над ней: список роутера читать заново.
pub const FRESH: &str = "fresh=true";

/// Элемент `GET /ndms/interfaces` — поля карты интерфейсов ядра (`ndms/ifaces.rs` `Iface`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IfaceOut {
    pub id: String,
    pub r#type: String,
    pub description: String,
    pub state: String,
    pub link_up: bool,
    pub conf: String,
    pub address: String,
    /// Маска `address` точками; пусто — прошивка её не дала.
    #[serde(default)]
    pub mask: String,
    pub kernel: Option<String>,
    /// На интерфейсе стоит `ip global`: выход в интернет.
    #[serde(default)]
    pub global: bool,
    /// Интерфейс заведён панелью: туннель ядра, модуль или FIRC. Остальные настроил человек в роутере.
    #[serde(default)]
    pub own: bool,
    /// `ownId`, если интерфейс — спросившего модуля: по метке или принятый. Владельца судить по нему, а не по описанию:
    /// у принятого метки нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<OwnId>,
}

impl IfaceOut {
    /// Мост домашней сети. Мост с `ip global` — выход в интернет, например поверх VLAN провайдера.
    pub fn is_home(&self) -> bool {
        self.r#type == "Bridge" && !self.global
    }
}

/// Элемент `GET /ndms/wireguard` — запись Wireguard настроек роутера, чья бы она ни была. Ключей, PSK и адресов
/// пиров в ответе нет.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireguardOut {
    pub id: String,
    pub description: String,
    /// `listen-port`; не записан — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub peers: usize,
    /// Стоит маскировка AmneziaWG.
    pub awg: bool,
    /// Принимает подключения: адреса сервера нет ни у одного пира.
    pub server: bool,
    /// Заведена панелью или принята под управление, как [`IfaceOut::own`].
    pub own: bool,
    /// Встроенный VPN-сервер прошивки.
    #[serde(default)]
    pub builtin: bool,
}

/// Описание, по которому прошивка узнаёт свой встроенный VPN-сервер. Другого признака нет, поэтому менять его нельзя.
pub const BUILTIN_SERVER: &str = "Wireguard VPN Server";

/// Число в настройках роутера: прошивка отдаёт его и числом, и строкой.
pub fn number(v: &Value) -> Option<u16> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok()).and_then(|n| u16::try_from(n).ok())
}

/// Ключи, значения которых маскируются в журнале ядра (MODULES.md §8).
pub const SECRET_KEYS: [&str; 5] = ["private-key", "preshared-key", "key", "password", "secret"];

/// Предел описания интерфейса NDMS вместе с меткой, байт: длиннее — прошивка оставляет описание
/// пустым.
pub const DESCRIPTION_MAX: usize = 256;

/// Начало метки владельца в описании интерфейса: модульной (`labeled`) и туннельной.
pub const LABEL_OPEN: &str = "[awgm:";

/// Описание с меткой владельца ` [awgm:<модуль>/<ownId>]`; пустое описание — метка без
/// ведущего пробела (П17). Длиннее `DESCRIPTION_MAX` — `None`: описание не режется, решает
/// модуль.
pub fn labeled(description: &str, module: &ModuleName, own: &OwnId) -> Option<String> {
    let label = format!("{LABEL_OPEN}{module}/{own}]");
    let d = if description.is_empty() { label } else { format!("{description} {label}") };
    if d.len() > DESCRIPTION_MAX { None } else { Some(d) }
}

/// Описание интерфейса модуля от его текста: без управляющих символов и своей метки (метку
/// и строку журнала в тексте не подделать), с меткой — не длиннее `DESCRIPTION_MAX`. Отказ — текст.
pub fn described(description: &str, module: &ModuleName, own: &OwnId) -> Result<String, String> {
    unforged(description)?;
    labeled(description, module, own).ok_or_else(|| format!("описание с меткой длиннее {DESCRIPTION_MAX} байт"))
}

/// То же для принятого интерфейса: он остаётся без метки и встроенным сервером не становится.
pub fn described_plain(description: &str) -> Result<String, String> {
    unforged(description)?;
    if description == BUILTIN_SERVER {
        return Err(format!("описание «{BUILTIN_SERVER}» — у встроенного сервера"));
    }
    if description.len() > DESCRIPTION_MAX {
        return Err(format!("описание длиннее {DESCRIPTION_MAX} байт"));
    }
    Ok(description.to_owned())
}

fn unforged(description: &str) -> Result<(), String> {
    if description.contains(LABEL_OPEN) || description.chars().any(char::is_control) {
        return Err("описание: управляющие символы и «[awgm:» запрещены".to_owned());
    }
    Ok(())
}

/// Описание без метки владельца — туннеля или модуля.
pub fn unlabeled(description: &str) -> &str {
    let label = description.strip_suffix(']').and_then(|d| d.rsplit_once(LABEL_OPEN));
    label.map_or(description, |(before, _)| before.trim_end())
}

/// Владелец интерфейса модуля по описанию. Метка — только в самом конце и только в форме
/// `labeled`; метка туннеля ядра (`[awgm:t-…]`, без `/`) — не модульная.
pub fn owner_of(description: &str) -> Option<(ModuleName, OwnId)> {
    let (before, inner) = description.strip_suffix(']')?.rsplit_once(LABEL_OPEN)?;
    if !(before.is_empty() || before.ends_with(' ')) {
        return None;
    }
    let (module, own) = inner.split_once('/')?;
    Some((module.parse().ok()?, own.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn m(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    fn own(s: &str) -> OwnId {
        s.parse().unwrap()
    }

    // Мутация: `>` → `>=` в сравнении длины → 256 даёт None, красный.
    #[test]
    fn label_roundtrip_and_limits() {
        let (hello, srv) = (m("hello"), own("srv-1"));
        let d = labeled("srv", &hello, &srv).unwrap();
        assert_eq!(d, "srv [awgm:hello/srv-1]");
        assert_eq!(owner_of(&d), Some((hello.clone(), srv.clone())));
        assert_eq!(owner_of("a [awgm:hello/x] b"), None);
        // Метка — отдельным словом, как её пишет `labeled`.
        assert_eq!(owner_of("a[awgm:hello/x]"), None);
        assert_eq!(owner_of("t [awgm:t-abcdef]"), None);
        assert_eq!(owner_of("a [awgm:Hello/x]"), None);
        assert_eq!(owner_of("a [awgm:hello/X]"), None);
        // " [awgm:hello/srv-1]" — 19 байт.
        let label = " [awgm:hello/srv-1]".len();
        assert_eq!(labeled(&"x".repeat(DESCRIPTION_MAX - label + 1), &hello, &srv), None);
        let d = labeled(&"x".repeat(DESCRIPTION_MAX - label), &hello, &srv).unwrap();
        assert_eq!(d.len(), DESCRIPTION_MAX);
        assert_eq!(owner_of(&d), Some((hello.clone(), srv.clone())));
        // П17: пустое описание — метка без ведущего пробела.
        let d = labeled("", &hello, &srv).unwrap();
        assert_eq!(d, "[awgm:hello/srv-1]");
        assert_eq!(owner_of(&d), Some((hello, srv)));
    }

    // Мутации: управляющие символы или «[awgm:» не проверяются → красный.
    #[test]
    fn described_b9_refuses_forgery() {
        let (hello, srv) = (m("hello"), own("srv-1"));
        assert_eq!(described("Дом", &hello, &srv), Ok("Дом [awgm:hello/srv-1]".to_owned()));
        for bad in ["a\nb", "x [awgm:hello/srv-2]"] {
            assert!(described(bad, &hello, &srv).unwrap_err().contains("запрещены"), "{bad:?}");
        }
        assert!(described(&"x".repeat(DESCRIPTION_MAX), &hello, &srv).unwrap_err().contains("длиннее"));
        // Без метки — те же запреты. Мутация: `described_plain` без `unforged` или без сравнения с встроенным → красный.
        assert_eq!(described_plain("Дом"), Ok("Дом".to_owned()));
        for bad in ["a\nb", "x [awgm:hello/srv-2]", BUILTIN_SERVER, &"x".repeat(DESCRIPTION_MAX + 1)] {
            assert!(described_plain(bad).is_err(), "{bad:?}");
        }
    }

    // Q14: дефис в имени разбора метки не сдвигает. Мутация: имя до `-` вместо `/` → красный.
    #[test]
    fn owner_label_with_dash() {
        assert_eq!(owner_of("d [awgm:x-foo/s1]"), Some((m("x-foo"), own("s1"))));
        let d = labeled("d", &m("x-foo"), &own("s-1-a")).unwrap();
        assert_eq!(owner_of(&d), Some((m("x-foo"), own("s-1-a"))));
        assert_eq!(owner_of("d [awgm:x-foo-bar/s1]"), None);
    }

    // Мутация: резать по первой `[` или оставить пробел → красный.
    #[test]
    fn unlabeled_keeps_the_text() {
        for (d, want) in [("Дом [1] [awgm:hello/srv-1]", "Дом [1]"), ("t [awgm:t-aaaaaa]", "t"), ("[awgm:hello/x]", ""), ("ISP [2]", "ISP [2]"), ("", "")] {
            assert_eq!(unlabeled(d), want);
        }
    }

    #[test]
    fn wire_shapes() {
        let w: WriteReq = serde_json::from_str(r#"{"cmds":[{"a":1}]}"#).unwrap();
        assert_eq!(w, WriteReq { cmds: vec![json!({"a":1})], tolerate: vec![] });
        let e = serde_json::from_str::<WriteReq>(r#"{"cmds":[],"tolerat":[]}"#).unwrap_err();
        assert!(e.to_string().contains("tolerat"), "{e}");
        let c: CreateIface = serde_json::from_str(r#"{"class":"OpkgTun","ownId":"srv-1","description":"d"}"#).unwrap();
        assert_eq!(c, CreateIface { class: IfaceClass::OpkgTun, own_id: own("srv-1"), description: "d".into() });
        assert!(serde_json::from_str::<CreateIface>(r#"{"class":"OpkgTun","ownId":"SRV","description":"d"}"#).is_err());
        assert!(serde_json::from_str::<CreateIface>(r#"{"class":"Wireguard","ownId":"s","description":"d","x":1}"#).is_err());
        assert!(serde_json::from_str::<CreateIface>(r#"{"class":"wireguard","ownId":"s","description":"d"}"#).is_err());
        for (c, s) in [(IfaceClass::Wireguard, "Wireguard"), (IfaceClass::Proxy, "Proxy"), (IfaceClass::OpkgTun, "OpkgTun")] {
            assert_eq!((c.as_str(), serde_json::to_value(c).unwrap()), (s, json!(s)));
        }
        let mut o = IfaceOut {
            id: "Wireguard2".into(),
            r#type: "Wireguard".into(),
            description: String::new(),
            state: "up".into(),
            link_up: true,
            conf: "running".into(),
            address: String::new(),
            mask: String::new(),
            kernel: None,
            global: false,
            own: true,
            owner: None,
        };
        let mut want = json!({"id":"Wireguard2","type":"Wireguard","description":"","state":"up","linkUp":true,"conf":"running","address":"","mask":"","kernel":null,"global":false,"own":true});
        assert_eq!(serde_json::to_value(&o).unwrap(), want);
        o.owner = Some(own("srv-1"));
        want["owner"] = json!("srv-1");
        assert_eq!(serde_json::to_value(&o).unwrap(), want);
    }
}
