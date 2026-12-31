//! «Скачивать через» (package.md Q6): туннель, которым идут проверка новой версии и архивы компонентов. Не
//! работает — загрузки отказывают: на прямой путь ядро само не переходит.

use awgm_proto::error::Code;
use awgm_proto::tunnel::TunnelId;

use crate::data::UpdatesSettings;
use crate::http::ApiError;
use crate::settings;
use crate::tunnel::observe::State;
use crate::tunnel::supervisor::Tunnels;

#[derive(Clone)]
pub struct Via(pub Tunnels);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ViaError {
    #[error("туннель, выбранный для загрузок, удалён")]
    Gone,
    #[error("туннель «{name}» не работает")]
    Down { name: String },
}

impl Via {
    /// `None` — напрямую.
    pub fn setting(&self) -> Option<TunnelId> {
        self.0.world().store.get().settings.updates.via.clone()
    }

    /// Устройство ядра, к которому привязать загрузку через `via`. «Работает» — то же, что в списке туннелей.
    pub async fn interface(&self, via: Option<&TunnelId>) -> Result<Option<String>, ViaError> {
        let Some(id) = via else { return Ok(None) };
        let v = self.0.view(id).await.ok_or(ViaError::Gone)?;
        match v.tunnel.link() {
            Some(l) if v.observed.state == State::Running => Ok(Some(l.kernel().to_owned())),
            _ => Err(ViaError::Down { name: v.tunnel.name().to_owned() }),
        }
    }

    /// `false` — уже так и записано, пусть и удалённый: с ним меняют один канал.
    pub(super) async fn set(&self, via: Option<TunnelId>) -> Result<bool, ApiError> {
        if via == self.setting() {
            return Ok(false);
        }
        let w = self.0.world();
        if via.as_ref().is_some_and(|id| w.store.get().tunnels.get(id).is_none()) {
            return Err(ApiError::new(Code::InvalidBody, "settings.updates.via: такого туннеля нет"));
        }
        settings::write(w.store.clone(), w.bus.clone(), "обновлений", |s| s.updates = UpdatesSettings { via }, || {}).await?;
        Ok(true)
    }
}

#[cfg(test)]
#[path = "via_tests.rs"]
pub(crate) mod tests;
