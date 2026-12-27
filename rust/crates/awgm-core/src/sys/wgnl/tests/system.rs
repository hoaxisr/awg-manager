//! Счётчики из sysfs, запуск процессов, живой сокет и фейк.

use super::*;

#[test]
fn rci_b16_iface_bytes_from_sysfs() {
    let d = TmpDir::new("wgnl");
    std::fs::create_dir_all(d.join("opkgtun0/statistics")).unwrap();
    std::fs::write(d.join("opkgtun0/statistics/rx_bytes"), "123\n").unwrap();
    std::fs::write(d.join("opkgtun0/statistics/tx_bytes"), "456\n").unwrap();
    assert_eq!(iface_bytes(&d, "opkgtun0"), Some((123, 456)));
    assert_eq!(iface_bytes(&d, "opkgtun1"), None);
    std::fs::remove_file(d.join("opkgtun0/statistics/tx_bytes")).unwrap();
    assert_eq!(iface_bytes(&d, "opkgtun0"), None);
}

const COUNTER_ARGS: [&str; 5] = ["\"show\"", "\"dump\"", "\"showconf\"", "\"latest-handshakes\"", "\"transfer\""];

fn word_at(code: &str, at: usize, w: &str) -> bool {
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let b = code.as_bytes();
    (at == 0 || !ident(b[at - 1])) && b.get(at + w.len()).is_none_or(|&c| !ident(c))
}

/// Строки с вызовом `awg`/`wg` (имя константы или путь) с аргументом-счётчиком в окне ±3 строки.
fn counter_exec(code: &str) -> Vec<String> {
    let lines: Vec<&str> = code.lines().collect();
    let paths = [format!("\"{}\"", exec::AWG), format!("\"{}\"", exec::WG)];
    let names = |l: &str| {
        ["AWG", "WG"].iter().any(|w| l.match_indices(w).any(|(at, _)| word_at(l, at, w))) || paths.iter().any(|p| l.contains(p.as_str()))
    };
    let mut hits = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if !names(l) {
            continue;
        }
        let win = lines[i.saturating_sub(3)..(i + 4).min(lines.len())].join("\n");
        if COUNTER_ARGS.iter().any(|a| win.contains(a)) {
            hits.push(l.trim().to_owned());
        }
    }
    hits
}

// B16: счётчики и рукопожатие — только netlink и sysfs, процесс `wg/awg show` не запускается.
#[test]
fn rci_b16_no_exec_for_counters() {
    assert_eq!(counter_exec("Cmd {\n    program: AWG,\n    args: vec![\"show\".into()],\n}").len(), 1);
    assert_eq!(counter_exec("Cmd { program: exec::WG, args: vec![dev, \"transfer\".into()] }").len(), 1);
    assert_eq!(counter_exec(&format!("let p = \"{}\";\nargs: vec![\"dump\".into()]", exec::AWG)).len(), 1);
    assert!(counter_exec("Cmd { program: AWG, args: vec![\"setconf\".into()] }").is_empty());
    assert!(counter_exec("const AWGM: &str = \"show\";").is_empty());
    let mut bad = Vec::new();
    for (rel, code) in prod_sources() {
        bad.extend(counter_exec(&code).into_iter().map(|l| format!("{rel}: {l}")));
        if rel.ends_with("wgnl.rs") {
            assert!(
                !code.match_indices("exec").any(|(at, _)| word_at(&code, at, "exec")) && !code.contains("process::"),
                "sys/wgnl.rs запускает процессы"
            );
        }
    }
    assert!(bad.is_empty(), "счётчики через exec (B16): {bad:?}");
}

// Живой сокет хоста: amneziawg тут не загружен (или нет прав на устройство) —
// ответ ядра разобран, а не сбой сокета или разбора.
#[test]
fn rci_b16_socket_cloexec_and_live_roundtrip() {
    let s = match Sock::open() {
        Ok(s) => s,
        // Песочница без netlink (seccomp, контейнер): проверять нечего — тест пропускается.
        Err(e) if matches!(e.raw_os_error(), Some(libc::EAFNOSUPPORT | libc::EPERM)) => return,
        Err(e) => panic!("{e}"),
    };
    // SAFETY: fd открыт и принадлежит `s`; F_GETFD не принимает указателей.
    let fl = unsafe { libc::fcntl(s.0.as_raw_fd(), libc::F_GETFD) };
    assert!(fl >= 0 && fl & libc::FD_CLOEXEC != 0, "{fl}");
    // Запрос семейства собран верно: ядро находит само nlctrl.
    s.send(&request(GENL_ID_CTRL, NLM_F_REQUEST, CTRL_CMD_GETFAMILY, CTRL_ATTR_FAMILY_NAME, "nlctrl").unwrap()).unwrap();
    assert_eq!(parse_family(&s.recv().unwrap(), HOST).unwrap(), GENL_ID_CTRL);
    // Дамп всех семейств — несколько сообщений до NLMSG_DONE; пиров в нём нет.
    // Без атрибута: пустой атрибут типа 0 ядро отвергает (EINVAL).
    let mut dump = request(GENL_ID_CTRL, NLM_F_REQUEST | NLM_F_DUMP, CTRL_CMD_GETFAMILY, CTRL_ATTR_FAMILY_NAME, "").unwrap();
    dump.truncate(NLMSG_HDRLEN + GENL_HDRLEN);
    dump[..4].copy_from_slice(&((NLMSG_HDRLEN + GENL_HDRLEN) as u32).to_ne_bytes());
    s.send(&dump).unwrap();
    let all = s.recv_dump().unwrap();
    assert!(all.len() > 1000, "{}", all.len());
    assert_eq!(parse_dump(&all).unwrap(), vec![]);
    match Netlink.peers(Family::Amneziawg, "awgmnodev0") {
        Err(WgError::NoFamily | WgError::NoDevice) => {}
        Err(WgError::Io(e)) if e.raw_os_error() == Some(libc::EPERM) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn rci_b16_fake_answers_by_device() {
    let f = FakeWg::default();
    f.set("nwg1", want_two());
    assert_eq!(f.peers(Family::Wireguard, "nwg1").unwrap(), want_two());
    assert!(matches!(f.peers(Family::Wireguard, "nwg2"), Err(WgError::NoDevice)));
}
