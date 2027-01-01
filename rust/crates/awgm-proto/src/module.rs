//! Модуль от окружения до кода выхода (MODULES.md §4): открыть, отдавать запросы, жить, остановиться.
//! Шаги самой жизни — в `start`.

use std::convert::Infallible;
use std::fmt::Display;
use std::future::Future;

use tokio::net::UnixListener;

use crate::core::Core;
use crate::env::Env;
use crate::exit;
use crate::start::{self, Server, fail};

/// Открытый модуль: окружение прочитано, сокет слушается, ядро ещё не спрошено.
pub struct Module {
    pub env: Env,
    pub core: Core,
    listener: UnixListener,
}

impl Module {
    /// Окружение → `data` → сокет: ядро ждёт сокет и увидит его, только когда данные годны. Отказ
    /// любого шага — строка `E` и код 78. Без файла данных `data` — `|_| Ok::<_, Infallible>(())` или [`run_bare`].
    pub fn open<D, E: Display>(
        name: &str,
        get: impl Fn(&str) -> Option<String>,
        data: impl FnOnce(&Env) -> Result<D, E>,
    ) -> Result<(Module, D), u8> {
        let env = Env::read(get).map_err(|e| fail(exit::CONFIG, e))?;
        let data = data(&env).map_err(|e| fail(exit::CONFIG, e))?;
        let listener = start::bind(&env.module_sock).map_err(|e| fail(exit::CONFIG, e))?;
        let core = Core::from_env(&env, name.parse().expect("имя модуля годно"));
        Ok((Module { env, core, listener }, data))
    }

    /// Запросы принимаются сразу: до `ready` ядро к модулю их не проксирует.
    pub fn serve(self, app: axum::Router) -> Server {
        start::serve(self.listener, app)
    }
}

/// Модуль целиком: открыть, отдавать запросы и жить до `stop` или отказа жизни. `parts` из ядра и
/// прочитанных данных делает роутер и жизнь: приведение системы, `ready`, события ([`start::hold`] — если
/// приводить нечего). Запросы в полёте дорабатывают, новых соединений нет. Модуль, которому при остановке
/// есть что закончить, зовёт [`Module::open`], [`Module::serve`] и [`until`] сам.
pub async fn run<D, E: Display, L: Future<Output = Result<Infallible, u8>>>(
    name: &str,
    get: impl Fn(&str) -> Option<String>,
    stop: impl Future<Output = ()>,
    data: impl FnOnce(&Env) -> Result<D, E>,
    parts: impl FnOnce(Core, D) -> (axum::Router, L),
) -> u8 {
    let (module, data) = match Module::open(name, get, data) {
        Ok(opened) => opened,
        Err(code) => return code,
    };
    let (app, life) = parts(module.core.clone(), data);
    let server = module.serve(app);
    let code = until(stop, life).await;
    server.close().await;
    code
}

/// [`run`] модулю без файла данных.
pub async fn run_bare<L: Future<Output = Result<Infallible, u8>>>(
    name: &str,
    get: impl Fn(&str) -> Option<String>,
    stop: impl Future<Output = ()>,
    parts: impl FnOnce(Core) -> (axum::Router, L),
) -> u8 {
    run(name, get, stop, |_| Ok::<_, Infallible>(()), |core, ()| parts(core)).await
}

/// Код выхода: 0 по `stop`, иначе — отказ `life`; сама она иначе не кончается.
pub async fn until(stop: impl Future<Output = ()>, life: impl Future<Output = Result<Infallible, u8>>) -> u8 {
    tokio::select! {
        () = stop => exit::OK,
        Err(code) = life => code,
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::log;
    use crate::testkit::FakeCore;
    use awgm_devkit::{TmpDir, by_itself};
    use std::cell::Cell;
    use std::future::pending;
    use std::path::Path;

    use crate::env as ev;

    fn vars(d: &TmpDir) -> impl Fn(&str) -> Option<String> {
        let d = d.to_path_buf();
        move |k| {
            let name = match k {
                ev::CORE_SOCK => "c.sock",
                ev::MODULE_SOCK => "m.sock",
                ev::FETCH => return None,
                other => other,
            };
            Some(d.join(name).to_string_lossy().into_owned())
        }
    }

    fn refused(opened: Result<(Module, ()), u8>, part: &str) {
        assert_eq!(opened.err(), Some(exit::CONFIG));
        let lines = log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("E ") && lines[0].contains(part), "{lines:?}");
    }

    // Мутации: сокет до данных → файл сокета есть при негодных данных; `data` до окружения → зовётся
    // без переменной; код не 78 или без строки `E` → красный.
    #[tokio::test]
    async fn open_refuses_with_78_and_no_socket_behind() {
        let d = TmpDir::new("open");
        let all = vars(&d);
        let sock = d.join("m.sock");
        let called = Cell::new(0);
        log::take_lines();
        let data = |_: &Env| {
            called.set(called.get() + 1);
            Err::<(), _>("данные негодны")
        };
        refused(Module::open("hello", |k| all(k).filter(|_| k != ev::RUN_DIR), data), ev::RUN_DIR);
        assert_eq!(called.get(), 0);
        refused(Module::open("hello", &all, data), "данные негодны");
        assert!(called.get() == 1 && !sock.exists());

        let nowhere = d.join("нет/m.sock").to_string_lossy().into_owned();
        let moved = |k: &str| if k == ev::MODULE_SOCK { Some(nowhere.clone()) } else { all(k) };
        refused(Module::open("hello", moved, |_| Ok::<_, Infallible>(())), &nowhere);
    }

    fn open(d: &TmpDir) -> Module {
        Module::open("hello", vars(d), |_| Ok::<_, Infallible>(())).ok().unwrap().0
    }

    fn accepts(sock: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(sock).is_ok()
    }

    /// Сокет закрыт, а файл его остался.
    fn closed(sock: &Path) {
        assert!(sock.exists());
        by_itself(|| !accepts(sock));
    }

    // Мутации: по `stop` не 0; код `life` потерян; не закрыть сокет; снять файл сокета → красный.
    #[tokio::test]
    async fn run_ends_by_stop_with_0_and_by_life_with_its_code() {
        let d = TmpDir::new("run");
        let sock = d.join("m.sock");
        let stop = async { assert!(accepts(&sock)) };
        let no_data = |_: &Env| Ok::<_, Infallible>(());
        assert_eq!(run("hello", vars(&d), stop, no_data, |_, ()| (axum::Router::new(), pending())).await, exit::OK);
        closed(&sock);
        let life = async { Err(75) };
        assert_eq!(run("hello", vars(&d), pending(), no_data, |_, ()| (axum::Router::new(), life)).await, 75);
        closed(&sock);
    }

    // Имя модуля доходит до ядра. Мутация: другое имя → красный.
    #[tokio::test]
    async fn open_core_speaks_for_the_module() {
        let d = TmpDir::new("who");
        let fake = FakeCore::start(&d.join("c.sock")).await;
        open(&d).core.ready().await.unwrap();
        assert_eq!(fake.requests()[0].module.as_deref(), Some("hello"));
    }
}
