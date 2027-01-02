//! Туннели роутера: список, карточка, правка маскировки, проверка связи и замер.

use super::*;
use crate::sys::clock::unix_now;
use awgm_net::wgnl::{FakeWg, PeerStat};
use crate::testutil::Reply;
use crate::tunnel::speed::kit::{self, Viewer};

const PATH: &str = "/api/router-tunnels";
const HPK: &str = "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=";
/// Подключения человека: с 3.1, без маскировки и без имени, выключенное.
const FR: &str = "Wireguard3";
const PLAIN: &str = "Wireguard4";
const OFF: &str = "Wireguard5";
/// Их в списке нет: сервер прошивки, свой туннель без метки, метка без записи, запись модуля, сервер с пустым
/// адресом у пира, без пиров, не WireGuard и записи, которых нет.
const HIDDEN: [&str; 9] =
    ["Wireguard0", "Wireguard2", "Wireguard6", "Wireguard7", "Wireguard8", "Wireguard9", "OpkgTun10", "Wireguard77", "nwg3"];

struct Rx {
    x: Hx,
    p: Arc<FakeProbe>,
    wg: Arc<FakeWg>,
    hs: u64,
}

fn client(description: &str, endpoint: &str) -> Value {
    let peer = |e: Value| json!({"key": KEY, "preshared-key": PSK, "endpoint": e, "allow-ips": [{"address": "0.0.0.0", "mask": "0.0.0.0"}]});
    // Первый пир — без адреса: сервер ищется среди всех.
    json!({"description": description, "wireguard": {"private-key": PRIV, "listen-port": {"port": 51820}, "peer": [peer(json!({})), peer(json!({"address": endpoint}))]}})
}

/// Числа местами строкой: так их отдавала прошивка до 5.02.A.11.
fn asc31() -> Value {
    json!({
        "jc": "5", "jmin": 40, "jmax": 120, "s1": 58, "s2": 91, "s3": 20, "s4": 21,
        "h1": "148203311", "h2": "902114837", "h3": "1530092718", "h4": "2047731152", "i1": "<b 0xc3><r 16><t>",
        "header-protection-key": HPK, "content-padding-addition-start": 16, "content-padding-addition-end": 64,
        "rekey-after-time-start": "100", "rekey-after-time-end": "120", "rekey-timeout-start": 5, "rekey-timeout-end": 5,
        "reject-after-time-start": 0, "reject-after-time-end": 0, "random-trailers": 1, "disable-cookies": 0,
    })
}

/// Поля правки: маскировка `FR` без 3.x.
fn fields() -> Value {
    json!({
        "jc": 5, "jmin": 40, "jmax": 120, "s1": 58, "s2": 91, "s3": 20, "s4": 21,
        "h1": "148203311", "h2": "902114837", "h3": "1530092718", "h4": "2047731152",
        "i1": "<b 0xc3><r 16><t>", "i2": "", "i3": "", "i4": "", "i5": "",
    })
}

fn empty() -> Value {
    json!({
        "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
        "h1": "", "h2": "", "h3": "", "h4": "", "i1": "", "i2": "", "i3": "", "i4": "", "i5": "",
    })
}

fn with(mut v: Value, patch: Value) -> Value {
    v.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
    v
}

fn peer(hs: Option<u64>, rx: u64, tx: u64) -> PeerStat {
    PeerStat { public_key: [0; 32], endpoint: None, last_handshake: hs, rx, tx, allowed_ips: Vec::new() }
}

