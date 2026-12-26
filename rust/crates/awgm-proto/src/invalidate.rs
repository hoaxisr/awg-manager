//! Подсказка панели «данные изменились» (`POST /events`).

use crate::core::Core;
use crate::events::Publish;
use crate::log;

/// Отказ — строка `W`: изменение уже случилось, ответ о нём от события не зависит.
pub async fn invalidate(core: &Core, resource: &str, reason: &str) {
    let p = Publish::Invalidate { resource: resource.into(), reason: reason.into() };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!("событие {resource} ({reason}) не опубликовано: {e}"));
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::FakeCore;
    use awgm_devkit::TmpDir;
    use serde_json::json;

    // Мутации: ресурс и причина местами; отказ без строки или строкой `E` → красный.
    #[tokio::test]
    async fn invalidate_publishes_and_only_warns_on_refusal() {
        let d = TmpDir::new("invalidate");
        let sock = d.join("core.sock");
        let fake = FakeCore::start(&sock).await;
        let core = Core::new(sock, "hello".parse().unwrap());
        log::take_lines();
        invalidate(&core, "hello.note", "saved").await;
        assert_eq!(log::take_lines(), Vec::<String>::new());
        assert_eq!(fake.requests()[0].body, json!({"resource": "hello.note", "reason": "saved"}));

        fake.rule("POST", "/events", 500, json!({"code": "internal", "message": "нет"}));
        invalidate(&core, "hello.note", "saved").await;
        let lines = log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("W событие hello.note (saved) не опубликовано: "), "{lines:?}");
    }
}
