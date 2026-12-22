//! Устройства ядра по sysfs и /proc. Вид устройства — из `uevent` (B7): busybox `ip`
//! на роутере kind не печатает (F721), а `ip -d` там нет.

use std::io::Read;
use std::path::Path;

/// `uevent` устройства — сотня байт; больше не читаем.
const UEVENT_MAX: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevKind {
    Absent,
    Amneziawg,
    Wireguard,
    Tun,
    /// Иной `DEVTYPE`; пустая строка — устройство есть, `DEVTYPE` нет (ethernet, мост).
    Other(String),
}

/// Вид устройства `dev` по `<sysfs>/<dev>` (в проде `sysfs` — `/sys/class/net`).
pub fn kind(sysfs: &Path, dev: &str) -> DevKind {
    let dir = sysfs.join(dev);
    let mut uevent = String::new();
    if let Ok(f) = std::fs::File::open(dir.join("uevent")) {
        // Не UTF-8 или сбой чтения — как без `DEVTYPE`.
        let _ = f.take(UEVENT_MAX).read_to_string(&mut uevent);
    }
    let devtype = uevent.lines().find_map(|l| l.strip_prefix("DEVTYPE="));
    match devtype {
        Some("amneziawg") => DevKind::Amneziawg,
        Some("wireguard") => DevKind::Wireguard,
        // tun на ядре 4.9 `DEVTYPE` не пишет; `tun_flags` есть только у tun/tap.
        _ if dir.join("tun_flags").exists() => DevKind::Tun,
        Some(other) => DevKind::Other(other.to_owned()),
        None if dir.exists() => DevKind::Other(String::new()),
        None => DevKind::Absent,
    }
}

/// Pid процесса, держащего tun-устройство `dev` (F500): у его fd на `/dev/net/tun` в
/// `<proc>/<pid>/fdinfo/<fd>` строка `iff:\t<dev>` (drivers/net/tun.c, tun_chr_show_fdinfo;
/// стенд KN-1810, ядро 4.9). Строка сравнивается целиком: `opkgtun7` — не `opkgtun70`.
/// Нечитаемое (процесс ушёл, чужой uid) — пропуск: нет доказательства держателя.
pub fn tun_holder(proc: &Path, dev: &str) -> Option<u32> {
    let want = format!("iff:\t{dev}");
    for p in std::fs::read_dir(proc).ok()?.flatten() {
        let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(fds) = std::fs::read_dir(p.path().join("fdinfo")) else { continue };
        for fd in fds.flatten() {
            if std::fs::read_to_string(fd.path()).is_ok_and(|info| info.lines().any(|l| l == want)) {
                return Some(pid);
            }
        }
    }
    None
}

