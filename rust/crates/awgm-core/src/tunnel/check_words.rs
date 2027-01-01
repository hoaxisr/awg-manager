//! Что из проверок туннеля попадает в журнал приложения: смены связи и неудачи до порога. Каждую пробу
//! ведёт журнал проверок (`checks`).

use awgm_proto::check::CheckState;

use super::checks::{LogEntry, Transition};
use crate::log;

/// `was` и `now` — состояние проверки до записи и после. Лежащий туннель молчит до возвращения связи: `W`
/// уходит и в журнал роутера.
pub fn tell(e: &LogEntry, was: CheckState, now: CheckState) {
    let id = &e.id;
    let why = if e.error.is_empty() { String::new() } else { format!(": {}", e.error) };
    match (e.ok, now) {
        // Без счёта: туннель опущен или попросили проверить опущенный.
        _ if e.threshold == 0 => {}
        (true, CheckState::Ok) if was == CheckState::Waiting => log::info(format_args!("туннель {id}: связь есть")),
        (true, CheckState::Ok) if was != CheckState::Ok => log::info(format_args!("туннель {id}: связь восстановлена")),
        (true, _) => {}
        (false, CheckState::Paused) => log::warn(format_args!("туннель {id}: проверка связи на паузе, путь до сервера не работает{why}")),
        (false, _) if was == CheckState::Down => {}
        (false, _) if e.transition == Some(Transition::Failed) => {
            log::warn(format_args!("туннель {id}: связи нет, неудачных проверок подряд: {}{why}", e.fails));
        }
        (false, _) => log::warn(format_args!("туннель {id}: проверка связи не прошла, попытка {} из {}{why}", e.fails, e.threshold)),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::tunnel::check::Checker;
    use crate::tunnel::probe::Outcome;
    use crate::tunnel::record::TunnelId;
    use awgm_proto::check::{CheckCause, CheckSettings};

    /// Строка подсистемы `tunnel` — для теста `log`.
    pub fn say(text: &str) {
        log::warn(text);
    }

    /// Строки журнала по итогам подряд: `+` успех, `-` провал, `x` провал без пути до сервера.
    fn said(c: &mut Checker, g: u64, steps: &str) -> Vec<String> {
        log::take_lines();
        for r in steps.chars() {
            let ok = r == '+';
            let error = if ok { "" } else { "нет ответа" }.into();
            let o = Outcome { ok, latency_ms: None, colo: String::new(), loc: String::new(), cause: (!ok).then_some(CheckCause::NoLink), error, date: None };
            let was = c.state();
            if let Some(s) = c.result(g, o, r != 'x', 1, &CheckSettings::default()) {
                tell(&s.entry, was, c.state());
            }
        }
        log::take_lines()
    }

    // Мутации: провалы лежащего туннеля пишутся; первая удача из `down` — уже «восстановлена»; удача пишется
    // каждый раз; пауза записи не даёт.
    #[test]
    fn link_changes_are_told_once() {
        let mut c = Checker::new(TunnelId::from_u30(0));
        let g = c.reset(false);
        let id = TunnelId::from_u30(0);
        assert_eq!(said(&mut c, g, "++"), [format!("I туннель {id}: связь есть")]);
        assert_eq!(
            said(&mut c, g, "-----+"),
            [
                format!("W туннель {id}: проверка связи не прошла, попытка 1 из 3: нет ответа"),
                format!("W туннель {id}: проверка связи не прошла, попытка 2 из 3: нет ответа"),
                format!("W туннель {id}: связи нет, неудачных проверок подряд: 3: нет ответа"),
            ]
        );
        assert_eq!(said(&mut c, g, "++"), [format!("I туннель {id}: связь восстановлена")]);
        assert_eq!(said(&mut c, g, "xx"), [format!("W туннель {id}: проверка связи на паузе, путь до сервера не работает: нет ответа")]);
        assert_eq!(said(&mut c, g, "+"), [format!("I туннель {id}: связь восстановлена")]);
        tell(&c.skipped(1), c.state(), c.state());
        tell(&c.pause(1).unwrap(), CheckState::Ok, CheckState::Paused);
        assert!(log::take_lines().is_empty());
    }
}
