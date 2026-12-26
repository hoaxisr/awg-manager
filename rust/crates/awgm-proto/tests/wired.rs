//! Каркас целиком: наименьший модуль из `awgm_proto` проходит проверки, которыми подключение каркаса
//! сверяют все модули (`awgm_devkit::wired`).

use std::convert::Infallible;

use awgm_devkit::rig::{Rig, Stop, Vars};
use awgm_devkit::wired::wired;
use awgm_proto::module::Module;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::start::hold;
use axum::Router;
use axum::routing::get;

async fn run(vars: Vars, stop: Stop) -> u8 {
    let module = match Module::open("hello", vars, |_| Ok::<_, Infallible>(())) {
        Ok((module, ())) => module,
        Err(code) => return code,
    };
    let core = module.core.clone();
    let app = Router::new().route("/api/m/hello/a", get(|| async {}));
    module.run(same_version(refusals(app)), stop, hold(&core)).await
}

// Мутации — в `awgm_proto`: `ready` до `events`; любой отказ `ready` → один код; потеря ядра → 0; сокет
// без chmod; старый файл сокета не снят; строка отказа без имени переменной → красный.
#[tokio::test]
async fn a_module_of_the_frame_alone_is_wired() {
    wired(async || Rig::new("wired", "hello").await, run, "/api/m/hello/a").await;
}
