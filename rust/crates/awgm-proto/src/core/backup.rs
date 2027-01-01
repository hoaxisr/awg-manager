//! Резервная копия (право `backup`). Части — готовые куски JSON: ключи в них не разбираются и не копируются.

use std::collections::BTreeSet;

use super::*;
use crate::backup::{BackupKind, CorePlan, Held, Hold, PartReply};

const SLOT: &str = "/backup/slot";

impl Core {
    /// Занять слот операций; возврат — установленные компоненты без вызвавшего. `Transport` — слот мог остаться
    /// занятым: [`Core::backup_release`].
    pub async fn backup_hold(&self, kind: BackupKind) -> Result<Vec<ModuleName>, CoreError> {
        self.json::<Held>(Method::POST, SLOT, Some(&Hold { kind })).await.map(|h| h.modules)
    }

    /// Отдать слот; он не занят — тоже успех.
    pub async fn backup_release(&self) -> Result<(), CoreError> {
        self.call(Method::DELETE, SLOT, None::<&()>).await.map(drop)
    }

    /// Туннели и настройки ядра.
    pub async fn backup_core(&self) -> Result<Bytes, CoreError> {
        self.exchange(Method::GET, "/backup/core", Bytes::new()).await
    }

    /// Что сделает [`Core::backup_put_core`]; слот не нужен.
    pub async fn backup_check_core(&self, part: Bytes) -> Result<CorePlan, CoreError> {
        const PATH: &str = "/backup/core/check";
        read(PATH, &self.exchange(Method::POST, PATH, part).await?)
    }

    /// `deletes` — туннели, с удалением которых согласился человек; нынешний список другой — 409, `details.deletes`.
    pub async fn backup_put_core(&self, part: Bytes, deletes: &BTreeSet<TunnelId>) -> Result<(), CoreError> {
        let ids: Vec<_> = deletes.iter().map(TunnelId::to_string).collect();
        let query = if ids.is_empty() { String::new() } else { format!("?deletes={}", ids.join(",")) };
        self.exchange(Method::PUT, &format!("/backup/core{query}"), part).await.map(drop)
    }

    /// Ответ целиком: [`Taken`](crate::backup::Taken), часть в нём — не копией, а срезом — берёт вызвавший.
    pub async fn backup_part(&self, name: &ModuleName) -> Result<Bytes, CoreError> {
        self.exchange(Method::GET, &part_path(name), Bytes::new()).await
    }

    /// Подходит ли часть установленной версии; слот не нужен.
    pub async fn backup_check_part(&self, name: &ModuleName, part: Bytes) -> Result<PartReply, CoreError> {
        let path = format!("{}/check", part_path(name));
        read(&path, &self.exchange(Method::POST, &path, part).await?)
    }

    pub async fn backup_put_part(&self, name: &ModuleName, part: Bytes) -> Result<PartReply, CoreError> {
        let path = part_path(name);
        read(&path, &self.exchange(Method::PUT, &path, part).await?)
    }
}

fn part_path(name: &ModuleName) -> String {
    format!("/backup/modules/{name}")
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::super::tests::setup;
    use super::*;
    use crate::error::{Code, ErrorBody};
    use serde_json::{Value, json};

    // Мутации: другой метод или путь; `deletes` потерян или пустой в строке запроса; тело не отправлено → красный.
    #[tokio::test]
    async fn backup_calls_on_the_wire() {
        let (_d, fake, core) = setup().await;
        let (firc, part) = ("firc".parse().unwrap(), Bytes::from_static(br#"{"b": 1}"#));
        let plan = json!({"tunnels": 2, "deletes": [{"id": "t-aaaaaa", "name": "а"}], "restarts": []});
        let why = ErrorBody::new(Code::NotFound, "x");
        fake.rule("POST", "/backup/slot", 200, json!({"modules": ["firc", "shoes"]}));
        fake.rule("DELETE", "/backup/slot", 204, Value::Null);
        fake.rule("GET", "/backup/core", 200, json!({"schema": 1}));
        fake.rule("PUT", "/backup/core", 204, Value::Null);
        fake.rule("POST", "/backup/core/check", 200, plan.clone());
        fake.rule("GET", "/backup/modules/firc", 200, json!({"part": {}, "bytes": 1}));
        fake.rule("POST", "/backup/modules/firc/check", 200, json!({"state": "restored"}));
        fake.rule("PUT", "/backup/modules/firc", 200, json!({"state": "failed", "reason": why}));

        let held = core.backup_hold(BackupKind::Restore).await.unwrap();
        assert_eq!(held.iter().map(ModuleName::as_str).collect::<Vec<_>>(), ["firc", "shoes"]);
        core.backup_release().await.unwrap();
        assert_eq!(core.backup_core().await.unwrap(), r#"{"schema":1}"#);
        assert_eq!(serde_json::to_value(core.backup_check_core(part.clone()).await.unwrap()).unwrap(), plan);
        let ids = ["t-bbbbbb", "t-aaaaaa"].map(|t| t.parse().unwrap());
        core.backup_put_core(part.clone(), &ids.into()).await.unwrap();
        core.backup_put_core(part.clone(), &BTreeSet::new()).await.unwrap();
        assert_eq!(core.backup_part(&firc).await.unwrap(), json!({"part": {}, "bytes": 1}).to_string());
        assert_eq!(core.backup_check_part(&firc, part.clone()).await.unwrap(), PartReply::Restored { reason: None });
        assert_eq!(core.backup_put_part(&firc, part).await.unwrap(), PartReply::Failed { reason: why });

        let seen: Vec<_> = fake.requests().into_iter().map(|r| (format!("{} {}?{}", r.method, r.path, r.query), r.body)).collect();
        let sent = json!({"b": 1});
        let want = [
            ("POST /backup/slot?", json!({"kind": "restore"})),
            ("DELETE /backup/slot?", Value::Null),
            ("GET /backup/core?", Value::Null),
            ("POST /backup/core/check?", sent.clone()),
            ("PUT /backup/core?deletes=t-aaaaaa,t-bbbbbb", sent.clone()),
            ("PUT /backup/core?", sent.clone()),
            ("GET /backup/modules/firc?", Value::Null),
            ("POST /backup/modules/firc/check?", sent.clone()),
            ("PUT /backup/modules/firc?", sent),
        ];
        assert_eq!(seen, want.map(|(r, b)| (r.to_owned(), b)));
    }
}
