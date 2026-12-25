//! Интеграционные офлайн-тесты Firefox VPN в запускаемом модуле `freevpn`
//! поверх реального `FakeCore`, Unix-сокета, `AWGM_DATA_FILE` и фейкового `bin/awgm-firefox`
//! (B64–B71, MODULES.md §3–§5/§8, без `sleep` и без сетевых обращений к Mozilla).

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::api::RESOURCE_STATE;
use awgm_mod_freevpn::data::ModuleData;
use awgm_mod_freevpn::executor::Profile;
use awgm_mod_freevpn::module::run;
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev, exit};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

const READY_FD_PARSE: &str = r#"ready_fd=
prev=
for arg in "$@"; do
  if [ "$prev" = "--ready-fd" ]; then ready_fd=$arg; fi
  prev=$arg
done
[ -n "$ready_fd" ] || exit 2
"#;

struct H {
    d: TmpDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
}

struct Running {
    task: JoinHandle<u8>,
    stop: oneshot::Sender<()>,
}

impl Running {
    async fn stop(self) -> u8 {
        let _ = self.stop.send(());
        tokio::time::timeout(TEST_WAIT_TIMEOUT, self.task)
            .await
            .expect("таймаут остановки модуля")
            .unwrap()
    }
}

fn make_fifo(path: &Path) {
    let status = Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo");
    assert!(status.success(), "mkfifo failed");
}

fn install_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&bin_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let src = dir.join(format!("{name}.src"));
    let path = bin_dir.join(name);
    std::fs::write(&src, format!("#!/bin/sh\n{body}")).unwrap();
    let status = Command::new("install")
        .arg("-m755")
        .arg(&src)
        .arg(&path)
        .status()
        .expect("install -m755");
    assert!(status.success(), "install -m755 failed");
    let _ = std::fs::remove_file(&src);
    path
}

impl H {
    async fn new(name: &str) -> Self {
        let d = TmpDir::new(name);
        std::fs::create_dir(d.join("data")).unwrap();
        std::fs::create_dir(d.join("mod")).unwrap();
        std::fs::create_dir(d.join("run")).unwrap();
        std::fs::set_permissions(d.join("mod"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        fake.rule("GET", "/tunnels", 200, json!([]));
        let p = |s: &str| d.join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p("data/freevpn.json")),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        Self { d, fake, env }
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/freevpn.json")
    }

    fn sock(&self) -> PathBuf {
        self.d.join("m.sock")
    }

    fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |r| {
            let _ = tx.send(r.clone());
        });
        rx
    }

    fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(run(move |k| env.get(k).cloned(), async move {
            let _ = rx.await;
        }));
        Running { task, stop }
    }

    async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut m = self.spawn();
        tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
            tokio::select! {
                _ = ready.recv() => {}
                c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
            }
        })
        .await
        .expect("таймаут запуска модуля до POST /ready");
        m
    }

    async fn call(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .unwrap();
        tokio::spawn(conn);
        let req = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header(HEADER_CORE_VERSION, VERSION)
            .body(Full::new(Bytes::from(body.to_owned())))
            .unwrap();
        let resp = tx.send_request(req).await.unwrap();
        let status = resp.status().as_u16();
        let raw = resp.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&raw)
            .unwrap_or_else(|e| panic!("не JSON ({status}): {}: {e}", String::from_utf8_lossy(&raw)));
        (status, json)
    }

    async fn wait_state_invalidation(
        events: &mut mpsc::UnboundedReceiver<Recorded>,
        want_reason: &str,
    ) {
        let deadline = tokio::time::Instant::now() + TEST_WAIT_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let rec = tokio::time::timeout(remaining, events.recv())
                .await
                .unwrap_or_else(|_| panic!("таймаут ожидания invalidation {want_reason}"))
                .unwrap_or_else(|| panic!("канал /events закрыт при ожидании {want_reason}"));
            if rec.body["resource"] == RESOURCE_STATE && rec.body["reason"] == want_reason {
                return;
            }
        }
    }
}

