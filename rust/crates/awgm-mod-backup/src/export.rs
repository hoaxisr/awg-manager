//! Создание копии (BEHAVIOR.md B3).

use std::collections::BTreeMap;

use awgm_proto::backup::{ARCHIVE_MAX, Taken, over_limit, too_large};
use awgm_proto::clock::unix_now;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::whole::whole;
use serde_json::json;
use serde_json::value::RawValue;

use crate::envelope::{Skipped, assemble, cut};
use crate::keeper::{Keeper, Run};
use crate::view::Kind;

pub struct Exported {
    pub at: u64,
    pub file: Vec<u8>,
}

/// Ушедший браузер начатого не бросает: слот отдаётся после последней части.
pub async fn export(keeper: Keeper) -> Result<Exported, Fail> {
    whole(async move {
        let run = keeper.begin(Kind::Export, Vec::new()).await?;
        let done = collect(&run).await;
        run.end(None).await;
        done
    })
    .await
}

async fn collect(run: &Run) -> Result<Exported, Fail> {
    let at = unix_now();
    // Текст разборщика повторяет значения, а в ответе ключи.
    let odd = |_| Fail::common(Code::Internal, "ответ ядра не читается");
    let own = run.core().backup_core().await?;
    let (mut size, mut largest, mut parts, mut skipped) = (own.len(), None, BTreeMap::new(), Vec::new());
    for name in &run.modules {
        let answer = run.core().backup_part(name).await?;
        match serde_json::from_slice::<Taken<&RawValue>>(&answer).map_err(odd)? {
            Taken::Part { part, bytes } => {
                if largest.as_ref().is_none_or(|(_, most)| *most < bytes) {
                    largest = Some((name, bytes));
                }
                size += part.get().len();
                parts.insert(name.clone(), cut(&answer, part));
            }
            Taken::Skipped { skipped: reason } => skipped.push(Skipped { module: name.clone(), reason }),
        }
        // Файла уже не выйдет, дальше ищется только самый большой.
        if size > ARCHIVE_MAX {
            parts.clear();
        }
    }
    if size <= ARCHIVE_MAX {
        let file = assemble(at, run.core_version(), &own, &parts, skipped).map_err(odd)?;
        if file.len() <= ARCHIVE_MAX {
            return Ok(Exported { at, file });
        }
    }
    Err(match largest {
        Some((name, bytes)) => Fail::common(Code::Conflict, too_large(name, bytes)).with_details(json!({"module": name, "bytes": bytes})),
        None => Fail::common(Code::Conflict, over_limit()),
    })
}