/// Имена устройств из перечня sysfs (`/sys/class/net` — tmpfs ядра, не флеш). Не-UTF-8 имя
/// пропускается: имена, которые мы сверяем (`opkgtun<N>`), — ASCII.
pub fn names(sysfs: &Path) -> std::io::Result<Vec<String>> {
    Ok(std::fs::read_dir(sysfs)?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use std::os::unix::fs::PermissionsExt;

    fn dev(d: &TmpDir, name: &str, files: &[(&str, &str)]) {
        std::fs::create_dir_all(d.join(name)).unwrap();
        for (f, body) in files {
            std::fs::write(d.join(name).join(f), body).unwrap();
        }
    }

    // Мутация: `names` отдаёт пустой перечень → красный.
    #[test]
    fn netdev_names_lists_sysfs() {
        let d = TmpDir::new("netdev-names");
        dev(&d, "opkgtun3", &[]);
        dev(&d, "eth0", &[]);
        let mut n = names(&d).unwrap();
        n.sort();
        assert_eq!(n, ["eth0", "opkgtun3"]);
        assert!(names(&d.join("none")).is_err());
    }

    #[test]
    fn tunnels_b7_devtype_from_uevent() {
        let d = TmpDir::new("netdev");
        dev(&d, "opkgtun0", &[("uevent", "DEVTYPE=amneziawg\nINTERFACE=opkgtun0\nIFINDEX=21\n")]);
        dev(&d, "nwg1", &[("uevent", "INTERFACE=nwg1\nDEVTYPE=wireguard\n")]);
        // Ни строки `DEVTYPE`, есть `tun_flags`: tun на ядре 4.9.
        dev(&d, "opkgtun1", &[("uevent", "INTERFACE=opkgtun1\nIFINDEX=22\n"), ("tun_flags", "0x1001\n")]);
        dev(&d, "br0", &[("uevent", "DEVTYPE=bridge\nINTERFACE=br0\n")]);
        dev(&d, "eth0", &[("uevent", "INTERFACE=eth0\n")]);
        dev(&d, "cut", &[("uevent", "INTERFACE=cut\nDEVTYPE=amnezi")]);
        dev(&d, "cut2", &[("uevent", "DEVTY")]);
        dev(&d, "empty", &[("uevent", "")]);
        assert_eq!(kind(&d, "opkgtun0"), DevKind::Amneziawg);
        assert_eq!(kind(&d, "nwg1"), DevKind::Wireguard);
        assert_eq!(kind(&d, "opkgtun1"), DevKind::Tun);
        assert_eq!(kind(&d, "br0"), DevKind::Other("bridge".into()));
        assert_eq!(kind(&d, "eth0"), DevKind::Other(String::new()));
        assert_eq!(kind(&d, "cut"), DevKind::Other("amnezi".into()));
        assert_eq!(kind(&d, "cut2"), DevKind::Other(String::new()));
        assert_eq!(kind(&d, "empty"), DevKind::Other(String::new()));
        assert_eq!(kind(&d, "opkgtun9"), DevKind::Absent);
        assert_eq!(kind(&d.join("missing"), "opkgtun0"), DevKind::Absent);
    }

    /// Каталог без прав до конца области: и при панике `TmpDir` сможет его удалить.
    struct Locked(std::path::PathBuf);

    impl Locked {
        fn new(p: std::path::PathBuf) -> Locked {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
            Locked(p)
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    // Права у `88/fdinfo` возвращает `Locked` — и при провале проверки. Мутация: провал
    // проверки между ними и `Locked` без `Drop` → каталог в /tmp остаётся.
    #[test]
    fn tunnels_b3_tun_holder_found_by_fdinfo() {
        let d = TmpDir::new("proc");
        let fd = |pid: &str, n: &str, body: &str| {
            std::fs::create_dir_all(d.join(pid).join("fdinfo")).unwrap();
            std::fs::write(d.join(pid).join("fdinfo").join(n), body).unwrap();
        };
        fd("12", "0", "pos:\t0\nflags:\t0100002\nmnt_id:\t9\n");
        fd("41", "3", "pos:\t0\nflags:\t02\n");
        fd("41", "7", "pos:\t0\nflags:\t0102002\nmnt_id:\t9\niff:\topkgtun3\n");
        fd("55", "4", "pos:\t0\niff:\topkgtun30\n");
        // Каталог не pid — не процесс, даже со строкой держателя.
        fd("self", "9", "iff:\topkgtun5\n");
        // Файл на месте fdinfo не читается как файл.
        std::fs::create_dir_all(d.join("77/fdinfo/1")).unwrap();
        // Каталог fdinfo без прав (чужой uid): держатель не доказан.
        fd("88", "5", "iff:\topkgtun6\n");
        let locked = Locked::new(d.join("88/fdinfo"));
        let readable = std::fs::read_dir(d.join("88/fdinfo")).is_ok();
        assert_eq!(tun_holder(&d, "opkgtun3"), Some(41));
        assert_eq!(tun_holder(&d, "opkgtun30"), Some(55));
        assert_eq!(tun_holder(&d, "opkgtun"), None, "часть имени");
        assert_eq!(tun_holder(&d, "opkgtun4"), None);
        assert_eq!(tun_holder(&d, "opkgtun5"), None, "не pid");
        assert_eq!(tun_holder(&d.join("missing"), "opkgtun3"), None, "нечитаемый /proc");
        if !readable {
            assert_eq!(tun_holder(&d, "opkgtun6"), None, "нечитаемый fdinfo");
        }
        drop(locked);
        assert_eq!(std::fs::metadata(d.join("88/fdinfo")).unwrap().permissions().mode() & 0o777, 0o755);
    }
}
