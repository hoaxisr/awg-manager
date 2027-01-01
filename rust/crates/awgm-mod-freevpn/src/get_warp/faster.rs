//! Туннель работает — сервер ему меняют только на заметно более быстрый (B88).

use awgm_proto::check::CheckState;

use super::*;
use crate::proton_http::PING_WINDOW;
use crate::scanner::PING_IP;
use crate::tunnel_status::{Code, Status};

/// Задержка нынешнего сервера — тем же замером, что у находок. Меряется до поиска: ключом самого туннеля поиск
/// рвёт его связь. `None` — сравнивать не с чем: туннель создаётся либо не работает, или сервер назвал человек.
pub(super) async fn current_ms(args: &GetWarpTaskArgs) -> Result<Option<u32>, FreeVpnError> {
    let Some(t) = args.undo.before.as_ref().map(|b| &b.tunnel) else {
        return Ok(None);
    };
    let compare = match &args.auto {
        Some(task) => task.run.slow.is_some(),
        None => args.req.endpoints.is_empty() && Status::of(t, false).code == Code::Working,
    };
    if !compare {
        return Ok(None);
    }
    let iface = t.link.as_ref().map(|l| warp::sanitize_iface_name(&l.kernel)).filter(|k| !k.is_empty());
    let measured = match iface {
        Some(iface) => (args.st.pinger)(vec![PING_IP], Some(iface), PING_WINDOW).await.map_err(|e| e.to_string()),
        None => Err("интерфейс туннеля не поднят".to_owned()),
    };
    let why = match measured.map(|rtt| rtt.get(&PING_IP).copied()) {
        Ok(Some(ms)) => return Ok(Some(ms)),
        Ok(None) => "ответа нет".to_owned(),
        Err(e) => e,
    };
    // Проверка не идёт: работает ли туннель, неизвестно. Человек меняет ему сервер, как лежащему.
    if args.auto.is_none() && matches!(t.check.state, CheckState::Off | CheckState::Paused) {
        return Ok(None);
    }
    Err(FreeVpnError::PingFailed(format!("задержка нынешнего сервера не измерена, сервер не сменён: {why}")))
}

/// Предел задержки находок, ради которых стоит рвать рабочую связь: 80 % задержки нынешнего сервера `now`, а если
/// человек задал строже (`asked`, 0 — не задан) — его. Держит его движок: медленные не занимают места среди находок.
pub(super) fn limit(now: u32, asked: u32) -> u32 {
    let limit = now.saturating_mul(4) / 5;
    if asked == 0 { limit } else { limit.min(asked) }
}

/// Последняя проверка находок: задержка ноль — неизвестна.
pub(super) fn only_faster(mut hits: Vec<Hit>, now: u32) -> Result<Vec<Hit>, FreeVpnError> {
    hits.retain(|h| (1..=limit(now, 0)).contains(&h.ping_ms));
    if hits.is_empty() {
        return Err(FreeVpnError::NoFaster(format!(
            "сервера заметно быстрее нынешнего ({now} мс) не нашлось, сервер не сменён"
        )));
    }
    Ok(hits)
}
