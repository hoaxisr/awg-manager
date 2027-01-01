//! Подставной движок, состояние и туннели.

use super::*;

pub(super) fn sample_account(id: &str, seed: [u8; 32]) -> WarpAccount {
    sample_acct(id, &format!("tok-{id}"), seed)
}

pub(super) const KILL_GRACE: Duration = Duration::from_millis(150);

pub(super) fn save(d: &TmpDir, data: &ModuleData) {
    write_data(&d.join("data/freevpn.json"), data);
}

pub(super) fn saved(d: &TmpDir) -> ModuleData {
    read_data(&d.join("data/freevpn.json"))
}

/// Скрипт вместо `awgm-warpscout`.
pub(super) fn engine(d: &TmpDir, script: &str) {
    executable(&d.join("mod/bin/awgm-warpscout"), script);
}

/// Скан, который сразу находит один адрес.
pub(super) fn one_hit(endpoint: &str, handshake: u32, ping: u32) -> String {
    let hit = json!({
        "type": "hit", "endpoint": endpoint, "handshake_ms": handshake, "ping_ms": ping,
        "colo": "HEL", "loc": "FI", "warp": "on", "tg_ok": true,
    });
    format!(
        r#"#!/bin/sh
cat >/dev/null
echo '{{"type":"start","total":1}}'
echo '{hit}'
echo '{{"type":"done","scanned":1,"hits":1,"elapsed_ms":10}}'
"#
    )
}

/// Состояние модуля над каталогом: данные — `data/freevpn.json`, ядро — `c.sock`, движок — `mod`.
pub(super) fn state_in(d: &TmpDir, fetch: Option<PathBuf>, kill_grace: Duration) -> St {
    St::with_runtime(
        awgm_store::load::<ModuleData>(d.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {}).unwrap(),
        Core::new(d.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(fetch, None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(d.join("mod"), kill_grace),
    )
}

/// Данные с одним своим туннелем на основном аккаунте.
pub(super) fn with_tunnel(id: &str, primary: WarpAccount) -> ModuleData {
    ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![awgm_mod_freevpn::warp::TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: id.into(),
            account: primary,
        }],
        owned: vec![id.into()],
        ..ModuleData::default()
    }
}

/// Данные с основным аккаунтом WARP+.
pub(super) fn licensed(id: &str, seed: u8, license: &str) -> ModuleData {
    let mut primary = sample_account(id, [seed; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = license.to_owned();
    ModuleData { schema: DATA_SCHEMA_VERSION, account: Some(primary), ..ModuleData::default() }
}

/// Тела событий модуля ядру.
pub(super) fn events(fake: &FakeCore) -> mpsc::UnboundedReceiver<Value> {
    let (tx, rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = tx.send(r.body.clone());
    });
    rx
}

/// Свой туннель в ответе ядра.
pub(super) fn own_tunnel(id: &str, key: &str) -> Value {
    let mut t = core_tunnel();
    t["id"] = json!(id);
    t["defaultRoute"] = json!(false);
    t["createdBy"] = json!("freevpn");
    t["publicKey"] = json!(key);
    t["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    t
}

pub(super) async fn start_get_warp(st: &St, endpoint: &str, reuse_account: Option<bool>, salt: u64, now: i64) {
    let req = GetWarpRequest { endpoints: vec![endpoint.into()], reuse_account, ..GetWarpRequest::default() };
    st.scanner().start_get_warp(st.clone(), req, salt, now).await.unwrap();
}

/// Конец второго запуска; `get_warp_finished` первого, отменённого, пропускается.
pub(super) async fn second_run_finished(st: &St, ev_rx: &mut mpsc::UnboundedReceiver<Value>) {
    soon(async {
        loop {
            wait_get_warp_finished(ev_rx).await;
            let now = st.scanner().get_warp_status();
            if now.run_id == 2 && !now.running {
                break;
            }
        }
    })
    .await;
}

/// `awgm-fetch`, у которого первая регистрация ждёт `go`. К именам ответа приписан номер регистрации.
pub(super) struct GatedReg {
    pub(super) script: PathBuf,
    pub(super) log: PathBuf,
    regs: PathBuf,
    entered: std::fs::File,
    go: std::fs::File,
}

impl GatedReg {
    /// `first`, `next` — начала `id` и `token` в ответе на первую и на следующие регистрации.
    pub(super) fn new(d: &TmpDir, first: (&str, &str), next: (&str, &str)) -> Self {
        let (in_fifo, entered) = d.pipe("reg-in.fifo");
        let (go_fifo, go) = d.pipe("reg-go.fifo");
        let (script, log, regs) = (d.join("reg-fetch.sh"), d.join("reg-fetch.jsonl"), d.join("reg-count.txt"));
        executable(
            &script,
            &format!(
                r#"#!/bin/sh
read -r line
printf '%s\n' "$line" >> '{log}'
case "$line" in
  *'"method":"POST"'*)
    c=$(cat '{regs}' 2>/dev/null || echo 0)
    c=$((c+1))
    echo "$c" > '{regs}'
    id='{next_id}' token='{next_token}'
    if [ "$c" -eq 1 ]; then
      printf 'IN\n' > '{in_fifo}'
      read -r _go < '{go_fifo}'
      id='{first_id}' token='{first_token}'
    fi
    printf '{{"status":200,"headers":{{}}}}\n{{"id":"%s","token":"%s","warp_enabled":true,"account":{{"account_type":"free","warp_plus":false}},"config":{{"client_id":"AQID","peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}],"interface":{{"addresses":{{"v4":"172.16.0.2","v6":"2606:4700:110::2"}}}}}}}}\n' "$id-$c" "$token-$c"
    ;;
  *'"method":"DELETE"'*)
    printf '{{"status":204,"headers":{{}}}}\n'
    ;;
esac
"#,
                log = log.display(),
                regs = regs.display(),
                in_fifo = in_fifo.display(),
                go_fifo = go_fifo.display(),
                first_id = first.0,
                first_token = first.1,
                next_id = next.0,
                next_token = next.1,
            ),
        );
        Self { script, log, regs, entered, go }
    }

    /// Первая регистрация началась.
    pub(super) async fn entered(&self) {
        let pipe = self.entered.try_clone().unwrap();
        assert_eq!(pipe_line(pipe).await, "IN");
    }

    pub(super) fn go(&self) {
        (&self.go).write_all(b"GO\n").unwrap();
    }

    /// Сколько было регистраций.
    pub(super) fn count(&self) -> u32 {
        std::fs::read_to_string(&self.regs).unwrap().trim().parse().unwrap()
    }
}

