//! Интерфейс модуля по его метке: создать или взять стоящий, снять свой.

use super::{Core, CoreError};
use crate::error::Code;
use crate::log;
use crate::ndms::CreateIface;

impl CoreError {
    /// Ядро ответило отказом с этим кодом.
    pub fn is(&self, code: Code) -> bool {
        matches!(self, CoreError::Api { body, .. } if body.code == code.as_str())
    }
}

impl Core {
    /// Id NDMS интерфейса с этим `own_id`: созданного сейчас или уже стоящего — его ядро, сверившись со свежим
    /// списком, называет в отказе. Имя устройства ядро даёт только у созданного.
    pub async fn ndms_ensure_iface(&self, req: &CreateIface) -> Result<(String, Option<String>), CoreError> {
        let e = match self.ndms_create_iface(req).await {
            Ok(made) => return Ok((made.id, Some(made.kernel))),
            Err(e) => e,
        };
        // Без `details.id` это другой 409: создание уже идёт.
        let standing = match &e {
            CoreError::Api { body, .. } if e.is(Code::Conflict) => body.details.as_ref().and_then(|d| d["id"].as_str()),
            _ => None,
        };
        match standing {
            Some(id) => Ok((id.to_owned(), None)),
            None => Err(e),
        }
    }

    /// Снять интерфейс. Нет его или метки модуля на нём — снимать нечего.
    pub async fn ndms_drop_iface(&self, id: &str) -> Result<(), CoreError> {
        match self.ndms_delete_iface(id).await {
            Err(e) if e.is(Code::NotOwned) => {
                log::warn(format_args!("{id} не тронут: метки модуля на нём больше нет"));
                Ok(())
            }
            other => other,
        }
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use crate::core::tests::setup;
    use crate::log::take_lines;
    use crate::ndms::{CreateIface, IfaceClass};
    use serde_json::json;

    // Мутации: 409 без `id` — тоже успех; id из `details` не взят; любой отказ с `details.id` — успех → красный.
    #[tokio::test]
    async fn iface_is_made_or_the_standing_one_taken() {
        let (_d, fake, core) = setup().await;
        let want = CreateIface { class: IfaceClass::Wireguard, own_id: "demo".parse().unwrap(), description: "d".into() };
        let refusal = |code: &str, details| json!({"code": code, "message": "m", "details": details});
        for (status, body, got) in [
            (201, json!({"id": "Wireguard3", "kernel": "nwg3"}), Ok(("Wireguard3".to_owned(), Some("nwg3".to_owned())))),
            (409, refusal("conflict", json!({"id": "Wireguard5"})), Ok(("Wireguard5".to_owned(), None))),
            (409, refusal("conflict", json!({"holder": "x"})), Err("conflict")),
            (502, refusal("ndms_rejected", json!({"id": "Wireguard5"})), Err("ndms_rejected")),
        ] {
            fake.rule("POST", "/ndms/interfaces", status, body);
            let answer = core.ndms_ensure_iface(&want).await;
            assert_eq!(answer.as_ref().ok(), got.as_ref().ok(), "{answer:?}");
            assert!(got.is_ok() || answer.unwrap_err().to_string().contains(got.unwrap_err()));
        }
    }

    // Мутации: `not_owned` — отказ; успехом стал и другой 403 → красный.
    #[tokio::test]
    async fn iface_without_the_label_is_left_alone() {
        let (_d, fake, core) = setup().await;
        fake.rule("DELETE", "/ndms/interfaces/", 204, json!(null));
        take_lines();
        core.ndms_drop_iface("Wireguard3").await.unwrap();
        assert_eq!(take_lines(), Vec::<String>::new());
        fake.rule("DELETE", "/ndms/interfaces/", 403, json!({"code": "not_owned", "message": "m"}));
        core.ndms_drop_iface("Wireguard3").await.unwrap();
        let lines = take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("W Wireguard3 не тронут"), "{lines:?}");
        fake.rule("DELETE", "/ndms/interfaces/", 403, json!({"code": "forbidden", "message": "m"}));
        core.ndms_drop_iface("Wireguard3").await.unwrap_err();
    }
}
