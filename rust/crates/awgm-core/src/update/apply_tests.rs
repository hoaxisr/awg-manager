use awgm_devkit::soon;

use super::outcome::tests::NO_DEP;
use super::*;
use crate::sys::syslog::tests::{got, sink};
use crate::testutil::TmpDir;

const OLD: &str = "3.0.0";
const NEW: &str = "3.0.1~beta2";
/// Программа на диске стала новой.
const SWAP: &str = "echo '3.0.1~beta2' > \"$D/version\"";
const SOON: Limits = Limits { bound: Duration::from_secs(2), grace: Duration::from_secs(1), kill: KILL_BOUND };

struct Ran {
    d: TmpDir,
    outcome: Outcome,
    /// Что запускалось, по порядку; `S99awgm` — вместе с итогом, который он застал.
    calls: Vec<String>,
    syslog: Vec<String>,
}

/// Роутер с подставными программами: `update` и `install` — чем занята команда `opkg`.
async fn ran(update: &str, install: &str) -> Ran {
    let d = TmpDir::new("self-update");
    let run = under(&d, RUN_DIR);
    std::fs::create_dir_all(&run).unwrap();
    let head = format!("D='{}'\nR='{}'", d.display(), run.display());
    d.file("version", OLD);
    d.script("opt/bin/awgm-core", &format!("{head}\n[ \"$*\" = --version ] && cat \"$D/version\""));
    d.script("opt/bin/opkg", &format!("{head}\necho \"opkg $*\" >> \"$D/calls\"\nif [ \"$1\" = update ]; then\n{update}\nelse\n{install}\nfi"));
    d.script("opt/etc/init.d/S99awgm", &format!("{head}\necho \"S99awgm $* $(cat \"$R/update.json\")\" >> \"$D/calls\""));
    let ipk = d.file("opt/tmp/awgm_x.ipk", "пакет");
    d.file("dev/x", "");
    let log = sink(&d.join("dev/log"));
    soon(apply(&d, NEW, &ipk, &SOON)).await;
    assert!(!ipk.exists() && !run.join(OUTPUT_FILE).exists(), "скачанное и вывод остались");
    let calls = std::fs::read_to_string(d.join("calls")).unwrap_or_default().replace(d.to_str().unwrap(), "");
    let syslog = got(&log).into_iter().map(|b| String::from_utf8(b).unwrap()).collect();
    Ran { outcome: outcome::read(&run).unwrap(), calls: calls.lines().map(str::to_owned).collect(), syslog, d }
}

impl Ran {
    /// Команды `opkg` были обе и в этом порядке; возврат — был ли после них `S99awgm start`, заставший итог.
    fn started(&self) -> bool {
        assert_eq!(self.calls[..2], ["opkg update", "opkg install /opt/tmp/awgm_x.ipk"]);
        match &self.calls[2..] {
            [] => false,
            [start] => {
                let seen = start.strip_prefix("S99awgm start ").unwrap();
                assert_eq!(serde_json::from_str::<Outcome>(seen).unwrap(), self.outcome, "итог — раньше запуска");
                true
            }
            more => panic!("{more:?}"),
        }
    }
}

// B32: код `opkg` об успехе не говорит ничего, версия на диске — всё. Мутации: `ok` по коду; `start` и при успехе;
// `opkg update` с отказом прерывает; IPK остаётся → красный.
#[tokio::test]
async fn b32_success_is_the_version_on_disk() {
    let r = ran("echo ' * Failed to download x'; exit 7", SWAP).await;
    assert_eq!(r.outcome, Outcome { opkg_code: Some(0), ..Outcome::done(NEW, r.outcome.at) });
    assert!(!r.started(), "служба уже запущена postinst");
    assert!(r.outcome.at > 0);
    assert_eq!(r.syslog.len(), 1);
    assert!(r.syslog[0].starts_with("<30>awgm-core[") && r.syslog[0].ends_with(&format!("обновлён до {NEW}")), "{:?}", r.syslog);
}

// Мутации: `ok` по коду; `start` не зовётся; итог после `start`; причин нет → красный.
#[tokio::test]
async fn b32_zero_code_without_install_is_failure() {
    let r = ran("exit 0", &format!("cat <<'E'\n{NO_DEP}E")).await;
    let o = &r.outcome;
    assert!(!o.ok && o.stage == Stage::Install && o.opkg_code == Some(0) && o.hint.is_none(), "{o:?}");
    assert_eq!(o.code, Some(Code::Internal));
    assert_eq!(o.errors, outcome::collected(NO_DEP));
    assert!(o.message.as_ref().unwrap().contains(OLD), "{o:?}");
    assert!(r.started());
    assert!(r.syslog[0].starts_with("<27>") && r.syslog[0].contains("Cannot install package awgm"), "{:?}", r.syslog);
}

