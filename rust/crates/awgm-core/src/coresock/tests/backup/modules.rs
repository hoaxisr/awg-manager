//! Файлы данных компонентов в резервной копии.

use super::*;
use crate::module::{Broken, test_module};
use awgm_devkit::pipe_line;
use awgm_proto::backup::ARCHIVE_MAX;
use awgm_proto::manifest::{Exclusive as Group, Foreign};
use std::collections::BTreeMap;
use std::fs::File;

/// Ядро с компонентами-скриптами: на запуске (`UP`) и по SIGTERM (`TERM`) каждый пишет в `<d>/<имя>.log` свой файл
/// данных и внешний файл `a`, о запуске сообщает в FIFO `<имя>.up`. На `backup-scope` — строка `SCOPE <версия>` и
/// то, что велит `<имя>.scope`.
pub(super) struct Mx {
    pub(super) b: Bx,
    up: BTreeMap<&'static str, File>,
}

/// `names` запущены; `set` правит манифест, `more` — компоненты без годных файлов.
pub(super) async fn mx(names: &[&'static str], set: impl Fn(&mut Manifest), more: Vec<Found>) -> Mx {
    let mut up = BTreeMap::new();
    let script = |d: &TmpDir, n: &&str| {
        let at = d.join(n);
        let body = format!(
            "if [ \"$1\" = backup-scope ]; then echo \"SCOPE $AWGM_BACKUP_VERSION\" >> '{0}.log'; [ ! -f '{0}.scope' ] || . '{0}.scope'; exit 0; fi
see() {{ echo \"$1 $(cat \"$AWGM_DATA_FILE\" 2>/dev/null | tr -d ' \\n') $(cat '{1}/a' 2>/dev/null)\" >> '{0}.log'; }}\ntrap 'see TERM; exit 0' TERM\nsee UP; echo up > '{0}.up'\nwhile :; do sleep 1000 & wait; done",
            at.display(),
            outer(d, n).display(),
        );
        let mut i = test_module(&d.join("mods"), n, &body);
        set(Arc::make_mut(&mut i.manifest));
        Found::Ok(i)
    };
    let b = bx(None, |d| {
        up.extend(names.iter().map(|n| (*n, d.pipe(&format!("{n}.up")).1)));
        names.iter().map(|n| script(d, n)).chain(more).collect()
    })
    .await;
    let m = Mx { b, up };
    for n in names {
        m.started(n).await;
    }
    m
}

/// Каталог внешних файлов `n`.
pub(super) fn outer(d: &std::path::Path, n: &str) -> std::path::PathBuf {
    d.join("root/opt/etc").join(n)
}

fn told(e: &Event) -> Option<(String, String)> {
    match e {
        Event::Invalidated { resource, reason } => Some((resource.as_str().to_owned(), reason.clone())),
        Event::Core(CoreEvent::ModuleChanged { name, state }) => Some((name.to_string(), format!("{state:?}"))),
        _ => None,
    }
}

impl Mx {
    /// Процесс `n` записал `UP`; возврат — его pid.
    pub(super) async fn started(&self, n: &str) -> i32 {
        assert_eq!(pipe_line(self.up[n].try_clone().unwrap()).await, "up");
        self.pid(n).unwrap()
    }

    pub(super) fn pid(&self, n: &str) -> Option<i32> {
        self.b.a.modules.pid(n)
    }

    pub(super) fn file(&self, n: &str) -> std::path::PathBuf {
        self.b.d.join(format!("data/{n}.json"))
    }

    pub(super) fn put(&self, n: &str, text: &str) {
        std::fs::write(self.file(n), text).unwrap();
    }

    pub(super) fn log(&self, n: &str) -> Vec<String> {
        std::fs::read_to_string(self.b.d.join(format!("{n}.log"))).unwrap().lines().map(|l| l.trim().to_owned()).collect()
    }

    async fn ready(&self, n: &str) {
        self.b.a.modules.ready(&n.parse().unwrap(), awgm_proto::CONTRACT).await.unwrap();
        assert_eq!(self.b.a.modules.state(n), Some(ModuleState::Running));
    }

    /// Копия нынешнего, как её соберёт компонент, с правкой.
    pub(super) async fn archive(&self, f: impl FnOnce(&mut Value)) -> Value {
        let names = self.b.hold(BackupKind::Backup);
        let core = self.b.ask("GET", "/backup/core", &Value::Null).await.1;
        let (mut parts, mut skipped) = (serde_json::Map::new(), Vec::new());
        for n in names {
            let (s, mut v) = self.b.ask("GET", &format!("/backup/modules/{n}"), &Value::Null).await;
            assert_eq!(s, 200, "{v}");
            match v.get("skipped") {
                Some(why) => skipped.push(json!({"module": n, "reason": why})),
                None => _ = parts.insert(n.to_string(), v["part"].take()),
            }
        }
        self.b.free();
        let mut v = json!({"core": core, "modules": parts, "skipped": skipped});
        f(&mut v);
        v
    }

    /// Восстановить `v` частями, как это сделает компонент; возврат — итоги компонентов и события.
    pub(super) async fn restored(&mut self, v: &Value) -> (Vec<Value>, Vec<(String, String)>) {
        self.b.drain();
        self.b.hold(BackupKind::Restore);
        assert_eq!(self.b.ask("PUT", "/backup/core", &v["core"]).await, (204, Value::Null));
        let mut parts = Vec::new();
        for (n, part) in v["modules"].as_object().unwrap() {
            let (s, mut r) = self.b.ask("PUT", &format!("/backup/modules/{n}"), part).await;
            assert_eq!(s, 200, "{r}");
            r["id"] = json!(n);
            parts.push(r);
        }
        self.b.free();
        (parts, std::iter::from_fn(|| self.b.tap.try_recv().ok()).filter_map(|e| told(&e)).collect())
    }

    pub(super) fn data(&self, n: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.file(n)).unwrap()).unwrap()
    }

    pub(super) async fn fin(self) {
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
    let v = m.archive(|_| {}).await;
    let title = &m.b.a.modules.manifest("aa").unwrap().title;
    let bare = json!({"version": crate::VERSION, "schema": 3, "title": title});
    let mut full = bare.clone();
    full["data"] = data;
    assert_eq!((&v["modules"], &v["skipped"]), (&json!({"aa": full, "bb": bare}), &json!([])));
    assert_eq!((m.pid("aa"), m.pid("bb")), pids);
    assert_eq!((m.log("aa"), m.log("bb")), (vec!["UP".to_owned()], vec!["UP".to_owned()]));
    m.fin().await;
}

// Мутации: файл не JSON — отказ всей выгрузки или часть без `data`; слова serde в причине → метка, красный.
#[tokio::test]
async fn export_names_modules_left_out() {
    let broken = Found::Broken(Broken { name: "dd".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
    let foreign = Found::Foreign(Foreign { name: "x-ee".parse().unwrap(), version: None, why: awgm_proto::manifest::Misfit::Contract });
    let m = mx(&["aa", "bb", "cc"], |_| {}, vec![broken, foreign]).await;
    let bad = format!("[\"{MARK}\"]");
    for (n, text) in [("aa", &*bad), ("bb", "{\n\"a\": "), ("cc", "{}")] {
        m.put(n, text);
    }
    let v = m.archive(|_| {}).await;
    let left = |n: &str, code: &str, why: &str| json!({"module": n, "reason": {"code": code, "message": why}});
    let want = json!([
        left("aa", "not_ready", "файл настроек не читается: строка 1, столбец 1"),
        left("bb", "not_ready", "файл настроек не читается: строка 2, столбец 5"),
        left("dd", "not_ready", "файлы компонента повреждены: x"),
        left("x-ee", "not_ready", "нужна версия компонента для контракта 1"),
    ]);
    assert_eq!(v["skipped"], want);
    assert_eq!(v["modules"].as_object().unwrap().keys().collect::<Vec<_>>(), ["cc"]);
    assert_eq!(std::fs::read_to_string(m.file("aa")).unwrap(), bad);
    m.fin().await;
}

// Q7. Предел — у части, как её примет `PUT`; отступов файла в ней нет. Мутации: мерить файл → отступы дают отказ;
// предел без имён и скобок; `bytes` — не размер части; большой файл разбирать до конца → красный.
#[tokio::test]
async fn part_alone_over_limit_is_409() {
    let m = mx(&["aa"], |_| {}, Vec::new()).await;
    m.b.hold(BackupKind::Backup);
    let sized = async |n: usize| {
        m.put("aa", &format!("{{{}\"a\": \"{}\"}}", "\n ".repeat(3 << 20), "x".repeat(n)));
        m.b.ask("GET", "/backup/modules/aa", &Value::Null).await
    };
    let fits = async |n: usize, want: usize| {
        let (s, v) = sized(n).await;
        assert_eq!((s, &v["bytes"], v["part"].to_string().len()), (200, &json!(want), want));
        v["part"].clone()
    };
    let bare = sized(0).await.1["bytes"].as_u64().unwrap() as usize;
    fits(0, bare).await;
    let part = fits(ARCHIVE_MAX - bare, ARCHIVE_MAX).await;
    assert_eq!(m.b.ask("POST", "/backup/modules/aa/check", &part).await, (200, json!({"state": "restored"})));
    let over = |bytes: usize| {
        let text = "копия больше 4 МиБ: больше всего занимают настройки компонента aa, 4,0 МиБ";
        (409, json!({"code": "conflict", "message": text, "details": {"module": "aa", "bytes": bytes}}))
    };
    assert_eq!(sized(ARCHIVE_MAX - bare + 1).await, over(ARCHIVE_MAX + 1));
    // Негодный, но до разбора конца не доходит: в память больше предела не идёт.
    m.put("aa", &format!("{{\"a\": \"{} \" {}", "x".repeat(ARCHIVE_MAX), "y".repeat(9)));
    assert_eq!(m.b.ask("GET", "/backup/modules/aa", &Value::Null).await, over(ARCHIVE_MAX + 17));
    m.fin().await;
}

// Мутация: имя вызвавшего не сверяется → он остановил бы сам себя, красный.
#[tokio::test]
async fn part_of_caller_is_404() {
    let m = mx(&["aa"], |_| {}, Vec::new()).await;
    m.b.hold(BackupKind::Restore);
    let p = part(1, json!({}));
    for (method, path) in [("GET", "backup"), ("PUT", "backup"), ("POST", "backup/check"), ("GET", "ff"), ("PUT", "A"), ("POST", "A/check")] {
        let (s, v) = m.b.ask(method, &format!("/backup/modules/{path}"), &p).await;
        assert_eq!((s, err(&v)), (404, "not_found"), "{method} {path}");
    }
    assert_eq!(m.b.a.modules.pid("backup"), Some(m.b.who.pid));
    m.fin().await;
}

pub(super) fn part(schema: u32, data: Value) -> Value {
    json!({"version": "9", "schema": schema, "title": {"ru": "М", "en": "М"}, "data": data})
}

pub(super) fn done(id: &str, state: &str) -> Value {
    json!({"id": id, "state": state})
}

pub(super) fn why(id: &str, state: &str, code: &str, message: &str) -> Value {
    let mut v = done(id, state);
    v["reason"] = json!({"code": code, "message": message});
    v
}

// B16: файл меняется, пока процесса нет. Мутации: писать без `claim` или до него → `TERM` с новым файлом или без него;
// не запускать обратно → `started` ждёт; запускать остановленный → лишний `UP`; без `create_data_dir` → `failed`, красный.
#[tokio::test]
async fn restore_replaces_data_of_a_stopped_module() {
    let mut m = mx(&["aa", "bb", "cc", "dd"], |_| {}, Vec::new()).await;
    m.ready("aa").await;
    m.b.a.modules.stop("bb").await.unwrap();
    for n in ["aa", "bb", "cc", "dd"] {
        m.put(n, "{\"v\":1}");
    }
    let (old, left) = (m.pid("aa").unwrap(), m.pid("dd"));
    // `cc` — в копии без файла, `dd` в копии нет.
    let v = m.archive(|v| {
        let mut bare = part(1, Value::Null);
        bare.as_object_mut().unwrap().remove("data");
        v["modules"] = json!({"aa": part(1, json!({"v": 2})), "bb": part(1, json!({"v": 2})), "cc": bare});
    })
    .await;
    let (parts, _) = m.restored(&v).await;
    assert_eq!(parts, [done("aa", "restored"), done("bb", "restored"), done("cc", "restored")]);
    let new = m.started("aa").await;
    m.started("cc").await;
    m.ready("aa").await;
    assert!(new != old && !crate::module::alive(old));
    assert_eq!(m.log("aa"), ["UP", "TERM {\"v\":1}", "UP {\"v\":2}"]);
    assert_eq!((m.log("bb").len(), m.b.a.modules.state("bb")), (2, Some(ModuleState::Stopped)));
    assert_eq!((m.log("cc")[2].as_str(), m.log("dd").len(), m.pid("dd")), ("UP {\"v\":1}", 1, left));
    assert_eq!((m.data("aa"), m.data("bb"), m.data("cc"), mode(&m.file("aa"))), (json!({"v": 2}), json!({"v": 2}), json!({"v": 1}), 0o600));

    // Каталога данных ещё нет.
    let dir = m.b.d.join("data");
    std::fs::remove_dir_all(&dir).unwrap();
    let v = m.archive(|v| v["modules"] = json!({"bb": part(1, json!({"v": 3}))})).await;
    assert_eq!(m.restored(&v).await.0, [done("bb", "restored")]);
    assert_eq!((m.data("bb"), mode(&dir)), (json!({"v": 3}), 0o700));
    m.fin().await;
}

// Q2, B12, B18. `check` и работа отвечают одно. Мутации: писать файл неустановленного; `>=` вместо `>` в схемах;
// не смотреть `data.schema` или `schema` части; без `fits`; `check` восстанавливает → красный.
#[tokio::test]
async fn restore_skips_what_does_not_fit() {
    let old = |d: &std::path::Path| {
        let mut i = test_module(&d.join("stale"), "oo", "exit 0");
        Arc::make_mut(&mut i.manifest).contract = None;
        Found::Ok(i)
    };
    let tmp = TmpDir::new("stale");
    let broken = Found::Broken(Broken { name: "dd".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
    let mut m = mx(&["aa", "bb", "cc"], |m| m.schema = 3, vec![broken, old(&tmp)]).await;
    let v = m.archive(|v| {
        let ok = part(3, json!({"schema": 3}));
        v["modules"] = json!({
            "aa": part(4, json!({})), "bb": part(3, json!({"schema": 4})), "cc": ok, "dd": ok,
            "ff": ok, "oo": ok,
        });
    })
    .await;
    let newer = |id| {
        let mut v = why(id, "skipped", "newer_schema", "настройки в копии — от более новой версии компонента");
        v["reason"]["details"] = json!({"have": 3, "need": 4});
        v
    };
    let want = [
        newer("aa"),
        newer("bb"),
        done("cc", "restored"),
        why("dd", "skipped", "not_ready", "файлы компонента повреждены: x"),
        why("ff", "skipped", "not_installed", "компонент не установлен"),
        why("oo", "skipped", "not_ready", "эта версия компонента не для этого ядра"),
    ];
    let pid = m.pid("cc");
    for p in &want {
        let n = p["id"].as_str().unwrap();
        let (s, mut r) = m.b.ask("POST", &format!("/backup/modules/{n}/check"), &v["modules"][n]).await;
        r["id"] = json!(n);
        assert_eq!((s, &r), (200, p));
        assert_eq!((m.file("cc").exists(), m.pid("cc"), m.log("cc").len()), (false, pid, 1));
    }
    assert_eq!(m.restored(&v).await.0, want);
    m.started("cc").await;
    let files: Vec<_> = std::fs::read_dir(m.b.d.join("data")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(files, ["cc.json"]);
    assert_eq!(m.log("aa").len(), 1);
    m.fin().await;
}

// B18: отказ одного остальных не держит; прежний файл цел, работавший снова работает. Мутации: выход на первом отказе;
// отказ записи — без запуска; `data` в тексте отказа → красный.
#[tokio::test]
async fn restore_failure_leaves_the_module_as_it_was() {
    let mut m = mx(&["aa", "bb", "cc"], |_| {}, Vec::new()).await;
    for n in ["aa", "bb", "cc"] {
        m.put(n, "{\"v\":1}");
    }
    let v = m.archive(|v| {
        let p = part(1, json!({"v": MARK}));
        v["modules"] = json!({"aa": p, "bb": p, "cc": p});
    })
    .await;
    // `aa` занят — не остановить; временный файл `bb` не создать.
    let held = m.b.a.modules.claim("aa").await.unwrap();
    let part = m.b.d.join("data/bb.json.part");
    std::fs::create_dir(&part).unwrap();
    crate::log::take_lines();
    let (parts, seen) = m.restored(&v).await;
    let text = parts[1]["reason"]["message"].as_str().unwrap().to_owned();
    assert!(text.starts_with(part.to_str().unwrap()), "{text}");
    let want = [why("aa", "failed", "stop_failed", "компонент aa: действие не применимо в этом состоянии"), why("bb", "failed", "write_failed", &text), done("cc", "restored")];
    assert_eq!(parts, want);
    for n in ["bb", "cc"] {
        m.started(n).await;
    }
    assert_eq!((m.data("aa"), m.data("bb"), m.data("cc")), (json!({"v": 1}), json!({"v": 1}), json!({"v": MARK})));
    let log = crate::log::take_lines();
    assert_eq!(log.iter().filter(|l| l.starts_with("E ")).count(), 2, "{log:?}");
    assert!(!format!("{log:?}{parts:?}{seen:?}").contains(MARK));
    drop(held);
    m.fin().await;
}

// Q4. Мутации: брать после запуска; не сверять держателя из слота; слот его не запоминает; отбирать право у другого (`forget`); брать право
// неустановленному → красный.
#[tokio::test]
async fn part_put_takes_group_right_from_slot() {
    let routing = |m: &mut Manifest| m.exclusive = Some(Group { group: "routing".into(), locks: Vec::new() });
    let mut m = mx(&["aa", "bb"], routing, Vec::new()).await;
    let right = |m: &Mx| m.b.w.store.get().exclusive.get("routing").map(ToString::to_string);
    let of = |v: &Value, holder: &str| {
        let mut v = v.clone();
        v["core"]["exclusive"] = json!({"routing": holder});
        v
    };
    let v = m.archive(|v| {
        let p = part(1, json!({}));
        v["modules"] = json!({"aa": p, "bb": p, "ff": p});
    })
    .await;
    let gone = || why("ff", "skipped", "not_installed", "компонент не установлен");
    let both = async |m: &Mx| {
        for n in ["aa", "bb"] {
            m.started(n).await;
        }
    };
    // Держатель из копии не установлен или в копии его нет.
    for v in [of(&v, "ff"), v.clone()] {
        assert_eq!(m.restored(&v).await.0, [done("aa", "restored"), done("bb", "restored"), gone()]);
        both(&m).await;
        assert_eq!(right(&m), None);
    }

    let (parts, seen) = m.restored(&of(&v, "bb")).await;
    both(&m).await;
    assert_eq!((parts, right(&m).as_deref()), (vec![done("aa", "restored"), done("bb", "restored"), gone()], Some("bb")));
    let at = |k: &str, why: &str| seen.iter().position(|e| (&*e.0, &*e.1) == (k, why)).unwrap_or_else(|| panic!("{k} {why}: {seen:?}"));
    assert!(at("bb", "Stopped") < at("modules", "exclusive") && at("modules", "exclusive") < at("bb", "Starting"), "{seen:?}");

    // Право у другого: остаётся у него, файл восстановлен.
    let held = why("aa", "restored", "engine_not_enabled", "включён модуль bb");
    assert_eq!(m.restored(&of(&v, "aa")).await.0, [held, done("bb", "restored"), gone()]);
    both(&m).await;
    assert_eq!(right(&m).as_deref(), Some("bb"));
    m.fin().await;
}
