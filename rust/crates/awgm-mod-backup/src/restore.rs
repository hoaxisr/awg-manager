//! Проверка копии и восстановление из неё (BEHAVIOR.md B4, B5).

use std::collections::BTreeSet;

use awgm_proto::backup::{DELETES_CHANGED, PartReply};
use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::tunnel::TunnelId;
use awgm_proto::whole::whole;
use axum::body::Bytes;
use serde_json::json;

use crate::envelope::{self, Envelope};
use crate::keeper::{Keeper, Run};
use crate::place::{refusal, unread};
use crate::view::{CORE, Kind, Part, PartState, Preview, ReasonCode, Verdict, Will};

fn invalid(why: String) -> Fail {
    Fail::common(Code::InvalidBody, why)
}

/// Проверить всё, ничего не меняя; слот не нужен.
pub async fn check(core: &Core, file: &Bytes) -> Result<(Envelope, Preview), Fail> {
    let part = envelope::core(file).map_err(invalid)?;
    let plan = core.backup_check_core(part.clone()).await.map_err(|e| refusal(e, file, &part))?;
    let copy = envelope::parse(file).map_err(invalid)?;
    let mut modules = Vec::new();
    for (name, part) in &copy.modules {
        let (verdict, reason) = match core.backup_check_part(name, part.clone()).await {
            Ok(PartReply::Restored { .. }) => (Will::Restore, None),
            Ok(PartReply::Skipped { reason } | PartReply::Failed { reason }) => (Will::Skip, Some(reason)),
            // Часть самого модуля: сами мы её не кладём, но файл могли править.
            Err(e) if e.is(Code::NotFound) => (Will::Skip, Some(said(e))),
            Err(e) => return Err(refusal(e, file, part)),
        };
        let title = envelope::title(part).map_err(|e| unread((&e).into(), file, part))?;
        modules.push(Verdict { name: name.clone(), title, verdict, reason });
    }
    let preview = Preview { exported_at: copy.exported_at, core_version: copy.core_version.clone(), plan, modules };
    Ok((copy, preview))
}

/// Проверка и занятие слота — здесь, работа — в своей задаче; её ход и итог — в `GET /state`.
pub async fn restore(keeper: Keeper, file: Bytes, deletes: BTreeSet<TunnelId>) -> Result<(), Fail> {
    let (copy, preview) = check(keeper.core(), &file).await?;
    if preview.plan.doomed() != deletes {
        let e = Fail::common(Code::Conflict, DELETES_CHANGED);
        return Err(e.with_details(json!({"deletes": preview.plan.deletes})));
    }
    let part = |id: &str, title| Part { id: id.to_owned(), title, state: PartState::Pending, reason: None };
    let mut parts = vec![part(CORE, None)];
    parts.extend(preview.modules.into_iter().map(|m| part(m.name.as_str(), Some(m.title))));
    whole(async move {
        let run = keeper.begin(Kind::Restore, parts).await?;
        tokio::spawn(async move {
            log::info("восстановление из копии начато");
            let exported_at = copy.exported_at;
            work(&run, copy, deletes).await;
            log::info(format_args!("восстановление из копии закончено: {}", run.summary()));
            run.end(Some(exported_at)).await;
        });
        Ok(())
    })
    .await
}

/// Туннели — первыми, и без них — ничего: файлы компонентов ссылаются на туннели копии.
async fn work(run: &Run, copy: Envelope, deletes: BTreeSet<TunnelId>) {
    // Почему следующие части не начинать.
    let mut halt: Option<ErrorBody> = None;
    run.part(CORE, PartState::Running, None).await;
    let (state, reason) = match run.core().backup_put_core(copy.core, &deletes).await {
        Ok(()) => (PartState::Restored, None),
        Err(e) => {
            let Broken { state, reason, rest } = broken(CORE, &e).unwrap_or_else(|| Broken {
                state: PartState::Failed,
                reason: core_failed(e),
                rest: ErrorBody::new(ReasonCode::TunnelsFailed, "туннели из копии не восстановлены"),
            });
            halt = Some(rest);
            (state, Some(reason))
        }
    };
    run.part(CORE, state, reason).await;
    for (name, part) in copy.modules {
        let id = name.as_str();
        if let Some(why) = &halt {
            run.part(id, PartState::Skipped, Some(why.clone())).await;
            continue;
        }
        run.part(id, PartState::Running, None).await;
        let (state, reason) = match run.core().backup_put_part(&name, part).await {
            Ok(PartReply::Restored { reason }) => (PartState::Restored, reason),
            Ok(PartReply::Skipped { reason }) => (PartState::Skipped, Some(reason)),
            Ok(PartReply::Failed { reason }) => (PartState::Failed, Some(reason)),
            Err(e) => match broken(id, &e) {
                Some(Broken { state, reason, rest }) => {
                    halt = Some(rest);
                    (state, Some(reason))
                }
                None if e.is(Code::NotFound) => (PartState::Skipped, Some(said(e))),
                None => (PartState::Failed, Some(said(e))),
            },
        };
        run.part(id, state, reason).await;
    }
}

/// После этой части остальные не начинать.
struct Broken {
    state: PartState,
    reason: ErrorBody,
    /// Причина у остальных.
    rest: ErrorBody,
}

/// Отказ на части `id` — в журнал: его текст ядро само пишет не всегда. `None` — другим частям он не мешает.
fn broken(id: &str, e: &CoreError) -> Option<Broken> {
    log::error(format_args!("восстановление из копии: {id}: {e}"));
    if matches!(e, CoreError::Transport(_)) {
        let lost = |why| ErrorBody::new(ReasonCode::ConnectionLost, why);
        return Some(Broken {
            state: PartState::Unknown,
            reason: lost("связь с AWG Manager прервалась, итог этой части неизвестен: повторите восстановление"),
            rest: lost("связь с AWG Manager прервалась"),
        });
    }
    // Эта часть не начата, остальных ядро тоже не примет.
    let stopping = || ErrorBody::new(ReasonCode::Stopping, "ядро останавливается");
    e.is(Code::Unavailable).then(|| Broken { state: PartState::Skipped, reason: stopping(), rest: stopping() })
}

fn core_failed(e: CoreError) -> ErrorBody {
    let ErrorBody { message, details, .. } = said(e);
    if details.is_some_and(|d| d.get("deletes").is_some()) {
        let why = format!("{DELETES_CHANGED}; часть туннелей могла быть уже удалена, выберите файл ещё раз");
        return ErrorBody::new(ReasonCode::DeletesChanged, why);
    }
    ErrorBody::new(ReasonCode::TunnelsFailed, message)
}

fn said(e: CoreError) -> ErrorBody {
    Fail::from(e).1
}
