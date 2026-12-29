//! Полный путь загрузки: показ, подтверждение, права и соседство с загрузкой по ссылке.

use super::*;

// Полный путь по реальному HTTP/1.1: загрузка валидного `.tar.zst` (`x-*`) → preview (`pending`) →
// confirm с реальным SHA → проверка установленных файлов на диске, повторная загрузка (`same`) и
// отказ автообновления без URL (`relink`).
#[tokio::test]
async fn probe_file_http_e2e_preview_confirm_and_installed_files() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, sum) = build_pkg(&x.d, "x-local", "0.4.1", |m, src| {
        m.capabilities = vec![awgm_proto::manifest::Capability::NdmsWrite];
        std::fs::create_dir_all(src.join("assets")).unwrap();
        std::fs::write(src.join("assets/hello.txt"), "привет из пакета").unwrap();
    });
    let (addr, cookie, conns, accept) = start_http(&x);
    let origin = format!("http://{addr}");
    let auth = [("Origin", origin.as_str()), ("Cookie", cookie.as_str())];

    let upload_hdrs = [("Origin", origin.as_str()), ("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")];
    assert_eq!(http_req(addr, "POST", "/api/modules/probe-file", &upload_hdrs, &archive).await, (202, Value::Null));
    x.finished().await;

    // Preview: настоящий SHA, без `source` и `installedSource`, временный `.upload` уже удалён.
    let (s, cat) = http_req(addr, "GET", "/api/modules/catalog", &auth, b"").await;
    assert_eq!(s, 200);
    let p = &cat["pending"];
    assert_eq!((&p["name"], &p["version"], &p["sha256"], &p["same"]), (&json!("x-local"), &json!("0.4.1"), &json!(sum), &json!(false)), "{p}");
    assert_eq!((p.get("source"), p.get("installedSource")), (None, None), "{p}");
    assert_eq!(p["size"], json!(archive.len() as u64));
    assert!(!has_uploads(&x) && x.has("mods/.staging/tree/manifest.json"));
    assert_eq!(http_req(addr, "GET", "/api/modules", &auth, b"").await, (200, json!([])));

    // Чужой SHA — 409; верный SHA — 202 и реальная установка файлов.
    let bad_sha = json!({"sha256": sha('f')}).to_string();
    let (s, v) = http_req(addr, "POST", "/api/modules/confirm", &auth, bad_sha.as_bytes()).await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");

    let ok_sha = json!({"sha256": sum}).to_string();
    assert_eq!(http_req(addr, "POST", "/api/modules/confirm", &auth, ok_sha.as_bytes()).await, (202, Value::Null));
    x.finished().await;

    assert_eq!(x.link("x-local").as_deref(), Some("0.4.1"));
    assert_eq!(x.ls("mods"), ["x-local"]);
    assert_eq!(x.ls("mods/x-local"), ["0.4.1", "current"]);
    let installed = x.d.join("mods/x-local/0.4.1");
    assert_eq!(std::fs::read_to_string(installed.join("assets/hello.txt")).unwrap(), "привет из пакета");
    assert_eq!(std::fs::read(installed.join("awgm-mod")).unwrap(), std::fs::read("/bin/true").unwrap());
    let mode = |f: &str| installed.join(f).metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode("awgm-mod"), mode("origin.json")), (0o755, 0o600));
    let origin_json: Value = serde_json::from_slice(&std::fs::read(installed.join("origin.json")).unwrap()).unwrap();
    assert_eq!(origin_json, json!({"sha256": sum}));
    assert!(!x.has("mods/.staging") && !has_uploads(&x));

    let (s, mods) = http_req(addr, "GET", "/api/modules", &auth, b"").await;
    assert_eq!((s, &mods[0]["name"], &mods[0]["source"], &mods[0]["version"]), (200, &json!("x-local"), &json!("thirdParty"), &json!("0.4.1")));

    // Повторная загрузка того же архива распознаётся как `same: true`, confirm → 409.
    assert_eq!(http_req(addr, "POST", "/api/modules/probe-file", &upload_hdrs, &archive).await, (202, Value::Null));
    x.finished().await;
    let (_, cat) = http_req(addr, "GET", "/api/modules/catalog", &auth, b"").await;
    assert_eq!((&cat["pending"]["same"], &cat["pending"]["installed"], cat["pending"].get("installedSource")), (&json!(true), &json!("0.4.1"), None));
    let (s, v) = http_req(addr, "POST", "/api/modules/confirm", &auth, ok_sha.as_bytes()).await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    assert_eq!(http_req(addr, "DELETE", "/api/modules/pending", &auth, b"").await, (204, Value::Null));

    // Ссылки для обновления нет: каталог говорит это заранее, а «Обновить» отвечает `relink`.
    let (_, cat) = http_req(addr, "GET", "/api/modules/catalog", &auth, b"").await;
    assert_eq!(cat["installed"]["x-local"]["relink"], json!(true), "{cat}");
    let (s, v) = http_req(addr, "POST", "/api/modules/x-local/install", &auth, b"").await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &json!({"relink": true})), "{v}");

    accept.abort();
    conns.drain().await;
    x.fin().await;
}