/// Роутер с подключениями человека и своим поднятым туннелем `UP`; `asc` — маскировка `FR` в настройках.
async fn rx_with(asc: Value) -> Rx {
    let (p, wg, hs) = (Arc::new(FakeProbe::default()), Arc::new(FakeWg::default()), unix_now() - 5);
    wg.set("nwg3", vec![peer(Some(hs), 2000, 600), peer(Some(hs - 100), 100, 40)]);
    wg.set("nwg5", vec![peer(Some(hs), 7, 7)]);
    let x = hx_prep(Some(&p), |f, w| {
        let mut rc = json!({
            "Wireguard0": {"description": "Wireguard VPN Server", "wireguard": {"listen-port": {"port": 51820}, "peer": [{"key": KEY}]}},
            // Метку своего туннеля человек стёр: он в списке по `link`.
            "Wireguard2": client("переименован", "192.0.2.2:1"),
            FR: client("Франция", "203.0.113.20:443"),
            PLAIN: client("", "vpn.example.org:51820"),
            OFF: client("Офис", "192.0.2.5:51820"),
            "Wireguard6": client("x [awgm:t-cccccc]", "192.0.2.6:1"),
            "Wireguard7": client("x [awgm:hello/srv-1]", "192.0.2.7:1"),
            "Wireguard8": client("сервер", ""),
            "Wireguard9": {"description": "без пиров", "wireguard": {}},
            "OpkgTun10": client("не то", "192.0.2.10:1"),
            "Wireguard77": client("записи нет", "192.0.2.77:1"),
        });
        if !asc.is_null() {
            rc[FR]["wireguard"]["asc"] = asc;
        }
        f.get_rule("/rci/show/rc/interface/", Reply::Raw(rc.to_string().leak()));
        // Описание в списке у записи модуля отстало: метка только в настройках.
        for (n, conf) in [(2, "running"), (3, "running"), (4, "running"), (5, "disabled"), (6, "running"), (7, "running"), (8, "running"), (9, "running")] {
            let description = if n == 6 { "x [awgm:t-cccccc]" } else { "старое" };
            let layers = json!({"type": "Wireguard", "description": description, "summary": {"layer": {"conf": conf}}, "conf-layer": conf});
            f.set_iface(&format!("Wireguard{n}"), layers);
            f.rule(&format!("\"name\":\"Wireguard{n}\""), Reply::Raw(json!({"show": {"interface": {"system-name": format!("nwg{n}")}}}).to_string().leak()));
            std::fs::create_dir_all(w.sysfs.join(format!("nwg{n}"))).unwrap();
        }
        w.ndms.ifaces().mark_dirty();
        w.wg = wg.clone();
    })
    .await;
    Rx { x, p, wg, hs }
}

async fn rx() -> Rx {
    rx_with(asc31()).await
}

impl Rx {
    async fn get(&self, id: &str) -> (u16, Value) {
        let (s, v) = self.x.call("GET", &format!("{PATH}/{id}"), None).await;
        (s.as_u16(), v)
    }

    async fn put(&self, id: &str, body: Value) -> (u16, Value) {
        let (s, v) = self.x.call("PUT", &format!("{PATH}/{id}/asc"), Some(body)).await;
        (s.as_u16(), v)
    }

    async fn test(&self, id: &str, what: &str) -> (u16, Value) {
        let goal = json!({"host": "a.example", "port": 5201, "direction": "download"});
        let (s, v) = self.x.call("POST", &format!("{PATH}/{id}/test/{what}"), Some(goal)).await;
        (s.as_u16(), v)
    }

    /// Команды NDMS без вопросов резолвера и сохранения.
    fn sent(&self) -> Vec<Value> {
        self.x._f.posts().into_iter().filter(|p| !p.to_string().contains("system-name") && !p.to_string().contains("\"save\"")).collect()
    }

    /// Устройства и адреса проб; свой туннель проверяется сам.
    fn probed(&self) -> Vec<(String, String)> {
        self.p.runs().into_iter().map(|(_, s)| (s.iface, s.target)).filter(|(dev, _)| dev != "nwg2").collect()
    }

    fn fr(&self) -> Value {
        json!({"id": FR, "name": "Франция", "awg": true, "endpoint": "203.0.113.20:443", "state": "running", "handshake": self.hs, "rx": 2100, "tx": 640})
    }
}

fn refused(message: &str) -> (u16, Value) {
    (400, json!({"code": "invalid_body", "message": message}))
}

fn absent(id: &str) -> (u16, Value) {
    (404, json!({"code": "not_found", "message": format!("туннеля роутера {id} нет")}))
}

// B1, B2. Мутации: `foreign` без вида, метки, `taken_by_tunnels`; `prove` без метки настроек или адреса сервера; пустой
// адрес — адрес; имя из карты; счётчики выключенного; ноль вместо отсутствия; рукопожатие и трафик первого пира.
#[tokio::test]
async fn list_has_only_connections_of_the_user() {
    let x = rx().await;
    let (s, v) = x.x.call("GET", PATH, None).await;
    let want = json!([
        x.fr(),
        {"id": PLAIN, "name": PLAIN, "awg": false, "endpoint": "vpn.example.org:51820", "state": "starting"},
        {"id": OFF, "name": "Офис", "awg": false, "endpoint": "192.0.2.5:51820", "state": "stopped"},
    ]);
    assert_eq!((s, v), (StatusCode::OK, want));
    for id in HIDDEN {
        assert_eq!(x.get(id).await, absent(id));
    }
}

