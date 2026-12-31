//! Исключение туннеля из политик доступа, пока нет связи (pingcheck B11 п. 1, B12, B14): снятие разрешений на пороге и
//! возврат на прежние места. Что стоит, решает свежий список роутера; `owned.holds` помнит, что и куда вернуть, и
//! пишется раньше снятия. Чтение, команды и запись — под одним замком (`World::policy_lock`): два туннеля падают в одну
//! секунду, а место в списке зависит от соседа. Повтор отказа — следующая серия провалов, удача или событие туннеля.

use super::*;
use super::record::PolicyHold;
use crate::ndms::policy::Policy;
use crate::ndms::write::escape;

fn permitted(p: &Policy, l: &link::Link) -> bool {
    p.permits.iter().any(|i| i == l.ndms())
}

/// Каким политику знает человек; описания может не быть.
fn title(p: &Policy) -> &str {
    if p.description.is_empty() { &p.name } else { &p.description }
}

impl Task {
    /// Порог: убрать туннель из стандартных политик, где он разрешён сейчас. Снятие не сохраняется.
    pub(super) async fn hold(&self, t: &Tunnel) {
        let Some(l) = t.link().filter(|_| t.check().hold) else { return };
        let _turn = self.w.policy_lock.lock().await;
        let Some(list) = self.policies().await else { return };
        let allowed: Vec<&Policy> = list.iter().filter(|p| p.standard() && permitted(p, l)).collect();
        if allowed.is_empty() {
            return;
        }
        let own = match self.proved(t, l).await {
            Ok((own, _)) => own,
            Err(e) => return crate::log::warn(format_args!("туннель {}: из политик доступа не исключён: {e}", self.id)),
        };
        let mut holds = self.w.store.get().tunnels.get(&self.id).map_or_else(Vec::new, |t| t.holds().to_vec());
        for p in &allowed {
            let at = p.permits.iter().take_while(|i| *i != l.ndms()).count() as u32;
            // Место — в полном списке: удержанные соседи, стоявшие не ниже, вернутся перед ним.
            let order = self.others(p).into_iter().fold(at, |n, o| n + u32::from(o <= n));
            let h = PolicyHold { policy: p.name.clone(), name: title(p).to_owned(), order };
            match holds.iter_mut().find(|x| x.policy == h.policy) {
                Some(x) => *x = h,
                None => holds.push(h),
            }
        }
        // Не записано — не снимаем: возвращать было бы некому.
        if !self.save("место в политиках не записано, туннель из них не исключён", |d, id| record::set_holds(d, id, holds)).await {
            return;
        }
        for p in allowed {
            let name = escape(title(p));
            match self.w.ndms.write_unsaved(&own.policy_deny(&p.name), tolerate_none).await {
                Ok(_) => crate::log::info(format_args!("туннель {}: исключён из политики «{name}» до восстановления связи", self.id)),
                Err(e) => crate::log::warn(format_args!("туннель {}: не исключён из политики «{name}»: {e}", self.id)),
            }
        }
    }

    /// Туннель `by`, через который идёт этот, прошёл порог. На нездоровом пути свои провалы не считаются (B4), и до
    /// своего порога этот не дойдёт: убирается вслед, если и сам без связи. О прежней удаче или без пробы — проба сейчас:
    /// её итог застанет следующая серия `by`, каким бы ни был свой период.
    pub(super) async fn path_dead(&mut self, by: &TunnelId) {
        // Отвечает, но не так (`not_warp`), или уже ожил: путь здоров, и свой счёт идёт.
        if self.w.checks.healthy(by) {
            return;
        }
        let Some(t) = self.still_checked().filter(|t| t.check().hold) else { return };
        if self.checker.no_link() {
            self.hold(&t).await;
        } else if t.holds().is_empty() && self.prober.as_ref().is_some_and(|p| p.flying.is_none()) {
            // Удержанного не торопим: вторая удача сразу за первой вернула бы его раньше срока.
            self.probe();
        }
    }

    /// Вернуть разрешения. Политики нет, разрешение уже стоит или запись чужая — строка стирается без команды.
    pub(super) async fn unhold(&self) {
        let held = || self.w.store.get().tunnels.get(&self.id).filter(|t| !t.holds().is_empty()).cloned();
        if held().is_none() {
            return;
        }
        let _turn = self.w.policy_lock.lock().await;
        let Some(t) = held() else { return };
        let (Some(l), Some(list)) = (t.link(), self.policies().await) else { return };
        let live = t.holds().iter().filter_map(|h| Some((h, list.iter().find(|p| p.name == h.policy)?)));
        let (standing, absent): (Vec<_>, Vec<_>) = live.partition(|(_, p)| permitted(p, l));
        // Стоит и то, что вернули мы, не дождавшись ответа, а снятие тем временем мог сохранить кто-то другой.
        let mut save = !standing.is_empty();
        let mut left = Vec::new();
        if !absent.is_empty() {
            match self.proved(&t, l).await {
                Ok((own, _)) => {
                    for (h, p) in absent {
                        let before = self.others(p).into_iter().filter(|o| *o < h.order).count();
                        // Дальше конца списка роутер не ставит вовсе.
                        let order = (h.order as usize).saturating_sub(before).min(p.permits.len());
                        let name = escape(title(p));
                        match self.w.ndms.write_unsaved(&own.policy_permit(&p.name, order), tolerate_none).await {
                            Ok(_) => {
                                save = true;
                                crate::log::info(format_args!("туннель {}: возвращён в политику «{name}»", self.id));
                            }
                            Err(e) => {
                                crate::log::warn(format_args!("туннель {}: не возвращён в политику «{name}»: {e}", self.id));
                                left.push(h.clone());
                            }
                        }
                    }
                }
                // Своей запись сама уже не станет: повторять нечего, удержания стираются.
                Err(Reason::Foreign(n)) => {
                    let lost = record::not_returned(absent.iter().map(|(h, _)| *h));
                    crate::log::warn(format_args!("туннель {}: запись {n} больше не наша; {lost}", self.id));
                }
                Err(e) => return crate::log::warn(format_args!("туннель {}: в политики доступа не возвращён: {e}", self.id)),
            }
        }
        // Отвергнутый возврат сохранения не заказывает: он повторяется на каждой удаче.
        if save {
            self.w.ndms.saver().request();
        }
        self.save("возврат в политики не записан", |d, id| record::set_holds(d, id, left)).await;
    }

    /// Возвращать больше некому (B14): выключены туннель, его проверка или само исключение. Ждать удач нечего.
    pub(super) async fn sync_holds(&self) {
        let snap = self.w.store.get();
        if snap.tunnels.get(&self.id).is_some_and(|t| !(t.enabled() && t.check().enabled && t.check().hold)) {
            self.unhold().await;
        }
    }

    async fn policies(&self) -> Option<Vec<Policy>> {
        let r = self.w.ndms.policies().await;
        r.inspect_err(|e| crate::log::warn(format_args!("туннель {}: политики доступа не прочитаны: {e}", self.id))).ok()
    }

    /// Места других туннелей, удержанных в политике, по возрастанию. Разрешённый сейчас не удержан, что бы ни говорила
    /// его запись: снятие не прошло или роутер перезагрузили.
    fn others(&self, p: &Policy) -> Vec<u32> {
        let snap = self.w.store.get();
        let held = snap.tunnels.iter().filter(|(id, t)| **id != self.id && t.link().is_some_and(|l| !permitted(p, l)));
        let mut at: Vec<u32> = held.flat_map(|(_, t)| t.holds()).filter(|h| h.policy == p.name).map(|h| h.order).collect();
        at.sort_unstable();
        at
    }
}
