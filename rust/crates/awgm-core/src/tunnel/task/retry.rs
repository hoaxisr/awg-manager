//! Таблица причин (Q3): по какому событию повторять отказ и разрешать имя заново (Р27).

use super::*;

impl Reason {
    /// Таблица причин (Q3): повторять ли отказ по событию. `busy` — идёт своё окно. Чего
    /// в таблице нет — не повод.
    pub(in crate::tunnel) fn retry_on(&self, ev: &Event, busy: bool) -> bool {
        use Event as E;
        let outside = !busy && matches!(ev, E::World | E::Hook(_));
        match self {
            Reason::NoModule(_) => matches!(ev, E::KmodLoaded | E::Enable),
            Reason::Dns(_) => dns_retry(ev, busy),
            // `KmodLoaded` — отказ `Suspend` без ответа NDMS: перезагрузки модуля не было,
            // а остановка могла пройти наполовину; поднять обратно (финальное ревью).
            Reason::Ndms(_) | Reason::NdmsSilent => {
                outside || matches!(ev, E::Wan(_) | E::ParentUp(_) | E::Boot | E::Enable | E::Disable | E::Edited(_) | E::KmodLoaded)
            }
            // Р28: отказ на те же данные детерминирован, по хукам не повторяется.
            Reason::Rejected(_) => matches!(ev, E::Enable | E::Disable | E::Edited(_)),
            Reason::WanDown => matches!(ev, E::Wan(WanChange::Up(_)) | E::Boot | E::Edited(_)),
            Reason::ParentDown => matches!(ev, E::ParentUp(_) | E::Edited(_)),
            // `World`: метку родителю вернули — список перечитан, хука об описании нет.
            Reason::ParentGone => matches!(ev, E::World | E::ParentUp(_) | E::Enable | E::Edited(_)),
            // `ParentUp`: путь в родителя не встал — ребёнок kernel не поднят (B18). `RouteFreed`: маршрут до
            // сервера держал другой туннель. `Linked`: туннель работает, а ошибка — о прошлой попытке.
            Reason::Kernel(_) => matches!(ev, E::Linked | E::Wan(_) | E::ParentUp(_) | E::RouteFreed | E::Enable | E::Disable | E::Edited(_)),
            Reason::AddressConflict(_) | Reason::Foreign(_) | Reason::RemovedExternally | Reason::Unsupported(_) => {
                matches!(ev, E::Enable | E::Edited(_))
            }
        }
    }
}

/// Р27: повод разрешить имя сервера заново.
pub(super) fn dns_retry(ev: &Event, busy: bool) -> bool {
    use Event as E;
    match ev {
        E::World | E::Hook(_) => !busy,
        E::Wan(WanChange::Up(_) | WanChange::Addr(_)) | E::Enable | E::Edited(_) => true,
        _ => false,
    }
}