// B2, B3, B6. Мутации: `asc` как есть из настроек; признак 3.x по наличию ключей; число строкой не разобрано.
#[tokio::test]
async fn card_shows_fields_and_no_keys() {
    let x = rx().await;
    assert_eq!(x.get(FR).await, (200, with(x.fr(), json!({"asc": fields(), "awg3": true}))));
    let (_, plain) = x.get(PLAIN).await;
    assert_eq!((&plain["asc"], &plain["awg3"]), (&empty(), &json!(false)));
    for path in [PATH.to_owned(), format!("{PATH}/{FR}")] {
        let (_, text) = x.x.raw("GET", &path, "").await;
        for key in [HPK, PSK, PRIV, "header-protection-key", "headerProtectionKey"] {
            assert!(!text.contains(key), "{path}: {key}");
        }
    }
    // Набор 3.x прошивка хранит целиком: одни нули — его нет.
    let zeros = rx_with(with(fields(), json!({"header-protection-key": "", "rekey-timeout-start": 0, "rekey-timeout-end": 0, "random-trailers": 0}))).await;
    assert_eq!(zeros.get(FR).await.1["awg3"], false);
}

// B2: граница свежести — 180 с. Мутация: любое рукопожатие — «Работает».
#[tokio::test]
async fn stale_handshake_is_connecting() {
    let x = rx().await;
    let old = x.hs - 180;
    x.wg.set("nwg3", vec![peer(Some(old), 1, 2)]);
    let (_, v) = x.get(FR).await;
    assert_eq!((&v["state"], &v["handshake"], &v["rx"]), (&json!("starting"), &json!(old), &json!(1)));
}

// B1, B5: ни одной команды. Мутации: `find` перед записью без `prove`; `confirm_all` → `snapshot` (исчезнувшая
// запись ещё в карте); проверка полей раньше 404.
#[tokio::test]
async fn only_live_connection_of_the_user_is_written() {
    let x = rx().await;
    for id in HIDDEN {
        assert_eq!(x.put(id, fields()).await, absent(id));
        assert_eq!(x.put(id, empty()).await, absent(id));
        assert_eq!(x.put(id, with(fields(), json!({"jc": 65536}))).await, absent(id));
        for what in ["connectivity", "speed"] {
            assert_eq!(x.test(id, what).await, absent(id), "{what}");
        }
    }
    assert_eq!(x.get(FR).await.0, 200);
    x.x._f.drop_iface(FR);
    assert_eq!(x.put(FR, fields()).await, absent(FR));
    assert_eq!((x.sent(), x.probed()), (Vec::new(), Vec::new()));
}

// B5, B7, B8. Мутации: 3.x не дописан (любое из полей); между списком и записью — ещё чтение; запись мимо `Ndms::write`.
#[tokio::test]
async fn edit_keeps_awg3() {
    let x = rx().await;
    let mut save = x.x.w.ndms.saver().status();
    // Свой туннель при загрузке читает настройки сам (B54): его чтение — не правки.
    let boot = x.x._f.wait_reqs(|r| r.iter().any(|r| r.method == "GET" && r.path == "/rci/show/rc/interface/"));
    awgm_devkit::within("свой туннель не прочитал привязку", boot).await;
    x.x._f.clear();
    let body = with(fields(), json!({"jc": 7, "h1": "", "i1": "<r 1500>"}));
    assert_eq!(x.put(FR, body).await, (204, Value::Null));
    let asc = json!({
        "jc": 7, "jmin": 40, "jmax": 120, "s1": 58, "s2": 91, "s3": 20, "s4": 21,
        "h1": "1", "h2": "902114837", "h3": "1530092718", "h4": "2047731152",
        "i1": "<r 1000><r 500>", "i2": "", "i3": "", "i4": "", "i5": "",
        "header-protection-key": HPK, "content-padding-addition-start": 16, "content-padding-addition-end": 64,
        "rekey-after-time-start": 100, "rekey-after-time-end": 120, "rekey-timeout-start": 5, "rekey-timeout-end": 5,
        "reject-after-time-start": 0, "reject-after-time-end": 0, "keepalive-timeout-start": 0, "keepalive-timeout-end": 0,
        "max-handshake-attempts-start": 0, "max-handshake-attempts-end": 0, "random-trailers": 1, "disable-cookies": 0,
    });
    assert_eq!(x.sent(), [json!({"interface": {FR: {"wireguard": {"asc": asc}}}})]);
    // Настройки — один раз и до списка; список читает и свой туннель, поэтому его чтений бывает больше.
    let reqs = x.x._f.requests();
    let at = |path: &str| reqs.iter().enumerate().filter(|(_, r)| r.method == "GET" && r.path == path).map(|(n, _)| n).collect::<Vec<_>>();
    let (rc, list) = (at("/rci/show/rc/interface/"), at("/rci/show/interface/"));
    let post = reqs.iter().position(|r| r.body.to_string().contains("\"asc\"")).unwrap();
    assert_eq!(rc.len(), 1);
    assert!(list.iter().any(|l| (rc[0]..post).contains(l)), "{rc:?} {list:?} {post}");
    save.wait_for(|s| *s != crate::ndms::save::SaveStatus::Idle).await.unwrap();
}

