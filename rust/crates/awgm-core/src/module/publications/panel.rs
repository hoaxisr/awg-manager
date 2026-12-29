//! Имя панели (Q1): запись KeenDNS ведёт прямо на адрес панели, владелец — само ядро.

use super::*;

impl Publications {
    /// «Открыть доступ». `Ok` — имя сохранено, действует ли оно — в `overview` (B8).
    pub async fn open_panel(&self, name: Label) -> Result<(), Refusal> {
        let i = self.0.clone();
        detached(async move { i.open_panel(name).await }).await
    }

    /// Адрес панели сменился: запись следует за ним.
    pub fn panel_moved(&self) -> JoinHandle<()> {
        let i = self.0.clone();
        tokio::spawn(async move { i.panel_moved().await })
    }
}

impl Inner {
    /// Куда ведёт запись имени.
    pub(super) fn target(&self, name: &Label) -> SocketAddrV4 {
        let d = self.store.get();
        let at = |port| SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        if d.publications.is_panel(name) { self.fixed.unwrap_or(at(d.listen.port.get())) } else { at(self.ingress.port()) }
    }

    async fn open_panel(&self, name: Label) -> Result<(), Refusal> {
        let mut st = self.st.lock().await;
        let d = self.store.get();
        if let Some(open) = d.publications.panel.as_ref().filter(|n| **n != name) {
            return Err(Refusal::Panel(open.clone()));
        }
        if let Some(m) = d.publications.claims.get(&name).and_then(|c| c.keys().next()) {
            return Err(Refusal::Held(m.clone()));
        }
        let seen = self.see().await;
        self.vacant(&name, &seen)?;
        let n = name.clone();
        self.write(move |p| p.panel = Some(n)).await.map_err(Refusal::Internal)?;
        self.settle(&mut st, Some(&name), seen).await;
        Ok(())
    }

    async fn panel_moved(&self) {
        let mut st = self.st.lock().await;
        let Some(name) = self.store.get().publications.panel.clone() else { return };
        let seen = self.see().await;
        let silent = seen.as_ref().err().cloned();
        self.settle(&mut st, Some(&name), seen).await;
        // Обычно ошибка чтения состояния не меняет, но прежняя запись теперь ведёт на закрытый порт.
        // Имя уже не работало — о причине сказал `settle`.
        if let (Some(e), Some(now)) = (silent, st.get_mut(&name).filter(|n| n.why.is_none())) {
            log::warn(format_args!("публикация {name}: порт панели сменился, запись не исправлена: {}", escape(&e)));
            now.why = Some(ErrorBody::new(PublicationReason::Router, e));
        }
        // Показ до сведения мог застать запись на прежнем порту.
        self.invalidate();
    }
}
