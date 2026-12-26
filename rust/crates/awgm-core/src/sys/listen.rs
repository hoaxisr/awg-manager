//! Кто слушает порт: `/proc/net/{tcp,udp}{,6}` → inode сокета → процесс группы.

use std::collections::BTreeSet;
use std::io::{self, ErrorKind};
use std::num::NonZeroU16;
use std::path::Path;

use awgm_proto::ports::Proto;

use crate::module::orphan::state_group_session;

/// Порт слушает процесс не из группы `group`; на каком адресе — неважно. Держатель сокета не
/// найден (сокет ядра ОС, чужой процесс) — тоже чужой. `group` нет — чужой любой.
pub fn foreign_listener(proc: &Path, proto: Proto, port: NonZeroU16, group: Option<i32>) -> io::Result<bool> {
    let net = proc.join("net");
    let mut inodes = listening(&std::fs::read_to_string(net.join(proto.as_str()))?, proto, port);
    match std::fs::read_to_string(net.join(format!("{}6", proto.as_str()))) {
        Ok(t) => inodes.extend(listening(&t, proto, port)),
        // Ядро ОС без IPv6.
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if inodes.is_empty() {
        return Ok(false);
    }
    let Some(group) = group else { return Ok(true) };
    Ok(!inodes.is_subset(&sockets(proc, group)?))
}

/// Inode слушающих сокетов порта: у TCP — `LISTEN`, у UDP — без собеседника (`CLOSE`).
pub(crate) fn listening(table: &str, proto: Proto, port: NonZeroU16) -> BTreeSet<u64> {
    let state = match proto {
        Proto::Tcp => "0A",
        Proto::Udp => "07",
    };
    let row = |l: &str| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let at = u16::from_str_radix(f.get(1)?.rsplit_once(':')?.1, 16).ok()?;
        (at == port.get() && *f.get(3)? == state).then(|| f.get(9)?.parse().ok())?
    };
    table.lines().skip(1).filter_map(row).collect()
}

/// Inode сокетов всех процессов группы: слушает обычно исполнитель, а не сам модуль. Процесс,
/// кончившийся на ходу, пропускается.
fn sockets(proc: &Path, group: i32) -> io::Result<BTreeSet<u64>> {
    let mut out = BTreeSet::new();
    for p in std::fs::read_dir(proc)? {
        let p = p?;
        if p.file_name().to_str().is_none_or(|n| n.parse::<i32>().is_err()) {
            continue;
        }
        let ours = std::fs::read_to_string(p.path().join("stat")).ok().and_then(|s| state_group_session(&s)).is_some_and(|(_, g, _)| g == group);
        if !ours {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(p.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            let Ok(to) = std::fs::read_link(fd.path()) else { continue };
            out.extend(to.to_str().and_then(|t| t.strip_prefix("socket:[")?.strip_suffix(']')?.parse::<u64>().ok()));
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::TmpDir;

    const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

    /// Таблицы `net/*` пусты.
    pub(crate) fn empty(proc: &Path) {
        std::fs::create_dir_all(proc.join("net")).unwrap();
        for t in ["tcp", "tcp6", "udp", "udp6"] {
            std::fs::write(proc.join("net").join(t), HEAD).unwrap();
        }
    }

    /// Строка `table`: сокет `inode` на `port` в состоянии `st`.
    pub(crate) fn socket(proc: &Path, table: &str, port: u16, st: &str, inode: u64) {
        let p = proc.join("net").join(table);
        let addr = if table.ends_with('6') { "0".repeat(32) } else { "0".repeat(8) };
        let row = format!("   0: {addr}:{port:04X} {addr}:0000 {st} 00000000:00000000 00:00000000 00000000     0        0 {inode} 1 8f2d 100 0 0 10 0\n");
        std::fs::write(&p, std::fs::read_to_string(&p).unwrap() + &row).unwrap();
    }

    /// Процесс группы `group` с сокетами `inodes`.
    pub(crate) fn process(proc: &Path, pid: i32, group: i32, inodes: &[u64]) {
        let fd = proc.join(format!("{pid}/fd"));
        std::fs::create_dir_all(&fd).unwrap();
        std::fs::write(proc.join(format!("{pid}/stat")), format!("{pid} (x) y) S 1 {group} {group} 0 -1")).unwrap();
        std::os::unix::fs::symlink("/dev/null", fd.join("0")).unwrap();
        for (n, i) in inodes.iter().enumerate() {
            std::os::unix::fs::symlink(format!("socket:[{i}]"), fd.join((n + 3).to_string())).unwrap();
        }
    }

    fn port(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).unwrap()
    }

    // Review Focus 2. Мутации: без сверки состояния; без таблицы IPv6; порт — десятичный; сверка pid
    // вместо группы; хватает одного своего сокета; `group: None` — своё → красный.
    #[test]
    fn listen_foreign_by_group() {
        let d = TmpDir::new("listen");
        empty(&d);
        let foreign = |proto, n, g| foreign_listener(&d, proto, port(n), g).unwrap();
        // 41 — модуль, 42 — его исполнитель, 50 — чужая служба.
        process(&d, 41, 41, &[]);
        process(&d, 42, 41, &[100, 101]);
        process(&d, 50, 50, &[200, 201]);
        assert!(!foreign(Proto::Tcp, 2053, Some(41)) && !foreign(Proto::Tcp, 2053, None), "никто не слушает");
        socket(&d, "tcp", 2053, "0A", 100);
        assert!(!foreign(Proto::Tcp, 2053, Some(41)));
        assert!(foreign(Proto::Tcp, 2053, Some(50)) && foreign(Proto::Tcp, 2053, None));
        assert!(!foreign(Proto::Udp, 2053, None), "другой протокол");
        // Тот же порт на IPv6 — у чужого.
        socket(&d, "tcp6", 2053, "0A", 200);
        assert!(foreign(Proto::Tcp, 2053, Some(41)));
        // Исходящее соединение с этого порта — не слушатель.
        socket(&d, "tcp", 2222, "01", 201);
        assert!(!foreign(Proto::Tcp, 2222, Some(41)));
        socket(&d, "udp", 443, "07", 201);
        assert!(foreign(Proto::Udp, 443, Some(41)));
        socket(&d, "udp", 444, "01", 201);
        assert!(!foreign(Proto::Udp, 444, Some(41)));
        // Держателя нет ни у одного процесса: сокет ядра ОС.
        socket(&d, "udp", 51820, "07", 999);
        assert!(foreign(Proto::Udp, 51820, Some(41)));
    }

    // Мутации: отказ чтения IPv4 — «не слушают»; нет tcp6 — отказ → красный.
    #[test]
    fn listen_unreadable_table_is_error() {
        let d = TmpDir::new("listen-err");
        assert!(foreign_listener(&d, Proto::Tcp, port(1), None).is_err());
        empty(&d);
        std::fs::remove_file(d.join("net/tcp6")).unwrap();
        assert!(!foreign_listener(&d, Proto::Tcp, port(1), None).unwrap());
    }

    // Настоящий `/proc`: свой сокет — в своей группе, для другой группы он чужой.
    #[test]
    fn listen_real_proc() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = port(l.local_addr().unwrap().port());
        // SAFETY: getpgrp(2) без указателей.
        let g = unsafe { libc::getpgrp() };
        assert!(!foreign_listener(Path::new("/proc"), Proto::Tcp, p, Some(g)).unwrap());
        assert!(foreign_listener(Path::new("/proc"), Proto::Tcp, p, Some(1)).unwrap());
    }
}
