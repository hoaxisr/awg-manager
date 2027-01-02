//! Запись карты интерфейсов.

use tokio::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub struct Iface {
    pub id: String,
    /// Поле `type` ответа списка (`PPPoE`, `Wireguard`, `OpkgTun`).
    pub kind: String,
    pub description: String,
    pub state: String,
    pub link_up: bool,
    /// С какого момента есть связь (`uptime` списка, дальше — хук слоя `link`); `None` — связи нет
    /// или список её возраста не дал. Прошивка считает от `link`, а не от `up` (KN-1810, 5.2.2, 28.12.2026).
    pub link_since: Option<Instant>,
    pub conf: String,
    pub ipv4: String,
    pub address: String,
    /// Маска `address` из списка; хуки её не несут.
    pub mask: String,
    pub security_level: String,
    /// Открытый ключ записи Wireguard из списка; хуки его не несут. Пусто — нет или не прочитан.
    pub public_key: String,
    /// Действующий MTU из списка; хуки его не несут. `None` — поля нет или это не число.
    pub mtu: Option<u16>,
    /// `ip global`: выход в интернет.
    pub global: bool,
    pub priority: i64,
    /// Датчик радио (`WifiMaster*`), °C; нет поля, ноль или не число — `None`.
    pub temperature: Option<i16>,
    /// Момент списка, из которого взята запись; хуки его не двигают — это возраст полей,
    /// которых хуки не несут (F532).
    pub fetched_at: Instant,
    /// Ответ резолвера; наружу — только через `Ifaces::kernel_name` с проверкой sysfs.
    pub(super) resolved: Option<String>,
}

impl Iface {
    /// Запись, создание которой подтвердил фасад (`Created`), без свежего списка (П4,
    /// решение владельца 21.12): только что созданная NDMS-запись пуста и выключена до
    /// нашего `up` (стенд 21.12: `conf` disabled после `ifcreated`).
    pub(crate) fn created(id: &str, kind: &str, kernel: &str) -> Self {
        Self {
            id: id.to_owned(),
            kind: kind.to_owned(),
            description: String::new(),
            state: String::new(),
            link_up: false,
            link_since: None,
            conf: "disabled".to_owned(),
            ipv4: String::new(),
            address: String::new(),
            mask: String::new(),
            security_level: String::new(),
            public_key: String::new(),
            mtu: None,
            global: false,
            priority: 0,
            temperature: None,
            fetched_at: Instant::now(),
            resolved: Some(kernel.to_owned()),
        }
    }

    /// Слой `link` из хука. Повторный `running` начала не сдвигает.
    pub(super) fn set_link(&mut self, up: bool) {
        self.link_up = up;
        self.link_since = up.then(|| self.link_since.unwrap_or_else(Instant::now));
    }
}
