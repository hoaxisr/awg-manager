//! Процессы под фейком ядра. Вместо движка — скрипт, который сам говорит в FIFO о каждом своём запуске: кто он,
//! жив ли прежний процесс туннеля и с чем его запустили.

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc as std_mpsc;

use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_devkit::rig::Running;
use awgm_devkit::{TmpDir, assert_reaped, executable, within};
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use awgm_proto::testkit::Recorded;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::*;
use crate::api::IMPORT_PATH;
use crate::instance::tests::AUTHOR;
use crate::module::tests::{MINE, Stand, finish, sum, tunnel};
use crate::pins::Pin;

mod conf_file;

/// Режим — из файла `mode`:
/// - `run` — готов и работает; `mute` — работает молча; `bad` — жалуется и выходит;
/// - `deaf` и `stay` — как `mute` и `run`, но SIGTERM им не указ;
/// - `slow` — на SIGTERM говорит об этом, но не выходит;
/// - `guard` — на SIGTERM отмечает, цел ли его собственный файл;
/// - `pair` — на SIGTERM выходит, только когда попросили и соседа.
const ENGINE: &str = r#"#!/bin/sh
d=${0%/engine/*}
alive=нет
[ -f "$2.pid" ] && kill -0 "$(cat "$2.pid")" 2>/dev/null && alive=да
echo $$ > "$2.pid"
read -r mode < "$d/mode"
key=$(sed -n 's/^key = //p' "$2")
mkfifo "$2.hold$$"
exec 3<> "$2.hold$$"
ready() { echo '[main][I] WireGuard obfuscator successfully started' >&2; }
case $mode in
bad) printf '[main][E] %s\n' лишняя "порт занят: $key" второе; printf '[main][W] пустяк\n[main][E] последнее\n' >&2 ;;
deaf | stay) trap '' TERM ;;
slow) trap 'echo "term $$" > "$d/said"' TERM ;;
guard) trap '[ -e "$0" ] && echo цел > "$2.left"; exit 0' TERM ;;
pair) mkfifo "$2.meet"; exec 4<> "$2.meet"
  trap 'for f in "${2%/*}"/*.meet; do [ "$f" = "$2.meet" ] || echo > "$f"; done; read -r _ <&4; echo > "$2.left"; exit 0' TERM ;;
esac
echo "run $$ ${0##*/} $alive $*" > "$d/said"
case $mode in
bad) exit 1 ;;
mute | deaf) exec sleep 300 ;;
run | stay) ready; exec sleep 300 ;;
esac
ready
while :; do read -r _ <&3; done
"#;

/// Запуск движка.
#[derive(Debug, PartialEq)]
pub struct Run {
    pub pid: u32,
    engine: String,
    /// Прежний процесс туннеля ещё был жив.
    beside: bool,
    args: String,
}

/// Модуль с этим движком.
pub struct Fleet {
    pub h: Stand,
    said: UnboundedReceiver<String>,
    told: UnboundedReceiver<Recorded>,
    m: Running,
}

fn pin(text: &str) -> Pin {
    Pin { version: "9.9", url: "https://h/engine", size: text.len() as u64, sha256: sum(text) }
}

/// Туннели `own` и у ядра, и в файле данных, ключ у всех — `секрет`; движок на месте.
pub async fn fleet(name: &str, mode: &str, own: &[Value]) -> Fleet {
    let h = Stand::new(name).await;
    let params = own.iter().map(|t| (t["id"].as_str().unwrap().to_owned(), json!({"key": "секрет"}))).collect();
    h.write_data(Value::Object(params), json!({}));
    h.tunnels(own);
    executable(&h.dir.join("wg-obfuscator-9.9"), ENGINE);
    Fleet::start(h, mode).await
}

impl Fleet {
    async fn start(h: Stand, mode: &str) -> Fleet {
        let (tx, said) = mpsc::unbounded_channel();
        let (_, pipe) = h.rig.d.pipe("said");
        std::thread::spawn(move || BufReader::new(pipe).lines().map_while(Result::ok).try_for_each(|line| tx.send(line)));
        std::fs::write(h.rig.d.join("mode"), format!("{mode}\n")).unwrap();
        let told = h.rig.hits_where("POST", "/events", |r| r.body["resource"] == "phobos.state");
        let m = h.started(pin(ENGINE)).await;
        Fleet { h, said, told, m }
    }