pub(super) fn sample_tunnel(
    id: &str,
    name: &str,
    iface: &str,
    local_public_key: &str,
    running: bool,
    default_route: bool,
    protected: bool,
) -> TunnelRef {
    TunnelRef {
        mode: TargetMode::Kernel,
        id: id.to_owned(),
        name: name.to_owned(),
        iface: iface.to_owned(),
        endpoint: "162.159.192.10:2408".to_owned(),
        colo: String::new(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: local_public_key.to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        owned: !protected,
        adopted: false,
        running,
        state: if running {
            TunnelState::Running
        } else {
            TunnelState::Stopped
        },
        reason: None,
        stale: false,
        default_route,
        protected,
        protect_reason: if protected {
            "чужой".to_owned()
        } else {
            String::new()
        },
    }
}

pub(super) async fn make_runtime_state(
    name: &str,
    data: ModuleData,
    warpscout_script: Option<&str>,
    kill_grace: Duration,
) -> (TmpDir, FakeCore, St) {
    let d = TmpDir::new(name);
    std::fs::create_dir(d.join("data")).unwrap();
    save(&d, &data);
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    if let Some(script) = warpscout_script {
        engine(&d, script);
    }
    let st = state_in(&d, None, kill_grace);
    (d, fake, st)
}

/// Каталог с `data/` и подставное ядро без туннелей на `c.sock`.
pub(super) async fn empty_core(name: &str) -> (TmpDir, FakeCore) {
    let d = TmpDir::new(name);
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    (d, fake)
}

/// Скан в стадии работы движка.
pub(super) fn running_scan(public_key: &str) -> (ScanCoordinator, u64) {
    let mut coord = ScanCoordinator::new();
    let run_id = coord.begin_preparing(100);
    assert!(coord.activate_prepared(run_id, public_key.to_owned()));
    (coord, run_id)
}

/// Мусор, который `find-junk` берёт из соли.
pub(super) fn find_junk_of(salt: u64) -> (u16, u16, u16) {
    let (c, _) = generate_find_junk_candidate("none", &AwgParams::default(), salt).unwrap();
    (c.jc, c.jmin, c.jmax)
}

/// Соль попытки `n` серии с солью `salt`.
pub(super) fn attempt_salt(salt: u64, n: u64) -> u64 {
    salt.wrapping_add(n * 0x9e37_79b9)
}

/// Серия `find-junk` на движке без находок: итоговое состояние и `stdin` каждой попытки.
pub(super) async fn find_junk_run(
    name: &str,
    i1_profile: &str,
    max_attempts: u32,
    salt: u64,
) -> (FindJunkStatus, Vec<Value>) {
    let (d, fake, st) = make_runtime_state(
        name,
        ModuleData {
            account: Some(sample_account("fj2", [78u8; 32])),
            ..ModuleData::default()
        },
        Some("#!/bin/sh\ncat >> \"$(dirname \"$0\")/stdin.log\"\necho >> \"$(dirname \"$0\")/stdin.log\"\nprintf '{\"type\":\"done\",\"scanned\":15}\\n'\n"),
        KILL_GRACE,
    )
    .await;
    let mut ev_rx = events(&fake);
    let req = FindJunkRequest {
        i1_profile: i1_profile.to_owned(),
        max_attempts,
        per_subnet: 1,
        ..FindJunkRequest::default()
    };
    st.scanner().start_find_junk(st.clone(), req, salt, 4000).await.unwrap();
    soon(async { while ev_rx.recv().await.unwrap()["reason"] != "find_junk_finished" {} }).await;
    let stdin = std::fs::read_to_string(d.join("mod/bin/stdin.log"))
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (st.scanner().find_junk_status(), stdin)
}
