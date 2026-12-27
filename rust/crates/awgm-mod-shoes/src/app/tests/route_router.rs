//! Поддельная таблица маршрутов роутера, отказывающая по заказу.

use super::*;

#[derive(Clone, Default)]
pub(super) struct Router {
    pub(super) table: Arc<Mutex<std::collections::BTreeSet<String>>>,
    pub(super) broken: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) strange: Arc<std::sync::atomic::AtomicBool>,
    /// Destinations an addition of which is refused, each by its index.
    pub(super) refuses: Arc<Mutex<std::collections::BTreeSet<String>>>,
}

impl Router {
    pub(super) fn serve(h: &H) -> Router {
        let router = Router::default();
        let (this, fake) = (router.clone(), h.fake.clone());
        h.fake.on("POST", "/ndms/write", move |r| {
            let none = Vec::new();
            let tolerate = r.body["tolerate"].as_array().unwrap_or(&none);
            let cmds = r.body["cmds"].as_array().expect("commands");
            let (ok, refused) = this.apply(cmds, tolerate);
            let (status, body) = if !refused.is_empty() {
                let errors: Vec<Value> = refused
                    .iter()
                    .map(|i| json!({"index": i, "message": "file exists"}))
                    .collect();
                let body = json!({"code": "ndms_rejected", "message": "refused",
                                  "details": {"errors": errors}});
                (502, body)
            } else if ok {
                (200, json!({"replies": []}))
            } else {
                (502, json!({"code": "ndms", "message": "refused"}))
            };
            fake.rule("POST", "/ndms/write", status, body);
        });
        router
    }

    fn apply(&self, cmds: &[Value], tolerate: &[Value]) -> (bool, Vec<usize>) {
        use std::sync::atomic::Ordering::SeqCst;
        let routes: Vec<&Value> = cmds
            .iter()
            .map(|c| &c["ip"]["route"])
            .filter(|r| r.is_object())
            .collect();
        let adds = routes.iter().any(|r| r["no"].is_null());
        let broken = adds
            && self
                .broken
                .fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1))
                .is_ok();
        let count = if broken {
            routes.len().div_ceil(2)
        } else {
            routes.len()
        };
        let tolerated = !self.strange.load(SeqCst) && tolerate.iter().any(|t| t == "no such route");
        let mut table = self.table.lock().expect("no panic");
        let mut ok = !broken;
        let mut refused = Vec::new();
        let refuses = self.refuses.lock().expect("no panic");
        for (index, route) in routes[..count].iter().enumerate() {
            let text = |key: &str| route[key].as_str().expect("an address").to_owned();
            let name = format!("{}/{}", text("network"), text("mask"));
            if route["no"] == true {
                ok &= table.remove(&name) || tolerated;
            } else if refuses.contains(&name) {
                refused.push(index);
            } else {
                table.insert(name);
            }
        }
        (ok, refused)
    }

    pub(super) fn table(&self) -> Vec<String> {
        let table = self.table.lock().expect("no panic");
        table.iter().cloned().collect()
    }
}

pub(super) fn routed(nets: &[&str]) -> Vec<String> {
    nets.iter().map(|n| format!("{n}/{C}")).collect()
}