    pub fn mode(&self, mode: &str) {
        std::fs::write(self.h.rig.d.join("mode"), format!("{mode}\n")).unwrap();
    }

    async fn word(&mut self, what: &str) -> Vec<String> {
        let line = within(what, self.said.recv()).await.unwrap();
        let words: Vec<String> = line.splitn(5, ' ').map(str::to_owned).collect();
        assert_eq!(words[0], what, "{line}");
        words
    }

    pub async fn run(&mut self) -> Run {
        let w = self.word("run").await;
        Run { pid: w[1].parse().unwrap(), engine: w[2].clone(), beside: w[3] == "да", args: w[4].clone() }
    }

    pub async fn tunnel(&self, id: &str) -> Value {
        let state = self.h.state().await;
        state["tunnels"].as_array().unwrap().iter().find(|t| t["id"] == id).cloned().unwrap_or(Value::Null)
    }

    /// Туннель на странице, когда его состояние стало `state`.
    pub async fn until(&mut self, id: &str, state: &str) -> Value {
        // Срок — на всё ожидание: движок, запускаемый без конца, тоже говорит о переменах без конца.
        let reached = async {
            loop {
                let t = self.tunnel(id).await;
                if t["state"] == state {
                    return t;
                }
                self.told.recv().await.unwrap();
            }
        };
        within(state, reached).await
    }

    /// Запустился и готов.
    async fn running(&mut self) -> Run {
        let run = self.run().await;
        self.until(MINE, "running").await;
        run
    }

    /// Единственный туннель у ядра стал таким.
    pub fn core(&self, t: Value) {
        self.h.tunnels(&[t]);
        self.h.changed();
    }

    /// Правка [`MINE`], принятая ядром.
    async fn edit(&self, body: Value) {
        self.h.rig.fake.rule("PUT", "/tunnels/", 200, json!({}));
        assert_eq!(self.h.rig.call("PUT", "/api/m/phobos/tunnels/t-aaaaaa", &body.to_string()).await.0, 204);
    }

    /// «Запустить» у [`MINE`].
    async fn button(&self) {
        assert_eq!(self.h.rig.call("POST", "/api/m/phobos/tunnels/t-aaaaaa/start", "").await.0, 204);
    }

    fn conf_path(&self, id: &str) -> PathBuf {
        self.h.rig.d.join("run").join(format!("{id}.conf"))
    }

    /// Отметка, которую процесс оставил, выходя.
    fn left(&self, id: &str) -> PathBuf {
        self.h.rig.d.join("run").join(format!("{id}.conf.left"))
    }

    pub fn conf(&self) -> String {
        std::fs::read_to_string(self.conf_path(MINE)).unwrap()
    }

    pub async fn stop(self) {
        assert_eq!(self.m.stop().await, exit::OK);
    }
}

