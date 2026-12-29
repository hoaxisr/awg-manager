use super::*;
use crate::testutil::TmpDir;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

/// Настоящий процесс в своей группе (`group` = 0) или в чужой; `getpgid` отвечает про него.
struct Proc(Child);

impl Proc {
    fn new(group: i32) -> Proc {
        Proc(Command::new("sleep").arg("1000").process_group(group).spawn().unwrap())
    }

    fn pid(&self) -> i32 {
        self.0.id() as i32
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Root(TmpDir);

impl Root {
    fn new() -> Root {
        let r = Root(TmpDir::new("memory"));
        r.put("self", "Name:\tawgm-core\nState:\tR\nVmRSS:\t4000 kB\n");
        r
    }

    /// `<корень>/<pid>/status`.
    fn put(&self, pid: impl ToString, status: &str) {
        let d = self.0.join(pid.to_string());
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("status"), status).unwrap();
    }

    fn rss(&self, pid: i32, kb: u32) {
        self.put(pid, &format!("Name:\tx\nState:\tS (sleeping)\nVmRSS:\t{kb} kB\n"));
    }

    fn measure(&self, supervisor: Option<i32>, modules: &[(&str, i32)]) -> Memory {
        let modules = modules.iter().map(|&(n, p)| (n.parse::<ModuleName>().unwrap(), p)).collect();
        measure(&self.0, &Procs { supervisor, modules })
    }
}

fn rows(m: &Memory) -> Vec<(&str, Option<u32>)> {
    m.modules.iter().map(|m| (m.name.as_str(), m.rss_kb)).collect()
}

// Мутации: без родителя; чужой процесс вместо «только свой» без надзора.
#[test]
fn memory_panel_is_both_core_processes() {
    let r = Root::new();
    r.rss(77, 3000);
    assert_eq!(r.measure(Some(77), &[]).panel_kb, Some(7000));
    assert_eq!(r.measure(None, &[]).panel_kb, Some(4000));
}

// Мутации: только лидер; все процессы `/proc`; группа соседа в сумму.
#[test]
fn memory_module_is_its_whole_group() {
    let (leader, other) = (Proc::new(0), Proc::new(0));
    let child = Proc::new(leader.pid());
    let foreign = Proc::new(0);
    let r = Root::new();
    r.rss(leader.pid(), 100);
    r.rss(child.pid(), 20);
    r.rss(other.pid(), 7);
    r.rss(foreign.pid(), 9999);
    let m = r.measure(None, &[("firc", leader.pid()), ("shoes", other.pid())]);
    assert_eq!(rows(&m), [("firc", Some(120)), ("shoes", Some(7))]);
    assert_eq!(m.total_kb(), Some(4127));
    // Модуль снят — строки нет.
    assert_eq!(rows(&r.measure(None, &[("shoes", other.pid())])), [("shoes", Some(7))]);
}

// Мутации: исчезнувший — отказ; зомби — отказ; модуль без процессов — нулевая строка.
#[test]
fn memory_vanished_processes_are_skipped() {
    let (leader, zombie, gone) = (Proc::new(0), Proc::new(0), Proc::new(0));
    let (nodir, dead) = (Proc::new(leader.pid()), Proc::new(leader.pid()));
    let r = Root::new();
    r.rss(leader.pid(), 100);
    // Каталог без `status`: процесс кончился между `getpgid` и чтением.
    std::fs::create_dir_all(r.0.join(nodir.pid().to_string())).unwrap();
    r.put(dead.pid(), "Name:\tx\nState:\tZ (zombie)\n");
    r.put(zombie.pid(), "Name:\tx\nState:\tZ (zombie)\n");
    // Нет такого процесса — `getpgid` отвечает ESRCH.
    r.rss(i32::MAX, 5);
    let gone_pid = gone.pid();
    drop(gone);
    r.rss(gone_pid, 5);
    let m = r.measure(Some(gone_pid + 1_000_000), &[("firc", leader.pid()), ("shoes", zombie.pid()), ("terminal", gone_pid)]);
    assert_eq!(rows(&m), [("firc", Some(100))]);
    assert_eq!((m.panel_kb, m.total_kb()), (Some(4000), Some(4100)));
}

// Мутации: непрочитанное — ноль; сумма без него.
#[test]
fn memory_unreadable_is_not_zero() {
    let (leader, ok) = (Proc::new(0), Proc::new(0));
    let child = Proc::new(leader.pid());
    let r = Root::new();
    r.rss(leader.pid(), 100);
    r.rss(ok.pid(), 5);
    // Не `NotFound`: на месте файла каталог.
    std::fs::create_dir_all(r.0.join(child.pid().to_string()).join("status")).unwrap();
    let modules = [("firc", leader.pid()), ("shoes", ok.pid())];
    let m = r.measure(None, &modules);
    assert_eq!(rows(&m), [("firc", None), ("shoes", Some(5))]);
    assert_eq!((m.panel_kb, m.total_kb()), (Some(4000), None));
    let body = serde_json::to_value(&m.modules).unwrap();
    assert_eq!(body, serde_json::json!([{"name": "firc"}, {"name": "shoes", "rssKb": 5}]));

    r.put(77, "мусор");
    assert_eq!(r.measure(Some(77), &[]).panel_kb, None);
    r.put("self", "мусор");
    assert_eq!(r.measure(None, &[]).panel_kb, None);
}
