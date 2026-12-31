//! Файлы данных компонентов в резервной копии.

use super::*;
use awgm_devkit::pipe_line;
use std::collections::BTreeMap;
use std::fs::File;

/// Ядро с компонентами-скриптами: на запуске (`UP`) и по SIGTERM (`TERM`) каждый пишет в `<d>/<имя>.log` свой файл
/// данных, о запуске сообщает в FIFO `<имя>.up`.
struct Mx {
    b: Bx,
    up: BTreeMap<&'static str, File>,
}

/// `names` запущены; `set` правит манифест, `more` — компоненты без годных файлов.
async fn mx(names: &[&'static str], set: impl Fn(&mut Manifest), more: Vec<Found>) -> Mx {
    let x = hx().await;
    let up = names.iter().map(|n| (*n, x.d.pipe(&format!("{n}.up")).1)).collect();
    let script = |n: &&str| {
        let at = x.d.join(n);
        let body = format!(
            "see() {{ echo \"$1 $(cat \"$AWGM_DATA_FILE\" 2>/dev/null | tr -d ' \\n')\" >> '{0}.log'; }}\ntrap 'see TERM; exit 0' TERM\nsee UP; echo up > '{0}.up'\nwhile :; do sleep 1000 & wait; done",
            at.display()
        );
        let mut i = test_module(&x.d.join("mods"), n, &body);
        set(Arc::make_mut(&mut i.manifest));
        Found::Ok(i)
    };
    let mods = names.iter().map(script).chain(more).collect();
    let m = Mx { b: bx_of(x, mods).await, up };
    for n in names {
        m.started(n).await;
    }
    m
}

impl Mx {
    /// Процесс `n` записал `UP`; возврат — его pid.
    async fn started(&self, n: &str) -> i32 {
        assert_eq!(pipe_line(self.up[n].try_clone().unwrap()).await, "up");
        self.pid(n).unwrap()
    }

    fn pid(&self, n: &str) -> Option<i32> {
        self.b.a.modules.pid(n)
    }

    fn file(&self, n: &str) -> std::path::PathBuf {
        self.b.x.d.join(format!("data/{n}.json"))
    }

    fn put(&self, n: &str, text: &str) {
        std::fs::write(self.file(n), text).unwrap();
    }

    fn log(&self, n: &str) -> Vec<String> {
        std::fs::read_to_string(self.b.x.d.join(format!("{n}.log"))).unwrap().lines().map(|l| l.trim().to_owned()).collect()
    }

    async fn fin(self) {
        self.b.a.modules.clone().shutdown().await;
    }
}

// B4, B8. Мутации: занять модуль на время чтения → новый pid; `schema` — из файла → 1, красный.
#[tokio::test]
async fn export_takes_data_of_running_modules() {
    let m = mx(&["aa", "bb"], |m| m.schema = 3, Vec::new()).await;
    let data = json!({"schema": 1, "ключ": [MARK, null]});
    m.put("aa", &data.to_string());
    let pids = (m.pid("aa"), m.pid("bb"));
    let v = m.b.archive(|_| {}).await;
    let title = &m.b.a.modules.manifest("aa").unwrap().title;
    let bare = json!({"version": crate::VERSION, "schema": 3, "title": title});
    let mut full = bare.clone();
    full["data"] = data;
    assert_eq!((&v["modules"], v.get("skipped")), (&json!({"aa": full, "bb": bare}), None));
    assert_eq!((m.pid("aa"), m.pid("bb")), pids);
    assert_eq!((m.log("aa"), m.log("bb")), (vec!["UP".to_owned()], vec!["UP".to_owned()]));
    m.fin().await;
}

// Мутации: файл не JSON — отказ всей выгрузки или часть без `data`; слова serde в причине → метка, красный;
// `firc` в копии → красный.
#[tokio::test]
async fn export_names_modules_left_out() {
    let broken = Found::Broken(Broken { name: "dd".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
    let foreign = Found::Foreign(Foreign { name: "x-ee".parse().unwrap(), version: None });
    let m = mx(&["aa", "bb", "cc", "firc"], |_| {}, vec![broken, foreign]).await;
    let bad = format!("[\"{MARK}\"]");
    for (n, text) in [("aa", &*bad), ("bb", "{\n\"a\": "), ("cc", "{}"), ("firc", "{\"owner\":\"awgm\"}")] {
        m.put(n, text);
    }
    let v = m.b.archive(|_| {}).await;
    let left = |n: &str, code: &str, why: &str| json!({"module": n, "reason": {"code": code, "message": why}});
    let want = json!([
        left("aa", "not_ready", "файл настроек не читается: строка 1, столбец 0"),
        left("bb", "not_ready", "файл настроек не читается: строка 2, столбец 5"),
        left("dd", "not_ready", "файлы компонента повреждены: x"),
        left("firc", "out_of_scope", "настройки FIRC в резервную копию пока не входят"),
        left("x-ee", "not_ready", "нужна версия компонента для контракта 1"),
    ]);
    assert_eq!(v["skipped"], want);
    assert_eq!(v["modules"].as_object().unwrap().keys().collect::<Vec<_>>(), ["cc"]);
    assert_eq!(std::fs::read_to_string(m.file("aa")).unwrap(), bad);
    m.fin().await;
}

// Q7: отказ называет компонент и размер. Мутации: без проверки файла до чтения → принят; назван не самый большой
// или никто → красный.
#[tokio::test]
async fn export_over_limit_names_the_module() {
    let m = mx(&["aa", "bb", "cc"], |_| {}, Vec::new()).await;
    let of = |mib: usize| json!({"a": "x".repeat(mib << 20)}).to_string();
    let refused = async |n: &str, bytes: usize, size: &str| {
        let (s, v) = m.b.x.call("POST", "/api/backup/export", None).await;
        let text = format!("копия больше 4 МиБ: больше всего занимают настройки компонента {n}, {size} МиБ");
        assert_eq!((s, v), (StatusCode::CONFLICT, json!({"code": "conflict", "message": text, "details": {"module": n, "bytes": bytes}})));
        assert!(!m.b.slot().0);
    };
    // Вместе — больше предела, порознь — нет.
    m.put("aa", &of(1));
    m.put("bb", &of(3));
    m.put("cc", &of(1));
    refused("bb", (3 << 20) + 8, "3,0").await;
    m.put("aa", &format!("{{}}{}", " ".repeat(5 << 20)));
    refused("aa", (5 << 20) + 2, "5,0").await;
    m.fin().await;
}
