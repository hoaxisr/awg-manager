//! Ответ `GET /state`: политики ядра и имена к ним.

use std::collections::BTreeMap;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::fail::Fail;
use awgm_proto::hotspot::HOTSPOT;
use awgm_proto::ndms::answer::accepted;
use awgm_proto::ndms::unlabeled;
use awgm_proto::policies::{Policies, Policy};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::devices::{Device, devices};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(flatten)]
    core: Policies,
    devices: Vec<Device>,
    /// Почему в `devices` только назначенные политикам и без имён: список роутера не прочитан.
    #[serde(skip_serializing_if = "Option::is_none")]
    devices_reason: Option<ErrorBody>,
    /// Имена интерфейсов из `segments` политик.
    segments: BTreeMap<String, String>,
    /// Политика → компоненты, чьи правила её называют.
    in_rules: BTreeMap<String, Vec<String>>,
}

/// Что открывает движок: политики, названные его правилами, — видимым именем или `Policy<N>`.
#[derive(Deserialize)]
struct Used {
    policies: Vec<String>,
}

/// Движки, чьи правила называют политику; ключ — `<имя>.policies`.
const ENGINES: [&str; 1] = ["firc"];

pub async fn state(core: &Core) -> Result<State, Fail> {
    let all = core.policies().await?;
    let (hosts, devices_reason) = match hosts(core).await {
        Ok(hosts) => (hosts, None),
        Err(e) => (Value::Null, Some(e.1)),
    };
    let segments = segments(core, &all.policies).await?;
    let mut in_rules: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for engine in ENGINES {
        for name in named(&used(core, engine).await, &all.policies) {
            in_rules.entry(name.to_owned()).or_default().push(engine.to_owned());
        }
    }
    Ok(State { devices: devices(&hosts, &all.policies), devices_reason, segments, in_rules, core: all })
}

/// Отказ роутера внутри ответа 200 — не прочитано, а не «устройств нет».
async fn hosts(core: &Core) -> Result<Value, Fail> {
    let answer = core.ndms_rci(HOTSPOT).await?;
    accepted(&answer).map_err(|why| Fail::common(Code::Unavailable, format!("роутер отказал: {why}")))?;
    Ok(answer)
}

/// Список ядра свежий: его только что перечитал `GET /policies`.
async fn segments(core: &Core, policies: &[Policy]) -> Result<BTreeMap<String, String>, CoreError> {
    let bound = |id: &String| policies.iter().any(|p| p.segments.contains(id));
    if policies.iter().all(|p| p.segments.is_empty()) {
        return Ok(BTreeMap::new());
    }
    let ifaces = core.ndms_interfaces(false).await?.into_iter().filter(|i| bound(&i.id));
    Ok(ifaces.map(|i| (i.id, unlabeled(&i.description).to_owned())).filter(|(_, name)| !name.is_empty()).collect())
}

/// Движка нет, он не запущен или не отвечает — его правил не видно; страницу это не закрывает.
async fn used(core: &Core, engine: &str) -> Vec<String> {
    core.shared::<Used>(&format!("{engine}.policies")).await.map_or_else(|_| Vec::new(), |u| u.policies)
}

/// Движок узнаёт политику и по видимому имени, и оно главнее.
fn named<'a>(used: &[String], policies: &'a [Policy]) -> std::collections::BTreeSet<&'a str> {
    let of = |key: &String| policies.iter().find(|p| p.title == *key).or_else(|| policies.iter().find(|p| p.name == *key));
    used.iter().filter_map(of).map(|p| p.name.as_str()).collect()
}
