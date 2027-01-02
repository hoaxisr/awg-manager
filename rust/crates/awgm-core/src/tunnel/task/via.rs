//! Выход обычного nativewg с WAN «Авто» (B54): его называем мы, привязкой пира (`connect via`). Без неё прошивка
//! выбирает по своей таблице и уводит пира в туннель движка, чей маршрут накрыл адрес сервера. Зато и на другой WAN
//! пира теперь переводим мы; на тот же прошивка возвращает его сама.

use super::*;

impl Task {
    /// Основной из поднятых выходов в интернет. Поднятых нет — прежняя привязка, пока такой WAN на роутере есть:
    /// вернётся он — менять будет нечего.
    pub(super) fn auto_wan(&self) -> Option<String> {
        let wan = self.wan.lock().unwrap_or_else(PoisonError::into_inner);
        wan.global().now.or_else(|| self.bound.clone().filter(|b| wan.all().any(|w| w.id == *b)))
    }

    pub(super) fn via(&self, t: &Tunnel) -> Result<Option<String>, Reason> {
        via_of(&self.w.store.get(), t, self.auto_wan().as_deref())
    }

    /// Пир «Авто» привязан не к тому WAN, что выбран сейчас, или ни к какому.
    pub(super) fn astray(&self, t: &Tunnel) -> bool {
        let wan = self.auto_wan();
        t.names_wan() && wan.is_some() && wan != self.bound
    }

    /// Упал WAN пира, а другой поднят: на него — сразу.
    pub(super) async fn leave_fallen(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        if !self.astray(t) {
            return;
        }
        match self.peer_address(t).await {
            Ok(ep) => self.retarget(t, map, ep).await,
            Err(r) => self.set_reason(Some(r)),
        }
    }

    /// Адрес пира; DNS — только если он неизвестен: с упавшим WAN лежит и DNS.
    pub(super) async fn peer_address(&self, t: &Tunnel) -> Result<SocketAddr, Reason> {
        match self.known_endpoint(t).await {
            Some(ep) => Ok(ep),
            None => peer::server(&self.w, t).await,
        }
    }

    /// Строка до сервера, которую обычному nativewg ставила сборка с #1759: прошивка на неё не смотрит, а другому туннелю она
    /// закрыла бы адрес.
    pub(super) async fn drop_line(&self, t: &Tunnel) {
        if t.backend() == Backend::NativeWg
            && t.relay_port().is_none()
            && let Err(e) = kernel::release_route(&kernel::Op::new(&self.w, &self.id)).await
        {
            crate::log::warn(format_args!("туннель {}: прежний маршрут до сервера не снят: {}", self.id, e.for_log()));
        }
    }
}

/// WAN для ответа: тот, к которому привязан пир; не привязан — выбор модели.
pub(super) fn shown(t: &Tunnel, via: &Option<String>, picked: Option<String>) -> Option<String> {
    via.clone().filter(|_| t.names_wan()).or(picked)
}
