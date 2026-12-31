//! Общий адрес проверки связи — раздел настроек `checks` (pingcheck B7, system B11).

use awgm_proto::check::CheckSettings;
use awgm_proto::error::Code;

use super::Tunnels;
use crate::bus::{Event, Resource};
use crate::data::ChecksSettings;
use crate::http::ApiError;
use crate::settings;
use crate::tunnel::probe::{DEFAULT_URL, effective_target};
use crate::tunnel::record::{CHECK_TARGET_MAX, is_check_url};

/// Адрес, каким он ляжет в настройки.
pub(super) fn check_url(url: String) -> Result<String, &'static str> {
    let url = effective_target(&CheckSettings { target: url, ..CheckSettings::default() }, DEFAULT_URL);
    if url.len() > CHECK_TARGET_MAX || !is_check_url(&url) {
        return Err("settings.checks.url: адрес http://узел[:порт][/путь] до 2048 байт, только IPv4 или имя; https не проверяется");
    }
    Ok(url)
}

impl Tunnels {
    pub fn check_settings(&self) -> ChecksSettings {
        self.x.w.store.get().settings.checks.clone()
    }

    /// Новый адрес берёт следующая проба каждого туннеля без своего. Пустой возвращает исходный.
    pub async fn set_check_url(&self, url: String) -> Result<(), ApiError> {
        let url = check_url(url).map_err(|e| ApiError::new(Code::InvalidBody, e))?;
        let (store, bus) = (self.x.w.store.clone(), self.x.w.bus.clone());
        let tunnels = bus.clone();
        // Адрес виден и у туннелей.
        let told = move || {
            for r in [Resource::Tunnels, Resource::ModuleTunnels] {
                tunnels.publish(Event::Invalidated { resource: r.into(), reason: "check-url".to_owned() });
            }
        };
        settings::write(store, bus, "проверки связи", |s| s.checks = ChecksSettings { url }, told).await
    }
}