// B64, B65, B66, B67, B68: сквозной HTTP-цикл Firefox VPN (отсутствие бинаря, 404 для чужих
// исполнителей, строгая валидация без утечки секрета, 413, 422 с сохранением кода причины,
// чистый env + --ready-fd 3 + allowlist info + инвалидация freevpn.state + 409 + stop).
#[tokio::test]
async fn firefox_http_lifecycle_validation_422_and_secret_redaction() {
    let h = H::new("fx-http-e2e").await;
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    H::wait_state_invalidation(&mut events, "ready").await;

    // Без bin/awgm-firefox: честный available=false и 503 без упоминания имени бинаря.
    let (st, eng) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(st, 200);
    assert_eq!(eng["firefox"]["available"], false);
    assert_eq!(eng["firefox"]["running"], false);

    let (st, body) = h
        .call(
            "POST",
            "/api/m/freevpn/engines/firefox/start",
            r#"{"oauth":"tok-valid-1"}"#,
        )
        .await;
    assert_eq!(st, 503);
    assert_eq!(body["code"], "freevpn.engine_unavailable");
    assert!(!body["message"].as_str().unwrap().contains("awgm-firefox"));

    // Неизвестные исполнители честно возвращают 404 freevpn.unknown_engine (вкл. пустое тело).
    for kind in ["proton", "psiphon"] {
        let (st, body) = h
            .call("POST", &format!("/api/m/freevpn/engines/{kind}/start"), "")
            .await;
        assert_eq!(st, 404, "{kind}");
        assert_eq!(body["code"], "freevpn.unknown_engine");
        let (st_put, body_put) = h
            .call("PUT", &format!("/api/m/freevpn/engines/{kind}/profile"), "")
            .await;
        assert_eq!(st_put, 404, "{kind}");
        assert_eq!(body_put["code"], "freevpn.unknown_engine");
    }

    // Устанавливаем фейковый bin/awgm-firefox, проверяющий argv/env/stdin и протокол --ready-fd.
    let argv_file = h.d.join("fx-argv.txt");
    let env_file = h.d.join("fx-env.txt");
    let stdin_file = h.d.join("fx-stdin.txt");
    install_script(
        &h.d.join("mod"),
        "awgm-firefox",
        &format!(
            "{READY_FD_PARSE}\
             printf '%s\\n' \"$*\" > \"{}\"\n\
             printf 'HOME=%s|RUN=%s|TMP=%s' \"${{HOME:-}}\" \"${{AWGM_RUN_DIR:-}}\" \"${{TMPDIR:-}}\" > \"{}\"\n\
             IFS= read -r cfg\n\
             printf '%s' \"$cfg\" > \"{}\"\n\
             case \"$cfg\" in\n\
               *tok-reject-oauth*)\n\
                 printf '{{\"error\":\"oauth_rejected\"}}\\n'\n\
                 eval \"exec $ready_fd>&-\"\n\
                 exit 1\n\
                 ;;\n\
               *tok-fail-refresh*)\n\
                 printf '{{\"error\":\"fxa_refresh_failed\"}}\\n'\n\
                 eval \"exec $ready_fd>&-\"\n\
                 exit 1\n\
                 ;;\n\
             esac\n\
             printf '{{\"ready\":true,\"info\":{{\"socks5_host\":\"127.0.0.1\",\"socks5_port\":10811,\"http_connect_host\":\"127.0.0.1\",\"http_connect_port\":10811,\"listen\":\"127.0.0.1:10811\",\"transport\":\"h2\",\"secret_leak\":\"DROP_ME\"}}}}\\n'\n\
             eval \"printf '1' >&$ready_fd\"\n\
             eval \"exec $ready_fd>&-\"\n\
             while IFS= read -r _l; do :; done\n",
            argv_file.display(),
            env_file.display(),
            stdin_file.display(),
        ),
    );

    let (st, eng) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(st, 200);
    assert_eq!(eng["firefox"]["available"], true);

    // Негативы валидации (400 freevpn.invalid_config + точный details.reason, без эха секрета).
    let secret_marker = "SECRET_TOKEN_NEVER_ECHO_999";
    for (payload, want_reason) in [
        (
            format!(r#"{{"listen":"0.0.0.0:1080","oauth":"{secret_marker}"}}"#),
            "listen_not_loopback",
        ),
        (
            format!(r#"{{"oauth":"{secret_marker}","profilePath":"/etc/passwd"}}"#),
            "invalid_config",
        ),
        (
            format!(r#"{{"no_activation":true,"oauth":{{"refresh_token":"{secret_marker}"}}}}"#),
            "invalid_oauth",
        ),
        (
            format!(r#"{{"oauth":"{secret_marker}","username":"u:1","password":"p"}}"#),
            "invalid_auth",
        ),
        (format!("not-json-{secret_marker}"), "invalid_json"),
    ] {
        let (st, body) = h
            .call("POST", "/api/m/freevpn/engines/firefox/start", &payload)
            .await;
        assert_eq!(st, 400, "payload={payload}");
        assert_eq!(body["code"], "freevpn.invalid_config");
        assert_eq!(body["details"]["reason"], want_reason);
        assert!(
            !body.to_string().contains(secret_marker),
            "секрет утёк в ответ 400: {body}"
        );
    }

    // Тело > 256 КиБ отклоняется 413 freevpn.config_too_large.
    let big = format!(r#"{{"oauth":"{}"}}"#, "a".repeat(270_000));
    let (st, body) = h
        .call("POST", "/api/m/freevpn/engines/firefox/start", &big)
        .await;
    assert_eq!(st, 413);
    assert_eq!(body["code"], "freevpn.config_too_large");

    // 422 от исполнителя: сохраняет точный код причины в details.reason и в GET /engines.
    let (st, body) = h
        .call(
            "POST",
            "/api/m/freevpn/engines/firefox/start",
            r#"{"oauth":{"access_token":"tok-reject-oauth","refresh_token":"ref-1"}}"#,
        )
        .await;
    assert_eq!(st, 422);
    assert_eq!(body["code"], "freevpn.engine_rejected");
    assert_eq!(body["details"]["reason"], "oauth_rejected");
    assert!(!body["message"].as_str().unwrap().contains("awgm-firefox"));
    H::wait_state_invalidation(&mut events, "engine_failed").await;
    let (_, eng) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng["firefox"]["error"], "oauth_rejected");

    // Успешный старт: --ready-fd 3, чистый env, фильтрация info, 409 на повторный старт, stop.
    let (st, info) = h
        .call(
            "POST",
            "/api/m/freevpn/engines/firefox/start",
            r#"{"listen":"127.0.0.1:0","transport":"h2","oauth":{"access_token":"tok-ok-1","refresh_token":"ref-ok-1"}}"#,
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(info["socks5_port"], 10811);
    assert_eq!(info["transport"], "h2");
    assert!(info.get("secret_leak").is_none());
    H::wait_state_invalidation(&mut events, "engine_started").await;

    assert_eq!(
        std::fs::read_to_string(&argv_file).unwrap().trim(),
        "--ready-fd 3"
    );
    let env_txt = std::fs::read_to_string(&env_file).unwrap();
    assert!(env_txt.starts_with("HOME=|RUN="), "HOME не должен передаваться: {env_txt}");
    assert!(env_txt.contains(&h.d.join("run").to_string_lossy().into_owned()));

    let (st, dup) = h
        .call(
            "POST",
            "/api/m/freevpn/engines/firefox/start",
            r#"{"oauth":"tok-ok-2"}"#,
        )
        .await;
    assert_eq!(st, 409);
    assert_eq!(dup["code"], "freevpn.engine_running");

    let (st, stopped) = h
        .call("POST", "/api/m/freevpn/engines/firefox/stop", "")
        .await;
    assert_eq!(st, 200);
    assert_eq!(stopped["running"], false);
    H::wait_state_invalidation(&mut events, "engine_stopped").await;

    let (_, eng) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng["firefox"]["running"], false);
    assert!(eng["firefox"]["error"].is_null());

    assert_eq!(m.stop().await, exit::OK);
}

// B68, B69, B70: сохранение профиля, откат при отказе обновления токенов, переключение enabled
// без повторной передачи секретов, восстановление с просроченным access_token+refresh_token,
// fail-closed для просроченного access_token без refresh, выживание операции при обрыве клиента.
#[tokio::test]
async fn firefox_profile_auth_refresh_rollback_restore_and_disconnect_survival() {
    let h = H::new("fx-profile-refresh").await;
    let count_file = h.d.join("fx-starts.count");
    let hold_start_fifo = h.d.join("hold-start.fifo");
    let entered_fifo = h.d.join("entered.fifo");
    make_fifo(&hold_start_fifo);
    make_fifo(&entered_fifo);
    let mut hold_rw = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&hold_start_fifo)
        .unwrap();
    let entered_rx = pipe::OpenOptions::new()
        .read_write(true)
        .open_receiver(&entered_fifo)
        .unwrap();

    install_script(
        &h.d.join("mod"),
        "awgm-firefox",
        &format!(
            "{READY_FD_PARSE}\
             printf 'x\\n' >> \"{}\"\n\
             IFS= read -r cfg\n\
             case \"$cfg\" in\n\
               *tok-bad-refresh*)\n\
                 printf '{{\"error\":\"fxa_refresh_failed\"}}\\n'\n\
                 eval \"exec $ready_fd>&-\"\n\
                 exit 1\n\
                 ;;\n\
               *tok-disconnect*)\n\
                 printf 'entered\\n' > \"{}\"\n\
                 IFS= read -r _go < \"{}\"\n\
                 port=10833\n\
                 ;;\n\
               *tok-ref-restore*)\n\
                 port=10822\n\
                 ;;\n\
               *)\n\
                 port=10811\n\
                 ;;\n\
             esac\n\
             printf '{{\"ready\":true,\"info\":{{\"socks5_host\":\"127.0.0.1\",\"socks5_port\":%s,\"http_connect_host\":\"127.0.0.1\",\"http_connect_port\":%s,\"listen\":\"127.0.0.1:%s\",\"transport\":\"h2\"}}}}\\n' \"$port\" \"$port\" \"$port\"\n\
             eval \"printf '1' >&$ready_fd\"\n\
             eval \"exec $ready_fd>&-\"\n\
             while IFS= read -r _l; do :; done\n",
            count_file.display(),
            entered_fifo.display(),
            hold_start_fifo.display(),
        ),
    );

    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    H::wait_state_invalidation(&mut events, "ready").await;

    // 1. Сохраняем и запускаем рабочий профиль.
    let (st, ok) = h
        .call(
            "PUT",
            "/api/m/freevpn/engines/firefox/profile",
            r#"{"enabled":true,"config":{"listen":"127.0.0.1:0","oauth":{"access_token":"tok-good-1","refresh_token":"ref-good-1"}}}"#,
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(ok["ok"], true);
    H::wait_state_invalidation(&mut events, "engine_profile_saved").await;

    // Секреты отсутствуют в GET /engines и GET /state.
    let (_, eng) = h.call("GET", "/api/m/freevpn/engines", "").await;
    let (_, state) = h.call("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(eng["firefox"]["running"], true);
    assert_eq!(eng["firefox"]["saved"], true);
    assert_eq!(eng["firefox"]["enabled"], true);
    assert_eq!(eng["firefox"]["info"]["socks5_port"], 10811);
    assert!(!eng.to_string().contains("tok-good-1"));
    assert!(!eng.to_string().contains("ref-good-1"));
    assert!(!state.to_string().contains("tok-good-1"));
    assert!(!state.to_string().contains("ref-good-1"));

    // 2. Попытка обновить профиль негодными токенами (422 fxa_refresh_failed):
    // диск не перезаписан, прежний живой процесс восстановлен на порту 10811.
    let (st, fail_body) = h
        .call(
            "PUT",
            "/api/m/freevpn/engines/firefox/profile",
            r#"{"enabled":true,"config":{"listen":"127.0.0.1:0","oauth":{"refresh_token":"tok-bad-refresh"}}}"#,
        )
        .await;
    assert_eq!(st, 422);
    assert_eq!(fail_body["code"], "freevpn.engine_rejected");
    assert_eq!(fail_body["details"]["reason"], "fxa_refresh_failed");
    H::wait_state_invalidation(&mut events, "engine_failed").await;

    let (_, eng_after_fail) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng_after_fail["firefox"]["running"], true);
    assert_eq!(eng_after_fail["firefox"]["info"]["socks5_port"], 10811);
    assert_eq!(eng_after_fail["firefox"]["error"], "fxa_refresh_failed");
    let disk_txt = std::fs::read_to_string(h.data()).unwrap();
    assert!(disk_txt.contains("tok-good-1"));
    assert!(!disk_txt.contains("tok-bad-refresh"));

    // 3. Выключение и повторное включение без повторной передачи config/секретов.
    let (st, _) = h
        .call("PUT", "/api/m/freevpn/engines/firefox/profile", r#"{"enabled":false}"#)
        .await;
    assert_eq!(st, 200);
    H::wait_state_invalidation(&mut events, "engine_profile_saved").await;
    let (_, eng_off) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng_off["firefox"]["running"], false);
    assert_eq!(eng_off["firefox"]["saved"], true);
    assert_eq!(eng_off["firefox"]["enabled"], false);

    let (st, _) = h
        .call("PUT", "/api/m/freevpn/engines/firefox/profile", r#"{"enabled":true}"#)
        .await;
    assert_eq!(st, 200);
    H::wait_state_invalidation(&mut events, "engine_profile_saved").await;
    let (_, eng_on) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng_on["firefox"]["running"], true);
    assert_eq!(eng_on["firefox"]["info"]["socks5_port"], 10811);

    // 4. Обрыв HTTP-соединения клиентом во время PUT /profile: операция в tokio::spawn
    // доходит до конца после разблокировки FIFO и сохраняет профиль на диск.
    {
        let mut raw = tokio::net::UnixStream::connect(h.sock()).await.unwrap();
        let payload = r#"{"enabled":true,"config":{"listen":"127.0.0.1:0","oauth":{"access_token":"tok-disconnect"}}}"#;
        let req = format!(
            "PUT /api/m/freevpn/engines/firefox/profile HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{HEADER_CORE_VERSION}: {VERSION}\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        );
        raw.write_all(req.as_bytes()).await.unwrap();
        raw.flush().await.unwrap();
        let mut entered_line = String::new();
        tokio::time::timeout(
            TEST_WAIT_TIMEOUT,
            TokioBufReader::new(entered_rx).read_line(&mut entered_line),
        )
        .await
        .expect("таймаут ожидания entered по FIFO")
        .unwrap();
        assert_eq!(entered_line.trim(), "entered");
        drop(raw);
    }
    hold_rw.write_all(b"go\n").unwrap();
    hold_rw.flush().unwrap();
    H::wait_state_invalidation(&mut events, "engine_profile_saved").await;
    let (_, eng_disc) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng_disc["firefox"]["running"], true);
    assert_eq!(eng_disc["firefox"]["info"]["socks5_port"], 10833);
    assert!(std::fs::read_to_string(h.data()).unwrap().contains("tok-disconnect"));

    // 5. Удаление профиля убирает engineProfiles с диска полностью.
    let (st, _) = h
        .call("DELETE", "/api/m/freevpn/engines/firefox/profile", "")
        .await;
    assert_eq!(st, 200);
    H::wait_state_invalidation(&mut events, "engine_profile_deleted").await;
    let disk_after_del = std::fs::read_to_string(h.data()).unwrap();
    assert!(!disk_after_del.contains("engineProfiles"));
    assert_eq!(m.stop().await, exit::OK);

    // 6. Перезапуск модуля с просроченным access_token + refresh_token: restore() запускает
    // исполнитель для однократного штатного refresh при старте.
    let mut d_refresh = ModuleData::default();
    d_refresh.engine_profiles.insert(
        "firefox".to_owned(),
        Profile {
            enabled: true,
            config: Some(json!({
                "listen": "127.0.0.1:0",
                "oauth": {
                    "access_token": "tok-expired-1",
                    "refresh_token": "tok-ref-restore",
                    "expires_at_unix": 10
                }
            })),
        },
    );
    std::fs::write(h.data(), serde_json::to_vec_pretty(&d_refresh).unwrap()).unwrap();
    let mut events2 = h.hits("POST", "/events");
    let m2 = h.started().await;
    H::wait_state_invalidation(&mut events2, "engine_restored").await;
    let (_, eng_restored) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng_restored["firefox"]["running"], true);
    assert_eq!(eng_restored["firefox"]["info"]["socks5_port"], 10822);
    assert!(eng_restored["firefox"]["error"].is_null());
    assert_eq!(m2.stop().await, exit::OK);

    // 7. Перезапуск модуля с просроченным access_token БЕЗ refresh/session:
    // restore() отклоняет профиль fail-closed (invalid_oauth) без запуска исполнителя.
    let _ = std::fs::remove_file(&count_file);
    let mut d_expired = ModuleData::default();
    d_expired.engine_profiles.insert(
        "firefox".to_owned(),
        Profile {
            enabled: true,
            config: Some(json!({
                "listen": "127.0.0.1:0",
                "oauth": {
                    "access_token": "tok-expired-only",
                    "expires_at_unix": 10
                }
            })),
        },
    );
    std::fs::write(h.data(), serde_json::to_vec_pretty(&d_expired).unwrap()).unwrap();
    let mut events3 = h.hits("POST", "/events");
    let m3 = h.started().await;
    H::wait_state_invalidation(&mut events3, "engine_failed").await;
    let (_, eng_exp) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng_exp["firefox"]["running"], false);
    assert_eq!(eng_exp["firefox"]["error"], "invalid_oauth");
    assert!(
        !count_file.exists(),
        "просроченный access_token без refresh не должен запускать исполнитель"
    );
    assert_eq!(m3.stop().await, exit::OK);
}

// B65, B71: штатная раскладка ядра `<modules>/freevpn/<VERSION>/bin/awgm-firefox` + `current -> <VERSION>`,
// фиксация корня и отказ при перенаправлении `current` на другую версию.
#[tokio::test]
async fn firefox_current_symlink_layout_redirection_guard_and_clean_shutdown() {
    let mut h = H::new("fx-current-layout").await;
    let home = h.d.join("modules/freevpn");
    let v1 = home.join(VERSION);
    let v2 = home.join("9.9.9");
    std::fs::create_dir_all(&v1).unwrap();
    std::fs::create_dir_all(&v2).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pinned_env_dump = h.d.join("pinned-mod-dir.txt");
    let body = format!(
        "{READY_FD_PARSE}\
         IFS= read -r _cfg\n\
         printf '%s' \"$AWGM_MODULE_DIR\" > \"{}\"\n\
         printf '{{\"ready\":true,\"info\":{{\"socks5_host\":\"127.0.0.1\",\"socks5_port\":10844,\"http_connect_host\":\"127.0.0.1\",\"http_connect_port\":10844,\"listen\":\"127.0.0.1:10844\",\"transport\":\"h2\"}}}}\\n'\n\
         eval \"printf '1' >&$ready_fd\"\n\
         eval \"exec $ready_fd>&-\"\n\
         while IFS= read -r _l; do :; done\n",
        pinned_env_dump.display(),
    );
    install_script(&v1, "awgm-firefox", &body);
    install_script(&v2, "awgm-firefox", &body);

    let current = home.join("current");
    symlink(VERSION, &current).unwrap();
    h.env
        .insert(ev::MODULE_DIR, current.to_string_lossy().into_owned());

    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    H::wait_state_invalidation(&mut events, "ready").await;

    let (st, eng) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(st, 200);
    assert_eq!(eng["firefox"]["available"], true);

    let (st, info) = h
        .call(
            "POST",
            "/api/m/freevpn/engines/firefox/start",
            r#"{"oauth":"tok-current-1"}"#,
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(info["socks5_port"], 10844);
    assert_eq!(
        std::fs::read_to_string(&pinned_env_dump).unwrap(),
        v1.to_string_lossy()
    );

    let (st, _) = h
        .call("POST", "/api/m/freevpn/engines/firefox/stop", "")
        .await;
    assert_eq!(st, 200);

    // Перенаправление `current -> 9.9.9` после фиксации немедленно блокирует запуск.
    std::fs::remove_file(&current).unwrap();
    symlink("9.9.9", &current).unwrap();
    let (_, eng_redir) = h.call("GET", "/api/m/freevpn/engines", "").await;
    assert_eq!(eng_redir["firefox"]["available"], false);
    let (st, err) = h
        .call(
            "POST",
            "/api/m/freevpn/engines/firefox/start",
            r#"{"oauth":"tok-current-2"}"#,
        )
        .await;
    assert_eq!(st, 503);
    assert_eq!(err["code"], "freevpn.engine_unavailable");

    assert_eq!(m.stop().await, exit::OK);
}