// B6, B7. Мутации: пустые поля — `asc` с нулями; снятие не трогает 3.x; 3.x у записи, где его нет.
#[tokio::test]
async fn empty_fields_remove_and_plain_gets_only_its_own() {
    let x = rx().await;
    assert_eq!(x.put(FR, empty()).await.0, 204);
    assert_eq!(x.put(PLAIN, with(empty(), json!({"jc": 4, "jmin": 40, "jmax": 70}))).await.0, 204);
    let asc = json!({"jc": 4, "jmin": 40, "jmax": 70, "s1": 0, "s2": 0, "h1": "1", "h2": "2", "h3": "3", "h4": "4"});
    assert_eq!(x.sent(), [json!({"parse": format!("interface {FR} no wireguard asc")}), json!({"interface": {PLAIN: {"wireguard": {"asc": asc}}}})]);
}

// B6. Мутации: любая из проверок `check_awg` или `read::body` снята.
#[tokio::test]
async fn bad_fields_are_refused_by_name() {
    let x = rx().await;
    for (patch, message) in [
        (json!({"jc": 65536}), "Jc = 65536: больше 65535"),
        (json!({"jc": "5"}), "jc: ожидается целое число 0…65535"),
        (json!({"s4": -1}), "s4: ожидается целое число 0…65535"),
        (json!({"h2": 5}), "h2: ожидается строка"),
        (json!({"h2": "x"}), "H2: ожидается число или диапазон min-max"),
        (json!({"i3": "<r -1>"}), "I3: неверный тег <r> — размер 0…100000"),
        // Ключ защиты заголовков остаётся — и его требование к S.
        (json!({"s1": 5}), "S1 = 5: при заданном HeaderProtectionKey S1-S4 должны быть не меньше 12 — из этих байт берётся nonce"),
        (json!({"headerProtectionKey": HPK}), "в теле есть поле, которого у маскировки нет"),
    ] {
        assert_eq!(x.put(FR, with(fields(), patch)).await, refused(message));
    }
    let mut short = fields();
    short.as_object_mut().unwrap().remove("i5");
    assert_eq!(x.put(FR, short).await, refused("i5: поля нет"));
    assert_eq!(x.put(FR, json!([1])).await, refused("неверное значение в теле: строка 1, столбец 0"));
    // Тот же S1 у записи без 3.x годен.
    assert_eq!(x.put(PLAIN, with(fields(), json!({"s1": 5}))).await.0, 204);
}

// B3, B8. Мутации: текст NDMS без `redact_keys`; код не `unavailable`.
#[tokio::test]
async fn refusal_of_ndms_is_told_without_keys() {
    let x = rx().await;
    x.x._f.rule("\"asc\"", Reply::Status(format!("invalid argument {HPK}").leak()));
    crate::log::take_lines();
    let refusal = (503, json!({"code": "unavailable", "message": "NDMS отказал: ndms: invalid argument <ключ>"}));
    assert_eq!(x.put(FR, fields()).await, refusal);
    let lines = crate::log::take_lines();
    assert!(lines.iter().any(|l| l.contains("asc")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains(HPK)), "{lines:?}");
}