fn with(field: &str, value: Value) -> Value {
    let mut t = tunnel(MINE, true);
    t[field] = value;
    t
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Движок упал сам.
fn kill(run: &Run) {
    assert!(Command::new("kill").args(["-KILL", &run.pid.to_string()]).status().unwrap().success());
}

// B39, B40, B41, B43, B44. Мутации: запускать выключенному; `target` — имя; ключ аргументом; права не 0600;
// `running` без строки готовности → красный.
#[tokio::test]
async fn phobos_b40_changed_enabled_tunnel_gets_its_process() {
    let mut f = fleet("b40", "run", &[tunnel(MINE, false)]).await;
    assert_eq!(f.tunnel(MINE).await["state"], "stopped");
    // Прежний файл, прочитанный кем угодно, прав своих не оставит.
    std::fs::write(f.conf_path(MINE), "прежний").unwrap();
    f.core(tunnel(MINE, true));
    let run = f.running().await;
    assert_eq!(run.args, format!("--config {}", f.conf_path(MINE).display()));
    let conf = f.conf();
    assert!(conf.contains("\nsource-if = 127.0.0.1\nsource-lport = 13255\ntarget = 203.0.113.5:51820\n"), "{conf}");
    assert!(conf.contains("\nkey = секрет\n"), "{conf}");
    assert_eq!(std::fs::metadata(f.conf_path(MINE)).unwrap().permissions().mode() & 0o777, 0o600);
    f.stop().await;
    assert_reaped(run.pid);
}

// B44, B49. Мутации: готов сразу после запуска; «Запустить» не трогает молчащего → красный.
#[tokio::test]
async fn phobos_b44_silent_engine_stays_starting_until_the_button() {
    let mut f = fleet("b44", "mute", &[tunnel(MINE, true)]).await;
    let silent = f.run().await;
    f.h.heard().await;
    assert_eq!(f.tunnel(MINE).await["state"], "starting");
    f.mode("run");
    f.button().await;
    assert!(!f.running().await.beside);
    assert_reaped(silent.pid);
    f.stop().await;
}

// B45, B57, B51: и конец прежнего процесса новому не приписан. Мутации: не сравнивать конфиг; не сравнивать
// `activeWan`; конец прежнего процесса считать концом нынешнего → красный.
#[tokio::test]
async fn phobos_b45_new_address_wan_or_port_needs_a_new_process() {
    let mut f = fleet("b45", "run", &[tunnel(MINE, true)]).await;
    let mut old = f.running().await;
    let cases = [
        ("endpoint", json!("198.51.100.7:443"), "\ntarget = 198.51.100.7:443\n"),
        ("activeWan", json!("GigabitEthernet1"), "\ntarget = 198.51.100.7:443\n"),
        ("relayPort", json!(20000), "\nsource-lport = 20000\n"),
    ];
    let mut t = tunnel(MINE, true);
    for (field, value, line) in cases {
        // Прочее — как было: каждая перемена одна.
        t[field] = value;
        f.core(t.clone());
        let new = f.running().await;
        assert_reaped(old.pid);
        assert!(!new.beside && f.conf().contains(line), "{field}: {}", f.conf());
        old = new;
    }
    f.stop().await;
}

// B46: два `tunnel.changed` подряд и рукопожатие — один запуск. Мутация: перезапускать на каждое событие → красный.
#[tokio::test]
async fn phobos_b46_same_tunnel_keeps_its_process() {
    let mut f = fleet("b46", "run", &[tunnel(MINE, false)]).await;
    f.h.tunnels(&[tunnel(MINE, true)]);
    f.h.changed();
    f.h.changed();
    let run = f.running().await;
    f.core(with("handshake", json!(1_797_800_000)));
    f.core(with("name", json!("Другое имя")));
    f.h.heard().await;
    assert!(alive(run.pid));
    assert_eq!(f.until(MINE, "running").await["name"], "Другое имя");
    f.stop().await;
}

// B47. Мутации: выключенный работает дальше; параметры стёрты у выключенного или остались у удалённого → красный.
#[tokio::test]
async fn phobos_b47_disabled_keeps_params_deleted_does_not() {
    let mut f = fleet("b47", "run", &[tunnel(MINE, true)]).await;
    let first = f.running().await;
    f.core(tunnel(MINE, false));
    f.until(MINE, "stopped").await;
    f.h.heard().await;
    assert_reaped(first.pid);
    assert_eq!(f.h.saved(MINE), json!({"key": "секрет"}));
    f.core(tunnel(MINE, true));
    let second = f.running().await;
    f.h.tunnels(&[]);
    f.h.rig.fake.emit(CoreEvent::TunnelDeleted { id: MINE.parse().unwrap() });
    f.h.heard().await;
    assert_reaped(second.pid);
    assert_eq!(f.h.saved(MINE), Value::Null);
    f.stop().await;
}

// B47, гонка: туннель удалён, пока процесс запускается; `tunnel.changed` от удалённого приходит последним.
// Мутации: удаление не останавливает запускающийся; 404 ядра — не удаление → красный.
#[tokio::test]
async fn phobos_b47_deleted_while_starting_leaves_no_process() {
    let mut f = fleet("b47race", "mute", &[tunnel(MINE, true), tunnel("t-bbbbbb", true)]).await;
    let mut pids = [f.run().await.pid, f.run().await.pid];
    pids.sort();
    f.h.tunnels(&[]);
    f.h.rig.fake.emit(CoreEvent::TunnelDeleted { id: "t-bbbbbb".parse().unwrap() });
    f.h.changed();
    // Ядро потока не рвёт: оба события разобраны, когда параметров не осталось.
    while f.h.saved(MINE) != Value::Null || f.h.saved("t-bbbbbb") != Value::Null {
        within("параметры стёрты", f.told.recv()).await.unwrap();
    }
    pids.into_iter().for_each(assert_reaped);
    f.stop().await;
}

// B48, B49. Мутации: перезапускать без счёта; не перезапускать вовсе; «Запустить» право не возвращает; событие
// без перемен снимает отказ → красный.
#[tokio::test]
async fn phobos_b48_one_restart_then_error_until_the_button() {
    let mut f = fleet("b48", "run", &[tunnel(MINE, true)]).await;
    let first = f.running().await;
    kill(&first);
    let second = f.running().await;
    assert_ne!(first.pid, second.pid);
    kill(&second);
    let t = f.until(MINE, "error").await;
    assert!(t["reason"].as_str().unwrap().contains("signal: 9"), "{t}");
    f.h.changed();
    f.h.heard().await;
    assert_eq!(f.tunnel(MINE).await["state"], "error");
    f.button().await;
    let third = f.running().await;
    kill(&third);
    f.running().await;
    f.stop().await;
}

// B48. Мутации: не смотреть на рукопожатие; рукопожатие до запуска считать новым → красный.
#[tokio::test]
async fn phobos_b48_handshake_newer_than_the_start_returns_the_restart() {
    let mut f = fleet("b48shake", "run", &[tunnel(MINE, true)]).await;
    kill(&f.running().await);
    let again = f.running().await;
    let later = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 3600;
    f.h.tunnels(&[with("handshake", json!(later))]);
    kill(&again);
    let served = f.running().await;
    f.h.tunnels(&[with("handshake", json!(1_000_000_000))]);
    kill(&served);
    f.until(MINE, "error").await;
    f.stop().await;
}

// B48, B49: право на перезапуск возвращают новый адрес, о котором событие ещё не пришло, и правка без перемен.
// Мутации: перезапуск на новом адресе счесть потраченным; правка право не возвращает → красный.
#[tokio::test]
async fn phobos_b48_new_address_and_edit_return_the_restart() {
    let mut f = fleet("b48right", "run", &[tunnel(MINE, true)]).await;
    let first = f.running().await;
    f.h.tunnels(&[with("endpoint", json!("198.51.100.7:443"))]);
    kill(&first);
    let second = f.running().await;
    assert!(f.conf().contains("\ntarget = 198.51.100.7:443\n"), "{}", f.conf());
    kill(&second);
    let third = f.running().await;
    f.edit(json!({"server": "vpn.example:51820", "relayPort": 13255})).await;
    assert!(alive(third.pid));
    kill(&third);
    f.running().await;
    f.stop().await;
}

// B49: отказ снимают перемены. Мутация: отказ не помнит, с чем был запуск (снимает его любое событие) или
// держится при новом адресе → красный.
#[tokio::test]
async fn phobos_b49_changes_clear_the_error() {
    let mut f = fleet("b49", "bad", &[tunnel(MINE, true)]).await;
    f.run().await;
    f.until(MINE, "error").await;
    f.core(with("endpoint", json!("198.51.100.7:443")));
    f.run().await;
    f.until(MINE, "error").await;
    f.core(tunnel(MINE, false));
    f.until(MINE, "stopped").await;
    f.core(tunnel(MINE, true));
    f.run().await;
    f.until(MINE, "error").await;
    f.mode("run");
    f.edit(json!({"server": "vpn.example:51820", "relayPort": 13255})).await;
    f.running().await;
    f.stop().await;
}

// B50, B52, B65. Мутации: перезапуск вышедшего до готовности; одна последняя жалоба; `W` среди жалоб; ключ не
// вырезан → красный.
#[tokio::test]
async fn phobos_b50_exit_before_ready_is_an_error_with_the_last_complaints() {
    let mut f = fleet("b50", "bad", &[tunnel(MINE, true)]).await;
    f.run().await;
    let t = f.until(MINE, "error").await;
    assert_eq!(t["reason"], "порт занят: ***; второе; последнее");
    f.h.heard().await;
    assert_eq!(f.tunnel(MINE).await["state"], "error");
    assert!(f.said.try_recv().is_err());
    f.stop().await;
}

// B51: прежний на SIGTERM не выходит, и порт занят до SIGKILL. Мутация: запускать, не дождавшись выхода → красный.
#[tokio::test]
async fn phobos_b51_new_process_waits_for_the_old_one_to_leave() {
    let mut f = fleet("b51", "stay", &[tunnel(MINE, true)]).await;
    let old = f.running().await;
    f.mode("run");
    f.core(with("endpoint", json!("198.51.100.7:443")));
    let new = f.running().await;
    assert!(!new.beside, "{new:?}");
    assert_reaped(old.pid);
    f.stop().await;
}

// B55, гонка: правка, пока процесс запускается. Мутация: запускающийся не перезапускать → красный.
#[tokio::test]
async fn phobos_b55_edit_while_starting_restarts_with_the_new_params() {
    let mut f = fleet("b55race", "mute", &[tunnel(MINE, true)]).await;
    let old = f.run().await;
    f.mode("run");
    f.edit(json!({"server": "vpn.example:51820", "relayPort": 13255, "key": "новый"})).await;
    f.running().await;
    assert_reaped(old.pid);
    assert!(f.conf().contains("\nkey = новый\n"), "{}", f.conf());
    f.stop().await;
}

/// Загрузчик, который кладёт `ENGINE`, когда отпустят.
fn held_fetch(h: &mut Stand) -> (FetchServer, std_mpsc::Sender<()>) {
    let (release, held) = std_mpsc::channel::<()>();
    let fetch = FetchServer::install_replies(&mut h.rig, move |req| {
        held.recv().unwrap();
        executable(Path::new(req["out"].as_str().unwrap()), ENGINE);
        FakeReply { code: 0, stdout: "done x 6\n".into(), stderr: String::new() }
    });
    (fetch, release)
}

// B40, B53, гонка: движок ещё качается. Мутация: докачанный движок процессам не передать → красный.
#[tokio::test]
async fn phobos_b40_process_starts_when_the_engine_arrives() {
    let mut h = Stand::new("b40late").await;
    h.write_data(json!({MINE: {"key": "секрет"}}), json!({}));
    h.tunnels(&[tunnel(MINE, true)]);
    let (_fetch, release) = held_fetch(&mut h);
    let mut f = Fleet::start(h, "run").await;
    assert_eq!(f.tunnel(MINE).await["state"], "no_engine");
    release.send(()).unwrap();
    f.running().await;
    f.stop().await;
}

// B8: прежний процесс останавливается, пока его файл ещё цел. Мутации: убирать прежний файл до перезапуска; не
// перезапускать на новом файле → красный.
#[tokio::test]
async fn phobos_b8_processes_move_to_the_new_engine_before_the_old_file_goes() {
    let mut h = Stand::new("b8move").await;
    let old_text = format!("{ENGINE}# прежний\n");
    let path = h.dir.join("wg-obfuscator-1.0");
    executable(&path, &old_text);
    h.write_data(json!({MINE: {"key": "секрет"}}), json!({"engine": {"version": "1.0", "sha256": sum(&old_text), "path": path}}));
    h.tunnels(&[tunnel(MINE, true)]);
    let (_fetch, release) = held_fetch(&mut h);
    let mut done = h.finished();
    let mut f = Fleet::start(h, "guard").await;
    let old = f.running().await;
    assert_eq!(old.engine, "wg-obfuscator-1.0");
    release.send(()).unwrap();
    let new = f.running().await;
    assert_eq!((new.engine.as_str(), new.beside), ("wg-obfuscator-9.9", false));
    assert_reaped(old.pid);
    assert!(f.left(MINE).exists());
    finish(&mut done).await;
    assert_eq!(f.h.files(), ["wg-obfuscator-9.9"]);
    f.stop().await;
}

// B26, B40: своё `tunnel.changed` туннель дал ещё до параметров. Мутация: импорт не будит процесс → красный.
#[tokio::test]
async fn phobos_b26_imported_tunnel_starts_without_an_event() {
    let mut f = fleet("b26run", "run", &[]).await;
    f.h.tunnels(&[tunnel(MINE, true)]);
    f.h.rig.fake.rule("POST", "/tunnels", 201, json!({"id": MINE}));
    assert_eq!(f.h.rig.call("POST", IMPORT_PATH, &json!({"text": AUTHOR}).to_string()).await.0, 201);
    f.running().await;
    f.stop().await;
}

// B59. Мутация: `connected` без приведения → красный.
#[tokio::test]
async fn phobos_b59_every_connected_brings_processes_to_the_list() {
    let mut f = fleet("b59", "run", &[tunnel(MINE, true), tunnel("t-bbbbbb", false)]).await;
    let mine = f.running().await;
    // О переменах ядро не сказало: поток был оборван.
    f.h.tunnels(&[tunnel(MINE, false), tunnel("t-bbbbbb", true)]);
    f.h.rig.fake.drop_events();
    let other = f.run().await;
    assert!(other.args.ends_with("/t-bbbbbb.conf"), "{other:?}");
    assert_reaped(mine.pid);
    f.stop().await;
}

// B60, гонка: импорт записал параметры, пока ядро отвечало списком без нового туннеля. Мутация: свои id читать после
// списка → параметры стёрты: красный.
#[tokio::test]
async fn phobos_b60_tunnel_imported_during_the_list_keeps_its_params() {
    let d = TmpDir::new("b60race");
    let sock = d.join("c.sock");
    let core = tokio::net::UnixListener::bind(&sock).unwrap();
    let store = awgm_store::load::<Data>(d.join("data.json"), crate::data::SCHEMA, |_| {}).unwrap();
    let (runner, _said) = Runner::new(Core::new(sock, crate::module::NAME.parse().unwrap()), store.clone(), d.join("run"));
    let all = tokio::spawn(async move { runner.all().await });
    let (mut asked, _) = within("запрос списка", core.accept()).await.unwrap();
    let params = serde_json::from_value(json!({"key": "к"})).unwrap();
    let id: TunnelId = MINE.parse().unwrap();
    let new = id.clone();
    let saved = store.update(move |d| {
        d.tunnels.insert(new, params);
        Ok::<(), Infallible>(())
    });
    saved.await.unwrap();
    asked.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n[]").await.unwrap();
    assert!(!within("приведение", all).await.unwrap().unwrap());
    assert!(store.get().tunnels.contains_key(&id));
}

// B61: просят всех сразу — сосед выходит, только когда попросили обоих. Мутация: останавливать по очереди → красный.
#[tokio::test]
async fn phobos_b61_module_stops_all_processes_at_once() {
    let mut f = fleet("b61", "pair", &[tunnel(MINE, true), tunnel("t-bbbbbb", true)]).await;
    let pids = [f.run().await.pid, f.run().await.pid];
    f.until(MINE, "running").await;
    f.until("t-bbbbbb", "running").await;
    let left = [f.left(MINE), f.left("t-bbbbbb")];
    // Каталог теста живёт в `h`.
    let Fleet { h: _h, m, .. } = f;
    assert_eq!(m.stop().await, exit::OK);
    pids.into_iter().for_each(assert_reaped);
    assert!(left.iter().all(|p| p.exists()));
}

// B61, гонка: модуль останавливают, пока процесс запускается. Мутация: не ждать выхода процессов → красный.
#[tokio::test]
async fn phobos_b61_module_stopped_while_a_process_starts() {
    let mut f = fleet("b61start", "deaf", &[tunnel(MINE, true)]).await;
    let run = f.run().await;
    assert_eq!(f.m.stop().await, exit::OK);
    assert_reaped(run.pid);
}

// B61, гонка: модуль останавливают, пока проход ждёт выхода прежнего процесса. Мутация: брошенный проход теряет
// процесс → красный.
#[tokio::test]
async fn phobos_b61_module_stopped_in_the_middle_of_a_restart() {
    let mut f = fleet("b61mid", "slow", &[tunnel(MINE, true)]).await;
    let run = f.running().await;
    f.core(with("endpoint", json!("198.51.100.7:443")));
    f.word("term").await;
    assert_eq!(f.m.stop().await, exit::OK);
    assert_reaped(run.pid);
    // После остановки сказать мог только повторный SIGTERM, но не новый запуск.
    while let Ok(line) = f.said.try_recv() {
        assert!(line.starts_with("term "), "{line}");
    }
}
