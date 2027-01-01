//! Политики доступа (`ip policy`) из настроек роутера. Кэша нет: решения о снятии и возврате
//! разрешения берут свежее чтение — команда по несуществующей политике её создаёт (стенд 31.12).

pub(crate) mod forms;

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use super::facade::Ndms;
use super::transport::RciError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub name: String,
    pub description: String,
    /// Разрешённые интерфейсы по порядку: индекс — `order` команды. Снятые (`no`) и
    /// запрещённые (`enabled: false`) в счёт не идут.
    pub permits: Vec<String>,
    /// Политика не берёт маршруты роутера.
    pub standalone: bool,
}

impl Policy {
    /// Каким политику знает человек; описания может не быть.
    pub fn title(&self) -> &str {
        if self.description.is_empty() { &self.name } else { &self.description }
    }

    /// `interface` разрешён сейчас.
    pub fn allows(&self, interface: &str) -> bool {
        self.permits.iter().any(|i| i == interface)
    }

    /// Заведена веб-интерфейсом роутера: `Policy<N>`.
    pub fn standard(&self) -> bool {
        awgm_proto::policies::standard(&self.name)
    }
}

#[derive(Deserialize)]
struct Wire {
    #[serde(default)]
    description: String,
    #[serde(default)]
    permit: Vec<Permit>,
    #[serde(default)]
    standalone: bool,
}

#[derive(Deserialize)]
struct Permit {
    interface: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    no: bool,
}

/// Политик нет — роутер отдаёт `[]`.
fn policies(v: &Value) -> Result<Vec<Policy>, String> {
    if v.as_array().is_some_and(Vec::is_empty) {
        return Ok(Vec::new());
    }
    let wire = BTreeMap::<String, Wire>::deserialize(v).map_err(|e| e.to_string())?;
    let of = |(name, w): (String, Wire)| {
        let permits = w.permit.into_iter().filter(|p| p.enabled && !p.no).map(|p| p.interface).collect();
        Policy { name, description: w.description, permits, standalone: w.standalone }
    };
    Ok(wire.into_iter().map(of).collect())
}

impl Ndms {
    pub async fn policies(&self) -> Result<Vec<Policy>, RciError> {
        const PATH: &str = "show/rc/ip/policy";
        let v = self.rci.get(PATH).await?;
        policies(&v).map_err(|msg| RciError::Body { op: format!("GET /rci/{PATH}"), msg })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// `Policy5` — ответ роутера после снятия (стенд 31.12); прочие — те же записи под
    /// нестандартными именами.
    const RC: &str = include_str!("testdata/rc_ip_policy.json");

    fn parsed() -> Vec<Policy> {
        policies(&serde_json::from_str(RC).unwrap()).unwrap()
    }

    fn named(name: &str) -> Policy {
        parsed().into_iter().find(|p| p.name == name).unwrap()
    }

    // Мутации: без `!p.no`; без `p.enabled`; описание не брать — красный.
    #[test]
    fn allowed_permits_in_order() {
        let p = named("Policy5");
        assert_eq!((p.description.as_str(), p.permits), ("awgm-probe", vec!["PPPoE0".to_owned(), "Wireguard9".to_owned()]));
        // Только `no`, только `enabled: false` — каждое по отдельности не даёт места.
        let v = json!({"Policy0": {"permit": [
            {"enabled": true, "no": true, "interface": "A"}, {"enabled": false, "interface": "B"}, {"enabled": true, "interface": "C"}]}});
        assert_eq!(policies(&v).unwrap()[0].permits, ["C"]);
        let v = json!({"Policy0": {"standalone": true}, "Policy1": {}});
        assert_eq!(policies(&v).unwrap().iter().map(|p| p.standalone).collect::<Vec<_>>(), [true, false]);
    }

    // Мутации: `standard` — только префикс; без проверки непустого номера — красный.
    #[test]
    fn standard_is_policy_and_digits() {
        let std: Vec<String> = parsed().into_iter().filter(Policy::standard).map(|p| p.name).collect();
        assert_eq!(std, ["Policy0", "Policy5"]);
        assert!(!Policy { name: "Policy".into(), description: String::new(), permits: Vec::new(), standalone: false }.standard());
    }

    // Мутации: без ветки `[]`; любой массив — пусто; чужая форма — пусто — красный.
    #[test]
    fn empty_array_is_no_policies_other_shape_is_error() {
        assert_eq!(policies(&json!([])), Ok(Vec::new()));
        for bad in [json!([1]), json!(null), json!({"Policy0": {"permit": [{}]}})] {
            assert!(policies(&bad).is_err(), "{bad}");
        }
    }
}
