//! `awgm-core cleanup` целиком (B26, Q4): настоящий бинарь, фейк RCI devkit, `--sys-root` и
//! `--data-dir` в каталоге теста.

mod modules;
mod traces;
mod failures;
mod firc;

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use awgm_devkit::{FakeNdms, KN1810, Reply, TmpDir, executable, exit_within, is_save, ndm_bus, port_line};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

/// Срок-предохранитель: зависание — провал, а не вечный тест.
const WAIT: Duration = Duration::from_secs(120);
const HOOK_DIRS: [&str; 5] = ["ifcreated.d", "ifdestroyed.d", "iflayerchanged.d", "ifipchanged.d", "time.d"];

/// Хук удаления, которому нечего снимать.
const NONE: &str = "exit 0";

fn write(p: PathBuf, text: &str) -> PathBuf {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
    p
}

struct Cx {
    t: TmpDir,
    f: Arc<FakeNdms>,
    bin: PathBuf,
}

impl Cx {
    async fn new(name: &str) -> Cx {
        let t = TmpDir::new(name);
        for d in ["root/sys/class/net", "root/var/run", "data"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        let f = Arc::new(FakeNdms::start(KN1810).await);
        ndm_bus(&t.join("root/var/run/ndm.event.socket"), f.clone());
        Cx { t, f, bin: env!("CARGO_BIN_EXE_awgm-core").into() }
    }

    fn mods(&self) -> PathBuf {
        self.t.join("root/opt/lib/awgm/modules")
    }

    fn has(&self, p: &str) -> bool {
        self.t.join(p).symlink_metadata().is_ok()
    }

    fn text(&self, p: &str) -> String {
        std::fs::read_to_string(self.t.join(p)).unwrap_or_default()
    }

    /// Модуль-скрипт версии `ver`: с `uninstall` — `hook`, иначе — строка в `<t>/runs`, pid в
    /// `<t>/pid`, `up` в stderr и сон. `edit` правит манифест; `$D` скрипта — каталог теста.
    fn put(&self, name: &str, ver: &str, hook: &str, edit: impl FnOnce(&mut Value)) {
        let v = self.mods().join(name).join(ver);
        let mut m = json!({
            "name": name, "version": ver, "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""},
            "bin": "run.sh", "executors": [], "requires": {"modules": [], "kmod": false},
            "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
        });
        // Прочие версии — как у бет 3–6: без номера контракта.
        if ver == awgm_proto::VERSION {
            m["contract"] = json!(awgm_proto::CONTRACT);
        }
        edit(&mut m);
        write(v.join("manifest.json"), &m.to_string());
        executable(&v.join("run.sh"), &format!(
            "#!/bin/sh\nD='{}'\nif [ \"$1\" = uninstall ]; then\n{hook}\nexit\nfi\necho {name} >> \"$D/runs\"\necho $$ > \"$D/pid\"\necho up >&2\nexec sleep 1000\n",
            self.t.display()
        ));
        symlink(ver, self.mods().join(name).join("current")).unwrap();
    }

    /// Интерфейс NDMS и файл хука NDM с меткой модуля.
    fn traces(&self, name: &str, iface: &str) -> String {
        self.f.set_iface(iface, json!({"description": format!("[awgm:{name}/s1]")}));
        let file = format!("root/opt/etc/ndm/netfilter.d/50-awgm-{name}-x.sh");
        write(self.t.join(&file), "#!/bin/sh");
        file
    }

    fn core_json(&self, v: Value) {
        write(self.t.join("data/core.json"), &v.to_string());
    }

    /// Права групп на диске.
    fn rights(&self) -> Value {
        serde_json::from_str::<Value>(&self.text("data/core.json")).unwrap()["exclusive"].clone()
    }

    /// Команды POST по порядку, батчи развёрнуты.
    fn posts(&self) -> Vec<Value> {
        let one = |v| match v {
            Value::Array(a) => a,
            v => vec![v],
        };
        self.f.posts().into_iter().flat_map(one).collect()
    }

    /// Скрипты хуков, которые мог поставить прежний запуск ядра.
    fn scripts(&self) {
        for d in HOOK_DIRS {
            write(self.t.join("root/opt/etc/ndm").join(d).join("50-awgm-core.sh"), "#!/bin/sh");
        }
    }

    fn removals(&self, iface: &str) -> usize {
        self.posts().iter().filter(|p| **p == json!({"interface": {iface: {"no": true}}})).count()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.args(args).args(["--rci", &self.f.addr().to_string(), "--data-dir"]).arg(self.t.join("data")).arg("--sys-root").arg(self.t.join("root"));
        c
    }

    /// Код выхода и журнал. Процесс ждёт отдельный поток: фейк RCI отвечает из этого.
    async fn cleanup(&self) -> (Option<i32>, String) {
        let log = self.t.join("cleanup.log");
        let child = self.command(&["cleanup"]).stderr(File::create(&log).unwrap()).spawn().unwrap();
        let code = spawn_blocking(move || exit_within(child, WAIT)).await.unwrap().code();
        (code, std::fs::read_to_string(log).unwrap())
    }

    /// Ни одного скрипта хуков ядра.
    fn no_scripts(&self) -> bool {
        !HOOK_DIRS.iter().any(|d| self.has(&format!("root/opt/etc/ndm/{d}/50-awgm-core.sh")))
    }

    /// `serve` до строки журнала с началом `line`; возврат — адрес HTTP.
    async fn serve(&self, line: &'static str) -> (Core, String) {
        let mut child = self.command(&["serve", "--listen", "127.0.0.1:0"]).stderr(Stdio::piped()).spawn().unwrap();
        let err = child.stderr.take().unwrap();
        let core = Core(child);
        let addr = spawn_blocking(move || {
            let mut lines = BufReader::new(err).lines();
            let mut addr = String::new();
            for l in &mut lines {
                let l = l.unwrap();
                if let Some(a) = l.strip_prefix("I HTTP: ") {
                    addr = a.to_owned();
                }
                if l.starts_with(line) {
                    // Труба дочитывается до конца: иначе ядро получило бы EPIPE.
                    std::thread::spawn(move || lines.for_each(drop));
                    return addr;
                }
            }
            panic!("нет строки {line:?}");
        });
        // Срок: без строки ядро живёт дальше, и чтение трубы не кончилось бы никогда.
        let addr = tokio::time::timeout(WAIT, addr).await;
        (core, addr.unwrap_or_else(|_| panic!("нет строки {line:?}")).unwrap())
    }
}

struct Core(Child);

impl Drop for Core {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