// Права доступа `POST /api/modules/probe-file` совпадают с `POST /api/modules/probe`.
#[tokio::test]
async fn probe_file_access_control_matches_probe() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, _) = build_pkg(&x.d, "x-acl", "1.0.0", |_, _| {});
    let (addr, cookie, conns, accept) = start_http(&x);
    let origin = format!("http://{addr}");

    // Без входа → 401 на обе ручки.
    for (path, ct, body) in [("/api/modules/probe", "application/json", br#"{"url":"https://h/a"}"#.as_slice()), ("/api/modules/probe-file", "application/octet-stream", archive.as_slice())] {
        let (s, v) = http_req(addr, "POST", path, &[("Origin", origin.as_str()), ("Content-Type", ct)], body).await;
        assert_eq!((s, &v["code"]), (401, &json!("auth_required")), "{path}: {v}");
    }
    // С cookie, но без Origin или с чужим Origin → 403.
    let (s, v) = http_req(addr, "POST", "/api/modules/probe-file", &[("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")], &archive).await;
    assert_eq!((s, &v["code"], &v["details"]["reason"]), (403, &json!("forbidden"), &json!("no_origin")), "{v}");
    let (s, v) = http_req(addr, "POST", "/api/modules/probe-file", &[("Origin", "http://evil.example"), ("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")], &archive).await;
    assert_eq!((s, &v["code"], &v["details"]["reason"]), (403, &json!("forbidden"), &json!("cross_site")), "{v}");

    // По ключу API без Origin → 202.
    let key = x.access.issue_key().await.unwrap();
    let bearer = format!("Bearer {key}");
    assert_eq!(
        http_req(addr, "POST", "/api/modules/probe-file", &[("Authorization", bearer.as_str()), ("Content-Type", "application/octet-stream")], &archive).await,
        (202, Value::Null)
    );
    x.finished().await;
    assert_eq!(x.pending(), Some(("x-acl".into(), "1.0.0".into())));

    accept.abort();
    conns.drain().await;
    x.fin().await;
}

// Регрессия штатного URL `probe` и его сосуществование с `probe-file`.
#[tokio::test]
async fn probe_file_keeps_url_probe_working() {
    let mut x = ix(|_| Vec::new()).await;
    let (archive, file_sha) = build_pkg(&x.d, "x-file", "0.2.0", |_, _| {});

    // 1. Штатный URL `probe` сохраняет `source` (без query/fragment) и `origin.json` с `url`.
    probe_url_ok(&mut x, "x-foo", "0.4.1", 'a').await;
    let c = x.catalog().await;
    assert_eq!((&c["pending"]["name"], &c["pending"]["source"], &c["pending"]["sha256"]), (&json!("x-foo"), &json!("https://h/p/a.tar.zst"), &json!(sha('a'))));

    // 2. Локальный `probe-file` замещает ожидающий URL `pending`.
    x.fetch(REAL_FILE_FETCH);
    upload_and_expect_pending(&mut x, archive, "x-file", "0.2.0").await;
    let c = x.catalog().await;
    assert_eq!((&c["pending"]["name"], &c["pending"]["sha256"], c["pending"].get("source")), (&json!("x-file"), &json!(file_sha), None));

    // 3. Обратно: URL `probe` замещает локальный `pending` и штатно устанавливается с `origin.url`.
    probe_url_ok(&mut x, "x-foo", "0.4.1", 'a').await;
    assert_eq!(x.confirm("x-foo", 'a').await, None);
    assert_eq!(x.origin(), json!({"url": URL, "sha256": sha('a')}));
    // Есть ссылка — поля `relink` нет.
    let c = x.catalog().await;
    assert!(c["installed"]["x-foo"]["diskBytes"].is_u64() && c["installed"]["x-foo"].get("relink").is_none(), "{c}");
    x.fin().await;
}
