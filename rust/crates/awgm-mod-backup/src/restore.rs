//! Проверка копии и восстановление из неё (BEHAVIOR.md B4, B5).

use std::collections::BTreeSet;

use awgm_proto::backup::PartReply;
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
        let e = Fail::common(Code::Conflict, "список туннелей, которые удалит восстановление, изменился");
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
        Err(e) if e.is(Code::Unavailable) => stopped(&mut halt),
        Err(e) => {
            // Список удаляемых сменился уже после проверки: ядро не начинало.
            let changed = matches!(&e, CoreError::Api { body, .. } if body.details.as_ref().is_some_and(|d| d.get("deletes").is_some()));
            halt = Some(ErrorBody::new(ReasonCode::TunnelsFailed, "туннели из копии не восстановлены"));
            if changed {
                let why = "список туннелей, которые удалит восстановление, изменился; ничего не изменено, выберите файл ещё раз";
                (PartState::Skipped, Some(ErrorBody::new(ReasonCode::DeletesChanged, why)))
            } else {
                (PartState::Failed, Some(ErrorBody::new(ReasonCode::TunnelsFailed, said(e).message)))
            }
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
            Err(e) if e.is(Code::Unavailable) => stopped(&mut halt),
            Err(e) if e.is(Code::NotFound) => (PartState::Skipped, Some(said(e))),
            Err(e) => (PartState::Failed, Some(said(e))),
        };
        run.part(id, state, reason).await;
    }
}

/// Ядро останавливается: эта часть не начата, остальных оно тоже не примет.
fn stopped(halt: &mut Option<ErrorBody>) -> (PartState, Option<ErrorBody>) {
    *halt = Some(ErrorBody::new(ReasonCode::Stopping, "ядро останавливается"));
    (PartState::Skipped, halt.clone())
}

fn said(e: CoreError) -> ErrorBody {
    Fail::from(e).1
}
