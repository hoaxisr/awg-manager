//! Туннель из разобранного текста (B26–B29): порт реле, `POST /tunnels` ядру, параметры в файл данных.
//! Второго пути импорта нет: ссылка установки приходит сюда же (B33).

use std::collections::BTreeSet;
use std::convert::Infallible;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::fetch::phobos::PhobosPackage;
use awgm_proto::tunnel::TunnelId;
use serde_json::json;

use crate::engine::{self, Engine};
use crate::instance::{self, Parsed};
use crate::link;
use crate::params;
use crate::refusal;

/// Младший порт реле (B27).
const FIRST_PORT: u16 = 13255;

/// Текст — ссылка `phobos://` или `.conf`; имя со страницы важнее имени из ссылки (B15).
pub fn read(text: &str, page_name: Option<&str>) -> Result<(Parsed, String), Fail> {
    let (parsed, from_link) = match link::payload(text) {
        Some(rest) => {
            if text.len() > link::LINK_MAX {
                return Err(refusal::link("ссылка длиннее 96 КиБ"));
            }
            let (conf, name) = link::decode(rest)?;
            (instance::parse(&conf)?, name)
        }
        None => (instance::parse(text)?, None),
    };
    Ok((parsed, chosen(page_name, from_link)))
}

/// Два текста пакета склеиваются и идут тем же путём, что `.conf` (B33); имя — из каталога пакета `phobos-<имя>`.
pub fn read_package(package: &PhobosPackage, page_name: Option<&str>) -> Result<(Parsed, String), Fail> {
    let parsed = instance::parse(&format!("{}\n{}", package.client, package.instance))?;
    let name = package.name.strip_prefix("phobos-").unwrap_or(&package.name);
    Ok((parsed, chosen(page_name, link::clean(name))))
}

/// Имя со страницы важнее присланного (B15).
fn chosen(page_name: Option<&str>, other: Option<String>) -> String {
    page_name.and_then(link::clean).or(other).unwrap_or_else(|| link::DEFAULT_NAME.to_owned())
}

/// Создать туннель. Начатое доводится до конца и без клиента: иначе туннель остался бы без параметров.
pub async fn create(engine: Engine, parsed: Parsed, name: String) -> Result<(TunnelId, Vec<String>), Fail> {
    awgm_proto::whole::whole(async move {
        let Parsed { params, relay_port, conf, ignored, lowered_mtu } = parsed;
        let id = post(&engine.core, &name, &conf, relay_port).await?;
        if let Some(was) = lowered_mtu {
            params::log_lowered(&id, was);
        }
        let saved_id = id.clone();
        engine
            .store
            .update(move |d| {
                d.tunnels.insert(saved_id, params);
                Ok::<(), Infallible>(())
            })
            .await
            .map_err(|_| {
                let why = "туннель создан, но параметры не сохранились: импортируйте заново или удалите туннель";
                Fail::common(Code::Internal, why).with_details(json!({ "tunnel": id }))
            })?;
        engine.want();
        // Своё `tunnel.changed` туннель дал ещё без параметров: оно пропущено.
        engine.runner.edited(id.clone());
        awgm_proto::invalidate::invalidate(&engine.core, engine::RESOURCE, "import").await;
        Ok((id, ignored))
    })
    .await
}

/// Порт из текста, если свободен, иначе младший свободный; занят (409) — следующий, один повтор (B27).
async fn post(core: &Core, name: &str, conf: &str, wanted: Option<u16>) -> Result<TunnelId, Fail> {
    let mut used: BTreeSet<u16> = core.tunnels().await?.iter().filter_map(|t| t.relay_port).collect();
    let body = |port: u16| {
        json!({"name": name, "backend": "nativewg", "defaultRoute": false, "wan": "auto", "enabled": true, "relayPort": port, "conf": conf})
    };
    let free = |used: &BTreeSet<u16>, wanted: Option<u16>| {
        let found = wanted.filter(|p| !used.contains(p)).or_else(|| (FIRST_PORT..=u16::MAX).find(|p| !used.contains(p)));
        found.ok_or_else(|| Fail::common(Code::Conflict, "свободных портов реле не осталось"))
    };
    let port = free(&used, wanted)?;
    match core.create_tunnel(&body(port)).await {
        // Единственный 409 создания — порт занят другим туннелем.
        Err(CoreError::Api { status: 409, body: e }) if e.code == "conflict" => {
            used.insert(port);
            Ok(core.create_tunnel(&body(free(&used, None)?)).await?)
        }
        made => Ok(made?),
    }
}

#[cfg(test)]
mod tests;
