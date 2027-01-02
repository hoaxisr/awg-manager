//! Каркас целиком: наименьший модуль из `awgm_proto` проходит проверки, которыми подключение каркаса
//! сверяют все модули (`awgm_devkit::wired`).

use std::convert::Infallible;

use awgm_devkit::rig::{Rig, Stop, Vars};
use awgm_devkit::wired::wired;
use awgm_proto::env::Env;
use awgm_proto::module;
use awgm_proto::routes::refusals;
use awgm_proto::start::hold;
use axum::{Router, routing};

const PATH: &str = "/api/m/hello/a";

fn app() -> Router {
    refusals(Router::new().route(PATH, routing::get(|| async {}).put(|| async {})))
}

async fn run(app: Router, get: Vars, stop: Stop) -> u8 {
    let no_data = |_: &Env| Ok::<_, Infallible>(());
    module::run("hello", get, stop, no_data, |core, ()| (app, hold(core))).await
}

// Мутации — в `awgm_proto`: `ready` до `events`; любой отказ `ready` → один код; потеря ядра → 0; сокет
// без chmod; старый файл сокета не снят; строка отказа без имени переменной → красный.
#[tokio::test]
async fn a_module_of_the_frame_alone_is_wired() {
    wired(async || Rig::new("wired", "hello").await, |get, stop| run(app(), get, stop), PATH).await;
}
