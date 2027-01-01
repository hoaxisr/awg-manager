//! Хук удаления (L5). Интерфейсы серверов после него снимает ядро по метке; здесь — то, чего метка не находит:
//! маршруты сетей за клиентами, `ip static`, `ip nat` и привязка политики каждого сервера из файла. Записи остаются:
//! «с сохранением настроек» «Восстановить» поднимет серверы заново.
//!
//! Принятый из Keenetic (B33) остаётся работать как есть — уходят только правила доступа модуля и сама запись:
//! ядро его забывает, и поставленный снова модуль показал бы его и своим, и заведённым в Keenetic.

use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::{AclSet, IfaceOut};
use awgm_proto::{exit, log};
use awgm_store::StoreHandle;

use crate::data::{self, Data, Server};
use crate::module::NAME;
use crate::acl;
use crate::ops::{at, record};
use crate::ops::discard::{interfaces_of, strip};
use crate::ops::peernets::ACL;

/// Что-то осталось на роутере; причина — в строках `E`.
const FAILED: u8 = 1;

pub async fn run(get: impl Fn(&str) -> Option<String>) -> u8 {
    let loaded = Env::read(get).and_then(|env| {
        let store = awgm_store::load::<Data>(env.data_file.clone(), data::SCHEMA, |w| log::warn(w));
        store.map(|s| (env, s)).map_err(|e| e.to_string())
    });
    let (env, store) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            log::error(e);
            return exit::CONFIG;
        }
    };
    let data = store.get();
    if data.servers.is_empty() {
        return exit::OK;
    }
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let list = match core.ndms_interfaces(true).await {
        Ok(list) => list,
        Err(e) => {
            log::error(format_args!("список интерфейсов роутера не прочитан: {e}"));
            return FAILED;
        }
    };
    let mut code = exit::OK;
    for server in &data.servers {
        if let Err(Fail(_, body)) = clear(&core, &store, &list, server).await {
            let step = body.details.as_ref().and_then(|d| d["step"].as_str()).unwrap_or_default();
            log::error(format_args!("сервер «{}» ({}): отказ на шаге {step}: {}", server.name, server.id, body.message));
            code = FAILED;
        }
    }
    code
}

async fn clear(core: &Core, store: &StoreHandle<Data>, list: &[IfaceOut], server: &Server) -> Result<(), Fail> {
    let (id, data) = (&server.id, store.get());
    let adopted = data.is_adopted(id);
    for own in &interfaces_of(core, &data, list, id).await? {
        if !adopted {
            strip(core, own).await.map_err(|broken| broken.fail)?;
        } else if acl::asked(server) {
            core.set_acl(own.id(), &AclSet { permit: Vec::new(), permit_out: Vec::new() }).await.map_err(|e| at(ACL, e))?;
        }
    }
    if adopted {
        let gone = id.clone();
        record(store, move |data| data.forget(&gone)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
