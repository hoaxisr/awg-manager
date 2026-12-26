//! Каркас целиком: наименьший модуль из `awgm_proto` проходит проверки, которыми подключение каркаса
//! сверяют все модули (`awgm_devkit::wired`).

use std::convert::Infallible;

use awgm_devkit::rig::{Rig, Stop, Vars};
use awgm_devkit::wired::{foreign_core, wired};
use awgm_proto::env::Env;
use awgm_proto::module;
use awgm_proto::routes::{refusals, same_version};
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

// Мутация: `same_version` — `route_layer` вместо `layer` → красный.
#[tokio::test]
async fn a_catalogue_module_of_the_frame_refuses_a_foreign_core() {
    let h = Rig::new("foreign", "hello").await;
    let m = h.started(|get, stop| run(same_version(app()), get, stop)).await;
    foreign_core(&h, m, PATH, &[("PUT", PATH, "")]).await;
}
