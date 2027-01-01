//! Перевод туннеля с модуля ядра на средства Keenetic (B52): что он сделает и сам перевод.

use serde::Serialize;

use super::*;
use crate::ndms::bound::Bound;

/// Ответ `GET /api/tunnels/{id}/convert` — всё, что показывает подтверждение. Перевести нельзя — только `refusal`:
/// роутер тогда не спрашивается.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertPlan {
    possible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<String>,
    /// Прежний интерфейс; нет его, если туннель ещё не запускали.
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<awgm_proto::tunnel::TunnelLink>,
    /// Политики доступа, где туннель стоит или куда вернётся со связью: названия.
    policies: Vec<String>,
    /// Среди выходов в интернет туннеля не было, а станет: средствами Keenetic он там всегда.
    hidden_from_exits: bool,
    /// Туннели, идущие через этот: связь у них прервётся.
    children: Vec<Child>,
    /// Диапазон, от которого останется нижняя граница.
    #[serde(skip_serializing_if = "Option::is_none")]
    keepalive: Option<Keepalive>,
    /// Заведённое на прежнем интерфейсе не туннелем: пропадёт вместе с ним.
    manual: Vec<Bound>,
}

#[derive(Debug, Serialize)]
struct Child {
    id: TunnelId,
    name: String,
}

#[derive(Debug, Serialize)]
struct Keepalive {
    was: String,
    becomes: String,
}

impl Tunnels {
    pub async fn convert_plan(&self, id: &TunnelId) -> Result<ConvertPlan, TunnelError> {
        let snap = self.x.w.store.get();
        let t = self.record(id)?;
        match record::converted(&snap.tunnels, id, self.x.w.release.as_ref()) {
            Ok(_) => {}
            Err(e @ RecordError::NoConvert(_)) => return Ok(ConvertPlan { refusal: Some(e.to_string()), ..ConvertPlan::default() }),
            Err(e) => return Err(TunnelError::Record(e)),
        }
        let keepalive = t.peer().persistent_keepalive.as_deref().filter(|k| k.contains('-'));
        let children = snap.tunnels.iter().filter(|(_, c)| record::goes_via(c, id));
        let mut plan = ConvertPlan {
            possible: true,
            hidden_from_exits: !t.default_route(),
            children: children.map(|(id, c)| Child { id: id.clone(), name: c.name().to_owned() }).collect(),
            keepalive: keepalive.map(|k| Keepalive { was: k.to_owned(), becomes: conf::keepalive_floor(k).to_owned() }),
            ..ConvertPlan::default()
        };
        let Some(l) = t.link() else { return Ok(plan) };
        let silent = |e: crate::ndms::transport::RciError| TunnelError::Failed(Reason::Ndms(e.to_string()));
        let held = |p: &str| t.holds().iter().any(|h| h.policy == p);
        let policies = self.x.w.ndms.policies().await.map_err(silent)?;
        let here = policies.iter().filter(|p| p.permits.iter().any(|i| i == l.ndms()) || held(&p.name));
        plan.policies = here.map(|p| p.title().to_owned()).collect();
        plan.manual = self.x.w.ndms.bound(l.ndms()).await.map_err(silent)?;
        // Поставленное самим туннелем он поставит и на новый интерфейс, а маршрут по умолчанию ему там не нужен.
        plan.manual.retain(|b| match b {
            Bound::Route(r) => r != Bound::DEFAULT || !t.default_route(),
            Bound::NameServer(a) => a.parse().map_or(true, |a| !t.dns_set().contains(&a)),
            Bound::DnsRoute(_) => true,
        });
        plan.interface = Some(awgm_proto::tunnel::TunnelLink { ndms: l.ndms().to_owned(), kernel: l.kernel().to_owned() });
        Ok(plan)
    }

    /// Итог — когда запись уже другая и прежний интерфейс снесён; поднимается новый после ответа. Отмена вызова
    /// перевода не прерывает: его ведёт задача туннеля.
    pub async fn convert(&self, id: &TunnelId) -> Result<(), TunnelError> {
        self.x.open()?;
        self.record(id)?;
        let (tx, rx) = oneshot::channel();
        self.x.send(id, Event::Convert(tx))?;
        rx.await.map_err(|_| TunnelError::Closed)?
    }
}
