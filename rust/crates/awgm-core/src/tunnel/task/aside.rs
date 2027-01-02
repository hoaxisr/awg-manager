//! Поднятый обычный nativewg (B54): пира ведёт прошивка, а маршрут до его сервера мимо туннелей — мы. Пиру здесь
//! ничего не повторяется, а отказ маршрута ошибкой туннеля не бывает.

use super::*;

impl Task {
    /// Маршрут до адреса пира по нынешнему WAN. У kernel и реле свой путь и свои отказы.
    pub(super) async fn lead(&self, t: &Tunnel, map: &BTreeMap<String, Iface>, ip: IpAddr) {
        if t.needs_route() {
            return;
        }
        let tg = self.target(t, map).ok();
        native::lead(&self.w, &self.id, t, ip, tg.as_ref().and_then(Target::wan)).await;
    }

    /// Упал WAN, через который стоит маршрут, или освободилась строка, которой нет: путь заново до прежнего адреса —
    /// с упавшим WAN лежит и DNS.
    pub(super) async fn relead(&self, ev: &Event, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        let on = relay::exit(t);
        let moved = on.is_none() || matches!(ev, Event::Wan(WanChange::Down(id)) if on.as_ref() == Some(id));
        if moved
            && t.leads_route()
            && let Some(ep) = self.known_endpoint(t).await
        {
            self.lead(t, map, ep.ip()).await;
        }
    }
}
