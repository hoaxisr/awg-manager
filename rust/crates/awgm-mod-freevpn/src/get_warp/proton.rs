//! Автоподмена сервера туннеля ProtonVPN: тот же путь, что у WARP, но без поиска (B82).

use super::*;
use crate::autoswap::TRIES_MAX;
use crate::proton_http;

/// Берёт следующие серверы из списка учётной записи и ставит их туннелю по одному, пока он не соединится.
pub(super) async fn run_proton_swap(args: &mut GetWarpTaskArgs, scrubber: &SecretScrubber) -> StepOutcome {
    let st = args.st.clone();
    let id = args.req.target_id.clone();
    let stage = GetWarpStage::Search;
    let data = st.data();
    let snapshot = match st.snapshot(&data).await {
        Ok(s) => s,
        Err(e) => return StepOutcome::Failed(stage, e),
    };
    let found = snapshot.tunnels().iter().find(|t| t.id == id);
    let Some((tun, task)) = found.zip(args.auto.as_ref()) else {
        return StepOutcome::Failed(stage, FreeVpnError::TunnelGone(format!("туннель {id} не найден")));
    };
    if let Some(tunnel) = snapshot.raw_tunnel(&id) {
        args.undo.remember(&data, tunnel, true);
    }
    let tried = &task.run.tried;
    let mut next = match proton_http::next_servers(&data, tun, tried, st.proton_rt.now_unix()) {
        Ok(next) => next,
        Err(e) => return StepOutcome::Failed(stage, e),
    };
    next.truncate(TRIES_MAX.saturating_sub(tried.len()));
    if next.is_empty() {
        let e = FreeVpnError::NoWorkingAttempt("других серверов ProtonVPN в списке нет".to_owned());
        return StepOutcome::Failed(stage, e);
    }
    let hits = next.into_iter().map(|s| Hit { endpoint: s.endpoint, colo: s.city, ..Hit::default() }).collect();
    let mode = tun.mode;
    place_found(args, scrubber, Some(mode), Found { hits, awg: AwgParams::default(), put_awg: None }, None).await
}
