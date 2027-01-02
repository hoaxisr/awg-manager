use super::*;

/// nativewg создан и поднят через API: `link` на `Wireguard2`, фейк видел `up:true`.
fn native_up(name: &str) -> (TmpDir, Fake, Serve, String) {
    let (d, f) = (TmpDir::new(name), Fake::start());
    let root = sys_root(&d, Some(&components("5.02.C.2.0-1")));
    let s = Serve::start(&d, &root, f.addr);
    let id = s.ok(&["POST", "/api/tunnels", &create_body("nativewg")])["id"].as_str().unwrap().to_owned();
    // Импорт принят — NDMS шлёт хук `ifcreated` с именем ядра.
    wait_for(&s, "импорт", || f.writes().iter().any(|c| c["interface"]["wireguard"].get("import").is_some()));
    let hook = |line: &[u8]| {
        std::fs::OpenOptions::new().append(true).open(root.join("var/run/awgm-core/hooks/ndm-hooks")).unwrap().write_all(line).unwrap()
    };
    hook(b"type=ifcreated&id=Wireguard2&system_name=nwg2&layer=&level=&address=&t=0.00\n");
    wait_for(&s, "link", || s.get(&id)["link"]["ndms"] == "Wireguard2");
    s.ok(&["POST", &format!("/api/tunnels/{id}/start")]);
    wait_for(&s, "up", || f.writes().iter().any(|c| c.to_string().contains(r#""up":true"#)));
    // Своя запись карту не грязнит (П1): уровень приносит хук, как от NDMS.
    hook(b"type=iflayerchanged&id=Wireguard2&system_name=nwg2&layer=conf&level=running&address=&t=0.00\n");
    wait_for(&s, "starting", || s.get(&id)["state"] == "starting");
    (d, f, s, id)
}

#[test]
fn serve_native_lifecycle_against_fake_ndms() {
    let (d, _f, s, id) = native_up("native");
    let v = s.get(&id);
    assert_eq!((v["link"]["ndms"].as_str(), v["link"]["kernel"].as_str()), (Some("Wireguard2"), Some("nwg2")), "{v}");
    assert_eq!(v["state"], "starting", "{v}");
    let disk: Value = serde_json::from_slice(&std::fs::read(d.join("data/core.json")).unwrap()).unwrap();
    assert_eq!(disk["tunnels"][&id]["enabled"], true, "{disk}");
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
}

// B18, Q2 установщика: список компонентов пришёл с сервера на старте, подъём WAN — повод ещё раз; архив не скачался —
// каждая попытка оставляет одну строку `E`. Мутации: установщику отдан не тот список или не тот повод → строк
// нет, красный по предохранителю.
#[test]
fn serve_updates_modules_on_start_and_wan_up() {
    let (d, f) = (TmpDir::new("modupd"), Fake::start());
    f.list.lock().unwrap()["PPPoE0"]["summary"]["layer"]["ipv4"] = json!("pending");
    let root = sys_root(&d, None);
    let home = root.join("opt/lib/awgm/modules/aa");
    let old = home.join("0.9");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("manifest.json"), "{}").unwrap();
    std::os::unix::fs::symlink("0.9", home.join("current")).unwrap();
    let ar = json!({"url": "https://127.0.0.1:1/a", "size": 1, "unpackedSize": 1, "sha256": "0".repeat(64)});
    let text = json!({"ru": "А", "en": "A"});
    let c = json!({"modules": [
        {"name": "aa", "version": awgm_proto::VERSION, "contract": awgm_proto::CONTRACT, "routes": [], "title": text, "description": text, "group": "system", "requires": [], "archives": {std::env::consts::ARCH: ar}}
    ]});
    d.file("list", format!("{}\n{c}", json!({"status": 200, "headers": {}})));
    let fetch = format!("if [ \"$1\" = module ]; then echo сеть >&2; exit 10; fi\nread -r q\ncase $q in *components-1.json*) cat '{}' ;; *) exit 10 ;; esac", d.join("list").display());
    let s = Serve::of(Command::new(d.core_with_fetch(env!("CARGO_BIN_EXE_awgm-core"), &fetch)), &d, &root, f.addr);
    let tries = |l: &[String]| l.iter().filter(|l| l.starts_with("E модуль aa: обновление: ")).count();
    wait_for(&s, "попытка старта", || tries(&s.lines.lock().unwrap()) == 1);
    let up = b"type=iflayerchanged&id=PPPoE0&system_name=ppp0&layer=ipv4&level=running&address=&t=0.00\n";
    std::fs::OpenOptions::new().append(true).open(root.join("var/run/awgm-core/hooks/ndm-hooks")).unwrap().write_all(up).unwrap();
    wait_for(&s, "попытка по подъёму WAN", || tries(&s.lines.lock().unwrap()) == 2);
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
    assert_eq!(tries(&lines), 2, "{lines:#?}");
}

// B23. Мутация: `Tunnels::shutdown` шлёт задачам остановку → `up:false` у фейка, красный.
#[test]
fn serve_shutdown_keeps_running_tunnel() {
    let (_d, f, s, _id) = native_up("native-term");
    let before = f.writes().len();
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
    let after = f.writes().split_off(before);
    let touched: Vec<&Value> =
        after.iter().filter(|c| c.to_string().contains(r#""up":false"#) || c.to_string().contains(r#""no":true"#)).collect();
    assert!(touched.is_empty(), "{touched:?}");
}