// Совет: прежде всего — по выводу установки; `opkg update` виноват, только если искали зависимость. Мутации: вывод
// `update` в расчёт не берётся; берётся всегда; код отказа всегда `internal` → красный.
#[tokio::test]
async fn b32_hint_and_code() {
    const DEAD: &str = "echo 'wget: bad address h'; exit 1";
    let dep = format!("cat <<'E'\n{NO_DEP}E");
    let lock = "printf 'Collected errors:\\n * opkg_conf_load: Could not lock /opt/tmp/opkg.lock: x.\\n'; exit 255";
    for (update, install, hint, code, exit) in [
        (DEAD, lock, Some(Hint::Lock), Code::Internal, 255),
        (DEAD, dep.as_str(), Some(Hint::Dns), Code::DownloadFailed, 0),
        (DEAD, "exit 1", None, Code::Internal, 1),
        ("exit 0", "echo 'awgm: мало места'; exit 1", Some(Hint::Space), Code::NoSpace, 1),
    ] {
        let r = ran(update, install).await;
        assert_eq!((r.outcome.hint, r.outcome.code, r.outcome.opkg_code), (hint, Some(code), Some(exit)), "{install}");
        assert!(r.started());
    }
}

// Повисший `opkg`: SIGINT, на который он может закончить запись базы, и лишь потом SIGKILL — ему и потомкам.
// Мутации: сразу SIGKILL; без SIGKILL; сигнал не группе; без срока → красный.
#[tokio::test]
async fn b32_stuck_opkg_is_interrupted_then_killed() {
    // Потомок в фоне SIGINT не слышит; `ожил` он запишет, если пережил SIGKILL.
    let r = ran("exit 0", "trap 'echo int >> \"$D/int\"' INT\nsleep 100 &\necho $! > \"$D/child\"\nwhile :; do wait; done").await;
    assert_eq!(std::fs::read_to_string(r.d.join("int")).unwrap(), "int\n");
    let child: i32 = std::fs::read_to_string(r.d.join("child")).unwrap().trim().parse().unwrap();
    // Зомби у чужого родителя — тоже конец.
    let stat = std::fs::read_to_string(format!("/proc/{child}/stat")).unwrap_or_default();
    assert!(stat.is_empty() || stat.contains(") Z "), "{stat}");
    let o = &r.outcome;
    assert!(!o.ok && o.opkg_code.is_none() && o.message.as_ref().unwrap().contains("снят"), "{o:?}");
    assert!(r.started());
}

// Прерванный `opkg` распаковку кончает, а `postinst` не зовёт (`scripts/lib/opkg-self.sh`). Мутация: `start` только
// при неудаче → служба не запущена, красный.
#[tokio::test]
async fn b32_interrupted_after_unpack_starts_service() {
    let r = ran("exit 0", &format!("trap '{SWAP}; exit 130' INT\nsleep 100 &\nwait")).await;
    assert_eq!(r.outcome, Outcome { opkg_code: Some(130), ..Outcome::done(NEW, r.outcome.at) });
    assert!(r.started());
}

// Программа, которая не запускается, и `opkg`, которого нет: итог с причиной есть и тут. Мутация: отказ запуска
// кончает сценарий без итога → красный.
#[tokio::test]
async fn b32_broken_program_is_failure_with_reason() {
    let r = ran("exit 0", "printf '#!/bin/sh\\nexit 5\\n' > \"$D/opt/bin/awgm-core\"").await;
    assert!(!r.outcome.ok && r.outcome.message.as_ref().unwrap().contains("--version"), "{:?}", r.outcome);
    let none = ran("rm \"$D/opt/bin/opkg\"", ":").await;
    assert!(!none.outcome.ok && none.outcome.message.as_ref().unwrap().contains("не запущен"), "{:?}", none.outcome);
    assert_eq!(none.calls.len(), 2, "{:?}", none.calls);
    assert!(none.calls[1].starts_with("S99awgm start"));
}

// Мутации: лишний или переставленный флаг принят; корень не передан → красный.
#[test]
fn b32_arguments_are_exact() {
    for bad in [&["--version", "1"][..], &["--ipk", "f", "--version", "1"], &["--version", "1", "--ipk", "f", "--sys-root"], &["--version", "1", "--ipk", "f", "x", "/"]] {
        assert_eq!(run(bad), Err(USAGE.to_owned()));
    }
    // Так зовёт ядро (`install::launch`); программ под корнем нет.
    let d = TmpDir::new("self-update-args");
    let run_dir = under(&d, RUN_DIR);
    std::fs::create_dir_all(&run_dir).unwrap();
    run(&["--version", "1", "--ipk", "f", "--sys-root", d.to_str().unwrap()]).unwrap();
    assert_eq!(outcome::read(&run_dir).map(|o| (o.version, o.ok)), Some(("1".to_owned(), false)));
}