// Мутация: отказ чтения — пустой список.
#[tokio::test]
async fn silent_ndms_is_an_error() {
    let x = rx().await;
    x.x._f.clear_rules();
    x.x._f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "" });
    let (s, v) = x.x.call("GET", PATH, None).await;
    assert_eq!((s.as_u16(), v["code"].as_str()), (503, Some("unavailable")), "{v}");
    assert!(v["message"].as_str().unwrap().starts_with("NDMS не ответил: "), "{v}");
    assert_eq!(x.put(FR, fields()).await.0, 503);
    assert_eq!(x.sent(), Vec::<Value>::new());
}

// Незнакомое значение не теряется молча: правка сняла бы его. Мутация: незнакомое — ноль.
#[tokio::test]
async fn unknown_form_of_asc_is_not_overwritten() {
    for (asc, field) in [(with(asc31(), json!({"rekey-timeout-end": {}})), "rekey-timeout-end"), (json!([1]), "asc")] {
        let x = rx_with(asc).await;
        let message = format!("не поддерживается: маскировка в настройках роутера: значение {field} незнакомо");
        let refusal = (503, json!({"code": "unavailable", "message": message}));
        assert_eq!((x.get(FR).await, x.put(FR, fields()).await), (refusal.clone(), refusal));
        assert_eq!(x.x.call("GET", PATH, None).await.1[0]["awg"], true);
        assert_eq!(x.sent(), Vec::<Value>::new());
        // Снять можно и такую.
        assert_eq!(x.put(FR, empty()).await.0, 204);
    }
}

// B10. Мутации: проба или замер не через устройство записи; выключенная — 200/202; своё место замера.
#[tokio::test]
async fn probe_and_speed_go_through_its_device() {
    let x = rx().await;
    x.p.answer(Duration::ZERO, None);
    assert_eq!(x.test(FR, "connectivity").await, (200, json!({"ok": true, "latencyMs": 40})));
    let via = |dev: &str| (dev.to_owned(), crate::tunnel::probe::DEFAULT_URL.to_owned());
    assert_eq!(x.probed(), [via("nwg3")]);

    assert_eq!(x.test(FR, "speed").await, (409, json!({"code": "iperf3_missing", "message": "iperf3 не установлен"})));
    kit::install(&x.x.d, &format!("echo \"$*\" > {}", x.x.d.join("args").display()));
    let mut v = Viewer::new(&x.x.w.bus);
    assert_eq!(x.test(FR, "speed").await, (202, Value::Null));
    assert_eq!(v.next().await, json!({"id": FR, "direction": "download", "done": true, "error": "iperf3 не сообщил итог замера"}));
    assert_eq!(std::fs::read_to_string(x.x.d.join("args")).unwrap(), "-c a.example -p 5201 -t 10 --forceflush --bind-dev nwg3 -R\n");

    // «Подключается» — можно, выключенный — нет.
    assert_eq!(x.test(PLAIN, "connectivity").await.0, 200);
    let stopped = (409, json!({"code": "tunnel_not_running", "message": "туннель не работает"}));
    assert_eq!((x.test(OFF, "connectivity").await, x.test(OFF, "speed").await), (stopped.clone(), stopped));
    assert_eq!(x.probed(), [via("nwg3"), via("nwg4")]);

    let (_, _v) = kit::measuring(&x.x.w, &x.x.d, UP).await;
    assert_eq!(x.test(FR, "speed").await, (409, json!({"code": "conflict", "message": "замер скорости уже идёт"})));
    x.x.w.speed.cancel().await;
}

// Мутация: пути — `Open` в `guard::class`.
#[tokio::test]
async fn routes_are_guarded() {
    let x = rx().await;
    let card = format!("{PATH}/{FR}");
    for (m, path) in [("GET", PATH.to_owned()), ("GET", card.clone()), ("PUT", format!("{card}/asc")), ("POST", format!("{card}/test/speed")), ("POST", format!("{card}/test/connectivity"))] {
        assert_eq!(x.x.admitted(m, &path, ("x-none", "1")).await.status(), StatusCode::UNAUTHORIZED, "{m} {path}");
    }
    assert_eq!(x.probed(), []);
}
