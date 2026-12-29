//! Что видит фальшивое ядро: держатель группы и публикации.

use super::*;

impl Fx {
    pub(in crate::manager::tests) fn set_holder(&self, name: Option<&str>) {
        *self.holder.lock().unwrap() = name.map(str::to_owned);
        self.fake
            .rule("GET", "/exclusive", 200, crate::testutil::exclusive_body(&self.holder.lock().unwrap()));
    }

    pub(in crate::manager::tests) fn publish_reasons(&self) -> Vec<String> {
        self.fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/events")
            .filter(|r| r.body["resource"] == RESOURCE_STATUS)
            .filter_map(|r| r.body["reason"].as_str().map(str::to_owned))
            .collect()
    }

    pub(in crate::manager::tests) async fn wait_for_publish(&self, reason: &str) -> bool {
        crate::testutil::wait_until(&self.fake, || self.publish_reasons().iter().any(|r| r == reason)).await
    }

    /// Каждое событие `firc.status`, принятое ядром, и состояние операции в этот миг.
    pub(in crate::manager::tests) fn fake_status_events(&self) -> mpsc::UnboundedReceiver<(String, crate::OpStatus)> {
        let (tx, rx) = mpsc::unbounded_channel();
        let lock = self.manager.op_lock();
        self.fake.on("POST", "/events", move |r| {
            if r.body["resource"] == RESOURCE_STATUS {
                let _ = tx.send((r.body["reason"].as_str().unwrap_or_default().to_owned(), lock.status()));
            }
        });
        rx
    }
}
